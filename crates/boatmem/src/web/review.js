'use strict';

const $ = (selector, root = document) => root.querySelector(selector);
const zh = document.documentElement.lang.startsWith('zh');
const t = (chinese, english) => zh ? chinese : english;
const onlineTilesEnabled = document.documentElement.dataset.onlineTilesEnabled === 'true';
const localMapAssetsEnabled = document.documentElement.dataset.localMapAssets === 'true';
const localTzOffset = -new Date().getTimezoneOffset();
const wb = '/api/workbench/';
const main = $('#workspace');
const searchDialog = $('#search');
const audit = $('#audit');
const evidenceDialog = $('#evidence');
const evidenceBody = $('#evidence-body');
const savedMapMode = (() => {
  try { return localStorage.getItem('boatmem_map_mode') || ''; } catch { return ''; }
})();
const defaultMapMode = () => {
  if (localMapAssetsEnabled) return 'offline';
  if (onlineTilesEnabled) return zh ? 'cn' : 'voyager';
  return 'grid';
};
const state = {
  view: '', topic: '', riverTopic: '', riverDate: '', riverLens: 'life',
  person: '', personMonth: '', place: '', placeFilter: 'visited', wikiLens: 'all', self: 'preferences',
  future: true, watermark: {}, mapMode: savedMapMode || defaultMapMode(),
  vitalMetric: 'sleep_hours', healthRange: '30d', readOnly: true
};
const titles = new Map();
const expandedDays = new Set();
const liveMapInstances = new Set();
const svgNamespace = ['http:', '', 'www.w3.org', '2000', 'svg'].join('/');

const sourceLabel = raw => raw || '';

const CAT_LABELS = {
  life: ['☀️', '生活', 'Life'],
  travel: ['🧭', '出行', 'Travel'],
  work: ['💼', '工作', 'Work'],
  leisure: ['🎬', '消遣', 'Leisure'],
  system: ['⚙️', '系统', 'System']
};
const SYSTEM_MEM_RE = /\b(?:boatmem|database|deployment|embedding|indexing|worktree|sqlite)\b|数据库|系统维护|部署|索引构建/i;
const WORK_MEM_RE = /\b(?:work|project|meeting|client|contract)\b|工作|项目|会议|客户|合同|供应商|库存|审核|研发/i;

function classifyMemory(card) {
  const blob = `${card.scope || ''} ${card.subject_key || ''} ${card.title || ''} ${card.body_excerpt || ''}`;
  if (SYSTEM_MEM_RE.test(blob)) return 'system';
  if (WORK_MEM_RE.test(blob)) return 'work';
  return 'life';
}

const dateString = (stamp) => {
  if (stamp === undefined || stamp === null) return '';
  const date = new Date(Number(stamp) / 1000);
  if (Number.isNaN(date.valueOf())) return '';
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
};
const low = value => String(value ?? '').trim().toLowerCase();
const array = value => Array.isArray(value) ? value : [];
const topicTitle = key => titles.get(key) || key;
const unit = n => new Intl.NumberFormat(zh ? 'zh-CN' : 'en-US', { maximumFractionDigits: 1 }).format(n);

function el(tag, classes, ...children) {
  const node = document.createElement(tag);
  if (classes) node.className = classes;
  const visible = children.filter(child => child !== undefined && child !== null && child !== false);
  node.append(...(classes === 'meta' ? visible.map(child => typeof child === 'string' ? el('span', '', child) : child) : visible));
  return node;
}

function svg(tag, attributes = {}) {
  const node = document.createElementNS(svgNamespace, tag);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  return node;
}

function button(label, handler, classes, selected) {
  const node = el('button', classes, label);
  node.type = 'button';
  if (selected !== undefined) node.setAttribute('aria-pressed', selected);
  node.addEventListener('click', handler);
  return node;
}

function select(label, choices, selected, onChange) {
  const input = el('select');
  for (const [value, text] of choices) {
    const option = el('option', '', text);
    option.value = value;
    input.append(option);
  }
  input.value = selected;
  input.addEventListener('change', () => onChange(input.value));
  return el('label', 'filter', el('span', '', label), input);
}

function check(label, checked, change) {
  const input = el('input');
  input.type = 'checkbox';
  input.checked = checked;
  input.addEventListener('change', () => change(input.checked));
  return el('label', '', input, label);
}

const small = text => el('span', 'muted', text);
const count = text => el('span', 'number', text);
const notice = text => el('p', 'notice', text);
const empty = (msg) => notice(msg || t('暂无可显示的记录。', 'No records to display.'));
const loading = () => notice(t('正在读取…', 'Loading…'));
const time = text => el('time', '', text || t('日期未记录', 'Undated'));
const heading = (name, extra) => el('div', 'page-heading', el('h1', '', name), extra);
const info = (label, entries, emptyMsg) => el('section', '', el('h2', '', label), entries.length ? el('div', '', ...entries) : empty(emptyMsg));
const link = (label, handler) => button(label, handler, 'link');

function errorState(error, retry) {
  const message = el('p', 'notice error', error.message);
  message.setAttribute('role', 'alert');
  if (retry) message.append(button(t('重试', 'Retry'), retry));
  return message;
}

async function post(path, payload = {}, snapshot = state.watermark) {
  const response = await fetch(path, {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ...snapshot, ...payload })
  });
  const data = await response.json();
  if (!response.ok) throw new Error(data.message || t('读取失败。', 'Request failed.'));
  return data;
}

let accessRequest;
function loadAccess() {
  if (!accessRequest) {
    accessRequest = post(wb + 'overview', {}, {}).then(data => { state.readOnly = data.read_only !== false; })
      .catch(error => { accessRequest = null; throw error; });
  }
  return accessRequest;
}
const lockLabel = () => state.readOnly
  ? t('只读模式 · 写操作已锁定 (--read-only)', 'Read-only mode · writes locked (--read-only)')
  : t('可写模式 · 人工审核已开启', 'Writable mode · human review enabled');
const historicalView = () => Object.keys(state.watermark).length > 0;

function workbenchSelectors(result) {
  return result.overlay_status === 'omitted_historical_snapshot'
    ? { known_seq: result.known_seq, valid_at_utc_us: result.valid_at_utc_us }
    : { known_seq: result.known_seq };
}

function cacheTopics(topics) {
  titles.clear();
  const visible = array(topics).filter(topic => topic.status !== 'retired_fragment' && topic.governance_tier !== 'retired_fragment');
  for (const topic of visible) titles.set(topic.topic_key, topic.title);
  return visible;
}

/* URL Hash Routing (supports back/forward across date, person, place, topic, tab) */
function parseHash() {
  const raw = location.hash.replace(/^#/, '');
  const [name, qs = ''] = raw.split('?');
  const params = new URLSearchParams(qs);
  return { name, params };
}

function view(name, value, extra = {}) {
  const params = new URLSearchParams();
  if (name === 'river') {
    if (value !== undefined) state.riverDate = value || '';
    if (state.riverDate) params.set('date', state.riverDate);
    if (state.riverTopic) params.set('topic', state.riverTopic);
  } else if (name === 'people') {
    if (value !== undefined) { state.person = value; state.personMonth = ''; }
    if (state.person) params.set('id', state.person);
  } else if (name === 'wiki') {
    if (value !== undefined) state.topic = value;
    if (state.topic) params.set('key', state.topic);
  } else if (name === 'places') {
    if (value !== undefined) state.place = value;
    if (state.place) params.set('id', state.place);
  } else if (name === 'self') {
    if (value !== undefined) state.self = value;
    if (state.self) params.set('tab', state.self);
  }
  for (const [k, v] of Object.entries(extra)) {
    if (v) params.set(k, v);
  }
  const targetHash = `#${name}${params.toString() ? `?${params.toString()}` : ''}`;
  if (location.hash === targetHash) render();
  else location.hash = targetHash;
}

const navigation = Object.fromEntries([...document.querySelectorAll('nav [data-view]')]
  .map(node => [node.dataset.view, node]));
let generation = 0;

function cleanupMaps() {
  for (const map of liveMapInstances) {
    try { map.remove(); } catch { /* ignore */ }
  }
  liveMapInstances.clear();
}

function syncHash(name, paramsObj = {}) {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(paramsObj)) {
    if (v) params.set(k, v);
  }
  const target = `#${name}${params.toString() ? `?${params.toString()}` : ''}`;
  if (location.hash !== target) history.pushState(null, '', target);
}

async function render() {
  const { name: requested, params } = parseHash();
  const next = Object.hasOwn(navigation, requested) ? requested : 'river';
  if (next === 'river') {
    state.riverDate = params.get('date') || '';
    if (state.riverDate) expandedDays.add(state.riverDate);
    state.riverTopic = params.get('topic') || '';
  } else if (next === 'people') {
    state.person = params.get('id') || '';
  } else if (next === 'wiki') {
    state.topic = params.get('key') || '';
  } else if (next === 'places') {
    state.place = params.get('id') || '';
  } else if (next === 'self') {
    state.self = params.get('tab') || 'preferences';
  }
  if (state.view !== next) window.scrollTo(0, 0);
  state.view = next;
  cleanupMaps();
  const marker = ++generation;
  for (const [name, tab] of Object.entries(navigation)) {
    if (name === next) tab.setAttribute('aria-current', 'page');
    else tab.removeAttribute('aria-current');
  }
  main.setAttribute('aria-busy', 'true');
  main.replaceChildren(heading(navigation[next].textContent), loading());
  try {
    await loadAccess();
    const content = await pages[next]();
    if (marker === generation) main.replaceChildren(content);
  } catch (error) {
    if (marker === generation) main.replaceChildren(heading(navigation[next].textContent), errorState(error, render));
  } finally {
    if (marker === generation) main.setAttribute('aria-busy', 'false');
  }
}

function commitment(card) {
  const from = card.promisor_name;
  const to = card.promisee_name;
  const due = dateString(card.due_utc_us);
  const directions = { outgoing: t('我承诺', 'Outgoing'), incoming: t('向我承诺', 'Incoming'), other: t('其他', 'Other'), self: t('给自己', 'Self') };
  return el('div', 'record', el('h3', '', link(card.title, () => showMemory(card.item_id))),
    el('div', 'meta', from && to ? `${from} → ${to}` : null, directions[card.direction],
      card.topic_title && link(card.topic_title, () => view('wiki', card.matter_key)),
      due && time(due), card.overdue && count(t('已逾期', 'Overdue'))),
    card.condition_text && el('p', 'muted', card.condition_text));
}

function memory(card, { compact = false, showOverride = false } = {}) {
  const when = dateString(card.occurred_from_utc_us);
  const cat = classifyMemory(card);
  const [, catZh, catEn] = CAT_LABELS[cat] || CAT_LABELS.life;
  return el('div', 'record',
    el('h3', '', link(card.title, () => showMemory(card.item_id))),
    el('div', 'meta',
      when && time(when),
      !compact && el('span', `exp-cat ${cat}`, t(catZh, catEn)),
      card.evidence_count > 0 && count(t(`${card.evidence_count} 条原件依据`, `${card.evidence_count} evidence links`))),
    card.body_excerpt && el('p', 'muted', card.body_excerpt),
    showOverride && link(t('审阅/覆写', 'Review / override'), () => showMemory(card.item_id, state.watermark, true)));
}

function conflict(card) {
  if (card.kind === 'evolves_challenges') {
    return el('div', 'record', el('h3', '', link(card.from_title, () => showMemory(card.from_id)),
      ' ↔ ', link(card.to_title, () => showMemory(card.to_id))), el('p', 'muted', card.rationale));
  }
  const open = card.item_id ? () => showMemory(card.item_id) : () => showDecision(card.decision_key, card.title);
  return el('div', 'record', el('h3', '', link(card.title, open)), small(t('待核冲突', 'Contested')));
}

function openModal(dialog) {
  if (!dialog.open) dialog.showModal();
}

let evidenceGeneration = 0;
async function openEvidence(title, renderBody) {
  const marker = ++evidenceGeneration;
  $('#evidence-title').textContent = title;
  evidenceBody.replaceChildren(loading());
  openModal(evidenceDialog);
  try {
    const content = await renderBody();
    if (marker === evidenceGeneration) evidenceBody.replaceChildren(...content);
  } catch (error) {
    if (marker === evidenceGeneration) evidenceBody.replaceChildren(errorState(error, () => openEvidence(title, renderBody)));
  }
}

function showQuote(reference) {
  openEvidence(t('原话上下文核验', 'Evidence verification'), async () => {
    const selection = {};
    for (const key of ['occurrence_id', 'anchor_id', 'revision_id', 'start_byte', 'end_byte']) {
      if (reference[key] !== null && reference[key] !== undefined) selection[key] = reference[key];
    }
    const snapshot = reference.snapshot || state.watermark;
    const data = await post('/api/evidence', selection, snapshot);
    const labels = el('div', 'meta', sourceLabel(data.source_label), ...array(data.topic_keys).map(topicTitle));
    if (data.retracted) labels.append(small(t('来源已撤回', 'Source retracted')));
    const quote = el('blockquote', 'quote', data.context_before, el('mark', '', data.context_match ?? data.excerpt), data.context_after);
    const notes = el('details', '', el('summary', '', t('原始修订与引文位置', 'Revision and quote coordinates')),
      el('dl', '', el('dt', '', t('修订', 'Revision')), el('dd', '', data.revision_id),
        el('dt', '', t('字节', 'Bytes')), el('dd', '', `${data.excerpt_start_byte}–${data.excerpt_end_byte}`)));
    const contents = [labels, quote, notes];
    if (reference.lineage) contents.push(reference.lineage());
    return contents;
  });
}

function showMemory(id, sourceSnapshot = state.watermark, expandReview = false) {
  openEvidence(t('记忆与原件', 'Memory and evidence'), async () => {
    const data = await post(wb + 'memory', { item_id: id }, sourceSnapshot);
    const edges = [...array(data.incoming_edges), ...array(data.outgoing_edges)].filter(edge => edge.edge_kind.startsWith('evolves_'));
    const snapshot = { known_seq: data.view.known_seq, valid_at_utc_us: data.view.valid_at_utc_us };
    const lineage = () => info(t('记忆演进脉络', 'EVOLVES lineage'), edges.map(edge => {
      const target = edge.to_id === id ? edge.from_id : edge.to_id;
      return el('div', 'record', link(edge.target_title || t('关联记忆', 'Linked memory'), () => showMemory(target, snapshot)), el('p', 'muted', edge.rationale));
    }));
    const references = array(data.item_evidence).map((ref, idx) => el('div', 'record', link(t(`查看第 ${idx + 1} 条精确原话`, `Verify quote #${idx + 1}`), () => {
      const selected = ref.occurrence_id ? { occurrence_id: ref.occurrence_id } : { anchor_id: ref.anchor_id };
      showQuote({ ...selected, snapshot, lineage: edges.length ? lineage : undefined });
    })));
    const body = [el('h3', 'editorial-title', data.item.title), time(dateString(data.item.occurred_from_utc_us)), el('p', '', data.item.body_text),
      info(t('原件依据', 'Evidence sources'), references)];
    body.push(memoryOverride(data.item, expandReview, sourceSnapshot));
    if (edges.length) body.push(lineage());
    return body;
  });
}

function copyText(label, content) {
  const feedback = small('');
  feedback.setAttribute('role', 'status');
  return el('div', 'actions', button(label, async () => {
    try { await navigator.clipboard.writeText(content()); feedback.textContent = t('已复制', 'Copied'); }
    catch { feedback.textContent = t('请选中下方文本复制', 'Select the text below to copy'); }
  }), feedback);
}

function memoryOverride(item, expanded, snapshot) {
  const panel = el('details', 'override-panel', el('summary', '', t('审阅与纠偏（系统）', 'Review / override')));
  panel.append(el('div', 'meta', el('code', '', item.item_id), item.epistemic_level, item.status));
  panel.open = expanded;
  const locked = state.readOnly || historicalView() || snapshot.valid_at_utc_us != null;
  if (locked) {
    const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
    const ref = 'boatmem forget --db "$LEDGER_DB" --mode audit-retract --target-kind memory_item --target-key ' +
      quote(item.item_id) + ' --reason "$REASON" --authority "$REVIEWER"';
    panel.append(small(state.readOnly ? lockLabel() : t('历史视图 · 写操作已锁定', 'Historical view · writes locked')),
      copyText(t('复制 CLI 参考', 'Copy CLI reference'), () => ref), el('pre', '', ref));
  } else if (item.status === 'active') {
    const reason = el('input');
    const confirm = el('input');
    reason.required = confirm.required = true;
    const submit = el('button', '', t('确认撤回', 'Confirm retraction'));
    const feedback = el('div');
    const form = el('form', 'override-form',
      el('label', '', t('撤回原因', 'Retraction reason'), reason),
      el('label', '', t('输入完整记忆 ID 确认撤回', 'Enter the complete item ID to confirm'), confirm), submit, feedback);
    form.addEventListener('submit', async event => {
      event.preventDefault();
      if (confirm.value !== item.item_id || !reason.value.trim()) {
        feedback.replaceChildren(notice(t('请输入原因，并核对记忆 ID。', 'Enter a reason and verify the item ID.'))); return;
      }
      submit.disabled = true;
      try {
        const result = await post(wb + 'retract', { item_id: item.item_id, confirm_item_id: confirm.value, reason: reason.value.trim() }, {});
        evidenceBody.replaceChildren(notice(t(`已撤回 · 账本 #${result.committed_seq}`, `Retracted · ledger #${result.committed_seq}`)));
        render();
      } catch (error) { feedback.replaceChildren(errorState(error)); submit.disabled = false; }
    });
    panel.append(form);
  }
  return panel;
}

function openPersonOverrideDrawer(person) {
  openEvidence(t(`身份管理 · ${person.canonical_name}`, `Identity · ${person.canonical_name}`), async () => {
    const panel = el('div', 'override-panel');
    const alias = el('input');
    const preview = el('pre');
    let action = 'merge';
    function update() {
      const profile = { canonical_name: person.canonical_name, aliases: array(person.aliases) };
      if (person.canonical_entity_id) profile.canonical_entity_id = person.canonical_entity_id;
      if (action === 'hide') profile.hidden = true;
      else if (alias.value.trim()) profile.aliases = [...new Set([...profile.aliases, alias.value.trim()])];
      alias.disabled = action === 'hide';
      preview.textContent = JSON.stringify({ profile }, null, 2);
    }
    alias.addEventListener('input', update);
    update();
    panel.append(small(lockLabel()),
      select(t('操作类型', 'Action'), [['merge', t('合并别名', 'Merge alias')], ['hide', t('隐藏人物', 'Hide profile')]], action, value => { action = value; update(); }),
      el('label', '', t('待合并别名', 'Alias to merge'), alias),
      copyText(t('复制提案 JSON', 'Copy proposal JSON'), () => preview.textContent),
      preview);
    return [panel];
  });
}

function showDecision(key, title) {
  openEvidence(title, async () => {
    const validAt = state.watermark.valid_at || (state.watermark.valid_at_utc_us && new Date(Number(state.watermark.valid_at_utc_us) / 1000).toISOString());
    const snapshot = { ...(validAt ? { valid_at: validAt } : {}), ...(state.watermark.known_seq !== undefined ? { known_seq: state.watermark.known_seq } : {}) };
    const data = await post('/api/state', { decision_key: key }, snapshot);
    return decisionDetails(data.state, { known_seq: data.known_seq, valid_at_utc_us: data.valid_at_utc_us });
  });
}

function decisionDetails(stateObj, snapshot) {
  const statement = stateObj.approval?.summary || stateObj.proposals?.[0]?.terms?.summary;
  const quantity = stateObj.approval?.quantity || stateObj.proposals?.[0]?.terms?.quantity;
  const labels = { confirmed: t('已确认', 'Confirmed'), contested: t('有冲突', 'Contested'), unsupported: t('证据不足', 'Unsupported'), indeterminate: t('未确定', 'Indeterminate') };
  return [small(labels[stateObj.authorization] || stateObj.authorization), statement && el('p', '', statement),
    quantity && count(`${quantity.value} ${quantity.unit}`), ...array(stateObj.anchors).map(anchor_id =>
      link(t('查看精确原话', 'Verify exact quote'), () => showQuote({ anchor_id, snapshot })))].filter(Boolean);
}

/* ==========================================================================
   Offline Apple-Maps-Inspired Vector Map (Local MapLibre GL JS + PMTiles)
   with Zero-External-Request Guarantee & Clean Canvas Fallback
   ========================================================================== */

let mapEnginePromise = null;
function loadLocalMapEngine() {
  if (!localMapAssetsEnabled) return Promise.resolve(null);
  if (mapEnginePromise) return mapEnginePromise;
  mapEnginePromise = (async () => {
    const loadCss = href => new Promise(resolve => {
      if (document.querySelector(`link[href="${href}"]`)) { resolve(); return; }
      const node = document.createElement('link');
      node.rel = 'stylesheet';
      node.href = href;
      node.onload = resolve;
      node.onerror = resolve;
      document.head.append(node);
    });
    const loadScript = src => new Promise((resolve, reject) => {
      if (document.querySelector(`script[src="${src}"]`)) { resolve(); return; }
      const node = document.createElement('script');
      node.src = src;
      node.onload = resolve;
      node.onerror = () => reject(new Error(`Failed to load ${src}`));
      document.head.append(node);
    });
    await loadCss('/api/map_assets/maplibre-gl.css');
    await Promise.all([
      loadScript('/api/map_assets/maplibre-gl.js'),
      loadScript('/api/map_assets/pmtiles.js')
    ]);
    if (!window.maplibregl || !window.pmtiles) return null;
    const protocol = new window.pmtiles.Protocol();
    window.maplibregl.addProtocol('pmtiles', protocol.tile);
    let manifest = { archives: [] };
    try {
      const res = await fetch('/api/map_assets/manifest.json');
      if (res.ok) manifest = await res.json();
    } catch { /* fallback to default names */ }
    return { maplibregl: window.maplibregl, pmtiles: window.pmtiles, manifest };
  })().catch(() => null);
  return mapEnginePromise;
}

function buildMemoirMapStyle(manifest, dark) {
  const origin = location.origin;
  const p = dark ? {
    bg: '#181715', earth: '#1c1b18', water: '#162533', park: '#1c2821',
    landuse: '#201f1b', building: '#262420', boundary: '#3e3a33',
    roadMinor: '#2a2823', roadMajor: '#3a362e', highway: '#5c4a34', highwayCasing: '#29221a',
    labelMain: '#ede7de', labelSub: '#b2aaa0', halo: '#181715'
  } : {
    bg: '#f2efe8', earth: '#f5f2eb', water: '#cde0ee', park: '#e0ebe1',
    landuse: '#ece8df', building: '#eae5db', boundary: '#d4ccc0',
    roadMinor: '#ffffff', roadMajor: '#fdfbf7', highway: '#f5dfb8', highwayCasing: '#dec7a1',
    labelMain: '#282c34', labelSub: '#616670', halo: '#fcfbf8'
  };
  const archives = array(manifest?.archives).length
    ? manifest.archives
    : [{ id: 'overview', file: 'china-overview.pmtiles', maxzoom: 8 }, { id: 'east', file: 'east-china.pmtiles', maxzoom: 14 }];
  const sources = {};
  const layers = [{ id: 'background', type: 'background', paint: { 'background-color': p.bg } }];
  const addVectorLayers = (srcId, minz, maxz, detail) => {
    const prefix = `${srcId}-`;
    layers.push(
      { id: `${prefix}earth`, type: 'fill', source: srcId, 'source-layer': 'earth', minzoom: minz, maxzoom: maxz, paint: { 'fill-color': p.earth } },
      { id: `${prefix}landcover`, type: 'fill', source: srcId, 'source-layer': 'landcover', minzoom: minz, maxzoom: maxz, paint: { 'fill-color': p.park, 'fill-opacity': 0.7 } },
      { id: `${prefix}landuse`, type: 'fill', source: srcId, 'source-layer': 'landuse', minzoom: Math.max(minz, 7), maxzoom: maxz,
        filter: ['in', ['get', 'kind'], ['literal', ['park', 'forest', 'garden', 'meadow', 'nature_reserve', 'wood', 'grass', 'recreation_ground']]],
        paint: { 'fill-color': p.park, 'fill-opacity': 0.85 } },
      { id: `${prefix}water`, type: 'fill', source: srcId, 'source-layer': 'water', minzoom: minz, maxzoom: maxz, paint: { 'fill-color': p.water } }
    );
    if (detail) {
      layers.push(
        { id: `${prefix}buildings`, type: 'fill', source: srcId, 'source-layer': 'buildings', minzoom: 13, maxzoom: maxz,
          paint: { 'fill-color': p.building, 'fill-opacity': 0.72 } },
        { id: `${prefix}roads-minor`, type: 'line', source: srcId, 'source-layer': 'roads', minzoom: 11, maxzoom: maxz,
          filter: ['in', ['get', 'kind'], ['literal', ['minor_road', 'other', 'path']]],
          layout: { 'line-cap': 'round', 'line-join': 'round' },
          paint: { 'line-color': p.roadMinor, 'line-width': ['interpolate', ['linear'], ['zoom'], 11, 0.7, 14, 2.6] } }
      );
    }
    layers.push(
      { id: `${prefix}roads-major`, type: 'line', source: srcId, 'source-layer': 'roads', minzoom: Math.max(minz, 8), maxzoom: maxz,
        filter: ['in', ['get', 'kind'], ['literal', ['major_road', 'medium_road']]],
        layout: { 'line-cap': 'round', 'line-join': 'round' },
        paint: { 'line-color': p.roadMajor, 'line-width': ['interpolate', ['linear'], ['zoom'], 8, 0.8, 12, 2.2, 14, 4.2] } },
      { id: `${prefix}roads-hwy-casing`, type: 'line', source: srcId, 'source-layer': 'roads', minzoom: Math.max(minz, 6), maxzoom: maxz,
        filter: ['==', ['get', 'kind'], 'highway'],
        layout: { 'line-cap': 'round', 'line-join': 'round' },
        paint: { 'line-color': p.highwayCasing, 'line-width': ['interpolate', ['linear'], ['zoom'], 6, 1.4, 10, 3.2, 14, 6.2] } },
      { id: `${prefix}roads-hwy`, type: 'line', source: srcId, 'source-layer': 'roads', minzoom: Math.max(minz, 6), maxzoom: maxz,
        filter: ['==', ['get', 'kind'], 'highway'],
        layout: { 'line-cap': 'round', 'line-join': 'round' },
        paint: { 'line-color': p.highway, 'line-width': ['interpolate', ['linear'], ['zoom'], 6, 0.9, 10, 2.2, 14, 4.6] } },
      { id: `${prefix}boundaries`, type: 'line', source: srcId, 'source-layer': 'boundaries', minzoom: minz, maxzoom: maxz,
        paint: { 'line-color': p.boundary, 'line-width': ['interpolate', ['linear'], ['zoom'], 3, 0.8, 8, 1.2], 'line-dasharray': [3, 2] } }
    );
    const nameExpr = ['coalesce', ['get', 'name:zh'], ['get', 'name:zh-Hans'], ['get', 'name']];
    if (detail) {
      layers.push(
        { id: `${prefix}road-labels`, type: 'symbol', source: srcId, 'source-layer': 'roads', minzoom: 12, maxzoom: maxz,
          layout: { 'symbol-placement': 'line', 'text-field': nameExpr, 'text-font': ['Noto Sans Regular'], 'text-size': 10.5 },
          paint: { 'text-color': p.labelSub, 'text-halo-color': p.halo, 'text-halo-width': 1.5 } },
        { id: `${prefix}pois`, type: 'symbol', source: srcId, 'source-layer': 'pois', minzoom: 13, maxzoom: maxz,
          layout: { 'text-field': nameExpr, 'text-font': ['Noto Sans Regular'], 'text-size': 10.5, 'text-max-width': 7 },
          paint: { 'text-color': p.labelSub, 'text-halo-color': p.halo, 'text-halo-width': 1.4 } }
      );
    }
    layers.push(
      { id: `${prefix}water-labels`, type: 'symbol', source: srcId, 'source-layer': 'water', minzoom: Math.max(minz, 6), maxzoom: maxz,
        filter: ['has', 'name'],
        layout: { 'text-field': nameExpr, 'text-font': ['Noto Sans Regular'], 'text-size': 10.5 },
        paint: { 'text-color': dark ? '#6e94b5' : '#5882a6', 'text-halo-color': p.halo, 'text-halo-width': 1.2 } },
      { id: `${prefix}places-local`, type: 'symbol', source: srcId, 'source-layer': 'places', minzoom: Math.max(minz, 9), maxzoom: maxz,
        filter: ['in', ['get', 'kind'], ['literal', ['neighbourhood', 'locality', 'suburb', 'quarter', 'village', 'town']]],
        layout: { 'text-field': nameExpr, 'text-font': ['Noto Sans Regular'], 'text-size': ['interpolate', ['linear'], ['zoom'], 9, 10.5, 13, 12.5] },
        paint: { 'text-color': p.labelSub, 'text-halo-color': p.halo, 'text-halo-width': 1.6 } },
      { id: `${prefix}places-major`, type: 'symbol', source: srcId, 'source-layer': 'places', minzoom: minz, maxzoom: maxz,
        filter: ['in', ['get', 'kind'], ['literal', ['country', 'region', 'locality', 'city', 'macrohood']]],
        layout: { 'text-field': nameExpr, 'text-font': ['Noto Sans Medium'], 'text-size': ['interpolate', ['linear'], ['zoom'], 4, 11, 8, 13, 12, 15] },
        paint: { 'text-color': p.labelMain, 'text-halo-color': p.halo, 'text-halo-width': 2 } }
    );
  };

  for (const arc of archives) {
    sources[arc.id] = {
      type: 'vector',
      url: `pmtiles://${origin}/api/map_assets/${arc.file}`,
      ...(arc.bounds ? { bounds: arc.bounds } : {})
    };
    const isDetail = (arc.maxzoom || 8) > 9;
    addVectorLayers(arc.id, isDetail ? 8 : 0, isDetail ? 22 : 9, isDetail);
  }
  return {
    version: 8,
    glyphs: `${origin}/api/map_assets/glyphs/{fontstack}/{range}.pbf`,
    sources,
    layers
  };
}

function inChina(lon, lat) {
  return lon > 72.004 && lon < 137.8347 && lat > 0.8293 && lat < 55.8271;
}

function wgs84ToGcj02(lon, lat) {
  if (!inChina(lon, lat)) return [lon, lat];
  const pi = Math.PI, a = 6378245.0, ee = 0.00669342162296594323;
  const dx = lon - 105.0, dy = lat - 35.0;
  let dLat = -100.0 + 2.0 * dx + 3.0 * dy + 0.2 * dy * dy + 0.1 * dx * dy + 0.2 * Math.sqrt(Math.abs(dx));
  dLat += ((20.0 * Math.sin(6.0 * dx * pi) + 20.0 * Math.sin(2.0 * dx * pi)) * 2.0) / 3.0;
  dLat += ((20.0 * Math.sin(dy * pi) + 40.0 * Math.sin((dy / 3.0) * pi)) * 2.0) / 3.0;
  dLat += ((160.0 * Math.sin((dy / 12.0) * pi) + 320.0 * Math.sin((dy * pi) / 30.0)) * 2.0) / 3.0;
  let dLon = 300.0 + dx + 2.0 * dy + 0.1 * dx * dx + 0.1 * dx * dy + 0.1 * Math.sqrt(Math.abs(dx));
  dLon += ((20.0 * Math.sin(6.0 * dx * pi) + 20.0 * Math.sin(2.0 * dx * pi)) * 2.0) / 3.0;
  dLon += ((20.0 * Math.sin(dx * pi) + 40.0 * Math.sin((dx / 3.0) * pi)) * 2.0) / 3.0;
  dLon += ((150.0 * Math.sin((dx / 12.0) * pi) + 300.0 * Math.sin((dx / 30.0) * pi)) * 2.0) / 3.0;
  const radLat = (lat / 180.0) * pi;
  let magic = Math.sin(radLat);
  magic = 1 - ee * magic * magic;
  const sqrtMagic = Math.sqrt(magic);
  dLat = (dLat * 180.0) / (((a * (1 - ee)) / (magic * sqrtMagic)) * pi);
  dLon = (dLon * 180.0) / ((a / sqrtMagic) * Math.cos(radLat) * pi);
  return [lon + dLon, lat + dLat];
}

function mercator(lon, lat, z) {
  const clamped = Math.max(-85.05112878, Math.min(85.05112878, lat));
  const scale = 256 * Math.pow(2, z);
  const x = ((lon + 180) / 360) * scale;
  const rad = (clamped * Math.PI) / 180;
  const y = (0.5 - Math.log(Math.tan(Math.PI / 4 + rad / 2)) / (2 * Math.PI)) * scale;
  return [x, y];
}

const tileBitmaps = new Map();
function loadTileBitmap(url) {
  if (tileBitmaps.has(url)) return tileBitmaps.get(url);
  const promise = fetch(url)
    .then(res => (res.ok ? res.blob() : null))
    .then(blob => (blob && typeof createImageBitmap === 'function' ? createImageBitmap(blob) : null))
    .catch(() => null);
  tileBitmaps.set(url, promise);
  if (tileBitmaps.size > 320) tileBitmaps.delete(tileBitmaps.keys().next().value);
  return promise;
}

function drawOfflineGrid(ctx, width, height, left, top, zoom, latitude) {
  const world = 256 * 2 ** zoom;
  const colors = getComputedStyle(document.documentElement);
  ctx.fillStyle = colors.getPropertyValue('--bg-pure');
  ctx.fillRect(0, 0, width, height);
  ctx.strokeStyle = colors.getPropertyValue('--text-secondary');
  ctx.fillStyle = ctx.strokeStyle;
  ctx.font = '10px ui-monospace, monospace';
  ctx.beginPath();
  for (let x = Math.ceil(left / 110) * 110 - left; x < width - 70; x += 110) {
    if (x < 44) continue;
    const longitude = (left + x) / world * 360 - 180;
    ctx.moveTo(x, 0); ctx.lineTo(x, height);
    ctx.fillText(`${longitude.toFixed(2)}°`, x + 4, 14);
  }
  for (let y = Math.ceil(top / 72) * 72 - top; y < height - 34; y += 72) {
    if (y < 24) continue;
    const lat = Math.atan(Math.sinh(Math.PI * (1 - 2 * (top + y) / world))) * 180 / Math.PI;
    ctx.moveTo(0, y); ctx.lineTo(width, y);
    ctx.fillText(`${lat.toFixed(2)}°`, 6, y - 4);
  }
  ctx.globalAlpha = 0.2;
  ctx.stroke();
  ctx.globalAlpha = 0.78;
  const metersPerPixel = 40075017 * Math.cos(latitude * Math.PI / 180) / world;
  const magnitude = 10 ** Math.floor(Math.log10(80 * metersPerPixel));
  const meters = [5, 2, 1].map(n => n * magnitude).find(n => n <= 80 * metersPerPixel) || 1000;
  const barW = meters / metersPerPixel;
  const start = width - 16 - barW;
  ctx.fillRect(start, height - 12, barW, 2);
  ctx.fillText(meters >= 1000 ? `${meters / 1000} km` : `${meters} m`, start, height - 16);
  ctx.globalAlpha = 1;
}

function slippyMap(options) {
  const { points = [], pins = [], stops = [], className = '', defaultHeight = 224,
    ariaLabel = t('地理地图', 'Map'), onSelectPin, onSelectStop, selectedPinId,
    showReplay = false, badgeText = '' } = options;
  const validPts = points.filter(p => p.length === 2 && p.every(Number.isFinite));
  const validPins = pins.filter(p => Number.isFinite(p.lon) && Number.isFinite(p.lat));
  const validStops = stops.filter(s => Number.isFinite(s.lon) && Number.isFinite(s.lat));
  const allRaw = [
    ...validPts,
    ...validPins.map(p => [p.lon, p.lat]),
    ...validStops.map(s => [s.lon, s.lat])
  ];
  if (!allRaw.length) return null;

  const container = el('div', `geo-map${className ? ` ${className}` : ''}`);
  container.style.height = `${defaultHeight}px`;
  container.setAttribute('aria-label', ariaLabel);

  if (badgeText) {
    const badge = el('span', 'float-pill', el('span', 'micro-dot emerald'), badgeText);
    badge.style.top = '10px';
    badge.style.left = '10px';
    container.append(badge);
  }

  const availableModes = () => {
    const list = [];
    if (localMapAssetsEnabled) list.push(['offline', t('离线矢量', 'Offline')]);
    if (localMapAssetsEnabled && onlineTilesEnabled) list.push(['vector-online', t('在线矢量', 'OpenFreeMap')]);
    if (onlineTilesEnabled) {
      list.push(['cn', t('中文清晰', 'CN Map')]);
      list.push(['voyager', t('暖纸全球', 'Global')]);
    }
    list.push(['grid', t('纯离线网格', 'Grid')]);
    return list;
  };
  const modes = availableModes();
  const modeValid = m => modes.some(([k]) => k === m);
  let activeMode = modeValid(state.mapMode) ? state.mapMode : modes[0][0];
  const isMapLibreMode = activeMode === 'offline' || activeMode === 'vector-online';

  const appendModeBar = (onSwitch) => {
    if (modes.length <= 1) return;
    const bar = el('div', 'map-mode-bar');
    for (const [key, lbl] of modes) {
      const btn = button(lbl, () => {
        state.mapMode = key;
        try { localStorage.setItem('boatmem_map_mode', key); } catch {}
        onSwitch(key);
      }, 'map-mode-btn', key === activeMode);
      bar.append(btn);
    }
    container.append(bar);
  };

  /* Path A: MapLibre GL JS (Local Offline PMTiles OR Proxied OpenFreeMap Online Vector!) */
  if (isMapLibreMode && localMapAssetsEnabled) {
    const host = el('div', 'maplibre-host');
    container.append(host);
    let mlMap = null;
    let activePin = selectedPinId;
    const pinMarkers = new Map();
    let replayFrame = 0;

    const stopMarkers = [];
    const addRouteAndMarkers = (engine) => {
      if (!mlMap || !container.isConnected) return;
      if (validPts.length >= 2) {
        const lineData = { type: 'Feature', geometry: { type: 'LineString', coordinates: validPts } };
        if (!mlMap.getSource('route')) {
          mlMap.addSource('route', { type: 'geojson', data: lineData, lineMetrics: true });
          mlMap.addLayer({
            id: 'route-casing', type: 'line', source: 'route',
            layout: { 'line-cap': 'round', 'line-join': 'round' },
            paint: { 'line-color': 'rgba(255,255,255,0.88)', 'line-width': 7.5 }
          });
          mlMap.addLayer({
            id: 'route-line', type: 'line', source: 'route',
            layout: { 'line-cap': 'round', 'line-join': 'round' },
            paint: {
              'line-width': 3.6,
              'line-gradient': ['interpolate', ['linear'], ['line-progress'], 0, '#e2953a', 0.55, '#4c8ae4', 1, '#2ba876']
            }
          });
          mlMap.addSource('runner', { type: 'geojson', data: { type: 'FeatureCollection', features: [] } });
          mlMap.addLayer({
            id: 'runner-dot', type: 'circle', source: 'runner',
            paint: { 'circle-radius': 6, 'circle-color': '#1e2128', 'circle-stroke-width': 2.5, 'circle-stroke-color': '#ffffff' }
          });
        }
      } else if (validPts.length === 1 && !validStops.length && !validPins.length) {
        if (!mlMap.getSource('single-pt')) {
          mlMap.addSource('single-pt', { type: 'geojson', data: { type: 'Feature', geometry: { type: 'Point', coordinates: validPts[0] } } });
          mlMap.addLayer({ id: 'single-halo', type: 'circle', source: 'single-pt', paint: { 'circle-radius': 14, 'circle-color': 'rgba(43,168,118,0.22)' } });
          mlMap.addLayer({ id: 'single-dot', type: 'circle', source: 'single-pt', paint: { 'circle-radius': 6, 'circle-color': '#2ba876', 'circle-stroke-width': 2.5, 'circle-stroke-color': '#ffffff' } });
        }
      }
      if (stopMarkers.length === 0) {
        for (const stop of validStops.slice(0, 6)) {
          const node = el('button', 'ml-stop-bubble', el('span', 'micro-dot emerald'), stop.label);
          node.type = 'button';
          node.title = `${stop.start_time}–${stop.end_time} ${stop.label}`;
          node.addEventListener('click', ev => { ev.stopPropagation(); onSelectStop?.(stop); });
          stopMarkers.push(new engine.maplibregl.Marker({ element: node, anchor: 'bottom' }).setLngLat([stop.lon, stop.lat]).addTo(mlMap));
        }
      }
      if (pinMarkers.size === 0) {
        for (const place of validPins) {
          const kind = place.visit_kind || (place.visit_days > 0 ? 'stay' : 'mention');
          const node = el('div', `ml-pin ${kind}${place.place_id === activePin ? ' selected' : ''}`,
            el('span', 'ml-pin-dot'), el('span', 'ml-pin-label', place.name));
          node.role = 'button';
          node.tabIndex = 0;
          node.title = [place.name, place.subtitle, place.visit_days != null && t(`${place.visit_days} 天`, `${place.visit_days} days`)].filter(Boolean).join(' · ');
          const pick = () => {
            activePin = place.place_id;
            for (const [id, markerEl] of pinMarkers) markerEl.classList.toggle('selected', id === activePin);
            onSelectPin?.(place);
          };
          node.addEventListener('click', pick);
          node.addEventListener('keydown', e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); pick(); } });
          new engine.maplibregl.Marker({ element: node, anchor: 'center' }).setLngLat([place.lon, place.lat]).addTo(mlMap);
          pinMarkers.set(place.place_id, node);
        }
      }
    };

    const fitAll = () => {
      if (!mlMap) return;
      if (allRaw.length === 1) {
        mlMap.jumpTo({ center: allRaw[0], zoom: 12.5 });
      } else {
        const lons = allRaw.map(p => p[0]);
        const lats = allRaw.map(p => p[1]);
        const pad = validPins.length ? 52 : 36;
        mlMap.fitBounds([[Math.min(...lons), Math.min(...lats)], [Math.max(...lons), Math.max(...lats)]],
          { padding: pad, maxZoom: 13.5, duration: 0 });
      }
    };

    const styleForMode = (manifest, dark) => {
      if (activeMode === 'vector-online') {
        const origin = window.location.origin;
        return `${origin}/api/map_proxy/openfreemap/styles/${dark ? 'dark' : 'positron'}`;
      }
      return buildMemoirMapStyle(manifest, dark);
    };

    loadLocalMapEngine().then(engine => {
      if (!engine || !container.isConnected) return;
      const dark = document.documentElement.dataset.theme === 'charcoal';
      const lons = allRaw.map(p => p[0]);
      const lats = allRaw.map(p => p[1]);
      const center = [(Math.min(...lons) + Math.max(...lons)) / 2, (Math.min(...lats) + Math.max(...lats)) / 2];
      try {
        mlMap = new engine.maplibregl.Map({
          container: host,
          style: styleForMode(engine.manifest, dark),
          center,
          zoom: validPins.length > 1 ? 5.5 : 12,
          attributionControl: false,
          dragRotate: false,
          pitchWithRotate: false,
          localIdeographFontFamily: '"PingFang SC", "SF Pro SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif'
        });
      } catch {
        if (onlineTilesEnabled) {
          state.mapMode = zh ? 'cn' : 'voyager';
          const alt = slippyMap(options);
          if (alt && container.parentNode) container.replaceWith(alt);
          return;
        }
        host.replaceChildren(el('div', 'muted small', t('当前浏览器未启用 WebGL，可切换其他底图或查看城市列表。', 'WebGL unavailable for vector map.')));
        return;
      }
      liveMapInstances.add(mlMap);
      mlMap.on('load', () => {
        fitAll();
        addRouteAndMarkers(engine);
      });
      mlMap.on('style.load', () => addRouteAndMarkers(engine));
      container.redrawMap = () => {
        if (!mlMap || !container.isConnected) return;
        const isDark = document.documentElement.dataset.theme === 'charcoal';
        mlMap.setStyle(styleForMode(engine.manifest, isDark));
      };
      container.setSelectedPin = (id, centerPin = false) => {
        activePin = id;
        for (const [pid, markerEl] of pinMarkers) markerEl.classList.toggle('selected', pid === id);
        if (centerPin && mlMap) {
          const pin = validPins.find(p => p.place_id === id);
          if (pin) mlMap.flyTo({ center: [pin.lon, pin.lat], zoom: Math.max(mlMap.getZoom(), 8.5), duration: 480 });
        }
      };
    });

    const controls = el('div', 'map-controls',
      button('+', () => mlMap?.zoomIn({ duration: 220 }), 'map-ctrl-btn'),
      button('−', () => mlMap?.zoomOut({ duration: 220 }), 'map-ctrl-btn'),
      button('⌂', () => fitAll(), 'map-ctrl-btn'));
    container.append(controls);
    appendModeBar(() => {
      if (mlMap) { try { mlMap.remove(); } catch {} liveMapInstances.delete(mlMap); }
      const next = slippyMap(options);
      if (next && container.parentNode) container.replaceWith(next);
    });

    if (showReplay && validPts.length >= 2) {
      const replayLabel = el('span', '', t('▶ 回放轨迹', '▶ Replay'));
      const replayBtn = button('', () => {
        if (!mlMap || !mlMap.getSource('runner')) return;
        cancelAnimationFrame(replayFrame);
        replayLabel.textContent = t('回放中…', 'Replaying…');
        const t0 = performance.now();
        const tick = now => {
          if (!mlMap || !container.isConnected) return;
          const prog = Math.min(1, (now - t0) / 2200);
          const idxFloat = prog * (validPts.length - 1);
          const i = Math.min(validPts.length - 2, Math.floor(idxFloat));
          const frac = idxFloat - i;
          const pt = [
            validPts[i][0] + (validPts[i + 1][0] - validPts[i][0]) * frac,
            validPts[i][1] + (validPts[i + 1][1] - validPts[i][1]) * frac
          ];
          mlMap.getSource('runner').setData({ type: 'Feature', geometry: { type: 'Point', coordinates: pt } });
          if (prog < 1) replayFrame = requestAnimationFrame(tick);
          else {
            replayLabel.textContent = t('▶ 回放轨迹', '▶ Replay');
            setTimeout(() => mlMap?.getSource('runner')?.setData({ type: 'FeatureCollection', features: [] }), 450);
          }
        };
        replayFrame = requestAnimationFrame(tick);
      }, 'float-pill');
      replayBtn.prepend(el('span', 'micro-dot amber'));
      replayBtn.append(replayLabel);
      replayBtn.style.bottom = '10px';
      replayBtn.style.right = '10px';
      container.append(replayBtn);
    }

    container.append(el('span', 'map-attrib', activeMode === 'vector-online'
      ? t('OpenFreeMap 在线矢量 · 仅代理公共瓦片，原话与轨迹留本地', 'OpenFreeMap online vector · local proxy only')
      : t('本地离线矢量底图 · 零外网请求', 'Offline vector map · local only')));
    return container;
  }

  /* Path B: Zero-Download Online Retina Tiles (AMap CN / Carto Voyager) or Offline Grid */
  const canvas = document.createElement('canvas');
  canvas.className = 'tile-canvas';
  canvas.setAttribute('aria-hidden', 'true');
  const overlay = svg('svg', { class: 'geo-overlay', role: validPins.length ? 'group' : 'img', 'aria-label': ariaLabel });
  container.append(canvas, overlay);
  const tooltip = el('div', 'map-pin-tip');
  tooltip.hidden = true;
  container.append(tooltip);
  let camera, viewport, drag, moveFrame, frame, drawGen = 0, activePin = selectedPinId;
  let currentTrack = null, currentRunner = null, suppressClick = false;
  const useOnline = onlineTilesEnabled && (activeMode === 'cn' || activeMode === 'voyager');
  const projectCoord = ([lon, lat]) => useOnline && activeMode === 'cn' ? wgs84ToGcj02(lon, lat) : [lon, lat];

  function computeFit(width, height) {
    const projected = allRaw.map(projectCoord);
    const lons = projected.map(p => p[0]), lats = projected.map(p => p[1]);
    const minLon = Math.min(...lons), maxLon = Math.max(...lons), minLat = Math.min(...lats), maxLat = Math.max(...lats);
    let baseZ = 13;
    if (Math.abs(maxLon - minLon) > 1e-4 || Math.abs(maxLat - minLat) > 1e-4) {
      for (let z = 14; z >= 3; z--) {
        const [x1, y1] = mercator(minLon, maxLat, z), [x2, y2] = mercator(maxLon, minLat, z);
        if (Math.abs(x2 - x1) <= Math.max(80, width - 84) && Math.abs(y2 - y1) <= Math.max(60, height - 76)) { baseZ = z; break; }
        baseZ = 3;
      }
    }
    const [x, y] = mercator((minLon + maxLon) / 2, (minLat + maxLat) / 2, baseZ);
    return { x, y, z: baseZ };
  }

  function tileUrl(mode, z, tx, ty) {
    const n = 1 << z;
    if (ty < 0 || ty >= n) return '';
    const wx = ((tx % n) + n) % n;
    if (mode === 'cn') return `/api/map_tile/cn/${z}/${wx}/${ty}`;
    const dark = document.documentElement.dataset.theme === 'charcoal';
    return `/api/map_tile/${dark ? 'clean-dark' : 'voyager'}/${z}/${wx}/${ty}`;
  }

  function redraw() {
    cancelAnimationFrame(frame);
    const gen = ++drawGen;
    const width = Math.max(240, Math.round(container.clientWidth || 480));
    const height = Math.max(140, Math.round(container.clientHeight || defaultHeight));
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    viewport = camera || computeFit(width, height);
    const { x: cx, y: cy, z } = viewport;
    const cLat = Math.atan(Math.sinh(Math.PI * (1 - 2 * cy / (256 * 2 ** z)))) * 180 / Math.PI;
    const topLeftX = cx - width / 2, topLeftY = cy - height / 2;
    canvas.className = useOnline ? `tile-canvas style-${activeMode}` : 'tile-canvas';
    if (canvas.width !== Math.round(width * dpr) || canvas.height !== Math.round(height * dpr)) {
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
    }
    const ctx = canvas.getContext('2d');
    if (ctx) {
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);
      if (!useOnline) {
        drawOfflineGrid(ctx, width, height, topLeftX, topLeftY, z, Math.min(85, Math.max(-85, cLat)));
      } else {
        for (let tx = Math.floor(topLeftX / 256); tx <= Math.floor((topLeftX + width) / 256); tx++) {
          for (let ty = Math.floor(topLeftY / 256); ty <= Math.floor((topLeftY + height) / 256); ty++) {
            const src = tileUrl(activeMode, z, tx, ty);
            if (!src) continue;
            const dx = Math.round(tx * 256 - topLeftX), dy = Math.round(ty * 256 - topLeftY);
            loadTileBitmap(src).then(bmp => { if (bmp && gen === drawGen && canvas.isConnected) ctx.drawImage(bmp, dx, dy, 256, 256); });
          }
        }
      }
    }
    overlay.setAttribute('viewBox', `0 0 ${width} ${height}`);
    overlay.replaceChildren();
    const toScreen = ([lon, lat]) => {
      const [plon, plat] = projectCoord([lon, lat]);
      const [mx, my] = mercator(plon, plat, z);
      return [mx - topLeftX, my - topLeftY];
    };
    const routeCoords = validPts.map(toScreen);
    if (routeCoords.length >= 2) {
      const dAttr = smoothPath(routeCoords);
      overlay.append(svg('path', { d: dAttr, fill: 'none', stroke: 'rgba(255,255,255,0.88)', 'stroke-width': '7', 'stroke-linecap': 'round' }));
      currentTrack = svg('path', { d: dAttr, fill: 'none', stroke: '#2ba876', 'stroke-width': '3.2', 'stroke-linecap': 'round' });
      overlay.append(currentTrack);
      const startPt = routeCoords[0], endPt = routeCoords.at(-1);
      overlay.append(
        svg('circle', { cx: startPt[0].toFixed(1), cy: startPt[1].toFixed(1), r: '5', fill: '#fff', stroke: '#e2953a', 'stroke-width': '2.5' }),
        svg('circle', { cx: endPt[0].toFixed(1), cy: endPt[1].toFixed(1), r: '6', fill: '#2ba876', stroke: '#fff', 'stroke-width': '2.5' })
      );
      currentRunner = svg('circle', { cx: startPt[0].toFixed(1), cy: startPt[1].toFixed(1), r: '5.5', fill: 'var(--obsidian)', stroke: '#fff', 'stroke-width': '2', opacity: '0' });
      overlay.append(currentRunner);
    } else if (routeCoords.length === 1) {
      const [sx, sy] = routeCoords[0];
      overlay.append(
        svg('circle', { cx: sx.toFixed(1), cy: sy.toFixed(1), r: '13', fill: 'rgba(43,168,118,0.2)' }),
        svg('circle', { cx: sx.toFixed(1), cy: sy.toFixed(1), r: '6', fill: '#2ba876', stroke: '#fff', 'stroke-width': '2.5' })
      );
    }
    for (const place of validPins) {
      const [px, py] = toScreen([place.lon, place.lat]);
      const isSel = place.place_id === activePin;
      const kind = place.visit_kind || (place.visit_days > 0 ? 'stay' : 'mention');
      const g = svg('g', { role: 'button', tabindex: '0', 'aria-label': place.name, 'data-place': place.place_id, class: isSel ? 'selected' : '' });
      if (isSel) g.append(svg('circle', { cx: px.toFixed(1), cy: py.toFixed(1), r: '13', fill: 'rgba(43,168,118,0.22)' }));
      g.append(svg('circle', {
        cx: px.toFixed(1), cy: py.toFixed(1), r: isSel ? '7.5' : '6',
        fill: kind === 'transit' ? '#fff' : (kind === 'mention' ? '#4c8ae4' : '#2ba876'),
        stroke: kind === 'transit' ? '#e2953a' : '#fff', 'stroke-width': '2.5'
      }));
      const lbl = svg('text', { class: 'pin-label', x: (px > width - 86 ? px - 11 : px + 11).toFixed(1), y: (py + 4).toFixed(1), 'text-anchor': px > width - 86 ? 'end' : 'start' });
      lbl.textContent = place.name;
      g.append(lbl);
      g.addEventListener('click', () => { activePin = place.place_id; onSelectPin ? onSelectPin(place) : redraw(); });
      overlay.append(g);
    }
  }

  function move(x, y, z) {
    const world = 256 * 2 ** z;
    camera = { x: Math.max(0, Math.min(world, x)), y: Math.max(0, Math.min(world, y)), z };
    redraw();
  }
  function zoomBy(step) {
    if (!viewport) return;
    const next = Math.max(3, Math.min(16, viewport.z + step));
    if (next === viewport.z) return;
    const ratio = 2 ** (next - viewport.z);
    move(viewport.x * ratio, viewport.y * ratio, next);
  }
  const controls = el('div', 'map-controls',
    button('+', () => zoomBy(1), 'map-ctrl-btn'),
    button('−', () => zoomBy(-1), 'map-ctrl-btn'),
    button('⌂', () => { camera = null; redraw(); }, 'map-ctrl-btn'));
  container.append(controls);
  appendModeBar(() => {
    const next = slippyMap(options);
    if (next && container.parentNode) container.replaceWith(next);
  });
  container.append(el('span', 'map-attrib', useOnline
    ? t('在线底图 · 仅本机代理公共瓦片，原话、人物与轨迹全留本地', 'Online tiles via local proxy · personal data stays local')
    : t('纯离线隐私视图 · 零外网请求', 'Offline privacy view · zero network')));
  container.addEventListener('pointerdown', e => {
    if (e.button !== 0 || e.target.closest('button') || !viewport) return;
    suppressClick = false;
    drag = { id: e.pointerId, startX: e.clientX, startY: e.clientY, origin: viewport };
  });
  container.addEventListener('pointermove', e => {
    if (e.pointerId !== drag?.id) return;
    const dx = e.clientX - drag.startX, dy = e.clientY - drag.startY;
    if (!suppressClick && Math.hypot(dx, dy) < 5) return;
    suppressClick = true;
    cancelAnimationFrame(moveFrame);
    moveFrame = requestAnimationFrame(() => move(drag.origin.x - dx, drag.origin.y - dy, drag.origin.z));
  });
  for (const ev of ['pointerup', 'pointercancel']) container.addEventListener(ev, () => { drag = null; });
  container.setSelectedPin = (id) => { activePin = id; redraw(); };
  container.redrawMap = redraw;
  requestAnimationFrame(redraw);
  if (typeof ResizeObserver !== 'undefined') {
    const ro = new ResizeObserver(() => { if (!container.isConnected) ro.disconnect(); else redraw(); });
    ro.observe(container);
  }
  return container;
}

function smoothPath(pts) {
  if (!pts.length) return '';
  if (pts.length === 1) return `M${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
  let d = `M${pts[0][0].toFixed(1)} ${pts[0][1].toFixed(1)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[Math.max(0, i - 1)], p1 = pts[i], p2 = pts[i + 1], p3 = pts[Math.min(pts.length - 1, i + 2)];
    d += ` C${(p1[0] + (p2[0] - p0[0]) / 6).toFixed(1)} ${(p1[1] + (p2[1] - p0[1]) / 6).toFixed(1)}, ${(p2[0] - (p3[0] - p1[0]) / 6).toFixed(1)} ${(p2[1] - (p3[1] - p1[1]) / 6).toFixed(1)}, ${p2[0].toFixed(1)} ${p2[1].toFixed(1)}`;
  }
  return d;
}

function sleepHours(minutes) {
  if (minutes == null || !Number.isFinite(Number(minutes))) return null;
  return Math.round((Number(minutes) / 60) * 10) / 10;
}

/* ==========================================================================
   Health Trends Drawer (opened on demand from compact vitals pill)
   ========================================================================== */
function openHealthDrawer(days, first) {
  openEvidence(t('健康与节律趋势', 'Health & rhythm trends'), async () => [healthChart(days, first)]);
}

function healthChart(days, first) {
  const metrics = [
    ['sleep_hours', t('睡眠', 'Sleep'), 'h', j => sleepHours(j.sleep_minutes)],
    ['resting_hr', t('静息心率', 'Resting HR'), 'bpm', j => j.vitals?.resting_hr],
    ['hrv_ms', 'HRV', 'ms', j => j.vitals?.hrv_ms],
    ['steps', t('步数', 'Steps'), t('步', 'steps'), j => j.steps],
    ['active_kcal', t('活动能耗', 'Active energy'), 'kcal', j => j.vitals?.active_kcal],
    ['spo2_pct', t('血氧', 'SpO₂'), '%', j => j.vitals?.spo2_pct]
  ];
  const panel = el('section', 'health-trends');
  const body = el('div');
  const controls = el('div', 'mini-seg');
  let response, serial = 0;
  const selectors = workbenchSelectors(first);
  const fallback = days.filter(d => d.journal).slice().reverse().map(d => {
    const values = {};
    for (const [key, , , read] of metrics) {
      const value = read(d.journal);
      if (Number.isFinite(value)) values[key] = { mean: value, min: value, max: value, days: 1 };
    }
    return { bucket: d.date, first_date: d.date, last_date: d.date, metrics: values };
  });
  function draw() {
    if (!response) return;
    const [key, label, suffix] = metrics.find(([id]) => id === state.vitalMetric);
    const useFallback = response.overlay_status === 'absent';
    const points = useFallback ? fallback : response.points;
    const daily = useFallback || response.span.bucket_unit === 'day';
    const values = points.filter(p => p.metrics[key]);
    body.replaceChildren();
    if (!values.length) { body.append(empty()); return; }
    const baseline = response.baseline_60d?.[key];
    const hasBaseline = baseline?.sample_count > 0;
    const domain = values.map(p => p.metrics[key].mean);
    if (hasBaseline) domain.push(baseline.p25, baseline.p75, baseline.mean);
    const min = Math.min(...domain), max = Math.max(...domain);
    const y = val => max === min ? 52 : 88 - 74 * (val - min) / (max - min);
    const start = Date.parse(points[0].first_date), end = Date.parse(points.at(-1).first_date);
    const x = p => end === start ? 220 : 12 + 416 * (Date.parse(p.first_date) - start) / (end - start);
    const chart = svg('svg', { viewBox: '0 0 440 106', class: 'health-plot', role: 'group', 'aria-label': label });
    if (hasBaseline) chart.append(
      svg('rect', { x: 12, y: y(baseline.p75), width: 416, height: Math.max(1, y(baseline.p25) - y(baseline.p75)), class: 'baseline-band' }),
      svg('line', { x1: 12, x2: 428, y1: y(baseline.mean), y2: y(baseline.mean), class: 'baseline-mean' })
    );
    chart.append(svg('polyline', { points: values.map(p => [x(p), y(p.metrics[key].mean)].join(',')).join(' '), class: 'health-line' }));
    const readout = el('div', 'trend-readout');
    const describe = p => {
      const stat = p.metrics[key];
      const delta = hasBaseline ? stat.mean - baseline.mean : null;
      readout.replaceChildren(time(p.bucket), el('strong', '', `${unit(stat.mean)} ${suffix}`),
        ...[delta != null && small(`${t('较60日均值', 'vs 60d')} ${delta > 0 ? '+' : ''}${unit(delta)} ${suffix}`)].filter(Boolean));
    };
    for (const p of values) {
      const point = svg('circle', { cx: x(p), cy: y(p.metrics[key].mean), r: 3.2, tabindex: 0, role: daily ? 'button' : 'img' });
      point.addEventListener('pointerenter', () => describe(p));
      if (daily) point.addEventListener('click', () => { evidenceDialog.close(); view('river', p.first_date); });
      chart.append(point);
    }
    describe(values.at(-1));
    body.append(chart, readout);
    if (hasBaseline) body.append(small(t(`60日基线（虚线为均值，阴影为四分位区间，${baseline.sample_count} 天）`, `60d baseline · ${baseline.sample_count} days`)));
  }
  async function load(range) {
    state.healthRange = range;
    const version = ++serial;
    for (const child of controls.children) child.setAttribute('aria-pressed', child.value === range);
    body.replaceChildren(loading());
    try {
      const data = await post(wb + 'health_trends', { range }, selectors);
      if (version === serial) { response = data; draw(); }
    } catch (error) {
      if (version === serial) body.replaceChildren(errorState(error, () => load(range)));
    }
  }
  for (const [range, label] of [['30d', t('30天', '30d')], ['90d', t('90天', '90d')], ['1y', t('1年', '1y')], ['10y', t('10年', '10y')]]) {
    const control = button(label, () => load(range));
    control.value = range;
    controls.append(control);
  }
  panel.append(el('div', 'hero-head', el('h2', '', t('健康趋势', 'Health trends')), controls),
    select(t('指标', 'Metric'), metrics.map(([k, lbl]) => [k, lbl]), state.vitalMetric, id => { state.vitalMetric = id; draw(); }), body);
  load(state.healthRange);
  return panel;
}

/* ==========================================================================
   Page 1: Memoir Timeline (长卷时间线) — Progressive 3-Level Drill-Down
   ========================================================================== */

function experienceCard(exp, { defaultOpen = false } = {}) {
  const [ico, catZh, catEn] = CAT_LABELS[exp.category] || CAT_LABELS.life;
  const quotes = array(exp.evidence);
  const card = el('div', `exp-card${defaultOpen ? ' is-open' : ''}`);
  const evidenceWrap = el('div', 'exp-evidence');
  evidenceWrap.hidden = !defaultOpen;
  const drillCue = el('span', 'exp-drill-cue', quotes.length
    ? t(`分钟原话 (${quotes.length}) ${defaultOpen ? '▴' : '▾'}`, `Quotes (${quotes.length}) ${defaultOpen ? '▴' : '▾'}`)
    : (exp.summary ? '' : ''));

  function renderQuotes() {
    if (evidenceWrap.childNodes.length || !quotes.length) return;
    for (const q of quotes) {
      evidenceWrap.append(el('div', 'quote-row',
        el('div', 'quote-row-meta', time(q.time), el('span', '', sourceLabel(q.source)), q.speaker && el('strong', '', q.speaker)),
        el('div', 'quote-row-text', q.text,
          q.occurrence_id && el('div', '', link(t('核验上下文', 'Verify'), () => showQuote({ occurrence_id: q.occurrence_id }))))));
    }
  }
  if (defaultOpen) renderQuotes();

  const toggle = () => {
    if (!quotes.length) return;
    const open = evidenceWrap.hidden;
    if (open) renderQuotes();
    evidenceWrap.hidden = !open;
    card.classList.toggle('is-open', open);
    drillCue.textContent = t(`分钟原话 (${quotes.length}) ${open ? '▴' : '▾'}`, `Quotes (${quotes.length}) ${open ? '▴' : '▾'}`);
  };

  const timeRange = exp.end_time && exp.end_time !== exp.time ? `${exp.time}–${exp.end_time}` : exp.time;
  const head = el('button', 'exp-head-btn',
    el('div', 'exp-head-left',
      el('div', 'exp-meta-row',
        time(timeRange),
        el('span', `exp-cat ${exp.category}`, `${ico} ${t(catZh, catEn)}`),
        exp.place && el('span', 'source-chip', `📍 ${exp.place}`),
        ...array(exp.sources).map(s => el('span', 'source-chip', sourceLabel(s)))),
      el('div', 'exp-title', exp.title),
      exp.summary && el('div', 'exp-summary', exp.summary)),
    drillCue);
  head.type = 'button';
  head.addEventListener('click', toggle);
  card.append(head);

  if (array(exp.people).length) {
    card.append(el('div', 'exp-people-row',
      ...exp.people.map(name => button(name, ev => { ev.stopPropagation(); view('people', name); }, 'person-pill'))));
  }
  if (quotes.length) card.append(evidenceWrap);
  return card;
}

const NOISE_EXP_RE = /说话人\s*\d|声音\s*\d|地点\s*\d|旁边讨论|旁边两人|自语|无明确内容|欢迎光临/;
function pickDayHighlights(exps, limit = 3) {
  if (exps.length <= limit) return exps;
  const score = (e, idx) => {
    let s = 0;
    if (e.category === 'travel') s += 40;
    else if (e.category === 'life') s += 30;
    else if (e.category === 'work') s += 16;
    if (array(e.people).length) s += 14;
    if (array(e.sources).length >= 2) s += 12;
    if (array(e.evidence).length >= 3) s += 8;
    const hr = Number(String(e.time || '12').slice(0, 2));
    if (Number.isFinite(hr) && hr >= 7 && hr <= 22) s += 10;
    if (NOISE_EXP_RE.test(`${e.title || ''} ${e.summary || ''}`)) s -= 35;
    if (String(e.title || '').includes('bot')) s -= 22;
    return s - idx * 0.01;
  };
  const ranked = exps.map((e, idx) => ({ e, idx, sc: score(e, idx) }))
    .sort((a, b) => b.sc - a.sc)
    .slice(0, limit)
    .sort((a, b) => a.idx - b.idx);
  return ranked.map(x => x.e);
}

function dayRow(data, index) {
  const journal = data.journal || {};
  const allMemories = array(data.memories);
  const sysMemories = array(data.system_memories);
  const allExperiences = array(journal.experiences);
  const rawSegments = array(journal.segments);

  // Filter experiences & memories by the active Memoir lens ('life' default vs 'work' vs 'all')
  const matchLens = cat => {
    if (state.riverLens === 'all') return true;
    if (state.riverLens === 'work') return cat === 'work' || cat === 'system';
    // Default 'life': life + travel + important work (hide pure system dev logs)
    return cat !== 'system';
  };

  const activeExps = allExperiences.filter(e => !e.collapsed && matchLens(e.category));
  const leisureExps = allExperiences.filter(e => e.collapsed);
  const filteredMemories = allMemories.filter(m => matchLens(classifyMemory(m)));
  const hiddenSysCount = sysMemories.length + allMemories.filter(m => classifyMemory(m) === 'system').length;

  // Build curated Level-1 key experiences: combine woven experiences + top unique memories if experiences are sparse
  const fallbackItems = !activeExps.length && rawSegments.length
    ? rawSegments.slice(0, 5).map(s => ({
      id: s.id, time: s.time, end_time: s.end_time, title: s.title, summary: s.summary,
      category: 'life', sources: [s.source || t('日志', 'Journal')], people: array(s.people),
      place: journal.cities_label?.split(' → ')[0] || null, collapsed: false,
      evidence: s.quote ? [{ time: s.time, source: s.source || t('日志', 'Journal'), text: s.quote }] : []
    }))
    : [];
  const primaryExps = activeExps.length ? activeExps : fallbackItems;
  const isExpanded = expandedDays.has(data.date) || (state.riverDate && state.riverDate === data.date);

  const card = el('article', `surface day${isExpanded ? ' is-expanded' : ''}`);
  const expandPill = el('span', 'day-expand-pill', isExpanded ? t('收起详情 ▴', 'Collapse ▴') : t('展开当天 ▾', 'Expand day ▾'));

  const sleepH = sleepHours(journal.sleep_minutes);
  const quickMeta = [
    journal.cities_label,
    journal.distance_km != null && journal.distance_km >= 0.5 ? `${unit(journal.distance_km)} km` : null
  ].filter(Boolean);

  const headBtn = el('button', 'day-card-head',
    el('div', 'day-date-group',
      el('span', 'day-date-main', data.date || t('日期未记录', 'Undated')),
      journal.weekday && small(journal.weekday),
      ...quickMeta.map(m => el('span', 'source-chip', m))),
    el('div', 'day-head-right', expandPill));
  headBtn.type = 'button';
  headBtn.setAttribute('aria-expanded', String(isExpanded));
  card.append(headBtn);

  // Level-1 Curated Key Experiences (top 3 narrative moments when collapsed; full timeline when expanded)
  const previewList = el('div', 'exp-list');
  const detailZone = el('div', 'day-detail-zone');
  detailZone.hidden = !isExpanded;

  function populatePreview(expanded) {
    previewList.replaceChildren();
    const slice = expanded ? primaryExps : pickDayHighlights(primaryExps, 3);
    if (slice.length) {
      for (const exp of slice) previewList.append(experienceCard(exp));
      if (!expanded && primaryExps.length > slice.length) {
        previewList.append(link(t(`还有 ${primaryExps.length - slice.length} 件当日经历，点击展开全部 ▾`, `+ ${primaryExps.length - slice.length} more experiences ▾`), toggleDay));
      }
    } else if (filteredMemories.length) {
      const memSlice = expanded ? filteredMemories : filteredMemories.slice(0, 3);
      for (const m of memSlice) previewList.append(memory(m, { compact: true }));
      if (!expanded && filteredMemories.length > 3) {
        previewList.append(link(t(`还有 ${filteredMemories.length - 3} 条当日记忆，点击展开 ▾`, `+ ${filteredMemories.length - 3} more memories ▾`), toggleDay));
      }
    } else if (journal.summary) {
      previewList.append(el('p', 'day-headline', journal.summary));
    } else if (hiddenSysCount > 0 && state.riverLens === 'life') {
      previewList.append(small(t(`当日暂无生活经历记录（另有 ${hiddenSysCount} 条系统/开发记录已折叠，可切至「全部」查看）。`, `${hiddenSysCount} system records folded.`)));
    } else {
      previewList.append(small(t('当天暂未采集到可展示的重点事件。', 'No key events recorded yet.')));
    }
  }
  populatePreview(isExpanded);
  card.append(previewList);

  // Collapsed passive TV / short-video pills (never polluting headlines or quotes!)
  if (leisureExps.length) {
    const strip = el('div', 'leisure-strip');
    for (const item of leisureExps) {
      const chip = button(`🎬 ${item.title} (${item.time}–${item.end_time || ''})`, () => {
        chip.title = item.summary || '';
        openEvidence(item.title, async () => [
          el('div', 'meta', time(`${data.date} ${item.time}–${item.end_time || ''}`), item.place && el('span', 'source-chip', `📍 ${item.place}`)),
          el('p', '', item.summary || t('看剧/刷视频时段已自动精简，未收录剧情对白。', 'Passive media watching folded.'))
        ]);
      }, 'leisure-chip');
      strip.append(chip);
    }
    card.append(strip);
  }

  // Inline compact warm-paper map directly visible for days with significant movement (>= 1 km) or top 2 days
  const routePts = array(journal.route_points).filter(p => p.length === 2 && p.every(Number.isFinite));
  const routeStops = array(journal.route_stops);
  let inlineMapBuilt = false;
  const mapWrap = el('div', 'day-part');
  const buildMap = () => {
    if (inlineMapBuilt || !routePts.length) return;
    inlineMapBuilt = true;
    const m = slippyMap({
      points: routePts,
      stops: routeStops,
      className: 'inline-route',
      defaultHeight: 196,
      ariaLabel: t(`${data.date} 当日轨迹地图`, `${data.date} route map`),
      showReplay: routePts.length >= 2,
      badgeText: journal.cities_label || '',
      onSelectStop: stop => {
        if (!expandedDays.has(data.date)) toggleDay();
      }
    });
    if (m) mapWrap.append(m);
  };
  if (routePts.length && ((journal.distance_km != null && journal.distance_km >= 1.5) || index === 0 || isExpanded)) {
    buildMap();
    card.append(mapWrap);
  }

  // Level-2 Expanded Detail Zone (on-demand per day, keeping scroll anchored!)
  let detailPopulated = false;
  function populateDetail() {
    if (detailPopulated) return;
    detailPopulated = true;
    if (routePts.length && !inlineMapBuilt) {
      buildMap();
      detailZone.append(mapWrap);
    }
    // Daily activity ribbon & vitals pills
    const parts = array(journal.ribbon_segments);
    if (parts.length) {
      const ribbon = el('div', 'ribbon');
      for (const part of parts) {
        const seg = el('span');
        seg.dataset.kind = part.kind;
        seg.title = `${part.start}–${part.end} ${part.label}`;
        seg.style.flexGrow = Math.max(0, Number(part.pct)) || 0;
        ribbon.append(seg);
      }
      detailZone.append(el('div', 'day-sub-heading', t('全天节律带', 'Daily rhythm')), ribbon);
    }
    // Ledger memories for this day (clean, deduplicated from woven experiences)
    if (filteredMemories.length && activeExps.length) {
      const memDetails = el('details', '',
        el('summary', '', t(`当日归档记忆（${filteredMemories.length} 条）`, `Archived memories (${filteredMemories.length})`)),
        ...filteredMemories.slice(0, 25).map(m => memory(m, { compact: true })));
      detailZone.append(memDetails);
    }
    // Raw chat messages
    if (array(journal.raw_messages).length) {
      const msgDetails = el('details', '',
        el('summary', '', t(`当日多源原始消息（${journal.raw_messages.length} 条）`, `Raw messages (${journal.raw_messages.length})`)));
      msgDetails.addEventListener('toggle', () => {
        if (!msgDetails.open || msgDetails.childNodes.length > 1) return;
        for (const msg of journal.raw_messages) {
          msgDetails.append(el('div', 'quote-row',
            el('div', 'quote-row-meta', time(msg.time), el('span', '', sourceLabel(msg.channel)), el('strong', '', msg.speaker)),
            el('div', 'quote-row-text', msg.text)));
        }
      });
      detailZone.append(msgDetails);
    }
    // Folded system/AI records (if hidden by default lens)
    const sysOnly = [...sysMemories, ...allMemories.filter(m => classifyMemory(m) === 'system')];
    if (sysOnly.length && state.riverLens === 'life') {
      const sysDetails = el('details', '',
        el('summary', '', t(`系统与开发记录（${sysOnly.length} 条，已折叠）`, `System records (${sysOnly.length})`)),
        ...sysOnly.slice(0, 20).map(m => memory(m, { compact: true })));
      detailZone.append(sysDetails);
    }
  }
  if (isExpanded) populateDetail();
  card.append(detailZone);

  function toggleDay() {
    const topBefore = card.getBoundingClientRect().top;
    const nextOpen = detailZone.hidden;
    if (nextOpen) {
      expandedDays.add(data.date);
      populateDetail();
    } else {
      expandedDays.delete(data.date);
    }
    detailZone.hidden = !nextOpen;
    card.classList.toggle('is-expanded', nextOpen);
    headBtn.setAttribute('aria-expanded', String(nextOpen));
    expandPill.textContent = nextOpen ? t('收起详情 ▴', 'Collapse ▴') : t('展开当天 ▾', 'Expand day ▾');
    populatePreview(nextOpen);
    // Keep scroll anchor rock-solid
    const drift = card.getBoundingClientRect().top - topBefore;
    if (Math.abs(drift) > 2) window.scrollBy(0, drift);
  }
  headBtn.addEventListener('click', toggleDay);

  // Left companion micro-rail (city + sleep bar + steps)
  const microBio = [
    sleepH != null ? t(`睡 ${sleepH}h`, `${sleepH}h`) : null,
    journal.steps != null && journal.steps > 0 ? t(`${unit(journal.steps)} 步`, `${unit(journal.steps)}`) : null
  ].filter(Boolean);
  const rest = el('div', 'micro',
    journal.cities_label && el('p', 'micro-city', journal.cities_label.split(' → ').at(-1)),
    ...microBio.map(line => el('p', 'micro-bio', line)));
  if (journal.sleep_minutes != null) {
    const bar = el('span');
    bar.style.width = `${Math.max(0, Math.min(100, journal.sleep_minutes / 5.4))}%`;
    rest.append(el('div', 'sleep-track', bar));
  }
  const row = el('div', `river-row${state.riverTopic ? ' highlight' : ''}`, rest, card);
  row.dataset.day = data.date || 'undated';
  return row;
}

async function riverPage() {
  const page = el('div', '', heading(t('人生长卷', 'Life Memoir'), small(t('点击任意一天展开多源经历，再点事件钻透分钟原话', 'Click any day to expand woven experiences and verbatim quotes'))));
  const tabTopic = state.riverTopic;
  const targetDate = state.riverDate;
  const [catalog, first] = await Promise.all([
    post(wb + 'wiki'),
    post(wb + 'river', {
      ...(tabTopic ? { topic_key: tabTopic } : {}),
      ...(targetDate ? { date: targetDate } : {}),
      limit: targetDate ? 1 : 20,
      date_offset_minutes: localTzOffset
    })
  ]);
  const cachedTopics = cacheTopics(catalog.topics);
  const activeTopics = cachedTopics.filter(item => !item.hidden && item.status !== 'consolidated' && item.status !== 'system');
  const days = array(first.days);
  const latest = days[0];
  const latestJ = latest?.journal || {};

  // Compact Editorial Top Bar (NO 1.5-screen fitness dashboard!)
  const lensButtons = [
    ['life', t('✨ 生活与重点', 'Life & key')],
    ['work', t('💼 工作与系统', 'Work & sys')],
    ['all', t('📚 全部', 'All')]
  ].map(([key, label]) => button(label, () => { state.riverLens = key; render(); }, '', state.riverLens === key));

  const recentVitalsDay = days.find(d => d.journal && (d.journal.sleep_minutes != null || d.journal.steps > 100 || d.journal.vitals));
  const rv = recentVitalsDay?.journal || {};
  const vitalsSummary = [
    sleepHours(rv.sleep_minutes) != null ? `😴 ${sleepHours(rv.sleep_minutes)}h` : null,
    rv.steps != null && rv.steps > 0 ? `👣 ${unit(rv.steps)}步` : null,
    rv.vitals?.resting_hr != null ? `❤️ ${Math.round(rv.vitals.resting_hr)}` : null
  ].filter(Boolean).join(' · ') || t('📊 健康趋势', 'Health trends');
  const vitalsBtn = button(vitalsSummary, () => openHealthDrawer(days, first), 'vitals-trigger');
  vitalsBtn.title = t('点击查看睡眠、心率与步数趋势', 'Inspect health trends');

  const dateInput = el('input', 'date-jump');
  dateInput.type = 'date';
  dateInput.value = targetDate || '';
  dateInput.setAttribute('aria-label', t('跳转日期', 'Jump to date'));
  dateInput.addEventListener('change', () => view('river', dateInput.value));

  const topBar = el('section', 'surface memoir-bar',
    el('div', 'memoir-bar-main',
      el('span', 'memoir-today-title', targetDate
        ? t(`📅 定位日期：${targetDate}`, `Date: ${targetDate}`)
        : `${latest?.date || ''} ${latestJ.weekday || ''}${latestJ.cities_label ? ` · ${latestJ.cities_label}` : ''}`),
      targetDate && link(t('返回完整长卷', 'Back to full timeline'), () => view('river', '')),
      vitalsBtn),
    el('div', 'memoir-bar-actions',
      el('div', 'lens-seg', ...lensButtons),
      dateInput,
      select(t('专题', 'Topic'), [['', t('全部专题', 'All topics')], ...activeTopics.map(item => [item.topic_key, item.title])], tabTopic, value => {
        state.riverTopic = value;
        view('river', state.riverDate);
      })));
  page.append(topBar);

  // Day One inspired "On This Day" (往年今天) + quick year jump strip
  if (!targetDate && latest?.date && /^\d{4}-\d{2}-\d{2}$/.test(latest.date)) {
    const curYear = Number(latest.date.slice(0, 4));
    const md = latest.date.slice(5);
    const isLeap = y => (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0;
    const otdYears = [curYear - 1, curYear - 2].filter(y => y >= 2016 && (md !== '02-29' || isLeap(y)));
    if (otdYears.length) {
      const otdBar = el('div', 'on-this-day-bar');
      otdBar.append(el('span', 'otd-label', t(`🕰 往年今日 (${md})`, `On This Day (${md})`)));
      for (const y of otdYears) {
        const d = `${y}-${md}`;
        otdBar.append(button(t(`${y} 年的今天`, `${y}`), () => view('river', d), 'person-pill'));
      }
      page.append(otdBar);
    }
  }

  // Main layout: River stage + clean right guide
  const stage = el('div', 'river-stage');
  const rail = el('div', 'rail');
  const upcoming = array(first.upcoming);
  if (upcoming.length && state.future && !targetDate) {
    const agenda = el('section', 'surface agenda', el('h2', '', t('近期日程与待跟进', 'Upcoming')));
    const preview = upcoming.slice(0, 4);
    for (const item of preview) {
      agenda.append(item.kind === 'commitment' && item.item_id ? commitment(item) :
        el('div', 'record', el('div', 'meta', time(item.date), item.time && time(item.time)), el('h3', '', item.title),
          item.summary && el('p', 'muted', item.summary)));
    }
    if (upcoming.length > preview.length) {
      agenda.append(el('div', 'actions', link(t(`查看其余 ${upcoming.length - preview.length} 项 →`, 'View more →'), () => view('self', 'commitments'))));
    }
    stage.append(agenda);
  }
  stage.append(rail);

  const bookmarks = workbenchSelectors(first);
  let pending = first.next_offset;
  let renderedCount = 0;
  function appendDays(list) {
    if (!list.length && !rail.childNodes.length) rail.append(empty(t('这一天或该筛选条件下暂无记录。', 'No records for this selection.')));
    for (const day of list) {
      for (const milestone of array(day.milestones)) {
        rail.append(el('div', 'year', el('b', '', milestone.year), small(t(`${milestone.day_count} 天有记录`, `${milestone.day_count} recorded days`))));
      }
      rail.append(dayRow(day, renderedCount++));
    }
  }
  appendDays(days);

  const status = el('div');
  const load = button(t('继续翻阅更早的回忆', 'Load earlier memories'), async () => {
    load.disabled = true;
    status.replaceChildren();
    try {
      const result = await post(wb + 'river', {
        offset: pending,
        ...(tabTopic ? { topic_key: tabTopic } : {}),
        date_offset_minutes: localTzOffset
      }, bookmarks);
      pending = result.next_offset;
      appendDays(array(result.days));
      load.hidden = pending == null;
    } catch (error) { status.replaceChildren(errorState(error)); }
    finally { load.disabled = false; }
  });
  load.hidden = pending == null || Boolean(targetDate);
  stage.append(el('div', 'record', load, status));

  // Right sidebar: Memoir Guide + Overlay Freshness Transparency
  const guide = el('aside', 'river-guide',
    el('h2', '', t('回忆录索引', 'Memoir index')),
    el('p', 'muted', t('默认展示「生活与重点大事」，看剧刷视频已精简为轻胶囊，AI 开发流水已折叠至「工作与系统」。', 'Showing life & key moments by default. Passive media and system logs are neatly folded.')),
    check(t('显示近期日程', 'Show upcoming'), state.future, checked => { state.future = checked; render(); }));
  if (first.overlay_generated_at) {
    const ts = typeof first.overlay_generated_at === 'string'
      ? first.overlay_generated_at
      : first.overlay_generated_at['daily_journal.json'] || Object.values(first.overlay_generated_at)[0];
    if (ts) {
      const parsed = new Date(ts);
      if (!Number.isNaN(parsed.valueOf())) {
        guide.append(small(t(`叠加层更新：${parsed.toLocaleString('zh-CN')}`, `Overlay: ${parsed.toLocaleString()}`)));
      }
    }
  }
  guide.append(link(t('打开系统审计与水位 →', 'Audit & coverage →'), () => { openModal(audit); refreshAudit.forEach(r => r()); }));

  page.append(el('div', 'memoir-river-layout', stage, guide));
  return page;
}

/* ==========================================================================
   Page 2: People Memoir (人物故事线) — Constellation + Warm Bio + Dual Intimacy Charts
   ========================================================================== */

function fallbackChineseBio(person) {
  const featured = array(person.featured_memories).map(m => m.title).filter(Boolean).slice(0, 3);
  const cc = person.contact_card || {};
  const roleDesc = [person.role, cc.organization, cc.job_title].filter(Boolean).join(' · ');
  const parts = [];
  if (roleDesc) parts.push(roleDesc);
  if (person.first_seen) {
    const start = `${person.first_seen.slice(0, 4)} 年 ${Number(person.first_seen.slice(5, 7))} 月`;
    parts.push(`自 ${start} 起进入你的回忆档案`);
  }
  if (featured.length) {
    parts.push(`留下的代表性片段包括「${featured.join('」「')}」`);
  }
  return parts.length ? `${parts.join('，')}。` : '一段正在积累的共同记忆。';
}

function copyPill(value, prefix = '') {
  const btn = button(`${prefix}${value}`, async () => {
    try { await navigator.clipboard.writeText(value); } catch {}
    const orig = btn.textContent;
    btn.textContent = t('已复制 ✓', 'Copied ✓');
    setTimeout(() => { btn.textContent = orig; }, 1200);
  }, 'copy-pill');
  btn.title = t('点击复制', 'Click to copy');
  return btn;
}

function renderContactCard(person) {
  const cc = person.contact_card || {};
  const rawAliases = array(person.aliases);
  const emails = [...new Set([...array(cc.emails), ...rawAliases.filter(a => /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(a))])];
  const phones = [...new Set(array(cc.phones))];
  const nicknames = array(cc.nicknames).length
    ? array(cc.nicknames)
    : rawAliases.filter(a => !a.includes('@') && !/^[A-Za-z0-9_-]{6,}$/.test(a));
  const orgRole = [cc.organization, cc.job_title].filter(Boolean).join(' · ');
  const rows = [
    [t('备注', 'Remark'), cc.remark ? [el('span', 'dossier-val', cc.remark)] : []],
    [t('机构 / 职位', 'Org / Title'), orgRole ? [el('span', 'dossier-val', orgRole)] : []],
    [t('手机号码', 'Phone'), phones.map(p => copyPill(p, '📞 '))],
    [t('电子邮箱', 'Email'), emails.map(e => copyPill(e, '✉️ '))],
    [t('账号', 'Handle'), cc.handle ? [copyPill(cc.handle)] : []],
    [t('微信号', 'WeChat ID'), cc.wechat_id ? [copyPill(cc.wechat_id)] : []],
    [t('称呼 / 昵称', 'Nicknames'), nicknames.slice(0, 6).map(n => el('span', 'source-chip', n))],
    [t('个人笔记', 'Note'), cc.note ? [el('span', 'dossier-val', cc.note)] : []]
  ].filter(([, vals]) => vals.length > 0);
  if (!rows.length) return null;
  const grid = el('dl', 'contact-dossier-grid');
  for (const [label, vals] of rows) {
    grid.append(el('div', 'dossier-item', el('dt', '', label), el('dd', '', ...vals)));
  }
  return el('section', 'contact-dossier-card',
    el('div', 'dossier-head',
      el('span', 'dossier-title', t('人物名片', 'Contact Card')),
      small(t('点击号码或邮箱可复制', 'Click phone or email to copy'))),
    grid);
}

function fallbackIntimacy(person) {
  const occ = person.occurrence_count || 0;
  const mem = person.memory_count || 0;
  const months = person.active_months || 0;
  const isPartner = person.role === '伴侣';
  const freq = Math.min(100, Math.round(Math.log1p(occ + mem) / Math.log1p(600) * 100));
  const span = Math.min(100, Math.round((months / 18) * 100));
  const topics = Math.min(100, array(person.top_topics).length * 28 + 15);
  const score = isPartner ? 96 : Math.min(86, Math.round(0.45 * freq + 0.35 * span + 0.2 * topics));
  const tier = isPartner || score >= 72 ? 'inner' : score >= 48 ? 'close' : score >= 26 ? 'regular' : 'outer';
  return {
    tier, score,
    dimensions: [
      { label: '相伴频次', score: freq, detail: `${months} 个有记录的月份` },
      { label: '线下同框', score: Math.min(100, Math.round(freq * 0.6)), detail: '现实交集' },
      { label: '生活贴近', score: isPartner ? 100 : Math.min(100, Math.round(freq * 0.5)), detail: isPartner ? '核心生活伴侣' : '生活与工作综合' },
      { label: '共同主题', score: topics, detail: `${array(person.top_topics).length} 个关联主线` },
      { label: '相伴跨度', score: span, detail: `${months} 个活跃月` }
    ],
    milestones: [],
    shared_circle: []
  };
}

function renderIntimacyConstellation(people, selectedId, onPick) {
  const top = people.slice(0, 18);
  if (!top.length) return null;
  const card = el('section', 'surface constellation-card');
  const tip = el('span', 'muted', t('点击任意人物节点查看人物志与共同经历', 'Click any node to inspect person memoir'));
  card.append(el('div', 'constellation-head', el('h2', '', t('关系亲密圈 · 以我为中心', 'Relationship Intimacy Rings')), tip));

  const W = 760, H = 310, cx = W / 2, cy = H / 2 + 4;
  const chart = svg('svg', { viewBox: `0 0 ${W} ${H}`, class: 'constellation-svg', role: 'group', 'aria-label': t('以我为中心的关系亲密图', 'Relationship intimacy graph') });
  const rings = [
    { r: 58, label: t('核心亲密', 'Inner'), color: 'rgba(226,149,58,0.22)' },
    { r: 106, label: t('高频密友', 'Close'), color: 'rgba(43,168,118,0.18)' },
    { r: 146, label: t('常联系与交集', 'Regular'), color: 'rgba(76,138,228,0.15)' }
  ];
  for (const ring of rings) {
    chart.append(svg('ellipse', { cx, cy, rx: ring.r * 1.95, ry: ring.r, fill: 'none', stroke: ring.color, 'stroke-width': '1.5', 'stroke-dasharray': '4 4' }));
    const rl = svg('text', { x: cx + ring.r * 1.95 - 4, y: cy - 6, 'text-anchor': 'end', fill: 'var(--text-tertiary)', 'font-size': '10' });
    rl.textContent = ring.label;
    chart.append(rl);
  }

  // Group into tiers
  const buckets = { inner: [], close: [], regular: [] };
  for (const p of top) {
    const infoObj = p.intimacy || fallbackIntimacy(p);
    const tier = infoObj.tier === 'inner' ? 'inner' : (infoObj.tier === 'close' ? 'close' : 'regular');
    buckets[tier].push({ p, info: infoObj });
  }

  const placeRing = (items, rx, ry, color, baseOffset) => {
    items.forEach(({ p, info: inf }, idx) => {
      const angle = baseOffset + (idx / Math.max(1, items.length)) * Math.PI * 2;
      const x = cx + Math.cos(angle) * rx;
      const y = cy + Math.sin(angle) * ry;
      const id = p.canonical_entity_id || p.canonical_name;
      const isSel = id === selectedId;
      // Subtle connection line to center "我"
      chart.append(svg('line', {
        x1: cx, y1: cy, x2: x.toFixed(1), y2: y.toFixed(1),
        stroke: isSel ? color : 'var(--line-strong)',
        'stroke-width': isSel ? '2.2' : (inf.tier === 'inner' ? '1.8' : '1'),
        opacity: isSel ? '0.85' : '0.45'
      }));
      const g = svg('g', { class: 'constellation-node', role: 'button', tabindex: '0', 'aria-label': `${p.canonical_name} (${inf.score})` });
      const radius = inf.tier === 'inner' ? 17 : (inf.tier === 'close' ? 13 : 10.5);
      if (isSel) {
        g.append(svg('circle', { cx: x.toFixed(1), cy: y.toFixed(1), r: radius + 5, fill: 'none', stroke: color, 'stroke-width': '2', opacity: '0.55' }));
      }
      g.append(svg('circle', {
        cx: x.toFixed(1), cy: y.toFixed(1), r: radius,
        fill: isSel ? color : 'var(--bg-pure)',
        stroke: color, 'stroke-width': isSel ? '2.5' : '2'
      }));
      const init = svg('text', {
        x: x.toFixed(1), y: (y + 3.8).toFixed(1), 'text-anchor': 'middle',
        fill: isSel ? '#ffffff' : 'var(--text-primary)', 'font-size': radius > 14 ? '11' : '9.5', 'font-weight': '600'
      });
      init.textContent = p.canonical_name.slice(0, 1);
      g.append(init);
      const nameLbl = svg('text', {
        x: x.toFixed(1), y: (y + radius + 13).toFixed(1), 'text-anchor': 'middle',
        fill: isSel ? 'var(--text-primary)' : 'var(--text-secondary)', 'font-size': '11', 'font-weight': isSel ? '700' : '500'
      });
      nameLbl.textContent = p.canonical_name.length > 6 ? `${p.canonical_name.slice(0, 5)}…` : p.canonical_name;
      g.append(nameLbl);
      const showTip = () => {
        tip.textContent = `${p.canonical_name}${p.role ? ` · ${p.role}` : ''} · 亲密度 ${inf.score} · ${p.summary || fallbackChineseBio(p)}`;
      };
      g.addEventListener('pointerenter', showTip);
      g.addEventListener('focus', showTip);
      g.addEventListener('click', () => onPick(id));
      g.addEventListener('keydown', e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onPick(id); } });
      chart.append(g);
    });
  };
  placeRing(buckets.inner, 112, 58, '#e2953a', -Math.PI / 5);
  placeRing(buckets.close, 206, 106, '#2ba876', 0.35);
  placeRing(buckets.regular, 286, 142, '#4c8ae4', 0.15);

  // Center "我" node
  chart.append(
    svg('circle', { cx, cy, r: 24, fill: 'rgba(226,149,58,0.16)' }),
    svg('circle', { cx, cy, r: 18, fill: 'var(--obsidian)', stroke: '#e2953a', 'stroke-width': '2.5' })
  );
  const me = svg('text', { x: cx, y: cy + 4.5, 'text-anchor': 'middle', fill: 'var(--obsidian-fg)', 'font-size': '12.5', 'font-weight': '700' });
  me.textContent = t('我', 'Me');
  chart.append(me);

  card.append(chart, el('div', 'constellation-legend',
    el('span', '', el('span', 'micro-dot amber'), t(' 内圈：伴侣 / 挚爱亲密', ' Inner: Partner & closest')),
    el('span', '', el('span', 'micro-dot emerald'), t(' 中圈：高频密友 / 核心伙伴', ' Close: Frequent partners')),
    el('span', '', el('span', 'micro-dot blue'), t(' 外圈：常联系与阶段交集', ' Regular & contextual'))));
  return card;
}

function renderTemperatureChart(months, milestones, activeMonth, onPickMonth) {
  const entries = array(months);
  const panel = el('div', 'intimacy-panel');
  const clearBtn = activeMonth ? link(t(`清除月份筛选 (${activeMonth})`, `Clear ${activeMonth}`), () => onPickMonth('')) : null;
  panel.append(el('h3', '', t('关系温度曲线与里程碑', 'Intimacy Temperature & Milestones'), clearBtn));
  if (!entries.length) { panel.append(empty(t('暂无按月统计数据。', 'No monthly data.'))); return panel; }

  const W = 520, H = 165, padL = 32, padR = 16, padT = 18, padB = 28;
  const maxVal = Math.max(1, ...entries.map(e => e.count));
  const xAt = i => entries.length === 1 ? (padL + W - padR) / 2 : padL + (i / (entries.length - 1)) * (W - padL - padR);
  const yAt = v => padT + (1 - v / maxVal) * (H - padT - padB);
  const pts = entries.map((e, i) => [xAt(i), yAt(e.count)]);
  const gradId = `tempGrad-${Math.random().toString(36).slice(2, 7)}`;

  const chart = svg('svg', { viewBox: `0 0 ${W} ${H}`, class: 'temp-chart-svg', role: 'group', 'aria-label': t('关系温度曲线', 'Relationship curve') });
  const defs = svg('defs');
  const grad = svg('linearGradient', { id: gradId, x1: '0', y1: '0', x2: '0', y2: '1' });
  grad.append(
    svg('stop', { offset: '0%', 'stop-color': '#e2953a', 'stop-opacity': '0.38' }),
    svg('stop', { offset: '100%', 'stop-color': '#e2953a', 'stop-opacity': '0.02' })
  );
  defs.append(grad);
  chart.append(defs);

  // Horizontal grid lines + Y-axis labels
  for (const frac of [0, 0.5, 1]) {
    const gy = padT + frac * (H - padT - padB);
    chart.append(svg('line', { x1: padL, x2: W - padR, y1: gy, y2: gy, stroke: 'var(--line)', 'stroke-dasharray': frac === 1 ? '' : '3 3' }));
    const yLbl = svg('text', { x: padL - 6, y: gy + 3, 'text-anchor': 'end', fill: 'var(--text-tertiary)', 'font-size': '9.5' });
    yLbl.textContent = String(Math.round(maxVal * (1 - frac)));
    chart.append(yLbl);
  }

  const lineD = smoothPath(pts);
  const areaD = `${lineD} L${pts.at(-1)[0].toFixed(1)} ${H - padB} L${pts[0][0].toFixed(1)} ${H - padB} Z`;
  chart.append(
    svg('path', { d: areaD, fill: `url(#${gradId})` }),
    svg('path', { d: lineD, fill: 'none', stroke: '#e2953a', 'stroke-width': '2.4', 'stroke-linecap': 'round' })
  );

  // X-axis year-month ticks (max 6 clean ticks)
  const step = Math.max(1, Math.ceil(entries.length / 6));
  entries.forEach((e, i) => {
    if (i === 0 || i === entries.length - 1 || i % step === 0) {
      const xl = svg('text', { x: xAt(i).toFixed(1), y: H - 8, 'text-anchor': 'middle', fill: 'var(--text-tertiary)', 'font-size': '9.5' });
      xl.textContent = e.month;
      chart.append(xl);
    }
  });

  const msMap = new Map(array(milestones).map(m => [m.month, m]));
  const readout = el('div', 'temp-readout');
  const showReadout = (item) => {
    const ms = msMap.get(item.month);
    readout.replaceChildren(
      el('strong', '', `${item.month} · ${t(`${item.count} 次记录`, `${item.count} records`)}`),
      ms ? el('span', 'pill-badge amber', `✦ ${ms.title}`) : small(t('点击圆点可筛选该月共同经历', 'Click a dot to filter this month'))
    );
  };
  entries.forEach((item, i) => {
    const [px, py] = pts[i];
    const isMs = msMap.has(item.month);
    const isAct = activeMonth === item.month;
    const dot = svg('circle', {
      cx: px.toFixed(1), cy: py.toFixed(1), r: isAct ? '5.5' : (isMs ? '4.5' : '3.2'),
      fill: isAct ? '#2ba876' : (isMs ? '#e2953a' : 'var(--bg-pure)'),
      stroke: isAct ? '#fff' : '#e2953a', 'stroke-width': '2', style: 'cursor:pointer'
    });
    dot.addEventListener('pointerenter', () => showReadout(item));
    dot.addEventListener('click', () => onPickMonth(activeMonth === item.month ? '' : item.month));
    chart.append(dot);
  });
  showReadout(entries.at(-1));
  panel.append(chart, readout);
  return panel;
}

function renderIntimacyRadarAndCircle(intimacy, onPickPeer) {
  const dims = array(intimacy?.dimensions);
  const panel = el('div', 'intimacy-panel');
  const tierLabels = { inner: t('核心亲密圈', 'Inner circle'), close: t('高频密友', 'Close'), regular: t('常联系', 'Regular'), outer: t('阶段交集', 'Outer') };
  panel.append(el('h3', '', t('亲密维度与共同圈子', 'Intimacy & Shared Circle'),
    el('span', 'pill-badge amber', `${tierLabels[intimacy?.tier] || ''} · ${intimacy?.score ?? 0}分`)));

  // 5-axis SVG pentagon radar
  const R = 52, cx = 75, cy = 76;
  const radar = svg('svg', { viewBox: '0 0 150 152', class: 'radar-svg', role: 'img', 'aria-label': t('五维亲密度雷达图', '5-axis intimacy radar') });
  const n = Math.max(3, dims.length);
  const ptAt = (idx, frac) => {
    const a = -Math.PI / 2 + (idx / n) * Math.PI * 2;
    return [cx + Math.cos(a) * R * frac, cy + Math.sin(a) * R * frac];
  };
  for (const ring of [0.33, 0.66, 1]) {
    const poly = Array.from({ length: n }, (_, i) => ptAt(i, ring).map(v => v.toFixed(1)).join(',')).join(' ');
    radar.append(svg('polygon', { points: poly, fill: 'none', stroke: 'var(--line-strong)', 'stroke-width': '1' }));
  }
  dims.forEach((d, i) => {
    const [ax, ay] = ptAt(i, 1);
    radar.append(svg('line', { x1: cx, y1: cy, x2: ax.toFixed(1), y2: ay.toFixed(1), stroke: 'var(--line)' }));
    const [lx, ly] = ptAt(i, 1.24);
    const lbl = svg('text', { x: lx.toFixed(1), y: (ly + 3).toFixed(1), 'text-anchor': 'middle', fill: 'var(--text-secondary)', 'font-size': '9.5' });
    lbl.textContent = d.label;
    radar.append(lbl);
  });
  if (dims.length) {
    const vals = dims.map((d, i) => ptAt(i, Math.max(0.12, (d.score || 0) / 100)).map(v => v.toFixed(1)).join(',')).join(' ');
    radar.append(svg('polygon', { points: vals, fill: 'rgba(226,149,58,0.24)', stroke: '#e2953a', 'stroke-width': '2' }));
  }

  const bars = el('div', 'dim-bars', ...dims.map(d => {
    const fill = el('div', 'dim-fill');
    fill.style.width = `${Math.max(4, Math.min(100, d.score || 0))}%`;
    return el('div', 'dim-row',
      el('div', 'dim-row-top', el('span', '', `${d.label} · ${d.detail}`), el('strong', '', `${d.score}`)),
      el('div', 'dim-track', fill));
  }));
  panel.append(el('div', 'radar-wrap', radar, bars));

  const circle = array(intimacy?.shared_circle);
  if (circle.length) {
    panel.append(el('div', 'circle-peers',
      small(t('共同圈子：', 'Shared circle:')),
      ...circle.map(peer => button(
        `${peer.name}${peer.role ? ` (${peer.role})` : ''}`,
        () => onPickPeer(peer.entity_id || peer.name),
        'person-pill'
      ))));
  }
  return panel;
}

function groupedStoryCard(event, snapshot) {
  const card = el('div', 'story-card');
  const quotes = array(event.quotes);
  if (event.kind === 'memory' && event.memory) {
    const m = event.memory;
    const sources = [...new Set(quotes.map(q => sourceLabel(q.source_label)).filter(Boolean))];
    card.append(
      el('div', 'story-card-head',
        el('div', 'meta', time(event.date || dateString(m.occurred_from_utc_us)), ...sources.map(s => el('span', 'source-chip', s))),
        link(t('展开记忆详情', 'Details'), () => showMemory(m.item_id, snapshot))),
      el('div', 'story-card-title', m.title),
      m.body_excerpt && el('p', 'story-card-body', m.body_excerpt)
    );
    if (quotes.length) {
      card.append(el('div', 'story-quotes', ...quotes.map(q =>
        el('div', 'quote-row',
          el('div', 'quote-row-meta', el('span', '', sourceLabel(q.source_label)), q.speaker && el('strong', '', q.speaker)),
          el('div', 'quote-row-text', q.excerpt,
            q.occurrence_id && el('div', '', link(t('查看前后文', 'Context'), () => showQuote({ occurrence_id: q.occurrence_id, snapshot }))))))));
    }
  } else {
    const srcLbl = sourceLabel(event.source_label);
    const items = quotes.length ? quotes : [{ occurrence_id: event.occurrence_id, speaker: event.speaker, source_label: event.source_label, excerpt: event.excerpt }];
    card.append(
      el('div', 'story-card-head',
        el('div', 'meta', time(event.date), srcLbl && el('span', 'source-chip', srcLbl),
          ...array(event.topic_keys).map(key => link(topicTitle(key), () => view('wiki', key))))),
      el('div', 'story-quotes', ...items.map(q =>
        el('div', 'quote-row',
          el('div', 'quote-row-meta', q.speaker && el('strong', '', q.speaker), el('span', '', sourceLabel(q.source_label || event.source_label))),
          el('div', 'quote-row-text', q.excerpt,
            q.occurrence_id && el('div', '', link(t('查看精确原话', 'Verify quote'), () => showQuote({ occurrence_id: q.occurrence_id, snapshot })))))))
    );
  }
  return el('div', 'story-event', card);
}

async function peoplePage() {
  const page = el('div', '', heading(t('人物志与关系亲密图', 'People & Relationships')));
  const requested = state.person;
  const list = await post(wb + 'people_stories', { date_offset_minutes: localTzOffset });
  const people = array(list.people);
  const chosen = requested || people[0]?.canonical_entity_id || people[0]?.canonical_name;
  if (!chosen) { page.append(empty()); return page; }

  const constellationSlot = el('div');
  page.append(constellationSlot);

  const directory = el('aside', 'surface directory');
  const filter = el('input');
  filter.type = 'search';
  filter.placeholder = t('筛选人物与别名', 'Filter people and aliases');
  filter.setAttribute('aria-label', filter.placeholder);
  directory.append(filter);
  const listStatus = el('div');
  const article = el('article', 'surface article', loading());
  page.append(el('div', 'pair', directory, article));

  let selected = chosen;
  let directoryGeneration = 0, detailGeneration = 0;
  const bookmarks = workbenchSelectors(list);
  const evidenceSnapshot = { known_seq: list.known_seq, valid_at_utc_us: list.valid_at_utc_us };

  const refreshConstellation = () => {
    const node = renderIntimacyConstellation(people, selected, id => { state.person = id; state.personMonth = ''; syncHash('people', { id }); displayPerson(id); });
    constellationSlot.replaceChildren(...(node ? [node] : []));
  };

  function displayDirectory(entries, next, query) {
    directory.replaceChildren(filter);
    for (const person of entries) {
      const inf = person.intimacy || fallbackIntimacy(person);
      const details = [person.role, t(`${person.occurrence_count} 条原话`, `${person.occurrence_count} quotes`), inf.score ? `${inf.score}分` : null].filter(Boolean).join(' · ');
      const id = person.canonical_entity_id || person.canonical_name;
      const control = button(person.canonical_name, () => { state.person = id; state.personMonth = ''; syncHash('people', { id }); displayPerson(id); }, '', selected === id);
      control.value = id;
      control.append(small(details));
      directory.append(control);
    }
    if (!entries.length) directory.append(empty());
    if (next != null) {
      directory.append(button(t('更多人物', 'More people'), async event => {
        event.currentTarget.disabled = true;
        await fetchDirectory(query, next, entries);
      }));
    }
    directory.append(listStatus);
  }

  async function fetchDirectory(query, offset = 0, existing = []) {
    const marker = ++directoryGeneration;
    try {
      const result = await post(wb + 'people_stories', { query, offset, date_offset_minutes: localTzOffset }, bookmarks);
      if (marker === directoryGeneration) {
        listStatus.replaceChildren();
        displayDirectory([...existing, ...array(result.people)], result.next_offset, query);
      }
    } catch (error) {
      if (marker === directoryGeneration) listStatus.replaceChildren(errorState(error, () => fetchDirectory(query, offset, existing)));
    }
  }

  async function displayPerson(name) {
    const marker = ++detailGeneration;
    article.replaceChildren(loading());
    try {
      const { person } = await post(wb + 'people_stories', {
        person_name: name,
        ...(state.personMonth ? { month: state.personMonth } : {}),
        date_offset_minutes: localTzOffset
      }, bookmarks);
      if (marker !== detailGeneration) return;
      if (!person) { article.replaceChildren(empty()); return; }
      selected = person.canonical_entity_id || person.canonical_name;
      for (const item of directory.querySelectorAll('button[aria-pressed]')) item.setAttribute('aria-pressed', item.value === selected);
      refreshConstellation();

      const intimacy = person.intimacy || fallbackIntimacy(person);
      const bioText = person.summary || (zh ? fallbackChineseBio(person) : person.relationship_summary);
      const allStories = array(person.story_events).length ? array(person.story_events) : array(person.timeline);

      // Prefer real dated memory titles from backend monthly_highlights over generic count milestones
      const hlMap = person.monthly_highlights || {};
      const realMilestones = Object.values(hlMap).length
        ? Object.values(hlMap).map(h => ({ month: h.month, date: h.date, title: h.title }))
        : array(intimacy.milestones);
      const mergedMilestones = array(intimacy.milestones).some(m => !String(m.title || '').startsWith('高频互动月'))
        ? array(intimacy.milestones)
        : realMilestones;

      const timelineSlot = el('div', 'rail');
      const monthNotice = el('div');
      const renderStories = () => {
        monthNotice.replaceChildren(...(state.personMonth
          ? [el('div', 'meta', el('span', 'pill-badge amber', t(`仅查看 ${state.personMonth} 的共同回忆`, `Filtered: ${state.personMonth}`)),
              link(t('查看全部月份', 'Show all months'), () => { state.personMonth = ''; displayPerson(selected); }))]
          : []));
        timelineSlot.replaceChildren(...(allStories.length
          ? allStories.map(ev => groupedStoryCard(ev, evidenceSnapshot))
          : [empty(t(`${state.personMonth || '该时间段'} 暂无可展开的共同记录。`, 'No shared events recorded.'))]));
      };

      const tempSlot = el('div');
      tempSlot.replaceChildren(renderTemperatureChart(person.monthly_wave, mergedMilestones, state.personMonth, m => {
        state.personMonth = m;
        displayPerson(selected);
      }));
      renderStories();

      let next = person.next_offset;
      const status = el('div');
      const more = button(t('翻阅更早的共同回忆', 'Load earlier memories'), async () => {
        more.disabled = true;
        status.replaceChildren();
        try {
          const result = await post(wb + 'people_stories', {
            person_name: selected,
            offset: next,
            ...(state.personMonth ? { month: state.personMonth } : {}),
            date_offset_minutes: localTzOffset
          }, bookmarks);
          const batch = array(result.person.story_events).length ? array(result.person.story_events) : array(result.person.timeline);
          allStories.push(...batch);
          renderStories();
          next = result.person.next_offset;
          more.hidden = next == null;
        } catch (error) { status.replaceChildren(errorState(error)); }
        finally { more.disabled = false; }
      });
      more.hidden = next == null;

      const contactCardNode = renderContactCard(person);
      const featured = array(person.featured_memories);
      const featuredSection = featured.length
        ? el('section', 'featured-moments',
            el('div', 'dossier-head', el('span', 'dossier-title', t('记忆里的几个片段', 'Memorable Moments'))),
            el('div', 'featured-moments-grid', ...featured.map(m => {
              const btn = button('', () => showMemory(m.item_id, evidenceSnapshot), 'featured-moment-card');
              btn.append(
                m.date && el('span', 'featured-moment-date', m.date),
                el('strong', 'featured-moment-title', m.title),
                m.body_excerpt && el('span', 'featured-moment-excerpt', m.body_excerpt));
              return btn;
            })))
        : null;

      article.replaceChildren(
        el('div', 'hero-head',
          el('h2', 'editorial-title', person.canonical_name),
          button(t('⋯ 身份与纠错', '⋯ Identity'), () => openPersonOverrideDrawer(person), 'map-ctrl-btn')),
        el('section', 'person-bio-card',
          el('div', 'meta',
            person.role && el('span', 'pill-badge amber', person.role),
            person.contact_card?.organization && el('span', 'source-chip', person.contact_card.organization),
            person.first_seen && time(person.first_seen),
            person.last_seen && '→',
            person.last_seen && time(person.last_seen)),
          el('p', 'person-bio-text', bioText),
          array(person.top_topics).length > 0 && el('div', 'actions', ...person.top_topics.map(topic => button(`${topic.title} · ${topic.count}`, () => view('wiki', topic.topic_key))))),
        contactCardNode,
        featuredSection,
        el('div', 'intimacy-dual-grid',
          tempSlot,
          renderIntimacyRadarAndCircle(intimacy, peerId => { state.person = peerId; state.personMonth = ''; syncHash('people', { id: peerId }); displayPerson(peerId); })),
        array(person.commitments).length > 0 && info(t('彼此未结承诺', 'Open commitments'), person.commitments.map(commitment)),
        el('section', '',
          el('h2', '', t('共同经历与原话', 'Shared experiences & quotes')),
          monthNotice, timelineSlot, more, status));
    } catch (error) {
      if (marker === detailGeneration) article.replaceChildren(errorState(error, () => displayPerson(name)));
    }
  }

  displayDirectory(people, list.next_offset, '');
  let timer;
  filter.addEventListener('input', () => {
    clearTimeout(timer);
    directoryGeneration++;
    timer = setTimeout(() => fetchDirectory(filter.value), 220);
  });
  displayPerson(chosen);
  return page;
}

/* ==========================================================================
   Page 3: Topic Wiki (专题百科)
   ========================================================================== */

function markdown(text) {
  const prose = el('div', 'prose');
  let list, paragraph, code;
  const inline = (node, line) => {
    for (const part of line.split(/(\*\*[^*]+\*\*|`[^`]+`)/g)) {
      if (part.startsWith('**') && part.endsWith('**') && part.length > 4) node.append(el('strong', '', part.slice(2, -2)));
      else if (part.startsWith('`') && part.endsWith('`') && part.length > 2) node.append(el('code', '', part.slice(1, -1)));
      else node.append(part);
    }
  };
  for (const line of String(text).split(/\r?\n/)) {
    if (line.startsWith('```')) {
      if (code) code = null;
      else { code = el('code'); prose.append(el('pre', '', code)); }
      list = null; paragraph = null; continue;
    }
    if (code) { code.append(`${line}\n`); continue; }
    const title = line.match(/^#{1,6}\s+(.+)/);
    const item = line.match(/^\s*([-*+] |\d+\. )(.+)/);
    if (item) {
      const kind = /^\d/.test(item[1]) ? 'ol' : 'ul';
      if (!list || list.localName !== kind) { list = el(kind); prose.append(list); }
      const child = el('li');
      inline(child, item[2]);
      list.append(child);
      paragraph = null;
      continue;
    }
    list = null;
    if (title) { const header = el('h3'); inline(header, title[1]); prose.append(header); paragraph = null; }
    else if (!line.trim()) paragraph = null;
    else if (line.startsWith('> ')) { const quote = el('blockquote', 'quote'); inline(quote, line.slice(2)); prose.append(quote); paragraph = null; }
    else {
      if (!paragraph) { paragraph = el('p'); prose.append(paragraph); }
      else paragraph.append(' ');
      inline(paragraph, line);
    }
  }
  return prose;
}

async function wikiPage() {
  const requested = state.topic;
  const data = await post(wb + 'wiki');
  const allEntries = cacheTopics(data.topics);
  const rawEntries = allEntries.filter(item => !item.hidden && item.status !== 'consolidated' && item.status !== 'system');
  const isPersonalTopic = item => /个人|家庭|生活|健康|旅行|宠物|学习|兴趣/.test(`${item.domain || ''} ${item.title || ''}`);
  const entries = state.wikiLens === 'personal'
    ? rawEntries.filter(isPersonalTopic)
    : state.wikiLens === 'work'
      ? rawEntries.filter(item => !isPersonalTopic(item))
      : rawEntries;
  const selected = (requested && entries.some(e => e.topic_key === requested)) ? requested : entries[0]?.topic_key;
  const wikiLensBar = el('div', 'lens-seg', ...[
    ['all', t('全部专题', 'All')],
    ['personal', t('生活与个人', 'Personal')],
    ['work', t('工作专案', 'Work')]
  ].map(([k, lbl]) => button(lbl, () => { state.wikiLens = k; render(); }, '', state.wikiLens === k)));
  const page = el('div', '', heading(t('专题百科', 'Topic wiki'), wikiLensBar));
  if (!selected) { page.append(empty()); return page; }
  const directory = el('aside', 'surface directory');
  const article = el('article', 'surface article', loading());
  let marker = 0;
  const snapshot = { known_seq: data.known_seq, valid_at_utc_us: data.valid_at_utc_us };
  async function openTopic(key) {
    const current = ++marker;
    article.replaceChildren(loading());
    for (const item of directory.querySelectorAll('button')) item.setAttribute('aria-pressed', item.value === key);
    try {
      const detail = await post(wb + 'wiki', { topic_key: key }, workbenchSelectors(data));
      if (marker !== current) return;
      const topic = detail.topic;
      if (!topic) { article.replaceChildren(empty()); return; }
      const people = array(topic.people);
      const statusLabel = { active: t('活跃主线', 'Active'), frozen: t('历史归档', 'Archived'), archived: t('已归档', 'Archived') }[topic.status] || topic.status;
      article.replaceChildren(
        el('h2', 'editorial-title', topic.title),
        el('div', 'meta', topic.domain, statusLabel, topic.latest_date && time(topic.latest_date),
          topic.p0_count > 0 && el('span', 'pill-badge rose', `P0 · ${topic.p0_count}`),
          topic.conflict_count > 0 && el('span', 'pill-badge amber', t(`冲突 · ${topic.conflict_count}`, `Conflicts · ${topic.conflict_count}`))),
        ...[topic.summary && el('p', 'prose', topic.summary)].filter(Boolean));
      if (array(topic.highlights).length) article.append(info(t('演进要点', 'Highlights'), topic.highlights.map(text => el('div', 'record', text))));
      if (people.length) article.append(info(t('关联人物', 'People'), [el('div', 'exp-people-row', ...people.map(name => button(name, () => view('people', name), 'person-pill')))]));
      if (topic.markdown) article.append(el('details', '', el('summary', '', t('展开专题完整档案', 'Full dossier')), markdown(topic.markdown)));
      if (array(detail.decisions).length) article.append(info(t('账本最新决策', 'Ledger decisions'), detail.decisions.map(d => el('div', 'record', el('h3', '', d.title), ...decisionDetails(d.state, snapshot)))));
      if (array(detail.conflicts).length) article.append(info(t('待解冲突', 'Open conflicts'), detail.conflicts.map(conflict)));
      if (array(detail.commitments).length) article.append(info(t('未结承诺', 'Open commitments'), detail.commitments.map(commitment)));
      if (array(detail.recent_memories).length) article.append(info(t('近期记忆', 'Recent memories'), detail.recent_memories.map(m => memory(m, { compact: true }))));
    } catch (error) {
      if (marker === current) article.replaceChildren(errorState(error, () => openTopic(key)));
    }
  }
  for (const item of entries) {
    const control = button(item.title, () => { state.topic = item.topic_key; syncHash('wiki', { key: item.topic_key }); openTopic(item.topic_key); }, '', item.topic_key === selected);
    control.value = item.topic_key;
    const sub = [item.latest_date, item.p0_count > 0 ? `P0:${item.p0_count}` : null].filter(Boolean).join(' · ');
    if (sub) control.append(el('span', 'muted nowrap', sub));
    directory.append(control);
  }
  page.append(el('div', 'pair', directory, article));
  openTopic(selected);
  return page;
}

/* ==========================================================================
   Page 4: Places Footprint Map (足迹地图) — Honest Stay vs Transit vs Mention
   ========================================================================== */

async function placesPage() {
  const data = await post(wb + 'places');
  const places = array(data.places);
  const placeLensBar = el('div', 'lens-seg', ...[
    ['visited', t('到访与途经', 'Visited & Transit')],
    ['stay', t('仅真实停留', 'Stays only')],
    ['all', t('全部含提及', 'All incl. mentions')]
  ].map(([k, lbl]) => button(lbl, () => { state.placeFilter = k; render(); }, '', state.placeFilter === k)));
  const page = el('div', '', heading(t('足迹地图', 'Footprint Atlas'), placeLensBar));
  if (!places.length) {
    page.append(empty(t('暂无地点索引。', 'No places index available.')));
    return page;
  }
  const mapPlaces = state.placeFilter === 'stay'
    ? places.filter(p => (p.visit_kind || (p.visit_days > 0 ? 'stay' : 'mention')) === 'stay')
    : state.placeFilter === 'visited'
      ? places.filter(p => (p.visit_kind || (p.visit_days > 0 ? 'stay' : 'mention')) !== 'mention')
      : places;
  if (!mapPlaces.length) {
    page.append(empty(t('当前筛选下暂无对应地点，可切换「全部含提及」查看。', 'No places match this filter.')));
    return page;
  }
  const effectiveMapPlaces = mapPlaces;
  const selected = effectiveMapPlaces.find(place => place.place_id === state.place) || effectiveMapPlaces[0];
  const article = el('article', 'surface article');
  const menu = el('div', 'actions');
  const bookmarks = workbenchSelectors(data);
  let marker = 0;

  async function visit(place, center = false, pushHistory = false) {
    const current = ++marker;
    state.place = place.place_id;
    if (pushHistory) syncHash('places', { id: place.place_id });
    for (const item of menu.children) item.setAttribute('aria-pressed', item.value === place.place_id);
    map?.setSelectedPin?.(place.place_id, center);

    const kind = place.visit_kind || (place.visit_days > 0 ? 'stay' : 'mention');
    const kindText = kind === 'stay'
      ? t(`到访停留 · ${place.stay_days ?? place.visit_days ?? 0} 天`, `Stayed · ${place.stay_days ?? place.visit_days ?? 0}d`)
      : kind === 'transit'
        ? t(`仅途经 · ${place.transit_days ?? place.visit_days ?? 0} 次`, `Transit · ${place.transit_days ?? place.visit_days ?? 0}`)
        : t('专题提及地点', 'Mentioned place');

    article.replaceChildren(
      el('h2', 'editorial-title', place.name),
      el('div', 'meta', el('span', `place-status-pill ${kind}`, kindText),
        place.transit_days > 0 && kind === 'stay' && small(t(`另有 ${place.transit_days} 次途经`, `+ ${place.transit_days} transits`))),
      place.summary && el('p', 'person-bio-text', place.summary)
    );

    const highlights = array(place.highlights);
    if (highlights.length) {
      article.append(info(kind === 'stay' ? t('当地停留经历', 'Stay experiences') : t('关联专题动态', 'Topic highlights'),
        highlights.map(item => el('div', 'record',
          el('div', 'meta', time(item.date), link(t('回到当天长卷 →', 'Open day →'), () => view('river', item.date))),
          el('h3', '', item.title)))));
    } else if (kind === 'transit') {
      article.append(notice(t(`你在${place.name}仅有跨城途经记录，暂无可归属的停留事件。`, `Only transit pass-throughs recorded for ${place.name}.`)));
    }

    const transitNotes = array(place.transit_notes);
    if (transitNotes.length) {
      article.append(info(t('过境途经记录', 'Transit passes'),
        transitNotes.map(item => el('div', 'record',
          el('div', 'meta', time(item.date), link(t('查看当天行程 →', 'View day →'), () => view('river', item.date))),
          el('p', '', item.title)))));
    }

    const status = el('div', '', loading());
    article.append(status);
    try {
      const result = await post(wb + 'places', { place_id: place.place_id }, bookmarks);
      if (marker !== current) return;
      const stayMems = array(result.stay_memories);
      const mentionMems = array(result.mention_memories).length ? array(result.mention_memories) : (stayMems.length ? [] : array(result.memories));
      const nodes = [];
      if (stayMems.length) {
        nodes.push(info(t(`当地停留期记忆（${stayMems.length}）`, `Memories during stays (${stayMems.length})`), stayMems.map(m => memory(m, { compact: true }))));
      }
      if (mentionMems.length) {
        nodes.push(el('details', '',
          el('summary', '', t(`记忆或业务中提及「${place.name}」（${mentionMems.length} 条，非亲身停留）`, `Text mentions (${mentionMems.length})`)),
          ...mentionMems.map(m => memory(m, { compact: true }))));
      }
      status.replaceChildren(...nodes);
    } catch (error) {
      if (marker === current) status.replaceChildren(errorState(error, () => visit(place)));
    }
  }

  const map = slippyMap({
    pins: effectiveMapPlaces,
    className: 'places-geo',
    defaultHeight: 410,
    ariaLabel: t('足迹地图', 'Places map'),
    selectedPinId: selected.place_id,
    onSelectPin: place => visit(place, false, true)
  });

  for (const place of effectiveMapPlaces) {
    const kind = place.visit_kind || (place.visit_days > 0 ? 'stay' : 'mention');
    const dotClass = kind === 'stay' ? 'emerald' : (kind === 'transit' ? 'amber' : 'blue');
    const control = button('', () => visit(place, true, true), '', place.place_id === selected.place_id);
    control.append(el('span', `micro-dot ${dotClass}`), ' ', place.name);
    control.value = place.place_id;
    menu.append(control);
  }
  const legend = el('div', 'constellation-legend',
    el('span', '', el('span', 'micro-dot emerald'), t(' 真实停留', ' Stayed')),
    el('span', '', el('span', 'micro-dot amber'), t(' 仅途经', ' Transit')),
    el('span', '', el('span', 'micro-dot blue'), t(' 专题提及', ' Mentioned')));
  page.append(el('div', 'map-layout', el('div', 'surface map-panel', map, menu, legend), article));
  visit(selected);
  return page;
}

/* ==========================================================================
   Page 5: Self & Follow-ups (自我与待跟进) — Fixed Routing + Wiki P0 Integration
   ========================================================================== */

async function selfPage() {
  const page = el('div', '', heading(t('自我与待跟进', 'Self & follow-ups')));
  const tabs = [
    ['preferences', t('我的偏好与原则', 'Principles & preferences')],
    ['commitments', t('还悬着的事', 'Open follow-ups')],
    ['conflicts', t('待核冲突', 'Conflicts to verify')]
  ];
  page.append(el('div', 'tabs', ...tabs.map(([key, label]) => button(label, () => view('self', key), '', state.self === key))));
  const section = el('article', 'surface article');
  page.append(section);

  if (state.self === 'preferences') {
    const data = await post(wb + 'memories', { kind: 'preference', status: 'active', limit: 60, offset: 0 });
    const all = array(data.memories);
    const personal = all.filter(m => classifyMemory(m) !== 'system');
    const aiRules = all.filter(m => classifyMemory(m) === 'system');
    section.append(info(t(`个人与生活偏好（${personal.length}）`, `Personal preferences (${personal.length})`),
      personal.map(m => memory(m, { compact: true })),
      t('暂未提炼出独立的生活偏好卡，系统会随回忆沉淀自动补充。', 'No personal preference cards yet.')));
    if (aiRules.length) {
      section.append(el('details', '',
        el('summary', '', t(`AI 与系统协作偏好（${aiRules.length} 条，供数字分身遵循）`, `AI workflow preferences (${aiRules.length})`)),
        ...aiRules.map(m => memory(m, { compact: true }))));
    }
  } else if (state.self === 'conflicts') {
    const [ctx, wiki] = await Promise.all([post(wb + 'context', { limit: 100 }), post(wb + 'wiki')]);
    const ledgerConflicts = array(ctx.conflicts);
    const wikiConflicts = array(wiki.topics).filter(tp => tp.status === 'active' && tp.conflict_count > 0);
    if (ledgerConflicts.length) {
      section.append(info(t('账本待核冲突', 'Ledger conflicts'), ledgerConflicts.map(conflict)));
    }
    if (wikiConflicts.length) {
      section.append(info(t('专题待核冲突（来自现役 L2 专题）', 'Topic conflicts'),
        wikiConflicts.map(tp => el('div', 'record',
          el('h3', '', link(`${tp.title} · ${tp.conflict_count} 处冲突`, () => view('wiki', tp.topic_key))),
          el('div', 'meta', tp.domain, tp.latest_date && time(tp.latest_date)),
          tp.summary && el('p', 'muted', tp.summary)))));
    }
    if (!ledgerConflicts.length && !wikiConflicts.length) section.append(empty(t('当前无待核冲突。', 'No open conflicts.')));
  } else {
    const [riverData, wiki] = await Promise.all([post(wb + 'river', { limit: 1, date_offset_minutes: localTzOffset }), post(wb + 'wiki')]);
    const cards = array(riverData.upcoming).filter(card => card.kind === 'commitment' && card.item_id);
    const cal = array(riverData.upcoming).filter(card => card.kind === 'calendar');
    const p0Topics = array(wiki.topics).filter(tp => tp.status === 'active' && tp.p0_count > 0);

    if (cards.length) {
      section.append(info(t('未结承诺', 'Open commitments'), cards.map(commitment)));
    }
    if (cal.length) {
      section.append(info(t('近期日程', 'Upcoming calendar'), cal.map(item =>
        el('div', 'record', el('div', 'meta', time(item.date), item.time && time(item.time)), el('h3', '', item.title), item.summary && el('p', 'muted', item.summary)))));
    }
    if (p0Topics.length) {
      section.append(info(t('现役专题 P0 关注事项', 'Active Topic P0 Escalations'),
        p0Topics.map(tp => el('div', 'record',
          el('h3', '', link(`${tp.title} · ${tp.p0_count} 项 P0`, () => view('wiki', tp.topic_key))),
          el('div', 'meta', tp.domain, tp.latest_date && time(tp.latest_date)),
          tp.summary && el('p', 'muted', tp.summary)))));
    }
    if (!cards.length && !cal.length && !p0Topics.length) section.append(empty(t('当前没有悬而未决的跟进事项。', 'Nothing pending.')));
  }
  return page;
}

/* ==========================================================================
   Global Search (⌘K) — Includes People, Places, Topics, Memories & Evidence
   ========================================================================== */

function searchEvidence(hit, snapshot) {
  return el('div', 'record', el('div', 'meta', sourceLabel(hit.source_label), hit.speaker, ...array(hit.topic_titles)),
    el('blockquote', 'quote', hit.window_excerpt || hit.excerpt), link(t('查看精确原话', 'Verify exact quote'), () => {
      showQuote({ occurrence_id: hit.winning_occurrence_id, start_byte: hit.start_byte, end_byte: hit.end_byte, snapshot });
    }));
}

let searchGeneration = 0;
$('#global-search').addEventListener('submit', async event => {
  event.preventDefault();
  const marker = ++searchGeneration;
  const query = $('#search-query').value.trim();
  const results = $('#search-results');
  if (!query) { results.replaceChildren(); return; }
  results.replaceChildren(loading());
  const jump = (name, target) => { searchDialog.close(); view(name, target); };
  try {
    const data = await post(wb + 'unified_search', { query });
    if (marker !== searchGeneration) return;
    results.replaceChildren(
      info(t('人物', 'People'), array(data.people).map(item => el('div', 'record', link(item.canonical_name, () => jump('people', item.canonical_entity_id || item.canonical_name)), item.role && small(` · ${item.role}`)))),
      info(t('地点', 'Places'), array(data.places).map(item => el('div', 'record', link(item.name, () => jump('places', item.place_id)), item.summary && el('p', 'muted', item.summary)))),
      info(t('专题', 'Topics'), array(data.topics).map(item => el('div', 'record', link(item.title, () => jump('wiki', item.topic_key))))),
      info(t('记忆', 'Memories'), array(data.memories).map(m => memory(m, { compact: true }))),
      info(el('span', 'evidence-heading', t('原话', 'Evidence'), data.evidence_search_mode &&
        el('small', 'search-mode', data.evidence_search_mode === 'hybrid_rrf' ? '混合语义 · Hybrid RRF' : '词法 · Lexical')),
      data.evidence_status
        ? [notice(t('原话扫描达到字节上限。', 'Evidence scan reached byte limit.'))]
        : array(data.evidence).map(hit => searchEvidence(hit, { known_seq: data.known_seq, valid_at_utc_us: data.valid_at_utc_us }))));
  } catch (error) {
    if (marker === searchGeneration) results.replaceChildren(errorState(error, () => $('#global-search').requestSubmit()));
  }
});

/* ==========================================================================
   System & Audit Drawer (Engineering tools cleanly separated from Memoir UI)
   ========================================================================== */

function showCandidate(preview) {
  const node = el('details', 'record', el('summary', '', preview.headline));
  const sources = (entries, staged) => array(entries).map(entry => el('div', 'record',
    entry.excerpt && el('blockquote', 'quote', entry.excerpt), link(t('核对来源', 'Inspect source'), () => {
      const snapshot = { known_seq: preview.known_seq, valid_at_utc_us: preview.valid_at_utc_us };
      if (staged) {
        openEvidence(t('候选证据', 'Candidate evidence'), async () => {
          const data = await post('/api/review/source', { candidate_id: preview.candidate_id, anchor_id: entry.anchor_id, ...snapshot }, {});
          return [el('blockquote', 'quote', data.excerpt || data.quote || JSON.stringify(data, null, 2))];
        });
      } else {
        const selected = entry.occurrence_id ? { occurrence_id: entry.occurrence_id } :
          { revision_id: entry.revision_id, start_byte: entry.start_byte, end_byte: entry.end_byte };
        showQuote({ ...selected, snapshot });
      }
    })));
  node.append(el('p', 'muted', `${preview.transition.before} → ${preview.transition.after}`),
    info(t('已批准基线', 'Approved baseline'), sources(preview.before_evidence, false)),
    info(t('提议证据', 'Proposed evidence'), sources(preview.after_evidence, true)));
  if (array(preview.gaps).length) node.append(notice(preview.gaps.join(' · ')));
  const locked = state.readOnly || historicalView();
  const note = el('input');
  note.disabled = locked;
  const status = el('div');
  const actions = el('div', 'actions');
  const tokens = preview.cas_tokens;
  const controls = [];
  for (const [action, label] of [['approve', t('批准', 'Approve')], ['reject', t('驳回', 'Reject')], ['snooze', t('延后一天', 'Snooze')]]) {
    const control = button(label, async () => {
      controls.forEach(b => { b.disabled = true; });
      const payload = { candidate_id: preview.candidate_id, reviewer: 'workbench-reviewer',
        candidate_digest: tokens.candidate_digest, expected_head_seq: tokens.expected_head_seq };
      try {
        if (action === 'snooze') {
          payload.until_utc_us = String((Date.now() + 86400000) * 1000);
          payload.rationale = note.value.trim() || null;
          await post('/api/review/snooze', payload, {});
        } else {
          await post('/api/review', { ...payload, expected_target_head: tokens.expected_target_head, action, note: note.value.trim() }, {});
        }
        refreshAudit.forEach(refresh => refresh());
        render();
      } catch (error) { status.replaceChildren(errorState(error)); }
    });
    control.disabled = locked || !tokens || (action === 'approve' && !preview.applicable);
    controls.push(control);
    actions.append(control);
  }
  node.append(el('label', '', t('审核备注', 'Review note'), note), actions, status);
  if (locked) node.append(small(lockLabel()));
  return node;
}

function lazyAudit(selector, read) {
  const target = $(selector);
  const container = target.closest('details');
  const refresh = async () => {
    target.replaceChildren(loading());
    try { target.replaceChildren(...await read()); }
    catch (error) { target.replaceChildren(errorState(error, refresh)); }
  };
  container.addEventListener('toggle', () => { if (container.open && audit.open) refresh(); });
  return () => { if (container.open) refresh(); };
}

function inspectorForm() {
  const query = el('input');
  query.type = 'search'; query.required = true;
  query.placeholder = t('调试检索词', 'Search query');
  const submit = el('button', '', t('运行检索', 'Run'));
  let route = 'auto';
  const routeSelect = select(t('检索路由', 'Route'), ['auto', 'hybrid', 'lexical'].map(id => [id, id]), route, value => { route = value; });
  const form = el('form', 'audit-form', query, routeSelect, submit);
  const result = el('pre');
  form.addEventListener('submit', async event => {
    event.preventDefault();
    submit.disabled = true;
    try {
      const response = await post('/api/search', { query: query.value, unit: 'record', route, limit: 10 });
      result.textContent = JSON.stringify(response, null, 2);
    } catch (error) { result.textContent = error.message; }
    finally { submit.disabled = false; }
  });
  return [form, result];
}

async function ledgerInfo() {
  const infoData = await post(wb + 'overview');
  const v = infoData.view;
  const seq = el('input');
  seq.type = 'number'; seq.min = '0'; seq.step = '1'; seq.placeholder = t('最新', 'Latest');
  seq.value = state.watermark.known_seq ?? '';
  const dateInput = el('input');
  dateInput.type = 'text'; dateInput.placeholder = 'RFC 3339'; dateInput.value = state.watermark.valid_at ?? '';
  const set = el('button', '', t('读取快照', 'Read snapshot'));
  const clear = button(t('回到最新', 'Latest'), () => { titles.clear(); state.watermark = {}; audit.close(); render(); });
  const form = el('form', 'audit-form', el('label', '', t('账本序号', 'Ledger seq'), seq),
    el('label', '', t('有效时间', 'Valid time'), dateInput), set, clear);
  const status = el('div');
  form.addEventListener('submit', async event => {
    event.preventDefault();
    const snapshot = {};
    if (seq.value) snapshot.known_seq = Number(seq.value);
    if (dateInput.value.trim()) snapshot.valid_at = dateInput.value.trim();
    set.disabled = true;
    try {
      await post(wb + 'overview', {}, snapshot);
      titles.clear(); state.watermark = snapshot; audit.close(); render();
    } catch (error) { status.replaceChildren(errorState(error)); }
    finally { set.disabled = false; }
  });
  const coverage = array(infoData.coverage).map(row => el('div', 'record', el('h3', '', topicTitle(row.topic_key)),
    el('div', 'meta', row.source_scope, row.status, row.covered_through_utc_us && time(dateString(row.covered_through_utc_us)))));
  return [el('dl', '',
    el('dt', '', t('模式', 'Mode')), el('dd', '', lockLabel()),
    el('dt', '', t('账本序号', 'Ledger seq')), el('dd', '', count(v.known_seq)),
    el('dt', '', 'Snapshot Root'), el('dd', '', v.snapshot_root),
    el('dt', '', t('有效时间', 'Valid time')), el('dd', '', time(new Date(Number(v.valid_at_utc_us) / 1000).toLocaleString()))),
  form, status, el('h3', '', t('信源覆盖水位', 'Source coverage')), ...(coverage.length ? coverage : [empty()])];
}

const refreshAudit = [
  lazyAudit('#ledger-info', ledgerInfo),
  lazyAudit('#review-queue', async () => {
    await loadAccess();
    const queue = await post('/api/review/queue', {}, {});
    const pending = [...array(queue.pending), ...array(queue.snoozed)];
    return pending.length ? pending.map(showCandidate) : [empty()];
  }),
  lazyAudit('#inspector', inspectorForm),
  lazyAudit('#evolution-log', async () => {
    const result = await post(wb + 'memories', { limit: 20 });
    return result.memories.length ? result.memories.map(m => memory(m, { showOverride: true })) : [empty()];
  }),
  lazyAudit('#counterparties', async () => {
    const result = await post(wb + 'commitments', { limit: 20 });
    return result.commitments.length ? result.commitments.map(commitment) : [empty()];
  }),
  lazyAudit('#memoir-log', async () => {
    const result = await post(wb + 'observations', { limit: 20 });
    return result.observations.length ? result.observations.map(item => el('div', 'record', item.summary || item.observation?.summary || item.observation_id)) : [empty()];
  }),
  lazyAudit('#skills-log', async () => {
    const result = await post(wb + 'skills', { limit: 20 });
    return result.skills.length ? result.skills.map(item => memory(item.memory || item.item || item)) : [empty()];
  })
];

function launchSearch() {
  openModal(searchDialog);
  $('#search-query').focus();
}

for (const dialog of [searchDialog, audit, evidenceDialog]) {
  $('.close', dialog).addEventListener('click', () => dialog.close());
  dialog.addEventListener('click', event => {
    const rect = dialog.getBoundingClientRect();
    if (event.target === dialog && (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom)) dialog.close();
  });
}
$('#open-search').addEventListener('click', launchSearch);
$('#open-audit').addEventListener('click', () => { openModal(audit); refreshAudit.forEach(refresh => refresh()); });
try {
  const saved = localStorage.getItem('boatmem-theme');
  if (saved === 'charcoal' || saved === 'paper') document.documentElement.dataset.theme = saved;
} catch { /* ignore */ }
function themeIndicator() {
  const charcoal = document.documentElement.dataset.theme === 'charcoal';
  $('#theme').textContent = charcoal ? '☀' : '☾';
  $('#theme').setAttribute('aria-pressed', charcoal);
}
themeIndicator();
$('#theme').addEventListener('click', () => {
  const root = document.documentElement;
  root.dataset.theme = root.dataset.theme === 'charcoal' ? 'paper' : 'charcoal';
  try { localStorage.setItem('boatmem-theme', root.dataset.theme); } catch { /* ignore */ }
  themeIndicator();
  for (const m of document.querySelectorAll('.geo-map')) m.redrawMap?.();
});
window.addEventListener('hashchange', render);
document.addEventListener('keydown', event => {
  if ((event.metaKey || event.ctrlKey) && low(event.key) === 'k') {
    event.preventDefault();
    if (!evidenceDialog.open && !audit.open) launchSearch();
  }
});
const pages = { river: riverPage, people: peoplePage, wiki: wikiPage, places: placesPage, self: selfPage };
render();
