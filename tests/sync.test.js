import assert from 'node:assert/strict';
import { test } from 'vitest';
import { mergeGuestWorkspace, mergeWorkspaces, parseWorkspaceBackup } from '../src/sync.js';
import { createTask, emptyWorkspace } from '../src/tasks.js';

const task = (id, fields = {}) => createTask({ id, title: id, ...fields });
const workspace = (tasks, lists = [], groups = []) => ({ tasks, lists, groups });

test('independent offline edits and deletions merge by task ID', () => {
  const one = task('one');
  const two = task('two');
  const three = task('three');
  const base = workspace([one, two]);
  assert.deepEqual(
    mergeWorkspaces(base, workspace([{ ...one, notes: 'local' }]), workspace([one, two, three])),
    workspace([{ ...one, notes: 'local' }, three]),
  );
});

test('concurrent recurring completions require a decision instead of creating two successors', () => {
  const original = task('original', { repeat: 'daily', due: '2030-01-01' });
  const device = workspace([{ ...original, completedAt: 1000, successorId: 'device' }, task('device')]);
  const server = workspace([{ ...original, completedAt: 2000, successorId: 'server' }, task('server')]);
  assert.equal(mergeWorkspaces(workspace([original]), device, server), null);
});

test('merging a list deletion with a newly added task cannot orphan the task', () => {
  const lists = [{ id: 'work', name: 'Work', groupId: '', sort: 'manual' }];
  const base = workspace([], lists);
  assert.equal(
    mergeWorkspaces(base, emptyWorkspace(), workspace([task('new', { listId: 'work' })], lists)),
    null,
  );
});

test('a manual reorder and an independent addition are retained', () => {
  const [one, two, three] = ['one', 'two', 'three'].map((id) => task(id));
  assert.deepEqual(
    mergeWorkspaces(workspace([one, two]), workspace([two, one]), workspace([one, two, three])),
    workspace([two, three, one]),
  );
});

test('workspace backup can import the previous browser format', () => {
  const data = workspace([task('task-1')]);
  assert.deepEqual(parseWorkspaceBackup(JSON.stringify(data)), data);
  assert.throws(() =>
    parseWorkspaceBackup(JSON.stringify(workspace([task('task-2', { listId: 'missing' })]))),
  );
});

test('guest transfer preserves separate records and keeps copies of conflicting groups, lists, and tasks', () => {
  const account = workspace(
    [
      task('first', { listId: 'work', title: 'Account task', successorId: 'next' }),
      task('next', { listId: 'work' }),
    ],
    [{ id: 'work', name: 'Work', groupId: 'group', sort: 'manual' }],
    [{ id: 'group', name: 'Account group' }],
  );
  const guest = workspace(
    [
      task('first', { listId: 'work', title: 'Browser task', successorId: 'next' }),
      task('next', { listId: 'work' }),
      task('unrelated'),
    ],
    account.lists,
    [{ id: 'group', name: 'Browser group' }],
  );
  const transfer = { id: 'stable-id', workspace: guest };
  const result = mergeGuestWorkspace(account, transfer);
  const copy = result.workspace.tasks.find((item) => item.title === 'Browser task (from this browser)');
  const list = result.workspace.lists.find((item) => item.id === copy.listId);
  assert.equal(result.copied, true);
  assert.equal(
    result.workspace.groups.find((item) => item.id === list.groupId).name,
    'Browser group (from this browser)',
  );
  assert.equal(result.workspace.tasks.find((item) => item.id === copy.successorId).listId, list.id);
  assert.equal(result.workspace.tasks.find((item) => item.id === 'first').title, 'Account task');
  assert.deepEqual(
    result.workspace.tasks.find((item) => item.id === 'unrelated'),
    task('unrelated'),
  );
  assert.deepEqual(mergeGuestWorkspace(result.workspace, transfer).workspace, result.workspace);
});

test('a guest transfer skips identical tasks and appends unique ones', () => {
  const one = task('one');
  const two = task('two');
  const result = mergeGuestWorkspace(workspace([one]), { id: 'same', workspace: workspace([one, two]) });
  assert.deepEqual(result, { copied: false, workspace: workspace([one, two]) });
});

test('copying a single conflicting occurrence keeps its entire recurring chain together', () => {
  const first = task('first', { successorId: 'next' });
  const next = task('next');
  const guest = workspace([first, next]);
  const result = mergeGuestWorkspace(workspace([first, { ...next, title: 'edited' }]), {
    workspace: guest,
    id: 'copy',
  });
  assert.equal(result.workspace.tasks.length, 4);
  assert.equal(result.workspace.tasks[2].successorId, result.workspace.tasks[3].id);
});

test('incompatible reorderings conflict and a single server reorder survives a device edit', () => {
  const [a, b, c] = ['a', 'b', 'c'].map((id) => task(id));
  const base = workspace([a, b, c]);
  assert.equal(mergeWorkspaces(base, workspace([b, a, c]), workspace([a, c, b])), null);
  assert.deepEqual(
    mergeWorkspaces(base, workspace([a, { ...b, title: 'updated' }, c]), workspace([c, a, b])),
    workspace([c, a, { ...b, title: 'updated' }]),
  );
});

test('backup validation checks dates, record IDs, references, flags and timestamp boundaries', () => {
  const invalid = [
    { due: '2023-02-29' },
    { due: 'bad' },
    { selectedDate: '2028-02-30' },
    { reminder: 8640000000000001 },
    { completedAt: 1.5 },
    { repeat: 'daily' },
    { anchorDay: 32 },
    { successorId: 't' },
    { successorId: 1 },
    { reminderDismissed: null },
    { steps: [{ id: 's', title: '', done: false }] },
  ];
  for (const fields of invalid)
    assert.throws(() => parseWorkspaceBackup(JSON.stringify(workspace([task('t', fields)]))));
  for (const data of [
    workspace([], [], [{ id: 'bad id', name: 'group' }]),
    workspace(
      [],
      [],
      [
        { id: 'a', name: 'A' },
        { id: 'a', name: 'B' },
      ],
    ),
    workspace([], [{ id: 'search', name: 'S', groupId: '', sort: 'manual' }]),
    workspace([], [{ id: 'l', name: 'S', groupId: 'missing', sort: 'manual' }]),
  ])
    assert.throws(() => parseWorkspaceBackup(JSON.stringify(data)));
});

test('a concurrent group removal and new list assignment require conflict resolution', () => {
  const groups = [{ id: 'g', name: 'Group' }];
  const base = workspace([], [], groups);
  const server = workspace([], [{ id: 'l', name: 'List', groupId: 'g', sort: 'manual' }], groups);
  assert.equal(mergeWorkspaces(base, emptyWorkspace(), server), null);
});

test('simultaneous manual ordering in separate lists and completion sections merges', () => {
  const lists = ['home', 'work'].map(id => ({ id, name: id, groupId: '', sort: 'manual' }));
  const [a,b,c,d,e,f] = ['home','work','home','work','home','home'].map((listId, i) =>
    task('t' + i, { listId, completedAt: i >= 4 ? 1 : null }));
  const make = tasks => workspace(tasks, lists);
  const base = make([a,b,c,d,e,f]);
  const device = make([c,b,a,d,e,f]);
  const server = make([a,d,c,b,f,e]);
  assert.deepEqual(mergeWorkspaces(base, device, server), make([c,d,a,b,f,e]));
});

test('concurrent additions of independent groups retain both', () => {
  const a = {id: 'a', name: 'One'}, b = {id: 'b', name: 'Two'};
  assert.deepEqual(mergeWorkspaces(emptyWorkspace(), workspace([], [], [a]), workspace([], [], [b])).groups, [b, a]);
});
