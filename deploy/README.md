# Deployment — hosted Solana-payments (devnet)

Deploys the API-only Rust backend, the dev OIDC issuer, and the static UI to a
single Vultr VPS behind Caddy (auto-TLS). This is a **devnet test deployment**:
devnet USDC invoices, public checkout with a Solana Pay QR, owner wallet proof
via Phantom, and operator onboarding. **No mainnet, no settlement, no `paid`
status** — by backend design.

## What runs on the VPS

| Service | Stack | Binds | Public path |
| --- | --- | --- | --- |
| Caddy | Go | `0.0.0.0:80,443` | everything (TLS) |
| Backend | `solana-payments-hosted` (Rust) | `127.0.0.1:8080` | `/v1/*`, `/health/*` |
| IdP | `idp/server.js` (Node, zero deps) | `127.0.0.1:8081` | `/oidc/*` |
| UI | static SPA (`web/`) | (Caddy `file_server`) | `/`, `/#/…`, `/callback` |
| PostgreSQL | 15+ (local) | `127.0.0.1:5432` | (never public) |

The backend validates OIDC access tokens as RS256 JWTs against the issuer's
JWKS and **requires a top-level boolean `email_verified:true`**, exact
`iss`/`aud`/`sub`, and zero clock leeway. The self-hosted `idp/` issues exactly
that, with a demo **Owner** (`owner@demo.dev`) and **Operator**
(`operator@demo.dev`) identity. It is self-contained and free; a real managed
provider (Auth0/Keycloak) is a drop-in swap — see "Using a real IdP" below.

## Prerequisites (you provide)

1. A **Vultr VPS** (2 vCPU / 4 GB / 80 GB is comfortable; 1 vCPU / 2 GB works).
   Ubuntu 22.04/24.04. SSH access for you or me.
2. A **domain** with an `A` record pointing at the VPS IP (Caddy needs a real
   hostname for Let's Encrypt). `pay.example.com` is a good name.
3. Nothing else — Caddy, PostgreSQL, and Node are installed by the script.

## Build + stage (on a build machine, e.g. your laptop)

```sh
# Release backend (static-friendly; x86_64-linux matches Vultr cloud VPS).
cargo build --release -p solana-payments-hosted --locked

# Assemble a staging directory that deploy.sh consumes:
STAGE=/tmp/sp-stage && rm -rf "$STAGE" && mkdir -p "$STAGE"
cp target/release/solana-payments-hosted "$STAGE/"
cp -r idp web "$STAGE/"
cp deploy/Caddyfile deploy/env.backend.example deploy/env.idp.example \
   deploy/solana-payments-idp.service deploy/solana-payments-hosted.service "$STAGE/"
cp deploy/deploy.sh "$STAGE/"
chmod +x "$STAGE/deploy.sh"

# Push it to the VPS:
rsync -az "$STAGE/" you@YOUR_VPS_IP:/root/sp-stage/
ssh you@YOUR_VPS_IP
sudo ./sp-stage/deploy.sh pay.example.com /root/sp-stage
```

`deploy.sh` installs packages, creates the Postgres roles/DB, runs the embedded
migrations, writes the env files (generated DB passwords kept in a root-only
file), installs the systemd units, configures Caddy for the domain, and starts
everything. It is safe to re-run after you drop new `web/`/`idp/` files in
place (just re-copy + `systemctl restart`).

## Verify

```sh
systemctl status solana-payments-hosted solana-payments-idp caddy
curl -s http://127.0.0.1:8080/health/ready     # {"status":"ok","mainnet_payments_enabled":false}
curl -s http://127.0.0.1:8081/oidc/health
curl -s https://pay.example.com/health/ready
curl -s https://pay.example.com/oidc/jwks.json | head
```

Then open `https://pay.example.com` in a browser:

1. **Sign in** → pick **Demo Owner**.
2. **Create merchant** → **Request approval**.
3. (In another tab or after signing out) **Sign in as Demo Operator** →
   **Operator console** → **Approve** with a note.
4. Back as **Owner**: **Connect Phantom** (switch Phantom to **devnet**) →
   **Verify connected wallet**.
5. **Create invoice** (e.g. `25.50`) → copy the **Checkout link**.
6. Open the checkout link: scan the QR with a Phantom on **devnet** (or copy the
   `solana:` URL). The page shows `pending` and a 30-minute countdown; it never
   flips to `paid` (no settlement on this release).

## Using a real IdP instead (optional)

If you want a real managed provider rather than the demo issuer:

1. Create an OIDC application that issues **RS256** API access tokens with a
   **dedicated audience**, and configure it to emit a top-level
   **`email_verified: true`** boolean claim (required — see `hosted/README.md`).
2. Point the backend env at it: `OIDC_ISSUER`, `OIDC_AUDIENCE`, `OIDC_JWKS_URL`.
3. Point the UI's OIDC at it (`web/config.js` → `oidc.authorize`/`token`/
   `client_id`) and wire the SPA to its authorization-code + PKCE flow.
4. Set `OPERATOR_SUBJECTS` to the real operator's provider `sub`.

The demo `idp/` exists so the test deployment is fully self-contained with no
third-party account; swapping it out is the documented production path.

## Security notes (devnet)

- **Test tokens only.** Devnet USDC has no monetary value. No mainnet or
  settlement is enabled in any approval state.
- **Checkout capability URLs are secret.** The backend stores them in plaintext
  in PostgreSQL and treats possession of the URL as read-only authorization.
  Do not put them in logs, analytics, or referrers. For a longer-lived
  deployment, redact `/v1/checkout/*` from access logs (see the note in
  `deploy/Caddyfile`) and keep the DB and backups encrypted.
- **Rate limiting is not implemented** in the backend (only a 16 KiB body cap
  and 128-request concurrency). Fine for a test network; add per-IP /
  per-principal limits before any public, sustained use.
- **DB access stays private.** Only Caddy is publicly reachable; the backend,
  IdP, and PostgreSQL bind to loopback.

## Operations

```sh
# Tail logs
journalctl -u solana-payments-hosted -f
journalctl -u solana-payments-idp -f

# Re-deploy after code changes
rsync -az web/ you@YOUR_VPS_IP:/opt/solana-payments/web/
# (binary changes: re-upload + systemctl restart solana-payments-hosted)

# DB dump (root-only creds)
sudo -u postgres pg_dump -h 127.0.0.1 -U hosted_migrator hosted > hosted.sql

# Stop / start
systemctl stop solana-payments-hosted solana-payments-idp caddy
```

## What is deliberately NOT here

Per the backend's stated scope: no mainnet, no settlement worker / payment
detection, no `paid` status, no rate limiting, no audit-event read API, and no
multi-merchant member invites. Those are future milestones, not omissions in
this UI.
