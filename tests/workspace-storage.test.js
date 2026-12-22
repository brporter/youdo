import { guestStorage, accountTransfers } from '../src/workspaceStorage.js';
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { createTask, emptyWorkspace } from '../src/tasks.js';

function useTestStorage(t) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const values = new Map();
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: { getItem: (key) => values.get(key) ?? null, setItem: (key, value) => values.set(key, value), removeItem: key => values.delete(key) },
  });
  t.onTestFinished(() => {
    if (previous) { Object.defineProperty(globalThis, 'localStorage', previous); }
    else { delete globalThis.localStorage; }
  });
  return values;
}

test('guest data and pending account transfers stay separate', t => {
  const storage = useTestStorage(t);
  const data = { ...emptyWorkspace(), tasks: [createTask({ id: 'private-task', title: 'Private' })] };
  storage.set('youdo.workspace.v1', JSON.stringify(data));
  storage.set(accountTransfers('100').key, JSON.stringify(data));
  assert.deepEqual(guestStorage().read().workspace, emptyWorkspace());
  const account = accountTransfers('100');
  account.stageTransfer(data);
  account.stageTransfer(emptyWorkspace());
  assert.deepEqual(account.pendingTransfer().workspace, data);
  assert.equal(accountTransfers('101').pendingTransfer(), null);
  const original = account.pendingTransfer().id;
  account.forgetTransfer();
  account.stageTransfer(data);
  assert.equal(account.pendingTransfer().id, original);
  account.forgetTransfer();
  assert.equal(account.pendingTransfer(), null);
});
