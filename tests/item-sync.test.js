import 'fake-indexeddb/auto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import fixture from './fixtures/sync-v2/completion.json';
import { buildAction, freezeAction } from '../src/sync/actions.js';
import { counter, readPage, readReceipt, SyncError, transport } from '../src/sync/protocol.js';
import { ordered, project } from '../src/sync/project.js';
import { createRunner } from '../src/sync/runner.js';
import { metadataKey, openStore, storeFor, transact } from '../src/sync/store.js';
import { generation, readId, task, empty, base, row, baseline, replica, envelope, edited, edit } from './sync-fixtures.js';

afterEach(() => vi.restoreAllMocks());

describe('item sync contract', () => {
  it('decodes safe signed positions and decimal wire counters', () => {
    expect(counter('9007199254740993')).toBe(9007199254740993n);
    expect(counter('-9223372036854775808', 'position')).toBe(-9223372036854775808n);
    for (const bad of [1, '-1', '0x1', '01', '-0', '9223372036854775808']) expect(() => counter(bad)).toThrow();
    expect(() => counter('-9223372036854775809', 'position')).toThrow();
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
      const installed = await store.load();
      expect(installed.baseline.cursor).toBe('cursor-42');
      const draft = edit(edited(fixture.patch));
      const sequence = await store.enqueue(draft);
      const queued = await store.load(installed);
      expect(queued.entities).toBe(installed.entities);
      expect(queued.actions).toHaveLength(1);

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
      if (url.endsWith('/snapshot')) { return Response.json(envelope()); }
      if (url.endsWith('/tasks/t7')) {
        writes++;
        expect(options.method).toBe('PATCH');
        expect(options.body).toBe(JSON.stringify(fixture.patch));
        return Response.json({ ...fixture.acknowledgment, mutationId: options.headers['Idempotency-Key'], committedThrough: '43',
          affected: [{ kind: 'task', id: 't7', version: '43', deleted: false }] });
      }
      const changed = writes === 1 && old;
      if (changed) { old = false; }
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
      await expect(store.install({ ...initial, readId: generation }, {})).rejects.toThrow('Incomplete');
      await store.install(initial, {});
      await store.enqueue(draft);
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
      await store.discardPending();
      expect((await store.load()).actions).toEqual([]);
      await expect(store.update({ ...draft, sequence })).rejects.toThrow('Pending edit changed');
      await expect(transact(db,['scopes'],'readwrite',tables => { tables.scopes.put({}); }))
        .rejects.toMatchObject({ name:'DataError' });
    } finally { db.close(); }
  });
});
