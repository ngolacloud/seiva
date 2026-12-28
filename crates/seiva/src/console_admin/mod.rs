//! The optional Delonix Seiva admin console — an **extension** of the Seiva base
//! (ADR 0008), not part of it.
//!
//! Django's signature feature is an auto-generated admin over your models. Seiva
//! has no reflection, but it *does* have the project's full contract at runtime:
//! the OpenAPI document already lists every mounted module's operations and — via
//! `WireSchema` (ADR 0007) — the real request/response shapes. This module turns
//! that into a **self-contained** console: it groups the operations by resource,
//! renders a form for each write operation from the request DTO's schema, and
//! lets you exercise the real (auth-guarded) routes with a bearer token. No
//! per-module code: add a module (`seiva module new`), and it appears.
//!
//! # This is an extension, not the base
//!
//! The framework base (`seiva::http`) carries **no** admin code and answers `404`
//! for `/admin`. A composition root opts the console in explicitly and must
//! recompile for it to appear:
//!
//! ```no_run
//! use axum::Router;
//! # fn module_routers() -> Router { Router::new() }
//! // Merge into the pre-layer `modules` router, BEFORE `router_with_modules`
//! // wraps it — so /admin gets authn (the Principal populated), the security
//! // headers and the rate limit like any module route.
//! let modules: Router = module_routers();
//! let modules = seiva::console_admin::mount(modules); // adds GET /admin (+ registry)
//! // let app = seiva::http::router_with_modules(health, &security, auth, modules);
//! ```
//!
//! Nothing in the base uses it: without the feature `console-admin` the binary has no
//! admin assets and no `/admin` route, and with the feature and no `mount` the route is
//! still a `404`.
//!
//! # Scope of this first cut
//!
//! The console drives the module **operations** the contract declares
//! (create/get/list/…). Generic *data* management — listing and editing rows of
//! a model — and per-module registration with server-side authorization,
//! typed forms and tenant masking are later increments (ADR 0008, Phase 3). This
//! is an OpenAPI-driven operations console, **not** full Django-admin parity.
//!
//! # Security
//!
//! Unlike an API reference that loads a renderer from a CDN, this page is fully
//! self-contained — inline HTML/CSS/JS, no external fetch beyond the same-origin
//! `/admin/openapi.json` and the API calls it makes. Its [`admin_csp`] forbids every
//! remote origin and, crucially, does **not** use `unsafe-inline`: the inline
//! `<style>` and `<script>` are pinned by their SHA-256 hash, computed from the
//! exact bytes served (so the policy and the payload can never drift apart).
//! The console does no authorization of its own — every operation it invokes is
//! guarded server-side by the module's `#[seiva::controller]`; the bearer token
//! is sent only in the `Authorization` header, never in a URL.

use std::sync::Arc;
use std::sync::OnceLock;

use crate::admin::{admin_registry_conflicts, registered_admin_resources, AdminResource};
use crate::identity::Principal;
use axum::extract::{FromRequestParts, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use seiva_core::ports::{AuditEntry, AuditLog, AuditQuery};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The path the console is served at when [`mount`]ed. The base framework does
/// not serve this route; this module does, only once a composition root opts in.
pub const ADMIN_PATH: &str = "/admin";

/// The path serving the authorization-filtered registry the console UI reads to
/// decide which resources to show. Mounted alongside [`ADMIN_PATH`] by
/// [`admin_router`].
pub const REGISTRY_PATH: &str = "/admin/registry.json";

/// The path serving the contract the console builds its forms from. It is not
/// `/openapi.json`, which production closes: this one answers with the document only
/// to a caller who may administer something, and with an empty one to anybody else.
pub const ADMIN_OPENAPI_PATH: &str = "/admin/openapi.json";

/// The path serving the audit trail history (ADR 0013), mounted by
/// [`mount_audit`] when a composition root supplies an [`AuditLog`]. It is a
/// **separate, stateful** opt-in from [`mount`]: the base console needs no store,
/// but the audit view reads one.
pub const AUDIT_PATH: &str = "/admin/audit";

/// The permission a caller must hold to read the audit trail. The endpoint fails
/// **closed** without it (a `403`), so an authenticated-but-unprivileged caller —
/// and the anonymous one — gets nothing. An operator grants this to the roles that
/// may inspect the history.
pub const AUDIT_VIEW_PERM: &str = "audit.view";

/// The opt-in dxjs console page (ADR 0016). Served only when a composition root
/// calls [`mount_dx`]; the default [`ADMIN_PATH`] is the inline hash-pinned page.
pub const ADMIN_DX_PATH: &str = "/admin/dx";

/// The vendored dxjs bundle served to the [`ADMIN_DX_PATH`] page as an external
/// same-origin module (so its `script-src` is `'self'`, not a per-byte hash).
pub const ADMIN_DX_JS_PATH: &str = "/admin/dx.js";

/// The vendored `@dxjs/ui` stylesheet, linked by the [`ADMIN_DX_PATH`] page as an
/// external same-origin sheet (so its `style-src` is `'self'`, not a per-byte
/// hash). The kit only toggles CSS classes, so all of the console's look lives
/// here — no inline `<style>` and no `style=""`.
pub const ADMIN_DX_CSS_PATH: &str = "/admin/dx.css";

/// The console's stylesheet — the exact bytes that go between `<style>` and
/// `</style>`, so the CSP's `style-src` hash is computed over this verbatim.
const ADMIN_CSS: &str = r#"
  :root { color-scheme: light dark; --b: #8883; --fg: #222; --mut: #666; }
  @media (prefers-color-scheme: dark) { :root { --fg: #e8e8e8; --mut: #9aa; } }
  * { box-sizing: border-box; }
  body { font: 15px/1.5 system-ui, sans-serif; margin: 0; color: var(--fg); }
  header { padding: 16px 24px; border-bottom: 1px solid var(--b); display: flex; gap: 16px; align-items: center; flex-wrap: wrap; }
  header h1 { font-size: 18px; margin: 0; }
  header .tok { flex: 1; min-width: 240px; }
  input, textarea, select, button { font: inherit; padding: 6px 8px; border: 1px solid var(--b); border-radius: 6px; background: transparent; color: inherit; }
  input, textarea, select { width: 100%; }
  input[type=checkbox] { width: auto; }
  .clear { font-size: 12px; }
  main { padding: 24px; max-width: 920px; margin: 0 auto; }
  .res { border: 1px solid var(--b); border-radius: 10px; margin: 0 0 20px; overflow: hidden; }
  .res > h2 { margin: 0; padding: 12px 16px; font-size: 16px; background: var(--b); }
  .op { padding: 14px 16px; border-top: 1px solid var(--b); }
  .op .sig { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
  .m { font-weight: 700; font-size: 12px; padding: 2px 8px; border-radius: 5px; border: 1px solid var(--b); }
  .path { font-family: ui-monospace, monospace; }
  .req { font-size: 12px; color: var(--mut); }
  .fields { margin: 10px 0; display: grid; gap: 8px; }
  .fields label { font-size: 13px; color: var(--mut); display: block; }
  .out { font-family: ui-monospace, monospace; white-space: pre-wrap; font-size: 13px; margin-top: 8px; padding: 8px; border: 1px dashed var(--b); border-radius: 6px; display: none; }
  .muted { color: var(--mut); }
  table.tbl { width: 100%; border-collapse: collapse; font-size: 14px; }
  table.tbl th, table.tbl td { text-align: left; padding: 6px 10px; border-top: 1px solid var(--b); vertical-align: top; }
  table.tbl th { color: var(--mut); font-weight: 600; }
  .acts { display: flex; gap: 6px; }
  .acts button { font-size: 12px; padding: 3px 8px; }
  .danger { color: #c0392b; }
  .rowmsg { font-size: 12px; color: var(--mut); padding: 4px 10px; }
  .toolbar { display: flex; gap: 8px; align-items: center; padding: 10px 16px; border-top: 1px solid var(--b); }
  .toolbar .search { flex: 1; min-width: 160px; }
  .toolbar .pagelbl { font-size: 12px; white-space: nowrap; }
  table.tbl th.ord { cursor: pointer; user-select: none; }
  table.tbl th.ord .arrow { font-size: 10px; }
"#;

/// The console's script — the exact bytes that go between `<script>` and
/// `</script>`, so the CSP's `script-src` hash is computed over this verbatim.
/// It attaches handlers via `addEventListener` (no inline `on*` attributes) and
/// escapes every value it renders, so no `unsafe-inline`/`unsafe-hashes` is
/// needed.
const ADMIN_JS: &str = r#"
function esc(s){ return String(s).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])); }
// What a field accepts. A field that an update can clear (`Change<T>`) is published
// as `anyOf` its own schema and `null`.
function kindOf(schema){
  const any = (schema && schema.anyOf) || [];
  const clearable = any.some(s => s.type === 'null');
  const own = clearable ? (any.find(s => s.type !== 'null') || {}) : (schema || {});
  return { type: own.type || 'string', clearable };
}
// One field. `value` is what the record holds, or undefined in a form that starts empty.
function inputFor(name, schema, opts){
  const { value, required, readonly } = opts || {};
  const { type, clearable } = kindOf(schema);
  const empty = value === undefined || value === null;
  const at = `data-k="${esc(name)}" data-type="${esc(type)}"` + (readonly ? ' readonly' : '');
  let field;
  if (type === 'object' || type === 'array') {
    field = `<textarea ${at} rows="3" placeholder="JSON ${esc(type)}">${empty ? '' : esc(JSON.stringify(value))}</textarea>`;
  } else if (type === 'boolean' && required && empty) {
    field = `<input ${at} type="checkbox" />`;
  } else if (type === 'boolean') {
    // Three states: a field left out is not `false`.
    const opt = (v, text) => `<option value="${v}"${String(empty ? '' : value) === v ? ' selected' : ''}>${text}</option>`;
    field = `<select ${at}>${opt('', '—')}${opt('true', 'true')}${opt('false', 'false')}</select>`;
  } else {
    const it = type === 'integer' || type === 'number' ? 'number" step="any' : 'text';
    field = `<input ${at} type="${it}" placeholder="${esc(type)}" value="${empty ? '' : esc(value)}" />`;
  }
  return field + (clearable ? `<span class="clear"><input type="checkbox" data-clear="${esc(name)}" aria-label="clear ${esc(name)}" /> clear</span>` : '');
}
function fieldLabel(name, schema, opts){
  return `<label>${esc(name)} <span class="muted">(${esc(kindOf(schema).type)})</span>${inputFor(name, schema, opts)}</label>`;
}
// The JSON value of a field, or undefined when it is empty.
function valueOf(el){
  if (el.type === 'checkbox') return el.checked;
  if (el.dataset.type === 'string') return el.value === '' ? undefined : el.value;
  const text = el.value.trim();
  if (text === '') return undefined;
  switch (el.dataset.type) {
    case 'integer': case 'number': return Number(text);
    case 'boolean': return text === 'true';
    case 'object': case 'array': return JSON.parse(text);
    default: return el.value;
  }
}
// The body of a write. A field that can be cleared is sent as `null` when its box is
// ticked, and is left out when it did not change. `loaded` is the record being edited.
function collect(root, loaded){
  const clear = new Set([...root.querySelectorAll('[data-clear]')].filter(c => c.checked).map(c => c.dataset.clear));
  const clearable = new Set([...root.querySelectorAll('[data-clear]')].map(c => c.dataset.clear));
  let body = {};
  root.querySelectorAll('[data-k]').forEach(el => {
    const k = el.dataset.k;
    if (clear.has(k)) { body[k] = null; return; }
    let v = valueOf(el);
    const old = loaded ? loaded[k] : undefined;
    const had = old !== undefined && old !== null;
    if (clearable.has(k) && loaded && JSON.stringify(v) === JSON.stringify(had ? old : undefined)) return;
    // Text that was erased is empty text; for any other type there is nothing to send.
    if (v === undefined && had && el.dataset.type === 'string') v = '';
    if (v === undefined) return;
    if (k === '') body = v; else body[k] = v;
  });
  return body;
}
// The names in the `{name}` segments of a path.
function pathNames(path){ return [...path.matchAll(/\{([^}]+)\}/g)].map(m => m[1]); }
// The path with its values. It refuses one that would reach another route: an empty
// segment, or `.` and `..`, which a URL resolves even when they are escaped.
function fillPath(path, values){
  return path.replace(/\{([^}]+)\}/g, (_, name) => {
    const v = String(values[name] === undefined || values[name] === null ? '' : values[name]);
    if (v === '' || v === '.' || v === '..') throw new Error('fill in ' + name);
    return encodeURIComponent(v);
  });
}
// The parameters of an operation as fields. An object in the query is its fields.
function paramFields(op, where){
  const out = [];
  for (const p of op.parameters || []) {
    if (p.in !== where) continue;
    const props = where === 'query' && p.schema && p.schema.properties;
    if (props) out.push(...Object.entries(props)); else out.push([p.name, p.schema]);
  }
  return out;
}
function collectParams(form){
  const read = (where) => {
    const values = {};
    form.querySelectorAll(`[data-in="${where}"] [data-k]`).forEach(el => { const v = valueOf(el); if (v !== undefined) values[el.dataset.k] = v; });
    return values;
  };
  const query = new URLSearchParams(Object.entries(read('query'))).toString();
  return { path: read('path'), query: query ? '?' + query : '' };
}
async function run(ev){
  ev.preventDefault();
  const f = ev.target, out = f.querySelector('.out');
  out.style.display = 'block'; out.textContent = '…';
  let path, body;
  try {
    const params = collectParams(f);
    path = fillPath(f.dataset.path, { ...f.parentValues, ...params.path }) + params.query;
    const fields = f.querySelector('[data-in="body"]');
    if (f.dataset.body) body = fields ? collect(fields) : {};
  } catch (e) { out.textContent = e instanceof SyntaxError ? 'invalid JSON: ' + e : String(e.message || e); return; }
  try {
    const res = await apiCall(f.dataset.method, path, body);
    out.textContent = res.status + ' ' + res.statusText + '\n' + (res.json === null ? res.text : JSON.stringify(res.json, null, 2));
  } catch (e) { out.textContent = 'request failed: ' + e; }
  if (f.after) f.after();
}
// Operations of a registered resource: those of its facade in its version, wherever
// they live, or else those with its resource segment (`/{version}/{resource}`). The
// console shows ONLY these.
function opsForResource(spec, r){
  const byFacade = [], bySegment = [];
  for (const [path, item] of Object.entries(spec.paths || {})) {
    const seg = path.split('/').filter(Boolean);
    for (const method of ['get','post','put','patch','delete']) {
      const op = item[method]; if (!op) continue;
      const o = { method, path, op };
      if (seg[0] === r.version && String(op.operationId || '').startsWith(r.facade.toLowerCase() + '_')) byFacade.push(o);
      if ((seg[1] || seg[0]) === r.resource) bySegment.push(o);
    }
  }
  return byFacade.length ? byFacade : bySegment;
}
function bodySchema(op){ return (((op.requestBody||{}).content||{})['application/json']||{}).schema; }
// A form for one operation. `parent` names the path parameters that the resource's own
// toolbar already asks for.
function formFor(method, path, op, parent){
  const req = op.requires || op['x-seiva-requires'];
  const schema = bodySchema(op);
  const group = (where, fields) => fields.length ? `<div class="fields" data-in="${where}">${fields.join('')}</div>` : '';
  const needed = (schema && schema.required) || [];
  const params = paramFields(op, 'path').filter(([n]) => !(parent || []).includes(n));
  let fields = group('path', params.map(([n,s]) => fieldLabel(n, s, { required: true })))
    + group('query', paramFields(op, 'query').map(([n,s]) => fieldLabel(n, s)));
  if (schema && schema.properties) {
    fields += group('body', Object.entries(schema.properties).map(([n,s]) => fieldLabel(n, s, { required: needed.includes(n) })));
  } else if (schema && schema.type && schema.type !== 'object') {
    fields += `<div class="fields" data-in="body"><label>body <span class="muted">(${esc(schema.type)})</span>${inputFor('', schema)}</label></div>`;
  }
  const form = document.createElement('form'); form.className = 'op';
  form.dataset.method = method.toUpperCase(); form.dataset.path = path;
  if (schema) form.dataset.body = '1';
  form.innerHTML =
    `<div class="sig"><span class="m">${method.toUpperCase()}</span><span class="path">${esc(path)}</span>`
    + (req ? `<span class="req">requires <code>${esc(req)}</code></span>` : `<span class="req">public</span>`) + `</div>`
    + fields + `<button type="submit">Send</button><div class="out"></div>`;
  form.addEventListener('submit', run);
  return form;
}
// Headers for an API call: the bearer from the token field, and JSON when there is a body.
function apiHeaders(body){
  const h = body === undefined ? {} : { 'content-type': 'application/json' };
  const t = document.getElementById('token').value.trim();
  if (t) h['authorization'] = 'Bearer ' + t;
  return h;
}
// Classify a resource's operations by CRUD role, from their verbs and paths.
// list = GET on the facade's own path; create = POST there; get, update and delete =
// GET, PATCH or PUT, and DELETE on `{path}/{id}`. Without a declared route, update and
// delete are POST `{path}/update` and `{path}/delete`.
function classifyOps(spec, r){
  const ops = opsForResource(spec, r);
  if (!ops.length) return {};
  // The facade's own path is the start of every other one. No route is at it when
  // the facade has neither a list nor a create.
  const base = ops.map(o => o.path).reduce((a, b) => b.length < a.length ? b : a);
  if (/\}$/.test(base) || !ops.every(o => o.path === base || o.path.startsWith(base + '/'))) return {};
  const isItem = (o) => /^\/\{[^}]+\}$/.test(o.path.slice(base.length));
  const find = (method, test) => ops.find(o => o.method === method && test(o));
  const at = (path) => (o) => o.path === path;
  const k = {
    base,
    list: find('get', at(base)),
    get: find('get', isItem),
    update: find('patch', isItem) || find('put', isItem) || find('post', at(base + '/update')),
    delete: find('delete', isItem) || find('post', at(base + '/delete')),
  };
  k.create = find('post', at(base))
    || find('post', o => o !== k.update && o !== k.delete && pathNames(o.path).length === pathNames(base).length);
  return k;
}
async function apiCall(method, path, body){
  const opts = { method, headers: apiHeaders(body) };
  if (body !== undefined) opts.body = JSON.stringify(body);
  const res = await fetch(path, opts);
  const text = await res.text();
  let json = null; try { json = JSON.parse(text); } catch (_) {}
  return { ok: res.ok, status: res.status, statusText: res.statusText, json, text };
}
// A resource with a `list` operation gets a real admin table: list + create +
// per-row edit/delete, all through the module's contract operations.
function renderDataResource(r, spec, k){
  const el = document.createElement('div'); el.className = 'res';
  el.innerHTML = `<h2>${esc(r.label)} <span class="muted">${esc(r.namespace)}/${esc(r.resource)}</span></h2>`;
  const fields = (r.list_fields && r.list_fields.length) ? r.list_fields : ['id'];
  const msg = document.createElement('div'); msg.className = 'rowmsg';
  const say = (t) => { msg.textContent = t || ''; };

  // The parent's parameters (`/v1/projects/{project}/disks`): one field each, for every
  // operation of this resource.
  const parentNames = pathNames(k.base);
  const parent = {};
  if (parentNames.length){
    const pb = document.createElement('div'); pb.className = 'toolbar parent';
    for (const name of parentNames){
      const input = document.createElement('input');
      input.dataset.parent = name; input.placeholder = name; input.setAttribute('aria-label', name);
      input.addEventListener('change', () => { parent[name] = input.value.trim(); state.page = 0; refresh(); });
      pb.appendChild(input);
    }
    el.appendChild(pb);
  }

  // Create form (if the caller may create).
  if (k.create && r.can && r.can.create){
    const cf = formFor('post', k.create.path, k.create.op, parentNames);
    cf.parentValues = parent;
    cf.after = () => refresh();
    el.appendChild(cf);
  }

  // Query state driven from the registry's allow-lists (ADR 0009): searchable
  // fields, orderable columns and the page size the module declared.
  const orderable = r.ordering || [];
  const searchable = (r.search_fields && r.search_fields.length) ? r.search_fields : [];
  const state = { search: '', order: orderable[0] || '', desc: false, page: 0, pageSize: r.page_size || 25 };

  // Toolbar: a search box (only if the module declared searchable fields) and
  // prev/next pagination.
  const bar = document.createElement('div'); bar.className = 'toolbar';
  if (searchable.length){
    const si = document.createElement('input');
    si.type = 'search'; si.className = 'search'; si.placeholder = 'search ' + searchable.join(', ');
    si.addEventListener('input', () => { state.search = si.value; state.page = 0; refresh(); });
    bar.appendChild(si);
  }
  const prev = document.createElement('button'); prev.textContent = '‹ Prev'; prev.disabled = true;
  const pageLbl = document.createElement('span'); pageLbl.className = 'muted pagelbl';
  const next = document.createElement('button'); next.textContent = 'Next ›';
  prev.addEventListener('click', () => { if (state.page > 0) { state.page--; refresh(); } });
  next.addEventListener('click', () => { state.page++; refresh(); });
  bar.appendChild(prev); bar.appendChild(pageLbl); bar.appendChild(next);
  el.appendChild(bar);

  const table = document.createElement('table'); table.className = 'tbl';
  const headCells = fields.map(f =>
    orderable.includes(f)
      ? `<th class="ord" data-col="${esc(f)}">${esc(f)} <span class="arrow"></span></th>`
      : `<th>${esc(f)}</th>`).join('');
  table.innerHTML = `<thead><tr>${headCells}<th></th></tr></thead><tbody></tbody>`;
  el.appendChild(table);
  el.appendChild(msg);
  const tbody = table.querySelector('tbody');
  // Clickable ordering headers: first click sorts ascending, next toggles desc.
  table.querySelectorAll('th.ord').forEach(th => th.addEventListener('click', () => {
    const col = th.dataset.col;
    if (state.order === col) state.desc = !state.desc; else { state.order = col; state.desc = false; }
    state.page = 0; refresh();
  }));

  // An operation on one record. The path's own name for the record (`{id}`, `{name}`) is
  // a field of it, or else it is the `id`.
  async function callItem(o, item, body){
    const values = { ...parent };
    for (const name of pathNames(o.path)) {
      if (!parentNames.includes(name)) values[name] = item[name] === undefined ? item.id : item[name];
    }
    try { return await apiCall(o.method.toUpperCase(), fillPath(o.path, values), body); }
    catch (e) { return { ok: false, status: String(e.message || e), text: '' }; }
  }
  function renderRow(item){
    const tr = document.createElement('tr');
    tr.innerHTML = fields.map(f => `<td>${esc(item[f] === undefined || item[f] === null ? '' : item[f])}</td>`).join('');
    const td = document.createElement('td'); td.className = 'acts';
    if (k.update && r.can && r.can.change){
      const b = document.createElement('button'); b.textContent = 'Edit';
      b.addEventListener('click', () => editRow(tr, item)); td.appendChild(b);
    }
    if (k.delete && r.can && r.can.delete){
      const b = document.createElement('button'); b.className = 'danger'; b.textContent = 'Delete';
      b.addEventListener('click', async () => {
        if (!confirm('Delete this record?')) return;
        const res = await callItem(k.delete, item, bodySchema(k.delete.op) ? { id: item.id } : undefined);
        if (res.ok) { say('deleted'); refresh(); } else { say('delete failed: ' + res.status); }
      });
      td.appendChild(b);
    }
    tr.appendChild(td);
    return tr;
  }
  function editRow(tr, item){
    const schema = bodySchema(k.update.op) || {};
    const form = document.createElement('tr');
    const cell = document.createElement('td'); cell.colSpan = fields.length + 1;
    // `id` and `version` ride along read-only: `version` is the optimistic-
    // concurrency token the server checks, so it must be the value we loaded, not
    // something the operator retypes.
    const inputs = Object.entries(schema.properties || {}).map(([c, s]) => fieldLabel(c, s, {
      value: item[c], required: (schema.required || []).includes(c), readonly: c === 'id' || c === 'version',
    })).join(' ');
    cell.innerHTML = `<div class="fields">${inputs}</div><div class="acts"><button data-save>Save</button><button data-cancel>Cancel</button></div>`;
    form.appendChild(cell); tr.replaceWith(form);
    cell.querySelector('[data-cancel]').addEventListener('click', () => refresh());
    cell.querySelector('[data-save]').addEventListener('click', async () => {
      let body;
      try { body = collect(cell, item); } catch (e) { say('invalid JSON: ' + e); return; }
      const res = await callItem(k.update, item, body);
      if (res.ok) { say('saved'); refresh(); } else { say('save failed: ' + res.status + ' ' + res.text); }
    });
  }
  // Only the last refresh may write rows: a slower one could be of another parent.
  let turn = 0;
  async function refresh(){
    const mine = ++turn;
    tbody.innerHTML = '';
    const qs = new URLSearchParams();
    if (state.search) qs.set('search', state.search);
    if (state.order) { qs.set('order', state.order); if (state.desc) qs.set('desc', 'true'); }
    qs.set('page', String(state.page));
    qs.set('page_size', String(state.pageSize));
    let url;
    try { url = fillPath(k.list.path, parent) + '?' + qs.toString(); }
    catch (e) { say(e.message); prev.disabled = next.disabled = true; return; }
    const res = await apiCall('GET', url);
    if (mine !== turn) return;
    if (!res.ok) { say('could not list: ' + res.status); return; }
    const rows = Array.isArray(res.json) ? res.json : [];
    say(rows.length ? '' : (state.page > 0 ? 'no more records' : 'no records yet'));
    for (const item of rows) tbody.appendChild(renderRow(item));
    // Pagination affordances: a full page implies there may be a next one.
    prev.disabled = state.page === 0;
    next.disabled = rows.length < state.pageSize;
    pageLbl.textContent = 'page ' + (state.page + 1);
    // Reflect the current sort in the column arrows.
    table.querySelectorAll('th.ord').forEach(th => {
      const a = th.querySelector('.arrow');
      if (a) a.textContent = (state.order === th.dataset.col) ? (state.desc ? '▼' : '▲') : '';
    });
  }
  refresh();
  return el;
}
function renderResource(r, spec){
  const k = classifyOps(spec, r);
  // A resource exposing a `list` operation renders the full admin table UI.
  if (k.list) return renderDataResource(r, spec, k);
  // Otherwise fall back to the operation forms (an operations-only resource).
  const el = document.createElement('div'); el.className = 'res';
  el.innerHTML = `<h2>${esc(r.label)} <span class="muted">${esc(r.namespace)}/${esc(r.resource)}</span></h2>`;
  let shown = 0;
  for (const {method, path, op} of opsForResource(spec, r)) {
    const isWrite = method !== 'get';
    if (isWrite && !(r.can && (r.can.create || r.can.change))) continue;
    el.appendChild(formFor(method, path, op));
    shown++;
  }
  if (!shown) el.innerHTML += `<div class="op muted">No operations available to you for this resource.</div>`;
  return el;
}
async function load(){
  // The registry is filtered server-side by the caller's Principal, so the
  // bearer token must ride on THIS fetch (not only on the API calls) — otherwise
  // the server sees an anonymous caller and returns nothing. Re-run on token
  // change (wired below) so entering a token reveals the authorized resources.
  const regHeaders = {};
  const tok = document.getElementById('token').value.trim();
  if (tok) regHeaders['authorization'] = 'Bearer ' + tok;
  let reg, spec;
  try {
    [reg, spec] = await Promise.all([
      fetch('/admin/registry.json', { headers: regHeaders }).then(r => { if (!r.ok) throw new Error('registry ' + r.status); return r.json(); }),
      fetch('/admin/openapi.json', { headers: regHeaders }).then(r => { if (!r.ok) throw new Error('contract ' + r.status); return r.json(); }),
    ]);
  } catch (e) {
    document.getElementById('intro').textContent = 'could not load the console: ' + e;
    return;
  }
  const resources = (reg && reg.resources) || [];
  const root = document.getElementById('resources'); root.innerHTML = '';
  document.getElementById('intro').textContent = resources.length
    ? `${resources.length} resource(s) you may administer.`
    : 'No resources are registered for you. A module appears here when it registers an admin resource (seiva module new --admin) and you hold its view permission.';
  for (const r of resources) root.appendChild(renderResource(r, spec));
}
document.getElementById('token').addEventListener('change', load);
load();
"#;

/// The page body between the hashed `<style>`/`<script>` blocks. `{css}`/`{js}`
/// are substituted verbatim so the served inline content equals the hashed
/// bytes.
const ADMIN_SHELL: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Delonix Seiva — Admin</title>
<style>{css}</style>
</head>
<body>
<header>
  <h1>Seiva Admin</h1>
  <div class="tok"><input id="token" placeholder="Bearer token (for guarded operations)" autocomplete="off" /></div>
</header>
<main>
  <p class="muted" id="intro">Loading the service contract…</p>
  <div id="resources"></div>
</main>
<script>{js}</script>
</body>
</html>
"#;

/// The rendered page, assembled once: the shell with the stylesheet and script
/// inlined verbatim (the exact bytes [`admin_csp`] hashes).
fn admin_html() -> &'static str {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        ADMIN_SHELL
            .replacen("{css}", ADMIN_CSS, 1)
            .replacen("{js}", ADMIN_JS, 1)
    })
    .as_str()
}

/// Base64 of the SHA-256 digest of `content` — the value a CSP `'sha256-…'`
/// source expression carries.
fn sha256_b64(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    BASE64.encode(digest)
}

/// The `Content-Security-Policy` for the console: everything same-origin, the
/// inline `<style>`/`<script>` pinned by SHA-256 hash (no `unsafe-inline`), no
/// remote origin at all, and navigation/embedding locked down (`base-uri`,
/// `form-action`, `frame-ancestors` all `'none'`). Computed once from the exact
/// bytes the console serves, so the policy can never drift from the payload.
pub fn admin_csp() -> &'static str {
    static CSP: OnceLock<String> = OnceLock::new();
    CSP.get_or_init(|| {
        format!(
            "default-src 'none'; \
             script-src 'sha256-{js}'; \
             style-src 'sha256-{css}'; \
             connect-src 'self'; \
             img-src 'self' data:; \
             base-uri 'none'; \
             form-action 'none'; \
             frame-ancestors 'none'",
            js = sha256_b64(ADMIN_JS),
            css = sha256_b64(ADMIN_CSS),
        )
    })
    .as_str()
}

/// `GET /admin` — serves the self-contained console under the strict, hash-based
/// [`admin_csp`] (so no `unsafe-inline` is needed and the default `default-src
/// 'none'` does not blank it out).
pub async fn admin_handler() -> Response {
    ([(CONTENT_SECURITY_POLICY, admin_csp())], Html(admin_html())).into_response()
}

/// The authenticated caller, read from the request extensions the `authn`
/// middleware populates. Infallible: a request with no principal (no authn layer,
/// or an anonymous one) resolves to [`Principal::anonymous`], which holds no
/// permissions — so the registry endpoint fails closed, returning nothing.
struct Caller(Principal);

impl<S: Sync> FromRequestParts<S> for Caller {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        // The `authn` middleware stores the caller as `Arc<Principal>` (shared, not
        // deep-cloned — panel finding E2), exactly as `seiva::http::permission_guard`
        // and the `Ctx` extractor read it. Reading a bare `Principal` here would miss
        // the authenticated caller entirely and always fail closed to anonymous.
        Ok(Caller(
            parts
                .extensions
                .get::<std::sync::Arc<Principal>>()
                .map(|p| p.as_ref().clone())
                .unwrap_or_else(Principal::anonymous),
        ))
    }
}

/// Whether `caller` may at least *view* `resource`: its `view` permission is
/// declared (non-empty) and the caller holds it. A resource with an empty `view`
/// permission is hidden from everyone (effectively disabled in the console).
fn may_view(caller: &Principal, resource: &AdminResource) -> bool {
    !resource.permissions.view.is_empty() && caller.has(resource.permissions.view)
}

/// Builds the JSON view of one resource the caller may see, resolving each
/// operation's permission to a `can` flag so the UI hides what the caller cannot
/// do (the server still enforces every guard).
fn resource_json(caller: &Principal, r: &AdminResource) -> serde_json::Value {
    let can = |perm: &str| !perm.is_empty() && caller.has(perm);
    serde_json::json!({
        "namespace": r.namespace,
        "resource": r.resource,
        "label": r.label,
        "facade": r.facade,
        "version": r.version,
        "path": r.path(),
        "list_fields": r.list_fields,
        "search_fields": r.search_fields,
        "filters": r.filters,
        "ordering": r.ordering,
        "page_size": r.page_size,
        "can": {
            "view": can(r.permissions.view),
            "create": can(r.permissions.create),
            "change": can(r.permissions.change),
            "delete": can(r.permissions.delete),
        },
    })
}

/// `GET /admin/registry.json` — the resources the caller is **registered and
/// authorized** to administer. A resource appears only when it is registered
/// (via `register_admin!`) *and* the caller holds its `view` permission;
/// `/openapi.json` membership alone never surfaces a resource here (OWASP
/// API9/API1). A duplicate registration is a `500` so a mis-wire fails loudly
/// rather than silently shadowing one resource with another.
async fn registry_handler(Caller(caller): Caller) -> Response {
    let (status, body) = build_registry(
        &caller,
        &registered_admin_resources(),
        &admin_registry_conflicts(),
    );
    (status, Json(body)).into_response()
}

/// `GET /admin/openapi.json` — the service's contract, for a caller the registry
/// shows at least one resource to. Anybody else gets a document with no paths, the
/// way the registry gives them no resources, so the page still loads.
async fn contract_handler(Caller(caller): Caller) -> Response {
    let administers = registered_admin_resources()
        .iter()
        .any(|resource| may_view(&caller, resource));
    let document = if administers {
        crate::openapi::openapi_document(
            crate::openapi::ApiInfo {
                title: "Delonix Seiva service".to_string(),
                version: crate::VERSION.to_string(),
            },
            &crate::contract::registered_facades(),
        )
    } else {
        serde_json::json!({ "openapi": "3.1.0", "paths": {} })
    };
    // It depends on who asks, so no cache may keep it.
    ([(CACHE_CONTROL, "no-store")], Json(document)).into_response()
}

/// The registry endpoint's pure core: given the caller, the registered resources
/// and any conflicts, produce the status and JSON body. Split out from the
/// handler so it is testable with crafted inputs without touching the
/// process-global link-time inventory.
fn build_registry(
    caller: &Principal,
    resources: &[AdminResource],
    conflicts: &[String],
) -> (StatusCode, serde_json::Value) {
    if !conflicts.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({
                "error": "admin registry has conflicting (namespace, resource) registrations",
                "conflicts": conflicts,
            }),
        );
    }
    let visible: Vec<serde_json::Value> = resources
        .iter()
        .filter(|r| may_view(caller, r))
        .map(|r| resource_json(caller, r))
        .collect();
    (StatusCode::OK, serde_json::json!({ "resources": visible }))
}

/// Validates the admin registry: `Err` listing the conflicting ids when two
/// registrations share a `(namespace, resource)`. A composition root should call
/// this before serving so a double-registration is a startup error:
///
/// ```no_run
/// seiva::console_admin::check().expect("admin registry is consistent");
/// ```
///
/// # Errors
///
/// Returns the conflicting `{namespace}/{resource}` ids when the registry is
/// inconsistent.
pub fn check() -> Result<(), Vec<String>> {
    let conflicts = admin_registry_conflicts();
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(conflicts)
    }
}

/// A `Router` serving the console at [`ADMIN_PATH`], its authorization-filtered
/// registry at [`REGISTRY_PATH`] and the contract at [`ADMIN_OPENAPI_PATH`]. Merge it into an application router, or use
/// [`mount`].
pub fn admin_router() -> Router {
    Router::new()
        .route(ADMIN_PATH, get(admin_handler))
        .route(REGISTRY_PATH, get(registry_handler))
        .route(ADMIN_OPENAPI_PATH, get(contract_handler))
}

/// Mounts the console onto `router` (adds `GET /admin`, `GET /admin/registry.json`
/// and `GET /admin/openapi.json`) and returns it. This is the explicit opt-in a
/// composition root calls; without it the backend has no admin route.
///
/// Call it on the **pre-layer `modules` router**, before
/// `seiva::http::router_with_modules` wraps it — the console's routes then get
/// authn (so `/admin/registry.json` sees the caller's `Principal`), the security
/// headers and the rate limit like any module route. Mounting onto the
/// already-layered application router would leave `/admin` outside every
/// middleware (no authn → the registry would always be empty). Mounting twice is
/// rejected by axum (a duplicate route panics at build time), surfacing a
/// double-mount as a startup error rather than silently.
pub fn mount(router: Router) -> Router {
    router.merge(admin_router())
}

// --- ADR 0013: the audit trail history view ------------------------------

/// The allow-listed filters a caller may set on `GET /admin/audit` through the
/// query-string. This typed struct **is** the allow-list: `serde_urlencoded`
/// ignores any parameter that is not a field here, so an unknown or disallowed key
/// is simply dropped. `tenant` is **deliberately absent** — the audit view is
/// tenant-scoped and the tenant is taken from the caller's [`Principal`], never
/// from the query-string, so a tenant operator cannot ask for another tenant's
/// trail by adding `?tenant=…`.
#[derive(Debug, Default, Deserialize)]
struct AuditQueryParams {
    /// Narrow to this actor subject (exact).
    actor: Option<String>,
    /// Narrow to this target object id (exact).
    object: Option<String>,
    /// Narrow to this outcome, e.g. `"201"`/`"403"` (exact).
    outcome: Option<String>,
    /// Cap the page size; `0`/absent means the port's `DEFAULT_LIMIT`.
    limit: Option<u32>,
}

/// Renders one [`AuditEntry`] as JSON ([`AuditEntry`] is a core port type and does
/// not derive `Serialize`, so the transport owns its wire shape — like
/// [`resource_json`] does for a resource).
fn audit_json(entry: &AuditEntry) -> serde_json::Value {
    serde_json::json!({
        "actor": entry.actor,
        "tenant": entry.tenant,
        "operation": entry.operation,
        "object": entry.object,
        "outcome": entry.outcome,
        "request_id": entry.request_id,
        "details": entry.details
            .iter()
            .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
            .collect::<Vec<_>>(),
    })
}

/// `GET /admin/audit` — the audit trail history (ADR 0013), **tenant-scoped and
/// fail-closed**. The caller must hold [`AUDIT_VIEW_PERM`] or the endpoint returns
/// `403` (so anonymous and unprivileged callers get nothing). The returned page is
/// built from an [`AuditQuery`] whose `actor`/`object`/`outcome`/`limit` come from
/// the allow-listed [`AuditQueryParams`], but whose **`tenant` is taken from the
/// caller's [`Principal`]**, not the query-string — a tenant operator reads only
/// their own tenant's trail, and cannot widen it. A global (tenant-less) principal
/// that holds the permission sees across tenants, which is the deliberate operator
/// escape, mirroring the gateway's audited `Scope::Global`.
async fn audit_handler(
    Caller(caller): Caller,
    State(log): State<Arc<dyn AuditLog>>,
    Query(params): Query<AuditQueryParams>,
) -> Response {
    // Fail closed: no permission, no trail — before a query ever reaches the store.
    if !caller.has(AUDIT_VIEW_PERM) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let query = AuditQuery {
        actor: params.actor,
        // The tenant constraint is the caller's, never the client's (fail-closed):
        // a tenant-bound principal is pinned to its tenant; a global one is `None`
        // (sees all), the audited cross-tenant escape.
        tenant: caller.tenant.clone(),
        object: params.object,
        outcome: params.outcome,
        limit: params.limit.unwrap_or(0),
    };
    match log.query(&query).await {
        Ok(entries) => {
            let page: Vec<serde_json::Value> = entries.iter().map(audit_json).collect();
            (StatusCode::OK, Json(serde_json::json!({ "entries": page }))).into_response()
        }
        Err(error) => {
            // Surface the cause (like the write-side audit middleware) but keep the
            // response body generic — an internal store error is not the caller's.
            tracing::warn!(target: "seiva::admin::audit", %error, "audit query failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A `Router` serving `GET /admin/audit` backed by `log`. The audit store is the
/// route's axum state, so this router carries it; merge it into the pre-layer
/// `modules` router with [`mount_audit`].
pub fn audit_router(log: Arc<dyn AuditLog>) -> Router {
    Router::new()
        .route(AUDIT_PATH, get(audit_handler))
        .with_state(log)
}

/// Mounts the audit history view (`GET /admin/audit`) onto `router`, backed by
/// `log`, and returns it. A **separate opt-in** from [`mount`]: the base console
/// needs no store, so a composition root that wants the history explicitly hands an
/// [`AuditLog`] (the `SqlxAuditLog` of `seiva::persistence::sqlx`, or an in-memory
/// one in tests).
///
/// Mount it on the **pre-layer `modules` router**, before
/// `seiva::http::router_with_modules` wraps it — exactly like [`mount`] — so the
/// route gets authn (the `Principal` the handler reads for its tenant scope and
/// permission), the security headers and the rate limit. Mounting onto the
/// already-layered application router would leave `/admin/audit` outside authn, so
/// every caller would look anonymous and the permission guard would deny all.
pub fn mount_audit(router: Router, log: Arc<dyn AuditLog>) -> Router {
    router.merge(audit_router(log))
}

// --- ADR 0016: the opt-in dxjs console -----------------------------------

/// The vendored dxjs console bundle, built from `examples/seiva-console` in the
/// dxjs repo (`github.com/ngolacloud/dxjs`) and checked in here. Embedded with
/// `include_str!` so the bytes served are exactly the committed artifact (ADR
/// 0016 drift guard). Rebuild + re-vendor when the dxjs console changes.
const ADMIN_DX_JS: &str = include_str!("assets/dx.js");

/// The vendored `@dxjs/ui` stylesheet (the console's design system), served
/// byte-for-byte at [`ADMIN_DX_CSS_PATH`] and linked by the shell. Embedded with
/// `include_str!` so the bytes served are exactly the committed artifact.
const ADMIN_DX_CSS: &str = include_str!("assets/dx.css");

/// The dxjs page shell: an external same-origin module plus an external
/// same-origin stylesheet, no inline script/style — so the page runs under
/// `script-src 'self'` / `style-src 'self'` with no hash and no `unsafe-*`.
const ADMIN_DX_SHELL: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Delonix Seiva — Admin (dxjs)</title>
<link rel="stylesheet" href="/admin/dx.css" />
</head>
<body>
<div id="app"></div>
<script type="module" src="/admin/dx.js"></script>
</body>
</html>
"#;

/// The `Content-Security-Policy` for the dxjs console page: same-origin only, the
/// console loaded as an external `'self'` module (dxjs is CSP-clean by
/// construction — no `eval`, no inline handlers — so no hash/nonce is needed),
/// no remote origin, navigation/embedding locked down.
pub fn admin_dx_csp() -> &'static str {
    "default-src 'none'; \
     script-src 'self'; \
     style-src 'self'; \
     connect-src 'self'; \
     img-src 'self' data:; \
     base-uri 'none'; \
     form-action 'none'; \
     frame-ancestors 'none'"
}

/// `GET /admin/dx` — the opt-in dxjs console page under [`admin_dx_csp`].
pub async fn admin_dx_handler() -> Response {
    (
        [(CONTENT_SECURITY_POLICY, admin_dx_csp())],
        Html(ADMIN_DX_SHELL),
    )
        .into_response()
}

/// `GET /admin/dx.js` — the vendored dxjs bundle, served byte-for-byte.
pub async fn admin_dx_js_handler() -> Response {
    let mut res = ADMIN_DX_JS.into_response();
    res.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    res
}

/// `GET /admin/dx.css` — the vendored `@dxjs/ui` stylesheet, served byte-for-byte
/// and linked by the shell under `style-src 'self'`.
pub async fn admin_dx_css_handler() -> Response {
    let mut res = ADMIN_DX_CSS.into_response();
    res.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/css; charset=utf-8"),
    );
    res
}

/// A `Router` serving the opt-in dxjs console at [`ADMIN_DX_PATH`], its bundle at
/// [`ADMIN_DX_JS_PATH`] and its stylesheet at [`ADMIN_DX_CSS_PATH`]. The dxjs page
/// reads the SAME [`REGISTRY_PATH`] and [`ADMIN_OPENAPI_PATH`] endpoints the inline
/// console uses.
pub fn admin_dx_router() -> Router {
    Router::new()
        .route(ADMIN_DX_PATH, get(admin_dx_handler))
        .route(ADMIN_DX_JS_PATH, get(admin_dx_js_handler))
        .route(ADMIN_DX_CSS_PATH, get(admin_dx_css_handler))
}

/// Opt-in: mount the inline console ([`mount`]) **and** the dxjs console. Use
/// this instead of [`mount`] when a composition root wants the richer dxjs page
/// at `/admin/dx` while keeping `/admin` as the zero-build fallback (ADR 0016).
pub fn mount_dx(router: Router) -> Router {
    mount(router).merge(admin_dx_router())
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::admin::AdminPermissions;

    fn resource(ns: &'static str, res: &'static str, view: &'static str) -> AdminResource {
        AdminResource {
            namespace: ns,
            resource: res,
            label: "L",
            facade: "F",
            version: "v1",
            list_fields: &["id"],
            search_fields: &[],
            filters: &[],
            ordering: &[],
            page_size: 25,
            permissions: AdminPermissions {
                view,
                create: "shop.create",
                change: "",
                delete: "",
            },
        }
    }

    #[test]
    fn a_conflict_is_a_500_and_lists_no_resources() {
        let (status, body) = build_registry(
            &Principal::new("admin", ["shop.read"]),
            &[resource("shop", "products", "shop.read")],
            &["shop/products".to_owned()],
        );
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(body.get("resources").is_none());
        assert_eq!(body["conflicts"][0], "shop/products");
    }

    #[test]
    fn only_resources_the_caller_may_view_are_listed() {
        let resources = [
            resource("shop", "products", "shop.read"),
            resource("secret", "vault", "secret.read"),
        ];
        let caller = Principal::new("clerk", ["shop.read"]);
        let (status, body) = build_registry(&caller, &resources, &[]);
        assert_eq!(status, StatusCode::OK);
        let list = body["resources"].as_array().unwrap();
        assert_eq!(list.len(), 1, "only the authorized resource: {body}");
        assert_eq!(list[0]["resource"], "products");
        assert_eq!(list[0]["path"], "/admin/shop/products");
        // The caller holds view but not create → can.view true, can.create false.
        assert_eq!(list[0]["can"]["view"], true);
        assert_eq!(list[0]["can"]["create"], false);
    }

    #[test]
    fn a_caller_who_may_create_sees_the_create_affordance() {
        let resources = [resource("shop", "products", "shop.read")];
        let caller = Principal::new("mgr", ["shop.read", "shop.create"]);
        let (_, body) = build_registry(&caller, &resources, &[]);
        assert_eq!(body["resources"][0]["can"]["create"], true);
    }

    #[test]
    fn an_anonymous_caller_sees_nothing() {
        let resources = [resource("shop", "products", "shop.read")];
        let (status, body) = build_registry(&Principal::anonymous(), &resources, &[]);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["resources"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn a_resource_with_empty_view_permission_is_hidden_from_everyone() {
        // view="" means "disabled in the console": even a caller holding every
        // other permission cannot see it.
        let resources = [resource("shop", "products", "")];
        let caller = Principal::new("root", ["shop.read", "shop.create"]);
        let (_, body) = build_registry(&caller, &resources, &[]);
        assert_eq!(body["resources"].as_array().unwrap().len(), 0);
    }

    // ADR 0016 drift guard: BOTH vendored payloads must match their recorded
    // SHA-256. `cargo test` is the CI check — if either is re-vendored, the
    // recorded hash in `assets/<name>.sha256` must be updated in the same change,
    // so the served payload can never drift from a recorded, reviewable value.
    //
    // The stylesheet was unguarded until 2026-12-15: it is `include_str!`d and
    // served byte-for-byte from the same vendoring step as the script, and it is
    // the LARGER of the two (65 KiB against 32 KiB), yet only the script had a
    // recorded hash. A re-vendor could change every shipped byte of the console's
    // CSS with nothing to review it against — and `style-src 'self'` does not make
    // stylesheet drift harmless, because the console renders authenticated admin
    // data and CSS can exfiltrate it through attribute selectors and `url()`.
    #[test]
    fn dx_bundle_matches_its_recorded_sha256() {
        let recorded = include_str!("assets/dx.js.sha256").trim();
        assert_eq!(
            sha256_b64(ADMIN_DX_JS),
            recorded,
            "vendored dxjs bundle drifted from assets/dx.js.sha256 — re-vendor from the \
             dxjs repo (examples/seiva-console) and update the recorded hash (ADR 0016)"
        );
    }

    #[test]
    fn dx_stylesheet_matches_its_recorded_sha256() {
        let recorded = include_str!("assets/dx.css.sha256").trim();
        assert_eq!(
            sha256_b64(ADMIN_DX_CSS),
            recorded,
            "vendored dxjs stylesheet drifted from assets/dx.css.sha256 — re-vendor from \
             the dxjs repo (examples/seiva-console) and update the recorded hash (ADR 0016)"
        );
    }
}

/// HTTP tests for `GET /admin/audit`: tenant-scope fail-closed, the allow-list,
/// and the newest-first page — driven over the real router with the in-memory
/// [`RecordingAuditSink`] (which also `impl AuditLog`), no database. A request's
/// `Arc<Principal>` extension stands in for what the authn layer populates (the
/// same extension the write-side audit middleware and the `Caller` extractor read).
#[cfg(test)]
mod audit_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use seiva_core::ports::{AuditEntry, AuditSink};
    use seiva_core::testing::RecordingAuditSink;
    use tower::ServiceExt;

    /// A sink pre-loaded with three entries across two tenants, recorded oldest →
    /// newest (so `acme`'s PATCH is the newest acme row).
    async fn seeded_sink() -> RecordingAuditSink {
        let sink = RecordingAuditSink::new();
        for entry in [
            AuditEntry::new("alice", "POST /v1/accounts/create_user", "201")
                .in_tenant(Some("acme"))
                .on_object(Some("user-1")),
            AuditEntry::new("bob", "DELETE /v1/accounts/user-2", "403")
                .in_tenant(Some("globex"))
                .on_object(Some("user-2")),
            AuditEntry::new("alice", "PATCH /v1/accounts/user-1", "200")
                .in_tenant(Some("acme"))
                .on_object(Some("user-1")),
        ] {
            sink.record(&entry).await.expect("seed");
        }
        sink
    }

    /// Drives `GET /admin/audit{query}` as `principal`, returning the status and the
    /// parsed JSON body.
    async fn get_audit(
        sink: RecordingAuditSink,
        principal: Principal,
        query: &str,
    ) -> (StatusCode, serde_json::Value) {
        let log: Arc<dyn AuditLog> = Arc::new(sink);
        let app = audit_router(log);
        let request = Request::builder()
            .uri(format!("{AUDIT_PATH}{query}"))
            .extension(Arc::new(principal))
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(request).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, body)
    }

    #[tokio::test]
    async fn without_the_view_permission_it_is_403() {
        // An authenticated tenant operator who lacks `audit.view` gets nothing.
        let (status, _) = get_audit(
            seeded_sink().await,
            Principal::in_tenant("alice", "acme", ["accounts.read"]),
            "",
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "fail closed without audit.view"
        );
    }

    #[tokio::test]
    async fn an_anonymous_caller_is_403() {
        let (status, _) = get_audit(seeded_sink().await, Principal::anonymous(), "").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn a_tenant_operator_reads_only_their_own_trail_newest_first() {
        // acme's operator holds the permission: sees exactly acme's two rows, the
        // PATCH (newest) before the POST — globex's row is absent.
        let (status, body) = get_audit(
            seeded_sink().await,
            Principal::in_tenant("alice", "acme", [AUDIT_VIEW_PERM]),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let entries = body["entries"].as_array().expect("entries array");
        assert_eq!(entries.len(), 2, "only acme's rows: {body}");
        assert_eq!(
            entries[0]["operation"], "PATCH /v1/accounts/user-1",
            "newest first"
        );
        assert_eq!(entries[1]["operation"], "POST /v1/accounts/create_user");
        assert!(
            entries.iter().all(|e| e["tenant"] == "acme"),
            "no cross-tenant leak: {body}"
        );
    }

    #[tokio::test]
    async fn the_tenant_cannot_be_widened_from_the_query_string() {
        // acme's operator tries `?tenant=globex` to read another tenant's trail.
        // The param is NOT in the allow-list, so it is ignored and the tenant stays
        // pinned to the caller's — acme's two rows, never globex's.
        let (status, body) = get_audit(
            seeded_sink().await,
            Principal::in_tenant("alice", "acme", [AUDIT_VIEW_PERM]),
            "?tenant=globex",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let entries = body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2, "still only acme's rows");
        assert!(
            entries.iter().all(|e| e["tenant"] == "acme"),
            "the ?tenant override must not escape the caller's tenant: {body}"
        );
    }

    #[tokio::test]
    async fn the_allow_listed_filters_narrow_the_page() {
        // `?outcome=403` combined with the forced tenant: acme has no 403, so empty.
        let (_, acme_403) = get_audit(
            seeded_sink().await,
            Principal::in_tenant("alice", "acme", [AUDIT_VIEW_PERM]),
            "?outcome=403",
        )
        .await;
        assert_eq!(
            acme_403["entries"].as_array().unwrap().len(),
            0,
            "acme has no denied row"
        );

        // A global (tenant-less) operator holding the permission sees across tenants;
        // `?outcome=403` then yields globex's denied delete.
        let (status, body) = get_audit(
            seeded_sink().await,
            Principal::new("root", [AUDIT_VIEW_PERM]),
            "?outcome=403",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let entries = body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "exactly the 403: {body}");
        assert_eq!(entries[0]["actor"], "bob");
        assert_eq!(entries[0]["outcome"], "403");
    }

    #[tokio::test]
    async fn the_limit_is_allow_listed_and_bounds_the_page() {
        // A global operator asks for one row: the newest across all tenants.
        let (status, body) = get_audit(
            seeded_sink().await,
            Principal::new("root", [AUDIT_VIEW_PERM]),
            "?limit=1",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let entries = body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "limit 1 returns one row");
        assert_eq!(
            entries[0]["operation"], "PATCH /v1/accounts/user-1",
            "the newest"
        );
    }
}
