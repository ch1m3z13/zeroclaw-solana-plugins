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
 *   IDP_ISSUER          default http://127.0.0.1:8081/oidc (must EXACTLY match backend OIDC_ISSUER)
 *   IDP_AUDIENCE        default solana-payments-api          (must match backend OIDC_AUDIENCE)
 *   IDP_BASE            default /oidc
 *   IDP_KID             default devkey-1
 *   IDP_OPERATOR_SUB    default operator@demo.dev
 *   IDP_TOKEN_TTL       default 3600 (seconds)
 *   IDP_CLIENT_ID       default solana-payments-spa          (single trusted SPA client)
 *   IDP_REDIRECT_URI    default http://127.0.0.1:8081/oidc/callback (demo callback URI)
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
  tokenTtl: Number(process.env.IDP_TOKEN_TTL || '3600'),
  clientId: process.env.IDP_CLIENT_ID || 'solana-payments-spa',
  redirectUri:
    process.env.IDP_REDIRECT_URI || 'http://127.0.0.1:8081/oidc/callback',
  // When set, the authorize page requires this code before it will issue a
  // token. Deployments that hold real funds must set it; without it the page
  // is an identity picker and says so.
  accessCode: process.env.IDP_ACCESS_CODE || '',
};

if (process.env.NODE_ENV === 'production') {
  throw new Error('The bundled demo IdP must not run with NODE_ENV=production; use a managed OIDC provider.');
}

function assertConfig() {
  const issuer = new URL(cfg.issuer);
  const redirectUri = new URL(cfg.redirectUri);
  const loopback = (url) => ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (!['http:', 'https:'].includes(issuer.protocol) || issuer.username || issuer.password ||
      issuer.search || issuer.hash || issuer.pathname !== cfg.base) {
    throw new Error('IDP_ISSUER must be an absolute URL matching IDP_BASE without credentials, query, or fragment.');
  }
  if (issuer.protocol !== 'https:' && !loopback(issuer)) {
    throw new Error('IDP_ISSUER must use HTTPS except on loopback.');
  }
  if (!['http:', 'https:'].includes(redirectUri.protocol) || redirectUri.username ||
      redirectUri.password || redirectUri.hash || cfg.redirectUri !== redirectUri.href) {
    throw new Error('IDP_REDIRECT_URI must be an absolute canonical URL without credentials or fragment.');
  }
  if (redirectUri.protocol !== 'https:' && !loopback(redirectUri)) {
    throw new Error('IDP_REDIRECT_URI must use HTTPS except on loopback.');
  }
  if (!/^\/[A-Za-z0-9/_-]*$/.test(cfg.base) || cfg.base === '/') {
    throw new Error('IDP_BASE must be a non-root absolute path containing only letters, numbers, slash, underscore, and hyphen.');
  }
  if (!Number.isInteger(cfg.tokenTtl) || cfg.tokenTtl < 60 || cfg.tokenTtl > 3600) {
    throw new Error('IDP_TOKEN_TTL must be an integer from 60 through 3600 seconds.');
  }
  if (!cfg.audience || !cfg.clientId || !cfg.operatorSub || !/^[A-Za-z0-9._-]{1,128}$/.test(cfg.kid)) {
    throw new Error('IDP_AUDIENCE, IDP_CLIENT_ID, and IDP_OPERATOR_SUB must be non-empty; IDP_KID must be a short identifier.');
  }
  parseBind(cfg.bind);
}

function parseBind(bind) {
  const idx = bind.lastIndexOf(':');
  let host = idx < 0 ? '0.0.0.0' : bind.slice(0, idx);
  if (host.startsWith('[') && host.endsWith(']')) host = host.slice(1, -1);
  const portText = idx < 0 ? bind : bind.slice(idx + 1);
  const port = Number(portText);
  if (!host || !/^\d+$/.test(portText) || !Number.isInteger(port) || port < 0 || port > 65535) {
    throw new Error('IDP_BIND must be HOST:PORT or PORT, with a port from 0 through 65535.');
  }
  return { host, port };
}

assertConfig();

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

// --- Accounts ---------------------------------------------------------------
// sub is the provider subject the backend keys identity by (issuer, subject).
const IDENTITIES = [
  {
    sub: 'owner@demo.dev',
    name: 'Merchant owner',
    role: 'Issues invoices and verifies the receiving wallet',
  },
  {
    sub: cfg.operatorSub,
    name: 'Review operator',
    role: 'Reviews merchant onboarding',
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
  res.writeHead(status, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
  res.end(html);
}

function escapeHtml(value) {
  return String(value == null ? '' : value).replace(/[&<>"']/g, (char) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[char]);
}

function accessCodeMatches(candidate) {
  const expected = crypto.createHash('sha256').update(String(cfg.accessCode)).digest();
  const actual = crypto.createHash('sha256').update(String(candidate || '')).digest();
  return crypto.timingSafeEqual(expected, actual);
}

function validateAuthorizeRequest(request) {
  if (request.client_id !== cfg.clientId) return 'Unknown client.';
  if (request.redirect_uri !== cfg.redirectUri) return 'Invalid redirect URI.';
  if (!/^[A-Za-z0-9._~-]{16,256}$/.test(request.state || '')) return 'Invalid state.';
  if (request.code_challenge_method !== 'S256' ||
      !/^[A-Za-z0-9_-]{43}$/.test(request.code_challenge || '')) {
    return 'A valid S256 PKCE challenge is required.';
  }
  return '';
}

function loginPage(query, error) {
  const selected = query.get('sub') || (IDENTITIES[0] && IDENTITIES[0].sub) || '';
  const ids = IDENTITIES.map(
    (id) => `
        <label class="id">
          <input type="radio" name="sub" value="${escapeHtml(id.sub)}"${id.sub === selected ? ' checked' : ''} required>
          <span class="who">
            <strong>${escapeHtml(id.name)}</strong>
            <small>${escapeHtml(id.role)}</small>
          </span>
        </label>`
  ).join('\n');
  const hidden = ['client_id', 'redirect_uri', 'state', 'code_challenge', 'code_challenge_method']
    .map((key) => `<input type="hidden" name="${key}" value="${escapeHtml(query.get(key))}">`)
    .join('\n        ');
  const gated = Boolean(cfg.accessCode);
  const err = error ? `<div class="err">${escapeHtml(error)}</div>` : '';
  return `<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sign in — Tender</title>
<style>
  :root{--navy:#0f172a;--slate:#1e293b;--teal:#0d9488;--txt:#e2e8f0;--mut:#94a3b8}
  *{box-sizing:border-box}
  body{margin:0;font:15px/1.5 system-ui,-apple-system,Segoe UI,Roboto,sans-serif;background:var(--navy);color:var(--txt);min-height:100vh;display:flex;align-items:center;justify-content:center;padding:24px}
  .card{width:100%;max-width:420px;background:var(--slate);border:1px solid #334155;border-radius:16px;padding:28px;box-shadow:0 20px 60px rgba(0,0,0,.4)}
  h1{font-size:20px;margin:0 0 4px}
  .sub{color:var(--mut);font-size:13px;margin:0 0 20px}
  .id{display:flex;align-items:center;gap:12px;border:1px solid #334155;border-radius:12px;padding:14px;margin:10px 0;cursor:pointer}
  .id:hover{border-color:#475569}
  .id input{accent-color:var(--teal);width:18px;height:18px;flex:0 0 auto}
  .who{display:flex;flex-direction:column;gap:2px}
  .who strong{font-size:14px}
  .who small{color:var(--mut);font-size:12px}
  .field{display:flex;flex-direction:column;gap:6px;color:var(--mut);font-size:12px;font-weight:600;margin:4px 0 14px}
  .field input{width:100%;background:#0f172a;color:var(--txt);border:1px solid #334155;border-radius:10px;padding:10px 12px;font:inherit;font-size:14px}
  .note{color:var(--mut);font-size:12px;margin:14px 0 0}
  button{width:100%;background:var(--teal);color:#04211d;border:0;border-radius:10px;padding:11px 16px;font-weight:600;font-size:14px;cursor:pointer;white-space:nowrap}
  button:hover{filter:brightness(1.1)}
  .badge{display:inline-block;font-size:11px;letter-spacing:.04em;text-transform:uppercase;color:#fbbf24;border:1px solid #78570f;border-radius:999px;padding:2px 10px;margin-bottom:14px}
  .err{background:#7f1d1d;color:#fecaca;border-radius:10px;padding:10px 12px;font-size:13px;margin-bottom:12px}
</style></head><body>
  <div class="card">
    ${gated ? '' : '<div class="badge">Test issuer</div>'}
    <h1>Sign in</h1>
    <p class="sub">${gated
      ? 'Enter the access code for this deployment, then choose an account.'
      : 'Choose an account provisioned for this deployment.'}</p>
    ${err}
    <form method="POST" action="${cfg.base}/authorize">
        ${hidden}
        ${gated ? '<label class="field">Access code<input type="password" name="access_code" autocomplete="current-password" required></label>' : ''}
        ${ids}
        <button type="submit">Continue</button>
    </form>
    ${gated ? '' : '<p class="note">This issuer does not verify account ownership.</p>'}
  </div>
</body></html>`;
}

const MAX_BODY_BYTES = 16 * 1024;
function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    let tooLarge = false;
    const contentLength = Number(req.headers['content-length'] || 0);
    if (contentLength > MAX_BODY_BYTES) {
      reject(Object.assign(new Error('request body too large'), { status: 413 }));
      req.resume();
      return;
    }
    req.on('data', (chunk) => {
      if (tooLarge) return;
      size += chunk.length;
      if (size > MAX_BODY_BYTES) {
        tooLarge = true;
        reject(Object.assign(new Error('request body too large'), { status: 413 }));
        req.resume();
        return;
      }
      chunks.push(chunk);
    });
    req.on('end', () => { if (!tooLarge) resolve(Buffer.concat(chunks).toString('utf8')); });
    req.on('error', reject);
  });
}

async function parseForm(req) {
  if (!/^application\/x-www-form-urlencoded(?:\s*;\s*charset=utf-8)?$/i.test(req.headers['content-type'] || '')) {
    throw Object.assign(new Error('expected form-urlencoded request'), { status: 415 });
  }
  const raw = await readBody(req);
  const params = new URLSearchParams(raw);
  const out = {};
  for (const [key, value] of params) {
    if (Object.hasOwn(out, key)) {
      throw Object.assign(new Error('duplicate form field'), { status: 400 });
    }
    out[key] = value;
  }
  return out;
}

// --- Request routing ---------------------------------------------------------
const server = http.createServer(async (req, res) => {
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Referrer-Policy', 'no-referrer');
  res.setHeader('X-Frame-Options', 'DENY');
  res.setHeader('Content-Security-Policy', "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'");
  res.setHeader('Permissions-Policy', 'camera=(), microphone=(), geolocation=()');
  res.setHeader('Cache-Control', 'no-store');
  try {
    if (!req.url || !req.url.startsWith('/') || req.url.startsWith('//')) {
      sendJson(res, 400, { error: 'invalid_request' });
      return;
    }
    const url = new URL(req.url, 'http://localhost');
    const path = url.pathname;
    const tokenPath = `${cfg.base}/token`;
    const allowedOrigin = new URL(cfg.redirectUri).origin;

    if (path === tokenPath) {
      const origin = req.headers.origin;
      if (origin && origin !== allowedOrigin) {
        sendJson(res, 403, { error: 'invalid_origin' });
        return;
      }
      if (origin) {
        res.setHeader('Access-Control-Allow-Origin', allowedOrigin);
        res.setHeader('Vary', 'Origin');
      }
      if (req.method === 'OPTIONS') {
        if (req.headers['access-control-request-method'] !== 'POST') {
          sendJson(res, 405, { error: 'method_not_allowed' });
          return;
        }
        res.writeHead(204, {
          'Access-Control-Allow-Methods': 'POST, OPTIONS',
          'Access-Control-Allow-Headers': 'Content-Type',
          'Access-Control-Max-Age': '600',
        });
        res.end();
        return;
      }
    }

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
        const request = {
          client_id: url.searchParams.get('client_id'),
          redirect_uri: url.searchParams.get('redirect_uri'),
          state: url.searchParams.get('state'),
          code_challenge: url.searchParams.get('code_challenge'),
          code_challenge_method: url.searchParams.get('code_challenge_method'),
        };
        const duplicate = ['client_id', 'redirect_uri', 'state', 'code_challenge', 'code_challenge_method']
          .some((key) => url.searchParams.getAll(key).length !== 1);
        const problem = duplicate ? 'Invalid or duplicate authorization parameter.' : validateAuthorizeRequest(request);
        sendHtml(res, problem ? 400 : 200, loginPage(url.searchParams, problem));
        return;
      }
      if (req.method === 'POST') {
        const form = await parseForm(req);
        const identity = IDENTITIES.find((id) => id.sub === form.sub);
        const problem = validateAuthorizeRequest(form);
        const gate = cfg.accessCode ? accessCodeMatches(form.access_code) : true;
        // Slow a wrong code down; the comparison itself is constant time.
        if (!gate) await new Promise((resolve) => setTimeout(resolve, 250));
        if (!identity || problem || !gate) {
          const query = new URLSearchParams(form);
          query.delete('access_code');
          const message = problem || (!gate ? 'Access code not accepted.' : 'Unknown account.');
          sendHtml(res, 400, loginPage(query, message));
          return;
        }

        if (authCodes.size >= MAX_AUTH_CODES) {
          sendJson(res, 503, { error: 'temporarily_unavailable' });
          return;
        }
        const code = randomToken(32);
        authCodes.set(code, {
          sub: identity.sub,
          clientId: form.client_id,
          codeChallenge: form.code_challenge,
          redirectUri: form.redirect_uri,
          state: form.state,
          exp: Date.now() + CODE_TTL_MS,
        });

        const redirect = new URL(form.redirect_uri);
        redirect.searchParams.set('code', code);
        redirect.searchParams.set('state', form.state);
        res.writeHead(302, { Location: redirect.href });
        res.end();
        return;
      }
      res.setHeader('Allow', 'GET, POST');
      sendJson(res, 405, { error: 'method_not_allowed' });
      return;
    }

    // Token: authorization_code + PKCE.
    if (path === tokenPath && req.method === 'POST') {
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
      if (rec.clientId !== form.client_id || rec.redirectUri !== form.redirect_uri) {
        sendJson(res, 400, { error: 'invalid_grant', error_description: 'redirect_uri mismatch' });
        return;
      }
      const computed = Buffer.from(sha256B64url(form.code_verifier || ''));
      const expected = Buffer.from(rec.codeChallenge);
      if (computed.length !== expected.length || !crypto.timingSafeEqual(computed, expected)) {
        sendJson(res, 400, { error: 'invalid_grant', error_description: 'PKCE verification failed' });
        return;
      }
      authCodes.delete(form.code);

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
      sendJson(res, 200, { status: 'ok' });
      return;
    }

    sendJson(res, 404, { error: 'not_found' });
  } catch (e) {
    if (res.headersSent) {
      res.destroy();
      return;
    }
    const status = Number.isInteger(e.status) ? e.status : 500;
    if (status === 500) console.error('[idp] request failed');
    sendJson(res, status, { error: status === 500 ? 'internal' : 'invalid_request' });
  }
});

const MAX_AUTH_CODES = 10000;
const { host, port } = parseBind(cfg.bind);
server.headersTimeout = 10_000;
server.requestTimeout = 30_000;
server.keepAliveTimeout = 5_000;
server.maxHeadersCount = 100;
server.on('clientError', (_error, socket) => {
  if (socket.writable) socket.end('HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n');
});
server.listen(port, host, () => {
  const actualPort = server.address().port;
  console.log(`[idp] identity issuer listening on http://${host}:${actualPort}${cfg.base}`);
  console.log(`[idp] issuer=${cfg.issuer}`);
  console.log(`[idp] jwks=${cfg.issuer}/jwks.json`);
});

function shutdown() {
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(1), 10_000).unref();
}
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
