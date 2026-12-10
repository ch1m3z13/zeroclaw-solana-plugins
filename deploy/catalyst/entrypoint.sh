#!/bin/sh
# Starts the API, the IdP, and (when configured) the settlement worker, then runs
# Caddy as the foreground process.
# The worker is optional so the same image can run API-only. It MUST use
# WORKER_DATABASE_URL (the hosted_worker role), never the API DATABASE_URL: the
# worker startup check refuses a role with table-level invoice/evidence UPDATE.
# If any child dies, the container exits so the orchestrator restarts it.
# POSIX sh compatible (dash).
set -u

# In-container topology (overridable via env).
BIND_ADDR="${BIND_ADDR:-127.0.0.1:9080}"
IDP_BIND="${IDP_BIND:-127.0.0.1:9081}"
export BIND_ADDR IDP_BIND

# Link previews have to be absolute URLs. The public origin is a deploy fact,
# not a build fact, and the API already requires it in FRONTEND_ORIGIN. Fall back
# to that instead of introducing another variable to get wrong. The substitution
# is idempotent: after it runs the relative value is gone.
PUBLIC_ORIGIN="${PUBLIC_ORIGIN:-${FRONTEND_ORIGIN:-}}"
if [ -n "${PUBLIC_ORIGIN}" ] && [ -f /app/web/index.html ]; then
  sed -i "s#content=\"/og.png\"#content=\"${PUBLIC_ORIGIN}/og.png\"#g" /app/web/index.html
fi

/app/solana-payments-hosted serve &
BACKEND_PID=$!

node /app/idp/server.js &
IDP_PID=$!

WORKER_PID=""
if [ -n "${WORKER_DATABASE_URL:-}" ]; then
  DATABASE_URL="$WORKER_DATABASE_URL" \
  SOLANA_NETWORK="${SOLANA_NETWORK:-devnet}" \
  SOLANA_RPC_URL="${SOLANA_RPC_URL:-https://api.devnet.solana.com}" \
  WORKER_POLL_MS="${WORKER_POLL_MS:-1000}" \
  /app/solana-payments-hosted worker &
  WORKER_PID=$!
else
  echo "settlement worker not started: WORKER_DATABASE_URL is unset" >&2
fi

caddy run --config /etc/caddy/Caddyfile &
CADDY_PID=$!

if [ -n "$WORKER_PID" ]; then
  # Monitor loop: exit as soon as any child, including the worker, dies.
  while kill -0 "$BACKEND_PID" 2>/dev/null \
     && kill -0 "$IDP_PID" 2>/dev/null \
     && kill -0 "$WORKER_PID" 2>/dev/null \
     && kill -0 "$CADDY_PID" 2>/dev/null; do
      sleep 2
  done
  kill "$BACKEND_PID" "$IDP_PID" "$WORKER_PID" "$CADDY_PID" 2>/dev/null
else
  while kill -0 "$BACKEND_PID" 2>/dev/null \
     && kill -0 "$IDP_PID" 2>/dev/null \
     && kill -0 "$CADDY_PID" 2>/dev/null; do
      sleep 2
  done
  kill "$BACKEND_PID" "$IDP_PID" "$CADDY_PID" 2>/dev/null
fi
wait 2>/dev/null
exit 1
