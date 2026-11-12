-- Context is set transaction-locally by the trusted backend with set_config(..., true).
-- These GUCs are defense in depth, not credentials: do not expose raw database access
-- to end users. The backend must authorize membership/role before tenant writes.
CREATE TABLE users (
    id uuid PRIMARY KEY,
    issuer text NOT NULL,
    subject text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (issuer, subject)
);

CREATE TABLE merchants (
    id uuid PRIMARY KEY,
    name text NOT NULL CHECK (name ~ '[^[:space:]]' AND char_length(name) <= 120),
    status text NOT NULL DEFAULT 'draft'
        CHECK (status IN ('draft', 'pending', 'approved', 'rejected', 'suspended')),
    created_by uuid NOT NULL REFERENCES users (id),
    review_note text CHECK (char_length(review_note) <= 2000),
    requested_at timestamptz,
    reviewed_at timestamptz,
    reviewed_by uuid REFERENCES users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE memberships (
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    user_id uuid NOT NULL REFERENCES users (id),
    role text NOT NULL CHECK (role IN ('owner', 'admin', 'viewer')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (merchant_id, user_id)
);

CREATE TABLE api_keys (
    id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    name text NOT NULL CHECK (name ~ '[^[:space:]]' AND char_length(name) <= 80),
    token_hash text NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9A-Fa-f]{64}$'),
    scope text NOT NULL CHECK (scope IN ('read', 'write')),
    created_by uuid NOT NULL REFERENCES users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    UNIQUE (merchant_id, id)
);

-- The server writes audit events in the same transaction as the corresponding
-- mutation. Metadata must never contain API key material (including token hashes).
CREATE TABLE audit_events (
    id uuid PRIMARY KEY,
    merchant_id uuid NOT NULL REFERENCES merchants (id),
    actor_user_id uuid REFERENCES users (id),
    action text NOT NULL,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX memberships_user_id_idx ON memberships (user_id);
CREATE INDEX merchants_pending_idx ON merchants (created_at, id) WHERE status = 'pending';
CREATE INDEX audit_events_merchant_created_at_idx ON audit_events (merchant_id, created_at, id);

-- FORCE also subjects table owners to policies; superusers and BYPASSRLS roles
-- still bypass them. Run the backend as a non-superuser without BYPASSRLS.
-- users intentionally has no RLS so authentication can upsert issuer/subject.
ALTER TABLE merchants ENABLE ROW LEVEL SECURITY;
ALTER TABLE merchants FORCE ROW LEVEL SECURITY;
ALTER TABLE memberships ENABLE ROW LEVEL SECURITY;
ALTER TABLE memberships FORCE ROW LEVEL SECURITY;
ALTER TABLE api_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE api_keys FORCE ROW LEVEL SECURITY;
ALTER TABLE audit_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE audit_events FORCE ROW LEVEL SECURITY;

-- Own-membership enumeration allows listing merchants with only app.user_id set.
-- Memberships do not consult merchants, avoiding recursive RLS evaluation.
CREATE POLICY merchants_read ON merchants FOR SELECT USING (
    current_setting('app.operator', true) = 'true'
    OR id = nullif(current_setting('app.merchant_id', true), '')::uuid
    OR EXISTS (
        SELECT 1 FROM memberships
        WHERE memberships.merchant_id = merchants.id
          AND memberships.user_id = nullif(current_setting('app.user_id', true), '')::uuid
    )
);
CREATE POLICY merchants_insert ON merchants FOR INSERT WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY merchants_update ON merchants FOR UPDATE USING (
    current_setting('app.operator', true) = 'true'
    OR id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY merchants_delete ON merchants FOR DELETE USING (
    current_setting('app.operator', true) = 'true'
    OR id = nullif(current_setting('app.merchant_id', true), '')::uuid
);

CREATE POLICY memberships_read ON memberships FOR SELECT USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
    OR user_id = nullif(current_setting('app.user_id', true), '')::uuid
);
CREATE POLICY memberships_insert ON memberships FOR INSERT WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY memberships_update ON memberships FOR UPDATE USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY memberships_delete ON memberships FOR DELETE USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);

-- API tokens embed an untrusted merchant UUID. The backend sets app.merchant_id
-- before looking up the token hash, then authenticates it before doing any work.
-- No cross-tenant SECURITY DEFINER lookup or public database grants are needed.
CREATE POLICY api_keys_tenant ON api_keys FOR ALL USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
CREATE POLICY audit_events_tenant ON audit_events FOR ALL USING (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
) WITH CHECK (
    current_setting('app.operator', true) = 'true'
    OR merchant_id = nullif(current_setting('app.merchant_id', true), '')::uuid
);
