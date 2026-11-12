# Solana Payments

**Non-custodial Solana payment tooling, evolving into a standalone hosted platform for multiple merchants.**

## Hosted platform: devnet wallets and invoices

The standalone API-only Rust/PostgreSQL backend in [`hosted/`](hosted/README.md)
now includes owner-signed receiving-wallet proofs, exact-amount devnet USDC
invoices with idempotent creation, scoped API-key access, and public **JSON
checkout, not a UI**. Managed OIDC onboarding, independent operator approval,
forced tenant RLS, and transactional audit events remain in place.

**Mainnet remains disabled in every approval state.** Nonsuspended merchants can
create devnet invoices in any approval state after verifying a default wallet.
The fixed devnet allowlist is not live mint/RPC risk assessment; test tokens have
no monetary value. There is no dashboard, wallet UI, settlement worker, payment
verification, or `paid` status: invoices only render `pending` → `expired`.
No signing keys are collected. Existing deployments need `PAYMENT_ORIGIN`,
migrations `0002`/`0003`, and additional restricted runtime grants. Start with the
[setup and interface guide](hosted/README.md) and [configuration template](hosted/config.example).

## Existing ZeroClaw integrations

The four WASM plugins for the [ZeroClaw](https://github.com/zeroclaw-labs/zeroclaw)
AI agent runtime remain available as integrations, not a requirement for the hosted
backend. They use a shared Rust core and return read-only results or unsigned
payment artifacts.

Originally built for the [Solana Foundation Nigeria Grants](https://superteam.fun/earn/grants/solana-foundation-nigeria-grants/)
(Superteam Nigeria), advancing **Payments** (Solana Pay P2P + commerce) and
**Developer Tooling**.

## Why this matters

AI agents are starting to move money. The default is dangerous: an agent that can
sign transactions can be prompted into sending funds to a scam token, a drained wallet,
or a malicious contract. This project is a **payment safety layer** that sits between
the agent and the chain:

- **Token-risk assessment.** Tokens are scored green/amber/red from available on-chain
  and external data (mint authority, freeze authority, Token-2022 extensions, holder
  concentration, LP status). These heuristics are not a guarantee of token safety.
- **The agent never holds the keys.** Plugins return *unsigned proposals* only. A human or a
  Squads multisig disposes. Custody stays T1 — "the agent proposes, the multisig disposes."
- **Safety work remains.** The legacy payment plugin permits disabling its risk check,
  some risk lookups fall back to defaults, and the watcher is not production-grade
  settlement verification. The hosted backend does not expose these legacy payment
  operations; payment correctness and trusted policy enforcement must be completed
  before live payments are enabled.

## The four plugins

| Plugin | Tier | What it does |
|--------|------|-------------|
| [`token-risk-check`](plugins/token-risk-check/) | T0 | Check SPL token risk from on-chain data |
| [`solana-pay-request`](plugins/solana-pay-request/) | T1 | Generate Solana Pay URLs, gated on risk |
| [`payment-watch`](plugins/payment-watch/) | T0 | Watch an address for expected payments |
| [`arc-pay-router`](plugins/arc-pay-router/) | T1 | Propose multi-chain routes via Arc (Solana ↔ EVM) |

## Target workflow: a risk-checked payment terminal

1. DM your agent *"charge table 4 for 25 USDC"*
2. `solana-pay-request` calls `token-risk-check` on USDC → green
3. A QR code appears in chat with a `solana:` URL
4. Customer scans → their wallet builds the tx with a fresh blockhash → pays
5. `payment-watch` detects the payment → agent confirms: *"Invoice #412 paid"*

`arc-pay-router` extends this to multi-chain: route SOL on Solana to USDC on Ethereum
through Arc's unified balance + quote API, still gated by the same risk engine on the
Solana leg and still T1 (propose-only).

## Architecture

```
hosted/                  # API-only Axum/PostgreSQL devnet invoice backend
├── src/                 # OIDC, onboarding, wallet proofs, invoices, JSON checkout
├── migrations/          # Schema + forced tenant RLS + immutable invoice snapshots
└── tests/               # Isolation, onboarding, wallet and invoice lifecycle tests

core/                    # Shared Rust primitives
├── amount.rs           # Exact decimal-string / integer-base-unit amounts
├── rpc.rs              # Pluggable RPC; optional native HTTP, waki on wasm
├── mint.rs             # SPL Token + Token-2022 TLV decoding
├── risk.rs             # Risk scoring engine (green/amber/red)
├── pay.rs              # Solana Pay URL construction
├── tx.rs               # Transaction assembly
├── encoding.rs         # bs58/base64 helpers
├── accounts.rs         # ATA derivation + pubkey validation
├── arc.rs              # Arc multi-chain client (new in this grant cycle)
└── types.rs            # Shared types

plugins/
├── token-risk-check/   # T0 — reads on-chain data, returns risk
├── solana-pay-request/ # T1 — generates solana: URL, gates on risk
├── payment-watch/      # T0 — polls for payment confirmation
└── arc-pay-router/     # T1 — multi-chain route proposal via Arc
```

Each plugin follows the `redact-text` reference layout:
```
src/[domain].rs    # pure logic, no wasm deps — host-testable
src/lib.rs         # thin #[cfg(target_family = "wasm")] shim
tests/             # host-run integration tests
manifest.toml      # name, version, wasm_path, capabilities, permissions
README.md          # what it does, config keys, custody tier, threat model
```

## Build & test

```bash
# Run from the repository root. Dependencies must be downloaded on first use.
# Normal host tests need no WASM toolchain, live RPC, or PostgreSQL.
cargo test --workspace --locked

# Native HTTP transport tests use local HTTP fixtures, not live RPC.
cargo test -p zeroclaw-solana-core --features native-http --locked

# PostgreSQL tests require a disposable test administrator connection.
# See hosted/README.md for DATABASE_URL and privilege requirements.
cargo test -p solana-payments-hosted --locked -- --ignored

# WASM components
rustup target add wasm32-wasip2
cargo build -p <plugin> --target wasm32-wasip2 --release --locked

# Build every plugin component (one invocation each — see note below)
for p in token-risk-check solana-pay-request payment-watch arc-pay-router; do
  cargo build -p "$p" --target wasm32-wasip2 --release --locked
done
```

CI runs workspace tests, native HTTP tests, PostgreSQL-backed onboarding tests, and a
wasm-component build job that compiles all four plugins (see `.github/workflows/ci.yml`).
The root workspace lockfile is tracked.

## Custody design

| Tier | Plugins | What | Why safe |
|------|---------|------|----------|
| **T0** | token-risk-check, payment-watch | Read-only | No keys, no signing, no fund movement |
| **T1** | solana-pay-request, arc-pay-router | Build URL / propose route | Returns unsigned artifact only — wallet/multisig signs |

T2 (sign and submit) is intentionally not implemented. The best pattern is
"the agent proposes, a Squads multisig disposes."

## Open source

MIT licensed. This project is being developed in the open as part of the
Solana Foundation Nigeria Grants program. See [GRANT.md](GRANT.md) for the
milestone plan and funding use.

## What fought us on wasm32-wasip2

- `solana-sdk` / `solana-client` won't compile for wasm32-wasip2 inside a WIT component.
- Used `waki` (blocking `wasi:http`) + `serde_json` + `bs58` instead. No `solana-sdk`
  dependency at all — mint decoding and transaction assembly are hand-rolled from raw
  on-chain bytes.
- Token-2022 TLV parsing hand-rolled (spl-token-2022 won't compile clean for wasm).
- `RpcClient::new` uses `waki` on WASM and a bounded, redirect-disabled HTTP client
  on native builds with the `native-http` feature. Without that feature native
  callers must inject a transport via `RpcClient::with_transport`.
- The native HTTP client is blocking; call it from blocking code, not directly on
  an async executor thread.
- Build plugin components **one `cargo build -p` at a time**. A combined
  `cargo build -p token-risk-check -p solana-pay-request` unifies features across the
  dependency graph, re-enabling `token-risk-check`'s default `component` feature where
  `solana-pay-request` depends on it with `default-features = false`, and the link fails
  with `duplicate symbol: zeroclaw:plugin/tool@0.1.0#execute`. Host tests never catch this
  because the shims are behind `#[cfg(target_family = "wasm")]`.

## License

MIT
