// Views: login, public checkout (customer), operator console.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const cfg = window.APP_CONFIG;
  const api = APP.api;

  function topbar() {
    const sub = APP.auth.getSub();
    const network = U.network();
    const opLink = APP.auth.isOperator()
      ? U.el('a', { href: '#/operator', class: 'btn sm ghost', text: 'Operator console' })
      : null;
    return U.el('header', { class: 'topbar' },
      U.el('div', { class: 'brand' }, U.el('span', { class: 'mark' }, U.mark(20)), 'Tender'),
      U.el('span', {
        class: 'badge ' + (network === 'devnet' ? 'devnet' : 'mainnet'),
      }, network === 'devnet' ? 'Solana devnet' : 'Solana mainnet'),
      U.el('div', { class: 'spacer' }),
      opLink,
      sub ? U.el('span', { class: 'muted small' }, sub) : null,
      U.el('button', { class: 'btn sm ghost', onclick: APP.auth.logout, text: 'Sign out' }),
    );
  }

  // ---- Login ----
  function login() {
    U.setTitle('Sign in');
    const network = U.network();
    return U.el('div', { class: 'auth-wrap' },
      U.el('div', { class: 'card auth-card' },
        U.el('div', { class: 'auth-hero' },
          U.el('div', { class: 'mark' }, U.mark(44)),
          U.el('h1', { text: 'Tender' }),
          U.el('p', { text: 'USDC invoices that close themselves. Non-custodial, verified on Solana.' }),
        ),
        network === 'devnet'
          ? U.el('p', { class: 'hint', style: 'margin:0 0 14px' }, 'Devnet deployment — these tokens have no value.')
          : null,
        U.el('button', { class: 'btn primary block', onclick: APP.auth.startLogin, text: 'Sign in to continue' }),
        U.el('p', { class: 'hint', style: 'margin-top:14px' },
          'Sign-in is provided by this deployment’s configured identity provider.'),
      ),
    );
  }

  // ---- Public checkout (customer) ----
  // QR is drawn locally from the vendored encoder as a crisp SVG. No canvas, no
  // network request, no third-party CDN on a page the customer pays from.
  function qrSvg(text) {
    if (!text || typeof window.qrcode !== 'function') return null;
    try {
      const qr = window.qrcode(0, 'M');
      qr.addData(text);
      qr.make();
      const count = qr.getModuleCount();
      const margin = 2;
      const extent = count + margin * 2;
      let d = '';
      for (let row = 0; row < count; row += 1) {
        for (let col = 0; col < count; col += 1) {
          if (qr.isDark(row, col)) d += 'M' + (col + margin) + ' ' + (row + margin) + 'h1v1h-1z';
        }
      }
      const NS = 'http://www.w3.org/2000/svg';
      const svg = document.createElementNS(NS, 'svg');
      svg.setAttribute('viewBox', '0 0 ' + extent + ' ' + extent);
      svg.setAttribute('shape-rendering', 'crispEdges');
      svg.setAttribute('role', 'img');
      svg.setAttribute('aria-label', 'Solana Pay payment QR code');
      const path = document.createElementNS(NS, 'path');
      path.setAttribute('d', d);
      path.setAttribute('fill', '#0b1220');
      svg.appendChild(path);
      return svg;
    } catch (e) {
      return null;
    }
  }

  function renderQr(container, text) {
    U.clear(container);
    const svg = qrSvg(text);
    if (svg) {
      container.appendChild(svg);
      return true;
    }
    container.appendChild(U.el('div', { class: 'qr-fallback' },
      'QR unavailable — copy the solana: URL below and open it in a wallet on '
      + U.networkLabel(U.network()) + '.'));
    return false;
  }

  function explorerTxUrl(network, signature) {
    const cluster = network === 'devnet' ? '?cluster=devnet' : '';
    return 'https://solscan.io/tx/' + encodeURIComponent(signature) + cluster;
  }

  function checkout(token) {
    const root = U.el('div', { class: 'checkout-wrap' });
    const card = U.el('div', { class: 'card checkout-card' });
    root.appendChild(card);
    U.setTitle('Checkout');
    // Whether an invoice payload has ever arrived. A first-load failure needs a
    // different sentence from a failed status refresh on an invoice already shown.
    let loaded = false;

    // The API's network note is shown as quiet context, not as an alarm: the
    // payer is told what they are paying in, not frightened about it.
    const warn = U.el('p', { class: 'hint checkout-warning', hidden: true });

    card.appendChild(warn);

    const amountEl = U.el('div', { class: 'checkout-amount' }, U.el('span', { class: 'cur' }, 'USDC'), '…');
    const merchantEl = U.el('h1', { class: 'checkout-merchant', text: 'Loading invoice…' });
    const descEl = U.el('p', { class: 'checkout-desc' }, '');
    const statusEl = U.el('span', { class: 'status', role: 'status', 'aria-live': 'polite' }, 'Loading');
    const expiryValue = U.el('span', { class: 'v countdown' }, '—');
    const expiryEl = U.el('div', { class: 'kv', hidden: true }, U.el('span', { class: 'k' }, 'Expires in'), expiryValue);
    const recipientValue = U.el('span', { class: 'v' }, '—');
    const recipientEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Recipient'), recipientValue);
    const referenceValue = U.el('span', { class: 'v' }, '—');
    const refEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Reference'), referenceValue);
    const meta = U.el('div', { class: 'pay-meta' },
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Network'), U.el('div', { 'data-network': 'network' }, 'Checking…')),
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Asset'), U.el('div', {}, 'USDC (6 decimals)')),
    );
    const qrBox = U.el('div', { class: 'qr-box', role: 'img', 'aria-label': 'Payment QR code', hidden: true });
    const urlBox = U.el('div', { class: 'mono-sm payment-url', 'aria-label': 'Solana Pay URL', hidden: true }, '');
    const note = U.el('div', { class: 'callout info', hidden: true });
    const receiptEl = U.el('div', { class: 'receipt', hidden: true });
    const actions = U.el('div', { class: 'row checkout-actions', hidden: true });
    const payBtn = U.el('button', { class: 'btn primary', text: 'Open payment request' });
    const copyBtn = U.el('button', { class: 'btn', text: 'Copy solana: URL' });
    actions.appendChild(payBtn); actions.appendChild(copyBtn);
    const payHint = U.el('p', { class: 'hint checkout-pay-hint', hidden: true, text: 'Open the request in your wallet or scan the code. You approve the transfer there — this page never moves funds and never sees your keys.' });
    const errorEl = U.el('div', { class: 'callout err', role: 'alert', hidden: true });
    const retryBtn = U.el('button', { class: 'btn sm', text: 'Retry status check', hidden: true });

    card.appendChild(merchantEl);
    card.appendChild(amountEl);
    card.appendChild(descEl);
    card.appendChild(U.el('div', { style: 'display:flex;justify-content:center;margin:8px 0 12px' }, statusEl));
    card.appendChild(meta);
    card.appendChild(qrBox);
    card.appendChild(urlBox);
    card.appendChild(note);
    card.appendChild(receiptEl);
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
        expiryValue.textContent = 'Confirming status…';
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
      const payable = !!payUrl;
      payBtn.disabled = !payable;
      copyBtn.disabled = !payable;
      actions.hidden = !payable;
      payHint.hidden = !payable;
      qrBox.hidden = !payable;
      urlBox.hidden = !payable;
      if (payable) {
        urlBox.textContent = payUrl;
        renderQr(qrBox, payUrl);
        note.hidden = true;
        return;
      }
      U.clear(qrBox);
      urlBox.textContent = '';
      note.hidden = status === 'invalid';
      if (status === 'paid') {
        note.className = 'callout ok';
        note.textContent = 'Paid. Confirmed on-chain from a finalized transaction. Keep this page for your records.';
      } else if (status === 'review_required') {
        note.className = 'callout warn';
        note.textContent = 'A payment was received but needs review before this invoice is marked paid. Do not send another payment — contact the merchant.';
      } else if (status === 'expired') {
        note.className = 'callout info';
        note.textContent = 'This invoice expired and can no longer be paid. Ask the merchant for a new checkout link.';
      } else {
        note.className = 'callout info';
        note.textContent = 'No payment request is available for this invoice.';
      }
    }

    // A settled invoice shows proof, not a dead payment form: the persisted
    // receipt, the slot, and an independent explorer link.
    function renderReceipt(c) {
      U.clear(receiptEl);
      const receipt = c.payment_receipt;
      if (c.status !== 'paid' || !receipt) {
        receiptEl.hidden = true;
        return;
      }
      receiptEl.hidden = false;
      receiptEl.appendChild(U.el('div', { class: 'kv' },
        U.el('span', { class: 'k' }, 'Settled'),
        U.el('span', { class: 'v' }, U.fmtDate(receipt.block_time))));
      if (receipt.slot != null) {
        receiptEl.appendChild(U.el('div', { class: 'kv' },
          U.el('span', { class: 'k' }, 'Slot'),
          U.el('span', { class: 'v' }, String(receipt.slot))));
      }
      if (receipt.overpaid) {
        receiptEl.appendChild(U.el('div', { class: 'callout warn' },
          'More than the invoice amount was received, so this payment also carries a review flag.'));
      }
      if (receipt.signature) {
        receiptEl.appendChild(U.el('a', {
          class: 'receipt-link',
          href: explorerTxUrl(currentNetwork, receipt.signature),
          target: '_blank',
          rel: 'noopener noreferrer',
          text: 'View transaction on Solscan',
        }));
      }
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
        amountEl.appendChild(document.createTextNode(U.fmtAmount(c.amount)));
        descEl.textContent = c.description || '';
        statusEl.textContent = U.statusLabel(c.status);
        statusEl.className = 'status ' + U.statusTone(c.status);
        recipientValue.textContent = U.shortAddr(c.recipient);
        recipientValue.title = c.recipient || '';
        referenceValue.textContent = c.reference || '—';
        warn.textContent = c.warning || (c.test_mode
          ? 'DEVNET TEST ONLY — these tokens have no financial value.'
          : 'MAINNET — this invoice uses real USDC with financial value. Verify the amount, recipient, and network in your wallet before approving.');
        warn.hidden = false;
        const networkEl = card.querySelector('[data-network]');
        if (networkEl) networkEl.textContent = U.networkLabel(network);
        U.setTitle(U.fmtAmount(c.amount) + ' USDC — ' + (c.merchant_name || 'Merchant'));
        setPaymentRequest(c.solana_pay_url, c.status);
        renderReceipt(c);
        errorEl.hidden = true;
        retryBtn.hidden = true;
        loaded = true;
        retryDelay = 10000;
        clearInterval(countdownTimer);
        expiryEl.hidden = c.status !== 'pending' || !Number.isFinite(Date.parse(expiresAt));
        if (c.status === 'pending') {
          updateCountdown();
          if (Date.parse(expiresAt) > Date.now()) countdownTimer = setInterval(updateCountdown, 1000);
          scheduleRetry(10000);
        }
      } catch (e) {
        if (e.status === 404) {
          merchantEl.textContent = 'Invoice not found';
          amountEl.textContent = '';
          statusEl.textContent = 'Invalid link';
          statusEl.className = 'status rejected';
          expiryEl.hidden = true;
          U.setTitle('Checkout link not found');
          clearInterval(countdownTimer);
          setPaymentRequest('', 'invalid');
          renderReceipt({ status: 'invalid' });
          expiryValue.textContent = '—';
          errorEl.textContent = 'This checkout link is not valid or was revoked.';
          errorEl.hidden = false;
        } else if (!loaded) {
          merchantEl.textContent = 'Invoice unavailable';
          amountEl.textContent = '';
          descEl.textContent = '';
          statusEl.textContent = 'Unavailable';
          statusEl.className = 'status draft';
          const networkEl = card.querySelector('[data-network]');
          if (networkEl) networkEl.textContent = '—';
          expiryEl.hidden = true;
          errorEl.textContent = 'The payment service is not responding. This page retries on its own and will update when it comes back.';
          errorEl.hidden = false;
          retryBtn.hidden = false;
          scheduleRetry(retryDelay);
          retryDelay = Math.min(retryDelay * 2, 60000);
        } else {
          errorEl.textContent = 'Could not refresh the status. What you see may be a moment out of date.';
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
      U.toast('Confirm ' + U.networkLabel(currentNetwork) + ', amount, and recipient in your wallet.', 'info');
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
    U.setTitle('Operator console');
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
              U.el('span', { class: 'status ' + U.statusTone(m.status) }, U.statusLabel(m.status)),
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
          if (decision !== 'approve') {
            const confirmed = await U.confirmAction({
              title: (decision === 'suspend' ? 'Suspend ' : 'Reject ') + m.name + '?',
              body: decision === 'suspend'
                ? 'The merchant keeps its data but loses invoice creation and wallet verification until an operator restores it.'
                : 'The merchant returns to a rejected state and must request approval again. The note you wrote is recorded with the decision.',
              confirmLabel: decision === 'suspend' ? 'Suspend merchant' : 'Reject merchant',
              danger: true,
            });
            if (!confirmed) return;
          }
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
