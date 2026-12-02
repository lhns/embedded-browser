// HA-lite: renders a subset of a Home Assistant dashboard on the embedded-browser panel.
// Synthetic, ours; design in docs/js/home-assistant.md on branch ha-design, PR #84. Classic script on the J2 API surface
// (docs/js/j2-design.md sections 14 and 15): no modules, no shadow DOM, no Intl.
'use strict';

const ORIGIN = location.origin;
const CLIENT_ID = ORIGIN + '/'; // HA's auth API wants the client id to be a URL on the redirect's host
const RT_KEY = 'eb-ha.refresh'; // the refresh token, in the device's localStorage; never in the page
// Entity ids per subscribe_entities. Its first event carries the full state of every listed
// entity (about 270 B each on HA's demo), and the panel closes a socket whose unread messages
// pass 64 KB (code 1009). Batches go one at a time; on a 1009 the batch is halved and the
// socket reopened.
const BATCH_START = 100;
const BATCH_MIN = 5;
const TOGGLE = ['light', 'switch', 'fan', 'input_boolean', 'automation', 'cover', 'siren', 'humidifier'];
const ON = ['on', 'open', 'opening', 'playing', 'home', 'unlocked', 'heat', 'cool', 'heat_cool', 'auto'];
const params = new URLSearchParams(location.search);
const DASHBOARD = params.get('dashboard'); // url_path of a dashboard, null for the default

const $ = (sel, root = document) => root.querySelector(sel);
const states = new Map(); // entity_id -> {s, a}
const watchers = new Map(); // entity_id -> [update functions]
let ws = null;
let msgId = 0;
let pending = new Map(); // id -> {resolve, reject}
let events = new Map(); // subscription id -> handler
let subs = []; // this view's subscribe_entities ids
let batch = BATCH_START;
let stage = 'config'; // what the socket is loading: 'config' (dashboard, registry) or 'states'
let watchGen = 0; // bumped by each render, so an older batch loop stops
let firsts = new Map(); // subscription id -> resolve, until its first event
let backoff = 5000;
let config = null;
let viewIndex = 0;
let loginFlow = null;

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function setConn(text, online) {
  const c = $('#conn');
  c.textContent = text;
  c.className = online ? 'online' : 'offline';
}

// ---- Auth (HA's auth API: login flow, then authorization_code and refresh_token grants) ----

function form(obj) {
  return Object.keys(obj).map((k) => `${encodeURIComponent(k)}=${encodeURIComponent(obj[k])}`).join('&');
}

async function token(body) {
  const res = await fetch(`${ORIGIN}/auth/token`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: form(Object.assign({ client_id: CLIENT_ID }, body)),
  });
  if (res.status === 400 || res.status === 403) return null; // revoked, expired or not allowed
  if (!res.ok) throw new Error(`token: HTTP ${res.status}`);
  return res.json();
}

// A fresh access token (they last 30 minutes) from the stored refresh token, or null.
async function accessToken() {
  const rt = localStorage.getItem(RT_KEY);
  if (!rt) return null;
  const t = await token({ grant_type: 'refresh_token', refresh_token: rt });
  if (!t) localStorage.removeItem(RT_KEY);
  return t ? t.access_token : null;
}

async function flowStep(url, body) {
  const res = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const step = await res.json();
  if (!res.ok) throw new Error(step.message || `login: HTTP ${res.status}`);
  return step;
}

// Shows a login-flow form step: its fields come from the step's schema (username and password,
// then an MFA code if the user has one).
// Shows a login-flow form step: its fields come from the step's schema (username and password,
// then an MFA code if the user has one). The form is built and removed, never hidden: hiding a
// subtree that holds script-made nodes after a tap panics in the engine (docs/js/home-assistant.md on branch ha-design, PR #84,
// "Found while building").
function showStep(step, msg) {
  loginFlow = step;
  $('#view').textContent = '';
  const box = $('#login');
  box.textContent = '';
  const form = el('section', 'login');
  form.append(el('h2', null, 'Log in to Home Assistant'));
  const err = step.errors && step.errors.base;
  form.append(el('p', 'login-msg', msg || (err === 'invalid_auth' ? 'Wrong username or password.' : err || '')));
  for (const f of step.data_schema || []) {
    const input = el('input');
    input.setAttribute('name', f.name);
    input.setAttribute('type', f.name === 'password' ? 'password' : 'text');
    form.append(el('label', null, f.name[0].toUpperCase() + f.name.slice(1)), input);
  }
  const go = el('button', null, 'Log in');
  go.dataset.act = 'login';
  form.append(go);
  box.append(form);
  setConn('logged out', false);
}

async function startLogin(msg) {
  const step = await flowStep(`${ORIGIN}/auth/login_flow`, {
    client_id: CLIENT_ID,
    handler: ['homeassistant', null],
    redirect_uri: ORIGIN + location.pathname,
  });
  showStep(step, msg);
}

async function submitLogin() {
  const body = { client_id: CLIENT_ID };
  for (const input of document.querySelectorAll('#login input')) body[input.name] = input.value;
  let step;
  try {
    step = await flowStep(`${ORIGIN}/auth/login_flow/${loginFlow.flow_id}`, body);
  } catch (e) {
    return startLogin(String(e.message)); // the flow expired, or the IP is banned
  }
  if (step.type === 'form') return showStep(step);
  if (step.type !== 'create_entry') return startLogin(`Login stopped: ${step.reason || step.type}`);
  const t = await token({ grant_type: 'authorization_code', code: step.result });
  if (!t) return startLogin('Login was refused.');
  localStorage.setItem(RT_KEY, t.refresh_token);
  $('#login').textContent = '';
  connect();
}

function logout() {
  const rt = localStorage.getItem(RT_KEY);
  localStorage.removeItem(RT_KEY);
  if (rt) fetch(`${ORIGIN}/auth/revoke`, { method: 'POST', headers: { 'Content-Type': 'application/x-www-form-urlencoded' }, body: form({ token: rt }) });
  if (ws) ws.close();
  startLogin();
}

// ---- WebSocket API ----

function send(msg) {
  const id = ++msgId;
  ws.send(JSON.stringify(Object.assign({ id }, msg)));
  return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
}

function subscribe(msg, handler) {
  const id = msgId + 1;
  events.set(id, handler);
  return send(msg);
}

async function connect() {
  setConn('connecting', false);
  let at;
  try {
    at = await accessToken();
  } catch (e) {
    return retry(`offline (${e.message})`);
  }
  if (!at) return startLogin();
  pending = new Map();
  events = new Map();
  subs = [];
  msgId = 0;
  ws = new WebSocket(`${ORIGIN.replace(/^http/, 'ws')}/api/websocket`);
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.type === 'auth_required') ws.send(JSON.stringify({ type: 'auth', access_token: at }));
    else if (msg.type === 'auth_invalid') startLogin('Session ended, please log in again.');
    else if (msg.type === 'auth_ok') {
      backoff = 5000;
      setConn('online', true);
      loadDashboard().catch((e) => {
        if (!e || e.code !== 'closed') showError(`Dashboard: ${(e && (e.message || e.code)) || e}`);
      });
    } else if (msg.type === 'result') {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (p) (msg.success ? p.resolve(msg.result) : p.reject(msg.error));
    } else if (msg.type === 'event') {
      const h = events.get(msg.id);
      if (h) h(msg.event);
    }
  };
  ws.onclose = (ev) => {
    for (const p of pending.values()) p.reject({ code: 'closed' });
    pending = new Map();
    for (const r of firsts.values()) r();
    firsts = new Map();
    if (ev.code === 1009) {
      // A reply passed the panel's 64 KB. The dashboard and the registry cannot be split, and
      // retrying would loop, so those stop with a message; states retry in smaller batches.
      if (stage !== 'states' || batch === BATCH_MIN) {
        setConn('offline', false);
        return showError(`The ${stage === 'states' ? 'entity states are' : 'dashboard is'} too large for this panel (64 KB per message). Use a smaller dashboard: add ?dashboard=<url path> to this page's address.`);
      }
      batch = Math.max(BATCH_MIN, Math.floor(batch / 2));
    }
    retry('offline');
  };
}

function retry(text) {
  setConn(text, false);
  setTimeout(connect, backoff);
  backoff = Math.min(backoff * 2, 60000);
}

function showError(text) {
  const v = $('#view');
  v.textContent = '';
  v.append(el('section', 'card unsupported', text));
}

// ---- Dashboard ----

async function loadDashboard() {
  stage = 'config';
  try {
    config = await send({ type: 'lovelace/config', url_path: DASHBOARD, force: false });
  } catch (e) {
    if (!e || e.code !== 'config_not_found') throw e; // 'closed' is the socket's, see onclose
    config = null;
  }
  if (!config || config.strategy) config = await generated();
  const wanted = params.get('view');
  viewIndex = Math.max(0, (config.views || []).findIndex((v) => v.path === wanted));
  stage = 'states';
  render();
}

// The fallback when the user has no dashboard of their own (HA generates its default one in
// the browser): one entities card per domain, from the entity registry's display list.
async function generated() {
  const reg = await send({ type: 'config/entity_registry/list_for_display' });
  const byDomain = new Map();
  for (const e of reg.entities) {
    if (e.hb || e.ec !== undefined) continue; // hidden, or a config/diagnostic entity
    const d = e.ei.split('.')[0];
    if (!byDomain.has(d)) byDomain.set(d, []);
    byDomain.get(d).push(e.ei);
  }
  const cards = [...byDomain.keys()].sort().map((d) => ({ type: 'entities', title: d, entities: byDomain.get(d) }));
  return { title: 'Home', views: [{ title: 'Home', cards }] };
}

function viewCards(view) {
  if (view.cards) return view.cards;
  const out = []; // sections view: each section is a grid of cards
  for (const s of view.sections || []) for (const c of s.cards || []) out.push(c);
  return out;
}

function render() {
  for (const id of subs) {
    events.delete(id);
    if (ws && ws.readyState === 1) send({ type: 'unsubscribe_events', subscription: id }).catch(() => {});
  }
  subs = [];
  watchers.clear();
  $('#title').textContent = config.title || 'Home';
  const tabs = $('#tabs');
  tabs.textContent = '';
  const views = config.views || [];
  if (views.length > 1) {
    views.forEach((v, i) => {
      const b = el('button', i === viewIndex ? 'active' : '', v.title || v.path || `View ${i + 1}`);
      b.dataset.act = 'view';
      b.dataset.index = String(i);
      tabs.append(b);
    });
  }
  const main = $('#view');
  main.textContent = '';
  const view = views[viewIndex];
  if (!view) return showError('This dashboard has no views.');
  for (const c of viewCards(view)) main.append(card(c));
  watchAll();
}

function entityConf(e) {
  return typeof e === 'string' ? { entity: e } : e || {};
}

function name(conf, id) {
  const s = states.get(id);
  return conf.name || (s && s.a.friendly_name) || id;
}

function stateText(id) {
  const s = states.get(id);
  if (!s) return '...';
  const unit = s.a.unit_of_measurement;
  return unit ? `${s.s} ${unit}` : s.s;
}

function watch(id, fn) {
  if (!id) return;
  if (!watchers.has(id)) watchers.set(id, []);
  watchers.get(id).push(fn);
  fn();
}

function actionButton(text, act, data) {
  const b = el('button', null, text);
  b.dataset.act = act;
  for (const k of Object.keys(data)) b.dataset[k] = data[k];
  return b;
}

function card(c) {
  const fn = CARDS[c.type];
  if (fn) return fn(c);
  const box = el('section', 'card unsupported', `Card type "${c.type}" is not shown on this panel.`);
  if (c.entity) watch(c.entity, () => { box.textContent = `${name(c, c.entity)}: ${stateText(c.entity)}`; });
  return box;
}

function entityRow(conf) {
  const id = conf.entity;
  const row = el('div', 'row');
  const n = el('span', 'name');
  const st = el('span', 'state');
  row.append(n, st);
  const domain = id.split('.')[0];
  if (TOGGLE.includes(domain)) row.append(actionButton('Toggle', 'toggle', { entity: id }));
  else if (domain === 'scene' || domain === 'script') row.append(actionButton('Run', 'turn_on', { entity: id }));
  else if (domain === 'button' || domain === 'input_button') row.append(actionButton('Press', 'press', { entity: id }));
  watch(id, () => {
    const s = states.get(id);
    n.textContent = name(conf, id);
    st.textContent = stateText(id);
    row.className = `row${s && ON.includes(s.s) ? ' on' : ''}${s && s.s === 'unavailable' ? ' unavailable' : ''}`;
  });
  return row;
}

function tapAction(c, id) {
  const a = c.tap_action || {};
  const domain = id ? id.split('.')[0] : '';
  const act = a.action || (TOGGLE.includes(domain) ? 'toggle' : 'none');
  if (act === 'toggle') return { act: 'toggle', entity: id };
  if (act === 'perform-action' || act === 'call-service') {
    return { act: 'action', action: a.perform_action || a.service, data: JSON.stringify(Object.assign({}, a.data || a.service_data, a.target || {})) };
  }
  if (act === 'navigate') return { act: 'navigate', path: a.navigation_path || '' };
  return { act: 'none' };
}

const CARDS = {
  entities(c) {
    const box = el('section', 'card');
    if (c.title) box.append(el('h2', null, c.title));
    for (const e of c.entities || []) {
      const conf = entityConf(e);
      if (conf.entity) box.append(entityRow(conf));
      else if (conf.type === 'section' && conf.label) box.append(el('h2', null, conf.label));
    }
    return box;
  },
  tile(c) {
    const box = el('section', 'card tile');
    const n = el('h2');
    const st = el('p', 'state');
    box.append(n, st);
    const t = tapAction(c, c.entity);
    for (const k of Object.keys(t)) box.dataset[k] = t[k];
    watch(c.entity, () => {
      const s = states.get(c.entity);
      n.textContent = name(c, c.entity);
      st.textContent = stateText(c.entity);
      box.className = `card tile${s && ON.includes(s.s) ? ' on' : ''}`;
    });
    return box;
  },
  button(c) {
    const box = el('section', 'card button-card');
    const n = el('h2', null, c.name || c.entity || '');
    box.append(n);
    const t = tapAction(c, c.entity);
    for (const k of Object.keys(t)) box.dataset[k] = t[k];
    if (c.entity) {
      const st = el('p', 'state');
      if (c.show_state !== false) box.append(st);
      watch(c.entity, () => {
        const s = states.get(c.entity);
        n.textContent = name(c, c.entity);
        st.textContent = stateText(c.entity);
        box.className = `card button-card${s && ON.includes(s.s) ? ' on' : ''}`;
      });
    }
    return box;
  },
  gauge(c) {
    const box = el('section', 'card gauge');
    const n = el('h2');
    const value = el('div', 'value');
    const bar = el('div', 'bar');
    const fill = el('div', 'fill');
    bar.append(fill);
    box.append(n, value, bar);
    const min = c.min === undefined ? 0 : Number(c.min);
    const max = c.max === undefined ? 100 : Number(c.max);
    watch(c.entity, () => {
      const v = Number(states.get(c.entity) ? states.get(c.entity).s : NaN);
      n.textContent = name(c, c.entity);
      value.textContent = stateText(c.entity);
      const pct = isNaN(v) ? 0 : Math.max(0, Math.min(100, ((v - min) / (max - min)) * 100));
      fill.style.width = `${pct}%`;
      const sev = c.severity || {};
      let color = '';
      if (sev.red !== undefined && v >= sev.red) color = ' red';
      else if (sev.yellow !== undefined && v >= sev.yellow) color = ' yellow';
      fill.className = `fill${color}`;
    });
    return box;
  },
  // Without a slider (eng-select-and-range-inputs), brightness moves in 10 % steps.
  light(c) {
    const box = el('section', 'card light');
    const n = el('h2');
    const value = el('div', 'value');
    const controls = el('div', 'controls');
    controls.append(
      actionButton('-', 'bright', { entity: c.entity, step: '-10' }),
      actionButton('Toggle', 'toggle', { entity: c.entity }),
      actionButton('+', 'bright', { entity: c.entity, step: '10' }),
    );
    box.append(n, value, controls);
    watch(c.entity, () => {
      const s = states.get(c.entity);
      n.textContent = name(c, c.entity);
      const b = s && s.a.brightness;
      value.textContent = s && s.s === 'on' && b != null ? `${Math.round((b / 255) * 100)} %` : stateText(c.entity);
      box.className = `card light${s && s.s === 'on' ? ' on' : ''}`;
    });
    return box;
  },
  'vertical-stack'(c) {
    const box = el('section', 'stack');
    for (const x of c.cards || []) box.append(card(x));
    return box;
  },
  'horizontal-stack'(c) {
    const box = el('section', 'stack horizontal');
    for (const x of c.cards || []) box.append(card(x));
    return box;
  },
  grid(c) {
    return CARDS['vertical-stack'](c);
  },
};

// ---- States: subscribe_entities, batched by entity id ----

function compressed(s) {
  return { s: s.s, a: s.a || {} };
}

function changed(id) {
  for (const fn of watchers.get(id) || []) fn();
}

function onEntities(ev) {
  for (const id of Object.keys(ev.a || {})) {
    states.set(id, compressed(ev.a[id]));
    changed(id);
  }
  for (const id of Object.keys(ev.c || {})) {
    const s = states.get(id);
    if (!s) continue;
    const d = ev.c[id];
    if (d['+']) {
      if (d['+'].s !== undefined) s.s = d['+'].s;
      if (d['+'].a) Object.assign(s.a, d['+'].a);
    }
    if (d['-'] && d['-'].a) for (const k of d['-'].a) delete s.a[k];
    changed(id);
  }
  for (const id of ev.r || []) {
    states.delete(id);
    changed(id);
  }
}

// One batch at a time: the next is sent once the previous one's full states have arrived, so
// the panel's 64 KB bound on unread messages holds one batch's reply, not all of them.
async function watchAll() {
  if (!ws || ws.readyState !== 1) return; // the next auth_ok renders and subscribes again
  const gen = ++watchGen;
  const sock = ws;
  const ids = [...watchers.keys()].sort();
  for (const id of states.keys()) if (!watchers.has(id)) states.delete(id);
  for (let i = 0; i < ids.length; i += batch) {
    if (gen !== watchGen || ws !== sock || sock.readyState !== 1) return;
    const sub = msgId + 1;
    subs.push(sub);
    const first = new Promise((resolve) => firsts.set(sub, resolve));
    subscribe({ type: 'subscribe_entities', entity_ids: ids.slice(i, i + batch) }, (ev) => {
      onEntities(ev);
      const r = firsts.get(sub);
      firsts.delete(sub);
      if (r) r();
    }).catch(() => {});
    await first;
  }
}

// ---- Taps (one listener for the page) ----

async function act(t) {
  const d = t.dataset;
  const target = (domain, service, data) => send({ type: 'call_service', domain, service, service_data: data || {}, target: { entity_id: d.entity } });
  t.classList.add('busy');
  try {
    if (d.act === 'toggle') {
      const domain = d.entity.split('.')[0];
      await target(TOGGLE.includes(domain) ? domain : 'homeassistant', 'toggle');
    } else if (d.act === 'turn_on') await target(d.entity.split('.')[0], 'turn_on');
    else if (d.act === 'press') await target(d.entity.split('.')[0], 'press');
    else if (d.act === 'bright') await target('light', 'turn_on', { brightness_step_pct: Number(d.step) });
    else if (d.act === 'action') {
      const [domain, service] = String(d.action).split('.');
      const data = JSON.parse(d.data || '{}');
      await send({ type: 'call_service', domain, service, service_data: data });
    } else if (d.act === 'navigate') {
      const path = d.path.split('/').pop();
      const i = (config.views || []).findIndex((v) => v.path === path);
      if (i >= 0) {
        viewIndex = i;
        render();
      }
    }
  } catch (e) {
    console.log(`action failed: ${JSON.stringify(e)}`);
  } finally {
    t.classList.remove('busy');
  }
}

document.addEventListener('click', (ev) => {
  const t = ev.target.closest('[data-act]');
  if (!t) return;
  const a = t.dataset.act;
  if (a === 'login') submitLogin();
  else if (a === 'logout') logout();
  else if (a === 'view') {
    viewIndex = Number(t.dataset.index);
    render();
  } else if (a !== 'none') act(t);
});

window.addEventListener('DOMContentLoaded', () => {
  connect();
});
