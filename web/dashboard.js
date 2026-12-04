// Merchant dashboard: left = merchant list + create; right = status, wallet proof.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const api = APP.api;
  const wallet = APP.wallet;
  const cfg = window.APP_CONFIG;
  const D = (APP.dash = APP.dash || {});

  D.state = {
    merchants: [],
    selectedId: null,
    merchant: null,
    phantom: null,
    activeSection: 'invoices',
    loadingMerchants: true,
    merchantError: '',
  };

  function viewDashboard() {
    const root = U.el('div', {});
    root.appendChild(APP.topbar('merchant'));
    const wrap = U.el('div', { class: 'wrap' });
    const grid = U.el('div', { class: 'grid' });
    const left = U.el('div', {});
    const right = U.el('div', {});
    grid.appendChild(left);
    grid.appendChild(right);
    wrap.appendChild(grid);
    root.appendChild(wrap);
    D.right = right;
    renderLeft(left);
    loadMerchants();
    return root;
  }

  // ---- Left: merchants ----
  function renderLeft(host) {
    U.clear(host);
    const nameInput = U.el('input', { id: 'new-merchant-name', placeholder: 'e.g. Acme Store', maxlength: '120', 'data-name': 'newname' });
    const createBtn = U.el('button', { class: 'btn primary block', text: 'Create merchant' });
    createBtn.addEventListener('click', async () => {
      const name = nameInput.value.trim();
      if (!name) { U.toast('Enter a merchant name.', 'err'); return; }
      createBtn.disabled = true;
      try {
        const data = await api.call('/v1/merchants', { method: 'POST', body: { name } });
        nameInput.value = '';
        U.toast('Merchant created (draft).', 'ok');
        await loadMerchants();
        D.selectMerchant(data.merchant.id);
      } catch (e) { U.toast(e.message, 'err'); }
      createBtn.disabled = false;
    });

    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '🏪'), 'Merchants'),
      U.el('p', { class: 'sub', text: 'Each merchant is a separate tenant with its own wallets, keys, and invoices.' }),
      U.el('label', { for: 'new-merchant-name', text: 'Merchant name' }),
      nameInput, createBtn,
    );
    const listHost = U.el('div', { class: 'list-host', style: 'margin-top:16px' });
    card.appendChild(listHost);
    host.appendChild(card);
    D.leftList = listHost;
    renderLeftList();
  }

  function renderLeftList() {
    if (!D.leftList) return;
    U.clear(D.leftList);
    D.leftList.setAttribute('aria-busy', String(D.state.loadingMerchants));
    if (D.state.loadingMerchants) {
      D.leftList.appendChild(U.el('div', { class: 'muted small', role: 'status' }, 'Loading merchants…'));
      return;
    }
    if (D.state.merchantError) {
      D.leftList.appendChild(U.el('div', { class: 'callout err', role: 'alert' }, D.state.merchantError));
      const retry = U.el('button', { type: 'button', class: 'btn sm', text: 'Retry' });
      retry.addEventListener('click', loadMerchants);
      D.leftList.appendChild(retry);
      return;
    }
    if (!D.state.merchants.length) {
      D.leftList.appendChild(U.el('div', { class: 'muted small' }, 'No merchants yet. Create one to begin.'));
      return;
    }
    const ul = U.el('ul', { class: 'list' });
    for (const mm of D.state.merchants) {
      const m = mm.merchant || mm;
      const active = m.id === D.state.selectedId;
      const select = U.el('button', {
        type: 'button',
        class: 'merchant-select' + (active ? ' active' : ''),
        'aria-pressed': active ? 'true' : 'false',
        onclick: () => D.selectMerchant(m.id),
      },
        U.el('span', { class: 'grow' },
          U.el('strong', { text: m.name }),
          U.el('span', { class: 'muted small merchant-meta' }, (mm.role || '') + ' · ' + (m.status || '')),
        ),
        U.el('span', { class: 'status ' + (m.status || 'draft') }, m.status || ''),
      );
      const li = U.el('li', {}, select);
      ul.appendChild(li);
    }
    D.leftList.appendChild(ul);
  }

  async function loadMerchants() {
    D.state.loadingMerchants = true;
    D.state.merchantError = '';
    renderLeftList();
    try {
      const data = await api.call('/v1/merchants');
      D.state.merchants = data.data || [];
      D.state.loadingMerchants = false;
      renderLeftList();
      const sel = D.state.selectedId;
      if (!sel && D.state.merchants.length) {
        D.selectMerchant(D.state.merchants[0].merchant.id);
      } else if (sel) {
        renderRight();
      }
    } catch (e) {
      D.state.loadingMerchants = false;
      if (e.unauthorized) { APP.auth.logout(); return; }
      D.state.merchantError = 'Could not load merchants: ' + e.message;
      renderLeftList();
    }
  }

  async function selectMerchant(id) {
    if (D.state.selectedId !== id) D.state.activeSection = 'invoices';
    D.state.selectedId = id;
    renderLeftList();
    renderRight();
  }

  function renderRight() {
    const host = D.right;
    if (!host) return;
    U.clear(host);
    const entry = D.state.merchants.find((mm) => (mm.merchant || mm).id === D.state.selectedId);
    if (!entry) {
      host.appendChild(U.el('div', { class: 'card' }, U.el('p', { class: 'muted' }, 'Select a merchant.')));
      return;
    }
    const m = entry.merchant || entry;
    D.state.merchant = m;
    D.state.role = entry.role;

    const status = U.el('div', {});
    statusSection(status, m);
    host.appendChild(status);

    const sections = [
      { id: 'invoices', label: 'Invoices', render: D.invoicesSection },
      { id: 'wallets', label: 'Receiving wallets', render: walletSection },
      { id: 'keys', label: 'API keys', render: D.keysSection },
    ];
    const tablist = U.el('div', { class: 'section-tabs', role: 'tablist', 'aria-label': 'Merchant settings' });
    const panel = U.el('div', { id: 'merchant-section-panel', role: 'tabpanel', class: 'section-panel' });

    function showSection(id) {
      D.state.activeSection = id;
      U.clear(panel);
      for (const section of sections) {
        const selected = section.id === id;
        const button = tablist.querySelector('[data-section="' + section.id + '"]');
        button.setAttribute('aria-selected', String(selected));
        button.classList.toggle('active', selected);
        if (selected && section.render) section.render(panel, m);
      }
      panel.setAttribute('aria-labelledby', 'merchant-tab-' + id);
    }

    sections.forEach((section, index) => {
      const button = U.el('button', {
        id: 'merchant-tab-' + section.id,
        type: 'button',
        role: 'tab',
        class: 'section-tab',
        'data-section': section.id,
        'aria-controls': 'merchant-section-panel',
        'aria-selected': 'false',
        onclick: () => showSection(section.id),
      }, section.label);
      button.addEventListener('keydown', (event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        const next = sections[(index + (event.key === 'ArrowRight' ? 1 : sections.length - 1)) % sections.length];
        tablist.querySelector('[data-section="' + next.id + '"]').focus();
        showSection(next.id);
      });
      tablist.appendChild(button);
    });
    host.appendChild(tablist);
    host.appendChild(panel);
    const activeSection = sections.some((section) => section.id === D.state.activeSection)
      ? D.state.activeSection
      : 'invoices';
    showSection(activeSection);
  }

  // ---- Status / approval ----
  function statusSection(host, m) {
    const role = D.state.role || '';
    const network = APP.networkInfo?.network || cfg.network;
    const isOwner = role === 'owner';
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '📋'), U.el('span', { text: m.name }),
        U.el('span', { class: 'status ' + m.status, style: 'margin-left:8px' }, m.status)),
      U.el('p', { class: 'sub' }, 'Your role: ' + (role || 'member') + ' · Network: ' + network),
    );
    const meta = U.el('div', {});
    meta.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Merchant ID'), U.el('span', { class: 'v' }, m.id)));
    meta.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Created'), U.el('span', { class: 'v' }, U.fmtDate(m.created_at))));
    if (m.requested_at) meta.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Review requested'), U.el('span', { class: 'v' }, U.fmtDate(m.requested_at))));
    if (m.review_note) meta.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Review note'), U.el('span', { class: 'v' }, m.review_note)));
    card.appendChild(meta);

    if (isOwner && (m.status === 'draft' || m.status === 'rejected')) {
      const btn = U.el('button', { class: 'btn primary', style: 'margin-top:12px', text: 'Request approval' });
      btn.addEventListener('click', async () => {
        btn.disabled = true;
        try {
          const data = await api.call('/v1/merchants/' + m.id + '/approval', { method: 'POST' });
          D.state.merchant = data.merchant;
          U.toast('Submitted for operator review.', 'ok');
          refreshAll();
        } catch (e) { U.toast(e.message, 'err'); btn.disabled = false; }
      });
      card.appendChild(btn);
    } else if (m.status === 'pending') {
      card.appendChild(U.el('div', { class: 'callout info', style: 'margin-top:12px' }, 'Awaiting independent operator review.'));
    }
    host.appendChild(card);
  }

  // ---- Wallet proof ----
  function walletSection(host, m) {
    const isOwner = (D.state.role || '') === 'owner';
    const network = APP.networkInfo?.network || cfg.network;
    const networkLabel = network === 'devnet' ? 'devnet' : 'mainnet';
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '🔐'), 'Receiving wallet (' + networkLabel + ')'),
      U.el('p', { class: 'sub' }, 'Prove control of a ' + networkLabel + ' Solana address by signing a challenge with Phantom. This sets the default receiving wallet for new invoices. No keys are ever sent to the server.'),
    );
    const phantomBtn = U.el('button', { class: 'btn indigo', text: 'Connect Phantom' });
    const addrBox = U.el('div', { class: 'mono-sm', style: 'margin:10px 0;word-break:break-all' }, D.state.phantom ? 'Connected: ' + D.state.phantom : 'Not connected.');
    const walletsHost = U.el('div', {});
    const actionHost = U.el('div', {});
    card.appendChild(phantomBtn);
    card.appendChild(addrBox);
    card.appendChild(U.el('div', { class: 'divider' }));
    card.appendChild(U.el('div', { class: 'muted small', style: 'margin-bottom:8px' }, 'Verified wallets:'));
    card.appendChild(walletsHost);
    card.appendChild(actionHost);
    host.appendChild(card);

    phantomBtn.addEventListener('click', async () => {
      try {
        const addr = await wallet.connect();
        D.state.phantom = addr;
        addrBox.textContent = 'Connected: ' + addr;
        U.toast('Phantom connected.', 'ok');
      } catch (e) { U.toast(e.message, 'err'); }
    });

    async function loadWallets() {
      U.clear(walletsHost);
      if (!isOwner && (D.state.role || '') === 'viewer') { /* viewers can read */ }
      try {
        const data = await api.call('/v1/merchants/' + m.id + '/wallets');
        const list = data.data || [];
        if (!list.length) { walletsHost.appendChild(U.el('div', { class: 'muted small' }, 'None verified yet.')); return; }
        const ul = U.el('ul', { class: 'list' });
        for (const w of list) {
          ul.appendChild(U.el('li', { class: 'mrow' },
            U.el('div', { class: 'grow mono-sm' }, w.address),
            w.is_default ? U.el('span', { class: 'badge ok' }, 'default') : null,
            U.el('span', { class: 'muted small' }, U.fmtDate(w.verified_at)),
          ));
        }
        walletsHost.appendChild(ul);
      } catch (e) { walletsHost.appendChild(U.el('div', { class: 'muted small' }, 'Could not list wallets: ' + e.message)); }
    }

    function renderVerifyAction() {
      U.clear(actionHost);
      if (!isOwner) {
        if ((D.state.role || '') !== 'viewer') actionHost.appendChild(U.el('div', { class: 'hint' }, 'Only the merchant owner can verify wallets.'));
        return;
      }
      if (m.status === 'suspended') { actionHost.appendChild(U.el('div', { class: 'hint' }, 'Merchant is suspended — wallet verification is disabled.')); return; }
      const btn = U.el('button', { class: 'btn primary', text: 'Verify connected wallet' });
      btn.addEventListener('click', async () => {
        if (!D.state.phantom) { U.toast('Connect Phantom first.', 'err'); return; }
        btn.disabled = true;
        const orig = btn.textContent;
        try {
          btn.textContent = '1/3 Creating challenge…';
          const ch = await api.call('/v1/merchants/' + m.id + '/wallet-challenges', { method: 'POST', body: { address: D.state.phantom } });
          const challenge = ch.challenge;
          btn.textContent = '2/3 Signing with Phantom…';
          const signature = await wallet.signMessage(challenge.message);
          btn.textContent = '3/3 Verifying…';
          await api.call('/v1/merchants/' + m.id + '/wallet-challenges/' + challenge.id + '/verify', { method: 'POST', body: { signature } });
          U.toast('Default receiving wallet verified.', 'ok');
          loadWallets();
        } catch (e) { U.toast(e.message, 'err'); }
        btn.disabled = false;
        btn.textContent = orig;
      });
      actionHost.appendChild(btn);
    }

    loadWallets();
    renderVerifyAction();
  }

  function refreshAll() { loadMerchants(); }

  D.viewDashboard = viewDashboard;
  APP.viewDashboard = viewDashboard; // router entry (app.js calls APP.viewDashboard)
  D.selectMerchant = selectMerchant;
  D.loadMerchants = loadMerchants;
  D.refreshAll = refreshAll;
  D.renderRight = renderRight;
})();
