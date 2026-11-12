CREATE TABLE wallet_challenges (
    id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    created_by uuid NOT NULL REFERENCES users (id),
    address text NOT NULL CHECK (
        char_length(address) BETWEEN 32 AND 44 AND address ~ '^[1-9A-HJ-NP-Za-km-z]+$'
    ),
    network text NOT NULL CHECK (network = 'devnet'),
    origin text NOT NULL CHECK (char_length(origin) BETWEEN 1 AND 512),
    message text NOT NULL CHECK (octet_length(message) BETWEEN 1 AND 4096),
    issued_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL CHECK (expires_at > issued_at),
    consumed_at timestamptz
);

CREATE TABLE receiving_wallets (
    id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    created_by uuid NOT NULL REFERENCES users (id),
    address text NOT NULL CHECK (
        char_length(address) BETWEEN 32 AND 44 AND address ~ '^[1-9A-HJ-NP-Za-km-z]+$'
    ),
    network text NOT NULL CHECK (network = 'devnet'),
    verified_at timestamptz NOT NULL DEFAULT now(),
    is_default boolean NOT NULL DEFAULT true,
    UNIQUE (merchant_id, id),
    UNIQUE (merchant_id, network, address)
);

CREATE UNIQUE INDEX receiving_wallets_default_idx
    ON receiving_wallets (merchant_id, network) WHERE is_default;
CREATE INDEX wallet_challenges_outstanding_idx
    ON wallet_challenges (merchant_id, created_by, expires_at) WHERE consumed_at IS NULL;

-- Invoices reference (merchant_id, id); a historical receiver must never be retargeted.
CREATE FUNCTION protect_receiving_wallet_identity() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
        OR NEW.merchant_id IS DISTINCT FROM OLD.merchant_id
        OR NEW.address IS DISTINCT FROM OLD.address
        OR NEW.network IS DISTINCT FROM OLD.network THEN
        RAISE EXCEPTION 'Receiving wallet identity is immutable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER receiving_wallets_identity_immutable
    BEFORE UPDATE ON receiving_wallets
    FOR EACH ROW EXECUTE FUNCTION protect_receiving_wallet_identity();

-- As in 0001, transaction-local tenant context is defense in depth; the backend
-- must separately authorize membership and ownership. No public grants are added.
ALTER TABLE wallet_challenges ENABLE ROW LEVEL SECURITY;
ALTER TABLE wallet_challenges FORCE ROW LEVEL SECURITY;
ALTER TABLE receiving_wallets ENABLE ROW LEVEL SECURITY;
ALTER TABLE receiving_wallets FORCE ROW LEVEL SECURITY;

CREATE POLICY wallet_challenges_tenant ON wallet_challenges FOR ALL USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY receiving_wallets_tenant ON receiving_wallets FOR ALL USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
