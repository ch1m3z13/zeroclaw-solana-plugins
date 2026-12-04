// Router + bootstrap. Hash-based routing so the whole SPA is static-serveable.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const appEl = document.getElementById('app');

  function route() {
    const hash = location.hash || '#/';
    const parts = hash.replace(/^#\//, '').split('/');
    const seg0 = parts[0] || '';

    // Public, customer-facing checkout — no auth required.
    if (seg0 === 'checkout' && parts[1]) {
      render(APP.viewCheckout(parts[1]));
      return;
    }

    const hasToken = !!APP.auth.getToken();

    if (seg0 === 'operator') {
      if (!hasToken || !APP.auth.isOperator()) {
        if (!hasToken) return go('#/login');
        return go('#/merchant');
      }
      return render(APP.viewOperator());
    }

    if (seg0 === 'merchant') {
      if (!hasToken) return go('#/login');
      return render(APP.viewDashboard());
    }

    if (seg0 === 'login') {
      if (hasToken) return go('#/merchant');
      return render(APP.viewLogin());
    }

    // default
    return go(hasToken ? '#/merchant' : '#/login');
  }

  function render(node) {
    U.clear(appEl);
    appEl.setAttribute('aria-busy', 'false');
    appEl.appendChild(node);
  }
  function go(hash) { location.hash = hash; }

  function boot() {
    // OIDC authorization-code callback (origin/callback?code=..&state=..)
    const callbackParams = new URLSearchParams(location.search);
    if (callbackParams.has('code') || callbackParams.has('error')) {
      // Handle the exchange's #/merchant or #/login redirect with a normal route.
      window.addEventListener('hashchange', route);
      APP.auth.handleCallback(); // redirects to #/merchant or #/login
      return;
    }
    window.addEventListener('hashchange', route);
    if (!location.hash) location.replace(hasAuthHash());
    APP.api.call('/health/ready')
      .then((networkInfo) => {
        APP.networkInfo = networkInfo;
        route();
      })
      .catch(() => {
        APP.networkInfo = null;
        route();
      });
  }

  function hasAuthHash() {
    return APP.auth.getToken() ? '#/merchant' : '#/login';
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
  else boot();
})();
