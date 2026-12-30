'use strict';
const $ = id => document.getElementById(id);
const TOKEN = document.querySelector('meta[name=token]').content;
const ROW = 36;

const state = { groups: {}, dats: {}, settings: {}, dataDir: '', current: '' };
const lists = new Map();     // nom du groupe → liste lue
let list = null;             // liste affichée
let view = [];               // entrées visibles après filtres
let cursor = 0, anchor = null, reading = null, queue = null, wasBusy = false;

// ── Outils ────────────────────────────────────────────────────────────────
async function api(method, path, body, signal) {
  let res;
  try {
    res = await fetch('/api/' + path, { method, signal, headers: { 'X-Token': TOKEN }, body: body && JSON.stringify(body) });
  } catch (e) {
    if (e.name === 'AbortError') throw e;
    throw new Error("Tiroir s'est arrêté. Relancez l'application.");
  }
  const data = await res.json().catch(() => ({ error: "Tiroir a redémarré. Rechargez la fenêtre." }));
  if (!res.ok) throw new Error(data.error);
  return data;
}
function el(tag, props = {}, ...kids) {
  const n = Object.assign(document.createElement(tag), props);
  n.append(...kids);
  return n;
}
const num = n => n.toLocaleString('fr-FR');
const plural = (n, one, many = one + 's') => `${num(n)} ${n > 1 ? many : one}`;
function bytes(n) {
  if (!n) return '';
  const u = ['o', 'Ko', 'Mo', 'Go', 'To'];
  let i = 0;
  while (n >= 1000 && i < 4) { n /= 1024; i++; }
  return n.toLocaleString('fr-FR', { maximumFractionDigits: i < 2 ? 0 : 1 }) + ' ' + u[i];
}
function duration(s) {
  if (s < 60) return 'moins d’une minute';
  if (s < 3600) return Math.round(s / 60) + ' min';
  return Math.floor(s / 3600) + ' h ' + String(Math.round(s % 3600 / 60)).padStart(2, '0');
}
let toastTimer;
function toast(msg) {
  $('toast').textContent = msg; $('toast').hidden = false;
  clearTimeout(toastTimer); toastTimer = setTimeout(() => $('toast').hidden = true, 5000);
}
const attempt = fn => async (...a) => { try { await fn(...a); } catch (e) { if (e.name !== 'AbortError') toast(e.message); } };
const lines = s => (s || '').split('\n').map(x => x.trim()).filter(Boolean);
const saveSettings = async patch => { state.settings = await api('PUT', 'settings', patch); };

// ── Groupes ───────────────────────────────────────────────────────────────
function applyState(s) { Object.assign(state, s); renderGroups(); }
function renderGroups() {
  const names = Object.keys(state.groups).sort((a, b) => a.localeCompare(b, 'fr', { numeric: true }));
  $('groups').replaceChildren(...names.map(n => {
    const l = lists.get(n);
    const b = el('button', { onclick: () => select(n) }, el('span', { textContent: n }),
      el('span', { className: 'n', textContent: l ? num(l.entries.length) : '' }));
    if (n === state.current) b.setAttribute('aria-current', 'true');
    return b;
  }));
}
function select(name) {
  state.current = name;
  list = lists.get(name) || null;
  if (name && state.settings.group !== name) saveSettings({ group: name }).catch(() => {});
  renderGroups(); renderPage();
}

// ── Lecture des sources ───────────────────────────────────────────────────
async function scan() {
  if (reading) return;
  const name = state.current;
  const ctl = new AbortController();
  reading = { name, ctl, done: 0, total: lines(state.groups[name]).length };
  renderPage();
  try {
    const r = await api('POST', 'scan', { lines: state.groups[name] }, ctl.signal);
    const old = lists.get(name);
    const kept = new Set(old ? [...old.checked].map(i => old.entries[i].name) : []);
    const l = { ...r, checked: new Set(r.entries.filter(e => kept.has(e.name)).map(e => e.id)), best: new Set(), dat: null, datName: '', present: new Set() };
    [l.best, l.present] = (await Promise.all([api('POST', 'best', { scan: l.scan }), api('POST', 'present', { scan: l.scan })])).map(x => new Set(x));
    lists.set(name, l);
    if (state.current === name) list = l;
  } catch (e) {
    if (e.name !== 'AbortError') toast(e.message);
  } finally {
    reading = null; renderGroups(); renderPage();
  }
}
async function refreshPresent() {
  for (const l of lists.values()) l.present = new Set(await api('POST', 'present', { scan: l.scan }));
  renderRows(); renderFooter();
}

// ── Page ──────────────────────────────────────────────────────────────────
function renderPage() {
  const name = state.current, n = lines(state.groups[name]).length;
  const busy = reading && reading.name === name;
  $('title').textContent = name || 'Bienvenue';
  $('subtitle').textContent = !name ? '' : list ? `${plural(list.entries.length, 'fichier')} dans ${plural(n, 'source')}` : plural(n, 'source');
  $('edit-group').hidden = !name;
  $('rescan').hidden = !list || busy;
  const show = list && !busy && list.entries.length > 0;
  $('filters').hidden = $('table').hidden = !show;
  renderProblems(busy);
  if (show) { fillSelects(); applyFilters(true); } else { renderEmpty(name, n, busy); renderFooter(); }
}
function renderEmpty(name, n, busy) {
  const box = $('empty'); box.hidden = false;
  const block = (t, p, ...b) => box.replaceChildren(...[t && el('strong', { textContent: t }), p && el('p', { textContent: p }), ...b].filter(Boolean));
  if (busy) {
    block('Lecture des sources', `${reading.done} sur ${reading.total}`, el('progress', { max: reading.total, value: reading.done }),
      el('button', { textContent: 'Annuler', onclick: () => reading.ctl.abort() }));
  } else if (!name) {
    block('Créez votre premier groupe', 'Un groupe réunit les adresses et les dossiers d’une même console.',
      el('button', { className: 'primary', textContent: 'Nouveau groupe', onclick: () => editGroup(false, '') }));
  } else if (list) {
    block('Aucun jeu trouvé', 'Les sources ont répondu, ou échoué, sans donner de fichier utilisable.');
  } else {
    const b = el('button', { className: 'primary', textContent: 'Lire la liste', onclick: scan, disabled: !!reading || !n });
    block('', reading ? `Lecture de « ${reading.name} » en cours.` : n ? 'La liste des jeux n’a pas encore été lue.' : 'Ce groupe ne contient aucune source.', b);
  }
}
function renderProblems(busy) {
  const bad = list && !busy ? list.sources.filter(s => s.error) : [];
  $('problems').hidden = !bad.length;
  if (!bad.length) return;
  $('problems').replaceChildren(el('details', { open: bad.length < 4 },
    el('summary', { textContent: `${plural(bad.length, 'source')} sur ${list.sources.length} non ${bad.length > 1 ? 'lues' : 'lue'}` }),
    el('ul', {}, ...bad.map(s => el('li', { textContent: `${s.line} : ${s.error}` })))));
}

// ── Filtres ───────────────────────────────────────────────────────────────
const filters = { best: true, unwanted: true, only: false, sort: 'name', dir: 1 };
function fillSelects() {
  const count = new Map();
  for (const e of list.entries) for (const r of e.regions) count.set(r, (count.get(r) || 0) + 1);
  const keep = $('region').value;
  $('region').replaceChildren(new Option('Toutes les régions', ''), ...[...count].sort((a, b) => b[1] - a[1]).map(([r, c]) => new Option(`${r} (${num(c)})`, r)));
  $('region').value = count.has(keep) ? keep : '';
  $('dat').replaceChildren(new Option('Sans liste DAT', ''), ...Object.keys(state.dats).sort().map(n => new Option(n, n)));
  $('dat').value = list.datName;
}
function matcher(q) {
  q = q.trim();
  const rx = q.match(/^\/(.+)\/$/);
  try {
    if (rx) { const r = new RegExp(rx[1], 'i'); return s => r.test(s); }
  } catch { return () => false; }
  if (/[*?]/.test(q)) {
    const r = new RegExp(q.replace(/[.+^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*').replace(/\?/g, '.'), 'i');
    return s => r.test(s);
  }
  const fold = s => s.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();
  const words = fold(q).split(/\s+/).filter(Boolean);
  return s => { s = fold(s); return words.every(w => s.includes(w)); };
}
function applyFilters(top) {
  if (!list) return;
  const match = matcher($('search').value), region = $('region').value;
  view = list.entries.filter(e => (!filters.only || list.checked.has(e.id)) && (!filters.best || list.best.has(e.id)) &&
    (!filters.unwanted || !e.unwanted) && (!region || e.regions.includes(region)) && (!list.dat || list.dat.has(e.id)) && match(e.name));
  const key = { name: null, size: e => e.size, region: e => e.regions.join() }[filters.sort];
  if (key) view.sort((a, b) => { const x = key(a), y = key(b); return (x < y ? -1 : x > y ? 1 : a.id - b.id) * filters.dir; });
  else if (filters.dir < 0) view.reverse();
  for (const b of document.querySelectorAll('[data-sort]')) {
    if (b.dataset.sort === filters.sort) b.dataset.dir = filters.dir > 0 ? 'up' : 'down'; else delete b.dataset.dir;
  }
  cursor = 0; anchor = null;
  $('spacer').style.height = view.length * ROW + 'px';
  if (top) $('scroll').scrollTop = 0;
  $('empty').hidden = view.length > 0;
  $('table').hidden = view.length === 0;
  if (!view.length) {
    $('empty').replaceChildren(el('strong', { textContent: 'Aucun jeu ne correspond' }), el('p', { textContent: 'Changez la recherche ou les filtres.' }),
      el('button', { textContent: 'Effacer les filtres', onclick: clearFilters }));
  }
  renderRows(); renderFooter();
}
function clearFilters() {
  $('search').value = ''; $('region').value = ''; list.dat = null; list.datName = $('dat').value = '';
  for (const k of ['best', 'unwanted', 'only']) $(k).checked = filters[k] = false;
  applyFilters(true);
}

// ── Tableau (seules les lignes visibles existent dans la page) ────────────
function renderRows() {
  if (!list || $('table').hidden) return;
  const box = $('scroll'), first = Math.max(0, Math.floor(box.scrollTop / ROW) - 6);
  const last = Math.min(view.length, first + Math.ceil(box.clientHeight / ROW) + 12);
  const rows = [];
  for (let i = first; i < last; i++) {
    const e = view[i], on = list.checked.has(e.id);
    const name = el('span', { className: 'name', title: e.name }, el('b', { textContent: e.title || e.name }));
    if (e.tags.length) name.append(el('i', { textContent: e.tags.join(', ') }));
    if (list.present.has(e.id)) name.append(el('em', { textContent: 'déjà là' }));
    const r = el('div', { className: 'row' + (i === cursor ? ' cursor' : ''), id: 'r' + i }, el('input', { type: 'checkbox', checked: on, tabIndex: -1, ariaLabel: e.name }), name,
      el('span', { className: 'dim', textContent: e.regions.join(', '), title: e.regions.join(', ') }), el('span', { className: 'dim', textContent: e.langs.join(', '), title: e.langs.join(', ') }),
      el('span', { className: 'num', textContent: bytes(e.size) }));
    r.dataset.i = i; r.setAttribute('role', 'option'); r.setAttribute('aria-selected', on);
    rows.push(r);
  }
  $('rows').style.top = first * ROW + 'px';
  $('rows').replaceChildren(...rows);
  box.setAttribute('aria-activedescendant', 'r' + cursor);
  const n = view.reduce((a, e) => a + list.checked.has(e.id), 0);
  $('all').checked = n > 0 && n === view.length;
  $('all').indeterminate = n > 0 && n < view.length;
}
function toggle(i, range) {
  const on = !list.checked.has(view[i].id);
  const [a, b] = range && anchor !== null ? [Math.min(anchor, i), Math.max(anchor, i)] : [i, i];
  for (let k = a; k <= b; k++) list.checked[on ? 'add' : 'delete'](view[k].id);
  cursor = anchor = i;
  renderRows(); renderFooter();
}
$('rows').addEventListener('click', e => {
  const r = e.target.closest('.row');
  if (r) toggle(+r.dataset.i, e.shiftKey);
});
$('scroll').addEventListener('scroll', () => requestAnimationFrame(renderRows));
new ResizeObserver(renderRows).observe($('scroll'));
$('scroll').addEventListener('keydown', e => {
  const page = Math.floor($('scroll').clientHeight / ROW);
  const move = { ArrowDown: 1, ArrowUp: -1, PageDown: page, PageUp: -page, Home: -Infinity, End: Infinity }[e.key];
  if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); toggle(cursor, e.shiftKey); return; }
  if (!move) return;
  e.preventDefault();
  cursor = Math.max(0, Math.min(view.length - 1, cursor + move));
  const y = cursor * ROW, box = $('scroll');
  if (y < box.scrollTop) box.scrollTop = y;
  if (y + ROW > box.scrollTop + box.clientHeight) box.scrollTop = y + ROW - box.clientHeight;
  renderRows();
});
$('all').addEventListener('change', () => {
  for (const e of view) list.checked[$('all').checked ? 'add' : 'delete'](e.id);
  renderRows(); renderFooter();
});
for (const b of document.querySelectorAll('[data-sort]')) b.onclick = () => {
  filters.dir = filters.sort === b.dataset.sort ? -filters.dir : b.dataset.sort === 'size' ? -1 : 1;
  filters.sort = b.dataset.sort; applyFilters(true);
};
$('search').oninput = () => applyFilters(true);
$('region').onchange = () => applyFilters(true);
for (const k of ['best', 'unwanted', 'only']) { $(k).checked = filters[k]; $(k).onchange = () => { filters[k] = $(k).checked; applyFilters(true); }; }
$('dat').onchange = async () => {
  const l = list, name = $('dat').value;
  l.dat = null; l.datName = '';
  if (name) {
    $('dat').disabled = true;
    try { l.dat = new Set(await api('POST', 'dat', { scan: l.scan, dat: name })); l.datName = name; } catch (e) { toast(e.message); }
    $('dat').disabled = false;
  }
  if (l === list) { $('dat').value = l.datName; applyFilters(true); }
};

// ── Pied de page ──────────────────────────────────────────────────────────
function renderFooter() {
  const s = state.settings, picked = list ? list.entries.filter(e => list.checked.has(e.id)) : [];
  const todo = picked.filter(e => !list.present.has(e.id));
  const size = todo.reduce((a, e) => a + e.size, 0), here = picked.length - todo.length;
  $('dest').textContent = s.dest || 'Choisir un dossier';
  $('dest').title = s.dest || '';
  $('dest').classList.toggle('missing', !s.destOK);
  $('open-dest').hidden = !s.destOK;
  const tooBig = s.free >= 0 && size > s.free;
  const parts = [];
  if (here) parts.push(`${num(here)} déjà là`);
  if (s.dest && !s.destOK) parts.push('dossier inexistant');
  else if (s.free >= 0 && picked.length) parts.push(`${bytes(s.free) || '0 o'} libres`);
  $('count').replaceChildren(el('span', { className: tooBig ? 'bad' : '', textContent: (tooBig ? 'Place insuffisante, ' : '') + parts.join(', ') }));
  $('go').disabled = !todo.length;
  $('go').textContent = todo.length ? `Récupérer ${plural(todo.length, 'fichier')}${size ? ' (' + bytes(size) + ')' : ''}` : picked.length ? 'Tout est déjà là' : 'Cochez des jeux';
}
$('go').onclick = attempt(async () => {
  if (!state.settings.dest || !state.settings.destOK) { if (!await chooseDest()) return; }
  const ids = [...list.checked].filter(i => !list.present.has(i));
  if (!ids.length) return;
  const r = await api('POST', 'download', { scan: list.scan, ids });
  if (!r.added) toast('Ces fichiers sont déjà dans la file.');
});
async function chooseDest() {
  const p = await pickFolder(state.settings.destOK ? state.settings.dest : '');
  if (!p) return false;
  await saveSettings({ dest: p });
  await refreshPresent();
  return true;
}
$('dest').onclick = attempt(chooseDest);
$('open-dest').onclick = attempt(() => api('POST', 'open'));

// ── File de téléchargement ────────────────────────────────────────────────
function renderQueue() {
  const q = queue;
  $('queue').hidden = !q.total;
  if (!q.total) return;
  const finished = q.done + q.skipped + q.failed.length, over = finished === q.total;
  $('q-title').textContent = over ? (q.failed.length ? 'Terminé avec des échecs' : 'Terminé') : q.paused ? 'En pause' : 'Récupération en cours';
  const info = [`${num(finished)} sur ${plural(q.total, 'fichier')}`];
  if (q.failed.length) info.push(plural(q.failed.length, 'échec'));
  if (!over && !q.paused && q.speed > 1024) {
    info.push(bytes(q.speed) + '/s');
    if (q.size > q.bytes) info.push('reste ' + duration((q.size - q.bytes) / q.speed));
  }
  $('q-info').textContent = info.join(', ');
  $('q-bar').value = q.size ? q.bytes / q.size : finished / q.total;
  $('q-retry').hidden = !q.failed.length;
  $('q-pause').hidden = over;
  $('q-cancel').textContent = over ? 'Fermer' : 'Tout annuler';
  $('q-pause').textContent = q.paused ? 'Reprendre' : 'Pause';
  if ($('q-list').hidden) return;
  const job = (j, ...rest) => el('div', { className: 'job' }, el('span', { textContent: j.name, title: j.name }), ...rest);
  $('q-list').replaceChildren(
    ...q.active.map(j => job(j, el('progress', { max: j.size || 1, value: j.size ? j.bytes : 0 }), el('span', { className: 'dim', title: j.note || '', textContent: j.note || `${bytes(j.bytes) || '0 o'} sur ${bytes(j.size) || '?'}` }))),
    ...q.failed.map(j => job(j, el('span', { className: 'bad', textContent: j.note }))),
    ...q.recent.slice().reverse().map(j => job(j, el('span', { className: 'dim', textContent: j.status === 'done' ? 'terminé' : 'déjà là' }), el('span', { className: 'dim', textContent: bytes(j.size) }))));
}
const act = action => attempt(async () => { queue = await api('POST', 'queue', { action }); renderQueue(); });
$('q-pause').onclick = () => act(queue.paused ? 'resume' : 'pause')();
$('q-cancel').onclick = () => act(queue.queued || queue.active.length ? 'cancel' : 'clear')();
$('q-retry').onclick = act('retry');
$('q-more').onclick = () => {
  const open = $('q-list').hidden;
  $('q-list').hidden = !open; $('q-more').setAttribute('aria-expanded', open);
  $('q-more').textContent = open ? 'Réduire' : 'Détails';
  renderQueue();
};
let finishedCount = 0;
function listen() {
  const es = new EventSource('/api/events?token=' + TOKEN);
  es.onmessage = m => {
    const d = JSON.parse(m.data);
    queue = d.queue; renderQueue();
    if (reading && d.reading[1]) {
      reading.done = d.reading[0];
      if (state.current === reading.name) renderEmpty(reading.name, 0, true);
    }
    const n = queue.done + queue.skipped, busy = queue.active.length > 0;
    if ((n !== finishedCount || (wasBusy && !busy)) && state.settings.dest) {
      finishedCount = n;
      api('PUT', 'settings', {}).then(s => { state.settings = s; return refreshPresent(); }).catch(() => {});
    }
    wasBusy = busy;
  };
}

// ── Fenêtres ──────────────────────────────────────────────────────────────
for (const d of document.querySelectorAll('dialog')) d.querySelector('[data-close]').onclick = () => d.close();
function submit(d, fn) {
  d.querySelector('form').onsubmit = async e => {
    e.preventDefault();
    const err = d.querySelector('.error'); err.textContent = '';
    try { await fn(); d.close(); } catch (x) { err.textContent = x.message; }
  };
}
function editGroup(dat, old) {
  const d = $('d-group'), table = dat ? state.dats : state.groups;
  $('g-heading').textContent = (old ? 'Modifier ' : 'Nouveau ') + (old ? (dat ? 'la liste DAT' : 'le groupe') : dat ? 'filtre DAT' : 'groupe');
  $('g-label').textContent = dat ? 'Fichiers ou adresses DAT, un par ligne' : 'Sources, une par ligne';
  $('g-hint').textContent = dat ? 'Un fichier DAT (No-Intro, Redump) donne les noms exacts des jeux à garder.'
    : 'Un dossier de votre PC, une collection archive.org, ou la page de fichiers d’un serveur web comme un NAS.';
  $('g-name').value = old; $('g-lines').value = table[old] || '';
  $('g-delete').hidden = !old; $('g-folder').hidden = dat;
  d.querySelector('.error').textContent = '';
  let sure = false;
  $('g-delete').textContent = 'Supprimer';
  $('g-delete').onclick = async () => {
    if (!sure) { sure = true; $('g-delete').textContent = 'Confirmer la suppression'; return; }
    try {
      applyState(await api('POST', 'groupdelete', { dat, name: old }));
      if (dat) renderSettings(); else { lists.delete(old); select(Object.keys(state.groups).sort()[0] || ''); }
      d.close();
    } catch (x) { d.querySelector('.error').textContent = x.message; }
  };
  submit(d, async () => {
    const name = $('g-name').value.trim(), text = $('g-lines').value;
    const before = table[old];
    applyState(await api('POST', 'group', { dat, old, name, lines: text }));
    if (dat) { renderSettings(); if (list) fillSelects(); return; }
    const l = lists.get(old); lists.delete(old);
    if (l && lines(before).join() === lines(text).join()) lists.set(name, l);
    select(name);
  });
  d.showModal();
  if (!old) $('g-name').focus();
}
$('g-folder').onclick = attempt(async () => {
  const p = await pickFolder('');
  if (p) $('g-lines').value = [...lines($('g-lines').value), p].join('\n');
});
function renderSettings() {
  $('s-dats').replaceChildren(...Object.keys(state.dats).sort().map(n => el('button', { type: 'button', className: 'link', textContent: n, onclick: () => editGroup(true, n) })));
}
$('open-settings').onclick = () => {
  const s = state.settings, d = $('d-settings');
  $('s-lang').value = s.lang; $('s-strict').checked = s.strict; $('s-recursive').checked = s.recursive;
  $('s-md5').checked = s.checkMD5; $('s-parallel').value = s.parallel;
  $('s-access').value = $('s-secret').value = '';
  $('s-keys').textContent = s.hasKeys ? 'Des clés sont enregistrées. Remplissez les deux champs pour les remplacer.' : 'Utile seulement pour les collections réservées aux comptes connectés.';
  $('s-dir').textContent = 'Groupes et réglages enregistrés dans ' + state.dataDir;
  d.querySelector('.error').textContent = '';
  renderSettings();
  submit(d, async () => {
    const patch = { lang: $('s-lang').value, strict: $('s-strict').checked, recursive: $('s-recursive').checked, checkMD5: $('s-md5').checked, parallel: +$('s-parallel').value || 3 };
    const a = $('s-access').value.trim(), b = $('s-secret').value.trim();
    if (!a !== !b) throw new Error('Remplissez les deux clés archive.org, ou aucune.');
    if (a) Object.assign(patch, { access: a, secret: b });
    await saveSettings(patch);
    for (const l of lists.values()) l.best = new Set(await api('POST', 'best', { scan: l.scan }));
    applyFilters(true);
  });
  d.showModal();
};
$('new-dat').onclick = () => editGroup(true, '');
$('new-group').onclick = () => editGroup(false, '');
$('edit-group').onclick = () => editGroup(false, state.current);
$('rescan').onclick = scan;

function pickFolder(start) {
  const d = $('d-folder'), err = d.querySelector('.error');
  let parent = '', result = '';
  const go = async p => {
    err.textContent = '';
    try {
      const r = await api('GET', 'browse?path=' + encodeURIComponent(p));
      parent = r.parent; $('f-path').value = r.path; $('f-up').disabled = !parent;
      $('f-list').replaceChildren(...(r.dirs.length ? r.dirs.map(x => el('button', { type: 'button', textContent: r.path ? x.slice(r.path.length).replace(/^[\\/]/, '') : x, onclick: () => go(x) }))
        : [el('p', { className: 'hint', textContent: 'Aucun sous-dossier.' })]));
      $('f-list').scrollTop = 0;
      return true;
    } catch (e) { err.textContent = e.message; return false; }
  };
  $('f-up').onclick = () => go(parent);
  $('f-path').onkeydown = e => { if (e.key === 'Enter') { e.preventDefault(); go($('f-path').value.trim()); } };
  $('f-new').onclick = async () => {
    const name = prompt('Nom du nouveau dossier');
    if (!name) return;
    try { await go((await api('POST', 'mkdir', { path: $('f-path').value, name })).path); } catch (e) { err.textContent = e.message; }
  };
  submit(d, async () => {
    const p = $('f-path').value.trim();
    if (!p) throw new Error('Choisissez un dossier.');
    if (!await go(p)) throw new Error(err.textContent);
    result = $('f-path').value;
  });
  return new Promise(done => { d.onclose = () => done(result); go(start); d.showModal(); });
}

// ── Démarrage ─────────────────────────────────────────────────────────────
attempt(async () => {
  applyState(await api('GET', 'state'));
  const names = Object.keys(state.groups).sort();
  select(names.includes(state.settings.group) ? state.settings.group : names[0] || '');
  listen();
})();
