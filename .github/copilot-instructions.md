# Copilot instructions

## Repository purpose

This is a Cargo workspace for Solana payment tooling. The current product is the
hosted devnet USDC invoice service:

- `core/` contains shared, mostly pure Rust payment rules and types.
- `hosted/` is the Axum API, PostgreSQL store, OIDC authentication, wallet
  verification, reconciliation worker, and migrations.
- `web/` is a static hash-routed SPA that renders server-returned checkout state.
- `plugins/` contains optional ZeroClaw WASM tool adapters. Plugins must not be
  treated as invoice settlement or custody components.
- `wit/v0/` contains the WIT interfaces used by plugin components.
- `deploy/` contains Caddy, systemd, and Catalyst/AppSail deployment material.

The hosted service supports deployment-level `devnet` and `mainnet-beta`
profiles. Devnet USDC has no monetary value; mainnet invoices use Circle USDC
and involve real funds. Keep these profiles in separate deployments and
databases. The `serve` process creates and reads invoices; only the separate
`worker` process can set settled invoice state. Do not add inline settlement or
make the browser infer payment.

## Build and test

Run the normal workspace checks from the repository root:

```bash
cargo test --workspace --locked
cargo test -p zeroclaw-solana-core --features native-http --locked
cargo fmt --all -- --check
```

CI also checks hosted formatting separately:

```bash
cargo fmt -p solana-payments-hosted -- --check
```

For a single Rust unit test, use its package and test name:

```bash
cargo test -p zeroclaw-solana-core parses_usdc_exactly_and_formats_canonically
```

Filter syntax is supported for broader selections:

```bash
cargo test -p solana-payments-hosted pagination
cargo test -p solana-payments-hosted --test payments wallet
cargo test -p solana-payments-hosted --lib http
```

Use `--offline` for package-level host tests when network access is not needed:

```bash
cd core && cargo test --offline
cd plugins/token-risk-check && cargo test --offline
cd plugins/solana-pay-request && cargo test --offline
```

Most hosted unit tests and integration tests do not require PostgreSQL. Tests
marked `ignore` require a disposable PostgreSQL database with database, role,
and RLS setup privileges. Run the complete ignored suite only against a
throwaway privileged test database:

```bash
export DATABASE_URL='postgres://test_admin@127.0.0.1:5432/postgres'
cargo test -p solana-payments-hosted --locked -- --ignored
```

Never use the privileged test account as a serving role or against production.

Build WASM components by installing the target and building every plugin in its
own Cargo invocation:

```bash
rustup target add wasm32-wasip2
cargo build --release --locked --target wasm32-wasip2 -p token-risk-check
cargo build --release --locked --target wasm32-wasip2 -p solana-pay-request
cargo build --release --locked --target wasm32-wasip2 -p payment-watch
cargo build --release --locked --target wasm32-wasip2 -p arc-pay-router
```

Do not combine plugin builds into one `cargo build -p a -p b` invocation. Feature
unification can re-enable `token-risk-check` component exports and produce
duplicate WIT export symbols.

## Hosted service architecture

The hosted binary has three explicit modes:

```bash
solana-payments-hosted migrate
solana-payments-hosted serve
solana-payments-hosted worker
```

The default no-argument behavior starts `serve`. `serve` does not apply
migrations.

- `hosted/src/http.rs` defines routes and HTTP security middleware.
- `hosted/src/store.rs` owns merchant, wallet, API-key, and invoice application
  operations.
- `hosted/src/auth.rs` validates OIDC JWT access tokens and verified-email claims.
- `hosted/src/wallet.rs` and `hosted/src/keys.rs` implement wallet proofs and
  merchant bearer-key behavior.
- `hosted/src/invoice.rs` creates immutable 30-minute invoice snapshots and
  delegates amount and Solana Pay URL rules to `core`.
- `hosted/src/chain.rs` is the bounded devnet RPC transport.
- `hosted/src/verification.rs` is the pure transaction verifier.
- `hosted/src/worker.rs` leases reconciliation jobs and advances settlement.
- `hosted/src/reconciliation_store.rs` fences worker leases and persists evidence.

The worker checks the configured Solana genesis hash at startup and for every
attempt, and requires finalized transactions. `payment_observations` is evidence;
only the worker is allowed to settle invoices. Partial payments are not
aggregated. First receipts are retained if later observations arrive.

PostgreSQL migrations enable forced RLS and application transaction-local
merchant/user/worker GUCs. The HTTP and worker roles are separate, non-superuser,
non-BYPASSRLS roles with separate table and column privileges. Preserve these
trust boundaries when changing store or schema behavior. A migration is embedded
through `hosted/src/lib.rs` and `hosted/migrations/`.

The binary does not load `.env` files. Configuration comes from process
environment variables. API and worker require the same `SOLANA_NETWORK`
(`devnet` or `mainnet-beta`). `serve` also requires OIDC issuer/audience/JWKS
settings and canonical `FRONTEND_ORIGIN`; the worker requires `DATABASE_URL`
and a matching Solana RPC endpoint. Do not log authorization headers or
checkout capability URLs.

## Shared rules and plugin conventions

Keep payment rules in `core/`, not duplicated in `hosted/` or plugin crates.
Hosted code uses:

- `core::amount::ExactAmount` for positive base units and strict decimal strings.
- `core::pay::transfer_request_url` for Solana Pay URLs.
- `core::network::SolanaNetwork` binds each profile to its genesis hash,
  default RPC URL, and canonical USDC mint. Hosted invoice issuance accepts only
  the configured profile's fixed USDC mint; this is not live mint-risk scoring.
- `core::risk::assess_risk` and `RiskConfig` for plugin risk scoring.

The core crate is host- and WASM-compatible without network dependencies on the
default host build. Tests should use `RpcClient::with_transport` and
`MockTransport`; do not make host tests depend on live Solana RPC or the WASM
toolchain.

Plugin `src/lib.rs` files are thin WIT/component shims. Implement behavior in
`src/<domain>.rs` or `core/`. Plugin components fail closed on RPC or decode
errors. `payment-watch` is advisory, not settlement; `arc-pay-router` is parked.
Preserve the propose-only custody model: plugins return URLs or proposals, never
keys or signed/executed transactions.

Keep plugin behavior and metadata aligned across `src/`, `README.md`, and
`manifest.toml` when making a plugin change.

## Web and API conventions

`web/` is framework-free static JavaScript and CSS. It uses hash routing and can
be deployed separately from the API. Configure `apiBase`, OIDC endpoints, and
network in `web/config.js`; API `FRONTEND_ORIGIN` must exactly match the frontend
origin and controls CORS, wallet-proof origin binding, and checkout-link host.
The UI renders status returned by `GET /v1/checkout/{token}` and must not infer,
poll for, or write paid state.

Axum JSON request structs should continue to reject unknown fields. Authentication
and authorization must remain server-side and tenant-scoped. Public checkout
tokens are bearer capabilities and must not be exposed in logs or analytics.

## Before opening a change

- Run the smallest relevant package/test target during development, then the
  workspace test and native core RPC test for repository-wide changes.
- Run formatting with `cargo fmt --all -- --check`.
- Keep new hosted database behavior consistent with migrations, RLS, role grants,
  and startup role checks.
- Mainnet requires a dedicated database/deployment, managed OIDC, a production
  RPC provider, and an explicit real-funds warning; never use the demo IdP or
  devnet deployment script for production.
- Update the relevant README and manifest when behavior or plugin metadata changes.
