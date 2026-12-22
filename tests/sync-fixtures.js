import 'fake-indexeddb/auto';
import { expect, vi } from 'vitest';
import fixture from './fixtures/sync-v2/completion.json';
import { buildAction } from '../src/sync/actions.js';
import { createRunner } from '../src/sync/runner.js';
import { openStore, storeFor } from '../src/sync/store.js';
import { createTask } from '../src/tasks.js';

const generation = '0619fc95-e7dc-4353-b69d-8ffdf2e1a77a';
const readId = '675f88da-02c8-483e-a97a-678ddfc15425';
const task = createTask({ id: 't7', title: 'Coffee', listId: 'inbox' });
const empty = { tasks: [], groups: [], lists: [] };
const base = { ...empty, tasks: [task] };
const row = (kind, value, version = '42', position = '1024') => ({ kind, value, id: value.id, version, position, deleted: false });
const baseline = { cursor: 'cursor-42', through: '42', generation };
const replica = { entities: [row('task', task)], baseline, metadata: [] };
const envelope = (values = [row('task', task)], overrides = {}) => ({
  mode: 'snapshot', scope: { type: 'personal' }, readId, generation, pageIndex: 0, changes: values,
  through: '42', metadata: [], cursor: 'cursor-42', nextPage: null, ...overrides,
});
const edited = (fields) => ({ ...base, tasks: [{ ...task, ...fields }] });
const edit = (after, snapshot = replica) => buildAction({ type: 'edit', kind: 'task', id: 't7' }, base, after, snapshot);

let runnerAccount = 200;
const fail = (status, code, headers) => Response.json({ error: { code } }, { status, headers });

async function runnerFixture(options = {}) {
  const controller = options.controller ?? new AbortController();
  const events = [];
  const account = String(++runnerAccount);
  const scope = account + (options.shareId ? '/share/' + options.shareId : '/personal');
  const wireScope = options.shareId ? { type: 'share', shareId: options.shareId } : { type: 'personal' };
  const db = await openStore();
  const store = storeFor(db, scope);
  const state = { revision: 42, generation, rows: [row('task', task)], history: [],
    requests: [], ...options.state };
  const advance = (changes, metadata = []) => {
    state.revision++;
    const bumped = changes.map(item => ({ ...item, version: String(state.revision) }));
    for (const change of bumped) {
      state.rows = state.rows.filter(item => item.id !== change.id || item.kind !== change.kind);
      if (!change.deleted) { state.rows.push(change); }
    }
    state.history.push({ revision: state.revision, changes: bumped, metadata });
    return bumped;
  };
  const answer = (init, through = String(state.revision), affected = []) => Response.json({
    mutationId: init.headers['Idempotency-Key'], committedThrough: through, affected,
  });
  const preparePage = (mode, changes, metadata = []) => envelope(changes, {
    mode, metadata, scope: wireScope, generation: state.generation,
    through: String(state.revision), cursor: 'cursor-' + state.revision,
  });
  const fetch = vi.spyOn(globalThis,'fetch').mockImplementation(async (url, init) => {
    const prefix = options.shareId ? '/api/v2/shares/' + options.shareId : '/api/v2';
    const path = url.slice(prefix.length);
    state.requests.push({ path, init });
    const alternative = await options.fetch?.(path, init, { state, advance, answer, preparePage, store, controller });
    if (alternative) { return alternative; }
    if (path === '/snapshot') { return Response.json(preparePage('snapshot', state.rows)); }
    if (path.startsWith('/changes?cursor=')) {
      const previous = Number(path.split('cursor-').at(-1));
      const history = state.history.filter(entry => entry.revision > previous);
      return Response.json(preparePage('changes', history.flatMap(entry => entry.changes), history.flatMap(entry => entry.metadata)));
    }
    if (path.startsWith('/tasks/') && init.method === 'PATCH') {
      const row = state.rows.find(item => item.kind === 'task' && item.id === path.split('/').at(-1));
      expect(init.headers['If-Match']).toBe('"' + row.version + '"');
      const [change] = advance([{ ...row, value: { ...row.value, ...JSON.parse(init.body) } }]);
      return answer(init, change.version, [{ kind:change.kind, id:change.id, version:change.version, deleted:false }]);
    }
    if (path.startsWith('/tasks/') && init.method === 'DELETE') {
      const row = state.rows.find(item => item.kind === 'task' && item.id === path.split('/').at(-1));
      const [change] = advance([{ kind:row.kind, id:row.id, deleted:true }]);
      return answer(init, change.version, [change]);
    }
    throw Error('Unexpected request ' + path);
  });
  let runner;
  try {
    if (options.beforeOpen) { await options.beforeOpen(store); }
    runner = await createRunner({ account, shareId: options.shareId, transfers: options.transfers, backoffHiddenReads: options.backoffHiddenReads,
      signal: controller.signal, onChange: event => events.push(event), onExpired: options.onExpired, onRevoked:options.onRevoked });
  } catch (error) {
    controller.abort(); db.close(); fetch.mockRestore();
    throw error;
  }
  return { account, controller, events, state, store, runner, advance,
    async close() { controller.abort(); db.close(); fetch.mockRestore(); } };
}

async function withRunner(options, run) {
  const fixture = await runnerFixture(options);
  try { await run(fixture); } finally { await fixture.close(); }
}

const editHint = { type:'edit', kind:'task', id:'t7' };
const transferHint = { type:'transfer' };

export { generation, readId, task, empty, base, row, baseline, replica, envelope, edited, edit, fail, runnerFixture, withRunner, editHint, transferHint };
