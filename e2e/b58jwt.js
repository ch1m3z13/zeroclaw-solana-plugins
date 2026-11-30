// Shared helpers for the local E2E harness: base58, RS256 JWT validation,
// and Ed25519 (Solana) signature verification. Test artifact only — not shipped.
'use strict';
const crypto = require('crypto');

const B58 = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
function b58encode(bytes) {
  const u = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let zeros = 0; while (zeros < u.length && u[zeros] === 0) zeros++;
  const digits = [0];
  for (let i = 0; i < u.length; i++) {
    let carry = u[i];
    for (let j = 0; j < digits.length; j++) { carry += digits[j] << 8; digits[j] = carry % 58; carry = (carry / 58) | 0; }
    while (carry > 0) { digits.push(carry % 58); carry = (carry / 58) | 0; }
  }
  let start = digits.length - 1; while (start >= 0 && digits[start] === 0) start--;
  let out = ''; for (let i = start; i >= 0; i--) out += B58[digits[i]];
  for (let i = 0; i < zeros; i++) out = B58[0] + out;
  return out;
}
function b58decode(str) {
  if (typeof str !== 'string' || !str.length) return null;
  let zeros = 0; while (zeros < str.length && str[zeros] === '1') zeros++;
  const rest = str.slice(zeros);
  if (!rest.length) return new Uint8Array(zeros);
  const bytes = [0];
  for (const ch of rest) {
    const idx = B58.indexOf(ch); if (idx === -1) return null;
    let carry = idx;
    for (let j = 0; j < bytes.length; j++) { carry += bytes[j] * 58; bytes[j] = carry & 0xff; carry >>= 8; }
    while (carry > 0) { bytes.push(carry & 0xff); carry >>= 8; }
  }
  let end = bytes.length - 1; while (end > 0 && bytes[end] === 0) end--;
  const out = new Uint8Array(zeros + end + 1);
  for (let i = 0; i <= end; i++) out[zeros + i] = bytes[end - i];
  return out;
}
const b64url = (buf) => Buffer.from(buf).toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

// ---- RS256 JWT validation (mirrors the backend Authenticator) ----
async function fetchJwks(jwksUrl) {
  const res = await fetch(jwksUrl);
  if (!res.ok) throw new Error('jwks fetch ' + res.status);
  const jwks = await res.json();
  const keys = {};
  for (const k of jwks.keys) {
    if (k.kty !== 'RSA' || !k.kid) continue;
    const pub = crypto.createPublicKey({ key: { kty: 'RSA', n: k.n, e: k.e }, format: 'jwk' });
    keys[k.kid] = pub;
  }
  return keys;
}
function validateJwt(token, { issuer, audience, keys }) {
  const parts = token.split('.');
  if (parts.length !== 3) return { ok: false, why: 'shape' };
  const [h, p, s] = parts;
  let header, claims;
  try {
    header = JSON.parse(Buffer.from(h, 'base64url').toString());
    claims = JSON.parse(Buffer.from(p, 'base64url').toString());
  } catch (e) { return { ok: false, why: 'parse' }; }
  if (header.alg !== 'RS256') return { ok: false, why: 'alg' };
  const pub = keys[header.kid];
  if (!pub) return { ok: false, why: 'kid' };
  const okSig = crypto.createVerify('RSA-SHA256').update(`${h}.${p}`).verify(pub, Buffer.from(s, 'base64url'));
  if (!okSig) return { ok: false, why: 'sig' };
  const now = Math.floor(Date.now() / 1000);
  if (claims.iss !== issuer) return { ok: false, why: 'iss' };
  const aud = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
  if (!aud.includes(audience)) return { ok: false, why: 'aud' };
  if (typeof claims.sub !== 'string' || !claims.sub.trim()) return { ok: false, why: 'sub' };
  if (claims.email_verified !== true) return { ok: false, why: 'email_verified' };
  if (typeof claims.exp !== 'number' || claims.exp <= now) return { ok: false, why: 'exp' };
  if (claims.nbf != null && claims.nbf > now) return { ok: false, why: 'nbf' };
  return { ok: true, sub: claims.sub };
}

// ---- Ed25519 (Solana) signature verification ----
// Build a public KeyObject from a raw 32-byte Solana pubkey (SPKI wrap).
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');
function ed25519Verify(pubkeyB58, message, signatureB58) {
  const raw = b58decode(pubkeyB58);
  if (!raw || raw.length !== 32) return false;
  const sig = b58decode(signatureB58);
  if (!sig || sig.length !== 64) return false;
  let pub;
  try { pub = crypto.createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(raw)]), format: 'der', type: 'spki' }); }
  catch (e) { return false; }
  try { return crypto.verify(null, Buffer.from(message, 'utf8'), pub, Buffer.from(sig)); }
  catch (e) { return false; }
}

module.exports = { b58encode, b58decode, b64url, fetchJwks, validateJwt, ed25519Verify };
