import { sameValue } from '../sync.js';
import { mutationId } from './actions.js';
import { ordered, project } from './project.js';

function undoFields(workspace, item, enqueue) {
  const { kind, id, original, patch } = item;
  const collection = kind + 's';
  const prior = Object.fromEntries(Object.keys(patch ?? {}).map(key => [key, original[key] ?? null]));
  const rows = workspace[collection].map(row => row.id === id ? { ...row, ...prior } : row);
  return enqueue({ type: 'edit', kind, id }, workspace, { ...workspace, [collection]: rows });
}

// Frozen edits need an inverse operation. Confirmed edits must still match
// the fields the user saw before they can be reversed.
export function reverseEdit(view, action, queued, enqueue, restore) {
  if (queued && action.operation.type === 'patch') {
    const visible = project(ordered(view.entities), view.actions);
    return undoFields(visible, action.changes[0], enqueue);
  }
  if (queued) { throw new Error('This change is still syncing. Try Undo again when it finishes.'); }
  const confirmed = ordered(view.entities);
  const records = new Map(view.entities.map(row => [row.kind + '/' + row.id, row]));
  const { kind, id, original, desired, afterId } = action.changes[0];
  for (const item of action.changes) {
    const latest = records.get(item.kind + '/' + item.id);
    const fields = action.operation.type === 'patch' ? item.patch : item.desired;
    if (fields && (!latest || Object.keys(fields).some(field =>
      !sameValue(latest.value[field] ?? null, item.desired[field] ?? null)))) {
      throw new Error('This item changed since the edit.');
    }
  }
  if (action.operation.type === 'completeRecurring') {
    const next = { ...confirmed, tasks: confirmed.tasks.filter(item => item.id !== action.operation.successorId)
      .map(item => item.id === id ? original : item) };
    return enqueue({ type: 'completion', kind, id }, confirmed, next);
  }
  if (action.changes.length === 1 && original && desired) {
    return undoFields(confirmed, action.changes[0], enqueue);
  }
  if (action.changes.length === 1 && !original && kind === 'task') {
    const next = { ...confirmed, tasks: confirmed.tasks.filter(item => item.id !== id) };
    return enqueue({ type: 'edit', kind, id }, confirmed, next);
  }
  const deleted = new Map(view.metadata.filter(entry => entry.kind === 'tombstone')
    .map(entry => [entry.entity + '/' + entry.id, entry]));
  return restore({ ...action, id: mutationId(), operation: { type: 'restoreSelection' },
    generation: view.baseline.generation, changes: action.changes.map(item => {
      const row = records.get(item.kind + '/' + item.id);
      const tombstone = deleted.get(item.kind + '/' + item.id);
      if (!item.original || (!row && !tombstone)) { throw new Error('This item can no longer be restored.'); }
      return { kind: item.kind, id: item.id, original: item.desired, desired: item.original,
        afterId: item.afterId ?? afterId, deletedVersion: row ? undefined : tombstone.version,
        expectedVersion: row?.version };
    }) });
}
