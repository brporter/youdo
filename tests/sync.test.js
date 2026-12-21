import assert from 'node:assert/strict';
import { test } from 'vitest';
import { mergeGuestWorkspace, mergeBackup, mergeSteps, parseWorkspaceBackup } from '../src/sync.js';
import { createTask } from '../src/tasks.js';

const task = (id, fields = {}) => createTask({ id, title: id, ...fields });
const workspace = (tasks, lists = [], groups = []) => ({ tasks, lists, groups });

test('workspace backup validates references', () => {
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

test('step reorder conflicts and independent edits', () => {
  const [a, b, c] = ['a', 'b', 'c'].map((id) => task(id));
  const base = workspace([a, b, c]);
  assert.throws(() => mergeSteps(base.tasks, [b, a, c], [a, c, b]));
  assert.deepEqual(
    mergeSteps(base.tasks, [a, { ...b, title: 'updated' }, c], [c, a, b]),
    [c, a, { ...b, title: 'updated' }],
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

test('backup appends new groups and skips identical records', () => {
  const a = {id: 'a', name: 'One'}, b = {id: 'b', name: 'Two'};
  assert.deepEqual(mergeBackup(workspace([], [], [a]), workspace([], [], [b, a])).groups, [a, b]);
});
