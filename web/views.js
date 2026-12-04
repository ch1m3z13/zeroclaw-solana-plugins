// Views: login, public checkout (customer), operator console.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const cfg = window.APP_CONFIG;
  const api = APP.api;
  const qrGenerations = new WeakMap();

  function networkLabel(network) {
    return network === 'devnet' ? 'Solana devnet' : network === 'mainnet-beta' ? 'Solana mainnet' : 'Solana';
  }

  function statusClass(status) {
    return status === 'pending' ? 'pending-pay' : status;
  }

  function topbar(active) {
    const sub = APP.auth.getSub();
    const network = APP.networkInfo?.network || cfg.network;
    const opLink = APP.auth.isOperator()
      ? U.el('a', { href: '#/operator', class: 'btn sm ghost', text: 'Operator console' })
      : null;
    return U.el('header', { class: 'topbar' },
      U.el('div', { class: 'brand' }, U.el('span', { class: 'mark' }, '◈'), 'Solana Payments'),
      U.el('span', {
        class: 'badge ' + (network === 'devnet' ? 'devnet' : 'mainnet'),
      }, network === 'devnet' ? 'DEVNET · test only' : 'MAINNET · real funds'),
      U.el('div', { class: 'spacer' }),
      opLink,
      sub ? U.el('span', { class: 'muted small' }, sub) : null,
      U.el('button', { class: 'btn sm ghost', onclick: APP.auth.logout, text: 'Sign out' }),
    );
  }

  // ---- Login ----
  function login() {
    return U.el('div', { class: 'auth-wrap' },
      U.el('div', { class: 'card auth-card' },
        U.el('div', { class: 'auth-hero' },
          U.el('div', { class: 'mark' }, '◈'),
          U.el('h1', { text: 'Solana Payments' }),
          U.el('p', { text: 'Non-custodial USDC invoicing. Verify every payment in your wallet before approving.' }),
        ),
        U.el('div', { class: 'callout warn' }, cfg.network === 'devnet'
          ? 'Devnet test deployment only. Tokens have no financial value. The separate reconciliation worker updates invoice status from finalized transactions.'
          : 'Mainnet uses real USDC with financial value. Carefully verify the amount, recipient, and network in your wallet. Invoice status is updated by the separate reconciliation worker.'),
        U.el('button', { class: 'btn primary block', onclick: APP.auth.startLogin, text: 'Sign in to continue' }),
        U.el('p', { class: 'hint', style: 'margin-top:14px' },
          'Sign-in is provided by this deployment’s configured identity provider.'),
      ),
    );
  }

  // ---- Public checkout (customer) ----
  function renderQr(container, text) {
    const generation = (qrGenerations.get(container) || 0) + 1;
    qrGenerations.set(container, generation);
    U.clear(container);
    if (!text) {
      container.appendChild(U.el('div', { class: 'qr-fallback' }, 'A payment request is not available for this invoice.'));
      return;
    }
    if (window.QRCode && window.QRCode.toDataURL) {
      try {
        window.QRCode.toDataURL(text, { width: 480, margin: 1, color: { dark: '#0b1220', light: '#ffffff' } })
          .then((url) => {
            if (qrGenerations.get(container) === generation) {
              container.appendChild(U.el('img', { src: url, alt: 'Solana Pay QR code' }));
            }
          })
          .catch(() => { if (qrGenerations.get(container) === generation) fallback(); });
      } catch (e) {
        fallback();
      }
    } else fallback();
    function fallback() {
      U.clear(container);
      container.appendChild(U.el('div', { class: 'qr-fallback' }, 'QR unavailable — copy the solana: URL below and open it in a wallet on ' + networkLabel(cfg.network) + '.'));
    }
  }

  function checkout(token) {
    const root = U.el('div', { class: 'checkout-wrap' });
    const card = U.el('div', { class: 'card checkout-card' });
    root.appendChild(card);

    const warn = U.el('div', { class: 'callout warn checkout-warning' }, cfg.network === 'devnet'
      ? 'DEVNET TEST ONLY — manually switch your wallet to devnet. These tokens have no financial value.'
      : 'MAINNET — this invoice uses real USDC with financial value. Verify the amount, recipient, and network in your wallet before approving.');
    card.appendChild(warn);

    const amountEl = U.el('div', { class: 'checkout-amount' }, U.el('span', { class: 'cur' }, 'USDC'), '…');
    const merchantEl = U.el('h1', { class: 'checkout-merchant', text: 'Loading invoice…' });
    const descEl = U.el('p', { class: 'checkout-desc' }, '');
    const statusEl = U.el('span', { class: 'status', role: 'status', 'aria-live': 'polite' }, 'Loading');
    const expiryValue = U.el('span', { class: 'v countdown' }, '—');
    const expiryEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Expires in'), expiryValue);
    const recipientValue = U.el('span', { class: 'v' }, '—');
    const recipientEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Recipient'), recipientValue);
    const referenceValue = U.el('span', { class: 'v' }, '—');
    const refEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Reference'), referenceValue);
    const meta = U.el('div', { class: 'pay-meta' },
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Network'), U.el('div', { 'data-network': 'network' }, networkLabel(cfg.network))),
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Asset'), U.el('div', {}, 'USDC (6 decimals)')),
    );
    const qrBox = U.el('div', { class: 'qr-box', role: 'img', 'aria-label': 'Payment QR code' }, U.el('div', { class: 'muted small', text: 'Loading QR…' }));
    const urlBox = U.el('div', { class: 'mono-sm payment-url', 'aria-label': 'Solana Pay URL' }, '');
    const actions = U.el('div', { class: 'row checkout-actions' });
    const payBtn = U.el('button', { class: 'btn primary', text: 'Open payment request' });
    const copyBtn = U.el('button', { class: 'btn', text: 'Copy solana: URL' });
    actions.appendChild(payBtn); actions.appendChild(copyBtn);
    const payHint = U.el('p', { class: 'hint checkout-pay-hint', text: 'Open the request in your wallet or scan the QR code. Verify the network, amount, and recipient before approving. The reconciliation worker confirms payment; this page never submits a transaction.' });
    const errorEl = U.el('div', { class: 'callout err', role: 'alert', hidden: true });
    const retryBtn = U.el('button', { class: 'btn sm', text: 'Retry status check', hidden: true });

    card.appendChild(merchantEl);
    card.appendChild(amountEl);
    card.appendChild(descEl);
    card.appendChild(U.el('div', { style: 'display:flex;justify-content:center;margin:8px 0 12px' }, statusEl));
    card.appendChild(meta);
    card.appendChild(qrBox);
    card.appendChild(urlBox);
    card.appendChild(actions);
    card.appendChild(payHint);
    card.appendChild(errorEl);
    card.appendChild(retryBtn);
    card.appendChild(expiryEl);
    card.appendChild(recipientEl);
    card.appendChild(refEl);

    let payUrl = '';
    let currentNetwork = cfg.network;
    let pollTimer = null;
    let countdownTimer = null;
    let expiresAt = '';
    let retryDelay = 10000;
    let loading = false;
    let disposed = false;

    function clearTimers() {
      clearTimeout(pollTimer);
      clearInterval(countdownTimer);
    }

    function updateCountdown() {
      const deadline = Date.parse(expiresAt);
      if (!Number.isFinite(deadline)) {
        expiryValue.textContent = '—';
        return;
      }
      const seconds = Math.floor((deadline - Date.now()) / 1000);
      if (seconds <= 0) {
        expiryValue.textContent = 'Deadline passed — confirming status';
        clearInterval(countdownTimer);
        return;
      }
      const minutes = Math.floor(seconds / 60);
      expiryValue.textContent = minutes
        ? minutes + 'm ' + String(seconds % 60).padStart(2, '0') + 's'
        : seconds + 's';
    }

    function setPaymentRequest(url, status) {
      payUrl = url || '';
      payBtn.disabled = !payUrl;
      copyBtn.disabled = !payUrl;
      const reason = status === 'paid'
        ? 'Invoice paid — no payment request is available.'
        : status === 'review_required'
          ? 'Payment under review — no new payment request is available.'
          : status === 'expired'
            ? 'Invoice expired — no payment request is available.'
            : 'No payment request is available for this invoice.';
      urlBox.textContent = payUrl || reason;
      renderQr(qrBox, payUrl);
    }

    function scheduleRetry(delay) {
      clearTimeout(pollTimer);
      if (!disposed) pollTimer = setTimeout(load, delay);
    }

    async function load() {
      if (loading || disposed) return;
      loading = true;
      clearTimeout(pollTimer);
      retryBtn.hidden = true;
      try {
        const data = await api.call('/v1/checkout/' + encodeURIComponent(token));
        const c = data.checkout;
        const network = c.network || data.network || cfg.network;
        currentNetwork = network;
        expiresAt = c.expires_at || '';
        merchantEl.textContent = c.merchant_name || 'Merchant';
        U.clear(amountEl);
        amountEl.appendChild(U.el('span', { class: 'cur' }, 'USDC'));
        amountEl.appendChild(document.createTextNode(c.amount));
        descEl.textContent = c.description || '';
        statusEl.textContent = c.status;
        statusEl.className = 'status ' + statusClass(c.status);
        recipientValue.textContent = U.shortAddr(c.recipient);
        recipientValue.title = c.recipient || '';
        referenceValue.textContent = c.reference || '—';
        warn.textContent = c.warning || (c.test_mode
          ? 'DEVNET TEST ONLY — these tokens have no financial value.'
          : 'MAINNET — this invoice uses real USDC with financial value. Verify the amount, recipient, and network in your wallet before approving.');
        const networkEl = card.querySelector('[data-network]');
        if (networkEl) networkEl.textContent = networkLabel(network);
        setPaymentRequest(c.solana_pay_url, c.status);
        errorEl.hidden = true;
        retryDelay = 10000;
        clearInterval(countdownTimer);
        updateCountdown();
        if (Date.parse(expiresAt) > Date.now()) countdownTimer = setInterval(updateCountdown, 1000);
        if (c.status === 'pending') scheduleRetry(10000);
      } catch (e) {
        if (e.status === 404) {
          merchantEl.textContent = 'Invoice not found';
          amountEl.textContent = '';
          statusEl.textContent = 'Invalid link';
          statusEl.className = 'status rejected';
          clearInterval(countdownTimer);
          setPaymentRequest('', 'invalid');
          expiryValue.textContent = '—';
          errorEl.textContent = 'This checkout link is not valid or was revoked.';
          errorEl.hidden = false;
        } else {
          errorEl.textContent = 'Could not refresh invoice status. The displayed status may be out of date.';
          errorEl.hidden = false;
          retryBtn.hidden = false;
          scheduleRetry(retryDelay);
          retryDelay = Math.min(retryDelay * 2, 60000);
        }
      } finally {
        loading = false;
      }
    }

    payBtn.addEventListener('click', async () => {
      if (!payUrl) return;
      U.toast('Confirm ' + networkLabel(currentNetwork) + ', amount, and recipient in your wallet.', 'info');
      location.href = payUrl;
    });
    retryBtn.addEventListener('click', load);
    copyBtn.addEventListener('click', async () => {
      if (!payUrl) return;
      try { await navigator.clipboard.writeText(payUrl); U.toast('solana: URL copied.', 'ok'); }
      catch (e) { U.toast('Copy failed — select the URL text manually.', 'err'); }
    });

    function cleanup() {
      disposed = true;
      clearTimers();
      window.removeEventListener('hashchange', onRouteChange);
      window.removeEventListener('pagehide', cleanup);
    }
    function onRouteChange() {
      if (location.hash !== '#/checkout/' + encodeURIComponent(token)) cleanup();
    }
    window.addEventListener('hashchange', onRouteChange);
    window.addEventListener('pagehide', cleanup, { once: true });
    load();
    return root;
  }

  // ---- Operator console ----
  function operator() {
    const root = U.el('div', {});
    root.appendChild(topbar('operator'));
    const wrap = U.el('div', { class: 'wrap' });
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '⚖'), 'Operator review queue'),
      U.el('p', { class: 'sub', text: 'Independent review of pending merchants. Approval only changes merchant onboarding state; it does not settle payments.' }),
    );
    const listHost = U.el('div', { class: 'list-host' });
    card.appendChild(listHost);
    wrap.appendChild(card);
    root.appendChild(wrap);

    async function load() {
      U.clear(listHost);
      listHost.appendChild(U.el('div', { class: 'muted small', role: 'status' },
        U.el('span', { class: 'spin', 'aria-hidden': 'true' }),
        'Loading queue…',
      ));
      let data;
      try { data = await api.call('/v1/operator/merchants'); }
      catch (e) {
        U.clear(listHost);
        listHost.appendChild(U.el('div', { class: 'callout err' }, e.message + (e.unauthorized ? ' — sign in with the Operator identity.' : '')));
        const retry = U.el('button', { type: 'button', class: 'btn sm', text: 'Retry' });
        retry.addEventListener('click', load);
        listHost.appendChild(retry);
        return;
      }
      U.clear(listHost);
      const items = data.data || [];
      if (!items.length) { listHost.appendChild(U.el('div', { class: 'callout ok' }, 'No merchants pending review.')); return; }
      const ul = U.el('ul', { class: 'list' });
      for (const m of items) {
        const noteId = 'review-note-' + m.id;
        const note = U.el('textarea', { id: noteId, maxlength: '2000', placeholder: 'Required for every decision' });
        const row = U.el('li', { class: 'mrow', style: 'flex-wrap:wrap;align-items:flex-start' },
          U.el('div', { class: 'grow' },
            U.el('div', { class: 'mrow' },
              U.el('strong', { text: m.name }),
              U.el('span', { class: 'status ' + m.status }, m.status),
            ),
            U.el('div', { class: 'muted mono-sm', style: 'margin-top:4px' }, m.id),
            U.el('div', { class: 'hint' }, 'Requested: ' + U.fmtDate(m.requested_at)),
            U.el('label', { for: noteId, text: 'Review note (required)' }),
            note,
            U.el('div', { class: 'row', style: 'margin-top:10px;max-width:420px' },
              U.el('button', { class: 'btn primary sm', onclick: () => review(m.id, 'approve') }, 'Approve'),
              U.el('button', { class: 'btn sm', onclick: () => review(m.id, 'reject') }, 'Reject'),
              U.el('button', { class: 'btn danger sm', onclick: () => review(m.id, 'suspend') }, 'Suspend'),
            ),
          ),
        );
        async function review(id, decision) {
          const n = note.value.trim();
          if (!n) { U.toast('A review note is required.', 'err'); return; }
          try {
            await api.call('/v1/operator/merchants/' + id + '/review', { method: 'POST', body: { decision, note: n } });
            U.toast('Recorded: ' + decision + '.', 'ok');
            load();
          } catch (e) { U.toast(e.message, 'err'); }
        }
        ul.appendChild(row);
      }
      listHost.appendChild(ul);
    }
    load();
    return root;
  }

  APP.viewLogin = login;
  APP.viewCheckout = checkout;
  APP.viewOperator = operator;
  APP.topbar = topbar;
})();
