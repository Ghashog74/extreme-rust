'use strict';

// ---------------------------------------------------------------------------
// Plumbing
// ---------------------------------------------------------------------------

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

/** Build an element. Text always goes through textContent (device data is untrusted). */
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'text') el.textContent = v;
    else if (k === 'style') el.style.cssText = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'value') el.value = v;
    else if (k === 'checked') el.checked = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids.flat(Infinity)) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  return el;
}

const SVGNS = 'http://www.w3.org/2000/svg';
function s(tag, attrs, ...kids) {
  const el = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null) continue;
    if (k === 'text') el.textContent = v;
    else el.setAttribute(k, v);
  }
  for (const kid of kids.flat(Infinity)) if (kid) el.append(kid);
  return el;
}

/** One line icon set: 24px grid, stroke 1.5, drawn at 16px in the text colour. */
const ICONS = {
  dashboard: 'M4 5h6v6H4zM14 5h6v4h-6zM14 13h6v6h-6zM4 15h6v4H4z',
  devices: 'M3.5 9.5a12 12 0 0 1 17 0M6.8 12.8a7.5 7.5 0 0 1 10.4 0M10 16a3 3 0 0 1 4 0M12 19h.01',
  config: 'M5 7h14M5 12h14M5 17h9',
  apply: 'M5 12.5l4.5 4.5L19 7.5',
  channels: 'M4 19V11M9 19V6M14 19v-5M19 19V9',
  backups: 'M20 12a8 8 0 1 1-2.3-5.7M20 5v4h-4',
  discover: 'M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4',
  console: 'M5 16l5-4-5-4M12 18h7',
  settings: 'M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM19 12a7 7 0 0 0-.1-1.2l2-1.5-2-3.4-2.3.9a7 7 0 0 0-2.1-1.2L14 3h-4l-.5 2.6a7 7 0 0 0-2.1 1.2l-2.3-.9-2 3.4 2 1.5a7 7 0 0 0 0 2.4l-2 1.5 2 3.4 2.3-.9a7 7 0 0 0 2.1 1.2L10 21h4l.5-2.6a7 7 0 0 0 2.1-1.2l2.3.9 2-3.4-2-1.5c.1-.4.1-.8.1-1.2z',
  plus: 'M12 5v14M5 12h14',
  refresh: 'M20 12a8 8 0 1 1-2.3-5.7M20 5v4h-4',
  trash: 'M4 7h16M9 7V5h6v2M18 7l-1 12H7L6 7',
};
function icon(name, size = 16) {
  return s('svg', { viewBox: '0 0 24 24', width: size, height: size, fill: 'none', stroke: 'currentColor', 'stroke-width': '1.5', 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' },
    s('path', { d: ICONS[name] }));
}

/** Quiet state indicator: a small dot and a word, the colour only on the dot. */
const state_ = (kind, text) => h('span', { class: 'state' }, h('span', { class: `dot ${kind || ''}` }), text);
const tag = (text) => h('span', { class: 'tag', text });

function toast(message, kind = 'pos') {
  const t = h('div', { class: 'toast', 'data-state': 'closed' }, h('span', { class: `dot ${kind}` }), h('div', { text: message }));
  document.getElementById('toasts').append(t);
  requestAnimationFrame(() => requestAnimationFrame(() => t.setAttribute('data-state', 'open')));
  setTimeout(() => {
    t.setAttribute('data-state', 'closed');
    setTimeout(() => t.remove(), 250);
  }, kind === 'neg' ? 9000 : 4000);
}
const fail = (err) => toast(String(err), 'neg');

/** Modal dialog. */
function modal({ title, body, actions = [], wide = false, onClose }) {
  const root = document.getElementById('modal-root');
  const footer = h('footer', {});
  const dialog = h('div', { class: `modal${wide ? ' wide' : ''}`, role: 'dialog', 'aria-modal': 'true' },
    h('header', {}, h('h2', { text: title })),
    h('div', { class: 'content' }, body),
    footer);
  const backdrop = h('div', { class: 'backdrop', 'data-state': 'closed' }, dialog);
  const close = () => {
    backdrop.setAttribute('data-state', 'closed');
    document.removeEventListener('keydown', onKey);
    setTimeout(() => backdrop.remove(), 200);
    onClose && onClose();
  };
  const onKey = (ev) => { if (ev.key === 'Escape') close(); };
  for (const a of actions) {
    footer.append(h('button', { class: `btn ${a.kind || ''}`, onclick: (ev) => a.run(close, ev.currentTarget), text: a.label }));
  }
  if (!actions.length) footer.append(h('button', { class: 'btn', text: 'Fermer', onclick: close }));
  backdrop.addEventListener('mousedown', (ev) => { if (ev.target === backdrop) close(); });
  document.addEventListener('keydown', onKey);
  root.append(backdrop);
  requestAnimationFrame(() => requestAnimationFrame(() => backdrop.setAttribute('data-state', 'open')));
  return { close, el: dialog };
}

function confirmDialog(title, text, label, danger = false) {
  return new Promise((resolve) => {
    let done = false;
    modal({
      title,
      body: h('p', { text }),
      actions: [
        { label: 'Annuler', run: (close) => close() },
        { label, kind: danger ? 'danger solid' : 'primary', run: (close) => { done = true; close(); } },
      ],
      onClose: () => resolve(done),
    });
  });
}

/** Run an async action with the button showing a spinner. */
async function busy(btn, fn) {
  const old = Array.from(btn.childNodes);
  btn.disabled = true;
  btn.replaceChildren(h('span', { class: 'spinner' }), ...old.filter((n) => n.nodeName !== 'svg'));
  try { return await fn(); } finally { btn.disabled = false; btn.replaceChildren(...old); }
}

// ---------------------------------------------------------------------------
// Formatting: one format per kind of number
// ---------------------------------------------------------------------------

const BAND = { '2.4ghz': '2,4 GHz', '5ghz': '5 GHz', '6ghz': '6 GHz' };
const dash = (v, unit = '') => (v === null || v === undefined ? '–' : `${v}${unit}`);
/** Channel as `36/80`, the notation used everywhere in the app. */
const chan = (c) => (c ? `${c.number}/${c.width}` : '–');
const mono = (text) => h('span', { class: 'mono', text });

function fmtDuration(sec) {
  if (sec === null || sec === undefined) return '–';
  const d = Math.floor(sec / 86400), hh = Math.floor((sec % 86400) / 3600), m = Math.floor((sec % 3600) / 60);
  if (d) return `${d} j ${hh} h`;
  if (hh) return `${hh} h ${String(m).padStart(2, '0')}`;
  return `${m} min`;
}

const level = (pct, warn, bad) => (pct === null || pct === undefined ? '' : pct >= bad ? 'neg' : pct >= warn ? 'warn' : '');

function signalCell(rssi) {
  if (rssi === null || rssi === undefined) return '–';
  const pct = Math.max(4, Math.min(100, ((rssi + 90) / 50) * 100));
  const cls = rssi >= -60 ? '' : rssi >= -72 ? 'warn' : 'neg';
  return h('span', {}, h('span', { class: `meter ${cls}` }, h('i', { style: `width:${pct}%` })), mono(`${rssi} dBm`));
}

function radioCell(r) {
  if (!r) return '–';
  return h('span', {},
    h('span', { class: `meter ${level(r.utilization_pct, 40, 70)}`, title: `utilisation ${dash(r.utilization_pct, ' %')}` },
      h('i', { style: `width:${Math.max(2, r.utilization_pct || 0)}%` })),
    mono(`${chan(r.channel)}  ${dash(r.tx_power_dbm, ' dBm')}`));
}

/** 5 GHz bonding blocks, same tables as hive-core. */
const BLOCKS = { 40: [36, 44, 52, 60, 100, 108, 116, 124, 132, 140, 149, 157, 165, 173], 80: [36, 52, 100, 116, 132, 149, 165], 160: [36, 100, 149] };
function subchannels(band, number, width) {
  const k = width / 20;
  if (k === 1) return [number];
  if (band === '2.4ghz') return number <= 7 ? [number, number + 4] : [number - 4, number];
  const start = (BLOCKS[width] || []).find((b) => number >= b && number < b + 4 * k) ?? number;
  return Array.from({ length: k }, (_, i) => start + 4 * i);
}

// ---------------------------------------------------------------------------
// State, navigation, polling
// ---------------------------------------------------------------------------

const state = {
  view: 'dashboard',
  dash: null,
  filter: { device: 'all', band: 'all', q: '' },
  workspace: null,
  inventory: null,
};

const NAV = [
  ['dashboard', 'Vue d’ensemble'],
  ['devices', 'Bornes'],
  ['config', 'Configuration'],
  ['apply', 'Appliquer'],
  ['channels', 'Canaux'],
  ['backups', 'Sauvegardes'],
  ['discover', 'Découverte'],
  ['console', 'Console'],
  ['settings', 'Réglages'],
];

function renderNav() {
  const nav = document.getElementById('nav');
  const alerts = state.dash ? state.dash.alerts.length : 0;
  nav.replaceChildren(...NAV.map(([id, label]) => h('button', {
    class: 'nav-item', 'aria-current': state.view === id ? 'page' : false, onclick: () => go(id),
  }, icon(id), h('span', { text: label }), id === 'dashboard' && alerts ? h('span', { class: 'count', text: alerts }) : null)));
}

function setHeader(title, sub, ...actions) {
  document.getElementById('page-title').textContent = title;
  document.getElementById('page-sub').textContent = sub || '';
  document.getElementById('page-actions').replaceChildren(...actions);
}

function go(view, opts) {
  state.view = view;
  renderNav();
  const el = document.getElementById('view');
  el.replaceChildren();
  el.scrollTop = 0;
  VIEWS[view](el, opts || {});
}

async function poll() {
  try {
    state.dash = await invoke('dashboard');
    const total = state.dash.devices.length;
    const up = state.dash.devices.filter((d) => d.status === 'up').length;
    document.getElementById('monitor-dot').className = `dot ${!total ? '' : up === total ? 'pos' : up ? 'warn' : 'neg'}`;
    document.getElementById('monitor-text').textContent =
      state.dash.updated ? `${up}/${total} en ligne · ${state.dash.updated}` : 'Première collecte en cours';
    renderNav();
    if (state.view === 'dashboard') updateDashboard();
  } catch (err) {
    document.getElementById('monitor-text').textContent = 'Collecte arrêtée';
    document.getElementById('monitor-dot').className = 'dot neg';
  }
}

async function loadWorkspace() {
  state.workspace = await invoke('workspace_get');
  const label = document.getElementById('workspace-label');
  label.textContent = state.workspace.dir;
  label.title = state.workspace.dir;
}

/** Target choices: all, groups, devices. */
async function targetSelect(selected) {
  const inv = await invoke('inventory_get');
  state.inventory = inv;
  const opts = [h('option', { value: 'all', text: 'Toutes les bornes' })];
  for (const g of Object.keys(inv.groups)) opts.push(h('option', { value: `group:${g}`, text: `Groupe ${g}` }));
  for (const d of inv.devices) opts.push(h('option', { value: `device:${d.entry.name}`, text: d.entry.name }));
  const sel = h('select', {}, opts);
  if (selected) sel.value = selected;
  return sel;
}

// ---------------------------------------------------------------------------
// Overview
// ---------------------------------------------------------------------------

const ov = {};

function viewDashboard(el) {
  setHeader('Vue d’ensemble', 'Bornes, radios et clients, relevés par SSH',
    h('button', { class: 'btn', onclick: async () => { await invoke('monitor_restart', {}).catch(fail); toast('Collecte relancée'); } }, icon('refresh'), 'Relancer la collecte'));
  ov.stats = h('div', { class: 'grid stats' });
  ov.chartBox = h('div', { class: 'body', style: 'padding-bottom:8px' });
  ov.chartNote = h('span', { class: 'muted small' });
  ov.alerts = h('ul', { class: 'alerts' });
  ov.bands = h('tbody', {});
  ov.aps = h('tbody', {});
  ov.clients = h('tbody', {});
  ov.deviceSel = h('select', { onchange: (ev) => { state.filter.device = ev.target.value; updateDashboard(); } });
  ov.clientCount = h('span', { class: 'muted' });
  const seg = h('div', { class: 'seg' }, ['all', '2.4ghz', '5ghz'].map((b) => h('button', {
    'aria-pressed': state.filter.band === b ? 'true' : 'false',
    text: b === 'all' ? 'Toutes' : BAND[b],
    onclick: (ev) => {
      state.filter.band = b;
      seg.querySelectorAll('button').forEach((x) => x.setAttribute('aria-pressed', x === ev.currentTarget ? 'true' : 'false'));
      updateDashboard();
    },
  })));
  const search = h('input', { type: 'text', placeholder: 'Rechercher', value: state.filter.q, style: 'width:200px', oninput: (ev) => { state.filter.q = ev.target.value.toLowerCase(); updateDashboard(); } });

  el.append(h('div', { class: 'stack' },
    ov.stats,
    h('div', { class: 'grid main-row' },
      h('div', { class: 'panel' },
        h('header', {}, h('h2', { text: 'Clients associés' }),
          h('div', { class: 'legend' }, h('span', {}, h('i', { style: 'background:var(--accent)' }), '5 GHz'), h('span', {}, h('i', { style: 'background:var(--text-3)' }), '2,4 GHz'), ov.chartNote)),
        ov.chartBox),
      h('div', { class: 'stack' },
        h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Alertes' })), ov.alerts),
        h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Par bande' })),
          h('table', { class: 'compact' }, h('thead', {}, h('tr', {}, ['Bande', 'Clients', 'Utilisation', 'Canaux'].map((t, i) => h('th', { class: i === 1 || i === 2 ? 'num' : '', text: t })))), ov.bands)))),
    h('div', { class: 'panel' },
      h('header', {}, h('h2', { text: 'Bornes' })),
      h('div', { class: 'table-wrap' }, h('table', {},
        h('thead', {}, h('tr', {}, ['Nom', 'État', 'Adresse', '2,4 GHz', '5 GHz', 'Clients', 'Uptime', 'Agent cloud'].map((t, i) => h('th', { class: i === 5 ? 'num' : '', text: t })))),
        ov.aps))),
    h('div', { class: 'panel' },
      h('header', {}, h('h2', {}, 'Clients ', ov.clientCount), h('div', { class: 'toolbar' }, ov.deviceSel, seg, search)),
      h('div', { class: 'table-wrap' }, h('table', {},
        h('thead', {}, h('tr', {}, ['Borne', 'MAC', 'IP', 'Bande', 'Canal', 'Signal', 'SNR', 'Tx', 'Rx', 'SSID', 'Associé depuis'].map((t, i) =>
          h('th', { class: [6, 7, 8].includes(i) ? 'num' : '', text: t })))),
        ov.clients)))));
  updateDashboard();
}

/** Sum the latest sample of every device per collection round. */
function mergedSeries(devices, interval) {
  const iv = Math.max(1, interval);
  const buckets = [...new Set(devices.flatMap((d) => d.series.map((p) => Math.floor(p.t / iv))))].sort((a, b) => a - b);
  const ptr = devices.map(() => -1);
  return buckets.map((b) => {
    let c24 = 0, c5 = 0;
    devices.forEach((d, i) => {
      while (ptr[i] + 1 < d.series.length && Math.floor(d.series[ptr[i] + 1].t / iv) <= b) ptr[i]++;
      if (ptr[i] >= 0) { c24 += d.series[ptr[i]].clients_24; c5 += d.series[ptr[i]].clients_5; }
    });
    return { t: b * iv, c24, c5 };
  });
}

function drawChart(box, pts) {
  const W = Math.max(320, box.clientWidth - 32), H = 264, L = 32, R = 8, T = 8, B = 24;
  const svg = s('svg', { class: 'chart', viewBox: `0 0 ${W} ${H}`, style: `height:${H}px` });
  const max = Math.max(4, ...pts.map((p) => Math.max(p.c24, p.c5)));
  const top = Math.ceil(max / 4) * 4;
  const y = (v) => T + (1 - v / top) * (H - T - B);
  for (let i = 0; i <= 4; i++) {
    const v = (top / 4) * i;
    svg.append(s('line', { class: 'grid-line', x1: L, x2: W - R, y1: y(v), y2: y(v) }), s('text', { x: L - 8, y: y(v) + 4, 'text-anchor': 'end', text: v }));
  }
  if (pts.length >= 2) {
    const t0 = pts[0].t, t1 = pts[pts.length - 1].t;
    const x = (t) => L + ((t - t0) / Math.max(1, t1 - t0)) * (W - L - R);
    const path = (key) => pts.map((p, i) => `${i ? 'L' : 'M'}${x(p.t).toFixed(1)},${y(p[key]).toFixed(1)}`).join('');
    svg.append(s('path', { d: path('c24'), class: 's24', fill: 'none', 'stroke-width': '1.5', 'stroke-linejoin': 'round' }));
    svg.append(s('path', { d: path('c5'), class: 's5', fill: 'none', 'stroke-width': '1.5', 'stroke-linejoin': 'round' }));
    const fmt = t1 - t0 < 600 ? { hour: '2-digit', minute: '2-digit', second: '2-digit' } : { hour: '2-digit', minute: '2-digit' };
    const hm = (t) => new Date(t * 1000).toLocaleTimeString('fr-FR', fmt);
    [[t0, 'start'], [(t0 + t1) / 2, 'middle'], [t1, 'end']].forEach(([t, anchor]) => svg.append(s('text', { x: x(t), y: H - 4, 'text-anchor': anchor, text: hm(t) })));
  }
  box.replaceChildren(svg);
}

function updateDashboard() {
  const D = state.dash;
  if (!D || !ov.stats || !ov.stats.isConnected) return;
  const up = D.devices.filter((d) => d.status === 'up');
  const clients = up.flatMap((d) => d.metrics.clients.map((c) => ({ ...c, ap: d.name })));
  const n24 = clients.filter((c) => c.band === '2.4ghz').length;
  const down = D.devices.length - up.length;

  const stat = (label, value, hint) => h('div', { class: 'panel stat' }, h('div', { class: 'label', text: label }), h('div', { class: 'value', text: value }), h('div', { class: 'hint', text: hint }));
  ov.stats.replaceChildren(
    stat('Bornes en ligne', `${up.length}/${D.devices.length}`, down ? `${down} injoignable${down > 1 ? 's' : ''}` : 'aucune injoignable'),
    stat('Clients', clients.length, `${n24} en 2,4 GHz, ${clients.length - n24} en 5 GHz`),
    stat('Alertes', D.alerts.length, D.alerts.length ? `sur ${new Set(D.alerts.map((a) => a.device)).size} borne(s)` : 'aucune'),
    stat('Dernière collecte', D.updated || '–', `toutes les ${D.interval} s`));

  const pts = mergedSeries(D.devices, D.interval);
  ov.chartNote.textContent = pts.length >= 2 ? '' : 'le graphique se remplit à chaque collecte';
  drawChart(ov.chartBox, pts);

  ov.alerts.replaceChildren(...(D.alerts.length
    ? D.alerts.map((a) => h('li', {}, h('span', { class: `dot ${a.kind === 'client-5ghz-on-2.4ghz' ? 'warn' : 'neg'}` }), h('div', {}, h('div', { class: 'who', text: a.device }), h('div', { text: a.text.replace(`${a.device}: `, '') }))))
    : [h('li', { class: 'muted' }, 'Aucune alerte')]));

  ov.bands.replaceChildren(...['2.4ghz', '5ghz'].map((band) => {
    const radios = up.map((d) => d.metrics.radios.find((r) => r.band === band)).filter(Boolean);
    const utils = radios.map((r) => r.utilization_pct).filter((u) => u !== null && u !== undefined);
    const avg = utils.length ? Math.round(utils.reduce((a, b) => a + b, 0) / utils.length) : null;
    return h('tr', {},
      h('td', { text: BAND[band] }),
      h('td', { class: 'num' }, mono(clients.filter((c) => c.band === band).length)),
      h('td', { class: 'num' }, mono(dash(avg, ' %'))),
      h('td', { class: 'wrap' }, mono(radios.map((r) => chan(r.channel)).join(', ') || '–')));
  }));

  const radio = (d, band) => d.metrics && d.metrics.radios.find((r) => r.band === band);
  ov.aps.replaceChildren(...(D.devices.length ? D.devices.map((d) => h('tr', { class: 'clickable', tabindex: '0', onclick: () => deviceDetails(d.name), onkeydown: (ev) => { if (ev.key === 'Enter') deviceDetails(d.name); } },
    h('td', {}, h('span', { style: 'font-weight:500', text: d.name }), h('div', { class: 'muted small', text: `${d.model || '?'} · ${d.firmware || '?'}` })),
    h('td', {}, d.status === 'up' ? state_('pos', 'en ligne') : d.status === 'down' ? h('span', { title: d.error }, state_('neg', 'injoignable')) : state_('', 'collecte')),
    h('td', {}, mono(d.address)),
    h('td', {}, radioCell(radio(d, '2.4ghz'))),
    h('td', {}, radioCell(radio(d, '5ghz'))),
    h('td', { class: 'num' }, mono(d.metrics ? d.metrics.clients.length : '–')),
    h('td', { text: fmtDuration(d.metrics ? d.metrics.uptime_secs : null) }),
    h('td', {}, !d.metrics ? '–' : d.metrics.cloud_enabled ? state_('neg', 'activé') : h('span', { class: 'muted', text: 'désactivé' }))))
    : [h('tr', {}, h('td', { colspan: 8, class: 'empty' }, 'Aucune borne dans l’inventaire  ', h('button', { class: 'btn', onclick: () => go('devices') }, icon('plus'), 'Ajouter une borne')))]));

  const prev = ov.deviceSel.value || state.filter.device;
  ov.deviceSel.replaceChildren(h('option', { value: 'all', text: 'Toutes les bornes' }), ...D.devices.map((d) => h('option', { value: d.name, text: d.name })));
  ov.deviceSel.value = D.devices.some((d) => d.name === prev) ? prev : 'all';

  const f = state.filter;
  const rows = clients
    .filter((c) => f.device === 'all' || c.ap === f.device)
    .filter((c) => f.band === 'all' || c.band === f.band)
    .filter((c) => !f.q || [c.mac, c.ip, c.ssid, c.ap].some((v) => v && String(v).toLowerCase().includes(f.q)))
    .sort((a, b) => a.ap.localeCompare(b.ap) || (b.rssi_dbm ?? -999) - (a.rssi_dbm ?? -999));
  ov.clientCount.textContent = rows.length;
  ov.clients.replaceChildren(...(rows.length ? rows.map((c) => h('tr', {},
    h('td', { text: c.ap }),
    h('td', {}, mono(c.mac)),
    h('td', {}, mono(c.ip || '–')),
    h('td', { class: 'secondary', text: BAND[c.band] || '–' }),
    h('td', {}, mono(c.channel ? `${c.channel}/${c.width || 20}` : '–')),
    h('td', {}, signalCell(c.rssi_dbm)),
    h('td', { class: 'num' }, mono(dash(c.snr_db, ' dB'))),
    h('td', { class: 'num' }, mono(dash(c.tx_rate_mbps, ' Mb/s'))),
    h('td', { class: 'num' }, mono(dash(c.rx_rate_mbps, ' Mb/s'))),
    h('td', { text: c.ssid || '–' }),
    h('td', { class: 'secondary', text: fmtDuration(c.connected_secs) }))) : [h('tr', {}, h('td', { colspan: 11, class: 'empty', text: 'Aucun client' }))]));
}

/** Live state of one device. */
async function deviceDetails(name) {
  const body = h('div', {}, h('div', { class: 'row muted' }, h('span', { class: 'spinner' }), 'Lecture de l’état'));
  modal({ title: name, body, wide: true });
  try {
    const st = await invoke('device_state', { name });
    const c = st.config, m = c.management || {};
    const kv = (k, v) => h('tr', {}, h('td', { text: k }), h('td', {}, v));
    const radios = st.radios.map((r) => {
      const cfg = (c.radios || {})[r.band] || {};
      const opts = [cfg.dfs && 'DFS', cfg.band_steering && 'band steering', cfg.amsdu && 'A-MSDU', cfg.tx_beamforming && 'beamforming'].filter(Boolean);
      return h('tr', {},
        h('td', { text: BAND[r.band] }), h('td', {}, mono(r.id)),
        h('td', {}, mono(chan(r.channel))), h('td', {}, mono(cfg.channel === 'auto' ? 'auto' : dash(cfg.channel))),
        h('td', {}, mono(dash(r.tx_power_dbm, ' dBm'))), h('td', {}, mono(dash(r.noise_floor_dbm, ' dBm'))),
        h('td', {}, mono(dash(r.utilization_pct, ' %'))),
        h('td', {}, opts.length ? opts.map(tag) : '–'));
    });
    const ssids = Object.entries(c.ssids || {}).map(([n, v]) => h('tr', {},
      h('td', { text: n }), h('td', { class: 'secondary', text: (v.bands || []).map((b) => BAND[b]).join(', ') || '–' }),
      h('td', {}, v.security ? [mono(v.security.mode), h('span', { class: 'muted', text: `  objet ${v.security.name || n}` })] : '–')));
    body.replaceChildren(
      h('div', { class: 'grid', style: 'grid-template-columns:1fr 1fr;gap:24px' },
        h('table', { class: 'kv' }, h('tbody', {},
          kv('Modèle', `${st.info.vendor} ${st.info.model}`), kv('Firmware', mono(st.info.firmware)),
          kv('MAC', mono(st.info.mac || '–')), kv('Hostname', c.hostname || '–'), kv('Uptime', fmtDuration(st.uptime_secs)))),
        h('table', { class: 'kv' }, h('tbody', {},
          kv('Adresse', mono(m.ip || '–')), kv('Passerelle', mono(m.gateway || '–')), kv('DHCP', m.dhcp ? 'oui' : 'non'),
          kv('DNS', mono((m.dns || []).join(', ') || '–')), kv('NTP', mono((m.ntp || []).join(', ') || '–')),
          kv('Hive', c.hive ? mono(c.hive.name) : '–'),
          kv('Agent cloud', c.cloud_management ? state_('neg', 'activé') : 'désactivé')))),
      h('h3', { text: 'Radios' }),
      h('table', {}, h('thead', {}, h('tr', {}, ['Bande', 'Interface', 'Canal', 'Configuré', 'Puissance', 'Bruit', 'Utilisation', 'Options'].map((t) => h('th', { text: t })))), h('tbody', {}, radios)),
      h('h3', { text: 'SSID' }),
      h('table', {}, h('thead', {}, h('tr', {}, ['Nom', 'Bandes', 'Sécurité'].map((t) => h('th', { text: t })))), h('tbody', {}, ssids)),
      h('h3', { text: `Voisins ${st.neighbors.length} · clients ${st.clients.length}` }),
      h('div', {}, st.neighbors.length ? st.neighbors.map((n) => h('div', { class: 'secondary' }, mono(n.mac), `  ${n.kind === 'hive-member' ? 'membre du hive' : 'point d’accès'}  `, mono(n.ip || ''))) : h('span', { class: 'muted', text: 'aucun' })));
  } catch (err) {
    body.replaceChildren(h('div', { class: 'notice neg flush', text: String(err) }));
  }
}

// ---------------------------------------------------------------------------
// Devices and groups
// ---------------------------------------------------------------------------

const parseTags = (txt) => Object.fromEntries(txt.split(/[,\s]+/).filter((x) => x.includes('=')).map((x) => x.split('=').map((y) => y.trim())));
const tagsText = (tags) => Object.entries(tags || {}).map(([k, v]) => `${k}=${v}`).join(', ');
const listText = (txt) => txt.split(',').map((x) => x.trim()).filter(Boolean);

function deviceForm(prefill = {}) {
  const f = {
    address: h('input', { type: 'text', placeholder: '192.168.1.251', value: prefill.address || '' }),
    name: h('input', { type: 'text', placeholder: 'hostname de la borne si vide', value: prefill.name || '' }),
    tags: h('input', { type: 'text', placeholder: 'site=maison, role=etage', value: prefill.tags || '' }),
    groups: h('input', { type: 'text', placeholder: 'etages', value: prefill.groups || '' }),
  };
  const body = h('div', {},
    h('label', { class: 'field' }, h('span', { text: 'Adresse IP' }), f.address),
    h('label', { class: 'field' }, h('span', { text: 'Nom' }), f.name),
    h('label', { class: 'field' }, h('span', { text: 'Tags' }), f.tags),
    h('label', { class: 'field' }, h('span', { text: 'Groupes explicites, en plus de ceux qui correspondent aux tags' }), f.groups));
  const value = () => ({ address: f.address.value, name: f.name.value || null, tags: parseTags(f.tags.value), groups: listText(f.groups.value) });
  return { body, value, f };
}

function addDeviceDialog(prefill) {
  const form = deviceForm(prefill);
  form.body.prepend(h('p', { text: 'Connexion SSH, détection du modèle et du firmware, choix du driver, puis la clé SSH de la borne est épinglée.' }));
  modal({
    title: 'Ajouter une borne',
    body: form.body,
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Connecter et ajouter', kind: 'primary', run: async (close, btn) => {
        try {
          const e = await busy(btn, () => invoke('device_add', { device: form.value() }));
          close();
          toast(`${e.name} ajoutée, ${e.detected.model} ${e.detected.firmware}`);
          if (state.view === 'devices') go('devices');
        } catch (err) { fail(err); }
      } },
    ],
  });
  setTimeout(() => form.f.address.focus(), 50);
}

async function viewDevices(el) {
  setHeader('Bornes', 'Inventaire, groupes et tags', h('button', { class: 'btn primary', onclick: () => addDeviceDialog() }, icon('plus'), 'Ajouter une borne'));
  const inv = await invoke('inventory_get').catch((err) => { fail(err); return null; });
  if (!inv) return;
  state.inventory = inv;

  const rows = inv.devices.map(({ entry: d, groups }) => h('tr', {},
    h('td', { style: 'font-weight:500', text: d.name }),
    h('td', {}, mono(d.address)),
    h('td', { text: d.detected ? `${d.detected.model} · ${d.detected.firmware}` : '–' }),
    h('td', {}, mono(d.driver || (d.detected ? d.detected.driver : '–')), d.driver ? null : h('span', { class: 'muted small', text: '  auto' })),
    h('td', {}, groups.length ? groups.map(tag) : '–'),
    h('td', {}, Object.keys(d.tags || {}).length ? Object.entries(d.tags).map(([k, v]) => tag(`${k}=${v}`)) : '–'),
    h('td', { title: d.host_key || '' }, mono(d.host_key ? `${d.host_key.slice(7, 19)}…` : '–')),
    h('td', { class: 'num' },
      h('button', { class: 'btn ghost', text: 'Détails', onclick: () => deviceDetails(d.name) }),
      h('button', { class: 'btn ghost', text: 'Modifier', onclick: () => editDevice(d) }),
      h('button', { class: 'btn ghost', title: 'Retirer de l’inventaire', 'aria-label': 'Retirer de l’inventaire', onclick: async () => {
        if (await confirmDialog('Retirer la borne', `Retirer ${d.name} de l’inventaire ? La borne elle-même n’est pas modifiée.`, 'Retirer', true)) {
          invoke('device_remove', { name: d.name }).then(() => { toast(`${d.name} retirée`); go('devices'); }).catch(fail);
        }
      } }, icon('trash')))));

  const groups = Object.entries(inv.groups).map(([name, g]) => h('tr', {},
    h('td', { style: 'font-weight:500', text: name }),
    h('td', {}, Object.keys(g.match || {}).length ? Object.entries(g.match).map(([k, v]) => tag(`${k}=${v}`)) : h('span', { class: 'muted', text: 'liste explicite' })),
    h('td', { class: 'num' }, mono(g.priority || 0)),
    h('td', { class: 'secondary', text: g.description || '' }),
    h('td', { class: 'num' },
      h('button', { class: 'btn ghost', text: 'Modifier', onclick: () => editGroup(name, g) }),
      h('button', { class: 'btn ghost', 'aria-label': 'Supprimer le groupe', onclick: async () => {
        if (await confirmDialog('Supprimer le groupe', `Supprimer le groupe ${name} ? Son fichier de configuration reste sur le disque.`, 'Supprimer', true)) {
          invoke('group_remove', { name }).then(() => go('devices')).catch(fail);
        }
      } }, icon('trash')))));

  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' },
      h('header', {}, h('h2', {}, 'Bornes ', h('span', { class: 'muted', text: inv.devices.length }))),
      h('div', { class: 'table-wrap' }, h('table', {},
        h('thead', {}, h('tr', {}, ['Nom', 'Adresse', 'Modèle', 'Driver', 'Groupes', 'Tags', 'Clé SSH', ''].map((t) => h('th', { text: t })))),
        h('tbody', {}, rows.length ? rows : h('tr', {}, h('td', { colspan: 8, class: 'empty', text: 'Aucune borne. Ajoutez-en une ou passez par la découverte réseau' })))))),
    h('div', { class: 'panel' },
      h('header', {}, h('h2', { text: 'Groupes' }), h('button', { class: 'btn', onclick: () => editGroup('', { match: {}, priority: 0 }) }, icon('plus'), 'Nouveau groupe')),
      h('div', { class: 'table-wrap' }, h('table', {},
        h('thead', {}, h('tr', {}, ['Nom', 'Critères', 'Priorité', 'Description', ''].map((t, i) => h('th', { class: i === 2 ? 'num' : '', text: t })))),
        h('tbody', {}, groups.length ? groups : h('tr', {}, h('td', { colspan: 5, class: 'empty', text: 'Aucun groupe' }))))),
      h('div', { class: 'body small muted', text: 'Une borne appartient à un groupe si elle le liste ou si ses tags correspondent à tous les critères. Quand deux groupes fixent la même valeur, la priorité la plus haute l’emporte.' }))));
}

function editDevice(d) {
  const tags = h('input', { type: 'text', value: tagsText(d.tags) });
  const groups = h('input', { type: 'text', value: (d.groups || []).join(', ') });
  modal({
    title: `Modifier ${d.name}`,
    body: h('div', {},
      h('label', { class: 'field' }, h('span', { text: 'Tags' }), tags),
      h('label', { class: 'field' }, h('span', { text: 'Groupes explicites' }), groups)),
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Enregistrer', kind: 'primary', run: (close) => invoke('device_update', { name: d.name, tags: parseTags(tags.value), groups: listText(groups.value) })
        .then(() => { close(); go('devices'); }).catch(fail) },
    ],
  });
}

function editGroup(name, g) {
  const n = h('input', { type: 'text', value: name, placeholder: 'etages' });
  if (name) n.disabled = true;
  const match = h('input', { type: 'text', value: tagsText(g.match), placeholder: 'role=etage' });
  const prio = h('input', { type: 'text', value: String(g.priority || 0) });
  const desc = h('input', { type: 'text', value: g.description || '' });
  modal({
    title: name ? `Groupe ${name}` : 'Nouveau groupe',
    body: h('div', {},
      h('label', { class: 'field' }, h('span', { text: 'Nom' }), n),
      h('label', { class: 'field' }, h('span', { text: 'Tags que la borne doit porter' }), match),
      h('label', { class: 'field' }, h('span', { text: 'Priorité' }), prio),
      h('label', { class: 'field' }, h('span', { text: 'Description' }), desc)),
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Enregistrer', kind: 'primary', run: (close) => invoke('group_save', {
        name: n.value, group: { match: parseTags(match.value), priority: parseInt(prio.value, 10) || 0, description: desc.value || null },
      }).then(() => { close(); go('devices'); }).catch(fail) },
    ],
  });
}

// ---------------------------------------------------------------------------
// Configuration layers
// ---------------------------------------------------------------------------

async function viewConfig(el, opts) {
  setHeader('Configuration', 'État voulu en couches : global, puis groupes, puis borne');
  const files = await invoke('config_list').catch((err) => { fail(err); return null; });
  if (!files) return;
  let current = opts.file || files[0];
  let dirty = false;
  const list = h('div', { class: 'filelist' });
  const editor = h('textarea', { class: 'editor', spellcheck: 'false', 'aria-label': 'Contenu YAML' });
  const title = h('h2', { class: 'mono' });
  const status = h('span', { class: 'muted small' });
  const effectiveBtn = h('button', { class: 'btn', text: 'Config effective' });
  const saveBtn = h('button', { class: 'btn primary', text: 'Enregistrer' });

  editor.addEventListener('input', () => { dirty = true; status.textContent = 'modifié'; });
  editor.addEventListener('keydown', (ev) => {
    if (ev.key === 'Tab') { ev.preventDefault(); editor.setRangeText('  ', editor.selectionStart, editor.selectionEnd, 'end'); }
    if ((ev.ctrlKey || ev.metaKey) && ev.key === 's') { ev.preventDefault(); saveBtn.click(); }
  });

  const label = (f) => (f.layer === 'global' ? 'global.yaml' : `${f.layer === 'group' ? 'groups' : 'devices'}/${f.name}.yaml`);
  const renderList = () => {
    const section = (t, layer) => {
      const items = files.filter((f) => f.layer === layer);
      if (!items.length) return [];
      return [h('div', { class: 'group-title', text: t }), ...items.map((f) => h('button', {
        'aria-current': f === current ? 'true' : 'false',
        onclick: async () => {
          if (dirty && !(await confirmDialog('Modifications non enregistrées', 'Abandonner les modifications en cours ?', 'Abandonner', true))) return;
          current = f; load();
        },
      }, h('span', { text: f.name }), f.exists ? null : h('span', { class: 'muted small', text: 'vide' })))];
    };
    list.replaceChildren(...section('Global', 'global'), ...section('Groupes', 'group'), ...section('Bornes', 'device'));
  };
  const load = async () => {
    renderList();
    title.textContent = label(current);
    effectiveBtn.style.display = current.layer === 'device' ? '' : 'none';
    editor.value = await invoke('config_read', { layer: current.layer, name: current.name }).catch((err) => { fail(err); return ''; });
    dirty = false;
    status.textContent = current.exists ? '' : 'absent, créé à l’enregistrement';
  };
  saveBtn.onclick = () => busy(saveBtn, async () => {
    try {
      const broken = await invoke('config_write', { layer: current.layer, name: current.name, text: editor.value });
      current.exists = true; dirty = false; status.textContent = 'enregistré';
      renderList();
      if (broken.length) toast(`Enregistré, mais la fusion échoue pour ${broken.join(' ; ')}`, 'neg');
      else toast(`${label(current)} enregistré`);
    } catch (err) { fail(err); }
  });
  effectiveBtn.onclick = async () => {
    try {
      const yaml = await invoke('config_effective', { device: current.name });
      modal({ title: `Config effective de ${current.name}`, wide: true, body: h('div', {},
        h('p', { text: 'Résultat de la fusion global, groupes et borne. Les secrets restent des références.' }),
        h('pre', { class: 'out', style: 'border-radius:8px', text: yaml })) });
    } catch (err) { fail(err); }
  };

  el.append(h('div', { class: 'grid two' },
    h('div', { class: 'panel' }, list),
    h('div', { class: 'stack' },
      h('div', { class: 'panel' },
        h('header', {}, h('div', { class: 'row' }, title, status), h('div', { class: 'actions' }, effectiveBtn, saveBtn)),
        editor),
      h('div', { class: 'small secondary' },
        'Les maps sont fusionnées clé par clé, les autres valeurs remplacent la valeur héritée, ', h('code', { text: 'null' }),
        ' supprime une valeur héritée. Secrets : ', h('code', { text: '{ keyring: nom }' }), ' ou ', h('code', { text: '{ env: VAR }' }), ', jamais en clair. ',
        h('code', { text: 'Ctrl+S' }), ' enregistre.'))));
  load();
}

// ---------------------------------------------------------------------------
// Plan and apply
// ---------------------------------------------------------------------------

const PHASES = { system: 'système', security: 'sécurité', ssid: 'ssid', radio: 'radio', hive: 'hive', cleanup: 'nettoyage', routing: 'routage', management: 'management' };

function stepView(st, i) {
  const effect = st.effect.kind === 'drops-session' ? `coupe la session, reconnexion sur ${st.effect.new_address}`
    : st.effect.kind === 'clients-disconnect' ? 'déconnecte les clients'
      : st.effect.kind === 'requires-reboot' ? 'demande un redémarrage' : null;
  return h('li', { class: 'step' },
    h('div', { class: 'step-head' },
      h('span', { class: 'step-num', text: String(i + 1).padStart(2, '0') }),
      h('span', { class: 'step-phase', text: PHASES[st.phase] || st.phase }),
      h('span', { class: 'step-summary', text: st.summary }),
      effect ? h('span', { class: 'warn small', text: effect }) : null),
    st.changes.length ? h('ul', { class: 'changes' }, st.changes.map((c) => h('li', { text: c }))) : null,
    h('pre', { class: 'cmds' }, st.commands.map((c) => h('div', { class: c.detached ? 'detached' : '', text: c.text + (c.detached ? '    # envoyée sans attendre le prompt' : '') }))));
}

function planPanel(r) {
  const p = r.plan;
  const head = h('header', {}, h('h2', { text: r.device }),
    r.error ? state_('neg', 'erreur')
      : p.steps.length ? state_('warn', `${p.steps.length} étape${p.steps.length > 1 ? 's' : ''}`) : state_('pos', 'à jour'));
  if (r.error) return h('div', { class: 'panel' }, head, h('div', { class: 'notice neg', text: r.error }));
  return h('div', { class: 'panel' }, head,
    p.unsupported.length ? h('div', { class: 'notice neg' }, h('div', {},
      h('div', { text: 'Non supporté par cette borne, donc non appliqué' }),
      p.unsupported.map((u) => h('div', { class: 'secondary' }, h('code', { text: u.path }), `  ${u.reason}`)))) : null,
    p.steps.length ? h('ol', { class: 'steps' }, p.steps.map(stepView)) : h('div', { class: 'empty', text: 'La borne correspond déjà à la configuration' }),
    p.warnings.map((w) => h('div', { class: 'notice warn', text: w })));
}

async function viewApply(el, opts) {
  setHeader('Appliquer', 'Calculer ce qui changerait, le relire, puis l’appliquer');
  const target = await targetSelect(opts.target);
  const force = h('input', { type: 'checkbox' });
  const runBtn = h('button', { class: 'btn primary', text: 'Calculer le plan' });
  const out = h('div', { class: 'stack' });
  let token = null;

  const compute = () => busy(runBtn, async () => {
    if (token) invoke('plan_discard', { token }).catch(() => {});
    out.replaceChildren(h('div', { class: 'panel empty', text: 'Lecture des bornes et calcul du plan' }));
    try {
      const run = await invoke('plan_run', { target: target.value, forceSecrets: force.checked });
      token = run.token;
      const pending = run.results.filter((r) => r.plan && r.plan.steps.length);
      const steps = pending.reduce((n, r) => n + r.plan.steps.length, 0);
      const unsupported = run.results.some((r) => r.plan && r.plan.unsupported.length);
      const bar = h('div', { class: 'panel' }, h('div', { class: 'body row', style: 'justify-content:space-between' },
        h('div', { text: pending.length ? `${steps} étape${steps > 1 ? 's' : ''} sur ${pending.length} borne${pending.length > 1 ? 's' : ''}` : 'Toutes les bornes sont à jour' }),
        pending.length ? h('button', { class: 'btn primary', text: 'Appliquer', onclick: () => applyDialog(run, unsupported, force.checked, out) }) : null));
      out.replaceChildren(bar, ...run.results.map(planPanel));
    } catch (err) { out.replaceChildren(h('div', { class: 'notice neg flush', text: String(err) })); }
  });
  runBtn.onclick = compute;

  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' }, h('div', { class: 'body toolbar' },
      h('span', { class: 'secondary', text: 'Cible' }), target,
      h('label', { class: 'check' }, force, 'Pousser les passphrases que la borne masque'), runBtn)),
    out));
  if (opts.autorun) compute();
}

function applyDialog(run, unsupported, forceSecrets, out) {
  const commit = h('input', { type: 'checkbox', checked: true });
  const one = h('input', { type: 'checkbox', checked: true });
  const allow = h('input', { type: 'checkbox' });
  const pending = run.results.filter((r) => r.plan && r.plan.steps.length);
  const drops = pending.filter((r) => r.plan.steps.some((st) => st.effect.kind === 'drops-session'));
  const clients = pending.filter((r) => r.plan.steps.some((st) => st.effect.kind === 'clients-disconnect'));
  modal({
    title: 'Appliquer les changements',
    body: h('div', {},
      h('p', { text: `Bornes concernées : ${pending.map((r) => r.device).join(', ')}` }),
      clients.length ? h('div', { class: 'notice warn flush', style: 'margin-bottom:8px' }, `Les clients Wi-Fi de ${clients.map((r) => r.device).join(', ')} seront déconnectés un instant`) : null,
      drops.length ? h('div', { class: 'notice warn flush', style: 'margin-bottom:8px' }, `Nouvelle adresse de management pour ${drops.map((r) => r.device).join(', ')} : reconnexion, vérification, puis sauvegarde. Si la borne ne répond plus, rien n’est sauvegardé et un redémarrage la remet en l’état`) : null,
      h('div', { style: 'display:flex;flex-direction:column;gap:12px;margin-top:16px' },
        h('label', { class: 'check' }, commit, 'Sauvegarder à la fin (save config), sinon tout est perdu au prochain redémarrage'),
        h('label', { class: 'check' }, one, 'Une borne à la fois'),
        unsupported ? h('label', { class: 'check' }, allow, 'Appliquer malgré les réglages non supportés') : null)),
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Appliquer', kind: 'primary', run: async (close, btn) => {
        try {
          const results = await busy(btn, () => invoke('plan_apply', { request: {
            token: run.token, no_commit: !commit.checked, parallel: one.checked ? 1 : 4, allow_unsupported: allow.checked, force_secrets: forceSecrets,
          } }));
          close();
          out.replaceChildren(...results.map(applyResultPanel));
          const ok = results.every((r) => r.success);
          toast(ok ? 'Changements appliqués et vérifiés' : 'Échec sur au moins une borne', ok ? 'pos' : 'neg');
        } catch (err) { fail(err); }
      } },
    ],
  });
}

const OUTCOME = {
  committed: ['pos', 'appliqué, vérifié, sauvegardé'],
  'applied-not-committed': ['warn', 'appliqué et vérifié, non sauvegardé'],
  'rolled-back': ['neg', 'annulé'],
  unreachable: ['neg', 'injoignable après la coupure'],
  'commit-failed': ['neg', 'sauvegarde échouée'],
};
const STEP = { verified: ['pos', 'vérifié'], failed: ['neg', 'échec'], 'rolled-back': ['warn', 'annulé'], 'rollback-failed': ['neg', 'rollback impossible'], 'not-run': ['', 'non exécuté'] };

function applyResultPanel(r) {
  const o = r.report.outcome;
  const [cls, label] = OUTCOME[o.kind] || ['', o.kind];
  const reason = o.detail && o.detail.reason;
  return h('div', { class: 'panel' },
    h('header', {}, h('h2', { text: r.device }), state_(cls, label)),
    reason ? h('div', { class: `notice ${cls}`, text: reason }) : null,
    o.detail && o.detail.needs_discard ? h('div', { class: 'notice warn', text: 'Une étape ne se défait que par un redémarrage sans sauvegarde : la configuration en cours diffère de la configuration sauvegardée' }) : null,
    h('ul', { class: 'steps' }, r.report.steps.map(([id, st]) => {
      const [c, l] = STEP[st.status] || ['', st.status];
      return h('li', { class: 'step' }, h('div', { class: 'step-head' }, h('span', { style: 'width:140px' }, state_(c, l)), mono(id)),
        st.detail ? h('div', { class: 'secondary small', style: 'margin:4px 0 0 152px', text: st.detail }) : null);
    })),
    h('div', { class: 'body small muted' }, 'Adresse finale ', mono(r.report.address)));
}

// ---------------------------------------------------------------------------
// Channels
// ---------------------------------------------------------------------------

const CH5 = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165];
const CH24 = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];

/** Frequency span (in channel numbers) of a channel. 2.4 GHz uses the 22 MHz footprint. */
function span(band, c) {
  let subs = subchannels(band, c.number, c.width);
  if (band === '2.4ghz') subs = [Math.min(...subs) - 2, Math.max(...subs) + 2];
  return [Math.min(...subs), Math.max(...subs)];
}

function spectrum(band, rows) {
  const chans = band === '5ghz' ? CH5 : CH24;
  const cell = band === '5ghz' ? 32 : 56, left = 128, lane = 28, gap = 8, top = 24;
  const width = left + chans.length * cell, height = top + rows.length * (lane + gap);
  const svg = s('svg', { class: 'spectrum', viewBox: `0 0 ${width} ${height}` });
  if (band === '5ghz') {
    const a = chans.indexOf(52), b = chans.indexOf(144);
    svg.append(s('rect', { class: 'dfs', x: left + a * cell, y: top - 6, width: (b - a + 1) * cell, height: height - top + 6, rx: 4 }));
    svg.append(s('text', { x: left + ((a + b + 1) / 2) * cell, y: height - 2, 'text-anchor': 'middle', text: 'DFS' }));
  }
  chans.forEach((c, i) => svg.append(s('text', { x: left + i * cell + cell / 2, y: 12, 'text-anchor': 'middle', text: c })));
  const spans = rows.map((r) => (r.channel ? span(band, r.channel) : null));
  rows.forEach((r, j) => {
    const y = top + j * (lane + gap);
    svg.append(s('text', { class: 'name', x: 0, y: y + 18, text: r.name }));
    svg.append(s('rect', { class: 'lane', x: left, y, width: chans.length * cell, height: lane, rx: 6 }));
    if (!r.channel) return;
    const [lo, hi] = spans[j];
    const clash = spans.some((o, k) => k !== j && o && o[0] <= hi && lo <= o[1]);
    const i0 = Math.max(0, chans.findIndex((x) => x >= Math.max(lo, chans[0])));
    let i1 = chans.findLastIndex((x) => x <= Math.min(hi, chans[chans.length - 1]));
    if (i1 < i0) i1 = i0;
    svg.append(s('g', { class: `blk${clash ? ' clash' : ''}` },
      s('rect', { x: left + i0 * cell + 2, y: y + 2, width: (i1 - i0 + 1) * cell - 4, height: lane - 4, rx: 4 }),
      s('text', { x: left + ((i0 + i1 + 1) / 2) * cell, y: y + 18, 'text-anchor': 'middle', text: chan(r.channel) })));
  });
  return svg;
}

function spectrumPanel(title, rows24, rows5) {
  return h('div', { class: 'panel' },
    h('header', {}, h('h2', { text: title }), h('span', { class: 'muted small', text: 'bordure rouge : chevauche une autre borne' })),
    h('div', { class: 'body' },
      h('div', { class: 'secondary small', style: 'margin-bottom:8px', text: '5 GHz' }), spectrum('5ghz', rows5),
      h('div', { class: 'secondary small', style: 'margin:24px 0 8px', text: '2,4 GHz' }), spectrum('2.4ghz', rows24)));
}

async function viewChannels(el) {
  setHeader('Canaux', 'Plan sans chevauchement, calculé à partir des capacités de chaque borne');
  const dfs = h('input', { type: 'checkbox' });
  const radar = h('input', { type: 'checkbox' });
  const width = h('select', {}, [20, 40, 80].map((w) => h('option', { value: w, text: `${w} MHz` })));
  width.value = '80';
  const runBtn = h('button', { class: 'btn primary', text: 'Proposer un plan' });
  const out = h('div', { class: 'stack' });
  const req = () => ({ target: 'all', dfs: dfs.checked, weather_radar: radar.checked, width: parseInt(width.value, 10) });
  const cur = (state.dash ? state.dash.devices : []).map((d) => ({
    name: d.name,
    b24: d.metrics && (d.metrics.radios.find((r) => r.band === '2.4ghz') || {}).channel,
    b5: d.metrics && (d.metrics.radios.find((r) => r.band === '5ghz') || {}).channel,
  }));
  const currentPanel = () => spectrumPanel('Occupation actuelle', cur.map((c) => ({ name: c.name, channel: c.b24 })), cur.map((c) => ({ name: c.name, channel: c.b5 })));

  runBtn.onclick = () => busy(runBtn, async () => {
    try {
      const plan = await invoke('channels_plan', { request: req() });
      const byName = Object.fromEntries(cur.map((c) => [c.name, c]));
      const writeBtn = h('button', { class: 'btn primary', text: 'Écrire dans la configuration' });
      writeBtn.onclick = () => busy(writeBtn, async () => {
        try {
          const files = await invoke('channels_write', { request: req() });
          toast(`${files.length} fichier(s) mis à jour, à envoyer aux bornes depuis Appliquer`);
        } catch (err) { fail(err); }
      });
      const same = (a, b) => a && b && a.number === b.number && a.width === b.width;
      const cell = (now, next) => h('td', {}, mono(chan(now)), same(now, next) ? null : [h('span', { class: 'muted', text: '  →  ' }), h('span', { class: 'mono', style: 'font-weight:500', text: chan(next) })]);
      out.replaceChildren(
        h('div', { class: 'panel' },
          h('header', {}, h('h2', { text: 'Plan proposé' }), h('div', { class: 'actions' }, h('button', { class: 'btn', text: 'Ouvrir Appliquer', onclick: () => go('apply', { autorun: true }) }), writeBtn)),
          h('table', {}, h('thead', {}, h('tr', {}, ['Borne', '2,4 GHz', '5 GHz', 'Remarques'].map((t) => h('th', { text: t })))),
            h('tbody', {}, plan.map((a) => h('tr', {},
              h('td', { style: 'font-weight:500', text: a.name }),
              cell(byName[a.name] && byName[a.name].b24, a.ghz2_4),
              cell(byName[a.name] && byName[a.name].b5, a.ghz5),
              h('td', { class: 'secondary small', text: a.notes.join(' ; ') || '–' })))))),
        spectrumPanel('Spectre proposé', plan.map((a) => ({ name: a.name, channel: a.ghz2_4 })), plan.map((a) => ({ name: a.name, channel: a.ghz5 }))),
        currentPanel());
    } catch (err) { fail(err); }
  });

  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' }, h('div', { class: 'body toolbar' },
      h('label', { class: 'check' }, dfs, 'Autoriser le DFS'),
      h('label', { class: 'check' }, radar, 'Autoriser 120 à 128 (radar météo)'),
      h('span', { class: 'secondary', text: 'Largeur 5 GHz' }), width, runBtn)),
    out));
  out.append(currentPanel());
}

// ---------------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------------

function diffView(text) {
  return h('div', { class: 'diff' }, text.split('\n').map((l) => h('div', {
    class: l.startsWith('@@') ? 'hunk' : l.startsWith('+') && !l.startsWith('+++') ? 'add' : l.startsWith('-') && !l.startsWith('---') ? 'del' : '',
    text: l || ' ',
  })));
}

async function viewBackups(el) {
  const saveBtn = h('button', { class: 'btn primary', text: 'Sauvegarder maintenant' });
  setHeader('Sauvegardes', 'Copies horodatées du running-config, comparaison entre deux versions', saveBtn);
  const list = h('div', { class: 'filelist' });
  const viewer = h('div', { class: 'panel' }, h('div', { class: 'empty', text: 'Choisissez une sauvegarde, ou cochez-en deux pour les comparer' }));
  const picked = new Set();
  const compareBtn = h('button', { class: 'btn', text: 'Comparer', disabled: true });

  const load = async () => {
    const all = await invoke('backups_list').catch((err) => { fail(err); return {}; });
    picked.clear();
    compareBtn.disabled = true;
    const items = [];
    for (const [dev, files] of Object.entries(all)) {
      items.push(h('div', { class: 'group-title', text: dev }));
      if (!files.length) items.push(h('div', { class: 'muted small', style: 'padding:4px 8px', text: 'aucune' }));
      for (const f of files) {
        const cb = h('input', { type: 'checkbox', 'aria-label': `Comparer ${f.name}`, onclick: (ev) => {
          ev.stopPropagation();
          if (cb.checked) picked.add(f.path); else picked.delete(f.path);
          compareBtn.disabled = picked.size !== 2;
        } });
        items.push(h('button', { onclick: async (ev) => {
          list.querySelectorAll('button').forEach((b) => b.setAttribute('aria-current', 'false'));
          ev.currentTarget.setAttribute('aria-current', 'true');
          const text = await invoke('backup_read', { path: f.path }).catch((err) => { fail(err); return null; });
          if (text === null) return;
          viewer.replaceChildren(h('header', {}, h('h2', {}, `${dev} `, mono(f.name))), h('pre', { class: 'out', text }));
        } }, mono(f.name), cb));
      }
    }
    list.replaceChildren(...items);
  };
  compareBtn.onclick = async () => {
    const [a, b] = [...picked].sort();
    try {
      const d = await invoke('backup_diff', { old: a, new: b });
      viewer.replaceChildren(h('header', {}, h('h2', { text: 'Différences' })), d.trim() ? diffView(d) : h('div', { class: 'empty', text: 'Fichiers identiques' }));
    } catch (err) { fail(err); }
  };
  saveBtn.onclick = () => busy(saveBtn, async () => {
    try {
      const res = await invoke('backup_save', { target: 'all' });
      res.forEach((r) => toast(r.ok ? `${r.device} sauvegardée` : `${r.device} : ${r.output}`, r.ok ? 'pos' : 'neg'));
      load();
    } catch (err) { fail(err); }
  });

  el.append(h('div', { class: 'grid two' },
    h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Fichiers' }), compareBtn), list),
    viewer));
  load();
}

// ---------------------------------------------------------------------------
// Discovery and adoption
// ---------------------------------------------------------------------------

async function viewDiscover(el) {
  setHeader('Découverte', 'Bornes présentes sur le réseau local, y compris en configuration usine');
  const first = state.inventory && state.inventory.devices[0];
  const guess = first ? first.entry.address.replace(/\.\d+$/, '.0/24') : '192.168.1.0/24';
  const subnet = h('input', { type: 'text', value: guess, style: 'width:180px', class: 'mono' });
  const factory = h('input', { type: 'checkbox' });
  const runBtn = h('button', { class: 'btn primary', text: 'Scanner' });
  const out = h('div', {});
  runBtn.onclick = () => busy(runBtn, async () => {
    out.replaceChildren(h('div', { class: 'panel empty', text: 'Scan du port 22' }));
    try {
      const found = await invoke('discover_run', { subnet: subnet.value, tryFactory: factory.checked });
      out.replaceChildren(h('div', { class: 'panel' },
        h('header', {}, h('h2', {}, 'Hôtes SSH ', h('span', { class: 'muted', text: found.length }))),
        h('table', {},
          h('thead', {}, h('tr', {}, ['Adresse', 'MAC', 'Driver', 'Inventaire', 'Config usine', ''].map((t) => h('th', { text: t })))),
          h('tbody', {}, found.length ? found.map((f) => h('tr', {},
            h('td', {}, mono(f.ip)),
            h('td', {}, mono(f.mac || '–')),
            h('td', {}, f.vendor_driver ? mono(f.vendor_driver) : h('span', { class: 'muted', text: 'inconnu' })),
            h('td', {}, f.in_inventory ? state_('pos', f.in_inventory) : '–'),
            h('td', {}, f.factory ? state_('warn', 'oui') : h('span', { class: 'muted', text: factory.checked ? 'non' : 'non testé' })),
            h('td', { class: 'num' },
              f.factory ? h('button', { class: 'btn primary', text: 'Adopter', onclick: () => adoptDialog(f.ip) })
                : !f.in_inventory && f.vendor_driver ? h('button', { class: 'btn', text: 'Ajouter', onclick: () => addDeviceDialog({ address: f.ip }) }) : null)))
            : h('tr', {}, h('td', { colspan: 6, class: 'empty', text: 'Aucun hôte SSH trouvé' }))))));
    } catch (err) { out.replaceChildren(h('div', { class: 'notice neg flush', text: String(err) })); }
  });
  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' }, h('div', { class: 'body toolbar' },
      h('span', { class: 'secondary', text: 'Sous-réseau' }), subnet,
      h('label', { class: 'check' }, factory, 'Essayer les identifiants usine sur les hôtes inconnus'), runBtn)),
    out));
}

function adoptDialog(ip) {
  const form = deviceForm({ address: ip });
  form.f.address.disabled = true;
  const force = h('input', { type: 'checkbox' });
  form.body.prepend(h('p', { text: 'Le mot de passe admin usine est remplacé par celui de l’inventaire, vérifié par une seconde connexion, puis seulement sauvegardé. La borne rejoint ensuite l’inventaire et son plan de configuration s’affiche pour confirmation.' }));
  form.body.append(h('label', { class: 'check' }, force, 'Adopter même si la borne ne semble pas en configuration usine'));
  modal({
    title: `Adopter ${ip}`,
    body: form.body,
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Adopter', kind: 'primary', run: async (close, btn) => {
        const v = form.value();
        if (!v.name) { toast('Donnez un nom à la borne', 'neg'); return; }
        try {
          const info = await busy(btn, () => invoke('adopt_run', { device: v, force: force.checked }));
          close();
          toast(`${v.name} adoptée, ${info.model} ${info.firmware}`);
          go('apply', { target: `device:${v.name}`, autorun: true });
        } catch (err) { fail(err); }
      } },
    ],
  });
}

// ---------------------------------------------------------------------------
// Console
// ---------------------------------------------------------------------------

async function viewConsole(el) {
  setHeader('Console', 'Commande CLI brute, envoyée en parallèle aux bornes ciblées');
  const target = await targetSelect();
  const cmd = h('input', { type: 'text', placeholder: 'show station', class: 'mono', style: 'flex:1;min-width:280px' });
  const runBtn = h('button', { class: 'btn primary', text: 'Exécuter' });
  const out = h('div', { class: 'stack' });
  const run = () => busy(runBtn, async () => {
    if (!cmd.value.trim()) return;
    try {
      const res = await invoke('exec_run', { target: target.value, command: cmd.value });
      out.replaceChildren(...res.map((r) => h('div', { class: 'panel' },
        h('header', {}, h('h2', { text: r.device }), r.ok ? null : state_('neg', 'erreur')),
        h('pre', { class: 'out', text: r.output || '(aucune sortie)' }))));
    } catch (err) { fail(err); }
  });
  runBtn.onclick = run;
  cmd.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') run(); });
  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' }, h('div', { class: 'body toolbar' }, target, cmd, runBtn)),
    h('div', { class: 'small secondary', text: 'Les commandes sont appliquées à chaud telles quelles. Rien n’est sauvegardé sans « save config ».' }),
    out));
  cmd.focus();
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

async function viewSettings(el) {
  setHeader('Réglages', 'Dossier de travail, collecte et secrets');
  await loadWorkspace().catch(fail);
  const ws = state.workspace || { dir: '', drivers: [] };
  const dir = h('input', { type: 'text', value: ws.dir, class: 'mono', style: 'flex:1;min-width:320px' });
  const interval = h('input', { type: 'text', value: String(state.dash ? state.dash.interval : 10), class: 'mono', style: 'width:80px' });
  const secretsBody = h('tbody', {});

  const loadSecrets = async () => {
    const list = await invoke('secrets_status').catch((err) => { fail(err); return []; });
    secretsBody.replaceChildren(...list.map((sct) => h('tr', {},
      h('td', {}, mono(sct.reference)),
      h('td', { class: 'secondary', text: sct.used_by.join(', ') }),
      h('td', {}, sct.present ? state_('pos', 'présent') : state_('neg', 'manquant')),
      h('td', { class: 'num' }, sct.kind === 'keyring'
        ? h('button', { class: 'btn', text: sct.present ? 'Remplacer' : 'Définir', onclick: () => secretDialog(sct.name, loadSecrets) })
        : h('span', { class: 'muted small', text: 'variable d’environnement' })))));
  };

  el.append(h('div', { class: 'stack' },
    h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Dossier de travail' })),
      h('div', { class: 'body' },
        h('div', { class: 'row' }, dir, h('button', { class: 'btn primary', text: 'Utiliser ce dossier', onclick: () => invoke('workspace_set', { dir: dir.value })
          .then(async () => { await loadWorkspace(); toast('Dossier de travail changé'); poll(); }).catch(fail) })),
        h('div', { class: 'small secondary', style: 'margin-top:12px', text: 'Contient inventory.yaml, config/ et backups/, comme la CLI hivectl : les deux outils partagent les mêmes fichiers.' }),
        h('div', { class: 'small secondary', style: 'margin-top:4px' }, 'Drivers compilés  ', ws.drivers.map(tag)))),
    h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Collecte' })),
      h('div', { class: 'body row' }, h('span', { class: 'secondary', text: 'Intervalle en secondes' }), interval,
        h('button', { class: 'btn', text: 'Appliquer', onclick: () => invoke('monitor_restart', { interval: parseInt(interval.value, 10) || 10 })
          .then(() => toast('Collecte relancée')).catch(fail) }))),
    h('div', { class: 'panel' }, h('header', {}, h('h2', { text: 'Secrets' }), h('span', { class: 'muted small', text: 'trousseau Windows' })),
      h('table', {}, h('thead', {}, h('tr', {}, ['Référence', 'Utilisé par', 'État', ''].map((t) => h('th', { text: t })))), secretsBody),
      h('div', { class: 'body small secondary', text: 'Les fichiers de configuration ne contiennent que des références, jamais les valeurs.' }))));
  loadSecrets();
}

function secretDialog(name, after) {
  const v1 = h('input', { type: 'password', autocomplete: 'new-password' });
  const v2 = h('input', { type: 'password', autocomplete: 'new-password' });
  modal({
    title: `Secret ${name}`,
    body: h('div', {},
      h('label', { class: 'field' }, h('span', { text: 'Valeur' }), v1),
      h('label', { class: 'field' }, h('span', { text: 'Confirmation' }), v2)),
    actions: [
      { label: 'Annuler', run: (close) => close() },
      { label: 'Enregistrer', kind: 'primary', run: (close) => {
        if (v1.value !== v2.value) { toast('Les deux valeurs diffèrent', 'neg'); return; }
        invoke('secret_set', { name, value: v1.value }).then(() => { close(); toast(`Secret ${name} enregistré`); after(); }).catch(fail);
      } },
    ],
  });
  setTimeout(() => v1.focus(), 50);
}

// ---------------------------------------------------------------------------

const VIEWS = {
  dashboard: viewDashboard,
  devices: viewDevices,
  config: viewConfig,
  apply: viewApply,
  channels: viewChannels,
  backups: viewBackups,
  discover: viewDiscover,
  console: viewConsole,
  settings: viewSettings,
};

window.addEventListener('resize', () => { if (state.view === 'dashboard') updateDashboard(); });
window.addEventListener('DOMContentLoaded', async () => {
  renderNav();
  await loadWorkspace().catch(fail);
  invoke('inventory_get').then((inv) => { state.inventory = inv; }).catch(() => {});
  go('dashboard');
  poll();
  setInterval(poll, 3000);
});
