// Public runtime configuration for a separately hosted mainnet frontend.
// Copy the values into config.js during deployment. Never place secrets here.
window.APP_CONFIG = {
  apiBase: 'https://api.example.com',
  oidc: {
    clientId: 'YOUR_PUBLIC_OIDC_CLIENT_ID',
    authorize: 'https://YOUR_MANAGED_IDP/authorize',
    token: 'https://YOUR_MANAGED_IDP/token',
    callbackPath: '/callback',
  },
  operatorSubject: '',
  network: 'mainnet-beta',
  usdcMint: 'EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v',
  usdcDecimals: 6,
};
