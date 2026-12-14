import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { performance } from 'node:perf_hooks';
import { makeWorkspace } from './item-sync-fixture.mjs';

const origin = new URL(process.env.YOUDO_BENCH_URL ?? 'http://127.0.0.1:18080');
assert(['127.0.0.1', 'localhost', '[::1]'].includes(origin.hostname), 'Use a disposable loopback server');
const account = process.env.YOUDO_BENCH_ACCOUNT;
const token = process.env.YOUDO_BENCH_TOKEN;
assert(account && token, 'Set YOUDO_BENCH_ACCOUNT and YOUDO_BENCH_TOKEN for a disposable empty account');
const lists = Number(process.argv[2] ?? 100);
const perList = Number(process.argv[3] ?? 100);
assert(Number.isSafeInteger(lists) && Number.isSafeInteger(perList) && lists > 0 && perList > 7);

const totals = [];
let generation;
async function call(path, { method = 'GET', body, match, type = 'application/json', key } = {}) {
  const headers = { Authorization: 'Bearer ' + token, 'X-YouDo-Account': account };
  if (body !== undefined) headers['Content-Type'] = type;
  if (key) Object.assign(headers, { 'Idempotency-Key': key, 'X-YouDo-Generation': generation });
  if (match) headers['If-Match'] = '"' + match + '"';
  const start = performance.now();
  const response = await fetch(new URL(origin.pathname.replace(/\/$/, '') + '/api' + path, origin), {
    method, body, headers, redirect: 'error',
  });
  const bytes = Buffer.from(await response.arrayBuffer());
  const elapsedMs = performance.now() - start;
  const requestBytes = body instanceof Uint8Array ? body.length : Buffer.byteLength(body ?? '');
  const result = { elapsedMs, requestBytes, responseBytes: bytes.length, status: response.status, requestId: response.headers.get('X-Request-ID') };
  if (response.ok) result.data = JSON.parse(bytes);
  return result;
}

async function read(path) {
  const first = await call(path);
  assert.equal(first.status, 200);
  let page = first.data;
  let count = 1;
  let bytes = first.responseBytes;
  while (page.nextPage) {
    const next = await call('/v2/pages/' + encodeURIComponent(page.nextPage));
    assert.equal(next.status, 200);
    assert.equal(next.data.readId, page.readId);
    assert.equal(next.data.pageIndex, page.pageIndex + 1);
    page = next.data;
    count++;
    bytes += next.responseBytes;
  }
  return { page, count, bytes };
}

const empty = await read('/v2/snapshot');
assert.equal(empty.count, 1);
assert.equal(empty.page.changes.length, 0, 'Seed a new disposable account for each run');
generation = empty.page.generation;
const workspace = makeWorkspace(lists, perList);
const encoded = Buffer.from(JSON.stringify(workspace));
const chunks = [];
for (let start = 0; start < encoded.length; start += 1_048_576) chunks.push(encoded.subarray(start, start + 1_048_576));
const parts = chunks.map((chunk, index) => ({ index, bytes: chunk.length, sha256: createHash('sha256').update(chunk).digest('hex') }));
const manifest = { operation: 'mergeBackup', transferId: randomUUID(), expectedHead: empty.page.through, bytes: encoded.length,
  parts, counts: Object.fromEntries(Object.entries(workspace).map(([key, items]) => [key, items.length])) };
const upload = await call('/v2/uploads', { method: 'POST', body: JSON.stringify(manifest), key: randomUUID() });
assert.equal(upload.status, 201);
const path = '/v2/uploads/' + upload.data.uploadId;
for (const part of parts) {
  const result = await call(path + '/parts/' + part.index, {
    method: 'PUT', type: 'application/octet-stream', body: chunks[part.index], key: randomUUID(),
  });
  assert.equal(result.status, 200);
}
assert.equal((await call(path + '/commit', { method: 'POST', body: '{}', key: randomUUID() })).status, 200);
const legacy = await call('/workspace');
assert.equal(legacy.status, 200);
let baseRevision = legacy.data.revision;
for (const action of ['completion', 'reorder', 'recurrence']) {
  const draft = structuredClone(legacy.data.workspace);
  if (action === 'completion') draft.tasks[6].completedAt = 1797175504000;
  if (action === 'reorder') draft.tasks.splice(1, 0, draft.tasks.splice(6, 1)[0]);
  if (action === 'recurrence') {
    const task = draft.tasks[6];
    Object.assign(task, { repeat: 'daily', due: '2026-12-13', completedAt: 1797175504000, successorId: 'trial-next' });
    draft.tasks.push({ ...task, id: 'trial-next', completedAt: null, due: '2026-12-14', successorId: null });
  }
  const { data, ...sample } = await call('/workspace', { method: 'PUT', body: JSON.stringify({ baseRevision, workspace: draft }) });
  baseRevision = data?.revision ?? baseRevision;
  console.log(JSON.stringify({ protocol: 'v1', action, ...sample }));
}
console.log(JSON.stringify({ protocol: 'v1', action: 'initial-or-idle', responseBytes: legacy.responseBytes }));
const boot = await read('/v2/snapshot');
console.log(JSON.stringify({ protocol: 'v2', action: 'bootstrap', pages: boot.count, responseBytes: boot.bytes, lists, perList }));
let cursor = boot.page.cursor;
const point = await call('/v2/tasks/t7');
assert.equal(point.status, 200);
let version = point.data.version;
for (let i = 0; i < 120; i++) {
  const patch = JSON.stringify({ completedAt: i % 2 === 0 ? 1797175504000 : null });
  const { data: ack, ...write } = await call('/v2/tasks/t7', { method: 'PATCH', body: patch, match: version, key: randomUUID() });
  assert.equal(write.status, 200);
  assert(write.requestBytes < 100 && write.responseBytes < 1024);
  version = ack.affected[0].version;
  const { data: delta, ...pull } = await call('/v2/changes?cursor=' + encodeURIComponent(cursor));
  assert.equal(pull.status, 200);
  assert.equal(delta.nextPage, null);
  assert(pull.responseBytes < 4096 && delta.changes.length === 1);
  assert.equal(delta.changes[0].id, 't7');
  cursor = delta.cursor;
  if (i === 20) {
    console.log(JSON.stringify({ protocol: 'v2', action: 'trace-sample', write, pull }));
  }
  if (i >= 20) totals.push({ write, pull });
}
const { data: idle, ...sample } = await call('/v2/changes?cursor=' + encodeURIComponent(cursor));
assert.equal(idle.changes.length, 0);
assert(sample.responseBytes < 1024);
console.log(JSON.stringify({ protocol: 'v2', action: 'idle', ...sample }));
const percentile = (key, field, p) => totals.map(row => row[key][field]).sort((a, b) => a - b)[Math.ceil(totals.length * p) - 1];
for (const kind of ['write', 'pull']) {
  console.log(JSON.stringify({ protocol: 'v2', action: kind, rounds: totals.length, p50Ms: percentile(kind, 'elapsedMs', 0.5),
    p95Ms: percentile(kind, 'elapsedMs', 0.95), maxRequestBytes: percentile(kind, 'requestBytes', 1),
    maxResponseBytes: percentile(kind, 'responseBytes', 1) }));
}
