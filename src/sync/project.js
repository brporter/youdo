import { emptyWorkspace } from '../tasks.js';

export function ordered(entities) {
  const workspace = emptyWorkspace();
  const rows = entities.toSorted((left, right) => {
    const a = BigInt(left.position), b = BigInt(right.position);
    return a < b ? -1 : a > b ? 1 : left.id < right.id ? -1 : left.id > right.id ? 1 : 0;
  });
  for (const row of rows) workspace[row.kind + 's'].push(row.kind === 'task'
      ? { completedAt: null, reminder: null, ...row.value } : row.value);
  return workspace;
}

export function project(confirmed, actions) {
  let result = confirmed;
  for (const action of actions) {
    const collections = Object.groupBy(action.changes, change => change.kind + 's');
    result = { ...result };
    for (const [collection, changes] of Object.entries(collections)) {
      // Imports can contain thousands of additions. Preserve existing positions
      // when an acknowledged import is still visible in the local queue.
      if (action.operation?.type === 'transfer') {
        const items = new Map(result[collection].map(item => [item.id, item]));
        for (const change of changes) { items.set(change.id, change.desired); }
        result[collection] = [...items.values()];
        continue;
      }

      const next = [...result[collection]];
      for (const change of changes) {
        const index = next.findIndex(item => item.id === change.id);
        if (change.desired === null) {
          if (index >= 0) { next.splice(index, 1); }
        } else if (index >= 0 && change.patch) {
          next[index] = { ...next[index], ...change.patch };
        } else if (index < 0) {
          const anchor = change.afterId === undefined ? next.length - 1 : next.findIndex(item => item.id === change.afterId);
          next.splice(anchor + 1, 0, change.desired);
        } else if (index >= 0) {
          next[index] = change.desired;
        }
      }
      if (action.reorder?.collection === collection) {
        const positions = [];
        const selected = new Set(action.reorder.ids);
        const ordered = new Map();
        next.forEach((item, index) => {
          if (selected.has(item.id)) { positions.push(index); ordered.set(item.id, item); }
        });
        const ids = action.reorder.ids.filter(id => ordered.has(id));
        positions.forEach((position, index) => { next[position] = ordered.get(ids[index]); });
      }
      result[collection] = next;
    }
  }
  return result;
}
