// Public runtime configuration. For a separately hosted frontend, set apiBase
// and the OIDC endpoints to HTTPS origins reachable from this static site.
// This file is public; never put API keys or secrets here.
window.APP_CONFIG = {
  // API origin only (no trailing slash); empty keeps same-origin deployments.
  apiBase: '',
  oidc: {
    clientId: 'solana-payments-spa',
    // These can be absolute URLs on a separately hosted identity provider.
    authorize: '/oidc/authorize',
    token: '/oidc/token',
    callbackPath: '/callback',
  },
  // UI visibility only; the API remains authoritative for operator actions.
  operatorSubject: 'operator@demo.dev',
  // Informational fallback if the API health endpoint is temporarily unavailable.
  network: 'devnet',
  usdcMint: '4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU',
  usdcDecimals: 6,
};
