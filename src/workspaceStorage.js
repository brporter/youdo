import { appStorageKey } from './app-path.js';
import { emptyWorkspace, newId } from './tasks.js';
import { validateWorkspace } from './validation.js';

const sourceKey = appStorageKey('youdo.guest-source');

export function guestStorage() {
  const key = appStorageKey('youdo.workspace.guest.v1');
  function read() {
    const raw = localStorage.getItem(key);
    return { workspace: raw === null ? emptyWorkspace() : validateWorkspace(JSON.parse(raw)) };
  }
  function write(workspace) {
    validateWorkspace(workspace);
    // A new guest revision starts a fresh import, even after a previous sign-in.
    localStorage.removeItem(sourceKey);
    localStorage.setItem(key, JSON.stringify(workspace));
  }
  return { key, read, write };
}

export function accountTransfers(accountId) {
  // Account data lives in IndexedDB. Only stage guest imports here.
  const key = appStorageKey('youdo.workspace.account.' + accountId);
  const transferKey = key + '.guest-transfer';

  function pendingTransfer() {
    const raw = localStorage.getItem(transferKey);
    return raw === null ? null : JSON.parse(raw);
  }

  function stageTransfer(workspace) {
    if (pendingTransfer() || !Object.values(workspace).some(items => items.length)) { return; }
    const id = localStorage.getItem(sourceKey) ?? newId();
    localStorage.setItem(sourceKey, id);
    localStorage.setItem(transferKey, JSON.stringify({ id, workspace }));
  }

  function forgetTransfer() {
    localStorage.removeItem(transferKey);
  }

  return { key, pendingTransfer, stageTransfer, forgetTransfer };
}
