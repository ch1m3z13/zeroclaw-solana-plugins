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
    const token = url.split('/v1/checkout/').pop() || url.split('/').pop();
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
    const canCreate = role === 'owner' || role === 'admin';
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '🧾'), 'Devnet USDC invoices'),
      U.el('p', { class: 'sub' }, 'Exact-amount devnet USDC invoices with a public checkout link. Each invoice expires in 30 minutes. The hosted reconciliation worker marks an invoice <code>paid</code> after it verifies a finalized devnet transfer; this UI only displays that status.'),
    );
    host.appendChild(card);

    // Create form
    if (canCreate) {
      if (m.status === 'suspended') {
        card.appendChild(U.el('div', { class: 'callout err', style: 'margin-top:10px' }, 'Merchant is suspended — invoice creation is disabled.'));
      } else {
        const amount = U.el('input', { placeholder: 'Amount in USDC, e.g. 25.50', inputmode: 'decimal' });
        const desc = U.el('input', { placeholder: 'Description (customer-facing, optional)' });
        const extId = U.el('input', { placeholder: 'External ID (optional, ≤120)' });
        const idem = U.el('input', { placeholder: 'Idempotency key', value: genKey() });
        const createBtn = U.el('button', { class: 'btn primary', text: 'Create invoice' });
        card.appendChild(U.el('div', { class: 'row', style: 'margin-top:10px' },
          U.el('div', {}, U.el('label', { text: 'Amount (USDC)' }), amount),
          U.el('div', {}, U.el('label', { text: 'Description' }), desc),
        ));
        card.appendChild(U.el('div', { class: 'row', style: 'margin-top:4px' },
          U.el('div', {}, U.el('label', { text: 'External ID' }), extId),
          U.el('div', {}, U.el('label', { text: 'Idempotency key' }), idem),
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
      let data;
      try { data = await api.call('/v1/merchants/' + m.id + '/invoices'); }
      catch (e) { listHost.appendChild(U.el('div', { class: 'hint' }, 'Could not load invoices: ' + e.message)); return; }
      const items = data.data || [];
      if (!items.length) { listHost.appendChild(U.el('div', { class: 'muted small' }, 'No invoices yet.')); return; }
      const ul = U.el('ul', { class: 'list' });
      for (const inv of items) ul.appendChild(invoiceRow(inv));
      listHost.appendChild(ul);
    }

    function invoiceRow(inv) {
      const details = U.el('div', { style: 'display:none;margin-top:10px' });
      const toggle = U.el('button', { class: 'btn ghost sm', text: 'Details' });
      toggle.addEventListener('click', () => {
        const showing = details.style.display !== 'none';
        details.style.display = showing ? 'none' : 'block';
        toggle.textContent = showing ? 'Details' : 'Hide';
      });
      const linkBtn = U.el('button', { class: 'btn sm', text: 'Checkout link' });
      linkBtn.addEventListener('click', async () => {
        const link = checkoutPageLink(inv);
        try { await navigator.clipboard.writeText(link); U.toast('Checkout link copied.', 'ok'); }
        catch (e) { window.open(link, '_blank'); }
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
      details.appendChild(U.el('div', { class: 'callout warn', style: 'margin-top:10px' }, inv.warning || 'Devnet test only — settlement is verified by the hosted worker, not this UI.'));
      const openBtn = U.el('button', { class: 'btn sm', style: 'margin-top:10px', text: 'Open checkout page' });
      openBtn.addEventListener('click', () => { location.hash = '#/checkout/' + encodeURIComponent(pageLink.split('/checkout/').pop()); });
      details.appendChild(openBtn);

      return row;
    }

    loadList();
  }

  D.invoicesSection = invoicesSection;
})();
