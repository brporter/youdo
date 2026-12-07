import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mergeWorkspaces, parseWorkspaceBackup } from '../src/sync.js';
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
  assert.equal(mergeWorkspaces(base, emptyWorkspace(), workspace([task('new', { listId: 'work' })], lists)), null);
});

test('a manual reorder and an independent addition are retained', () => {
  const [one, two, three] = ['one', 'two', 'three'].map(id => task(id));
  assert.deepEqual(
    mergeWorkspaces(workspace([one, two]), workspace([two, one]), workspace([one, two, three])),
    workspace([two, three, one]),
  );
});

test('workspace backup can import the previous browser format', () => {
  const data = workspace([task('task-1')]);
  assert.deepEqual(parseWorkspaceBackup(JSON.stringify(data)), data);
  assert.throws(() => parseWorkspaceBackup(JSON.stringify(workspace([task('task-2', { listId: 'missing' })]))));
});
