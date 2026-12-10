# Deployment: hosted devnet demo

Deploys the payment product to one VPS: the Rust API, the reconciliation worker,
the static SPA, and a local **test** OIDC issuer behind Caddy.

This script and local IdP are for a **devnet demo only**. Devnet USDC has no
monetary value. Mainnet is supported by the service's network profile, but this
script is not a production mainnet deployment. The worker must run for an
invoice to become `paid`; stopping it leaves invoices `pending` or `expired`.

## What runs on the VPS

| Service | Stack | Binds | Public path |
| --- | --- | --- | --- |
| Caddy | Go | `0.0.0.0:80,443` | everything (TLS) |
| `solana-payments-hosted serve` | Rust | `127.0.0.1:8080` | `/v1/*`, `/health/*` |
| `solana-payments-hosted worker` | Rust | outbound RPC only | none |
| `idp/server.js` | Node, zero deps | `127.0.0.1:8081` | `/oidc/*` |
| SPA | static `web/` | (Caddy) | `/`, `/#/...`, `/callback` |
| PostgreSQL | 15+ | `127.0.0.1:5432` | never public |

The API and worker are separate systemd units. They share the binary and database,
but use different database logins:

- `hosted_runtime`: merchant, wallet, key and invoice creation/read. No invoice
  settlement UPDATE and no reconciliation queue or evidence access.
- `hosted_worker`: read invoice terms; insert finalized payment evidence and audit
  events; update the lease queue; update only
  `invoices(status, payment_receipt, payment_review_required)`.

Both are `NOSUPERUSER NOBYPASSRLS`. API and worker use the same explicit
`SOLANA_NETWORK`; the worker checks the configured genesis hash at startup and on
every reconciliation attempt.

The OIDC issuer in `idp/` is a local test issuer, not a production IdP. It
generates an in-memory RSA keypair and serves demo Owner/Operator identities.
It refuses to start when `NODE_ENV=production`; stricter redirect and PKCE
checks do not change its passwordless demo identity model. Use a managed OIDC
provider for production authentication.

## Prerequisites

1. A VPS with a public IP: 2 vCPU / 4 GB / 80 GB is comfortable, 1 vCPU / 2 GB
   works. Ubuntu 22.04 or 24.04.
2. A domain whose `A` record points at the VPS. Caddy uses it for Let's Encrypt.
3. Nothing else: `deploy.sh` installs Caddy, PostgreSQL, Node and openssl.

Outbound network access must allow `https://api.devnet.solana.com` (or the devnet
RPC URL you put in `env.worker`).

## Build and stage

Build on a Linux machine matching the VPS architecture (x86_64 here):

```bash
cargo build --release -p solana-payments-hosted --locked

STAGE=/tmp/sp-stage
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp target/release/solana-payments-hosted "$STAGE/"
cp -r idp web "$STAGE/"
cp deploy/Caddyfile \
   deploy/env.backend.example \
   deploy/env.worker.example \
   deploy/env.idp.example \
   deploy/solana-payments-hosted.service \
   deploy/solana-payments-worker.service \
   deploy/solana-payments-idp.service \
   "$STAGE/"
cp deploy/deploy.sh "$STAGE/"
chmod +x "$STAGE/deploy.sh"
```

Push and run:

```bash
rsync -az "$STAGE/" you@YOUR_VPS_IP:/root/sp-stage/
ssh you@YOUR_VPS_IP
cd /root/sp-stage
sudo ./deploy.sh pay.example.com /root/sp-stage
```

`deploy.sh` is safe to re-run. It:

1. installs Caddy, PostgreSQL, Node, OpenSSL and curl;
2. creates the non-root `solanapay` user and copies the binary, IdP and SPA;
3. creates `hosted_migrator`, `hosted_runtime`, `hosted_worker` and the `hosted`
   database (passwords generated once into `/opt/solana-payments/.db-passwords`);
4. runs the embedded migrations as `hosted_migrator`;
5. grants the HTTP and worker roles only the table and column privileges they need;
6. writes `env.backend`, `env.worker`, `env.idp`;
7. installs the three systemd units;
8. configures Caddy for the domain and starts everything.

The three units:

```
solana-payments-hosted.service   serve   HTTP API
solana-payments-worker.service   worker  devnet reconciliation; required for paid
solana-payments-idp.service      Node    local test OIDC issuer
```

## Verify

```bash
systemctl status solana-payments-hosted solana-payments-worker \
                 solana-payments-idp caddy
journalctl -u solana-payments-hosted -n 50 --no-pager
journalctl -u solana-payments-worker  -n 50 --no-pager

curl -s http://127.0.0.1:8080/health/live
curl -s http://127.0.0.1:8080/health/ready
curl -s http://127.0.0.1:8081/oidc/health
curl -s https://pay.example.com/health/ready
curl -s https://pay.example.com/oidc/jwks.json | head
```

The worker log must contain a successful devnet startup line. If it says the
network is wrong, fix `SOLANA_RPC_URL`; do not bypass the check.

`deploy.sh` also rewrites the frontend's `og:image` / `twitter:image` to
`https://${DOMAIN}/og.png`, because link previews require an absolute URL. The
Catalyst entrypoint does the same from `PUBLIC_ORIGIN`, defaulting to
`FRONTEND_ORIGIN` — it is the same fact, so there is nothing extra to set in the
container.

Then open `https://pay.example.com` in a browser:

1. Sign in as **Demo Owner**.
2. Create a merchant and request approval.
3. Sign in as **Demo Operator** and approve with a note.
4. Back as Owner: connect Phantom on **devnet**, verify the wallet.
5. Create an invoice, open its checkout link and scan the QR.
6. Wait for the worker. An on-time full transfer moves the invoice from `pending`
   to `paid`. A late payment moves an unpaid invoice to `review_required`. An
   overpayment stays `paid` and sets the review flag. An underpayment is recorded
   but leaves the invoice `pending`. A transfer after settlement keeps `paid` and
   sets the review flag. The SPA only displays the status the API returns.

If the status stays `pending`, check the worker unit first. Nothing in the API
settles an invoice.

## Zoho Catalyst AppSail

The same `deploy/catalyst/` image can host the full product on Catalyst:

- Caddy binds `:8080`; `serve` listens on `127.0.0.1:9080`, the test IdP on
  `127.0.0.1:9081`.
- Set `WORKER_DATABASE_URL` to the `hosted_worker` connection URL. The entrypoint
  then starts `worker` as a sibling process and includes it in the monitor loop.
- Never set `WORKER_DATABASE_URL` to the API `DATABASE_URL`: the worker's
  startup grant check rejects a role with table-level invoice or evidence UPDATE.
- `SOLANA_NETWORK` and `SOLANA_RPC_URL` must be the same profile; `WORKER_POLL_MS`
  is optional.
- If `WORKER_DATABASE_URL` is unset the image is API/SPA-only and will never mark
  an invoice `paid`. That is a deliberate fallback, not a settlement mode.
- AppSail may run more than one instance. Each starts a reconciler; the
  `FOR UPDATE SKIP LOCKED` lease means only one settles a given job.
- Confirm the worker in AppSail application logs:
  `Solana reconciliation worker started; finalized transfers only`.
  A 502 from the edge can be a cold-start race; retry after the backend binds.

The Catalyst deployment in this repository is stored through the Catalyst API,
not in `catalyst.json`; see the deploy skill for the direct API flow and the
CLI 1.29.1 image-upload bug.

## Operations

```bash
# Logs
journalctl -u solana-payments-hosted -f
journalctl -u solana-payments-worker  -f

# Redeploy static UI after a web/ change
rsync -az web/ you@YOUR_VPS_IP:/opt/solana-payments/web/
ssh you@YOUR_VPS_IP 'chown -R solanapay:solanapay /opt/solana-payments/web'

# Binary or unit change: copy the file, then
sudo systemctl daemon-reload
sudo systemctl restart solana-payments-hosted solana-payments-worker

# Database dump (root-only credentials)
sudo -u postgres pg_dump -h 127.0.0.1 -U hosted_migrator hosted > hosted.sql

# Stop / start
sudo systemctl stop solana-payments-worker solana-payments-hosted \
                        solana-payments-idp caddy
sudo systemctl start solana-payments-hosted solana-payments-worker \
                       solana-payments-idp caddy
```

Restart the worker after changing `SOLANA_RPC_URL`, `WORKER_POLL_MS`, or the
worker database password. There is no hot reload.

## Security notes

- **This deployment is devnet only.** Devnet USDC has no monetary value. The
  mainnet profile requires a separate production deployment.
- **The checkout URL is a capability.** The backend stores it in plaintext in
  PostgreSQL so invoice reads and idempotent retries are stable. Do not put it in
  logs, analytics, or referrers. The Caddy note about redacting `/v1/checkout/*`
  from access logs still applies.
- **Rate limiting is not implemented.** The API has a 16 KiB body cap, a 128
  request concurrency limit, and load shedding. Add per-IP/per-principal limits
  before sustained public use.
- **DB access stays private.** Only Caddy is publicly reachable. The API, worker,
  IdP and PostgreSQL bind to loopback.
- **No signing keys are collected.** Wallet proof is a signed message, not a
  transaction.
- `.db-passwords` is root-only (`0600`). `env.backend`, `env.worker`, and
  `env.idp` are `0600` and owned by `solanapay`. Do not commit them.

## Production mainnet deployment

The automated `deploy.sh` flow above deliberately installs the demo IdP and
devnet templates. Do not use it as-is for real funds. For a production deployment:

- use the mainnet templates `env.backend.mainnet.example` and
  `env.worker.mainnet.example` with `SOLANA_NETWORK=mainnet-beta` in both API and
  worker environments;
- use a dedicated database and managed OIDC provider; do not deploy `idp/`;
- use a production-grade mainnet RPC provider and monitor worker health,
  reconciliation backlog, and payment-review cases;
- apply migrations as an owner, then grant the separate least-privilege
  `hosted_runtime` and `hosted_worker` roles as described in `hosted/README.md`;
- deploy `web/` as a static site independently from the API. Configure
  `web/config.js` using `web/config.mainnet.example.js`, register the frontend
  callback at the OIDC provider, set API `FRONTEND_ORIGIN` to the exact static
  site origin, and configure provider-side token endpoint CORS;
- redact checkout paths/tokens from all API, proxy, CDN, and browser telemetry.

The worker refuses RPC endpoints whose genesis hash does not match the selected
profile. The frontend displays a real-funds warning on mainnet checkout; customers
must still confirm the network, amount, and recipient in their wallet.

## Parked, not deployed

The demo units start the invoice product only. These are not part of the deployment:
- `plugins/payment-watch` as a settlement source (the worker is the only one);
- `plugins/arc-pay-router` / multi-chain routing;
- Squads execution;
- member invites, webhooks, audit-event read APIs;
- `appwrite.config.json` / Catalyst Appwrite helpers.

`idp/` is deployed as a **local test issuer** for the demo. For real onboarding,
point the backend at a managed OIDC provider and remove the IdP unit.

Mainnet stays off until this devnet loop is the one described in the root README,
`hosted/README.md`, and these units.
