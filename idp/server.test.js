'use strict';

const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const path = require('node:path');
const test = require('node:test');

const serverPath = path.join(__dirname, 'server.js');
const redirectUri = 'http://127.0.0.1:3000/callback';

async function startIssuer(t, extraEnv = {}) {
  const child = spawn(process.execPath, [serverPath], {
    env: {
      ...process.env,
      NODE_ENV: 'test',
      IDP_BIND: '127.0.0.1:0',
      IDP_ISSUER: 'http://127.0.0.1/oidc',
      IDP_REDIRECT_URI: redirectUri,
      ...extraEnv,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  child.stdout.on('data', (chunk) => { output += chunk; });
  child.stderr.on('data', (chunk) => { output += chunk; });
  t.after(() => {
    if (child.exitCode === null) child.kill('SIGTERM');
  });

  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const match = output.match(/listening on http:\/\/127\.0\.0\.1:(\d+)/);
    if (match) return { child, origin: 'http://127.0.0.1:' + match[1] };
    if (child.exitCode !== null) throw new Error('IdP exited during startup: ' + output);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  child.kill('SIGTERM');
  throw new Error('IdP did not start: ' + output);
}

function pkce() {
  const verifier = crypto.randomBytes(32).toString('base64url');
  const challenge = crypto.createHash('sha256').update(verifier).digest('base64url');
  return { verifier, challenge };
}

test('demo IdP refuses production runtime mode', () => {
  const result = spawnSync(process.execPath, [serverPath], {
    env: { ...process.env, NODE_ENV: 'production' },
    encoding: 'utf8',
  });
  const output = result.stderr.toString();
  assert.notEqual(result.status, 0);
  assert.match(output, /must not run with NODE_ENV=production/);
});

test('authorization enforces registered client, exact redirect, and S256 PKCE', async (t) => {
  const { origin } = await startIssuer(t);
  const { challenge } = pkce();
  const state = crypto.randomBytes(16).toString('base64url');
  const endpoint = new URL('/oidc/authorize', origin);
  endpoint.search = new URLSearchParams({
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    state,
    code_challenge: challenge,
    code_challenge_method: 'S256',
  });

  const page = await fetch(endpoint);
  assert.equal(page.status, 200);
  assert.equal(page.headers.get('x-frame-options'), 'DENY');
  assert.match(page.headers.get('content-security-policy'), /frame-ancestors 'none'/);

  const attack = new URL(endpoint);
  attack.searchParams.set('redirect_uri', 'https://attacker.example/callback');
  const rejected = await fetch(attack);
  assert.equal(rejected.status, 400);
  assert.match(await rejected.text(), /Invalid redirect URI/);

  const form = new URLSearchParams({
    sub: 'operator@demo.dev',
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    state,
    code_challenge: challenge,
    code_challenge_method: 'S256',
  });
  const issued = await fetch(new URL('/oidc/authorize', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: form,
    redirect: 'manual',
  });
  assert.equal(issued.status, 302);
  const callback = new URL(issued.headers.get('location'));
  assert.equal(callback.origin + callback.pathname, redirectUri);
  assert.equal(callback.searchParams.get('state'), state);
  assert.ok(callback.searchParams.get('code'));
});

test('token exchange is single-use, verifies PKCE, and has exact-origin CORS', async (t) => {
  const { origin } = await startIssuer(t);
  const { verifier, challenge } = pkce();
  const state = crypto.randomBytes(16).toString('base64url');
  const authorize = new URL('/oidc/authorize', origin);
  authorize.search = new URLSearchParams({
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    state,
    code_challenge: challenge,
    code_challenge_method: 'S256',
  });
  const login = await fetch(authorize);
  assert.equal(login.status, 200);
  const issued = await fetch(new URL('/oidc/authorize', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({
      sub: 'owner@demo.dev',
      client_id: 'solana-payments-spa',
      redirect_uri: redirectUri,
      state,
      code_challenge: challenge,
      code_challenge_method: 'S256',
    }),
    redirect: 'manual',
  });
  const code = new URL(issued.headers.get('location')).searchParams.get('code');

  const preflight = await fetch(new URL('/oidc/token', origin), {
    method: 'OPTIONS',
    headers: {
      Origin: 'http://127.0.0.1:3000',
      'Access-Control-Request-Method': 'POST',
      'Access-Control-Request-Headers': 'content-type',
    },
  });
  assert.equal(preflight.status, 204);
  assert.equal(preflight.headers.get('access-control-allow-origin'), 'http://127.0.0.1:3000');

  const body = new URLSearchParams({
    grant_type: 'authorization_code',
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    code,
    code_verifier: 'incorrect-verifier',
  });
  const invalidProof = await fetch(new URL('/oidc/token', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body,
  });
  assert.equal(invalidProof.status, 400);
  assert.equal((await invalidProof.json()).error, 'invalid_grant');

  body.set('code_verifier', verifier);
  const tokenResponse = await fetch(new URL('/oidc/token', origin), {
    method: 'POST',
    headers: {
      Origin: 'http://127.0.0.1:3000',
      'Content-Type': 'application/x-www-form-urlencoded',
    },
    body,
  });
  assert.equal(tokenResponse.status, 200);
  assert.equal(tokenResponse.headers.get('access-control-allow-origin'), 'http://127.0.0.1:3000');
  const result = await tokenResponse.json();
  const payload = JSON.parse(Buffer.from(result.access_token.split('.')[1], 'base64url').toString());
  assert.equal(payload.sub, 'owner@demo.dev');
  assert.equal(payload.iss, 'http://127.0.0.1/oidc');

  const replay = await fetch(new URL('/oidc/token', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body,
  });
  assert.equal(replay.status, 400);
  assert.equal((await replay.json()).error, 'invalid_grant');

  const denied = await fetch(new URL('/oidc/token', origin), {
    method: 'POST',
    headers: { Origin: 'https://attacker.example', 'Content-Type': 'application/x-www-form-urlencoded' },
    body,
  });
  assert.equal(denied.status, 403);
});

test('authorization page escapes reflected input and request errors are bounded', async (t) => {
  const { origin } = await startIssuer(t);
  const url = new URL('/oidc/authorize', origin);
  url.search = new URLSearchParams({
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    state: '<img src=x onerror=alert(1)>',
    code_challenge: 'bad',
    code_challenge_method: 'plain',
  });
  const response = await fetch(url);
  assert.equal(response.status, 400);
  const html = await response.text();
  assert.doesNotMatch(html, /<img src=x onerror=alert\(1\)>/);
  assert.match(html, /&lt;img/);

  const wrongContentType = await fetch(new URL('/oidc/token', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  });
  assert.equal(wrongContentType.status, 415);

  const oversized = await fetch(new URL('/oidc/authorize', origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: 'x=' + 'a'.repeat(16 * 1024),
  });
  assert.equal(oversized.status, 413);
});

test('access code gates token issuance, and the ungated page says what it is', async (t) => {
  const { verifier, challenge } = pkce();
  const state = crypto.randomBytes(16).toString('base64url');
  const fields = {
    sub: 'owner@demo.dev',
    client_id: 'solana-payments-spa',
    redirect_uri: redirectUri,
    state,
    code_challenge: challenge,
    code_challenge_method: 'S256',
  };

  const gated = await startIssuer(t, { IDP_ACCESS_CODE: 'correct-horse' });
  const page = await fetch(new URL('/oidc/authorize?' + new URLSearchParams(fields), gated.origin));
  const html = await page.text();
  assert.equal(page.status, 200);
  assert.match(html, /name="access_code"/);
  assert.match(html, /Sign in — Tender/);
  assert.doesNotMatch(html, /Choose a demo identity|Demo Owner|Devnet demo/i);

  const wrong = await fetch(new URL('/oidc/authorize', gated.origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ ...fields, access_code: 'wrong' }),
    redirect: 'manual',
  });
  assert.equal(wrong.status, 400);
  assert.match(await wrong.text(), /Access code not accepted/);

  const missing = await fetch(new URL('/oidc/authorize', gated.origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams(fields),
    redirect: 'manual',
  });
  assert.equal(missing.status, 400);

  const right = await fetch(new URL('/oidc/authorize', gated.origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ ...fields, access_code: 'correct-horse' }),
    redirect: 'manual',
  });
  assert.equal(right.status, 302);
  const code = new URL(right.headers.get('location')).searchParams.get('code');
  assert.ok(code);

  const token = await fetch(new URL('/oidc/token', gated.origin), {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({
      grant_type: 'authorization_code',
      client_id: 'solana-payments-spa',
      redirect_uri: redirectUri,
      code,
      code_verifier: verifier,
    }),
  });
  assert.equal(token.status, 200);

  const open = await startIssuer(t);
  const openHtml = await (await fetch(new URL('/oidc/authorize?' + new URLSearchParams(fields), open.origin))).text();
  assert.match(openHtml, /does not verify account ownership/);
  assert.doesNotMatch(openHtml, /devnet test deployment/i);
});

