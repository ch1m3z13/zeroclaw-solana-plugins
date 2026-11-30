// Mock store for the local E2E harness. Faithful to the hosted backend contract
// (exact shapes + status transitions + real Ed25519 wallet-proof verification).
// Test artifact only — not shipped.
'use strict';
const crypto = require('crypto');
const { b58decode, ed25519Verify } = require('./b58jwt');

const NETWORK = 'devnet';
const OPERATOR_SUB = 'operator@demo.dev';

function nowIso() { return new Date().toISOString(); }
function uuid() { return crypto.randomUUID(); }
function randB58(len) { return require('./b58jwt').b58encode(crypto.randomBytes(len)); }

function createStore() {
  const state = {
    merchants: new Map(),   // id -> {id,name,status,requested_at,reviewed_at,review_note,created_at,updated_at,members:{sub:role}}
    wallets: new Map(),     // merchantId -> {id,address,network,is_default,verified_at}
    challenges: new Map(),  // challengeId -> {merchant_id,address,network,message,nonce,expires_at,used}
    apiKeys: new Map(),     // merchantId -> [ {id,name,scope,token,created_at,revoked_at} ]
    invoices: new Map(),    // merchantId -> [ invoice ]
    checkoutTokens: new Map(), // token -> {merchantId, invoiceId}
    idem: new Map(),        // `${merchantId}|${key}` -> {hash, invoiceId}
    operatorSub: OPERATOR_SUB,
  };

  const isMember = (m, sub) => m.members[sub];
  const isOwner = (m, sub) => m.members[sub] === 'owner';
  const isOperator = (sub) => sub === state.operatorSub;
  const independent = (m, sub) => isOperator(sub) && !isMember(m, sub);

  function createMerchant(name, sub) {
    const id = uuid();
    const m = {
      id, name, status: 'draft', requested_at: null, reviewed_at: null,
      review_note: null, created_at: nowIso(), updated_at: nowIso(),
      members: { [sub]: 'owner' },
    };
    state.merchants.set(id, m);
    return m;
  }
  function listMerchantsFor(sub) {
    return [...state.merchants.values()]
      .filter((m) => m.members[sub])
      .map((m) => ({ merchant: publicMerchant(m), role: m.members[sub] }));
  }
  function getMerchant(id) { return state.merchants.get(id) || null; }

  function requestApproval(id, sub) {
    const m = getMerchant(id);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    if (!['draft', 'rejected'].includes(m.status)) throw http(409, 'cannot request review in current status');
    m.status = 'pending'; m.requested_at = nowIso(); m.updated_at = nowIso();
    return m;
  }

  // --- Wallet challenges / proofs ---
  function createChallenge(merchantId, sub, address) {
    const m = getMerchant(merchantId);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    if (m.status === 'suspended') throw http(409, 'merchant suspended');
    const raw = b58decode(address);
    if (!raw || raw.length !== 32) throw http(400, 'address must be a 32-byte base58 pubkey');
    // Invalidate prior outstanding challenges for this merchant.
    for (const [cid, c] of state.challenges) if (c.merchant_id === merchantId && !c.used) state.challenges.delete(cid);
    const id = uuid();
    const nonce = randB58(16);
    const message =
      `Solana payments wallet ownership challenge\n` +
      `network: ${NETWORK}\nmerchant: ${m.name}\nmerchant_id: ${m.id}\nuser: ${sub}\n` +
      `address: ${address}\norigin: local-e2e\nchallenge: ${id}\nnonce: ${nonce}\n` +
      `issued_at: ${nowIso()}\nexpires_at: ${new Date(Date.now() + 5 * 60 * 1000).toISOString()}\n` +
      `This proves control of the wallet above. It is not a transaction and authorizes no transfer.`;
    const c = { merchant_id: merchantId, address, network: NETWORK, message, nonce, expires_at: new Date(Date.now() + 5 * 60 * 1000).toISOString(), used: false };
    state.challenges.set(id, c);
    return { id, address, network: NETWORK, message, expires_at: c.expires_at };
  }
  function verifyChallenge(merchantId, challengeId, sub, signature) {
    const m = getMerchant(merchantId);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    const c = state.challenges.get(challengeId);
    if (!c || c.merchant_id !== merchantId) throw http(404, 'unknown challenge');
    if (c.used) throw http(409, 'challenge already used');
    if (new Date(c.expires_at).getTime() < Date.now()) throw http(409, 'challenge expired');
    const ok = ed25519Verify(c.address, c.message, signature);
    if (!ok) throw http(409, 'invalid signature');
    c.used = true;
    const wallet = { id: uuid(), address: c.address, network: c.network, is_default: true, verified_at: nowIso() };
    state.wallets.set(merchantId, wallet);
    return wallet;
  }
  function listWallets(merchantId) {
    const w = state.wallets.get(merchantId);
    return w ? [w] : [];
  }

  // --- API keys ---
  function issueApiKey(merchantId, sub, name, scope) {
    const m = getMerchant(merchantId);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    if (m.status === 'suspended') throw http(409, 'suspended');
    if (!['read', 'write'].includes(scope)) throw http(400, 'scope must be read or write');
    const arr = state.apiKeys.get(merchantId) || [];
    if (arr.filter((k) => !k.revoked_at).length >= 20) throw http(409, 'too many active keys');
    const key = { id: uuid(), name, scope, token: `${m.id}:${crypto.randomBytes(32).toString('base64url')}`, created_at: nowIso(), revoked_at: null };
    arr.push(key); state.apiKeys.set(merchantId, arr);
    return key;
  }
  function listApiKeys(merchantId, sub) {
    const m = getMerchant(merchantId);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    return (state.apiKeys.get(merchantId) || []).map(({ token, ...rest }) => rest);
  }
  function revokeApiKey(merchantId, sub, keyId) {
    const m = getMerchant(merchantId);
    if (!m || !isOwner(m, sub)) throw http(403, 'forbidden');
    const arr = state.apiKeys.get(merchantId) || [];
    const key = arr.find((k) => k.id === keyId);
    if (!key) throw http(404, 'unknown key');
    key.revoked_at = nowIso();
    return true;
  }

  // --- Operator ---
  function operatorQueue() {
    return [...state.merchants.values()].filter((m) => m.status === 'pending').map(publicMerchant);
  }
  function reviewMerchant(merchantId, sub, decision, note) {
    const m = getMerchant(merchantId);
    if (!m) throw http(404, 'unknown merchant');
    if (!independent(m, sub)) throw http(403, 'operator must be independent of the merchant');
    if (!note || !note.trim()) throw http(400, 'note is required');
    const t = { approve: ['pending', 'suspended'], reject: ['pending'], suspend: ['approved'] }[decision];
    if (!t || !t.includes(m.status)) throw http(409, `cannot ${decision} in status ${m.status}`);
    m.status = decision === 'approve' ? 'approved' : decision;
    m.reviewed_at = nowIso(); m.review_note = note.trim(); m.updated_at = nowIso();
    return m;
  }

  return {
    state, NETWORK, OPERATOR_SUB,
    isMember, isOwner, isOperator,
    createMerchant, listMerchantsFor, getMerchant, requestApproval,
    createChallenge, verifyChallenge, listWallets,
    issueApiKey, listApiKeys, revokeApiKey,
    operatorQueue, reviewMerchant,
  };
}

function publicMerchant(m) {
  const { members, ...rest } = m;
  return rest;
}
function http(status, message) { const e = new Error(message); e.status = status; return e; }

module.exports = { createStore, publicMerchant, http, uuid, randB58, nowIso };
