// Local E2E harness server: faithful mock of the hosted backend (/v1, /health),
// a proxy for /oidc/* -> the real dev IdP, and a static file server for web/.
// Mirrors the Caddy routing so the UI is exercised end-to-end. Test artifact.
'use strict';
const http = require('http');
const fs = require('fs');
const path = require('path');
const { fetchJwks, validateJwt } = require('./b58jwt');
const { createStore } = require('./store');
const invoices = require('./invoices');

const PORT = parseInt(process.env.E2E_PORT || '8090', 10);
const IDP_URL = process.env.E2E_IDP || 'http://127.0.0.1:8081';
const WEB = path.resolve(__dirname, '..', 'web');
const ISSUER = 'http://127.0.0.1:8090/oidc';
const AUDIENCE = 'solana-payments-api';

const store = createStore();
let jwksKeys = {};
async function keys() {
  if (Object.keys(jwksKeys).length === 0) jwksKeys = await fetchJwks(`${IDP_URL}/oidc/jwks.json`);
  return jwksKeys;
}

function json(res, status, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
  res.end(body);
}
function readBody(req) {
  return new Promise((resolve, reject) => {
    let data = ''; let size = 0;
    req.on('data', (c) => { size += c.length; if (size > 65536) { reject(new Error('too large')); req.destroy(); return; } data += c; });
    req.on('end', () => { if (!data) return resolve({}); try { resolve(JSON.parse(data)); } catch (e) { resolve({ __invalid: true }); } });
    req.on('error', reject);
  });
}
async function auth(req) {
  const h = req.headers.authorization || '';
  const m = h.match(/^Bearer (.+)$/);
  if (!m) throw err(401, 'unauthorized');
  const v = validateJwt(m[1], { issuer: ISSUER, audience: AUDIENCE, keys: await keys() });
  if (!v.ok) throw err(401, 'unauthorized');
  return { sub: v.sub, operator: v.sub === store.OPERATOR_SUB };
}
function err(status, message) { const e = new Error(message); e.status = status; return e; }

async function proxyOidc(req, res) {
  const url = IDP_URL + req.url; // req.url already includes /oidc/...
  const body = req.method === 'POST' ? await rawBody(req) : undefined;
  const upstream = await fetch(url, {
    method: req.method,
    headers: { 'content-type': req.headers['content-type'] || 'application/x-www-form-urlencoded' },
    body,
  });
  const respBody = await upstream.text();
  res.writeHead(upstream.status, {
    'content-type': upstream.headers.get('content-type') || 'text/plain',
    'location': upstream.headers.get('location') || undefined,
    'cache-control': 'no-store',
  });
  res.end(respBody);
}
function rawBody(req) { return new Promise((r) => { let d = ''; req.on('data', (c) => (d += c)); req.on('end', () => r(d)); }); }

const MIME = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.svg': 'image/svg+xml', '.png': 'image/png' };
function serveStatic(req, res) {
  let p = decodeURIComponent((req.url || '/').split('?')[0]);
  if (p === '/') p = '/index.html';
  let file = path.normalize(path.join(WEB, p));
  if (!file.startsWith(WEB)) { res.writeHead(403); return res.end('forbidden'); }
  if (!fs.existsSync(file) || fs.statSync(file).isDirectory()) file = path.join(WEB, 'index.html');
  const ext = path.extname(file);
  res.writeHead(200, { 'Content-Type': MIME[ext] || 'application/octet-stream' });
  res.end(fs.readFileSync(file));
}

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, `http://localhost:${PORT}`);
    const path_ = url.pathname;
    const method = req.method;

    if (path_.startsWith('/oidc/')) return await proxyOidc(req, res);
    if (path_ === '/health/live') return json(res, 200, { status: 'ok' });
    if (path_ === '/health/ready') return json(res, 200, {
      status: 'ok', milestone: 'solana_usdc_invoices', network: 'devnet',
      mint: invoices.MINT, decimals: invoices.DECIMALS, test_mode: true,
    });

    if (!path_.startsWith('/v1/')) return serveStatic(req, res);

    // ---- public checkout (bearer capability, no auth) ----
    let mch = path_.match(/^\/v1\/checkout\/([^/]+)$/);
    if (mch) { const data = invoices.publicCheckout(store, decodeURIComponent(mch[1])); return json(res, 200, data); }

    // ---- operator ----
    mch = path_.match(/^\/v1\/operator\/merchants\/([^/]+)\/review$/);
    if (mch && method === 'POST') {
      const idt = await auth(req); if (!idt.operator) throw err(403, 'operator only');
      const body = await readBody(req);
      const m = store.reviewMerchant(decodeURIComponent(mch[1]), idt.sub, body.decision, body.note);
      return json(res, 200, { merchant: pub(m), network: 'devnet' });
    }
    if (path_ === '/v1/operator/merchants' && method === 'GET') {
      const idt = await auth(req); if (!idt.operator) throw err(403, 'operator only');
      return json(res, 200, { data: store.operatorQueue(), next_cursor: null });
    }

    // ---- merchants (authenticated) ----
    const idt = await auth(req);

    if (path_ === '/v1/merchants' && method === 'GET') return json(res, 200, { data: store.listMerchantsFor(idt.sub), next_cursor: null });
    if (path_ === '/v1/merchants' && method === 'POST') {
      const body = await readBody(req);
      const m = store.createMerchant(String(body.name || '').trim(), idt.sub);
      return json(res, 201, { merchant: pub(m), network: 'devnet' });
    }

    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/approval$/);
    if (mch && method === 'POST') { const m = store.requestApproval(decodeURIComponent(mch[1]), idt.sub); return json(res, 200, { merchant: pub(m), network: 'devnet' }); }

    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/wallets$/);
    if (mch && method === 'GET') return json(res, 200, { data: store.listWallets(decodeURIComponent(mch[1])), next_cursor: null });

    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/wallet-challenges$/);
    if (mch && method === 'POST') {
      const body = await readBody(req);
      const c = store.createChallenge(decodeURIComponent(mch[1]), idt.sub, body.address);
      return json(res, 201, { challenge: c, network: 'devnet' });
    }
    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/wallet-challenges\/([^/]+)\/verify$/);
    if (mch && method === 'POST') {
      const body = await readBody(req);
      const w = store.verifyChallenge(decodeURIComponent(mch[1]), decodeURIComponent(mch[2]), idt.sub, body.signature);
      return json(res, 200, { wallet: w, network: 'devnet' });
    }

    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/api-keys$/);
    if (mch && method === 'POST') {
      const body = await readBody(req);
      const k = store.issueApiKey(decodeURIComponent(mch[1]), idt.sub, String(body.name || '').trim(), body.scope);
      return json(res, 201, { api_key: k });
    }
    if (mch && method === 'GET') return json(res, 200, { data: store.listApiKeys(decodeURIComponent(mch[1]), idt.sub), next_cursor: null });
    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/api-keys\/([^/]+)$/);
    if (mch && method === 'DELETE') { store.revokeApiKey(decodeURIComponent(mch[1]), idt.sub, decodeURIComponent(mch[2])); return json(res, 204, {}); }

    mch = path_.match(/^\/v1\/merchants\/([^/]+)\/invoices$/);
    if (mch && method === 'POST') {
      const body = await readBody(req);
      const idem = req.headers['idempotency-key'];
      const data = invoices.createInvoice(store, decodeURIComponent(mch[1]), idt.sub, body, idem);
      return json(res, data.idempotent_replay ? 200 : 201, data);
    }
    if (mch && method === 'GET') return json(res, 200, invoices.listInvoices(store, decodeURIComponent(mch[1]), idt.sub));

    return json(res, 404, { detail: 'not found' });
  } catch (e) {
    const status = e.status || 500;
    json(res, status, { detail: e.message || 'error' });
  }
});

function pub(m) { const { members, ...rest } = m; return rest; }

server.listen(PORT, '127.0.0.1', () => {
  console.log(`[e2e] harness on http://127.0.0.1:${PORT} (idp=${IDP_URL}, web=${WEB})`);
});
