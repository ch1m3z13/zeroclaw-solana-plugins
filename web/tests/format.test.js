const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '..', 'lib.js'), 'utf8');

function load({ network = 'devnet' } = {}) {
  const window = { APP_CONFIG: { network } };
  const document = { title: '' };
  const sandbox = { window, document, btoa: (s) => Buffer.from(s, 'binary').toString('base64') };
  vm.runInNewContext(source, sandbox);
  return { util: window.APP.util, window, document };
}

test('amounts display with at least two decimals and grouping', () => {
  const { util } = load();
  assert.equal(util.fmtAmount('25.5'), '25.50');
  assert.equal(util.fmtAmount('120'), '120.00');
  assert.equal(util.fmtAmount('1000'), '1,000.00');
  assert.equal(util.fmtAmount('9.99'), '9.99');
  assert.equal(util.fmtAmount('12.340000'), '12.34');
  assert.equal(util.fmtAmount('0.000001'), '0.000001');
  assert.equal(util.fmtAmount('1234567.891'), '1,234,567.891');
});

test('unparseable amounts pass through untouched, never mangled', () => {
  const { util } = load();
  assert.equal(util.fmtAmount(''), '');
  assert.equal(util.fmtAmount(null), '');
  assert.equal(util.fmtAmount('1e6'), '1e6');
  assert.equal(util.fmtAmount('12,34'), '12,34');
});

test('status enums render as human labels with a stable tone class', () => {
  const { util } = load();
  assert.equal(util.statusLabel('review_required'), 'Review required');
  assert.equal(util.statusLabel('paid'), 'Paid');
  assert.equal(util.statusLabel('draft'), 'Draft');
  assert.equal(util.statusLabel('weird_state'), 'Weird_state');
  assert.equal(util.statusLabel(''), '');
  assert.equal(util.statusTone('pending'), 'pending-pay');
  assert.equal(util.statusTone('review_required'), 'review_required');
});

test('network label follows the API answer, not the build default', () => {
  const { util, window } = load({ network: 'devnet' });
  assert.equal(util.network(), 'devnet');
  assert.equal(util.networkLabel('devnet'), 'Solana devnet');
  assert.equal(util.networkLabel('mainnet-beta'), 'Solana mainnet');
  assert.equal(util.networkShort('mainnet-beta'), 'mainnet');
  window.APP.networkInfo = { network: 'mainnet-beta' };
  assert.equal(util.network(), 'mainnet-beta');
});

test('titles carry the product name only when there is a subject', () => {
  const { util, document } = load();
  util.setTitle('Acme Store');
  assert.equal(document.title, 'Acme Store · Tender');
  util.setTitle('');
  assert.equal(document.title, 'Tender');
});

test('timestamps do not mix a 24-hour clock with an AM/PM suffix', () => {
  const { util } = load();
  const formatted = util.fmtDate('2026-12-09T15:05:00Z');
  assert.match(formatted, /\d{1,2}:\d{2}\s?(AM|PM)/);
  assert.doesNotMatch(formatted, /\b0\d:\d{2}\s?(AM|PM)/);
});
