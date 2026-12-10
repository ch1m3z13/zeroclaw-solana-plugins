# Catalyst AppSail image: Caddy + Rust API + dev OIDC IdP + static SPA, with an
# optional reconciliation worker started when WORKER_DATABASE_URL is set.
# The worker must use its own hosted_worker database role and a devnet RPC URL;
# without it invoices never reach `paid`. Mainnet is disabled.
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

# Link previews need an absolute og:image. The deploy host knows the public
# origin, the image build does not, so it is baked in here when supplied. The
# entrypoint keeps a runtime attempt for deployments that inject it later.
ARG PUBLIC_ORIGIN=""
RUN if [ -n "$PUBLIC_ORIGIN" ]; then \
      sed -i 's#content="/og.png"#content="'"$PUBLIC_ORIGIN"'/og.png"#g' /app/web/index.html; \
      grep -q "content=\"$PUBLIC_ORIGIN/og.png\"" /app/web/index.html || exit 1; \
    fi

# Caddy + entrypoint.
COPY deploy/catalyst/Caddyfile /etc/caddy/Caddyfile
COPY deploy/catalyst/entrypoint.sh /app/entrypoint.sh
RUN chmod +x /app/entrypoint.sh

# Caddy front port; Catalyst verifies a listener on this port within 10s.
EXPOSE 8080
CMD ["/app/entrypoint.sh"]
