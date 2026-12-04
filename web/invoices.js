// Invoices: create (idempotent), list, and detail with the public checkout link.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const api = APP.api;
  const D = (APP.dash = APP.dash || {});
  const cfg = window.APP_CONFIG;

  function checkoutPageLink(invoice) {
    const url = invoice.checkout_url || '';
    const match = url.match(/(?:#\/checkout\/|\/v1\/checkout\/)([^/?#]+)/);
    if (!match) return '';
    const token = decodeURIComponent(match[1]);
    return location.origin + '/#/checkout/' + encodeURIComponent(token);
  }

  function amountOk(v) {
    if (!/^\d+(\.\d{1,6})?$/.test(v)) return 'Use a positive decimal, e.g. 12.34 (max 6 decimals).';
    if (parseFloat(v) <= 0) return 'Amount must be greater than zero.';
    return null;
  }

  function statusClass(status) {
    return status === 'pending' ? 'pending-pay' : status;
  }

  function invoicesSection(host, m) {
    const role = D.state.role || '';
    const network = APP.networkInfo?.network || cfg.network;
    const networkLabel = network === 'devnet' ? 'Devnet' : 'Mainnet';
    const canCreate = role === 'owner' || role === 'admin';
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '🧾'), networkLabel + ' USDC invoices'),
      U.el('p', { class: 'sub' }, 'Exact-amount USDC invoices with a public checkout link. Each invoice expires in 30 minutes. The separate reconciliation worker verifies finalized transfers; this UI only displays the status returned by the API.'),
    );
    host.appendChild(card);

    // Create form
    if (canCreate) {
      if (m.status === 'suspended') {
        card.appendChild(U.el('div', { class: 'callout err', style: 'margin-top:10px' }, 'Merchant is suspended — invoice creation is disabled.'));
      } else {
        const amountId = 'invoice-amount-' + m.id;
        const descriptionId = 'invoice-description-' + m.id;
        const externalId = 'invoice-external-id-' + m.id;
        const idempotencyId = 'invoice-idempotency-' + m.id;
        const amount = U.el('input', { id: amountId, placeholder: 'e.g. 25.50', inputmode: 'decimal', autocomplete: 'off' });
        const desc = U.el('input', { id: descriptionId, placeholder: 'Optional' });
        const extId = U.el('input', { id: externalId, placeholder: 'Optional', maxlength: '120' });
        const idem = U.el('input', { id: idempotencyId, value: genKey(), autocomplete: 'off' });
        const createBtn = U.el('button', { class: 'btn primary', text: 'Create invoice' });
        card.appendChild(U.el('div', { class: 'row', style: 'margin-top:10px' },
          U.el('div', {}, U.el('label', { for: amountId, text: 'Amount (USDC)' }), amount),
          U.el('div', {}, U.el('label', { for: descriptionId, text: 'Description' }), desc),
        ));
        card.appendChild(U.el('div', { class: 'row', style: 'margin-top:4px' },
          U.el('div', {}, U.el('label', { for: externalId, text: 'External ID' }), extId),
          U.el('div', {}, U.el('label', { for: idempotencyId, text: 'Idempotency key' }), idem),
        ));
        card.appendChild(createBtn);
        card.appendChild(U.el('div', { class: 'hint' }, 'The idempotency key makes retries safe: the same key + same amount returns the same invoice.'));

        createBtn.addEventListener('click', async () => {
          const a = amount.value.trim();
          const problem = amountOk(a);
          if (problem) { U.toast(problem, 'err'); return; }
          if (!idem.value.trim()) { U.toast('Idempotency key required.', 'err'); return; }
          createBtn.disabled = true;
          try {
            const body = { amount: a };
            if (desc.value.trim()) body.description = desc.value.trim();
            if (extId.value.trim()) body.external_id = extId.value.trim();
            const data = await api.call('/v1/merchants/' + m.id + '/invoices', {
              method: 'POST',
              body,
              idempotencyKey: idem.value.trim(),
            });
            U.toast(data.idempotent_replay ? 'Replayed existing invoice.' : 'Invoice created.', 'ok');
            idem.value = genKey();
            amount.value = '';
            loadList();
          } catch (e) { U.toast(e.message, 'err'); }
          createBtn.disabled = false;
        });
      }
    } else {
      card.appendChild(U.el('div', { class: 'hint', style: 'margin-top:10px' }, 'Your role (' + (role || 'member') + ') can view invoices but not create them.'));
    }

    const listHost = U.el('div', { style: 'margin-top:16px' });
    card.appendChild(listHost);

    function genKey() { return 'inv-' + Date.now().toString(36) + '-' + U.randomB64url(6); }

    async function loadList() {
      U.clear(listHost);
      listHost.setAttribute('aria-busy', 'true');
      listHost.appendChild(U.el('div', { class: 'muted small', role: 'status' }, 'Loading invoices…'));
      let data;
      try { data = await api.call('/v1/merchants/' + m.id + '/invoices'); }
      catch (e) {
        U.clear(listHost);
        listHost.appendChild(U.el('div', { class: 'callout err', role: 'alert' }, 'Could not load invoices: ' + e.message));
        const retry = U.el('button', { class: 'btn sm', text: 'Retry' });
        retry.addEventListener('click', loadList);
        listHost.appendChild(retry);
        listHost.setAttribute('aria-busy', 'false');
        return;
      }
      U.clear(listHost);
      listHost.setAttribute('aria-busy', 'false');
      const items = data.data || [];
      if (!items.length) { listHost.appendChild(U.el('div', { class: 'muted small' }, 'No invoices yet.')); return; }
      const ul = U.el('ul', { class: 'list' });
      for (const inv of items) ul.appendChild(invoiceRow(inv));
      listHost.appendChild(ul);
    }

    function invoiceRow(inv) {
      const detailsId = 'invoice-details-' + inv.id;
      const details = U.el('div', { id: detailsId, class: 'invoice-details', style: 'display:none;margin-top:10px' });
      const toggle = U.el('button', { type: 'button', class: 'btn ghost sm', 'aria-controls': detailsId, 'aria-expanded': 'false', text: 'Details' });
      toggle.addEventListener('click', () => {
        const showing = details.style.display !== 'none';
        details.style.display = showing ? 'none' : 'block';
        toggle.textContent = showing ? 'Details' : 'Hide';
        toggle.setAttribute('aria-expanded', String(!showing));
      });
      const linkBtn = U.el('button', { type: 'button', class: 'btn sm', text: 'Copy checkout link', disabled: !checkoutPageLink(inv) });
      linkBtn.addEventListener('click', async () => {
        const link = checkoutPageLink(inv);
        if (!link) return;
        try { await navigator.clipboard.writeText(link); U.toast('Checkout link copied.', 'ok'); }
        catch (e) { U.toast('Copy failed — open invoice details to copy the link manually.', 'err'); }
      });
      const row = U.el('li', { class: 'mrow', style: 'flex-wrap:wrap' },
        U.el('div', { class: 'grow' },
          U.el('div', { class: 'mrow' },
            U.el('strong', { text: U.fmtMoney(inv.amount) + ' USDC' }),
            U.el('span', { class: 'status ' + statusClass(inv.status) }, inv.status),
          ),
          U.el('div', { class: 'muted small', style: 'margin-top:3px' }, (inv.description ? '“' + inv.description + '” · ' : '') + 'created ' + U.fmtDate(inv.created_at)),
        ),
        U.el('div', { class: 'mrow', style: 'gap:8px' }, linkBtn, toggle),
        details,
      );

      // Detail body
      const pageLink = checkoutPageLink(inv);
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Status'), U.el('span', { class: 'v' }, inv.status)));
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Amount'), U.el('span', { class: 'v' }, inv.amount + ' USDC (' + inv.amount_base_units + ' base units)')));
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Recipient'), U.el('span', { class: 'v' }, inv.recipient)));
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Reference'), U.el('span', { class: 'v' }, inv.reference)));
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Expires'), U.el('span', { class: 'v' }, U.fmtDate(inv.expires_at))));
      if (inv.solana_pay_url) details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'solana: URI'), U.el('span', { class: 'v' }, inv.solana_pay_url)));
      details.appendChild(U.el('div', { class: 'kv' }, U.el('span', { class: 'k' }, 'Checkout page'), U.el('span', { class: 'v' }, pageLink)));
      details.appendChild(U.el('div', { class: 'callout warn', style: 'margin-top:10px' }, inv.warning || (inv.test_mode
        ? 'Devnet test only — tokens have no financial value.'
        : 'Mainnet uses real USDC with financial value. Verify every payment in your wallet before approving.')));
      const openBtn = U.el('button', { type: 'button', class: 'btn sm', style: 'margin-top:10px', text: 'Open checkout page', disabled: !pageLink });
      openBtn.addEventListener('click', () => {
        if (pageLink) location.hash = '#/checkout/' + encodeURIComponent(pageLink.split('/checkout/').pop());
      });
      details.appendChild(openBtn);

      return row;
    }

    loadList();
  }

  D.invoicesSection = invoicesSection;
})();
