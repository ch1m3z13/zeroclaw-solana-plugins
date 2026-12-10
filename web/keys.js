// API key management (owner-only). The plaintext token is shown exactly once.
(function () {
  'use strict';
  const APP = (window.APP = window.APP || {});
  const U = APP.util;
  const api = APP.api;
  const D = (APP.dash = APP.dash || {});

  function keysSection(host, m) {
    const isOwner = (D.state.role || '') === 'owner';
    const card = U.el('div', { class: 'card' },
      U.el('h2', {}, U.el('span', { class: 'hicon' }, '🔑'), 'API keys'),
      U.el('p', { class: 'sub' },
        'Merchant-bound keys for programmatic invoice access. ',
        U.el('code', {}, 'read'), ' = read merchant + invoices; ',
        U.el('code', {}, 'write'), ' = read + create invoices. Keys cannot sign transactions or change the configured network.',
      ),
    );
    host.appendChild(card);

    if (!isOwner) {
      card.appendChild(U.el('div', { class: 'hint' }, 'Only the merchant owner can issue or revoke API keys.'));
      return;
    }

    // Issue form
    const nameInput = U.el('input', { placeholder: 'Key name (≤80 chars)', value: 'Backend' });
    const scopeSel = U.el('select', {},
      U.el('option', { value: 'read' }, 'read'),
      U.el('option', { value: 'write' }, 'write'),
    );
    const issueBtn = U.el('button', { class: 'btn primary', text: 'Issue key' });
    const oneTime = U.el('div', { class: 'callout ok', style: 'display:none' });
    card.appendChild(U.el('div', { class: 'row', style: 'max-width:520px' },
      U.el('div', { style: 'flex:2' }, U.el('label', { text: 'Name' }), nameInput),
      U.el('div', { style: 'flex:1' }, U.el('label', { text: 'Scope' }), scopeSel),
    ));
    card.appendChild(issueBtn);
    card.appendChild(oneTime);

    const listHost = U.el('div', { style: 'margin-top:16px' });
    card.appendChild(listHost);

    issueBtn.addEventListener('click', async () => {
      const name = nameInput.value.trim();
      if (!name) { U.toast('Key name required.', 'err'); return; }
      issueBtn.disabled = true;
      try {
        const data = await api.call('/v1/merchants/' + m.id + '/api-keys', { method: 'POST', body: { name, scope: scopeSel.value } });
        const k = data.api_key;
        oneTime.style.display = 'block';
        U.clear(oneTime);
        oneTime.appendChild(U.el('strong', { text: 'Save this key now — it is shown only once:' }));
        const tok = U.el('div', { class: 'mono-sm', style: 'margin-top:8px;word-break:break-all;background:var(--navy-2);border:1px solid #14532d;border-radius:8px;padding:10px' }, k.token);
        const copy = U.el('button', { class: 'btn sm', style: 'margin-top:8px', text: 'Copy token' });
        copy.addEventListener('click', async () => { try { await navigator.clipboard.writeText(k.token); U.toast('API key copied.', 'ok'); } catch (e) { U.toast('Copy failed.', 'err'); } });
        oneTime.appendChild(tok);
        oneTime.appendChild(copy);
        nameInput.value = '';
        U.toast('API key issued.', 'ok');
        loadList();
      } catch (e) { U.toast(e.message, 'err'); }
      issueBtn.disabled = false;
    });

    async function loadList() {
      U.clear(listHost);
      let data;
      try { data = await api.call('/v1/merchants/' + m.id + '/api-keys'); }
      catch (e) { listHost.appendChild(U.el('div', { class: 'hint' }, 'Could not load keys: ' + e.message)); return; }
      const items = data.data || [];
      if (!items.length) { listHost.appendChild(U.el('div', { class: 'muted small' }, 'No API keys yet.')); return; }
      const ul = U.el('ul', { class: 'list' });
      for (const k of items) {
        const revoked = !!k.revoked_at;
        const row = U.el('li', { class: 'mrow' },
          U.el('div', { class: 'grow' },
            U.el('div', { class: 'mrow' },
              U.el('strong', { text: k.name }),
              U.el('span', { class: 'badge ' + (revoked ? 'mut' : 'ok') }, k.scope + (revoked ? ' · revoked' : '')),
            ),
            U.el('div', { class: 'muted small' }, 'Created ' + U.fmtDate(k.created_at) + (revoked ? ' · revoked ' + U.fmtDate(k.revoked_at) : '')),
          ),
          revoked ? null : U.el('button', { class: 'btn danger sm', text: 'Revoke', onclick: () => revoke(k) }),
        );
        ul.appendChild(row);
      }
      listHost.appendChild(ul);
    }

    async function revoke(k) {
      const confirmed = await U.confirmAction({
        title: 'Revoke API key?',
        body: '“' + k.name + '” stops working immediately. Any request signed with it will start failing.',
        confirmLabel: 'Revoke key',
        danger: true,
      });
      if (!confirmed) return;
      try {
        await api.call('/v1/merchants/' + m.id + '/api-keys/' + k.id, { method: 'DELETE' });
        U.toast('Key revoked.', 'ok');
        loadList();
      } catch (e) { U.toast(e.message, 'err'); }
    }

    loadList();
  }

  D.keysSection = keysSection;
})();
