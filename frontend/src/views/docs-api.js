// The API tab of /docs, rendered from /api/openapi.json. Everything said about a route comes from
// that document and is escaped; this file only lays it out.
import { html, raw } from '../lib/html.js';
import { copyBtn } from '../lib/ui.js';

const GROUPS = [
  ['Blocks', /^\/api\/(tip|blocks?)(\/|\.|$)/],
  ['Transactions', /^\/api\/(tx|trace)(\/|$)/],
  ['Addresses and balances', /^\/api\/(address|balances|wallet)/],
  ['Mempool and fees', /^\/api\/(mempool|fees)/],
  ['Network and pools', /^\/api\/(network|pools?)(\/|\.|$)/],
  ['Labels', /^\/api\/labels/],
  ['Search, live events and server', /./],
];
const FIELD_DEPTH = 3;
const JSON_TYPE = 'application/json';

/** `code` spans of the document's descriptions; the text is escaped first. */
const prose = (text) => raw(html`${text || ''}`.s.replace(/`([^`]+)`/g, '<code>$1</code>'));
export const routeId = (method, path) => `api-${method}-${path.replace(/^\/api\//, '').replace(/[^a-z0-9]+/gi, '-').replace(/-$/, '')}`;

const refName = (schema) => schema?.$ref?.split('/').pop();
const deref = (spec, schema) => (refName(schema) ? { ...spec.components.schemas[refName(schema)], ...schema, $ref: undefined } : schema || {});

function typeName(spec, schema) {
  const s = deref(spec, schema);
  if (s.oneOf) return s.oneOf.map((c) => typeName(spec, c)).join(' or ');
  if (s.enum) return s.enum.join(' | ');
  if (s.type === 'array') return `array of ${typeName(spec, s.items)}`;
  if (refName(schema)) return s.type === 'object' ? 'object' : [s.type].flat().join(' or ');
  return [s.type || 'any'].flat().join(' or ');
}

/** The schema whose properties describe `schema`, through arrays, maps and "null or T". */
function inner(spec, schema, path) {
  const s = deref(spec, schema);
  if (s.oneOf) return inner(spec, s.oneOf.find((c) => c.type !== 'null'), path);
  if (s.type === 'array') return inner(spec, s.items, `${path}[]`);
  if (!s.properties && typeof s.additionalProperties === 'object') return inner(spec, s.additionalProperties, `${path}.<key>`);
  return { s, path };
}

/** Flat rows `{ name, type, required, description }` of a schema, nested fields dotted. */
export function fields(spec, schema, prefix = '', depth = 0) {
  const { s, path } = inner(spec, schema, prefix);
  const out = [];
  for (const [key, value] of Object.entries(s.properties || {})) {
    const name = path ? `${path}.${key}` : key;
    out.push({ name, type: typeName(spec, value), required: (s.required || []).includes(key), description: value.description || deref(spec, value).description });
    if (depth < FIELD_DEPTH) out.push(...fields(spec, value, name, depth + 1));
  }
  return out;
}

const fieldTable = (rows) => html`<div class="doc-scroll"><table class="t doc-t"><thead><tr><th>Field</th><th>Type</th><th>Meaning</th></tr></thead><tbody>${rows.map((r) => html`<tr>
  <td><code>${r.name}</code>${r.required ? '' : html` <span class="faint">optional</span>`}</td><td class="dim">${r.type}</td><td>${prose(r.description)}</td></tr>`)}</tbody></table></div>`;

function rangeOf(schema) {
  const out = [];
  if (schema.minimum != null && schema.maximum != null) out.push(`${schema.minimum} to ${schema.maximum}`);
  else if (schema.minimum != null) out.push(`at least ${schema.minimum}`);
  if (schema.default != null) out.push(`default ${schema.default}`);
  return out.join(', ');
}

const paramTable = (spec, params) => html`<div class="doc-scroll"><table class="t doc-t"><thead><tr><th>Parameter</th><th>Type</th><th>Range</th><th>Meaning</th></tr></thead><tbody>${params.map((p) => html`<tr>
  <td><code>${p.name}</code> <span class="faint">${p.in}${p.required ? ', required' : ''}</span></td><td class="dim">${typeName(spec, p.schema)}</td>
  <td class="dim">${rangeOf(deref(spec, p.schema))}</td><td>${prose(p.description)}</td></tr>`)}</tbody></table></div>`;

const bodySchema = (op) => op.requestBody?.content?.[JSON_TYPE]?.schema;
const contentType = (op) => Object.keys(op.responses['200']?.content || {})[0] || '';

const VARS = { id: 'HEIGHT', txid: 'TXID', addr: 'ADDRESS', slug: 'SLUG', n: 'N' };

/** A shell command for the route; path parameters are shell variables. */
export function curlFor(origin, method, path, op) {
  let url = origin + path.replace(/\{(\w+)\}/g, (_, n) => `$${VARS[n] || n.toUpperCase()}`);
  const required = (op.parameters || []).filter((p) => p.in === 'query' && p.required);
  if (required.length) url += `?${required.map((p) => `${p.name}=$${p.name.toUpperCase()}`).join('&')}`;
  const type = contentType(op);
  const flags = ['-s'];
  if (type === 'text/event-stream') flags.push('-N');
  else if (/csv|ndjson/.test(type)) flags.push('-OJ');
  else if (type === 'application/octet-stream') flags.push('-o response.bin');
  if (method === 'post') flags.push("-H 'content-type: application/json'", '-d "{\\"addresses\\":[\\"$ADDRESS\\"]}"');
  return `curl ${flags.join(' ')} "${url}"`;
}

const statuses = (op) => Object.entries(op.responses).map(([code, r]) => (code === 'default'
  ? 'otherwise an error body' : `${code}${Object.keys(r.content || {})[0] ? ` ${Object.keys(r.content)[0]}` : ` ${r.description || ''}`}`)).join(', ');

const canTry = (method, op) => method === 'get' && contentType(op) === JSON_TYPE;

const tryForm = (path, op) => html`<details class="try"><summary>Try it</summary><form data-try="${path}">
  ${(op.parameters || []).map((p) => html`<label><span>${p.name}</span><input name="${p.name}" data-in="${p.in}" ${p.required ? raw('required') : ''} autocomplete="off" spellcheck="false"></label>`)}
  <button class="btn primary" type="submit">Send request</button></form><div class="try-out" aria-live="polite"></div></details>`;

export function routeSection(spec, origin, { method, path, op }) {
  const id = routeId(method, path);
  const schema = op.responses['200']?.content?.[JSON_TYPE]?.schema;
  const rows = schema ? fields(spec, schema) : [];
  const body = bodySchema(op);
  const curl = curlFor(origin, method, path, op);
  return html`<section class="doc-sec route" id="${id}" data-toc="${path}">
    <h3><span class="verb">${method.toUpperCase()}</span> <code>${path}</code> <a class="anchor" href="/docs?tab=api#${id}" data-anchor="${id}" aria-label="Link to ${path}">#</a></h3>
    <p>${prose(op.summary)}</p>${op.parameters?.length ? paramTable(spec, op.parameters) : ''}
    <dl class="doc-meta"><dt>Status</dt><dd>${statuses(op)}</dd>${op['x-cache'] ? html`<dt>Caching</dt><dd>${prose(op['x-cache'])}</dd>` : ''}</dl>
    <div class="code"><pre><code>${curl}</code></pre>${copyBtn(curl)}</div>
    ${body ? html`<details><summary>Request body</summary>${fieldTable(fields(spec, body))}</details>` : ''}
    ${rows.length ? html`<details><summary>Response fields (${rows.length})</summary>${fieldTable(rows)}</details>` : ''}
    ${canTry(method, op) ? tryForm(path, op) : ''}</section>`;
}

/** The routes by subject: `[[title, [{ method, path, op }]]]`, empty groups left out. */
export function grouped(spec) {
  const out = GROUPS.map(([title]) => [title, []]);
  for (const [path, ops] of Object.entries(spec.paths)) {
    const at = GROUPS.findIndex(([, re]) => re.test(path));
    for (const [method, op] of Object.entries(ops)) out[at][1].push({ method, path, op });
  }
  return out.filter(([, routes]) => routes.length);
}

export function conventions(spec) {
  const rows = spec.info['x-statuses'] || [];
  return html`<section class="doc-sec" id="api-conventions" data-toc="Conventions and status codes"><h3>Conventions and status codes</h3>
    <p>${prose(spec.info.description)}</p><p>${prose(spec.info['x-conventions'])}</p>
    ${rows.length ? html`<div class="doc-scroll"><table class="t doc-t"><thead><tr><th>Status</th><th>Error code</th><th>Meaning</th></tr></thead><tbody>${rows.map(([s, code, text]) => html`<tr><td class="num">${s}</td><td><code>${code}</code></td><td>${text}</td></tr>`)}</tbody></table></div>` : ''}</section>`;
}

export const groupHead = (title) => html`<div class="doc-group" data-group="${title}"><h2>${title}</h2></div>`;
