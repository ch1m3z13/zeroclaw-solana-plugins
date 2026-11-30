#!/usr/bin/env node
/**
 * Dev OIDC issuer for the hosted Solana-payments backend (devnet demo only).
 *
 * Zero external dependencies: pure Node `http` + `crypto`.
 *
 * Serves, under a configurable base path (default /oidc):
 *   GET  {base}/.well-known/openid-configuration   discovery document
 *   GET  {base}/jwks.json                           RSA-2048 JWKS (kid, n, e, RS256, sig)
 *   GET  {base}/authorize                           demo login page -> redirects with ?code&state
 *   POST {base}/token                               authorization_code + PKCE -> access_token
 *
 * The issued access token is an RS256 JWT carrying exactly the claims the
 * backend's Authenticator validates: iss, aud, sub, exp, nbf and a top-level
 * boolean `email_verified: true`. Operator authority is derived server-side by
 * the backend from OPERATOR_SUBJECTS, so the operator identity simply gets a
 * distinct `sub`.
 *
 * Env:
 *   IDP_BIND            default 127.0.0.1:8081
 *   IDP_ISSUER          default https://127.0.0.1:8081/oidc  (must EXACTLY match backend OIDC_ISSUER)
 *   IDP_AUDIENCE        default solana-payments-api          (must match backend OIDC_AUDIENCE)
 *   IDP_BASE            default /oidc
 *   IDP_KID             default devkey-1
 *   IDP_OPERATOR_SUB    default operator@demo.dev
 *   IDP_TOKEN_TTL       default 3600 (seconds)
 *   IDP_CLIENT_ID       default solana-payments-spa          (single trusted SPA client)
 *   IDP_REDIRECT_URI    default https://127.0.0.1:8081/oidc/callback  (public origin for the demo)
 *
 * This is a devnet test artifact, not a production identity provider. Anyone
 * who reaches the authorize page can mint a token for a demo identity; that is
 * intended for a test network. Do not point this at real merchant data.
 */
'use strict';

const http = require('http');
const crypto = require('crypto');
const { URL } = require('url');

const cfg = {
  bind: process.env.IDP_BIND || '127.0.0.1:8081',
  issuer: process.env.IDP_ISSUER || 'http://127.0.0.1:8081/oidc',
  audience: process.env.IDP_AUDIENCE || 'solana-payments-api',
  base: (process.env.IDP_BASE || '/oidc').replace(/\/+$/, ''),
  kid: process.env.IDP_KID || 'devkey-1',
  operatorSub: process.env.IDP_OPERATOR_SUB || 'operator@demo.dev',
  tokenTtl: parseInt(process.env.IDP_TOKEN_TTL || '3600', 10),
  clientId: process.env.IDP_CLIENT_ID || 'solana-payments-spa',
  redirectUri:
    process.env.IDP_REDIRECT_URI || 'http://127.0.0.1:8081/oidc/callback',
};

// --- RSA keypair (generated once per process) --------------------------------
// KeyObjects (no PEM encoding) so we can both export the public JWK and sign.
const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', {
  modulusLength: 2048,
});

// JWKS modulus/exponent as base64url (no padding).
const pubJwk = publicKey.export({ format: 'jwk', type: 'public' });
const jwks = {
  keys: [
    {
      kty: 'RSA',
      kid: cfg.kid,
      alg: 'RS256',
      use: 'sig',
      n: pubJwk.n,
      e: pubJwk.e,
    },
  ],
};

// --- Demo identities ---------------------------------------------------------
// sub is the provider subject the backend keys identity by (issuer, subject).
const IDENTITIES = [
  {
    sub: 'owner@demo.dev',
    name: 'Demo Owner',
    email: 'owner@demo.dev',
    role: 'Owner of a demo merchant',
  },
  {
    sub: cfg.operatorSub,
    name: 'Demo Operator',
    email: cfg.operatorSub,
    role: 'Independent operator (approval queue)',
  },
];

// --- In-memory auth codes (single-process demo; no persistence) -------------
const authCodes = new Map(); // code -> { sub, codeChallenge, redirectUri, exp }
const CODE_TTL_MS = 5 * 60 * 1000;
setInterval(() => {
  const now = Date.now();
  for (const [code, rec] of authCodes) if (rec.exp < now) authCodes.delete(code);
}, 60 * 1000).unref();

// --- Small helpers -----------------------------------------------------------
function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}
function b64urlJson(obj) {
  return b64url(JSON.stringify(obj));
}
function sha256B64url(input) {
  return b64url(crypto.createHash('sha256').update(input).digest());
}
function randomToken(bytes = 32) {
  return b64url(crypto.randomBytes(bytes));
}
function nowSec() {
  return Math.floor(Date.now() / 1000);
}

function signJwt(claims) {
  const header = { alg: 'RS256', typ: 'JWT', kid: cfg.kid };
  const signingInput = `${b64urlJson(header)}.${b64urlJson(claims)}`;
  const sig = crypto
    .createSign('RSA-SHA256')
    .update(signingInput)
    .sign(privateKey);
  return `${signingInput}.${b64url(sig)}`;
}

function sendJson(res, status, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(status, {
    'Content-Type': 'application/json',
    'Cache-Control': 'no-store',
  });
  res.end(body);
}
function sendHtml(res, status, html) {
  res.writeHead(status, { 'Content-Type': 'text/html; charset=utf-8' });
  res.end(html);
}

function loginPage(query, error) {
  const ids = IDENTITIES.map(
    (id) => `
      <form method="POST" action="${cfg.base}/authorize" class="id">
        <input type="hidden" name="sub" value="${id.sub}">
        <input type="hidden" name="client_id" value="${query.get('client_id') || ''}">
        <input type="hidden" name="redirect_uri" value="${query.get('redirect_uri') || ''}">
        <input type="hidden" name="state" value="${query.get('state') || ''}">
        <input type="hidden" name="code_challenge" value="${query.get('code_challenge') || ''}">
        <input type="hidden" name="code_challenge_method" value="${query.get('code_challenge_method') || 'S256'}">
        <div class="who">
          <strong>${id.name}</strong>
          <span>${id.email}</span>
          <small>${id.role}</small>
        </div>
        <button type="submit">Continue as ${id.name}</button>
      </form>`
  ).join('\n');
  const err = error ? `<div class="err">${error}</div>` : '';
  return `<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sign in — devnet demo IdP</title>
<style>
  :root{--navy:#0f172a;--slate:#1e293b;--teal:#0d9488;--txt:#e2e8f0;--mut:#94a3b8}
  *{box-sizing:border-box}
  body{margin:0;font:15px/1.5 system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:var(--navy);color:var(--txt);min-height:100vh;display:flex;align-items:center;justify-content:center;padding:24px}
  .card{width:100%;max-width:420px;background:var(--slate);border:1px solid #334155;border-radius:16px;padding:28px;box-shadow:0 20px 60px rgba(0,0,0,.4)}
  h1{font-size:20px;margin:0 0 4px}
  .sub{color:var(--mut);font-size:13px;margin:0 0 20px}
  .id{display:flex;align-items:center;justify-content:space-between;gap:14px;border:1px solid #334155;border-radius:12px;padding:14px;margin:12px 0}
  .who{display:flex;flex-direction:column;gap:2px}
  .who span{color:var(--teal);font-size:13px}
  .who small{color:var(--mut);font-size:12px}
  button{background:var(--teal);color:#04211d;border:0;border-radius:10px;padding:10px 16px;font-weight:600;cursor:pointer;white-space:nowrap}
  button:hover{filter:brightness(1.1)}
  .badge{display:inline-block;font-size:11px;letter-spacing:.04em;text-transform:uppercase;color:#fbbf24;border:1px solid #78570f;border-radius:999px;padding:2px 10px;margin-bottom:14px}
  .err{background:#7f1d1d;color:#fecaca;border-radius:10px;padding:10px 12px;font-size:13px;margin-bottom:12px}
</style></head><body>
  <div class="card">
    <div class="badge">Devnet demo · not production</div>
    <h1>Sign in</h1>
    <p class="sub">Choose a demo identity to mint an access token for the Solana payments API.</p>
    ${err}
    ${ids}
    <p class="sub" style="margin-top:18px;font-size:12px">
      This issuer is for a devnet test deployment only. Tokens carry
      <code>email_verified:true</code> and have no real-account binding.
    </p>
  </div>
</body></html>`;
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    let data = '';
    let size = 0;
    req.on('data', (chunk) => {
      size += chunk.length;
      if (size > 64 * 1024) {
        reject(new Error('body too large'));
        req.destroy();
        return;
      }
      data += chunk;
    });
    req.on('end', () => resolve(data));
    req.on('error', reject);
  });
}

async function parseForm(req) {
  const raw = await readBody(req);
  const out = {};
  if (!raw) return out;
  for (const pair of raw.split('&')) {
    if (!pair) continue;
    const idx = pair.indexOf('=');
    const k = idx === -1 ? pair : pair.slice(0, idx);
    const v = idx === -1 ? '' : pair.slice(idx + 1);
    out[decodeURIComponent(k.replace(/\+/g, ' '))] = decodeURIComponent(v.replace(/\+/g, ' '));
  }
  return out;
}

// --- Request routing ---------------------------------------------------------
const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, `http://${req.headers.host || 'localhost'}`);
    const path = url.pathname;

    // JWKS
    if (path === `${cfg.base}/jwks.json` && req.method === 'GET') {
      sendJson(res, 200, jwks);
      return;
    }
    // Discovery
    if (path === `${cfg.base}/.well-known/openid-configuration` && req.method === 'GET') {
      sendJson(res, 200, {
        issuer: cfg.issuer,
        authorization_endpoint: `${cfg.issuer}/authorize`,
        token_endpoint: `${cfg.issuer}/token`,
        jwks_uri: `${cfg.issuer}/jwks.json`,
        response_types_supported: ['code'],
        subject_types_supported: ['public'],
        id_token_signing_alg_values_supported: ['RS256'],
        code_challenge_methods_supported: ['S256'],
      });
      return;
    }

    // Authorize: GET renders login, POST (form) issues the code + redirects.
    if (path === `${cfg.base}/authorize`) {
      if (req.method === 'GET') {
        const err = url.searchParams.get('error');
        sendHtml(res, 200, loginPage(url.searchParams, err));
        return;
      }
      if (req.method === 'POST') {
        const form = await parseForm(req);
        const identity = IDENTITIES.find((id) => id.sub === form.sub);
        const redirectUri = form.redirect_uri;
        const clientId = form.client_id;
        const state = form.state || '';
        const codeChallenge = form.code_challenge || '';
        const ccm = form.code_challenge_method || 'S256';

        const problems = [];
        if (!identity) problems.push('unknown identity');
        if (!redirectUri) problems.push('missing redirect_uri');
        if (!clientId) problems.push('missing client_id');
        if (!codeChallenge) problems.push('missing code_challenge (PKCE required)');
        if (problems.length) {
          sendHtml(res, 400, loginPage(url.searchParams, `Cannot sign in: ${problems.join(', ')}`));
          return;
        }

        const code = randomToken(32);
        authCodes.set(code, {
          sub: identity.sub,
          codeChallenge,
          redirectUri,
          exp: Date.now() + CODE_TTL_MS,
        });

        const sep = redirectUri.includes('?') ? '&' : '?';
        const loc = `${redirectUri}${sep}code=${encodeURIComponent(code)}&state=${encodeURIComponent(state)}`;
        res.writeHead(302, { Location: loc, 'Cache-Control': 'no-store' });
        res.end();
        return;
      }
      sendJson(res, 405, { error: 'method_not_allowed' });
      return;
    }

    // Token: authorization_code + PKCE.
    if (path === `${cfg.base}/token` && req.method === 'POST') {
      const form = await parseForm(req);
      if (form.grant_type !== 'authorization_code') {
        sendJson(res, 400, { error: 'unsupported_grant_type' });
        return;
      }
      if (form.client_id !== cfg.clientId) {
        sendJson(res, 401, { error: 'invalid_client' });
        return;
      }
      const rec = authCodes.get(form.code || '');
      if (!rec || rec.exp < Date.now()) {
        sendJson(res, 400, { error: 'invalid_grant', error_description: 'unknown or expired code' });
        return;
      }
      authCodes.delete(form.code);
      if (rec.redirectUri !== form.redirect_uri) {
        sendJson(res, 400, { error: 'invalid_grant', error_description: 'redirect_uri mismatch' });
        return;
      }
      // PKCE S256 verification.
      const computed = sha256B64url(form.code_verifier || '');
      if (computed !== rec.codeChallenge) {
        sendJson(res, 400, { error: 'invalid_grant', error_description: 'PKCE verification failed' });
        return;
      }

      const now = nowSec();
      const access_token = signJwt({
        iss: cfg.issuer,
        aud: cfg.audience,
        sub: rec.sub,
        iat: now,
        nbf: now - 5,
        exp: now + cfg.tokenTtl,
        email_verified: true,
      });

      sendJson(res, 200, {
        access_token,
        token_type: 'Bearer',
        expires_in: cfg.tokenTtl,
        scope: 'openid',
      });
      return;
    }

    // Health for ops.
    if (path === `${cfg.base}/health` && req.method === 'GET') {
      sendJson(res, 200, { status: 'ok', issuer: cfg.issuer, kid: cfg.kid });
      return;
    }

    sendJson(res, 404, { error: 'not_found' });
  } catch (e) {
    try {
      sendJson(res, 500, { error: 'internal', message: e.message });
    } catch (_) {}
  }
});

const [host, port] = cfg.bind.includes(':')
  ? cfg.bind.split(':')
  : ['0.0.0.0', cfg.bind];
server.listen(parseInt(port, 10), host, () => {
  console.log(`[idp] dev OIDC issuer listening on http://${host}:${port}${cfg.base}`);
  console.log(`[idp] issuer=${cfg.issuer}`);
  console.log(`[idp] audience=${cfg.audience}`);
  console.log(`[idp] jwks=http://${host}:${port}${cfg.base}/jwks.json`);
  console.log(`[idp] operator sub=${cfg.operatorSub}`);
});
