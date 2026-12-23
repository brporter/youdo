const identities = action => action.changes.map(change => change.kind + '/' + change.id);
export function nextAction(actions, now, schedule) {
  const held = new Set();
  const parents = new Set();
  let earliest = Infinity;
  for (const action of actions) {
    const ids = identities(action);
    const delay = (action.after ?? 0) - now;
    const waiting = action.changes.some(({ desired }) =>
      parents.has('list/' + desired?.listId) || parents.has('group/' + desired?.groupId))
      || parents.has('list/' + action.operation.destination)
      || held.has(action.operation.kind + '/' + action.operation.beforeId);
    if (!waiting && !action.problem && !action.receipt && !ids.some(id => held.has(id))) {
      if (delay <= 0) { return action; }
      earliest = Math.min(earliest, delay);
    }
    for (const id of ids) { held.add(id); }
    for (const edit of action.changes) {
      if (!edit.original && edit.desired) { parents.add(edit.kind + '/' + edit.id); }
    }
  }
  if (Number.isFinite(earliest)) { schedule(earliest); }
}


// Undo can cancel an unsent edit only while later changes are independent.
export function checkDependencies(actions, queued) {
  const affected = new Set(identities(queued));
  const later = actions.slice(actions.indexOf(queued) + 1);
  if (later.some(item => identities(item).some(id => affected.has(id)))) {
    throw new Error('A later edit depends on this change');
  }
}
