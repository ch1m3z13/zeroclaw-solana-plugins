// Views: login, public checkout (customer), operator console.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const cfg = window.APP_CONFIG;
  const api = APP.api;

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
    U.clear(container);
    if (window.QRCode && window.QRCode.toDataURL) {
      window.QRCode.toDataURL(text, { width: 480, margin: 1, color: { dark: '#0b1220', light: '#ffffff' } })
        .then((url) => { container.appendChild(U.el('img', { src: url, alt: 'Solana Pay QR code' })); })
        .catch(() => fallback());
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

    const warn = U.el('div', { class: 'callout warn', style: 'text-align:left' }, cfg.network === 'devnet'
      ? 'DEVNET TEST ONLY — manually switch your wallet to devnet. These tokens have no financial value.'
      : 'MAINNET — this invoice uses real USDC with financial value. Verify the amount, recipient, and network in your wallet before approving.');
    card.appendChild(warn);

    const amountEl = U.el('div', { class: 'checkout-amount' }, U.el('span', { class: 'cur' }, 'USDC'), '…');
    const merchantEl = U.el('h1', { class: 'checkout-merchant' }, 'Loading…');
    const descEl = U.el('p', { class: 'checkout-desc' }, '');
    const statusEl = U.el('span', { class: 'status' }, '…');
    const expiryEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Expires in'), U.el('span', { class: 'v countdown' }, '…'));
    const recipientEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Recipient'), U.el('span', { class: 'v' }, '…'));
    const refEl = U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Reference'), U.el('span', { class: 'v' }, '…'));
    const meta = U.el('div', { class: 'pay-meta' },
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Network'), U.el('div', { 'data-network': 'network' }, networkLabel(cfg.network))),
      U.el('div', {}, U.el('div', { class: 'k muted' }, 'Asset'), U.el('div', {}, 'USDC (6 decimals)')),
    );
    const qrBox = U.el('div', { class: 'qr-box' }, U.el('div', { class: 'muted small', text: 'Loading QR…' }));
    const urlBox = U.el('div', { class: 'mono-sm', style: 'background:var(--navy-2);border:1px solid var(--line);border-radius:10px;padding:10px;word-break:break-all;min-height:18px' }, '');
    const actions = U.el('div', { class: 'row', style: 'margin-top:14px' });
    const payBtn = U.el('button', { class: 'btn primary', text: 'Pay with Phantom' });
    const copyBtn = U.el('button', { class: 'btn', text: 'Copy solana: URL' });
    actions.appendChild(payBtn); actions.appendChild(copyBtn);
    const payNote = U.el('div', { class: 'callout info', style: 'display:none;text-align:left' }, '');

    card.appendChild(merchantEl);
    card.appendChild(amountEl);
    card.appendChild(descEl);
    card.appendChild(U.el('div', { style: 'display:flex;justify-content:center;margin:8px 0 12px' }, statusEl));
    card.appendChild(meta);
    card.appendChild(qrBox);
    card.appendChild(urlBox);
    card.appendChild(actions);
    card.appendChild(payNote);
    card.appendChild(expiryEl);
    card.appendChild(recipientEl);
    card.appendChild(refEl);

    let payUrl = '';
    let currentNetwork = cfg.network;
    let pollTimer = null;

    async function load() {
      clearTimeout(pollTimer);
      try {
        const data = await api.call('/v1/checkout/' + encodeURIComponent(token));
        const c = data.checkout;
        const network = c.network || data.network || cfg.network;
        currentNetwork = network;
        merchantEl.textContent = c.merchant_name || 'Merchant';
        amountEl.innerHTML = '';
        amountEl.appendChild(U.el('span', { class: 'cur' }, 'USDC'));
        amountEl.appendChild(document.createTextNode(c.amount));
        descEl.textContent = c.description || '';
        statusEl.textContent = c.status;
        statusEl.className = 'status ' + statusClass(c.status);
        recipientEl.querySelector('.v').textContent = U.shortAddr(c.recipient);
        refEl.querySelector('.v').textContent = c.reference;
        warn.textContent = c.warning || (c.test_mode
          ? 'DEVNET TEST ONLY — these tokens have no financial value.'
          : 'MAINNET — this invoice uses real USDC with financial value. Verify the amount, recipient, and network in your wallet before approving.');
        const networkEl = card.querySelector('[data-network]');
        if (networkEl) networkEl.textContent = networkLabel(network);
        payUrl = c.solana_pay_url || '';
        renderQr(qrBox, payUrl);
        if (payUrl) {
          urlBox.textContent = payUrl;
        } else if (c.status === 'paid') {
          urlBox.textContent = 'Invoice paid — no payment URL.';
        } else if (c.status === 'review_required') {
          urlBox.textContent = 'Payment received — under review. No payment URL.';
        } else {
          urlBox.textContent = 'No payment URL available (invoice expired or merchant suspended).';
        }
        payBtn.disabled = !payUrl;
        copyBtn.disabled = !payUrl;
        // The worker writes the status; this page only reads it. Poll while pending.
        if (c.status === 'pending') pollTimer = setTimeout(load, 10000);
      } catch (e) {
        merchantEl.textContent = 'Invoice not found';
        amountEl.textContent = '';
        statusEl.textContent = 'invalid';
        statusEl.className = 'status rejected';
        if (e.status === 404) U.toast('This checkout link is not valid or was revoked.', 'err');
      }
    }

    payBtn.addEventListener('click', async () => {
      try {
        const network = currentNetwork;
        if (!APP.wallet.hasPhantom()) { U.toast('Phantom is not installed. Scan the QR with any Solana wallet on ' + networkLabel(network) + '.', 'err'); return; }
        const addr = await APP.wallet.connect();
        payNote.style.display = 'block';
        payNote.textContent = 'Phantom connected' + (addr ? ' as ' + U.shortAddr(addr) : '') + '. Confirm the wallet is set to ' + networkLabel(network) + ', then verify the amount and recipient before approving. The settlement worker, not this browser, updates invoice status after a finalized transfer.';
      } catch (e) {
        payNote.style.display = 'block';
        payNote.className = 'callout err';
        payNote.textContent = e.message;
      }
    });
    copyBtn.addEventListener('click', async () => {
      if (!payUrl) return;
      try { await navigator.clipboard.writeText(payUrl); U.toast('solana: URL copied.', 'ok'); }
      catch (e) { U.toast('Copy failed — select the URL text manually.', 'err'); }
    });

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
      listHost.appendChild(U.el('div', { class: 'muted small' }, ' <span class="spin"></span>Loading queue…'));
      let data;
      try { data = await api.call('/v1/operator/merchants'); }
      catch (e) {
        listHost.appendChild(U.el('div', { class: 'callout err' }, e.message + (e.unauthorized ? ' — sign in with the Operator identity.' : '')));
        return;
      }
      const items = data.data || [];
      if (!items.length) { listHost.appendChild(U.el('div', { class: 'callout ok' }, 'No merchants pending review.')); return; }
      const ul = U.el('ul', { class: 'list' });
      for (const m of items) {
        const note = U.el('textarea', { placeholder: 'Review note (required, ≤2000 chars)', style: 'min-height:52px' });
        const row = U.el('li', { class: 'mrow', style: 'flex-wrap:wrap;align-items:flex-start' },
          U.el('div', { class: 'grow' },
            U.el('div', { class: 'mrow' },
              U.el('strong', { text: m.name }),
              U.el('span', { class: 'status ' + m.status }, m.status),
            ),
            U.el('div', { class: 'muted mono-sm', style: 'margin-top:4px' }, m.id),
            U.el('div', { class: 'hint' }, 'Requested: ' + U.fmtDate(m.requested_at)),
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
