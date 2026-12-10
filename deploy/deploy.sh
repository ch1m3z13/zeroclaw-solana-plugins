#!/usr/bin/env bash
#
# VPS setup for the hosted Solana-payments devnet deployment.
# Run as root (or with sudo) on the VPS, AFTER staging the build artifacts.
#
# Usage:
#   sudo ./deploy.sh <DOMAIN> <STAGE_DIR>
#
#   <DOMAIN>    public host, e.g. pay.example.com (A record must point at this VPS)
#   <STAGE_DIR> local directory containing:
#                 solana-payments-hosted   (the release binary)
#                 idp/                     (server.js)
#                 web/                     (the SPA)
#                 Caddyfile, env.backend.example, env.worker.example, env.idp.example
#                 solana-payments-{hosted,worker,idp}.service
#
# What it does (idempotent where practical):
#   1. Installs caddy, postgresql, node.
#   2. Creates a non-root user `solanapay`.
#   3. Creates PostgreSQL roles hosted_migrator (schema owner),
#      hosted_runtime (HTTP, least privilege) and hosted_worker
#      (reconciliation, invoice settlement columns only), plus `hosted`.
#   4. Runs the embedded migrations as hosted_migrator.
#   5. Grants the two restricted runtime roles their table/column privileges.
#   6. Writes env files (API, worker, IdP) with generated DB passwords.
#   7. Installs systemd units; configures Caddy for <DOMAIN>.
#   8. Starts the API, the reconciliation worker, the IdP and Caddy.
#
set -euo pipefail

DOMAIN="${1:?usage: deploy.sh <DOMAIN> <STAGE_DIR>}"
STAGE="${2:?usage: deploy.sh <DOMAIN> <STAGE_DIR>}"
APP=/opt/solana-payments
RUNUSER=solanapay

echo "==> [1/9] Installing system packages (caddy, postgresql, nodejs)..."
export DEBIAN_FRONTEND=noninteractive
apt-get update -y
apt-get install -y caddy postgresql postgresql-client nodejs openssl curl

NODE_MAJOR="$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)"
if [ "${NODE_MAJOR}" -lt 18 ]; then
  echo "    Node ${NODE_MAJOR} too old; installing Node 20 via NodeSource..."
  curl -fsSL https://deb.nodesource.com/setup_20.x | bash -
  apt-get install -y nodejs
fi

echo "==> [2/9] Ensuring app user and directory..."
id -u "${RUNUSER}" &>/dev/null || useradd --system --create-home --shell /usr/sbin/nologin "${RUNUSER}"
mkdir -p "${APP}/idp" "${APP}/web"
cp "${STAGE}/solana-payments-hosted" "${APP}/solana-payments-hosted"
cp "${STAGE}/idp/server.js"          "${APP}/idp/server.js"
cp -r "${STAGE}/web/."               "${APP}/web/"
# Link previews need absolute URLs, and the card describes the product rather
# than an invoice: hash routes never reach a crawler.
sed -i -e "s#content=\"/og.png\"#content=\"https://${DOMAIN}/og.png\"#g" "${APP}/web/index.html"
chmod 0755 "${APP}/solana-payments-hosted"
chown -R "${RUNUSER}:${RUNUSER}" "${APP}"

echo "==> [3/9] Configuring PostgreSQL (roles + database)..."
# Generate strong credentials; keep them in a root-only file.
PASSFILE="${APP}/.db-passwords"
if [ ! -f "${PASSFILE}" ]; then
  MIGRATOR_PASS="$(openssl rand -base64 24 | tr -d '/+=' | cut -c1-32)"
  RUNTIME_PASS="$(openssl rand -base64 24 | tr -d '/+=' | cut -c1-32)"
  WORKER_PASS="$(openssl rand -base64 24 | tr -d '/+=' | cut -c1-32)"
  {
    echo "hosted_migrator='${MIGRATOR_PASS}'"
    echo "hosted_runtime='${RUNTIME_PASS}'"
    echo "hosted_worker='${WORKER_PASS}'"
  } > "${PASSFILE}"
  chmod 0600 "${PASSFILE}"
fi
# shellcheck disable=SC1090
. "${PASSFILE}"
# Upgrade an existing deployment whose password file predates the worker role.
if [ -z "${WORKER_PASS:-}" ]; then
  WORKER_PASS="$(openssl rand -base64 24 | tr -d '/+=' | cut -c1-32)"
  echo "hosted_worker='${WORKER_PASS}'" >> "${PASSFILE}"
fi

# (Re)create the roles and database idempotently. Neither runtime role is a
# superuser or has BYPASSRLS; each starts with no table privileges.
sudo -u postgres psql -v ON_ERROR_STOP=1 <<SQL
DO \$\$
BEGIN
   IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname='hosted_migrator') THEN
      CREATE ROLE hosted_migrator LOGIN;
   END IF;
   IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname='hosted_runtime') THEN
      CREATE ROLE hosted_runtime LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
   END IF;
   IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname='hosted_worker') THEN
      CREATE ROLE hosted_worker LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
   END IF;
END
\$\$;
ALTER ROLE hosted_migrator PASSWORD '${MIGRATOR_PASS}';
ALTER ROLE hosted_runtime  PASSWORD '${RUNTIME_PASS}';
ALTER ROLE hosted_worker   PASSWORD '${WORKER_PASS}';
SQL
sudo -u postgres psql -tAc "SELECT 1 FROM pg_database WHERE datname='hosted'" | grep -q 1 \
  || sudo -u postgres psql -c "CREATE DATABASE hosted OWNER hosted_migrator"
sudo -u postgres psql -v ON_ERROR_STOP=1 <<SQL
GRANT CONNECT ON DATABASE hosted TO hosted_runtime;
GRANT CONNECT ON DATABASE hosted TO hosted_worker;
SQL

echo "==> [4/9] Running embedded migrations (as hosted_migrator)..."
cd "${APP}"
DATABASE_URL="postgres://hosted_migrator:${MIGRATOR_PASS}@127.0.0.1:5432/hosted" \
  "${APP}/solana-payments-hosted" migrate

echo "==> [5/9] Granting least-privilege runtime access..."
# HTTP role: merchant/invoice reads and writes, no invoice settlement UPDATE and
# no reconciliation queue or payment-evidence access.
sudo -u postgres psql -v ON_ERROR_STOP=1 <<SQL
\c hosted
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
-- Worker role: read invoice terms, write finalized observations, settle only the
-- three invoice columns allowed by 0004, and maintain its own lease queue.
GRANT USAGE ON SCHEMA public TO hosted_worker;
GRANT SELECT ON TABLE public.invoices TO hosted_worker;
GRANT SELECT ON TABLE public.merchants TO hosted_worker;
GRANT SELECT ON TABLE public.reconciliation_jobs TO hosted_worker;
GRANT SELECT ON TABLE public.payment_observations TO hosted_worker;
GRANT INSERT ON TABLE public.payment_observations TO hosted_worker;
GRANT INSERT ON TABLE public.audit_events TO hosted_worker;
GRANT UPDATE ON TABLE public.reconciliation_jobs TO hosted_worker;
GRANT UPDATE(status,payment_receipt,payment_review_required) ON TABLE public.invoices TO hosted_worker;
SQL

echo "==> [6/9] Writing environment files..."
sed -e "s#<DOMAIN>#${DOMAIN}#g" \
    -e "s#<DBPASS>#${RUNTIME_PASS}#g" \
    "${STAGE}/env.backend.example" > "${APP}/env.backend"
sed -e "s#<WORKERPASS>#${WORKER_PASS}#g" \
    "${STAGE}/env.worker.example" > "${APP}/env.worker"
sed -e "s#<DOMAIN>#${DOMAIN}#g" \
    "${STAGE}/env.idp.example" > "${APP}/env.idp"
chmod 0600 "${APP}/env.backend" "${APP}/env.worker" "${APP}/env.idp"
chown "${RUNUSER}:${RUNUSER}" "${APP}/env.backend" "${APP}/env.worker" "${APP}/env.idp"

echo "==> [7/9] Installing systemd units..."
cp "${STAGE}/solana-payments-idp.service"     /etc/systemd/system/
cp "${STAGE}/solana-payments-hosted.service"  /etc/systemd/system/
cp "${STAGE}/solana-payments-worker.service"  /etc/systemd/system/

echo "==> [8/9] Configuring Caddy for ${DOMAIN}..."
# Best-effort registrable domain for the ACME email (last two labels).
REGDOMAIN="$(echo "${DOMAIN}" | awk -F. '{ if (NF>=2) print $(NF-1)"."$NF; else print $0 }')"
ACME_EMAIL="admin@${REGDOMAIN}"
cp "${STAGE}/Caddyfile" /etc/caddy/Caddyfile
# Inject DOMAIN + ACME_EMAIL into Caddy's environment via a systemd drop-in.
mkdir -p /etc/systemd/system/caddy.service.d
cat > /etc/systemd/system/caddy.service.d/override.conf <<EOF
[Service]
Environment=DOMAIN=${DOMAIN}
Environment=ACME_EMAIL=${ACME_EMAIL}
EOF
export DOMAIN="${DOMAIN}" ACME_EMAIL="${ACME_EMAIL}"
caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile

echo "==> [9/9] Reloading systemd and starting services..."
systemctl daemon-reload
systemctl enable --now postgresql
systemctl enable --now caddy
systemctl restart caddy
systemctl enable --now solana-payments-idp
systemctl enable --now solana-payments-hosted
systemctl enable --now solana-payments-worker

sleep 3
echo
echo "====================  DEPLOY SUMMARY  ===================="
echo "  Domain : https://${DOMAIN}"
echo "  App dir: ${APP}"
echo "  DB creds (root-only): ${PASSFILE}"
echo
echo "Verify (from the VPS):"
echo "  systemctl status solana-payments-hosted solana-payments-worker solana-payments-idp caddy"
echo "  journalctl -u solana-payments-worker -n 50 --no-pager"
echo "  curl -s http://127.0.0.1:8080/health/ready"
echo "  curl -s http://127.0.0.1:8081/oidc/health"
echo "  curl -s https://${DOMAIN}/health/ready"
echo "  curl -s https://${DOMAIN}/oidc/jwks.json | head"
echo "Then open https://${DOMAIN} in a browser and sign in."
echo
echo "NOTE: Let's Encrypt may take ~30s to issue the certificate."
echo "      DNS for ${DOMAIN} must point to this VPS first."
echo "================================================================"
