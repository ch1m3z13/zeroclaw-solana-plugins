# Hosted devnet wallets and invoices

An API-only foundation for a hosted, multi-merchant service. The intended product is self-service signup with verified email and independent operator approval before any future mainnet payment access.

**Devnet test artifacts only; not a production-payments release.** Owner-signed wallet ownership proofs, invoice APIs, and public JSON checkout are implemented. There is no frontend/dashboard, wallet UI, payment monitoring pipeline, or settlement worker. No payment is ever confirmed and there is no `paid` status. Mainnet remains disabled for **every** approval status: responses exposing `mainnet_payments_enabled` hardcode it to `false`, even for approved merchants. No environment variable enables mainnet or settlement verification.

Nonsuspended merchants (`draft`, `pending`, `approved`, or `rejected`) can create devnet invoices once they have a verified default devnet receiving wallet. Operator approval remains an independent onboarding decision, not a prerequisite for these test invoices or permission to accept production payments.

## What exists

- Managed OIDC authentication with verified-email enforcement; local identities keyed by `(issuer, subject)`.
- Multiple merchants per identity, merchant memberships, and owner-authorized approval requests and API-key management.
- Independent operator review with approval, rejection, suspension, and review notes.
- Random merchant-bound API keys, stored only as SHA-256 hashes, with one-time plaintext issuance and revocation.
- Owner-only, literal-message Ed25519 wallet proofs; verified default devnet receiving wallets.
- Exact-amount, immutable devnet USDC invoice snapshots, merchant-scoped idempotency, and scoped API-key reads/creation.
- Public bearer-capability JSON checkout with explicit devnet/no-settlement warnings, not a hosted checkout page.
- PostgreSQL migrations, tenant RLS, transactional audit writes, liveness/readiness endpoints, bounded request bodies and concurrency.

The root Cargo workspace includes `hosted`, `core`, and the four existing WASM plugins. Hosted invoices use `core::amount::ExactAmount`: positive `u64` base units, strict decimal-string parsing, six-decimal USDC precision, and no floating-point conversion or rounding. The opt-in `native-http` blocking RPC transport and legacy floating-point payment-request API remain separate: hosted invoice creation makes no live mint/RPC risk assessment or settlement calls.

## Identity provider setup

Use a real managed OIDC provider for signup, login, email verification, and access-token issuance. This service has no signup/login/password endpoints and does not store provider access or refresh tokens. It stores issuer/subject identity records, not passwords or email addresses.

Configure a **dedicated API audience** for this service and issue **RS256-signed access tokens**, not frontend ID tokens. Each token must have:

| Field | Requirement |
| --- | --- |
| Header `alg` | `RS256` only |
| Header `kid` | Nonempty; resolves to an RSA verification key at the configured JWKS URL |
| `iss` | Exact `OIDC_ISSUER`, including any trailing slash |
| `aud` | Must include the dedicated `OIDC_AUDIENCE` |
| `sub` | Nonblank provider subject |
| `exp` | Required expiration, validated with zero clock leeway |
| `nbf` | Optional; validated when present, with zero clock leeway |
| `email_verified` | Required top-level JSON boolean `true`, not a string |

If the provider does not include `email_verified` in API access tokens, configure its supported custom-claim/action mechanism to emit that exact claim from the provider's verified-email state. A namespaced claim alone will not satisfy this implementation. Do not derive it from user-editable metadata or merely assume that an email address means verification.

Set `OIDC_JWKS_URL` explicitly to the provider's HTTPS JWKS endpoint; discovery is not automatic. Issuer and JWKS URLs cannot contain credentials or fragments; the issuer cannot contain a query. JWKS redirects are refused, fetches have a 10-second timeout and a 256 KiB body limit, and keys are cached for five minutes with refresh attempts throttled to once per 30 seconds. Valid cached keys remain usable while a refresh is in progress. An expired cache fails closed if refresh fails. Keep host clocks synchronized and account for key rotation and provider outages.

Operators authenticate with the same verified access-token requirements. Their authority comes **only** from the server-configured, comma-separated `OPERATOR_SUBJECTS` allowlist, matched against `sub` under the configured issuer. Token role claims do not grant operator access. There is no default operator; an empty allowlist disables operator actions. Use an operator identity separate from the merchant's identity.

## Configuration

See [`config.example`](config.example). No real credentials are included. All commands below run from the repository root.

| Variable | Required/default | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | Required | PostgreSQL connection URL; use migration credentials for `migrate`, restricted runtime credentials for `serve` |
| `BIND_ADDR` | `127.0.0.1:8080` | Literal socket address for the plain HTTP listener |
| `PAYMENT_ORIGIN` | Required for serving | Canonical public origin used in wallet proofs and checkout URLs; HTTPS except explicit HTTP loopback development hosts |
| `OIDC_ISSUER` | Required for serving | Exact trusted HTTPS issuer |
| `OIDC_AUDIENCE` | Required for serving | Dedicated API audience |
| `OIDC_JWKS_URL` | Required for serving | Trusted HTTPS JWKS endpoint |
| `OPERATOR_SUBJECTS` | Empty | Comma-separated provider subjects; whitespace around entries is trimmed |
| `RUST_LOG` | `solana_payments_hosted=info` | Tracing filter; do not log credentials, authorization headers, or checkout capability URLs/tokens |

`PAYMENT_ORIGIN` must be an HTTPS origin such as `https://pay.example.com`, with no credentials, non-root path, query, or fragment. HTTP is accepted only for `localhost`, `127.0.0.1`, or `[::1]` (for example `http://[::1]:8080`), not other hosts. Ports are allowed. A root `/` is accepted; canonicalization removes it, normalizes the hostname, and removes default ports. Whitespace is rejected. Set it to the externally reachable origin, not an ingress path prefix; the server does not infer it from request headers. Changing it invalidates outstanding wallet proofs bound to the old origin; existing invoice checkout URLs retain their stored origin.

The binary **does not automatically load `.env` files**. Inject environment variables through the process manager or explicitly export them in your shell. For a local, trusted file copied from the example and edited with real configuration:

```sh
cp hosted/config.example hosted/.env
# Edit hosted/.env locally; never commit credentials.
set -a
. ./hosted/.env
set +a
```

Sourcing a file executes shell code: use only a trusted file, quote values, and restrict its filesystem permissions. Alternatively, use explicit `export NAME='value'` assignments or command-scoped `env` assignments as below. Use PostgreSQL transport security appropriate to your database provider; the loopback URLs below are illustrative local placeholders, not production credentials.

## PostgreSQL setup and startup

Provision PostgreSQL and a migration role with permission to create the schema objects and SQLx migration metadata. Apply the embedded migrations using that role:

```sh
env DATABASE_URL='postgres://hosted_migrator:REPLACE_ME@127.0.0.1:5432/hosted' \
  cargo run -p solana-payments-hosted -- migrate
```

`migrate` needs only `DATABASE_URL`; it does not initialize OIDC or start HTTP. `serve` does **not** run migrations automatically.

**Upgrade an existing onboarding deployment:** keep `0001_onboarding.sql` unchanged. Run the same migration command as the existing migration owner to apply `0002_wallets.sql` and `0003_invoices.sql`, then grant the additional wallet/invoice permissions below and set the newly required `PAYMENT_ORIGIN` before restarting. Previously configured environment variables and onboarding grants alone are no longer sufficient. Migrations do not automatically grant permissions to your deployment-specific runtime role.

Use a separate, non-owner runtime login with `NOSUPERUSER NOBYPASSRLS`, no membership in privileged roles, and no schema-creation privileges. Provision its password through your database provider or another secure mechanism, not committed SQL. For example, an administrator can create the role, then the migration owner (or an administrator) can grant only the runtime permissions:

```sql
CREATE ROLE hosted_runtime LOGIN NOSUPERUSER NOBYPASSRLS
    NOCREATEDB NOCREATEROLE NOINHERIT;

GRANT CONNECT ON DATABASE hosted TO hosted_runtime;
GRANT USAGE ON SCHEMA public TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.users TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.merchants TO hosted_runtime;
GRANT SELECT, INSERT ON TABLE public.memberships TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.api_keys TO hosted_runtime;
GRANT INSERT ON TABLE public.audit_events TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.wallet_challenges,
    public.receiving_wallets TO hosted_runtime;
GRANT SELECT, INSERT ON TABLE public.invoices TO hosted_runtime;
```

Adapt the database and role names to your deployment. These grants assume a fresh restricted role: audit existing inherited and `PUBLIC` privileges as well. Do not grant blanket table privileges, `DELETE`, membership updates, invoice `UPDATE`/`DELETE`, or audit-event reads/updates/deletes to the runtime role. IDs are application-generated UUIDs, so these tables need no sequence grants. Runtime access to SQLx migration metadata is not needed.

Startup queries `pg_roles` to reject a current role with superuser or `BYPASSRLS` privileges; it must be able to read its own `rolsuper` and `rolbypassrls` attributes there (normally available via the standard PostgreSQL view). It also requires `SELECT` on the four payment-related tables: startup and `/health/ready` execute `SELECT 1 FROM merchants, receiving_wallets, wallet_challenges, invoices LIMIT 0`. This checks table availability/read permission, not every migration, write grant, or application operation. Migrate before serving and run integration/smoke checks as well.

After exporting the OIDC and other settings, start with the runtime URL:

```sh
env DATABASE_URL='postgres://hosted_runtime:REPLACE_ME@127.0.0.1:5432/hosted' \
  cargo run -p solana-payments-hosted -- serve
```

Omitting `serve` also starts the server. Startup must reach PostgreSQL and fetch valid provider signing keys before listening. The service supports graceful shutdown on Ctrl-C and, on Unix, SIGTERM.

### Tenant isolation boundary

The migrations enable and **force RLS** on `merchants`, `memberships`, `api_keys`, `audit_events`, `wallet_challenges`, `receiving_wallets`, and `invoices`; `users` deliberately has no RLS so the backend can upsert identities. The trusted backend sets transaction-local `app.user_id`, `app.merchant_id`, and `app.operator` GUCs after applying its authentication/authorization logic.

These GUCs are **not public authentication credentials**. A database client can set custom GUCs; never give merchants raw database access or expose SQL execution. RLS is defense in depth alongside application membership, owner, and operator checks, not a substitute for them. Superusers and `BYPASSRLS` roles bypass even forced RLS, hence the runtime-role restriction.

## Approval and credential rules

Creation assigns the caller an `owner` membership on a new `draft` merchant. There is no API to invite members, transfer ownership, or assign/change membership roles. Although the schema models `admin` and `viewer`, clients cannot self-assign them or submit ownership/status fields on creation.

| Actor/action | Allowed transition |
| --- | --- |
| Owner requests approval | `draft` or `rejected` → `pending` |
| Independent operator, `approve` | `pending` → `approved` |
| Independent operator, `reject` | `pending` → `rejected` |
| Independent operator, `suspend` | `approved` → `suspended` |
| Independent operator, `approve` | `suspended` → `approved` |

Every operator decision requires a trimmed, nonempty note of at most 2,000 characters. An operator cannot review a merchant they created **or any merchant in which they have a membership**, regardless of membership role. Other transitions return a conflict. Owners cannot self-approve or resubmit a suspended merchant; only an independent operator can restore it with `approve`. The operator queue lists pending merchants only, not suspended merchants.

Only owners can issue, list, or revoke their merchant's API keys. Issuance is allowed before approval but denied while suspended; it never enables payments. At most 20 unrevoked keys are allowed per merchant. Key names are limited to 80 characters; merchant names to 120. Names are trimmed, must be nonempty, and cannot contain control characters.

The plaintext `api_key.token` is returned **only on creation**. Save it securely at that point; later lists contain metadata, including revocation timestamps, but no token or hash. Tokens contain 32 random secret bytes and a merchant UUID; the backend authenticates the stored SHA-256 hash of the entire token, not the embedded UUID alone. Revocation is idempotent for an existing key and invalidates subsequent key authentication.

Scopes are now enforced: `read` allows `GET /v1/merchant`, `GET /v1/invoices`, and `GET /v1/invoices/{invoice}`; `write` allows those reads plus `POST /v1/invoices`. Neither scope grants JWT management/operator access or permission to change receiving wallets. Suspended merchants' keys are denied, including previously issued keys; suspension does not itself revoke them. The owner can still use a verified JWT to list/revoke keys while suspended.

JWT owners/admins can create invoices through `/v1/merchants/{merchant}/invoices`; viewers can only read them. All membership roles can read invoices while suspended, but the response's `solana_pay_url` is `null`. Wallet challenge creation and verification require an owner and a nonsuspended merchant; wallet listing requires membership.

## REST API

Send exactly one `Authorization: Bearer TOKEN` header on authenticated requests. Use a provider access JWT for merchant-management/operator routes and an issued merchant API key for `/v1/merchant` and `/v1/invoices` routes. Bearer tokens are bounded to 8,192 bytes. JSON request objects reject unknown fields.

| Method/path | Authentication and behavior |
| --- | --- |
| `GET /health/live` | Public; process liveness, `{"status":"ok"}` |
| `GET /health/ready` | Public; schema availability probe, `milestone:"devnet_invoices"`, `mainnet_payments_enabled:false` |
| `POST /v1/merchants` | Verified JWT; `{"name":"Example Shop"}`; creates draft + owner, returns 201 |
| `GET /v1/merchants` | Verified JWT; caller's merchants with membership roles |
| `GET /v1/merchants/{merchant}` | Verified JWT + membership; merchant details |
| `POST /v1/merchants/{merchant}/approval` | Verified JWT + owner; no body required; request review |
| `POST /v1/merchants/{merchant}/api-keys` | Verified JWT + owner; `{"name":"Backend","scope":"read"}`; returns 201 with one-time token |
| `GET /v1/merchants/{merchant}/api-keys` | Verified JWT + owner; key metadata, including revoked keys |
| `DELETE /v1/merchants/{merchant}/api-keys/{key}` | Verified JWT + owner; revoke, returns 204 |
| `POST /v1/merchants/{merchant}/wallet-challenges` | JWT + owner, nonsuspended; `{"address":"SOLANA_ADDRESS"}`; 201 with `challenge` |
| `POST /v1/merchants/{merchant}/wallet-challenges/{challenge}/verify` | Same owner JWT, nonsuspended; `{"signature":"BASE58_SIGNATURE"}`; verified default `wallet` |
| `GET /v1/merchants/{merchant}/wallets` | JWT + membership; verified wallet list |
| `POST /v1/merchants/{merchant}/invoices` | JWT + owner/admin, nonsuspended; required `Idempotency-Key`; invoice creation/replay |
| `GET /v1/merchants/{merchant}/invoices` | JWT + membership (including viewer); invoice list |
| `GET /v1/merchants/{merchant}/invoices/{invoice}` | JWT + membership; invoice detail |
| `POST /v1/invoices` | Merchant API key, `write`; required `Idempotency-Key`; invoice creation/replay |
| `GET /v1/invoices` | Merchant API key, `read` or `write`; bound merchant's invoice list |
| `GET /v1/invoices/{invoice}` | Merchant API key, `read` or `write`; bound merchant's invoice detail |
| `GET /v1/checkout/{token}` | Public read-only bearer capability; `checkout` JSON, not HTML/UI; suspended merchant → 404 |
| `GET /v1/merchant` | Merchant API key, either scope; bound merchant, scope and payment-disabled flag |
| `GET /v1/operator/merchants` | Verified JWT + server operator allowlist; pending review queue |
| `POST /v1/operator/merchants/{merchant}/review` | Independent operator JWT; `{"decision":"approve","note":"Review completed"}`; also accepts `reject` or `suspend` |

All list routes accept optional `?after=UUID` and return `{"data":[...],"next_cursor":UUID_OR_NULL}`. Pages contain at most 100 items, ordered by ascending UUID, not creation time. Pass `next_cursor` as `after`; a full page can yield a cursor even if the next page is empty. There is no client-selectable page size.

### Example onboarding requests

These are illustrative local requests. Replace `OWNER_ACCESS_TOKEN`, `OPERATOR_ACCESS_TOKEN`, `ISSUED_API_KEY`, and sample UUIDs with actual values; never paste real tokens into shared logs or documentation. The operator token must belong to an allowlisted identity with no membership in the merchant.

```sh
# Create a draft merchant. Use the returned merchant.id below.
curl -i http://127.0.0.1:8080/v1/merchants \
  -H 'Authorization: Bearer OWNER_ACCESS_TOKEN' \
  -H 'Content-Type: application/json' \
  --data '{"name":"Example Shop"}'

# Owner submits the merchant for review.
curl -i -X POST http://127.0.0.1:8080/v1/merchants/00000000-0000-0000-0000-000000000011/approval \
  -H 'Authorization: Bearer OWNER_ACCESS_TOKEN'

# Independent operator inspects pending submissions and records a decision.
curl -i http://127.0.0.1:8080/v1/operator/merchants \
  -H 'Authorization: Bearer OPERATOR_ACCESS_TOKEN'
curl -i http://127.0.0.1:8080/v1/operator/merchants/00000000-0000-0000-0000-000000000011/review \
  -H 'Authorization: Bearer OPERATOR_ACCESS_TOKEN' \
  -H 'Content-Type: application/json' \
  --data '{"decision":"approve","note":"Onboarding review completed; payments remain disabled"}'

# Owner issues a key. Securely retain api_key.token from this response only.
curl -i http://127.0.0.1:8080/v1/merchants/00000000-0000-0000-0000-000000000011/api-keys \
  -H 'Authorization: Bearer OWNER_ACCESS_TOKEN' \
  -H 'Content-Type: application/json' \
  --data '{"name":"Backend","scope":"read"}'

# API key reads its bound merchant; this read-scoped key can also read invoices.
curl -i http://127.0.0.1:8080/v1/merchant \
  -H 'Authorization: Bearer ISSUED_API_KEY'

# Owner revokes using api_key.id, not its plaintext token.
curl -i -X DELETE http://127.0.0.1:8080/v1/merchants/00000000-0000-0000-0000-000000000011/api-keys/00000000-0000-0000-0000-000000000021 \
  -H 'Authorization: Bearer OWNER_ACCESS_TOKEN'
```

## Receiving-wallet proof flow

1. As the owner, `POST /v1/merchants/{merchant}/wallet-challenges` with `{"address":"SOLANA_ADDRESS"}`. The address must be a canonical base58, on-curve, non-weak 32-byte Ed25519 Solana public key; program-derived/off-curve addresses are not supported.
2. Have that wallet sign the returned `challenge.message` as **exact raw UTF-8 bytes**, preserving all whitespace/newlines. Use a wallet's message-signing operation (`signMessage`), not transaction signing; do not reconstruct the message, JSON-encode it, hash it, or add a prefix. The signature submitted to the API must be canonical base58 encoding of exactly **64 signature bytes**, not base64, hex, or the wallet's whole result object.
3. As the same authenticated owner, `POST /v1/merchants/{merchant}/wallet-challenges/{challenge}/verify` with `{"signature":"BASE58_SIGNATURE"}`. The response's `wallet` becomes the default devnet receiving wallet only after successful proof.

Challenges expire after **five minutes** and are single-use. Creating a new challenge invalidates every prior outstanding challenge for that merchant, even for a different owner or address. The literal message binds the application, configured canonical origin, merchant/tenant, initiating user, address, devnet network, challenge ID, random nonce, and issuance/expiry times. A proof cannot be reused by another owner, tenant, or origin. Expired/consumed challenges return a conflict; invalid signatures do not switch the default.

This is proof of control, **not a transaction or authorization to transfer funds**. The backend never receives private keys or custody. There is no bundled wallet UI or wallet integration JavaScript. A separate frontend must obtain the owner's JWT and use its wallet provider's raw-message signing API, then base58-encode the returned signature bytes. API keys cannot initiate proofs or change wallets.

Verifying another address changes the default for **new invoices only**. Older receiving-wallet identities and invoice recipient snapshots cannot be retargeted; selecting a new wallet never rewrites an existing invoice or its idempotent replay.

## Devnet invoice contract

Only devnet USDC is allowed: mint `4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU`, **6 decimals**, as listed in [Circle's USDC contract addresses](https://developers.circle.com/stablecoins/usdc-contract-addresses). These are test tokens with **no monetary value**. Clients cannot choose another network, mint, recipient, precision, policy, status, or expiry.

Creation takes `{"amount":"12.34","description":"Test purchase","external_id":"order-123"}`:

- `amount` is a required positive decimal **JSON string**, not a JSON number. Syntax is ASCII digits with an optional decimal point followed by digits, at most six fractional digits. No signs, whitespace, exponent notation, separators, rounding, or floating-point conversion. Even excess trailing fractional zeros are rejected.
- The smallest-unit range is `1` through `18446744073709551615` (`u64::MAX`), corresponding to `"0.000001"` through `"18446744073709.551615"`. Responses serialize `amount_base_units` as a **JSON string**, preserving values beyond JavaScript's safe integer range. `amount` is returned as a canonical decimal string, e.g. `"00012.340000"` → `"12.34"`.
- `description` is optional/null, trimmed, at most 500 characters, and **customer-facing in public checkout**. An empty description is allowed. Do not put private information in it.
- `external_id` is optional/null, trimmed, nonempty when supplied, and at most 120 characters. It is an internal merchant identifier and is not exposed in public checkout. Neither text field permits control characters, even around otherwise-trimmable text.

Both creation routes require **exactly one `Idempotency-Key` header**, containing 1–128 visible ASCII characters (`!` through `~`), with no spaces or controls. Keys are exact, not trimmed, and scoped to the merchant across JWT/API-key callers. A SHA-256 fingerprint covers the normalized amount in base units, trimmed description, and trimmed external ID; null and empty description are distinct. Equivalent amounts such as `"12.340000"` and `"12.34"` replay the same invoice when other normalized fields match.

- First creation: **201**, `{"invoice":{...},"idempotent_replay":false,"mainnet_payments_enabled":false}`.
- Same key and normalized payload: **200**, `idempotent_replay:true`, the same stable invoice ID, checkout URL, reference, recipient, and expiry—even after a default-wallet or configured-origin change. Authorization, scope, revocation, and suspension are still checked before replay. The rendered status/availability of the payment URL can change as it expires.
- Same key, different normalized payload: **409**; use a new key for a genuinely new invoice. Invoices and idempotency keys are retained indefinitely.

A verified default devnet wallet is required for a new invoice (otherwise 409). Creation snapshots that wallet/recipient, merchant name, amount, random 32-byte base58 Solana Pay reference, policy, checkout origin, and capability. These fields are immutable. Expiry is fixed at **30 minutes** from a fresh database timestamp captured after authorization and lock waits, and cannot be extended on replay.

The policy is a fixed devnet allowlist, **not live token-risk assessment**. Authenticated invoice responses expose `policy.version:"devnet-usdc-v1"`, `decision:"allow"`, the fixed network/mint/decimals, and evidence containing the verified wallet ID and its verification time. Its recorded limitations explicitly say that live token risk is not assessed and settlement is not monitored. There are no mint/RPC checks in this flow; do not interpret `allow` as a safety verdict or approval for mainnet.

Invoices are only `pending` → `expired`, derived at read time from the **database wall clock** (`expires_at <= clock_timestamp()`), without runtime expiry updates or a worker. There is no `paid` status, transaction verification, payment detection, or settlement confirmation—even if someone transfers tokens. Responses always carry `test_mode:true`, `settlement_verification_enabled:false`, and the devnet/no-settlement warning.

Example with a previously verified default wallet and a `write` API key (replace placeholders locally):

```sh
curl -i http://127.0.0.1:8080/v1/invoices \
  -H 'Authorization: Bearer WRITE_API_KEY' \
  -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: devnet-order-123' \
  --data '{"amount":"12.34","description":"Test purchase","external_id":"order-123"}'
```

## Public JSON checkout and capability handling

The authenticated invoice's `checkout_url` points to `GET /v1/checkout/{token}` at the stored `PAYMENT_ORIGIN`. It returns `{"checkout":{...},"mainnet_payments_enabled":false}` as **JSON**, not a checkout UI, HTML page, or QR-code renderer. No Authorization header is required: possession of the full URL is a read-only bearer capability.

The token combines a canonical merchant UUID with **32 random secret bytes** encoded base64url without padding; the UUID alone does not authorize lookup. Unlike hashed API keys, the full capability is **persisted in plaintext in PostgreSQL** so invoice reads and idempotent retries can return the same URL. Treat database/backups and all URL recipients accordingly. The token itself therefore contains a tenant UUID; the public JSON response does not expose internal IDs.

Public checkout exposes only the merchant-name snapshot, recipient, network, mint, decimals, string amounts, reference, customer-facing description, status, expiry, optional `solana_pay_url`, and test/settlement flags and warning. It excludes `external_id`, invoice/merchant/wallet IDs, policy/evidence, creation time, and the checkout token/URL itself. Invalid or unknown tokens and suspended merchants return **404**. An expired invoice remains readable as `expired` with `solana_pay_url:null`; expiry does not revoke read access to the capability. Suspension also suppresses payment URLs on authenticated JWT reads.

The pending invoice's Solana Pay URI is `solana:RECIPIENT?amount=DECIMAL&spl-token=MINT&reference=REFERENCE`. **It does not switch wallet clusters. Manually set the wallet to devnet before using it.** Neither a URI nor a public checkout response is proof of payment.

Never log checkout tokens or capability URLs, including **ingress/reverse-proxy/CDN access logs**, tracing, analytics, error reports, or browser telemetry. Disable or redact access-path logging for `/v1/checkout/` before exposing it. Do not leak links through referrers or shared logs. The API sets `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`; these headers do not sanitize infrastructure logs.

## Validation

From the workspace root:

```sh
cargo test --workspace --locked
cargo test -p zeroclaw-solana-core --features native-http --locked
```

Database-backed integration tests are ignored by default. `tests/schema.rs` exercises constraints and RLS with a non-superuser. `tests/onboarding.rs` exercises tenant access, independent review, rejection/resubmission, concurrent submissions, suspension, API-key limits/revocation, and atomic rollback when audit persistence fails.

`tests/payments.rs` adds **five ignored integration tests** using real Ed25519 signing keys and a restricted runtime role with the wallet/invoice grants above. They cover context-bound/expired/single-use wallet proofs, verified default switching, exact and concurrent idempotent invoices, historical recipient retention, API-key scopes, public capability lookup, expiry/suspension without settlement claims, forced RLS, composite wallet foreign keys, immutable invoice snapshots, and expiry/issuance correctness after confirmed database lock waits. These use deterministic test keys, not customer wallets or live RPC.

Ignored router tests in `src/http.rs` and `src/http/payment_tests.rs` use signed fixture JWTs rather than a live identity provider. They cover onboarding, real wallet-message signatures, proof replay denial, devnet invoice creation, duplicate/missing idempotency headers, forbidden overrides, API-key scopes, public-field privacy, configured-origin enforcement, and original-recipient retention after a wallet change. They also check that mainnet and settlement remain disabled. Run ignored tests explicitly against a dedicated disposable test PostgreSQL environment:

```sh
env DATABASE_URL='postgres://test_admin:REPLACE_ME@127.0.0.1:5432/postgres' \
  cargo test -p solana-payments-hosted --locked -- --ignored
```

SQLx creates and migrates isolated test databases, so the test administrator needs database-creation privileges. These tests also need `CREATE ROLE` and permission to grant/set temporary roles. The schema test rolls role creation back; onboarding/payment tests explicitly remove their generated runtime roles after success. Never use this privileged test account as the serving role or run these tests against production. Schema/RLS tests do not replace an onboarding, wallet-proof, and invoice smoke test with the real OIDC provider, restricted runtime grants, and separate owner/operator identities. Commands and coverage descriptions here are not a claim that validation has passed in your environment.

## Before public release

This milestone is not a claim of production readiness. At minimum:

- Put the plain HTTP listener behind a trusted TLS ingress; keep direct backend/database access private.
- Enforce **per-IP and per-authenticated-principal rate limits**, including signup at the provider and merchant/key creation at the API. The backend currently provides only a 16 KiB request-body limit, a 128-request concurrency limit and load shedding, not rate limiting or abuse prevention.
- Use a real identity provider with verified-email enforcement, the dedicated audience/custom claim configuration above, secure operator provisioning, and tested JWKS rotation/outage behavior.
- Configure encrypted database connectivity as appropriate, least-privilege credentials, managed backups with tested restores, and controlled migration execution.
- Add monitoring/alerting for availability, PostgreSQL failures, authentication failures and review activity; keep tokens, hashes, database credentials, and checkout capability URLs out of logs, including ingress access logs. Audit events currently have no public read API.
- Validate onboarding, raw-message wallet proofs, invoice idempotency, tenant boundaries, and suspension/revocation behavior against the deployed infrastructure. Keep devnet/no-value/no-settlement warnings visible in any separate frontend.

Frontend onboarding, a wallet/checkout UI, live risk assessment, payment detection, settlement, and a separately reviewed mainnet enablement design remain future work. Operator approval alone must not be presented as permission to accept production payments in this release.
