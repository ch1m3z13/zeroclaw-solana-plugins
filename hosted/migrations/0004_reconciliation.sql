-- Trusted backend GUCs are context, not authentication. Deploy the worker with a
-- separate non-superuser, non-BYPASSRLS role. No role names or grants live here.
-- Worker grants: SELECT invoices, merchants, reconciliation_jobs,
-- payment_observations; INSERT payment_observations, audit_events;
-- UPDATE reconciliation_jobs; UPDATE(status,payment_receipt,payment_review_required)
-- invoices. HTTP must have NO invoice UPDATE or reconciliation_jobs privileges.
-- HTTP may SELECT payment_observations. Neither runtime may UPDATE/DELETE evidence.
ALTER TABLE public.invoices DROP CONSTRAINT invoices_status_check;
ALTER TABLE public.invoices ADD CONSTRAINT invoices_status_check
    CHECK (status IN ('pending', 'expired', 'paid', 'review_required'));
ALTER TABLE public.invoices
    ADD COLUMN payment_receipt jsonb,
    ADD COLUMN payment_review_required boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT invoices_payment_receipt_check CHECK (
        (status = 'paid' AND payment_receipt IS NOT NULL AND jsonb_typeof(payment_receipt) = 'object')
        OR (status <> 'paid' AND payment_receipt IS NULL)
    );

CREATE TABLE public.payment_observations (
    id uuid PRIMARY KEY,
    invoice_id uuid NOT NULL,
    merchant_id uuid NOT NULL,
    network text NOT NULL CHECK (network = 'devnet'),
    signature text NOT NULL CHECK (signature ~ '^[1-9A-HJ-NP-Za-km-z]{64,88}$'),
    transfer_index text NOT NULL CHECK (transfer_index ~ '^(outer:(0|[1-9][0-9]{0,9})|inner:(0|[1-9][0-9]{0,9}):(0|[1-9][0-9]{0,9}))$'),
    slot bigint NOT NULL CHECK (slot >= 0),
    block_time timestamptz NOT NULL,
    amount_base_units text NOT NULL CHECK (
        CASE WHEN amount_base_units ~ '^[1-9][0-9]{0,19}$'
            THEN amount_base_units::numeric <= 18446744073709551615 ELSE false END
    ),
    classification text NOT NULL CHECK (classification IN ('underpaid', 'paid', 'overpaid', 'late')),
    observed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (merchant_id, invoice_id) REFERENCES public.invoices (merchant_id, id),
    -- A single transfer cannot credit two invoices, even across tenants/references.
    UNIQUE (network, signature, transfer_index)
);
CREATE INDEX payment_observations_invoice_idx
    ON public.payment_observations (merchant_id, invoice_id, observed_at, id);

CREATE FUNCTION public.protect_payment_observation() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Payment evidence is immutable' USING ERRCODE = '23514';
END;
$$;
CREATE TRIGGER payment_observations_immutable BEFORE UPDATE OR DELETE ON public.payment_observations
    FOR EACH ROW EXECUTE FUNCTION public.protect_payment_observation();

CREATE OR REPLACE FUNCTION public.protect_invoice_snapshot() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Invoices must be retained' USING ERRCODE = '23514';
    END IF;
    IF (to_jsonb(NEW) - ARRAY['status', 'payment_receipt', 'payment_review_required'])
        IS DISTINCT FROM (to_jsonb(OLD) - ARRAY['status', 'payment_receipt', 'payment_review_required']) THEN
        RAISE EXCEPTION 'Invoice snapshot is immutable' USING ERRCODE = '23514';
    END IF;
    IF NEW.status IS NOT DISTINCT FROM OLD.status
        AND NEW.payment_receipt IS NOT DISTINCT FROM OLD.payment_receipt
        AND NEW.payment_review_required IS NOT DISTINCT FROM OLD.payment_review_required THEN
        RETURN NEW;
    END IF;
    -- Preserve the pre-existing administrative expiry transition, but not a way
    -- for an HTTP role to write receipts or the review flag at the same time.
    IF OLD.status = 'pending' AND NEW.status = 'expired'
        AND NEW.payment_receipt IS NOT DISTINCT FROM OLD.payment_receipt
        AND NEW.payment_review_required IS NOT DISTINCT FROM OLD.payment_review_required THEN
        RETURN NEW;
    END IF;
    IF current_setting('app.worker', true) IS DISTINCT FROM 'true' THEN
        RAISE EXCEPTION 'Only the worker may settle invoices' USING ERRCODE = '23514';
    END IF;
    IF NOT (NEW.status = OLD.status OR
        (OLD.status IN ('pending', 'expired', 'review_required') AND NEW.status IN ('paid', 'review_required'))) THEN
        RAISE EXCEPTION 'Invalid invoice status transition' USING ERRCODE = '23514';
    END IF;
    IF OLD.payment_review_required AND NOT NEW.payment_review_required THEN
        RAISE EXCEPTION 'Payment review history must be retained' USING ERRCODE = '23514';
    END IF;
    IF OLD.status = 'paid' AND NEW.payment_receipt IS DISTINCT FROM OLD.payment_receipt THEN
        RAISE EXCEPTION 'The first payment receipt must be retained' USING ERRCODE = '23514';
    END IF;
    IF NEW.status = 'paid' AND OLD.status <> 'paid' AND NOT EXISTS (
        SELECT 1 FROM public.payment_observations p
        WHERE p.invoice_id = OLD.id AND p.merchant_id = OLD.merchant_id
            AND p.classification IN ('paid', 'overpaid')
            AND p.block_time >= date_trunc('second', OLD.created_at)
            AND p.block_time < date_trunc('second', OLD.expires_at)
            AND p.amount_base_units::numeric >= OLD.amount_base_units::numeric
            AND NEW.payment_receipt->>'signature' = p.signature
            AND NEW.payment_receipt->>'transfer_index' = p.transfer_index
            AND NEW.payment_receipt->'slot' = to_jsonb(p.slot)
            AND NEW.payment_receipt->>'block_time' IS NOT NULL
            AND (NEW.payment_receipt->>'block_time')::timestamptz = p.block_time
            AND NEW.payment_receipt->>'amount_base_units' = p.amount_base_units
            AND NEW.payment_receipt->>'network' = p.network
            AND NEW.payment_receipt->'finalized' = 'true'::jsonb
            AND NEW.payment_receipt->'overpaid' = to_jsonb(p.classification = 'overpaid')
    ) THEN
        RAISE EXCEPTION 'A paid invoice requires finalized payment evidence' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TABLE public.reconciliation_jobs (
    invoice_id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL,
    run_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease_token uuid,
    lease_until timestamptz,
    attempts bigint NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    failures integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    last_error text CHECK (last_error IN (
        'rpc_error', 'missing_transaction', 'invalid_transaction', 'missing_block_time',
        'unsupported_transaction', 'wrong_network', 'invalid_page'
    )),
    high_watermark text CHECK (high_watermark ~ '^[1-9A-HJ-NP-Za-km-z]{64,88}$'),
    scan_before text CHECK (scan_before ~ '^[1-9A-HJ-NP-Za-km-z]{64,88}$'),
    scan_head text CHECK (scan_head ~ '^[1-9A-HJ-NP-Za-km-z]{64,88}$'),
    complete boolean NOT NULL DEFAULT false,
    last_checked_at timestamptz,
    CHECK ((lease_token IS NULL) = (lease_until IS NULL)),
    FOREIGN KEY (merchant_id, invoice_id) REFERENCES public.invoices (merchant_id, id)
);
CREATE INDEX reconciliation_jobs_due_idx ON public.reconciliation_jobs (run_at, invoice_id)
    WHERE NOT complete;

ALTER TABLE public.merchants FORCE ROW LEVEL SECURITY;
CREATE POLICY merchants_worker_read ON public.merchants FOR SELECT
    USING (current_setting('app.worker', true) = 'true');
ALTER TABLE public.invoices FORCE ROW LEVEL SECURITY;
CREATE POLICY invoices_worker_read ON public.invoices FOR SELECT
    USING (current_setting('app.worker', true) = 'true');
CREATE POLICY invoices_worker_update ON public.invoices FOR UPDATE
    USING (current_setting('app.worker', true) = 'true')
    WITH CHECK (current_setting('app.worker', true) = 'true');

ALTER TABLE public.reconciliation_jobs ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.reconciliation_jobs FORCE ROW LEVEL SECURITY;
CREATE POLICY reconciliation_jobs_worker ON public.reconciliation_jobs FOR ALL
    USING (current_setting('app.worker', true) = 'true')
    WITH CHECK (current_setting('app.worker', true) = 'true');
CREATE POLICY reconciliation_jobs_tenant_read ON public.reconciliation_jobs FOR SELECT USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY reconciliation_jobs_tenant_insert ON public.reconciliation_jobs FOR INSERT WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
ALTER TABLE public.payment_observations ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.payment_observations FORCE ROW LEVEL SECURITY;
CREATE POLICY payment_observations_read ON public.payment_observations FOR SELECT USING (
    current_setting('app.worker', true) = 'true'
    OR current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY payment_observations_worker_insert ON public.payment_observations FOR INSERT
    WITH CHECK (current_setting('app.worker', true) = 'true');
CREATE POLICY audit_events_worker_insert ON public.audit_events FOR INSERT
    WITH CHECK (current_setting('app.worker', true) = 'true' AND actor_user_id IS NULL);

-- The migration owner needs INSERT on the queue. FORCE RLS still applies to an
-- ordinary owner: the original tenant/operator context authorizes this insert.
-- Do not elevate app.worker here or grant the HTTP role access to the queue.
CREATE FUNCTION public.enqueue_invoice_reconciliation() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    INSERT INTO public.reconciliation_jobs (invoice_id, merchant_id) VALUES (NEW.id, NEW.merchant_id);
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION public.enqueue_invoice_reconciliation() FROM PUBLIC;
CREATE TRIGGER invoices_enqueue_reconciliation AFTER INSERT ON public.invoices
    FOR EACH ROW EXECUTE FUNCTION public.enqueue_invoice_reconciliation();

-- Old invoices also need a successful full scan before retention can finish.
-- Restore the caller's prior context even when this migration runs in a larger
-- transaction. An absent custom setting is represented by its empty default.
DO $$
DECLARE
    prior_operator text := current_setting('app.operator', true);
BEGIN
    PERFORM set_config('app.operator', 'true', true);
    INSERT INTO public.reconciliation_jobs (invoice_id, merchant_id)
        SELECT id, merchant_id FROM public.invoices;
    PERFORM set_config('app.operator', coalesce(prior_operator, ''), true);
END;
$$;
