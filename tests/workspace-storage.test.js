import assert from 'node:assert/strict';
import { test } from 'node:test';
import { emptyWorkspace, workspaceStorage } from '../src/tasks.js';

function useTestStorage(t) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const values = new Map();
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: { getItem: key => values.get(key) ?? null, setItem: (key, value) => values.set(key, value) },
  });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'localStorage', previous);
    else delete globalThis.localStorage;
  });
  return values;
}

test('guests and individual accounts read separate browser workspaces', t => {
  useTestStorage(t);
  const data = { ...emptyWorkspace(), tasks: [{ id: 'private-task' }] };
  workspaceStorage('100').write(data);
  assert.deepEqual(workspaceStorage('100').read().workspace, data);
  assert.deepEqual(workspaceStorage('101').read().workspace, emptyWorkspace());
  assert.deepEqual(workspaceStorage().read().workspace, emptyWorkspace());
});

test('guest migration carries over older local records and hides older synced records', t => {
  const storage = useTestStorage(t);
  const data = { ...emptyWorkspace(), tasks: [{ id: 'old-task' }] };
  storage.set('youdo.workspace.v1', JSON.stringify(data));
  assert.deepEqual(workspaceStorage().read().workspace, data);
  storage.set('youdo.workspace.v1', JSON.stringify({ ...data, sync: { revision: 1, base: data } }));
  assert.deepEqual(workspaceStorage().read().workspace, emptyWorkspace());
});
