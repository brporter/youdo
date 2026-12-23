export { parseWorkspaceBackup } from './validation.js';

const collections = ['groups', 'lists', 'tasks'];

export function sameValue(left, right) {
  if (left === right) { return true; }
  if (left === null || right === null || typeof left !== 'object' || typeof right !== 'object') { return false; }
  if (Array.isArray(left) !== Array.isArray(right)) { return false; }
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length &&
    keys.every(key => Object.hasOwn(right, key) && sameValue(left[key], right[key]));
}

function indexRecords(items) {
  return new Map(items.map(item => [item.id, item]));
}

function mergeStepEdits(base, local, remote) {
  const maps = [base, local, remote].map(indexRecords);
  const merged = new Map();
  for (const id of new Set(maps.flatMap(map => [...map.keys()]))) {
    const [original, device, server] = maps.map(map => map.get(id));
    let result;
    if (sameValue(device, server) || sameValue(server, original)) { result = device; }
    else if (sameValue(device, original)) { result = server; }
    else { return null; }
    if (result) { merged.set(id, result); }
  }

  // Compare only retained records present on both sides. New records are
  // inserted near their original neighbors rather than treated as reorders.
  const shared = new Set(base.filter(item => merged.has(item.id) && maps[1].has(item.id) && maps[2].has(item.id)).map(item => item.id));
  const sequences = [base, local, remote]
    .map(items => items.filter(item => merged.has(item.id)).map(item => item.id));
  const order = mergeOrder(...sequences, shared);
  return order?.map(id => merged.get(id));
}

function mergeOrder(base, local, remote, shared) {
  const [baseOrder, localOrder, remoteOrder] = [base, local, remote]
    .map(items => items.filter(id => shared.has(id)));
  const reorderedLocal = !sameValue(localOrder, baseOrder);
  const reorderedRemote = !sameValue(remoteOrder, baseOrder);
  if (reorderedLocal && reorderedRemote && !sameValue(localOrder, remoteOrder)) { return null; }

  const [primary, secondary] = reorderedRemote ? [remote, local] : [local, remote];
  const order = [...primary];
  const included = new Set(order);
  let previous;
  for (const id of secondary) {
    if (!included.has(id)) {
      // Insert a leading run before the first shared record.
      order.splice(previous === undefined ? 0 : order.indexOf(previous) + 1, 0, id);
      included.add(id);
    }
    previous = id;
  }
  return order;
}

export class StepConflict extends Error {}

export function mergeSteps(base, draft, current) {
  const steps = mergeStepEdits(base, draft, current);
  if (!steps) { throw new StepConflict('A step changed elsewhere. Review the latest steps before applying your edits.'); }
  return steps;
}

// Match the upload service. Keep existing order and append new records.
export function mergeBackup(current, backup) {
  const result = {};
  for (const collection of collections) {
    const existing = indexRecords(current[collection]);
    const records = [...current[collection]];
    for (const record of backup[collection]) {
      const previous = existing.get(record.id);
      if (!previous) {
        records.push(record);
        continue;
      }
      if (!sameValue(previous, record)) { return null; }
    }
    result[collection] = records;
  }
  return result;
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
    if (!related.has(task.successorId)) { continue; }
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
