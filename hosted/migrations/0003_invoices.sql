-- Bind the immutable invoice receiver snapshot to the verified wallet and tenant.
ALTER TABLE receiving_wallets
    ADD CONSTRAINT receiving_wallets_invoice_snapshot_key
    UNIQUE (merchant_id, id, address, network);

CREATE TABLE invoices (
    id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    wallet_id uuid NOT NULL,
    merchant_name text NOT NULL CHECK (char_length(merchant_name) BETWEEN 1 AND 120),
    recipient text NOT NULL,
    network text NOT NULL CHECK (network = 'devnet'),
    mint text NOT NULL CHECK (mint = '4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU'),
    decimals smallint NOT NULL CHECK (decimals = 6),
    -- Text preserves the entire u64 range, including values above signed bigint.
    -- CASE prevents casts of malformed or unbounded input during constraint checks.
    amount_base_units text NOT NULL CHECK (
        CASE WHEN amount_base_units ~ '^[0-9]{1,20}$'
            THEN amount_base_units::numeric > 0
                AND amount_base_units::numeric <= 18446744073709551615
            ELSE false END
    ),
    reference text NOT NULL UNIQUE CHECK (
        char_length(reference) BETWEEN 32 AND 44 AND reference ~ '^[1-9A-HJ-NP-Za-km-z]+$'
    ),
    description text CHECK (char_length(description) <= 500 AND description !~ '[[:cntrl:]]'),
    external_id text CHECK (
        char_length(external_id) BETWEEN 1 AND 120
        AND external_id ~ '[^[:space:]]' AND external_id !~ '[[:cntrl:]]'
    ),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'expired')),
    policy jsonb NOT NULL CHECK (jsonb_typeof(policy) = 'object'),
    checkout_origin text NOT NULL CHECK (char_length(checkout_origin) BETWEEN 1 AND 512),
    -- A read-only bearer capability, intentionally plaintext for stable replay.
    -- Never log this token or include it in audit metadata. It is not an API key.
    checkout_token text NOT NULL UNIQUE CHECK (
        checkout_token ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.[A-Za-z0-9_-]{43}$'
        AND split_part(checkout_token, '.', 1) = merchant_id::text
    ),
    idempotency_key text NOT NULL CHECK (
        octet_length(idempotency_key) BETWEEN 1 AND 128 AND idempotency_key ~ '^[!-~]+$'
    ),
    request_hash text NOT NULL CHECK (request_hash ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL CHECK (expires_at > created_at),
    UNIQUE (merchant_id, id),
    UNIQUE (merchant_id, idempotency_key),
    FOREIGN KEY (merchant_id, wallet_id, recipient, network)
        REFERENCES receiving_wallets (merchant_id, id, address, network)
);

-- Retain invoices and idempotency keys indefinitely. No runtime expiry writes or
-- deletes are necessary: readers derive expiry from the database's now().
CREATE FUNCTION protect_invoice_snapshot() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Invoices must be retained' USING ERRCODE = '23514';
    END IF;
    IF (to_jsonb(NEW) - 'status') IS DISTINCT FROM (to_jsonb(OLD) - 'status') THEN
        RAISE EXCEPTION 'Invoice snapshot is immutable' USING ERRCODE = '23514';
    END IF;
    IF NEW.status IS DISTINCT FROM OLD.status
        AND NOT (OLD.status = 'pending' AND NEW.status = 'expired') THEN
        RAISE EXCEPTION 'Invalid invoice status transition' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER invoices_snapshot_immutable
    BEFORE UPDATE OR DELETE ON invoices
    FOR EACH ROW EXECUTE FUNCTION protect_invoice_snapshot();

-- Tenant GUCs are defense in depth for the trusted backend, not credentials.
-- Public lookup must additionally match the complete unguessable checkout token.
ALTER TABLE invoices ENABLE ROW LEVEL SECURITY;
ALTER TABLE invoices FORCE ROW LEVEL SECURITY;
CREATE POLICY invoices_tenant ON invoices FOR ALL USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
