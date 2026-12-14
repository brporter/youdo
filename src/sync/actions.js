import { emptyWorkspace, newId } from '../tasks.js';
import { sameValue, mergeSteps } from '../sync.js';
import { metadataKey } from './store.js';

const kinds = ['group', 'list', 'task'];
const key = (kind, id) => kind + ':' + id;
const byId = (workspace, kind, id) => workspace[kind + 's'].find(item => item.id === id);
const optional = value => value ?? null;
const fields = {
  group: ['name'],
  list: ['name', 'groupId', 'sort'],
  task: ['title', 'listId', 'due', 'selectedDate', 'repeat', 'priority', 'notes', 'steps',
    'reminder', 'reminderDelivered', 'reminderDismissed', 'completedAt', 'anchorDay'],
};

export function mutationId() {
  const id = newId();
  return id.length === 32 ? id.replace(/^(........)(....)(....)(....)(............)$/, '$1-$2-$3-$4-$5') : id;
}

function patch(kind, original, desired) {
  return Object.fromEntries(fields[kind].filter(field => !sameValue(optional(original[field]), optional(desired[field])))
    .map(field => [field, desired[field] ?? null]));
}

function change(kind, id, original, desired, afterId) {
  const changes = original && desired ? patch(kind, original, desired) : null;
  if (changes && kind === 'task' && optional(original.successorId) !== optional(desired.successorId)) {
    changes.successorId = optional(desired.successorId);
  }
  return { kind, id, original, desired, afterId, patch: changes };
}

function changesBetween(before, after, kind) {
  const previous = new Map(before[kind + 's'].map(item => [item.id, item]));
  const current = new Map(after[kind + 's'].map(item => [item.id, item]));
  const output = [];
  for (const [id, item] of current) {
    const original = previous.get(id) ?? null;
    if (!sameValue(original, item)) output.push(change(kind, id, original, item));
  }
  for (const [id, item] of previous) {
    if (!current.has(id)) output.push(change(kind, id, item, null));
  }
  return output;
}

function section(kind, record) {
  if (kind === 'task') return [record.listId, record.completedAt == null ? 'open' : 'done'];
  if (kind === 'list') return [record.groupId, 'all'];
  return ['', 'all'];
}

function previousId(workspace, kind, id) {
  const records = workspace[kind + 's'];
  const index = records.findIndex(item => item.id === id);
  return records[index - 1]?.id ?? null;
}

export function buildAction(hint, before, after, view) {
  const { kind, id } = hint;
  const shown = kind && byId(before, kind, id);
  const item = shown && hint.original ? { ...shown, ...hint.original } : shown;
  const next = kind && byId(after, kind, id);
  let changes = [];
  let reorder;
  let { original: _original, ...operation } = hint;
  if (hint.type === 'removeList' || hint.type === 'removeGroup') {
    changes = [change(kind, id, item, null, previousId(before, kind, id)),
      ...changesBetween(before, after, hint.type === 'removeList' ? 'task' : 'list').map(child =>
        ({ ...child, afterId: previousId(before, child.kind, child.id) }))];
  } else if (hint.type === 'reorder') {
    const [scopeId, sectionName] = section(kind, item);
    const ordered = after[kind + 's'].filter(record => section(kind, record).join('/') === scopeId + '/' + sectionName);
    const moved = ordered.findIndex(record => record.id === id);
    if (moved < 0 || sameValue(before[kind + 's'], after[kind + 's'])) return null;
    operation = { ...operation, scopeId, section: sectionName, beforeId: ordered[moved + 1]?.id ?? null };
    changes = [change(kind, id, item, item)];
    reorder = { collection: kind + 's', ids: ordered.map(record => record.id) };
  } else if (hint.type === 'transfer') {
    changes = kinds.flatMap(kind => changesBetween(before, after, kind));
    const workspace = emptyWorkspace();
    for (const item of changes) {
      if (item.original || !item.desired) throw new Error('Import overlaps with an existing item');
      workspace[item.kind + 's'].push(item.desired);
    }
    operation = { ...operation, payload: workspace };
  } else if (hint.type === 'completion' && (item.successorId || next.successorId || (item.repeat && item.completedAt == null))) {
    const successorId = item.successorId ?? next.successorId ?? newId();
    const previous = byId(before, 'task', successorId) ?? null;
    const replacement = byId(after, 'task', successorId) ?? null;
    operation = { ...operation, type: item.completedAt == null ? 'completeRecurring' : 'reopenRecurring',
      successorId, timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone };
    changes = [change(kind, id, item, next), ...(previous || replacement ? [change('task', successorId, previous, replacement, id)] : [])];
  } else {
    const anchor = item && !next ? previousId(before, kind, id) : undefined;
    changes = [change(kind, id, item ?? null, next ?? null, anchor)];
    operation = { ...operation, type: item ? next ? 'patch' : 'delete' : 'create' };
  }
  if (!changes.length || (operation.type === 'patch' && !Object.keys(changes[0].patch).length)) return null;
  const current = new Map(view.entities.map(record => [key(record.kind, record.id), record]));
  const metadata = new Map(view.metadata.map(item => [metadataKey(item).join('/'), item.version]));
  return {
    id: mutationId(), createdAt: Date.now(), generation: view.baseline?.generation ?? null, operation, changes, reorder,
    versions: Object.fromEntries(changes.map(item => [key(item.kind, item.id), current.get(key(item.kind, item.id))?.version ?? null])),
    counter: operation.type === 'removeList' ? metadata.get('content/' + id) ?? '0'
      : operation.type === 'removeGroup' ? metadata.get('order/lists/' + id + '/all') ?? '0'
      : operation.type === 'reorder' ? metadata.get(['order', kind + 's', operation.scopeId, operation.section].join('/')) ?? '0' : null,
  };
}

export function migrateLegacy(source, view) {
  if (!source) return [];
  const { workspace, sync } = source;
  const baseline = sync?.base ?? emptyWorkspace();
  const pairs = new Map();
  const baseTasks = new Map(baseline.tasks.map(task => [task.id, task]));
  for (const task of workspace.tasks) {
    const previous = baseTasks.get(task.id);
    if ((previous?.successorId ?? null) !== (task.successorId ?? null)) {
      const extra = task.successorId ?? previous.successorId;
      pairs.set(task.id, extra);
      pairs.set(extra, task.id);
    }
  }
  const actions = kinds.flatMap(kind => changesBetween(baseline, workspace, kind).map(changed => {
    const desired = changed.desired;
    const remote = view.entities.find(item => item.kind === kind && item.id === changed.id)?.value ?? null;
    if (sameValue(remote, desired)) return null;
    const after = { ...baseline, [kind + 's']: baseline[kind + 's'].filter(item => item.id !== changed.id) };
    if (desired) after[kind + 's'].push(desired);
    const action = buildAction({ type: 'edit', kind, id: changed.id }, baseline, after, view);
    if (action && (!sync || (kind !== 'task' && !desired) || (kind === 'task' && pairs.has(changed.id)))) {
      action.problem = 'migration_review';
    }
    return action;
  }).filter(Boolean));
  if (sync) for (const kind of kinds) {
    const previous = baseline[kind + 's'].map(item => item.id);
    const next = workspace[kind + 's'].map(item => item.id);
    const shared = new Set(next);
    const known = new Set(previous);
    const oldOrder = previous.filter(id => shared.has(id));
    const intended = next.filter(id => known.has(id));
    if (sameValue(oldOrder, intended)) continue;
    const desired = intended[0];
    const record = byId(workspace, kind, desired);
    actions.push({
      id: mutationId(), createdAt: Date.now(), generation: view.baseline.generation,
      operation: { type: 'legacyOrder', kind, previous: oldOrder, intended },
      problem: 'migration_review', changes: [change(kind, desired, record, record)],
      reorder: { collection: kind + 's', ids: intended },
    });
  }
  return actions;
}

function comparePatch(change, current) {
  const result = {};
  const reminderFields = ['reminder', 'reminderDelivered', 'reminderDismissed'];
  const reminderChanged = reminderFields.some(field => Object.hasOwn(change.patch, field));
  if (reminderChanged && reminderFields.some(field =>
    !sameValue(optional(current[field]), optional(change.original[field]))
    && !sameValue(optional(current[field]), optional(change.desired[field])))) return null;
  for (const [field, value] of Object.entries(change.patch)) {
    if (sameValue(optional(current[field]), optional(value))) continue;
    if (sameValue(optional(current[field]), optional(change.original[field]))) result[field] = value;
    else if (field === 'steps') {
      try {
        const steps = mergeSteps(change.original.steps, change.desired.steps, current.steps);
        result.steps = steps.map(({ id, title, done }) => ({ id, title, done }));
      } catch { return null; }
    } else return null;
  }
  if (result.steps) result.steps = result.steps.map(({ id, title, done }) => ({ id, title, done }));
  return result;
}

function setupUpload(operation, payload, action) {
  return { upload: { operation, payload, transferId: action.id, start: mutationId(), commit: action.id,
    // Part keys are allocated and saved before any request is made.
    parts: Array.from({ length: Math.ceil(new TextEncoder().encode(payload).length / 1048576) }, mutationId) } };
}

export function freezeAction(action, view) {
  const op = action.operation;
  const state = new Map(view.entities.map(item => [key(item.kind, item.id), item]));
  const { kind, id, original, desired } = action.changes[0];
  const current = state.get(key(kind, id));
  const path = '/' + kind + 's/' + encodeURIComponent(id);
  const command = body => ({ method: 'POST', path: '/commands', body: JSON.stringify(body) });
  const check = version => ({ 'If-Match': '"' + version + '"' });
  switch (op.type) {
    case 'patch': {
      if (!current) return { problem: 'deleted' };
      const fields = comparePatch(action.changes[0], current.value);
      if (!fields) return { problem: 'field_conflict', remote: current.value };
      if (!Object.keys(fields).length) return { satisfied: true };
      return { method: 'PATCH', path, headers: check(current.version), body: JSON.stringify(fields) };
    }
    case 'create':
      if (current) return sameValue(current.value, desired) ? { satisfied: true } : { problem: 'already_exists' };
      return { method: 'PUT', path, headers: { 'If-None-Match': '*' }, body: JSON.stringify({ value: desired }) };
    case 'delete':
      if (!current) return { satisfied: true };
      if (!sameValue(current.value, original)) return { problem: 'field_conflict', remote: current.value };
      return { method: 'DELETE', path, headers: check(current.version) };
    case 'completeRecurring':
    case 'reopenRecurring': {
      const recurrenceFields = ['listId', 'due', 'repeat', 'anchorDay', 'completedAt', 'successorId',
        'reminder', 'reminderDelivered', 'reminderDismissed'];
      if (!current || recurrenceFields.some(field => !sameValue(optional(original[field]), optional(current.value[field])))) {
        return { problem: 'recurrence_conflict', remote: current?.value };
      }
      if (op.type === 'completeRecurring') return command({ type: op.type, taskId: id, expectedVersion: current.version,
        completedAt: desired.completedAt, timeZone: op.timeZone, successorId: op.successorId });
      const next = state.get(key('task', op.successorId));
      if (!next || !sameValue(action.changes[1]?.original, next.value)) return { problem: 'recurrence_conflict' };
      return command({ type: op.type, taskId: id, expectedVersion: current.version,
        successorId: op.successorId, expectedSuccessorVersion: next.version });
    }
    case 'reorder': {
      if (!current) return { problem: 'deleted' };
      const body = { type: 'moveBefore', kind, id, beforeId: op.beforeId,
        expectedVersion: current.version, orderVersion: action.counter, section: op.section };
      if (kind === 'task') body.listId = op.scopeId;
      if (kind === 'list') body.groupId = op.scopeId;
      return command(body);
    }
    case 'removeList':
    case 'removeGroup':
      if (!current || !sameValue(current.value, original)) return { problem: 'field_conflict', remote: current?.value };
      return command(op.type === 'removeList'
        ? { type: op.type, listId: id, expectedVersion: current.version, expectedContentVersion: action.counter,
          disposition: op.destination ? 'move' : 'delete', ...(op.destination ? { destinationId: op.destination } : {}) }
        : { type: op.type, groupId: id, expectedVersion: current.version, memberOrderVersion: action.counter });
    case 'restore': {
      if (current) return { problem: 'already_exists' };
      return command({ type: 'restoreTask', deletedVersion: op.deletedVersion, value: desired, afterId: action.changes[0].afterId });
    }
    case 'restoreSelection': {
      const records = action.changes.map(item => ({
        kind: item.kind, value: item.desired, afterId: item.afterId ?? null,
        deletedVersion: item.deletedVersion, expectedVersion: item.expectedVersion,
      }));
      return setupUpload('restoreSelection', JSON.stringify({ records }), action);
    }
    case 'transfer':
      return setupUpload(op.operation ?? 'mergeBackup', JSON.stringify(op.payload), action);
    default:
      return { problem: 'invalid_request' };
  }
}
