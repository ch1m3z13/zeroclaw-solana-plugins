# Solana Payments

**Tender** is the product name used in the UI. The repository, crates and binary keep
the historical `solana-payments-*` names.

Non-custodial Solana payment tooling: a hosted USDC invoice service with
deployment-level Solana network profiles, an independently deployable frontend,
a shared rule library, and optional ZeroClaw agent adapters.

Devnet remains available for testing; mainnet-beta uses Circle USDC and real
funds. Configure each deployment explicitly with `SOLANA_NETWORK`. Use separate
deployments and databases for devnet and mainnet. Only the reconciliation worker
can mark an invoice `paid`.

## The one payment path

1. A merchant verifies a receiving wallet for the deployment's configured
   network by signing a literal message.
2. The hosted API creates a 30-minute, exact-amount USDC invoice. The
   `solana:` checkout URL is built by `core::pay`, not by the API layer.
3. The independently hosted SPA in `web/` renders the public checkout JSON and
   QR code; its API origin and OIDC endpoints are deployment configuration.
4. The customer verifies the requested network, amount, recipient, and USDC mint
   in their wallet before authorizing a transfer.
5. The hosted worker scans the invoice reference on a trusted RPC endpoint. It
   requires the configured network's genesis hash and `finalized` commitment level,
   then verifies the reference, mint, recipient, amount, slot, block time, and
   transfer itself from the transaction.
6. The worker writes `payment_observations` and settles the invoice:
   - on-time full payment -> `paid`, with a retained receipt;
   - overpayment -> `paid` plus `payment_review_required`;
   - late payment on an unpaid invoice -> `review_required`;
   - a payment after settlement -> stays `paid`, sets the review flag, and keeps
     the first receipt;
   - underpayment -> the observation is stored as evidence; the invoice stays `pending`.
7. `GET /v1/checkout/{token}` and the merchant invoice API return that stored
   status. The SPA only displays it; it never infers settlement.

**The worker must be running for `paid` to happen.** Without it, invoices stay
`pending` until they expire. There is no inline payment detection in `serve` and
no wallet-side confirmation that can substitute for the worker.

## Repository map

| Path | Role |
| --- | --- |
| `core/` | Pure Rust rules: exact amounts, mint decoding, risk scoring, Solana Pay URL construction, plugin RPC transport |
| `hosted/` | The payment product: Axum API, PostgreSQL schema/RLS, invoice storage, network-bound RPC client, verification, reconciliation worker |
| `web/` | Static, hash-routed SPA: configurable API/OIDC endpoints, merchant dashboard, wallet, API keys, invoices, public checkout |
| `deploy/` | VPS deployment: Caddy, PostgreSQL roles, systemd units for API + worker + local test IdP |
| `idp/` | Local **test** OIDC issuer for the demo deployment. Not a production IdP |
| `plugins/` | Optional ZeroClaw agent adapters. They call `core`; they do not settle invoices |
| `e2e/` | Local scripts for the API/UI flow |

Settlement lives in `hosted/src/chain.rs` (bounded RPC transport) and
`hosted/src/verification.rs` (pure transaction verification). `core/src/rpc.rs`
is the plugin transport. They are separate today; merging them is a later
cleanup, not part of the payment contract.

## One rule library

Hosted code depends on `zeroclaw-solana-core` and does not re-implement payment
rules:

- Amounts: `core::amount::ExactAmount` (positive `u64` base units, 6 USDC
  decimals, strict decimal strings, no floating point).
- Solana Pay URL: `core::pay::transfer_request_url`, called from
  `hosted/src/invoice.rs`.
- Network and USDC mint: `core::network::SolanaNetwork` binds each profile to
  its genesis hash, RPC default, and canonical USDC mint. Hosted invoice
  issuance accepts only that profile's fixed USDC mint; this is not live mint
  account scoring or a general token risk verdict.
- Risk scoring: `core::risk::assess_risk` / `RiskConfig`; the plugins call the
  same functions.

The `solana-pay-request` plugin always runs its risk gate. There is no
`risk_check_enabled` switch, no skip parameter, and no host setting that
disables it. An RPC failure refuses to issue a URL.

## Build and test

```bash
cargo build --release -p solana-payments-hosted --locked
cargo test --workspace --locked
cargo test -p zeroclaw-solana-core --features native-http --locked
```

PostgreSQL-backed tests are ignored by default and need a disposable database
with role-creation privileges. See [`hosted/README.md`](hosted/README.md).

WASM plugin components, if you are working on the adapters:

```bash
rustup target add wasm32-wasip2
cargo build -p token-risk-check --target wasm32-wasip2 --release --locked
```

Build each component in its own `cargo build -p` invocation. A combined build
unifies features and fails with a duplicate `execute` symbol.

## Running the hosted service

The `solana-payments-hosted` binary has exactly three modes:

```bash
solana-payments-hosted migrate   # apply embedded SQL migrations
solana-payments-hosted serve     # HTTP API for merchants, operators, checkout
solana-payments-hosted worker    # configured-network reconciliation loop; writes paid
```

`serve` and `worker` are separate units with separate PostgreSQL roles and
environment files. Both require the same `SOLANA_NETWORK` (`devnet` or
`mainnet-beta`). The HTTP role cannot update invoice settlement columns or
the reconciliation queue. The worker role cannot create invoices, API keys,
wallets, memberships, or merchant/onboarding records. Both roles are non-superuser and cannot
`BYPASSRLS`. The worker also calls `getGenesisHash` at startup and on each
reconciliation attempt; an endpoint on a different cluster is refused.

The Zoho Catalyst AppSail image in `deploy/catalyst/` runs `serve`, the local test
IdP and Caddy. It also starts `worker` as a sibling process when
`WORKER_DATABASE_URL` is set. That URL must use the `hosted_worker` role; never give
it the API `DATABASE_URL`, whose table-level invoice/evidence UPDATE makes the
worker refuse to start.

Local sequence (replace `REPLACE_ME` with the role passwords):

```bash
cargo build --release -p solana-payments-hosted --locked
export DATABASE_URL='postgres://hosted_migrator:REPLACE_ME@127.0.0.1:5432/hosted'
./target/release/solana-payments-hosted migrate

# API (also set OIDC_ISSUER, OIDC_AUDIENCE and OIDC_JWKS_URL)
export DATABASE_URL='postgres://hosted_runtime:REPLACE_ME@127.0.0.1:5432/hosted'
export SOLANA_NETWORK='devnet'
export FRONTEND_ORIGIN='http://127.0.0.1:8080'
./target/release/solana-payments-hosted serve

# Worker
export DATABASE_URL='postgres://hosted_worker:REPLACE_ME@127.0.0.1:5432/hosted'
export SOLANA_NETWORK='devnet'
export SOLANA_RPC_URL='https://api.devnet.solana.com'
./target/release/solana-payments-hosted worker
```

For production, set `SOLANA_NETWORK=mainnet-beta` in both API and worker
environments, use a dedicated database and a production-grade mainnet RPC
provider, and configure the mainnet frontend template in
[`web/config.mainnet.example.js`](web/config.mainnet.example.js). Use a managed
OIDC provider; the local demo IdP and the bundled demo deployment script are not
for production mainnet.

The full environment contract and the grants for each role are in
[`hosted/README.md`](hosted/README.md). The VPS deployment, including the API,
worker, and test-IdP systemd units, is in [`deploy/README.md`](deploy/README.md).

## The UI is `web/`

`web/` is a static, hash-routed SPA that can share an origin with the API or be
hosted separately. Configure `apiBase`, OIDC endpoints, and the network in
`web/config.js`; the API's `FRONTEND_ORIGIN` must exactly match the frontend
origin and is also used to bind wallet proofs and checkout links. The backend
allows browser API access only from that configured origin. For a separate
frontend, configure the OIDC provider's callback URL and browser CORS policy too.

Checkout links use the static frontend origin:

```
https://<domain>/#/checkout/<capability-token>
```

It displays `pending`, `paid`, `review_required`, and `expired` exactly as the
API returns them. It does not run a watcher and cannot declare payment. The
public checkout JSON remains `GET /v1/checkout/{token}`; the SPA is a thin
renderer over the REST API. Do not put checkout tokens in access logs,
analytics, or referrer headers.

## Plugins are adapters, not the product

`plugins/token-risk-check` and `plugins/solana-pay-request` remain optional agent
adapters over `core`. `plugins/payment-watch` is parked; it polls a small recent
signature window and can report "paid" on its own, which is not settlement. For
"was this invoice paid?", read the hosted invoice:

- authenticated: `GET /v1/merchants/{merchant}/invoices/{invoice}`
- public: `GET /v1/checkout/{token}`

Do not run `payment-watch` as a second source of truth.

## Parked, without deleting code

These are intentionally not part of the current payment path:

- `plugins/arc-pay-router` — revived only when a live Arc demo is in scope.
- Squads multisig execution — no execute document exists yet. Custody remains T1:
  plugins propose, a wallet disposes.
- Member invites, webhooks, and audit-event read APIs.
- `appwrite.config.json` and the Catalyst/Appwrite helpers — unrelated to this flow.
- `idp/` — a local **test** issuer for the demo deployment, not a production
  identity provider. A real OIDC provider is a drop-in replacement.

The deployment-level profile prevents a request from selecting a different
cluster. Keep devnet testing deployments separate from mainnet production
deployments and databases.

## Trust boundaries

- The API authenticates merchants, verifies wallet control, and stores immutable
  invoice terms.
- The worker checks the configured RPC endpoint's genesis hash, reads
  `finalized` transactions, and verifies the transfer itself.
- The plugins are read-only or unsigned proposals. They never hold keys.
- A `solana:` URL does not switch wallet clusters. Customers must verify the
  requested cluster in their wallet before approving.

## License

MIT. Developed as part of the Solana Foundation Nigeria Grants program; see
[GRANT.md](GRANT.md).
