// Helpers: base64url, SHA-256, random, base58, DOM, formatting. No deps.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const cfg = window.APP_CONFIG;

  const PRODUCT = 'Tender';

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

  // --- Brand mark ---
  // The same tilted diamond as the avatar and the PAID seal, drawn as SVG so it
  // is crisp at any size and inherits the surface colour.
  function mark(size) {
    const NS = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('viewBox', '0 0 64 64');
    svg.setAttribute('aria-hidden', 'true');
    svg.setAttribute('width', String(size || 22));
    svg.setAttribute('height', String(size || 22));
    const group = document.createElementNS(NS, 'g');
    group.setAttribute('transform', 'rotate(-8 32 32)');
    const ring = document.createElementNS(NS, 'path');
    ring.setAttribute('d', 'M32 12 52 32 32 52 12 32Z');
    ring.setAttribute('fill', 'none');
    ring.setAttribute('stroke', 'currentColor');
    ring.setAttribute('stroke-width', '4');
    const core = document.createElementNS(NS, 'path');
    core.setAttribute('d', 'M32 26.5 37.5 32 32 37.5 26.5 32Z');
    core.setAttribute('fill', 'var(--teal-2)');
    group.appendChild(ring);
    group.appendChild(core);
    svg.appendChild(group);
    return svg;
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
  // Display-only money formatting. The API sends the canonical Solana Pay
  // decimal ("25.5", "120", "0.001"), which must stay exact for the URI, the QR
  // payload and copies. Everything a human reads goes through fmtAmount.
  function fmtAmount(value) {
    const raw = String(value == null ? '' : value).trim();
    if (!/^\d+(\.\d+)?$/.test(raw)) return raw;
    const parts = raw.split('.');
    const whole = parts[0].replace(/\B(?=(\d{3})+(?!\d))/g, ',');
    const fraction = (parts[1] || '').replace(/0+$/, '').slice(0, 6);
    return whole + '.' + fraction.padEnd(2, '0');
  }

  // Single source of truth for the deployment network: the API's answer wins
  // over the build-time default, and nothing renders a network word before the
  // answer exists.
  function network() {
    return (APP.networkInfo && APP.networkInfo.network) || cfg.network || '';
  }
  function networkLabel(value) {
    if (value === 'devnet') return 'Solana devnet';
    if (value === 'mainnet-beta') return 'Solana mainnet';
    return 'Solana';
  }
  function networkShort(value) {
    if (value === 'devnet') return 'devnet';
    if (value === 'mainnet-beta') return 'mainnet';
    return 'Solana';
  }

  const STATUS_LABELS = {
    draft: 'Draft',
    pending: 'Pending',
    approved: 'Approved',
    rejected: 'Rejected',
    suspended: 'Suspended',
    paid: 'Paid',
    review_required: 'Review required',
    expired: 'Expired',
    invalid: 'Invalid link',
  };
  function statusLabel(status) {
    if (STATUS_LABELS[status]) return STATUS_LABELS[status];
    return status ? status.charAt(0).toUpperCase() + status.slice(1) : '';
  }
  function statusTone(status) {
    return status === 'pending' ? 'pending-pay' : status;
  }

  function setTitle(text) {
    document.title = text ? text + ' · ' + PRODUCT : PRODUCT;
  }

  // Destructive actions ask first, in the user's own words, with the object
  // named. Resolves true only on explicit confirmation.
  function confirmAction({ title, body, confirmLabel, danger }) {
    return new Promise((resolve) => {
      const dialog = document.createElement('dialog');
      dialog.className = 'confirm';
      const heading = el('h3', { text: title });
      const text = el('p', { text: body });
      const cancel = el('button', { type: 'button', class: 'btn ghost', text: 'Cancel' });
      const ok = el('button', { type: 'button', class: 'btn ' + (danger ? 'danger' : 'primary'), text: confirmLabel || 'Confirm' });
      const actions = el('div', { class: 'actions' }, cancel, ok);
      dialog.appendChild(heading);
      dialog.appendChild(text);
      dialog.appendChild(actions);
      document.body.appendChild(dialog);
      let settled = false;
      const close = (value) => {
        if (settled) return;
        settled = true;
        dialog.close();
        dialog.remove();
        resolve(value);
      };
      cancel.addEventListener('click', () => close(false));
      ok.addEventListener('click', () => close(true));
      dialog.addEventListener('cancel', (event) => { event.preventDefault(); close(false); });
      dialog.addEventListener('click', (event) => { if (event.target === dialog) close(false); });
      dialog.showModal();
      cancel.focus();
    });
  }

  function fmtDate(iso) {
    if (!iso) return '—';
    const d = new Date(iso);
    if (isNaN(d)) return iso;
    return d.toLocaleString(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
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
    el, clear, esc, toast, mark,
    fmtAmount, fmtDate, timeLeft, shortAddr,
    network, networkLabel, networkShort,
    statusLabel, statusTone, setTitle,
    confirmAction,
  };
})();
