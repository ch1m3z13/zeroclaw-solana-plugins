// Runtime configuration for the Solana-payments hosted SPA.
// Everything is same-origin: Caddy routes /v1 + /health to the Rust backend and
// /oidc/* to the dev IdP. No secrets live here.
window.APP_CONFIG = {
  // Same-origin API base (Caddy proxies these to the backend on :8080).
  apiBase: '',
  oidc: {
    clientId: 'solana-payments-spa',
    authorize: '/oidc/authorize',
    token: '/oidc/token',
    // The redirect target is the SPA itself (absolute, built at runtime as
    // location.origin + '/callback'). Kept here for reference only.
    callbackPath: '/callback',
  },
  // Operator identity `sub` as minted by the dev IdP. If the logged-in sub
  // matches this, the operator console is shown. Must equal the backend's
  // OPERATOR_SUBJECTS entry for approvals to actually work.
  operatorSubject: 'operator@demo.dev',
  // Fixed devnet USDC (informational; the backend enforces the real values).
  network: 'devnet',
  usdcMint: '4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU',
  usdcDecimals: 6,
};
