const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '..', 'api.js'), 'utf8');

function createStorage(values = {}) {
  const data = new Map(Object.entries(values));
  return {
    getItem(key) { return data.has(key) ? data.get(key) : null; },
    setItem(key, value) { data.set(key, String(value)); },
    removeItem(key) { data.delete(key); },
  };
}

function loadAuth({ search = '', session = {}, local = {}, fetchImpl } = {}) {
  const messages = [];
  const redirects = [];
  const location = {
    search,
    pathname: '/callback',
    hash: '',
    origin: 'https://frontend.test',
    replace(url) { redirects.push(url); },
  };
  const app = {
    util: {
      toast(message, kind) { messages.push({ message, kind }); },
      randomB64url() { return 'random'; },
      sha256B64url: async () => 'challenge',
    },
  };
  const context = {
    window: {
      APP: app,
      APP_CONFIG: {
        apiBase: '',
        operatorSubject: '',
        oidc: {
          clientId: 'test-client',
          authorize: 'https://idp.test/authorize',
          token: 'https://idp.test/token',
          callbackPath: '/callback',
        },
      },
    },
    localStorage: createStorage(local),
    sessionStorage: createStorage(session),
    location,
    history: {
      replaceState(_state, _title, url) {
        this.url = url;
      },
    },
    document: { title: 'Test' },
    URLSearchParams,
    atob,
    fetch: fetchImpl || (async () => { throw new Error('unexpected fetch'); }),
    TextEncoder,
    Uint8Array,
    btoa,
    setTimeout,
    clearTimeout,
  };
  vm.runInNewContext(source, context, { filename: 'api.js' });
  return {
    auth: app.auth,
    location,
    history: context.history,
    messages,
    redirects,
    localStorage: context.localStorage,
    sessionStorage: context.sessionStorage,
  };
}

test('OIDC callback rejects missing state and does not exchange the code', async () => {
  let fetchCalls = 0;
  const auth = loadAuth({
    search: '?code=authorization-code',
    session: { oidc_verifier: 'verifier' },
    fetchImpl: async () => { fetchCalls++; },
  });

  assert.equal(await auth.auth.handleCallback(), true);
  assert.equal(fetchCalls, 0);
  assert.equal(auth.redirects.at(-1), '#/login');
  assert.match(auth.messages.at(-1).message, /state mismatch/i);
});

test('OIDC callback rejects a mismatched state', async () => {
  let fetchCalls = 0;
  const auth = loadAuth({
    search: '?code=authorization-code&state=wrong',
    session: { oidc_state: 'expected', oidc_verifier: 'verifier' },
    fetchImpl: async () => { fetchCalls++; },
  });

  await auth.auth.handleCallback();
  assert.equal(fetchCalls, 0);
  assert.equal(auth.redirects.at(-1), '#/login');
});

test('OIDC provider errors are reported without exchanging a code', async () => {
  let fetchCalls = 0;
  const auth = loadAuth({
    search: '?error=access_denied&error_description=Sign-in%20cancelled&state=expected',
    session: { oidc_state: 'expected', oidc_verifier: 'verifier' },
    fetchImpl: async () => { fetchCalls++; },
  });

  await auth.auth.handleCallback();
  assert.equal(fetchCalls, 0);
  assert.equal(auth.redirects.at(-1), '#/login');
  assert.match(auth.messages.at(-1).message, /Sign-in cancelled/);
  assert.equal(auth.history.url, '/callback');
});

test('valid OIDC callback stores the access token for this tab and clears callback query', async () => {
  const payload = Buffer.from(JSON.stringify({ sub: 'merchant@example.test' })).toString('base64url');
  let request;
  const auth = loadAuth({
    search: '?code=authorization-code&state=expected',
    session: { oidc_state: 'expected', oidc_verifier: 'verifier' },
    fetchImpl: async (url, options) => {
      request = { url, options };
      return {
        ok: true,
        statusText: 'OK',
        async json() { return { access_token: 'header.' + payload + '.signature' }; },
      };
    },
  });

  await auth.auth.handleCallback();
  assert.equal(request.url, 'https://idp.test/token');
  assert.equal(auth.sessionStorage.getItem('sp_access_token'), 'header.' + payload + '.signature');
  assert.equal(auth.auth.getToken(), 'header.' + payload + '.signature');
  assert.equal(auth.localStorage.getItem('sp_access_token'), null);
  assert.equal(auth.localStorage.getItem('sp_sub'), 'merchant@example.test');
  assert.equal(auth.history.url, '/callback');
  assert.equal(auth.redirects.at(-1), '#/merchant');
});

test('legacy localStorage access tokens are discarded', () => {
  const auth = loadAuth({ local: { sp_access_token: 'old-token' } });

  assert.equal(auth.auth.getToken(), '');
  assert.equal(auth.localStorage.getItem('sp_access_token'), null);
});
