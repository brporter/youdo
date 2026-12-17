import 'fake-indexeddb/auto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import fixture from './fixtures/sync-v2/completion.json';
import { buildAction, freezeAction, migrateLegacy } from '../src/sync/actions.js';
import { counter, readPage, readReceipt, SyncError, transport } from '../src/sync/protocol.js';
import { ordered, project } from '../src/sync/project.js';
import { createRunner } from '../src/sync/runner.js';
import { metadataKey, openStore, purgeAccount, storeFor, transact } from '../src/sync/store.js';
import { createTask } from '../src/tasks.js';
import * as telemetry from '../src/telemetry.js';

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

afterEach(() => vi.restoreAllMocks());

describe('item sync contract', () => {
  it('decodes safe signed positions and decimal wire counters', () => {
    expect(counter('9007199254740993')).toBe(9007199254740993n);
    expect(counter('-9223372036854775808', true)).toBe(-9223372036854775808n);
    for (const bad of [1, '-1', '0x1', '01', '-0', '9223372036854775808']) expect(() => counter(bad)).toThrow();
    expect(() => counter('-9223372036854775809', true)).toThrow();
  });

  it('validates scoped page continuity and metadata', () => {
    const scope = { type: 'share', shareId: '31' };
    const page = envelope([row('task', task, '42', '-10')], {
      scope, nextPage: 'token', cursor: null, metadata: [
        { kind: 'order', collection: 'tasks', scopeId: 'work', section: 'done', version: '40' },
        { kind: 'order', collection: 'groups', scopeId: '', section: 'all', version: '2' },
        { kind: 'content', listId: 'work', version: '42' },
        { kind: 'listInfo', id: 'work', name: 'Work', sort: 'manual', version: '42' },
      ],
    });
    expect(readPage(page, '31')).toBe(page);
    const final = { ...page, pageIndex: 1, nextPage: null, cursor: 'cursor-42', changes: [] };
    expect(readPage(final, '31', page)).toBe(final);
    expect(() => readPage(page, '32')).toThrow();
    expect(() => readPage({ ...final, through: '43' }, '31', page)).toThrow();
    expect(() => readPage({ ...final, nextPage: 'token' }, '31', page)).toThrow();
    const deleted = { kind: 'task', id: 't7', version: '42', deleted: true };
    expect(() => readPage(envelope([deleted]))).toThrow();
    expect(readPage(envelope([deleted], { mode: 'changes' })).changes[0]).toBe(deleted);
    expect(() => readPage(envelope([{ ...deleted, value: task }], { mode: 'changes' }))).toThrow();
  });

  it('checks the mutation and affected counters before accepting a receipt', () => {
    expect(readReceipt(fixture.acknowledgment, fixture.acknowledgment.mutationId)).toEqual(fixture.acknowledgment);
    expect(() => readReceipt(fixture.acknowledgment, generation)).toThrow();
    expect(() => readReceipt({ ...fixture.acknowledgment, moreAffected: true }, fixture.acknowledgment.mutationId)).toThrow();
  });

  it('uses account headers, scoped paths, redirect rejection, and retry metadata', async () => {
    const fetch = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(new Response(null, { status: 304 }))
      .mockResolvedValueOnce(new Response(JSON.stringify({ error: { code: 'temporarily_unavailable' } }), {
        status: 503, headers: { 'Retry-After': '7' },
      }));
    const request = transport('17', '31', new AbortController().signal);
    expect((await request('/snapshot')).response.status).toBe(304);
    expect(fetch.mock.calls[0]).toEqual(['/api/v2/shares/31/snapshot', expect.objectContaining({
      method: 'GET', credentials: 'same-origin', redirect: 'error', headers: { 'X-YouDo-Account': '17' },
    })]);
    try { await request('/tasks/t7'); throw new Error('Unexpected success'); }
    catch (error) { expect(error).toBeInstanceOf(SyncError); expect(error.retryAfter).toBe(7000); }
  });
});

describe('item intents and overlays', () => {
  it('rebases disjoint fields and retains overlapping alternatives', () => {
    const local = edit(edited({ title: 'Buy coffee' }));
    const current = { ...replica, entities: [row('task', { ...task, completedAt: 1 }, '43')] };
    expect(freezeAction(local, current)).toEqual({
      method: 'PATCH', path: '/tasks/t7', body: '{"title":"Buy coffee"}', headers: { 'If-Match': '"43"' },
    });
    current.entities[0].value.title = 'Tea';
    expect(freezeAction(local, current)).toMatchObject({ problem: 'field_conflict', remote: { title: 'Tea' } });
    current.entities[0].value.title = 'Buy coffee';
    expect(freezeAction(local, current)).toEqual({ satisfied: true });
    expect(freezeAction(local, { ...current, entities: [] })).toEqual({ problem: 'deleted' });
    expect(project(ordered(current.entities), [local]).tasks[0]).toMatchObject({ title: 'Buy coffee', completedAt: 1 });
    expect(edit(edited({ title: 'Coffee' }))).toBeNull();
  });

  it('keeps create, delete, recurrence, reorders and imports distinct', () => {
    const create = buildAction({ type: 'edit', kind: 'task', id: task.id }, empty, base, { ...replica, entities: [] });
    expect(freezeAction(create, { ...replica, entities: [] })).toMatchObject({ method: 'PUT', headers: { 'If-None-Match': '*' } });
    expect(freezeAction(create, replica)).toEqual({ satisfied: true });
    const remove = edit(empty);
    expect(freezeAction(remove, replica)).toMatchObject({ method: 'DELETE' });
    expect(project(base, [remove])).toEqual(empty);
    const recurring = { ...task, repeat: 'monthly', due: '2026-01-31' };
    const successor = { ...recurring, id: 't8', due: '2026-02-28' };
    const start = { ...base, tasks: [recurring] };
    const end = { ...base, tasks: [{ ...recurring, completedAt: 1, successorId: successor.id }, successor] };
    const previous = { ...replica, entities: [row('task', recurring)] };
    const completed = buildAction({ type: 'completion', kind: 'task', id: task.id }, start, end, previous);
    expect(JSON.parse(freezeAction(completed, previous).body)).toMatchObject({ type: 'completeRecurring', successorId: 't8' });
    expect(project(start, [completed])).toEqual(end);
    const merged = { ...replica, entities: end.tasks.map(item => row('task', item)) };
    const reopened = buildAction({ type: 'completion', kind: 'task', id: task.id }, end, start, merged);
    expect(JSON.parse(freezeAction(reopened, merged).body)).toMatchObject({ type: 'reopenRecurring', expectedSuccessorVersion: '42' });
    const move = buildAction({ type: 'reorder', kind: 'task', id: task.id },
      { ...start, tasks: [recurring, successor] }, { ...start, tasks: [successor, recurring] }, previous);
    expect(JSON.parse(freezeAction(move, previous).body)).toMatchObject({ type: 'moveBefore', beforeId: null, orderVersion: '0' });
    const upload = buildAction({ type: 'transfer' }, empty, base, replica);
    expect(freezeAction(upload, replica).upload).toMatchObject({ operation: 'mergeBackup', parts: [expect.any(String)] });
  });

  it('quarantines edits without an old baseline and legacy order changes', () => {
    const moved = { ...base, tasks: [createTask({ id: 't8', title: 'Tea' }), task] };
    const previous = { ...base, tasks: [...moved.tasks].reverse() };
    const noBase = migrateLegacy({ workspace: moved }, { ...replica, entities: [] });
    expect(noBase.map(action => action.problem)).toEqual(['migration_review', 'migration_review']);
    const reordered = migrateLegacy({ workspace: moved, sync: { base: previous } }, replica);
    expect(reordered[0].operation).toMatchObject({ type: 'legacyOrder', intended: ['t8', 't7'] });
  });
});

describe('IndexedDB sync state', () => {
  it('stages pages without moving the cursor, commits atomically and keeps durable frozen bytes', async () => {
    const db = await openStore();
    try {
      const store = storeFor(db, '42/personal');
      const other = storeFor(db, '44/share/31');
      expect(await store.claimLease('first', 100)).toBe(true);
      expect(await store.claimLease('second', 110)).toBe(false);
      await store.renewLease('first', 200);
      await expect(store.startTraversal('second')).rejects.toThrow('lease');
      await store.startTraversal('first');
      const first = envelope([], { nextPage: 'opaque', cursor: null });
      await store.stage(first, 'first');
      expect((await store.load()).baseline.cursor).toBeUndefined();
      const last = envelope([row('task', task)], { pageIndex: 1 });
      await store.stage(last, 'first');
      await expect(store.install(last, { fence: 'first', validate() { throw new Error('failed'); } })).rejects.toThrow('failed');
      expect((await store.load()).entities).toHaveLength(0);
      await store.install(last, { fence: 'first', validate: rows => expect(rows).toHaveLength(1) });
      expect((await store.load()).baseline.cursor).toBe('cursor-42');
      const draft = edit(edited(fixture.patch));
      const sequence = await store.enqueue(draft);
      const pending = { ...draft, sequence, frozen: freezeAction(draft, replica) };
      await store.update(pending, 'first');
      await expect(store.cancelUnsent(sequence)).rejects.toThrow();
      expect((await store.load()).actions[0].frozen.body).toBe(JSON.stringify(fixture.patch));
      await store.releaseLease('first');
      expect((await other.load()).actions).toEqual([]);
      await other.purge();
      await expect(other.enqueue(draft)).rejects.toMatchObject({ status: 404 });
      await store.discard(sequence);
      expect((await store.load()).actions).toEqual([]);
      await expect(transact(db, ['scopes'], 'readwrite', async () => { throw new Error('stop'); })).rejects.toThrow('stop');
    } finally { db.close(); }
  });

  it('starts a runner from its committed baseline and incorporates an item receipt', async () => {
    const controller = new AbortController();
    const events = [];
    let writes = 0;
    let old = true;
    const fetch = vi.spyOn(globalThis, 'fetch').mockImplementation(async (url, options) => {
      if (url.endsWith('/snapshot')) return Response.json(envelope());
      if (url.endsWith('/tasks/t7')) {
        writes++;
        expect(options.method).toBe('PATCH');
        expect(options.body).toBe(JSON.stringify(fixture.patch));
        return Response.json({ ...fixture.acknowledgment, mutationId: options.headers['Idempotency-Key'], committedThrough: '43',
          affected: [{ kind: 'task', id: 't7', version: '43', deleted: false }] });
      }
      const changed = writes === 1 && old;
      if (changed) old = false;
      return Response.json(envelope(changed ? [row('task', edited(fixture.patch).tasks[0], '43')] : [], {
        mode: 'changes', cursor: writes ? 'cursor-43' : 'cursor-42', through: writes ? '43' : '42',
      }));
    });
    try {
      const runner = await createRunner({ account: '111', signal: controller.signal, onChange: event => events.push(event) });
      await runner.wake();
      expect(events.at(-1).ready).toBe(true);
      const action = await runner.enqueue({ type: 'edit', kind: 'task', id: 't7' }, base, edited(fixture.patch));
      expect(action.sequence).toBeGreaterThan(0);
      expect(events.at(-1).pending).toBe(1);
      await runner.wake();
      expect(events.at(-1).data.tasks[0].completedAt).toBe(fixture.patch.completedAt);
      expect(events.at(-1).pending).toBe(0);
      expect(fetch.mock.calls.filter(([path]) => path.endsWith('/snapshot'))).toHaveLength(1);
    } finally { controller.abort(); }
  });
});

describe('structural actions and durable metadata', () => {
  it('preserves content and order preconditions for list and group changes', () => {
    const group = { id: 'g1', name: 'Group 1' };
    const another = { id: 'g2', name: 'Group 2' };
    const list = { id: 'l1', name: 'List', groupId: group.id, sort: 'manual' };
    const lists = [list, { ...list, id: 'l2' }];
    const member = { ...task, listId: list.id };
    const prior = { groups: [group, another], lists, tasks: [member] };
    const view = { ...replica, entities: [row('group', group), row('list', list), row('task', member)],
      metadata: [{ kind: 'content', listId: 'l1', version: '11' },
        { kind: 'order', collection: 'lists', scopeId: 'g1', section: 'all', version: '12' }] };
    const removed = { ...prior, lists: lists.slice(1), tasks: [task] };
    const remove = buildAction({ type: 'removeList', kind: 'list', id: list.id, destination: 'inbox' }, prior, removed, view);
    expect(remove.changes[1]).toMatchObject({ id: member.id, afterId: null });
    expect(JSON.parse(freezeAction(remove, view).body)).toMatchObject({ expectedContentVersion: '11', disposition: 'move', destinationId: 'inbox' });
    expect(freezeAction(remove, { ...view, entities: [] })).toHaveProperty('problem', 'field_conflict');
    const removeGroup = buildAction({ type: 'removeGroup', kind: 'group', id: group.id }, prior,
      { ...prior, groups: [another], lists: lists.map(item => ({ ...item, groupId: '' })) }, view);
    expect(JSON.parse(freezeAction(removeGroup, view).body)).toMatchObject({ memberOrderVersion: '12' });
    const reorderGroup = buildAction({ type: 'reorder', kind: 'group', id: group.id }, prior, { ...prior, groups: [another, group] }, view);
    expect(project(prior, [reorderGroup]).groups).toEqual([another, group]);
    const reorderList = buildAction({ type: 'reorder', kind: 'list', id: list.id }, prior, { ...prior, lists: lists.toReversed() }, view);
    expect(JSON.parse(freezeAction(reorderList, view).body)).toMatchObject({ groupId: 'g1', orderVersion: '12' });
    const restore = { ...remove, operation: { type: 'restore', deletedVersion: '52' }, changes: [{ ...remove.changes[1], desired: member }] };
    expect(JSON.parse(freezeAction(restore, { ...view, entities: [] }).body)).toEqual({
      type: 'restoreTask', deletedVersion: '52', value: member, afterId: null,
    });
    expect(freezeAction(restore, view)).toEqual({ problem: 'already_exists' });
    expect(freezeAction({ ...remove, operation: { type: 'unsupported' } }, view)).toEqual({ problem: 'invalid_request' });
    expect(ordered([row('task', task, '42', '2'), row('task', { ...task, id: 't0' }, '42', '2'),
      row('list', list, '42', '-1')]).tasks.map(item => item.id)).toEqual(['t0','t7']);
  });

  it('merges independent checklist edits and refuses overlapping edits and rescheduled reminders', () => {
    const a = { id: 'a', title: 'One', done: false, extension: 1 };
    const b = { id: 'b', title: 'Two', done: false };
    const original = edited({ steps: [a, b], reminder: 111 });
    const desired = edited({ steps: [{ ...a, done: true }, b], reminder: 111 });
    const intent = { type: 'edit', kind: 'task', id: task.id };
    const action = buildAction(intent, original, desired, replica);
    const remote = records => ({ ...replica, entities: [row('task', { ...original.tasks[0], ...records })] });
    expect(JSON.parse(freezeAction(action, remote({ steps: [a, { ...b, done: true }] })).body).steps)
      .toEqual([{ id: 'a', title: 'One', done: true }, { id: 'b', title: 'Two', done: true }]);
    expect(freezeAction(action, remote({ steps: [{ ...a, title: 'Other' }, b] })).problem).toBe('field_conflict');
    const reminder = buildAction(intent, original, edited({ steps: [a, b], reminder: 111, reminderDelivered: true }), replica);
    expect(freezeAction(reminder, remote({ reminder: 222 })).problem).toBe('field_conflict');
    const linked = { ...original.tasks[0], repeat: 'daily', due: '2030-01-01', successorId: 'next', completedAt: 1 };
    const reopen = buildAction({ ...intent, type: 'completion' }, { ...base, tasks: [linked] }, base, replica);
    expect(freezeAction(reopen, replica).problem).toBe('recurrence_conflict');
    expect(migrateLegacy({ workspace: { ...base, tasks: [linked] }, sync: { base } }, replica)[0].problem)
      .toBe('migration_review');
  });

  it('invalidates stale drafts, clears deleted collection metadata, and persists one reminder claim', async () => {
    const db = await openStore();
    const store = storeFor(db, 'metadata/personal');
    try {
      const draft = edit(edited({ reminderDelivered: true }));
      const reminder = { ...draft, operation: { ...draft.operation, reminderClaim: 123 } };
      const sequence = await store.enqueue(reminder);
      expect(await store.enqueue(reminder)).toBeNull();
      expect((await store.load()).metadata).toEqual([]);
      const list = { id: 'l1', name: 'List', groupId: 'g1', sort: 'manual' };
      const group = { id: 'g1', name: 'Group' };
      const initial = envelope([row('group', group), row('list', list)], { metadata: [
        { kind: 'order', collection: 'lists', scopeId: 'g1', section: 'all', version: '42' },
        { kind: 'order', collection: 'tasks', scopeId: 'l1', section: 'done', version: '42' },
        { kind: 'content', listId: 'l1', version: '42' },
      ] });
      await expect(store.install(initial, {})).rejects.toThrow('Incomplete');
      await store.stage(initial);
      await store.install(initial,{ migrate: [draft] });
      const view = await store.load();
      expect(view.actions[0].createdAt).toBe(0);
      const changes = envelope([
        { kind:'group', id:'g1', version:'43', deleted:true },
        { kind:'list', id:'l1', version:'43', deleted:true },
      ], { mode:'changes', generation:'applied-generation', through:'43', cursor:'new-cursor' });
      await store.stage(changes);
      await store.install(changes,{});
      const updated = await store.load();
      expect(updated.entities).toEqual([]);
      expect(updated.metadata.map(item => item.kind)).toEqual(['tombstone','tombstone']);
      expect(updated.actions.map(item => item.problem)).toEqual(['generation_changed','generation_changed']);
      expect(updated.actions.find(item => item.sequence === sequence)).toBeDefined();
      expect(metadataKey(updated.metadata[0])).toEqual(['tombstone','group','g1']);
      expect(await store.claimId('test-id')).toBe('test-id');
      expect(await store.claimId('new-id')).toBe('test-id');
      await store.finishClaim('test-id');
      expect(await store.claimId('new-id')).toBe('new-id');
      await store.discardPending();
      expect((await store.load()).actions).toEqual([]);
      await expect(store.update({ ...draft, sequence })).rejects.toThrow('Pending edit changed');
      await expect(transact(db,['scopes'],'readwrite',tables => { tables.scopes.put({}); }))
        .rejects.toMatchObject({ name:'DataError' });
    } finally { db.close(); }
  });
});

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
      if (!change.deleted) state.rows.push(change);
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
    if (alternative) return alternative;
    if (path === '/snapshot') return Response.json(preparePage('snapshot', state.rows));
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
    if (options.beforeOpen) await options.beforeOpen(store);
    runner = await createRunner({ account, shareId: options.shareId, legacy: options.legacy, backoffHiddenReads: options.backoffHiddenReads,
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

describe('durable item sync reactions', () => {
  it('backs off only unchanged scheduled hidden reads in a synced personal workspace', async () => {
    let now = 0;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    await withRunner({backoffHiddenReads: true}, async ({ runner, state }) => {
      await runner.wake();
      await runner.wake('hidden');
      now += 10_000;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(2);
      now += 50_000;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(3);
      await runner.wake('visible');
      expect(state.requests).toHaveLength(4);
      await runner.wake('hidden');
      const action = await runner.enqueue(editHint, base, edited({title:'Edit while hidden'}));
      expect(action).toBeTruthy();
      await runner.wake('hidden');
      expect(state.requests.some(({init})=>init.method==='PATCH')).toBe(true);
    });
  });

  it('keeps checking shared workspaces for revocation while hidden', async () => {
    const onRevoked = vi.fn();
    let revoked = false;
    await withRunner({backoffHiddenReads: true, shareId:'31', onRevoked, fetch() {
      if (revoked) return fail(404, 'workspace_not_found');
    }}, async ({ runner, state }) => {
      await runner.wake();
      await runner.wake('hidden');
      revoked = true;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(3);
      expect(onRevoked).toHaveBeenCalledOnce();
    });
  });

  it('counts visible and hidden scheduled wakes, actual reads and empty changes', async () => {
    const interaction = vi.spyOn(telemetry, 'interaction');
    await withRunner({}, async ({ runner, state }) => {
      await runner.wake('visible');
      await runner.wake('hidden');
      await runner.wake();
      expect(state.requests.map(entry => entry.path)).toEqual([
        '/snapshot', '/changes?cursor=cursor-42', '/changes?cursor=cursor-42',
      ]);
      expect(interaction.mock.calls.map(([name]) => name)).toEqual([
        'syncVisibleWake', 'syncVisibleRead', 'syncHiddenWake', 'syncHiddenRead', 'syncHiddenEmpty',
      ]);
    });
  });

  it('walks pages before sending edits and hydrates again after a stale cursor', async () => {
    let paged = false;
    let rotate = false;
    await withRunner({ fetch(path, _, { state, preparePage }) {
      if (path === '/snapshot' && !paged) {
        paged = true;
        return Response.json({ ...preparePage('snapshot', []), cursor:null, nextPage:'next' });
      }
      if (path === '/pages/next') return Response.json({ ...preparePage('snapshot', state.rows), pageIndex:1 });
      if (path.startsWith('/changes') && rotate) {
        rotate = false; state.generation = readId;
        return Response.json(preparePage('changes', []));
      }
    } }, async ({ runner, events, state }) => {
      await runner.wake();
      expect(state.requests.map(request => request.path)).toEqual(['/snapshot','/pages/next','/changes?cursor=cursor-42']);
      rotate = true;
      await runner.wake();
      expect(state.requests.at(-1).path).toBe('/snapshot');
      expect(events.at(-1).data.tasks).toEqual([task]);
    });
  });

  it('reissues stale field edits with a new key and leaves overlapping edits for review', async () => {
    let stale = true;
    const writes = [];
    await withRunner({ fetch(path, init, { state, advance }) {
      if (path !== '/tasks/t7') return;
      writes.push(init);
      if (stale) {
        stale = false;
        advance([{ ...state.rows[0], value: { ...task, notes: 'Concurrent note' } }]);
        return fail(412,'version_conflict');
      }
    } }, async ({ runner, events, advance, state }) => {
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Rebased'}));
      await runner.wake();
      expect(writes.map(write => write.headers['If-Match'])).toEqual(['"42"','"43"']);
      expect(writes[0].headers['Idempotency-Key']).not.toBe(writes[1].headers['Idempotency-Key']);
      expect(events.at(-1).data.tasks[0]).toMatchObject({ title:'Rebased', notes:'Concurrent note' });
      const current = events.at(-1).data;
      await runner.enqueue(editHint,current,{ ...current,tasks:[{ ...current.tasks[0],title:'My title' }] });
      advance([{ ...state.rows[0],value:{ ...state.rows[0].value,title:'Server title' } }]);
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('conflict');
      expect(events.at(-1).conflict.remote.title).toBe('Server title');
      await runner.resolve(true);
      expect(events.at(-1).status.kind).toBe('synced');
      expect(state.rows[0].value.title).toBe('My title');
      await runner.resolve(false);
    });
  });

  it('retires satisfied edits and discards rejected changes explicitly', async () => {
    let rejected = false;
    const requestId = 'a'.repeat(32);
    await withRunner({ fetch(path) {
      if (path === '/tasks/t7' && rejected) return fail(422,'invalid_record', {'X-Request-ID': requestId});
    } }, async ({ runner, events, advance, state }) => {
      await runner.wake();
      expect(await runner.enqueue(editHint,base,base)).toBeNull();
      const next = edited({title:'Satisfied remotely'});
      await runner.enqueue(editHint,base,next);
      advance([row('task',next.tasks[0])]);
      await runner.wake();
      expect(events.at(-1).pending).toBe(0);
      expect(state.requests.every(req => req.path !== '/tasks/t7')).toBe(true);
      rejected = true;
      await runner.enqueue(editHint,next,edited({title:'Rejected'}));
      await runner.wake();
      expect(events.at(-1).conflict.problem).toBe('invalid_record');
      expect(events.at(-1).status.requestId).toBe(requestId);
      expect(events.at(-1).conflict.requestId).toBeUndefined();
      await runner.resolve(false);
      expect(events.at(-1).status.requestId).toBeUndefined();
      expect(events.at(-1).data.tasks[0].title).toBe('Satisfied remotely');
      await runner.enqueue(editHint,next,edited({title:'Discard'}));
      await runner.discardPending();
      await expect(runner.enqueue(editHint,next,base)).rejects.toThrow('paused');
      await runner.resume();
      expect(events.at(-1).pending).toBe(0);
      const reminder = { ...editHint, reminderClaim:123 };
      expect(await runner.enqueue(reminder,next,edited({title:'Reminder'}))).toBeTruthy();
      expect(await runner.enqueue(reminder,next,edited({title:'Reminder'}))).toBeNull();
    });
  });

  it('preserves a frozen edit across rate limiting and pauses on authentication failure', async () => {
    vi.useFakeTimers({ toFake:['Date'] });
    const onExpired = vi.fn();
    const writes = [];
    try {
      await withRunner({ onExpired, fetch(path, init) {
        if (path !== '/tasks/t7') return;
        writes.push(init);
        if (writes.length === 1) return fail(429,'rate_limited',{ 'Retry-After':'8' });
        return fail(401,'session_expired');
      } }, async ({ runner, store, events }) => {
        await runner.wake();
        await runner.enqueue(editHint,base,edited({title:'Retry'}));
        await runner.wake();
        expect(events.at(-1).status.kind).toBe('offline');
        expect((await store.load()).actions[0].attempts).toBe(1);
        await runner.wake();
        expect(writes).toHaveLength(1);
        vi.setSystemTime(new Date(Date.now()+9000));
        await runner.wake();
        expect(onExpired).toHaveBeenCalledOnce();
        expect(writes[0].headers).toEqual(writes[1].headers);
        expect(writes[0].body).toBe(writes[1].body);
      });
    } finally { vi.useRealTimers(); }
  });

  it('purges a revoked share, including one revoked before opening the runner', async () => {
    const onRevoked=vi.fn();
    await withRunner({ shareId:'31', onRevoked, fetch(path) {
      if (path.startsWith('/changes')) return fail(404,'unavailable');
    } }, async ({ runner, events, store }) => {
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Shared edit'}));
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('revoked');
      expect(await store.load()).toMatchObject({ baseline:{revoked:true}, actions:[], entities:[] });
      await runner.resume();
      expect(onRevoked).toHaveBeenCalledOnce();
    });
    await withRunner({ shareId:'31', onRevoked, beforeOpen: store => store.purge() }, async ({ events, runner, state }) => {
      expect(events.at(-1).status.kind).toBe('revoked');
      await runner.wake();
      expect(state.requests).toEqual([]);
    });
    await expect(runnerFixture({ legacy:{ read(){throw Error('Storage failed');} } })).rejects.toThrow('Storage failed');
    const controller=new AbortController();
    controller.abort(new Error('Cancelled'));
    await expect(runnerFixture({controller})).rejects.toThrow('Cancelled');
  });

  it('resumes an expired traversal and preserves the original claim key until the server acknowledges it', async () => {
    let paged = false;
    let claims = 0;
    const keys=[];
    const onExpired=vi.fn();
    await withRunner({ onExpired, fetch(path, init, { answer, preparePage }) {
      if (path === '/snapshot' && !paged) { paged = true; return Response.json({ ...preparePage('snapshot',[]),cursor:null,nextPage:'old' }); }
      if (path === '/pages/old') return fail(410,'page_expired');
      if (path === '/claim') {
        keys.push(init.headers['Idempotency-Key']);
        return [fail(403,'forbidden'),fail(409,'structural_conflict'),fail(401,'session_expired'),answer(init)][claims++];
      }
    } }, async ({runner,events}) => {
      await expect(runner.claim('key')).rejects.toThrow('Load your account');
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('error');
      await runner.wake();
      await expect(runner.claim('key')).rejects.toThrow('rejected');
      await expect(runner.claim('key')).rejects.toThrow('already moved');
      await expect(runner.claim('key')).rejects.toThrow('Try again');
      expect(onExpired).toHaveBeenCalledOnce();
      expect((await runner.claim('key')).committedThrough).toBe('42');
      expect(new Set(keys).size).toBe(1);
    });
  });
});

describe('bulk sync and undo', () => {
  it('import retries staging after expiry and checks a restored upload before sending parts', async () => {
    const added = createTask({ id:'bulk',title:'Imported' });
    let stageCount = 0;
    let commits = 0;
    const uploads = [];
    await withRunner({ fetch(path, init, { answer, advance }) {
      if (path === '/uploads') {
        stageCount++;
        const manifest = JSON.parse(init.body);
        expect(manifest.operation).toBe('mergeBackup');
        expect(manifest.counts).toEqual({groups:0,lists:0,tasks:1});
        expect(manifest.parts[0].sha256).toMatch(/^[a-f0-9]{64}$/);
        uploads.push(init.headers['Idempotency-Key']);
        return Response.json({ uploadId:generation });
      }
      if (path.endsWith('/parts/0')) {
        expect(JSON.parse(new TextDecoder().decode(init.body)).tasks[0]).toEqual(added);
        expect(init.headers['Content-Type']).toBe('application/octet-stream');
        return Response.json({});
      }
      if (path.endsWith('/commit')) {
        commits++;
        if (commits===1) return fail(410,'upload_expired');
        if (commits===2) return fail(503,'temporarily_unavailable');
        if (commits===3) return fail(409,'structural_conflict');
        const [change]=advance([row('task',added)]);
        return answer(init,change.version);
      }
    } }, async ({runner,events,store,state}) => {
      await runner.wake();
      await runner.enqueue(transferHint,base,{ ...base,tasks:[task,added] });
      await runner.wake();
      expect(events.at(-1).data.tasks).toContainEqual(added);
      expect((await store.load()).actions[0].rebases).toBe(1);
      expect(stageCount).toBe(2);
      expect(events.at(-1).status.kind).toBe('offline');
      vi.useFakeTimers({ toFake: ['Date'] });
      try {
        vi.setSystemTime(new Date(Date.now()+9000));
        await runner.wake();
      } finally { vi.useRealTimers(); }
      expect(stageCount).toBe(3);
      expect(new Set(uploads).size).toBe(2);
      expect(state.requests.filter(req=>req.path.endsWith('/parts/0'))).toHaveLength(3);
      expect(events.at(-1).pending).toBe(0);
    });
  });

  it('migrates local drafts, then clears the guest transfer only after applying the receipt', async () => {
    const guest=createTask({ id:'guest',title:'Guest task' });
    const legacy={ read:() => ({ workspace:base,sync:{ base } }),
      pendingTransfer:vi.fn(() => ({id:'transfer',workspace:{ ...empty,tasks:[guest] }})) };
    legacy.forgetTransfer=vi.fn(() => legacy.pendingTransfer.mockReturnValue(null));
    await withRunner({ legacy, fetch(path,init,{answer,advance}) {
      if (path === '/uploads') {
        expect(JSON.parse(init.body).operation).toBe('mergeGuest');
        return Response.json({uploadId:generation});
      }
      if (path.includes('/parts/')) return Response.json({});
      if (path.endsWith('/commit')) return answer(init,advance([row('task',guest)])[0].version);
    } }, async ({runner,events}) => {
      await runner.wake();
      expect(events.at(-1).pending).toBe(0);
      expect(events.at(-1).data.tasks).toContainEqual(guest);
      expect(legacy.forgetTransfer).toHaveBeenCalledOnce();
    });

    legacy.pendingTransfer.mockReturnValue({id:'already-present',workspace:base});
    await withRunner({legacy},async({runner,state})=>{
      await runner.wake();
      expect(state.requests.every(req=>!req.path.includes('uploads'))).toBe(true);
      expect(legacy.forgetTransfer).toHaveBeenCalledTimes(2);
    });
  });

  it('undos queued edits, completed patches, task creations, and compound restores', async () => {
    const fresh=createTask({id:'fresh',title:'New task'});
    await withRunner({ fetch(path, init, { advance,answer }) {
      if (path === '/tasks/fresh' && init.method==='PUT') {
        const [change]=advance([row('task',fresh)]);
        return answer(init,change.version);
      }
      if(path==='/uploads') {
        expect(JSON.parse(init.body).operation).toBe('restoreSelection');
        return Response.json({uploadId:generation});
      }
      if(path.includes('/parts/')) {
        expect(JSON.parse(new TextDecoder().decode(init.body)).records[0].kind).toBe('task');
        return Response.json({});
      }
      if(path.endsWith('/commit')) return answer(init,advance([row('task',task)])[0].version);
    } },async({ runner,events,state,advance })=>{
      await runner.wake();
      const first=await runner.enqueue(editHint,base,edited({title:'First'}));
      const dependent=await runner.enqueue(editHint,edited({title:'First'}),edited({title:'Dependent'}));
      await expect(runner.undo(first)).rejects.toThrow('depends');
      await runner.undo(dependent);
      await runner.undo(first);
      expect(events.at(-1).pending).toBe(0);

      const second=await runner.enqueue(editHint,base,edited({title:'Undo this'}));
      await runner.wake();
      advance([row('task',{...state.rows[0].value,notes:'Keep this note'})]);
      await runner.wake();
      await runner.undo(second);
      await runner.wake();
      expect(state.rows[0].value).toMatchObject({ title:task.title,notes:'Keep this note' });

      const before=events.at(-1).data;
      const created=await runner.enqueue({ ...editHint,id:'fresh' },before,{...before,tasks:[...before.tasks,fresh]});
      await runner.wake();
      await runner.undo(created);
      await runner.wake();
      expect(state.rows.map(row=>row.id)).toEqual(['t7']);

      const deleted=await runner.enqueue(editHint,events.at(-1).data,empty);
      await runner.wake();
      expect(state.rows).toHaveLength(0);
      const unrelated=createTask({id:'unrelated',title:'Unrelated'});
      advance([row('task',unrelated)]);
      await runner.wake();
      await runner.undo(deleted);
      await runner.wake();
      expect(events.at(-1).data.tasks).toEqual(expect.arrayContaining([task,unrelated]));
      const conflict=await runner.enqueue(editHint,base,edited({title:'Before conflict'}));
      await runner.wake();
      advance([row('task',{...task,title:'After another edit'})]);
      await runner.wake();
      await expect(runner.undo(conflict)).rejects.toThrow('changed since');
    });
  });

  it('queues an inverse while a patch is on the wire', async () => {
    let release;
    let started;
    const firstWrite=new Promise(resolve=>{started=resolve;});
    await withRunner({fetch(path){
      if(path==='/tasks/t7' && !release) { started(); return new Promise(resolve=>{release=resolve;}); }
    }},async ({runner,state})=>{
      await runner.wake();
      const action=await runner.enqueue(editHint,base,edited({title:'Unsent response'}));
      const pending=runner.wake();
      await firstWrite;
      await runner.undo(action);
      release(fail(503,'temporarily_unavailable'));
      await pending;
      expect(state.requests.filter(req=>req.path==='/tasks/t7')).toHaveLength(1);
    });
  });
});

describe('polling and projection edge cases',()=>{
  it('recovers a new generation reported by a mutation without replaying old intent',async()=>{
    await withRunner({fetch(path,_,{state}){
      if(path==='/tasks/t7') {
        state.generation=readId;
        return fail(410,'generation_changed');
      }
    }},async({runner,events,state})=>{
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Old generation'}));
      await runner.wake();
      expect(events.at(-1).conflict.problem).toBe('generation_changed');
      expect(state.requests.filter(req=>req.path==='/snapshot')).toHaveLength(2);
    });
  });

  it('debounces edits and consumes remote notifications without a Web Locks API',async()=>{
    class Channel {
      constructor(){ this.messages=[]; Channel.instance=this; }
      postMessage(message){ this.messages.push(message); }
      close(){ this.closed=true; }
    }
    vi.stubGlobal('navigator',{});
    vi.stubGlobal('BroadcastChannel',Channel);
    vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
    try {
      await withRunner({},async({runner,events,state})=>{
        await runner.wake();
        await runner.enqueue(editHint,base,edited({title:'Debounced'}));
        expect(state.requests.filter(req=>req.path==='/tasks/t7')).toHaveLength(0);
        await vi.advanceTimersByTimeAsync(450);
        // Wait for the IndexedDB transaction and request triggered by the timer.
        await vi.waitFor(()=>expect(events.at(-1).pending).toBe(0));
        const count=state.requests.length;
        Channel.instance.onmessage({data:{commit:99}});
        await vi.waitFor(()=>expect(state.requests.length).toBeGreaterThan(count));
        expect(Channel.instance.messages.length).toBeGreaterThan(0);
      });
      expect(Channel.instance.closed).toBe(true);
      // A delivery already queued when the channel closed must be harmless.
      Channel.instance.onmessage();
      await Promise.resolve();
    } finally { vi.useRealTimers(); vi.unstubAllGlobals(); }
  });

  it('renewal and release tolerate another tab taking over an expired lease',async()=>{
    vi.stubGlobal('navigator',{});
    vi.useFakeTimers({toFake:['setInterval','clearInterval']});
    let release;
    let started;
    const reading=new Promise(resolve=>{started=resolve;});
    try {
      await withRunner({fetch(path,_,{preparePage}) {
        if(path==='/snapshot') { started(); return new Promise(resolve=>{release=()=>resolve(Response.json(preparePage('snapshot',[row('task',task)])));}); }
      }},async({runner,store,state})=>{
        const pending=runner.wake();
        await reading;
        const first=(await store.load()).baseline.lease;
        await vi.advanceTimersByTimeAsync(15_000);
        await vi.waitFor(()=>expect(store.load()).resolves.toMatchObject({baseline:{lease:{token:first.token}}}));
        const future=Date.now()+60_000;
        expect(await store.claimLease('other',future)).toBe(true);
        await vi.advanceTimersByTimeAsync(15_000);
        release();
        await pending;
        expect((await store.load()).baseline.lease.token).toBe('other');
        await runner.wake();
        expect(state.requests).toHaveLength(1);
      });
    } finally { vi.useRealTimers(); vi.unstubAllGlobals(); }
  });

  it('undos a recurring completion by removing its acknowledged successor',async()=>{
    const recurring={...task,repeat:'daily',due:'2030-01-01'};
    const completed={...recurring,completedAt:1,successorId:'next'};
    const successor={...recurring,id:'next',due:'2030-01-02'};
    const start={...base,tasks:[recurring]};
    const finish={...base,tasks:[completed,successor]};
    await withRunner({state:{rows:[row('task',recurring)]},fetch(path,init,{answer,advance}){
      if(path!=='/commands') return;
      const command=JSON.parse(init.body);
      if(command.type==='completeRecurring') return answer(init,advance([row('task',completed),row('task',successor)])[0].version);
      expect(command.type).toBe('reopenRecurring');
      return answer(init,advance([row('task',recurring),{kind:'task',id:'next',deleted:true}])[0].version);
    }},async({runner,events})=>{
      await runner.wake();
      const action=await runner.enqueue({...editHint,type:'completion'},start,finish);
      await runner.wake();
      await runner.undo(action);
      await runner.wake();
      expect(events.at(-1).data.tasks).toEqual([recurring]);
    });
  });

  it('preserves a staged guest transfer while a rejected upload awaits review',async()=>{
    const guest=createTask({id:'guest',title:'Guest'});
    const legacy={read:()=>({workspace:base,sync:{base}}),
      pendingTransfer:()=>({id:'pending',workspace:{...empty,tasks:[guest]}}),
      forgetTransfer:vi.fn()};
    await withRunner({legacy,fetch(path){if(path==='/uploads')return fail(422,'invalid_record');}},async({runner,state,events})=>{
      await runner.wake();
      await runner.wake();
      expect(state.requests.filter(req=>req.path==='/uploads')).toHaveLength(1);
      expect(events.at(-1).pending).toBe(1);
      expect(legacy.forgetTransfer).not.toHaveBeenCalled();
    });
  });

  it('handles opaque proxy failures and IndexedDB schema errors explicitly',async()=>{
    vi.spyOn(globalThis,'fetch').mockResolvedValueOnce(new Response('Service unavailable',{status:503}));
    await expect(transport('1',null,new AbortController().signal)('/snapshot')).rejects.toMatchObject({status:503});
    const original=indexedDB.open.bind(indexedDB);
    const higher=await new Promise(resolve=>{
      const request=original('future-item-sync',2);
      request.onsuccess=()=>resolve(request.result);
    });
    higher.close();
    vi.spyOn(indexedDB,'open').mockImplementationOnce(()=>original('future-item-sync',1));
    await expect(openStore()).rejects.toMatchObject({name:'VersionError'});
    expect(metadataKey({kind:'listInfo',id:'l1'})).toEqual(['listInfo']);
    const competing={...task,title:'Competing'};
    const local=buildAction(editHint,empty,base,{...replica,entities:[]});
    expect(project({...base,tasks:[competing]},[local]).tasks).toEqual([task]);
  });
});

it('account deletion revokes personal and shared caches for just that account', async () => {
  const db = await openStore();
  const scopes = ['123/personal', '123/share/8', '1234/personal'];
  const replicas = scopes.map(scope => storeFor(db, scope));
  for (const store of replicas) {
    await store.enqueue(edit(edited({ title: 'Draft' })));
  }
  await purgeAccount('123');
  for (const store of replicas.slice(0, 2)) {
    expect(await store.load()).toMatchObject({ baseline: { revoked: true }, actions: [] });
  }
  expect((await replicas[2].load()).actions).toHaveLength(1);
  db.close();
});
