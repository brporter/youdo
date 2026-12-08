import { emptyWorkspace, INBOX, isWorkspace, workspaceStorage } from './tasks.js';

export const SYNC_EVENT = 'youdo-workspace-sync';
const collections = ['groups', 'lists', 'tasks'];
const reserved = ['today', INBOX, 'upcoming', 'priority', 'completed', 'search'];
const idPattern = /^[A-Za-z0-9_-]{1,80}$/;
const encodedLimit = 1_500_000;

export function sameValue(left, right) {
  if (left === right) return true;
  if (left === null || right === null || typeof left !== 'object' || typeof right !== 'object') return false;
  if (Array.isArray(left) !== Array.isArray(right)) return false;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length &&
    keys.every(key => Object.hasOwn(right, key) && sameValue(left[key], right[key]));
}

function indexRecords(items) {
  return new Map(items.map(item => [item.id, item]));
}

function mergeCollection(base, local, remote) {
  const maps = [base, local, remote].map(indexRecords);
  const merged = new Map();
  for (const id of new Set(maps.flatMap(map => [...map.keys()]))) {
    const [original, device, server] = maps.map(map => map.get(id));
    let result;
    if (sameValue(device, server) || sameValue(server, original)) result = device;
    else if (sameValue(device, original)) result = server;
    else return null;
    if (result) merged.set(id, result);
  }

  // Compare only retained records present on both sides. New records are
  // inserted near their original neighbors rather than treated as reorders.
  const shared = new Set(base.filter(item => merged.has(item.id) && maps[1].has(item.id) && maps[2].has(item.id)).map(item => item.id));
  const [baseOrder, localOrder, remoteOrder] = [base, local, remote]
    .map(items => items.filter(item => shared.has(item.id)).map(item => item.id));
  const reorderedLocal = !sameValue(localOrder, baseOrder);
  const reorderedRemote = !sameValue(remoteOrder, baseOrder);
  if (reorderedLocal && reorderedRemote && !sameValue(localOrder, remoteOrder)) return null;

  const [primary, secondary] = reorderedRemote ? [remote, local] : [local, remote];
  const order = primary.filter(item => merged.has(item.id)).map(item => item.id);
  const included = new Set(order);
  let previous;
  for (const { id } of secondary) {
    if (!merged.has(id)) continue;
    if (!included.has(id)) {
      // Insert a leading run before the first shared record.
      order.splice(previous === undefined ? 0 : order.indexOf(previous) + 1, 0, id);
      included.add(id);
    }
    previous = id;
  }
  return order.map(id => merged.get(id));
}

export function mergeWorkspaces(base, local, remote) {
  if (sameValue(local, remote) || sameValue(remote, base)) return local;
  if (sameValue(local, base)) return remote;
  const result = {};
  for (const collection of collections) {
    result[collection] = mergeCollection(base[collection], local[collection], remote[collection]);
    if (result[collection] === null) return null;
  }
  const lists = indexRecords(result.lists);
  const groups = indexRecords(result.groups);
  if (result.tasks.some(task => task.listId !== INBOX && !lists.has(task.listId)) ||
    result.lists.some(list => list.groupId && !groups.has(list.groupId))) return null;
  return { tasks: result.tasks, lists: result.lists, groups: result.groups };
}

export function mergeGuestWorkspace(account, transfer) {
  const incoming = transfer.workspace;
  const copied = label => label + ' (from this browser)';
  const guestId = (kind, index) => 'guest-' + transfer.id + '-' + kind + '-' + index;

  function mapConflicts(kind, records, existing, project) {
    const known = indexRecords(existing);
    const mapping = new Map();
    records.forEach((record, index) => {
      if (known.has(record.id) && !sameValue(known.get(record.id), project(record))) {
        mapping.set(record.id, guestId(kind, index));
      }
    });
    return mapping;
  }

  function append(existing, records) {
    const ids = new Set(existing.map(record => record.id));
    return [...existing, ...records.filter(record => !ids.has(record.id))];
  }

  const groups = mapConflicts('group', incoming.groups, account.groups, record => record);
  const listRecord = record => ({ ...record, groupId: groups.get(record.groupId) ?? record.groupId });
  const lists = mapConflicts('list', incoming.lists, account.lists, listRecord);
  const taskRecord = record => ({ ...record, listId: lists.get(record.listId) ?? record.listId });
  const tasks = mapConflicts('task', incoming.tasks, account.tasks, taskRecord);

  // Keep each recurring chain together when one occurrence needs a copy.
  const taskIndices = new Map(incoming.tasks.map((task, index) => [task.id, index]));
  const related = new Map(incoming.tasks.map(task => [task.id, []]));
  for (const task of incoming.tasks) {
    if (!related.has(task.successorId)) continue;
    related.get(task.id).push(task.successorId);
    related.get(task.successorId).push(task.id);
  }
  const chain = [...tasks.keys()];
  for (const id of chain) {
    for (const neighbor of related.get(id)) {
      if (!tasks.has(neighbor)) {
        tasks.set(neighbor, guestId('task', taskIndices.get(neighbor)));
        chain.push(neighbor);
      }
    }
  }

  return {
    copied: Boolean(groups.size || lists.size || tasks.size),
    workspace: {
      groups: append(account.groups, incoming.groups.map(group => groups.has(group.id)
        ? { ...group, id: groups.get(group.id), name: copied(group.name) }
        : group)),
      lists: append(account.lists, incoming.lists.map(list => lists.has(list.id)
        ? { ...listRecord(list), id: lists.get(list.id), name: copied(list.name) }
        : listRecord(list))),
      tasks: append(account.tasks, incoming.tasks.map(task => ({
        ...taskRecord(task),
        id: tasks.get(task.id) ?? task.id,
        title: tasks.has(task.id) ? copied(task.title) : task.title,
        successorId: tasks.get(task.successorId) ?? task.successorId,
      }))),
    },
  };
}

function completeGuestTransfer(storage, transfer) {
  const guest = workspaceStorage();
  // Leave a newer guest workspace intact if it changed in another tab.
  if (sameValue(guest.read().workspace, transfer.workspace)) guest.write(emptyWorkspace());
  storage.forgetTransfer();
}

function validRecords(items, validRecord) {
  const ids = new Set();
  return Array.isArray(items) && items.every(item => {
    if (!item || typeof item.id !== 'string' || !idPattern.test(item.id) || ids.has(item.id) || !validRecord(item)) return false;
    ids.add(item.id);
    return true;
  });
}

function validDate(value) {
  if (value === '') return true;
  return typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(value) &&
    !Number.isNaN(Date.parse(value)) && new Date(value).toISOString().startsWith(value + 'T');
}

function validTimestamp(value) {
  return value == null || (Number.isSafeInteger(value) && Math.abs(value) <= 8_640_000_000_000_000);
}

const textPresent = value => typeof value === 'string' && Boolean(value.trim());

export function parseWorkspaceBackup(raw) {
  const value = JSON.parse(raw);
  if (!isWorkspace(value)) throw new Error('Choose a YouDo workspace backup.');
  const { tasks, lists, groups } = value;
  if (!validRecords(groups, group => textPresent(group.name))) throw new Error('The backup has invalid groups.');
  const groupIndex = indexRecords(groups);
  if (!validRecords(lists, list => textPresent(list.name) && !reserved.includes(list.id) &&
    (list.groupId === '' || groupIndex.has(list.groupId)) &&
    ['manual', 'date', 'priority', 'title'].includes(list.sort))) throw new Error('The backup has invalid lists.');
  const listIndex = indexRecords(lists);
  if (!validRecords(tasks, task => textPresent(task.title) && (task.listId === INBOX || listIndex.has(task.listId)) &&
    validDate(task.due) && validDate(task.selectedDate) &&
    ['', 'daily', 'weekdays', 'weekly', 'monthly'].includes(task.repeat) && (!task.repeat || task.due) &&
    validTimestamp(task.reminder) && validTimestamp(task.completedAt) &&
    (task.anchorDay == null || (Number.isInteger(task.anchorDay) && task.anchorDay >= 1 && task.anchorDay <= 31)) &&
    (task.successorId == null || (typeof task.successorId === 'string' && idPattern.test(task.successorId) && task.successorId !== task.id)) &&
    typeof task.priority === 'boolean' && typeof task.reminderDelivered === 'boolean' &&
    (task.reminderDismissed === undefined || typeof task.reminderDismissed === 'boolean') && typeof task.notes === 'string' &&
    validRecords(task.steps, step => textPresent(step.title) && typeof step.done === 'boolean'))) {
    throw new Error('The backup has invalid tasks.');
  }
  return { tasks: tasks.map(task => ({ reminder: null, completedAt: null, ...task })), lists, groups };
}

function applySnapshot(storage, workspace, snapshot) {
  const current = storage.read();
  const sync = { revision: snapshot.revision, base: snapshot.workspace };
  const changed = !sameValue(workspace, current.workspace);
  if (changed || !sameValue(current.sync, sync)) storage.write(workspace, sync);
  if (changed) window.dispatchEvent(new CustomEvent(SYNC_EVENT, { detail: storage.key }));
}

async function requestWorkspace({ signal, accountId }, { headers, ...options } = {}) {
  return fetch('/api/workspace', {
    signal: AbortSignal.any([signal, AbortSignal.timeout(8_000)]),
    credentials: 'same-origin',
    redirect: 'error',
    cache: 'no-store',
    headers: { 'X-YouDo-Account': accountId, ...headers },
    ...options,
  });
}

function statusFor(response) {
  if (response.status === 401) return { kind: 'unauthorized', message: 'Your session ended. Sign in again to access your account.' };
  if (response.status === 413) return { kind: 'error', message: 'This workspace is too large to save to your account. Export a backup before removing items.' };
  if (response.status === 422) return { kind: 'error', message: 'The server could not accept this workspace. Export a backup to keep a copy.' };
  return { kind: 'offline', message: 'The server is unavailable. Changes stay in this browser while YouDo tries again.' };
}

async function snapshotFrom(response) {
  const snapshot = await response.json();
  if (!Number.isSafeInteger(snapshot.revision) || snapshot.revision < 0 || !isWorkspace(snapshot.workspace)) {
    throw new Error('Invalid server snapshot');
  }
  return snapshot;
}

async function reconcile(connection, resolution) {
  const response = await requestWorkspace(connection);
  const { storage } = connection;
  const { workspace, sync } = storage.read();
  if (response.status === 404 || (response.ok && response.headers.get('content-type')?.includes('text/html'))) {
    return { kind: 'unavailable', message: 'Account saving is unavailable.' };
  }
  if (!response.ok) return statusFor(response);
  const remote = await snapshotFrom(response);
  connection.signal.throwIfAborted();

  const conflicted = { kind: 'conflict', revision: remote.revision };
  const restoredOlderServer = sync && remote.revision < sync.revision && !sameValue(workspace, remote.workspace);
  let merged = restoredOlderServer ? null : mergeWorkspaces(sync?.base ?? emptyWorkspace(), workspace, remote.workspace);
  if (merged === null) {
    if (resolution?.revision !== remote.revision) return conflicted;
    merged = resolution.choice === 'server' ? remote.workspace : workspace;
  }

  const transfer = storage.pendingTransfer();
  const imported = transfer ? mergeGuestWorkspace(merged, transfer) : null;
  if (imported) merged = imported.workspace;

  // Record the revision we read before pushing. Later edits remain local when
  // the response arrives, and are compared against the newly acknowledged base.
  applySnapshot(storage, merged, remote);
  if (sameValue(merged, remote.workspace)) {
    if (transfer) completeGuestTransfer(storage, transfer);
    return { kind: 'synced', imported: imported && { copied: imported.copied } };
  }

  const body = JSON.stringify({ baseRevision: remote.revision, workspace: merged });
  if (new TextEncoder().encode(body).length > encodedLimit) return statusFor({ status: 413 });
  const sent = await requestWorkspace(connection, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body });
  if (sent.status === 409) return { kind: 'retry' };
  if (!sent.ok) return statusFor(sent);
  const result = await snapshotFrom(sent);
  connection.signal.throwIfAborted();
  const latest = storage.read();
  applySnapshot(storage, latest.workspace, result);
  if (transfer) completeGuestTransfer(storage, transfer);
  return { kind: sameValue(latest.workspace, result.workspace) ? 'synced' : 'retry', imported: imported && { copied: imported.copied } };
}

export async function syncWorkspace(connection, resolution) {
  try {
    // Serialize pulls and pushes from tabs sharing this browser workspace.
    const locks = globalThis.navigator?.locks;
    return await (locks ? locks.request(connection.storage.key, { signal: connection.signal }, () => reconcile(connection, resolution)) : reconcile(connection, resolution));
  } catch (error) {
    if (error instanceof DOMException && ['QuotaExceededError', 'SecurityError'].includes(error.name)) {
      return { kind: 'error', message: 'The browser could not save your account data. Export a backup to keep a copy.' };
    }
    return { kind: 'offline', message: 'Account saving is unavailable. Changes stay in this browser while YouDo tries again.' };
  }
}
