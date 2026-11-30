#!/bin/sh
# Starts the backend and the IdP, then runs Caddy as the foreground process.
# If any child dies, the container exits so the orchestrator restarts it.
# POSIX sh compatible (dash).
set -u

# In-container topology (overridable via env).
BIND_ADDR="${BIND_ADDR:-127.0.0.1:9080}"
IDP_BIND="${IDP_BIND:-127.0.0.1:9081}"
export BIND_ADDR IDP_BIND

/app/solana-payments-hosted serve &
BACKEND_PID=$!

node /app/idp/server.js &
IDP_PID=$!

caddy run --config /etc/caddy/Caddyfile &
CADDY_PID=$!

# Monitor loop: exit as soon as any child dies.
while kill -0 "$BACKEND_PID" 2>/dev/null \
   && kill -0 "$IDP_PID" 2>/dev/null \
   && kill -0 "$CADDY_PID" 2>/dev/null; do
    sleep 2
done

kill "$BACKEND_PID" "$IDP_PID" "$CADDY_PID" 2>/dev/null
wait 2>/dev/null
exit 1
