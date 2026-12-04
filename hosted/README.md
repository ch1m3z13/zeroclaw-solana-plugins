# Hosted Solana USDC invoices

The hosted service is the payment product: a merchant verifies a receiving
wallet for the configured network, creates an exact-amount USDC invoice, and the
API returns a Solana Pay URL built by the shared `core` crate. A separate
reconciliation worker reads finalized transactions and writes settlement status.
The independently deployable SPA in [`web/`](../web/) only displays that status.

Set `SOLANA_NETWORK` explicitly to `devnet` or `mainnet-beta` in both API and
worker environments. Devnet USDC has no monetary value; mainnet invoices use
Circle USDC and involve real funds. Run devnet and mainnet as separate
deployments with separate databases. There is no inline payment detection in
`serve`: **the worker must be running for an invoice to become `paid`.** A
Solana Pay URL or an RPC response is not proof of payment. Paid status is backed
by a persisted, finalized transaction observation.

## What exists

- Managed OIDC authentication with verified-email enforcement; local identities
  are keyed by `(issuer, subject)`.
- Multiple merchants per identity, owner/admin/viewer memberships, and
  owner-authorized approval requests and API-key management.
- Independent operator review with approval, rejection, suspension and notes.
- Random merchant-bound API keys, stored only as SHA-256 hashes, with one-time
  plaintext issuance and revocation.
- Owner-only, literal-message Ed25519 wallet proofs; a verified default
  receiving wallet bound to the deployment's network.
- Exact-amount, immutable 30-minute network-specific USDC invoice snapshots,
  merchant-scoped idempotency, and scoped API-key reads/creation.
- Public bearer-capability JSON checkout plus the static SPA in `web/`.
- A separate reconciliation worker with its own database role.
- Finalized network-bound evidence in `payment_observations`, invoice settlement to
  `paid` or `review_required`, and a retained first receipt.
- PostgreSQL migrations, forced tenant RLS, transactional audit writes,
  liveness/readiness endpoints, bounded bodies and concurrency.

## Settlement model

The worker is the only writer of settlement state.

1. Invoice creation queues a `reconciliation_jobs` row (trigger in migration
   `0004`).
2. The worker claims one due job with a 60-second lease
   (`FOR UPDATE SKIP LOCKED`) and clears any pooled tenant context.
3. It calls `getGenesisHash` and requires the genesis hash for `SOLANA_NETWORK`.
   A different cluster or typo endpoint is refused. This check runs at startup
   and on every reconciliation attempt.
4. It lists signatures for the invoice reference at `finalized` commitment,
   fetches each transaction with `finalized` commitment, and runs the pure
   verifier in `src/verification.rs`.
5. The verifier requires the reference, the configured network's USDC mint, the invoice
   recipient, a positive token amount, and a finalized block time inside the
   invoice window (creation time through expiry plus a retention scan). It
   rejects wrong mints, wrong recipients, wrong references, malformed or
   unsupported transfers, and missing block times.
6. The worker records `payment_observations.classification` as `underpaid`,
   `paid`, `overpaid`, or `late`, then settles the invoice atomically with the
   audit event:
   - on-time full amount -> status `paid`, first receipt retained;
   - overpayment -> status `paid`, `payment_review_required = true`;
   - late payment on an unpaid invoice -> `review_required`;
   - any payment after an invoice was already paid -> status stays `paid` and
     the review flag is set; the first receipt is not replaced;
   - underpayment -> observation retained, invoice stays `pending`.
7. Partial payments are not aggregated. Evidence rows are immutable.
8. Work completes 24 hours after expiry. Late funds are still observed until
   then.

If the worker is stopped, `serve` continues to return `pending` or `expired`.
There is no API path that marks an invoice paid by hand.

`src/chain.rs` is the bounded network-checked RPC transport; `src/verification.rs` is pure
verification. `core/src/rpc.rs` is the plugin transport. They are separate on
purpose; merging them is a later cleanup, not this product.

## Shared rules

The hosted crate depends on `zeroclaw-solana-core`. It does not fork the rules:

- `core::amount::ExactAmount` parses the amount as an unsigned decimal string at
  6 USDC decimals, stores `u64` base units, and formats canonical decimals.
- `core::pay::transfer_request_url` builds the `solana:` URL in
  `src/invoice.rs`.
- `core::network::SolanaNetwork` binds the deployment to a genesis hash and
  canonical USDC mint: devnet USDC on devnet or Circle USDC on mainnet-beta.
- `core::risk::assess_risk` and `RiskConfig` remain the plugin scoring engine.

Hosted invoice creation does not make a live mint/RPC risk call. The policy
snapshot records the fixed network-specific USDC mint and that limitation.

## Identity provider

Use a real managed OIDC provider for any non-demo deployment. Configure a
dedicated API audience and issue RS256-signed access tokens, not frontend ID
tokens. Each token must have:

| Field | Requirement |
| --- | --- |
| Header `alg` | `RS256` only |
| Header `kid` | Nonempty; resolves to an RSA key at `OIDC_JWKS_URL` |
| `iss` | Exact `OIDC_ISSUER`, including any trailing slash |
| `aud` | Includes the dedicated `OIDC_AUDIENCE` |
| `sub` | Nonblank provider subject |
| `exp` | Required; validated with zero clock leeway |
| `nbf` | Optional; validated when present, zero clock leeway |
| `email_verified` | Required top-level JSON boolean `true`, not a string |

If the provider does not put `email_verified` in API access tokens, add it with
the provider's supported custom-claim mechanism from its verified-email state.
Do not derive it from user-editable metadata merely because an email address is
present. Set `OIDC_JWKS_URL` explicitly; discovery is not automatic.

Issuer and JWKS URLs cannot contain credentials or fragments; the issuer cannot
contain a query. JWKS redirects are refused, fetches have a 10-second timeout and
a 256 KiB body limit, and keys are cached for five minutes with refresh throttled
to once per 30 seconds. An expired cache fails closed if refresh fails. Keep host
clocks synchronized and account for key rotation and provider outages.

Operators authenticate with the same verified access-token requirements. Their
authority comes only from the server-configured, comma-separated
`OPERATOR_SUBJECTS` allowlist matched against `sub` under the configured issuer.
Token role claims do not grant operator access and there is no default operator.
An operator cannot review a merchant they created or belong to.

`idp/` in this repository is a local test issuer for the demo deployment. It is
labeled as a demo, generates its keypair in memory, and must not be used as a
production identity provider. A managed provider is a drop-in replacement.

## Configuration

The binary does not load `.env` files. Inject variables through the process
manager or a trusted environment file. Never commit credentials. See
[`config.example`](config.example) for the API template; the worker template is
[`deploy/env.worker.example`](../deploy/env.worker.example).

### API (`serve`)

| Variable | Required/default | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | Required | PostgreSQL URL for the restricted HTTP role (`hosted_runtime`) |
| `BIND_ADDR` | `127.0.0.1:8080` | Plain HTTP listener |
| `SOLANA_NETWORK` | Required | Deployment profile: `devnet` or `mainnet-beta`; use matching API and worker settings |
| `FRONTEND_ORIGIN` | Required | Canonical static frontend origin used in wallet proofs, checkout links, and CORS. HTTPS, except explicit HTTP loopback development hosts |
| `OIDC_ISSUER` | Required | Exact trusted HTTPS issuer |
| `OIDC_AUDIENCE` | Required | Dedicated API audience |
| `OIDC_JWKS_URL` | Required | Trusted HTTPS JWKS endpoint |
| `OPERATOR_SUBJECTS` | Empty | Comma-separated provider subjects; whitespace trimmed. Empty disables operator actions |
| `RUST_LOG` | `solana_payments_hosted=info` | Tracing filter. Never log credentials, authorization headers, or checkout tokens/URLs |

`FRONTEND_ORIGIN` must be an origin such as `https://pay.example.com`, with no
credentials, non-root path, query, or fragment. HTTP is accepted only for
`localhost`, `127.0.0.1`, or `[::1]`. Ports are allowed. A root `/` is
canonicalized away. Set the externally reachable origin; the server does not
infer it from request headers. Changing it invalidates outstanding wallet proofs;
existing invoices retain the origin stored at creation. Browser API requests
are accepted only from this exact origin; the static UI's `apiBase` may point to
a separate API origin.

### Worker (`worker`)

| Variable | Required/default | Meaning |
| --- | --- | --- |
| `DATABASE_URL` | Required | PostgreSQL URL for the restricted reconciliation role (`hosted_worker`) |
| `SOLANA_NETWORK` | Required | Must match the API deployment profile |
| `SOLANA_RPC_URL` | Profile-specific public endpoint | RPC endpoint for the configured network; use a production-grade provider on mainnet. HTTP only for explicit loopback tests |
| `WORKER_POLL_MS` | `1000` | Idle delay between claims, 250..60000 |
| `RUST_LOG` | `solana_payments_hosted=info` | Tracing filter |

The worker requires no OIDC variables and has no "skip settlement" flag.
Startup fails unless `getGenesisHash` matches the configured profile.

## Standalone frontend

The static files in `web/` can be deployed independently from the API. Configure
`web/config.js` with the API origin (`apiBase`), public OIDC client ID and
authorization/token endpoints, callback path, network fallback, and operator
subject used only for UI visibility. Do not put credentials or API keys in the
frontend bundle. Register `https://<frontend-origin>/callback` with the OIDC
provider and allow the frontend origin at the provider's token endpoint.

Set the API's `FRONTEND_ORIGIN` to the exact frontend origin. The API uses it
for CORS, wallet-proof origin binding, and checkout links. CORS allows only that
origin and the required API methods/headers; merchant authorization remains
server-side. The frontend is served from the origin root and uses hash routes,
so configure the static host to serve `index.html` for `/callback`.
`web/config.mainnet.example.js` shows a separate-origin mainnet setup.
The SPA keeps its OIDC access token in tab-scoped `sessionStorage` and clears
legacy persistent token values. This limits persistence across browser sessions,
but the token remains accessible to page JavaScript; deployments needing stronger
XSS isolation should use a backend-for-frontend with an `HttpOnly` session cookie.

## PostgreSQL roles and grants

Run migrations as an owner role, then use two separate restricted logins. The
`deploy/` script creates all three roles with random passwords.

```sql
CREATE ROLE hosted_migrator LOGIN;
CREATE ROLE hosted_runtime LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
CREATE ROLE hosted_worker  LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;

GRANT CONNECT ON DATABASE hosted TO hosted_runtime;
GRANT CONNECT ON DATABASE hosted TO hosted_worker;
```

Inside the `hosted` database, after migrations:

```sql
-- HTTP: merchants, wallets, API keys, invoice creation/reads. No settlement UPDATE.
GRANT USAGE ON SCHEMA public TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.users TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.merchants TO hosted_runtime;
GRANT SELECT, INSERT ON TABLE public.memberships TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.api_keys TO hosted_runtime;
GRANT INSERT ON TABLE public.audit_events TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.wallet_challenges TO hosted_runtime;
GRANT SELECT, INSERT, UPDATE ON TABLE public.receiving_wallets TO hosted_runtime;
GRANT SELECT, INSERT ON TABLE public.invoices TO hosted_runtime;
GRANT SELECT ON TABLE public.payment_observations TO hosted_runtime;

-- Worker: read invoice terms, write evidence, settle only three invoice columns.
GRANT USAGE ON SCHEMA public TO hosted_worker;
GRANT SELECT ON TABLE public.invoices TO hosted_worker;
GRANT SELECT ON TABLE public.merchants TO hosted_worker;
GRANT SELECT ON TABLE public.reconciliation_jobs TO hosted_worker;
GRANT SELECT ON TABLE public.payment_observations TO hosted_worker;
GRANT INSERT ON TABLE public.payment_observations TO hosted_worker;
GRANT INSERT ON TABLE public.audit_events TO hosted_worker;
GRANT UPDATE ON TABLE public.reconciliation_jobs TO hosted_worker;
GRANT UPDATE(status,payment_receipt,payment_review_required)
    ON TABLE public.invoices TO hosted_worker;
```

Adapt names to the deployment. These grants assume fresh restricted roles: audit
inherited and `PUBLIC` privileges. Do not grant blanket table privileges, DELETE,
or membership changes to either runtime role. IDs are application-generated UUIDs,
so no sequence grants are needed.

At startup `serve` rejects a current role that is superuser or `BYPASSRLS`, then
runs `SELECT 1 FROM merchants, receiving_wallets, wallet_challenges, invoices
LIMIT 0` for readiness. That checks table access, not every grant or migration.
The worker does a stricter startup check: it rejects superuser/`BYPASSRLS` and
verifies the table and column grants that allow reconciliation without allowing
invoice terms or evidence to be rewritten. Run `migrate` before either process.

## Running

```bash
# Migrations (owner role)
cargo run -p solana-payments-hosted -- migrate

# API (restricted HTTP role; OIDC_*, SOLANA_NETWORK, FRONTEND_ORIGIN required)
cargo run -p solana-payments-hosted -- serve

# Reconciliation worker (restricted worker role; separate process/unit)
cargo run -p solana-payments-hosted -- worker
```

`serve` does not run migrations. Omitting the argument also starts the server.
`worker` claims at most one job per loop and sleeps `WORKER_POLL_MS` when no job is
due; due work runs immediately. Both handle Ctrl-C/SIGTERM and close their pool.

## Approval and credentials

Creation assigns the caller an `owner` membership on a new `draft` merchant.
There is no member-invite API, no ownership transfer, and no role-change endpoint.
The schema models `admin` and `viewer`, but clients cannot self-assign them.

| Actor and action | Allowed transition |
| --- | --- |
| Owner requests approval | `draft` or `rejected` -> `pending` |
| Independent operator `approve` | `pending` -> `approved` |
| Independent operator `reject` | `pending` -> `rejected` |
| Independent operator `suspend` | `approved` -> `suspended` |
| Independent operator `approve` | `suspended` -> `approved` |

Every operator decision requires a trimmed, nonempty note of at most 2,000
characters. An operator cannot review a merchant they created or belong to.
Other transitions return a conflict. Owners cannot self-approve or resubmit a
suspended merchant. The operator queue lists pending merchants only.

Only owners can issue, list, or revoke their merchant's API keys. Issuance is
allowed before approval but denied while suspended; it does not enable payments.
At most 20 unrevoked keys are allowed. Key names are limited to 80 characters and
merchant names to 120; names are trimmed, nonempty, and free of control characters.

The plaintext `api_key.token` appears only on creation. Later lists contain
metadata and no token or hash. Tokens contain 32 random secret bytes and a merchant
UUID; the backend authenticates the SHA-256 hash of the whole token, not the UUID.
Revocation is idempotent and invalidates later use.

Scopes: `read` allows `GET /v1/merchant`, `GET /v1/invoices`, and
`GET /v1/invoices/{invoice}`; `write` adds `POST /v1/invoices`. Neither grants JWT
management, operator actions, or wallet changes. Suspended merchants' keys are
denied, including previously issued keys.

JWT owners/admins can create invoices through
`/v1/merchants/{merchant}/invoices`; viewers can only read. All membership roles can
read invoices while suspended, but `solana_pay_url` is `null`. Wallet challenges
require an owner and a nonsuspended merchant; listing wallets requires membership.

## REST API

Send exactly one `Authorization: Bearer TOKEN` header. Use a provider access JWT
for merchant-management/operator routes and an issued merchant API key for
`/v1/merchant` and `/v1/invoices`. Bearer tokens are capped at 8,192 bytes. JSON
objects reject unknown fields.

| Method/path | Authentication and behavior |
| --- | --- |
| `GET /health/live` | Public; process liveness |
| `GET /health/ready` | Public; schema probe and configured `network`, `mint`, `decimals`, and `test_mode` |
| `POST /v1/merchants` | Verified JWT; `{"name":"Example Shop"}`; draft + owner |
| `GET /v1/merchants` | Verified JWT; caller's merchants and roles |
| `GET /v1/merchants/{merchant}` | Verified JWT + membership |
| `POST /v1/merchants/{merchant}/approval` | Verified JWT + owner; request review |
| `POST /v1/merchants/{merchant}/api-keys` | Verified JWT + owner; one-time token |
| `GET /v1/merchants/{merchant}/api-keys` | Verified JWT + owner; metadata |
| `DELETE /v1/merchants/{merchant}/api-keys/{key}` | Verified JWT + owner; revoke |
| `POST /v1/merchants/{merchant}/wallet-challenges` | JWT + owner, nonsuspended; `{"address":"..."}` |
| `POST /v1/merchants/{merchant}/wallet-challenges/{challenge}/verify` | Same owner JWT; `{"signature":"BASE58"}`; verified default wallet |
| `GET /v1/merchants/{merchant}/wallets` | JWT + membership |
| `POST /v1/merchants/{merchant}/invoices` | JWT + owner/admin, nonsuspended; `Idempotency-Key` |
| `GET /v1/merchants/{merchant}/invoices` | JWT + membership, including viewer |
| `GET /v1/merchants/{merchant}/invoices/{invoice}` | JWT + membership |
| `POST /v1/invoices` | Merchant API key, `write`; `Idempotency-Key` |
| `GET /v1/invoices` | Merchant API key, `read` or `write` |
| `GET /v1/invoices/{invoice}` | Merchant API key, `read` or `write` |
| `GET /v1/checkout/{token}` | Public read-only bearer capability; JSON, not HTML; suspended merchant -> 404 |
| `GET /v1/merchant` | Merchant API key; bound merchant |
| `GET /v1/operator/merchants` | JWT + server operator allowlist; pending queue |
| `POST /v1/operator/merchants/{merchant}/review` | Independent operator JWT; `{"decision":"approve","note":"..."}`; also `reject`, `suspend` |

List routes accept `?after=UUID` and return
`{"data":[...],"next_cursor":UUID_OR_NULL}`. Pages hold at most 100 items,
ordered by ascending UUID, not creation time.

## Wallet proof flow

1. As owner, `POST /v1/merchants/{merchant}/wallet-challenges` with
   `{"address":"SOLANA_ADDRESS"}`. The address must be canonical base58,
   on-curve, non-weak 32-byte Ed25519; off-curve and program-derived addresses are
   rejected.
2. Sign the returned `challenge.message` as exact raw UTF-8 bytes with the
   wallet's message-signing operation (`signMessage`), not transaction signing.
   Do not reconstruct, JSON-encode, hash, or prefix it. Submit canonical base58 of
   exactly 64 signature bytes.
3. `POST /v1/merchants/{merchant}/wallet-challenges/{challenge}/verify` with
   `{"signature":"BASE58_SIGNATURE"}`. The wallet becomes the default
   receiving wallet only after a successful proof.

Challenges expire after five minutes and are single-use. Creating a challenge
invalidates every prior outstanding challenge for that merchant, even for another
owner or address. The literal message binds the app, canonical origin, merchant,
user, address, configured network, challenge id, nonce, and times. An expired or consumed
challenge returns a conflict; an invalid signature does not switch the wallet.

This proves control, not a transfer or spending authorization. The backend never
receives keys or custody. API keys cannot create proofs or change wallets.
Verifying a new address changes new invoices only; existing recipient snapshots and
idempotent replays are never retargeted.

## Invoice contract

The deployment accepts only its configured network and fixed USDC mint:

| `SOLANA_NETWORK` | USDC mint | Decimals | Funds |
| --- | --- | --- | --- |
| `devnet` | `4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU` | 6 | Test tokens; no monetary value |
| `mainnet-beta` | `EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v` | 6 | Real USDC; financial value |

Clients cannot choose a different network, mint, recipient, precision, policy,
status, or expiry.

Creation takes:
`{"amount":"12.34","description":"Test purchase","external_id":"order-123"}`

- `amount` is a required positive decimal JSON string, not a number: ASCII digits
  with an optional decimal point and at most 6 fractional digits. No signs,
  whitespace, exponent, separators, rounding, or floating point. Excess fractional
  digits, even zeros, are rejected.
- Base-unit range is `1` through `18446744073709551615` (`u64::MAX`), so
  `"0.000001"` through `"18446744073709.551615"`. `amount_base_units` is serialized
  as a JSON string. `amount` is canonical: `"00012.340000"` becomes `"12.34"`.
- `description` is optional, trimmed, at most 500 characters, and customer-facing.
  An empty description is allowed. Do not put private data in it.
- `external_id` is optional, trimmed, nonempty when supplied, at most 120 characters.
  It is internal and not exposed in public checkout. Neither field permits controls.

Both creation routes require exactly one `Idempotency-Key` header: 1 to 128 visible
ASCII characters, no spaces or controls, not trimmed, scoped to the merchant across
JWT and API-key callers. A SHA-256 fingerprint covers normalized base units,
description, and external id; null and empty description differ. `"12.340000"` and
`"12.34"` replay the same invoice when the other fields match.

- First creation: `201` with `idempotent_replay:false`.
- Same key and payload: `200` with `idempotent_replay:true` and the same invoice id,
  checkout URL, reference, recipient and expiry, even after a default-wallet or
  origin change. Authorization, scope, revocation and suspension are still checked.
- Same key, different payload: `409`.

A verified default wallet for the deployment's network is required for a new invoice (otherwise `409`).
Creation snapshots the wallet/recipient, merchant name, amount, random 32-byte
base58 reference, policy, checkout origin, and capability. Those fields are
immutable. Expiry is 30 minutes from a fresh database timestamp after authorization
and lock waits; replay cannot extend it.

The policy fixes the supported USDC mint for the selected deployment; it is not
live token-risk assessment. Authenticated invoices expose the network, mint,
decimals, verified wallet id/time, and explicit limitations. `allow` is not a
general token safety verdict.

Status is stored, not inferred from the clock except for pending expiry:
`pending -> expired` is derived at read time. Only the worker moves an invoice to
`paid` or `review_required`. A paid invoice keeps its receipt and status after
expiry. A review invoice carries `payment_review_required:true`. Responses always
include a network-derived `test_mode`, `settlement_verification_enabled:true`,
and a network-appropriate warning. The flag describes the feature, not worker
liveness or proof of payment.

## Public checkout

The authenticated invoice's `checkout_url` points to the static SPA route
`FRONTEND_ORIGIN/#/checkout/{token}`. The SPA fetches
`GET /v1/checkout/{token}` from its configured `apiBase`; the endpoint returns
JSON, not HTML. No Authorization header is required: possession of the checkout
link is a read-only bearer capability.

The token combines a canonical merchant UUID with 32 random secret bytes encoded
base64url without padding. The UUID alone does not authorize lookup. Unlike API
keys, the full capability is persisted in plaintext in PostgreSQL so reads and
idempotent retries can return the same URL. Treat the database, backups, and every
URL recipient accordingly. The public JSON does not expose the token or internal
ids.

Public checkout exposes the merchant-name snapshot, recipient, network, mint,
decimals, string amounts, reference, customer-facing description, status, expiry,
optional `solana_pay_url`, review flag, and test/settlement flags and warning. It
excludes `external_id`, invoice/merchant/wallet ids, policy/evidence, creation time,
and the token/URL. Invalid or unknown tokens and suspended merchants return `404`.
An expired invoice remains readable as `expired` with `solana_pay_url:null`;
expiry does not revoke the capability. Suspension suppresses payment URLs.

The Solana Pay URI is
`solana:RECIPIENT?amount=DECIMAL&spl-token=MINT&reference=REFERENCE`. It does not
switch wallet clusters. The customer must verify the requested network manually. Neither a
URI nor a checkout response is proof of payment; the worker's persisted observation
is.

Never log checkout tokens or capability URLs: no ingress or reverse-proxy access
logs, CDN logs, tracing, analytics, error reports, or browser telemetry. The API
sets `Cache-Control: no-store`, `Referrer-Policy: no-referrer`, and
`X-Content-Type-Options: nosniff`; those headers cannot sanitize infrastructure
logs.

## Tenant isolation

Migrations enable and force RLS on merchants, memberships, api_keys, audit_events,
wallet_challenges, receiving_wallets, invoices, reconciliation_jobs, and
payment_observations. `users` deliberately has no RLS so the backend can upsert
identities. The trusted backend sets transaction-local `app.user_id`,
`app.merchant_id`, `app.operator`, and (worker only) `app.worker` GUCs after its own
authentication and authorization checks.

These GUCs are not authentication credentials. A database client can set custom
GUCs; never expose SQL or database access to merchants. RLS is defense in depth
alongside application checks. Superusers and `BYPASSRLS` roles bypass even forced
RLS, hence both runtime roles are rejected at startup.

## Validation

From the workspace root:

```bash
cargo test --workspace --locked
cargo test -p zeroclaw-solana-core --features native-http --locked
```

Database-backed tests are ignored by default. `tests/schema.rs` exercises
constraints and RLS with a non-superuser. `tests/onboarding.rs` covers tenant
access, independent review, rejection/resubmission, concurrent submissions,
suspension, API-key limits/revocation, and atomic rollback. `tests/payments.rs`
covers wallet proofs and immutable invoices. `tests/reconciliation_store.rs`
covers lease fencing, observations, settlement, late/duplicate funds, and worker
grants. Router tests in `src/http*` use signed fixture JWTs, not a live provider.

Run them against a disposable test PostgreSQL with database and role creation:

```bash
export DATABASE_URL='postgres://test_admin@127.0.0.1:5432/postgres'
cargo test -p solana-payments-hosted --locked -- --ignored
```

Never use that privileged account as a serving role or against production. Those
tests do not replace a real OIDC smoke test.

## Parked

Not part of this payment path; code is kept, not deleted:

- `plugins/payment-watch` as settlement. It is an advisory recent-signature watcher
  and cannot declare an invoice paid.
- `plugins/arc-pay-router` and multi-chain routing, until a live Arc demo is in scope.
- Squads execution documents; custody remains T1 (propose-only).
- Member invites and membership role management.
- Webhooks and audit-event read APIs.
- `appwrite.config.json` and the Catalyst/Appwrite helpers.
- Production identity-provider work in `idp/`; it is a local test issuer.

## Before public release

- Put the plain HTTP listener behind trusted TLS; keep PostgreSQL private.
- Enforce per-IP and per-principal rate limits. The API has only a 16 KiB body cap,
  128-request concurrency limit, and load shedding.
- Use a real OIDC provider with verified email, a dedicated audience, secure
  operator provisioning, and tested JWKS rotation and outage behavior.
- Configure encrypted database connectivity, least-privilege credentials, managed
  backups with tested restores, and controlled migrations.
- Monitor API and worker availability, PostgreSQL failures, auth failures,
  reconciliation backlog, and review-required invoices.
- Redact `/v1/checkout/*` from ingress access logs and keep tokens, hashes, and
  database credentials out of logs.
- Keep the devnet/no-value warning visible in devnet deployments and the real-funds
  warning visible in mainnet checkouts.
- Use a dedicated mainnet database/deployment, managed OIDC, a production-grade
  RPC provider, alerting for worker/reconciliation failures, and a reviewed
  operational/incident response process before accepting real payments.
- Do not present operator approval as a safety endorsement or payment confirmation.
