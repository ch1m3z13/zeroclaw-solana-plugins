// Invoice + public-checkout logic for the E2E harness. Matches the backend:
// exact decimal-string amounts, 6-decimal devnet USDC, idempotency, 30-min
// expiry, Solana Pay URI, bearer checkout capability. Test artifact only.
'use strict';
const crypto = require('crypto');
const { b58encode } = require('./b58jwt');
const { uuid, nowIso, http } = require('./store');

const MINT = '4zMMC9srt5Ri5X14GAgXhaHii3GnPAEERYPJgZJDncDU';
const DECIMALS = 6;
const NETWORK = 'devnet';
const ORIGIN = 'http://127.0.0.1:8090';
const WARNING = 'DEVNET TEST ONLY: manually switch your wallet to devnet. Tokens have no financial value. Settlement verification is available but requires a running finalization worker and trusted devnet RPC; the capability flag is not proof of payment.';

// Parse a canonical decimal string into base units (BigInt to avoid float error).
function parseAmount(s) {
  if (typeof s !== 'string' || !/^\d+(\.\d{1,6})?$/.test(s)) throw http(400, 'amount must be a positive decimal string (max 6 decimals)');
  const [whole, frac = ''] = s.split('.');
  if (whole.length > 18) throw http(400, 'amount too large');
  const micros = BigInt(whole) * 1000000n + BigInt((frac + '000000').slice(0, 6));
  if (micros <= 0n) throw http(400, 'amount must be > 0');
  if (micros > 18446744073709551615n) throw http(400, 'amount exceeds u64');
  return micros;
}
function toDecimalString(micros) {
  const whole = micros / 1000000n;
  const frac = (micros % 1000000n).toString().padStart(6, '0').replace(/0+$/, '');
  return frac ? `${whole}.${frac}` : `${whole}`;
}
function solanaPayUri(recipient, amountMicros, reference) {
  return `solana:${recipient}?amount=${toDecimalString(amountMicros)}&spl-token=${MINT}&reference=${reference}`;
}
function policy(m) {
  return {
    version: 'devnet-usdc-v1', decision: 'allow',
    network: NETWORK, mint: MINT, decimals: DECIMALS,
    evidence: { wallet_id: null, verified_at: null },
    limitations: ['live token risk is not assessed', 'settlement is not monitored'],
  };
}

function createInvoice(store, merchantId, sub, input, idemKey) {
  const m = store.getMerchant(merchantId);
  if (!m || !store.isMember(m, sub)) throw http(403, 'forbidden');
  if (!(store.isOwner(m, sub))) throw http(403, 'owner or admin required');
  if (m.status === 'suspended') throw http(409, 'merchant suspended');
  const wallet = store.state.wallets.get(merchantId);
  if (!wallet || !wallet.is_default) throw http(409, 'no verified default receiving wallet');
  if (!idemKey) throw http(400, 'Idempotency-Key header required');

  const description = input.description == null ? null : String(input.description).trim();
  const externalId = input.external_id == null ? null : String(input.external_id).trim();
  const micros = parseAmount(input.amount);
  const hash = crypto.createHash('sha256').update(`${micros}|${description || ''}|${externalId || ''}`).digest('hex');

  const ikey = `${merchantId}|${idemKey}`;
  const existing = store.state.idem.get(ikey);
  if (existing) {
    if (existing.hash !== hash) throw http(409, 'idempotency key reused with a different payload');
    const inv = store.state.invoices.get(merchantId).find((i) => i.id === existing.invoiceId);
    return { invoice: render(inv, m, false), idempotent_replay: true, mainnet_payments_enabled: false };
  }

  const now = Date.now();
  const reference = b58encode(crypto.randomBytes(32));
  const token = `${m.id}${crypto.randomBytes(32).toString('base64url')}`;
  const inv = {
    id: uuid(), merchant_id: m.id, wallet_id: wallet.id, recipient: wallet.address,
    network: NETWORK, mint: MINT, decimals: DECIMALS,
    amount_base_units: micros.toString(), reference,
    description, external_id: externalId, status: 'pending',
    payment_receipt: null, payment_review_required: false,
    policy: policy(m), checkout_origin: ORIGIN, checkout_token: token,
    created_at: new Date(now).toISOString(),
    expires_at: new Date(now + 30 * 60 * 1000).toISOString(),
    test_mode: true,
  };
  (store.state.invoices.get(m.id) || store.state.invoices.set(m.id, []).get(m.id)).push(inv);
  store.state.checkoutTokens.set(token, { merchantId: m.id, invoiceId: inv.id });
  store.state.idem.set(ikey, { hash, invoiceId: inv.id });
  return { invoice: render(inv, m, false), idempotent_replay: false, mainnet_payments_enabled: false };
}

function listInvoices(store, merchantId, sub) {
  const m = store.getMerchant(merchantId);
  if (!m || !store.isMember(m, sub)) throw http(403, 'forbidden');
  const data = (store.state.invoices.get(merchantId) || []).map((inv) => render(inv, m, false));
  return { data, next_cursor: null };
}

function publicCheckout(store, token) {
  const ref = store.state.checkoutTokens.get(token);
  if (!ref) throw http(404, 'unknown checkout token');
  const m = store.getMerchant(ref.merchantId);
  const inv = (store.state.invoices.get(ref.merchantId) || []).find((i) => i.id === ref.invoiceId);
  if (!m || !inv) throw http(404, 'unknown checkout token');
  return { checkout: renderPublic(inv, m), mainnet_payments_enabled: false };
}

function render(inv, m, _unused) {
  const expired = new Date(inv.expires_at).getTime() <= Date.now();
  const suspended = m.status === 'suspended';
  const status = expired ? 'expired' : inv.status;
  const micros = BigInt(inv.amount_base_units);
  const payUrl = (!suspended && !expired && inv.status === 'pending') ? solanaPayUri(inv.recipient, micros, inv.reference) : null;
  return {
    id: inv.id, merchant_id: inv.merchant_id, wallet_id: inv.wallet_id, recipient: inv.recipient,
    network: inv.network, mint: inv.mint, decimals: inv.decimals,
    amount_base_units: inv.amount_base_units, amount: toDecimalString(micros),
    reference: inv.reference, description: inv.description, external_id: inv.external_id,
    status, payment_receipt: inv.payment_receipt, payment_review_required: inv.payment_review_required,
    policy: inv.policy, checkout_url: `${inv.checkout_origin}/v1/checkout/${inv.checkout_token}`,
    solana_pay_url: payUrl, created_at: inv.created_at, expires_at: inv.expires_at,
    test_mode: true, settlement_verification_enabled: true, warning: WARNING,
  };
}
function renderPublic(inv, m) {
  const expired = new Date(inv.expires_at).getTime() <= Date.now();
  const status = expired ? 'expired' : inv.status;
  const micros = BigInt(inv.amount_base_units);
  const payUrl = (!expired && inv.status === 'pending') ? solanaPayUri(inv.recipient, micros, inv.reference) : null;
  return {
    merchant_name: m.name, recipient: inv.recipient, network: inv.network, mint: inv.mint,
    decimals: inv.decimals, amount_base_units: inv.amount_base_units, amount: toDecimalString(micros),
    reference: inv.reference, description: inv.description, status,
    payment_receipt: inv.payment_receipt, payment_review_required: inv.payment_review_required,
    expires_at: inv.expires_at, solana_pay_url: payUrl,
    test_mode: true, settlement_verification_enabled: true, warning: WARNING,
  };
}

module.exports = { MINT, DECIMALS, createInvoice, listInvoices, publicCheckout };
