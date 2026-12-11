// Auth (OIDC authorization-code + PKCE), API client, and Phantom wallet.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const cfg = window.APP_CONFIG;

  const TOKEN_KEY = 'sp_access_token';
  const SUB_KEY = 'sp_sub';

  // ---- Token store ----
  function getToken() {
    localStorage.removeItem(TOKEN_KEY);
    return sessionStorage.getItem(TOKEN_KEY) || '';
  }
  function setToken(t, sub) {
    if (t) sessionStorage.setItem(TOKEN_KEY, t); else sessionStorage.removeItem(TOKEN_KEY);
    localStorage.removeItem(TOKEN_KEY);
    if (sub != null) localStorage.setItem(SUB_KEY, sub);
  }
  function getSub() { return localStorage.getItem(SUB_KEY) || ''; }
  function isOperator() { return cfg.operatorSubject && getSub() === cfg.operatorSubject; }
  function logout() {
    sessionStorage.removeItem(TOKEN_KEY);
    localStorage.removeItem(TOKEN_KEY);
    localStorage.removeItem(SUB_KEY);
    location.replace('#/login');
  }

  function decodeJwtPayload(token) {
    try {
      const part = token.split('.')[1];
      const b64 = part.replace(/-/g, '+').replace(/_/g, '/');
      const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4);
      return JSON.parse(atob(padded));
    } catch (e) { return null; }
  }

  // ---- OIDC authorization-code + PKCE ----
  function callbackUri() { return location.origin + cfg.oidc.callbackPath; }

  function startLogin() {
    // PKCE is generated then the browser is redirected to the IdP.
    const verifier = U.randomB64url(48);
    const state = U.randomB64url(16);
    U.sha256B64url(verifier).then((challenge) => {
      sessionStorage.setItem('oidc_verifier', verifier);
      sessionStorage.setItem('oidc_state', state);
      const p = new URLSearchParams({
        client_id: cfg.oidc.clientId,
        redirect_uri: callbackUri(),
        response_type: 'code',
        scope: 'openid',
        state,
        code_challenge: challenge,
        code_challenge_method: 'S256',
      });
      location.href = cfg.oidc.authorize + '?' + p.toString();
    });
  }

  // Returns true if the current URL is an OIDC callback (handled).
  async function handleCallback() {
    const params = new URLSearchParams(location.search);
    const code = params.get('code');
    const providerError = params.get('error');
    if (!code && !providerError) return false;
    const state = params.get('state');
    const expected = sessionStorage.getItem('oidc_state');
    const verifier = sessionStorage.getItem('oidc_verifier');
    sessionStorage.removeItem('oidc_state');
    sessionStorage.removeItem('oidc_verifier');
    if (location.search) {
      history.replaceState(null, document.title, location.pathname + location.hash);
    }
    if (!verifier || !expected || state !== expected) {
      U.toast('Sign-in failed: state mismatch. Try again.', 'err');
      location.replace('#/login');
      return true;
    }
    if (providerError || !code) {
      U.toast('Sign-in failed: ' + (params.get('error_description') || providerError || 'authorization was not completed.'), 'err');
      location.replace('#/login');
      return true;
    }
    const form = new URLSearchParams({
      grant_type: 'authorization_code',
      code,
      code_verifier: verifier,
      redirect_uri: callbackUri(),
      client_id: cfg.oidc.clientId,
    });
    try {
      const res = await fetch(cfg.oidc.token, {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
        body: form.toString(),
      });
      const data = await res.json();
      if (!res.ok || !data.access_token) {
        U.toast('Sign-in failed: ' + (data.error_description || data.error || res.statusText), 'err');
        location.replace('#/login');
        return true;
      }
      const payload = decodeJwtPayload(data.access_token) || {};
      setToken(data.access_token, payload.sub || '');
      location.replace('#/merchant');
    } catch (e) {
      U.toast('Sign-in failed: ' + e.message, 'err');
      location.replace('#/login');
    }
    return true;
  }

  // ---- API client ----
  async function call(path, { method = 'GET', body, idempotencyKey } = {}) {
    const headers = { 'Content-Type': 'application/json' };
    const tok = getToken();
    if (tok) headers['Authorization'] = 'Bearer ' + tok;
    if (idempotencyKey) headers['Idempotency-Key'] = idempotencyKey;
    let res;
    try {
      res = await fetch(cfg.apiBase + path, {
        method,
        headers,
        body: body != null ? JSON.stringify(body) : undefined,
      });
    } catch (e) {
      const err = new Error('Couldn’t reach the server. Check your connection and try again.');
      err.network = true;
      throw err;
    }
    const text = await res.text();
    let data = null;
    if (text) { try { data = JSON.parse(text); } catch (e) { data = text; } }
    if (res.status === 401) {
      const err = new Error((data && (data.detail || data.message)) || 'Not authenticated');
      err.status = 401;
      err.unauthorized = true;
      throw err;
    }
    if (!res.ok) {
      const err = new Error((data && (data.detail || data.error || data.message)) || 'Request failed (' + res.status + ')');
      err.status = res.status;
      err.data = data;
      throw err;
    }
    return data;
  }

  // ---- Phantom wallet ----
  function hasPhantom() { return !!(window.phantom && (window.phantom.solana || window.phantom.signMessage)); }
  function provider() { return window.phantom && (window.phantom.solana || window.phantom); }

  async function connect() {
    if (!hasPhantom()) throw new Error('Phantom is not installed. Install it to verify a receiving wallet.');
    const res = await provider().connect();
    return (res && res.publicKey) || (provider().publicKey ? String(provider().publicKey) : null);
  }

  // Normalize a wallet signature to canonical base58 of exactly 64 bytes.
  function normalizeSignature(sig) {
    if (sig && !(typeof sig === 'string')) {
      try { return U.b58encode(new Uint8Array(sig)); } catch (e) {}
    }
    const s = String(sig == null ? '' : sig).trim();
    const asB58 = U.b58decode(s);
    if (asB58 && asB58.length === 64) return s;
    // try base64 / base64url
    for (const enc of ['base64url', 'base64']) {
      try {
        let cleaned = enc === 'base64url' ? s.replace(/-/g, '+').replace(/_/g, '/') : s;
        const padded = cleaned + '='.repeat((4 - (cleaned.length % 4)) % 4);
        const bin = atob(padded);
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        if (bytes.length === 64) return U.b58encode(bytes);
      } catch (e) { /* try next */ }
    }
    return s; // assume already base58
  }

  // Sign a raw UTF-8 message with Phantom; returns base58 signature.
  async function signMessage(message) {
    if (!hasPhantom()) throw new Error('Phantom is not installed.');
    const p = window.phantom;
    const sig = await p.signMessage(message, 'utf8');
    return normalizeSignature(sig);
  }

  APP.auth = { getToken, setToken, getSub, isOperator, logout, startLogin, handleCallback, decodeJwtPayload, callbackUri };
  APP.api = { call };
  APP.wallet = { hasPhantom, connect, signMessage, normalizeSignature };
})();
