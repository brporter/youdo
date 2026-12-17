import { appPath, appStorageKey } from './app-path.js';
import { workspaceStorage } from './tasks.js';
import { purgeAccount } from './sync/store.js';

const receiptKey = appStorageKey('youdo.deletion');
const endpoint = appPath('/api/v1/account-deletions');
const token = /^[A-Za-z0-9_-]{43}$/;
const notFound = 404;
const timeout = 8000;

// Keep the claim in this tab, separate from the provider confirmation URL.
export function pendingDeletion() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(receiptKey));
    if (token.test(saved?.id) && token.test(saved.claim) && /^[1-9]\d*$/.test(saved.account)) {
      return saved;
    }
  } catch { /* Storage may be disabled. */ }
  return null;
}

export async function prepareDeletion(account) {
  const response = await fetch(endpoint, {
    method: 'POST', headers: { 'X-YouDo-Account': account }, redirect: 'error', signal: AbortSignal.timeout(timeout),
  });
  if (!response.ok) { throw new Error(); }

  const { id, claim } = await response.json();
  if (!token.test(id) || !token.test(claim)) { throw new Error(); }
  const receipt = { account, id, claim };
  sessionStorage.setItem(receiptKey, JSON.stringify(receipt));
  return receipt;
}

export async function checkDeletion(receipt) {
  const { account, id, claim } = receipt;
  const response = await fetch(endpoint + '/' + id, {
    headers: { 'X-YouDo-Deletion-Claim': claim }, redirect: 'error', cache: 'no-store', signal: AbortSignal.timeout(timeout),
  });
  if (response.status === notFound) {
    sessionStorage.removeItem(receiptKey);
    return { message: 'Deletion request expired. Start a new request.' };
  }
  if (!response.ok) { throw new Error(); }
  const status = await response.json();
  if (status.completed !== true) { return { message: 'Deletion is awaiting confirmation.' }; }

  // Only erase the account identified by this receipt. Keep guest data.
  if (globalThis.indexedDB) { await purgeAccount(account); }
  const storage = workspaceStorage(account);
  storage.forgetTransfer();
  localStorage.removeItem(storage.key);
  localStorage.removeItem(appStorageKey('youdo.item-sync.' + account));
  sessionStorage.removeItem(receiptKey);
  return { account, message: status.appleRevoked === false
    ? 'Account deleted. Remove YouDo from Sign in with Apple to disconnect Apple access.'
    : 'Account deleted.' };
}
