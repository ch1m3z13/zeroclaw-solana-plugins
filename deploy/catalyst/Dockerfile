# Catalyst AppSail image: Caddy + Rust backend + dev OIDC IdP + static SPA.
# Everything runs inside one container behind Caddy on :8080 (plain HTTP;
# Catalyst terminates TLS at the edge).
FROM node:20-bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends caddy libssl3 ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Release backend (prebuilt x86_64).
COPY target/release/solana-payments-hosted /app/solana-payments-hosted
RUN chmod +x /app/solana-payments-hosted

# Dev OIDC issuer (zero-dependency Node).
COPY idp/server.js /app/idp/server.js

# Static SPA.
COPY web/ /app/web/

# Caddy + entrypoint.
COPY deploy/catalyst/Caddyfile /etc/caddy/Caddyfile
COPY deploy/catalyst/entrypoint.sh /app/entrypoint.sh
RUN chmod +x /app/entrypoint.sh

# Caddy front port; Catalyst verifies a listener on this port within 10s.
EXPOSE 8080
CMD ["/app/entrypoint.sh"]
