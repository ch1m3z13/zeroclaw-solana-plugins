// Helpers: base64url, SHA-256, random, base58, DOM, formatting. No deps.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});

  const B58_ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

  function b64url(bytes) {
    let s = '';
    const u = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    for (let i = 0; i < u.length; i++) s += String.fromCharCode(u[i]);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  function b64urlJson(obj) {
    return b64url(new TextEncoder().encode(JSON.stringify(obj)));
  }
  async function sha256B64url(str) {
    const data = new TextEncoder().encode(str);
    const digest = await crypto.subtle.digest('SHA-256', data);
    return b64url(new Uint8Array(digest));
  }
  function randomB64url(n) {
    const arr = new Uint8Array(n);
    crypto.getRandomValues(arr);
    return b64url(arr);
  }

  // base58 encode (bytes -> string)
  function b58encode(bytes) {
    const u = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let zeros = 0;
    while (zeros < u.length && u[zeros] === 0) zeros++;
    const digits = [0];
    for (let i = 0; i < u.length; i++) {
      let carry = u[i];
      for (let j = 0; j < digits.length; j++) {
        carry += digits[j] << 8;
        digits[j] = carry % 58;
        carry = (carry / 58) | 0;
      }
      while (carry > 0) {
        digits.push(carry % 58);
        carry = (carry / 58) | 0;
      }
    }
    // Emit value digits (skip leading zero digits, including an all-zero value).
    let start = digits.length - 1;
    while (start >= 0 && digits[start] === 0) start--;
    let out = '';
    for (let i = start; i >= 0; i--) out += B58_ALPHABET[digits[i]];
    for (let i = 0; i < zeros; i++) out = B58_ALPHABET[0] + out;
    return out;
  }
  // base58 decode (string -> Uint8Array | null if invalid)
  function b58decode(str) {
    if (typeof str !== 'string' || str.length === 0) return null;
    let zeros = 0;
    while (zeros < str.length && str[zeros] === '1') zeros++;
    const rest = str.slice(zeros);
    if (rest.length === 0) return new Uint8Array(zeros); // value is zero
    const bytes = [0];
    for (let i = 0; i < rest.length; i++) {
      const idx = B58_ALPHABET.indexOf(rest[i]);
      if (idx === -1) return null;
      let carry = idx;
      for (let j = 0; j < bytes.length; j++) {
        carry += bytes[j] * 58;
        bytes[j] = carry & 0xff;
        carry >>= 8;
      }
      while (carry > 0) {
        bytes.push(carry & 0xff);
        carry >>= 8;
      }
    }
    let end = bytes.length - 1;
    while (end > 0 && bytes[end] === 0) end--;
    const out = new Uint8Array(zeros + end + 1);
    // `bytes` is least-significant-first; emit big-endian after the leading zeros.
    for (let i = 0; i <= end; i++) out[zeros + i] = bytes[end - i];
    return out;
  }

  // --- DOM helpers ---
  function el(tag, attrs, ...children) {
    const node = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (v == null || v === false) continue;
        if (k === 'class') node.className = v;
        else if (k === 'html') node.innerHTML = v;
        else if (k.startsWith('on') && typeof v === 'function') node.addEventListener(k.slice(2), v);
        else if (k === 'value') node.value = v;
        else if (k === 'text') node.textContent = v;
        else if (v === true) node.setAttribute(k, '');
        else node.setAttribute(k, v);
      }
    }
    for (const c of children.flat()) {
      if (c == null || c === false) continue;
      node.appendChild(typeof c === 'string' ? document.createTextNode(c) : c);
    }
    return node;
  }
  function clear(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
    return node;
  }
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }

  // --- Toast ---
  let toastTimer = null;
  function toast(msg, kind) {
    let t = document.getElementById('toast');
    if (!t) {
      t = el('div', { id: 'toast', class: 'toast' });
      document.body.appendChild(t);
    }
    t.textContent = msg;
    t.className = 'toast' + (kind ? ' ' + kind : '');
    t.setAttribute('role', kind === 'err' ? 'alert' : 'status');
    t.setAttribute('aria-live', kind === 'err' ? 'assertive' : 'polite');
    t.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { t.hidden = true; }, 3800);
  }

  // --- Formatting ---
  function fmtMoney(amountStr) {
    // amount is a canonical decimal string like "12.34"
    return String(amountStr == null ? '' : amountStr);
  }
  function fmtDate(iso) {
    if (!iso) return '—';
    const d = new Date(iso);
    if (isNaN(d)) return iso;
    return d.toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  }
  function timeLeft(iso) {
    if (!iso) return '—';
    const ms = new Date(iso).getTime() - Date.now();
    if (ms <= 0) return 'expired';
    const s = Math.floor(ms / 1000);
    const m = Math.floor(s / 60);
    const h = Math.floor(m / 60);
    if (h > 0) return `${h}h ${m % 60}m`;
    return `${m}m ${s % 60}s`;
  }
  function shortAddr(a) {
    if (!a) return '';
    return a.length > 12 ? a.slice(0, 4) + '…' + a.slice(-4) : a;
  }

  APP.util = {
    b64url, b64urlJson, sha256B64url, randomB64url,
    b58encode, b58decode,
    el, clear, esc, toast,
    fmtMoney, fmtDate, timeLeft, shortAddr,
  };
})();
