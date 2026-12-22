import { httpStatus } from '../http.js';
import { interaction } from '../telemetry.js';
import { emptyWorkspace } from '../tasks.js';
import { validateWorkspace } from '../validation.js';
import { mergeGuestWorkspace, sameValue } from '../sync.js';
import { buildAction, freezeAction, mutationId } from './actions.js';
import { readPage, readReceipt, SyncError, transport } from './protocol.js';
import { ordered, project } from './project.js';
import { discardAccountEdits, hasAccountEdits, openStore, scopeFor, storeFor, storeName } from './store.js';

import { upload } from './upload.js';

const batchSize = 16;
const emptyView = { entities: [], metadata: [], actions: [] };
const editDelay = 450;
const temporary = error => !error.status || error.status === httpStatus.tooManyRequests || error.status >= httpStatus.internalServerError;
const hiddenReadDelay = 50_000;
const hiddenReadJitter = 10_000;
const scheduledWakeEvents = new Map([
  ['visible', { wake: 'syncVisibleWake', read: 'syncVisibleRead', empty: 'syncVisibleEmpty' }],
  ['hidden', { wake: 'syncHiddenWake', read: 'syncHiddenRead', empty: 'syncHiddenEmpty' }],
]);

export async function createRunner({ account, shareId, transfers, signal, onChange, onExpired, onRevoked, backoffHiddenReads }) {
  const scope = scopeFor(account, shareId);
  const db = await openStore();
  if (signal.aborted) { db.close(); throw signal.reason; }
  const store = storeFor(db, scope);
  const request = transport(account, shareId, signal);
  const channel = typeof BroadcastChannel === 'function' ? new BroadcastChannel(storeName + '/' + scope) : null;
  let view = emptyView;
  let lastPublished;
  let confirmed;
  let lastData;
  let running = false;
  let rerun = false;
  let blocked = false;
  let readAgainAt = 0;
  let timer;
  let activeStatus = { kind: 'checking' };
  const rejected = new Map();

  const publish = () => {
    if (signal.aborted) { return; }
    if (lastPublished !== view) {
      if (lastPublished?.entities !== view.entities) {
        confirmed = view.baseline?.cursor ? ordered(view.entities) : emptyWorkspace();
      }
      lastData = project(confirmed, view.actions);
      lastPublished = view;
    }
    const conflict = view.actions.find(item => item.problem);
    for (const sequence of rejected.keys()) {
      if (!view.actions.some(action => action.sequence === sequence && action.problem)) { rejected.delete(sequence); }
    }
    onChange({
      data: lastData,
      status: conflict && ['synced', 'checking'].includes(activeStatus.kind)
        ? { kind: 'conflict', message: 'An edit needs your review.', requestId: rejected.get(conflict.sequence) }
        : activeStatus,
      conflict, pending: view.actions.length, ready: !!view.baseline?.cursor,
    });
  };
  const reload = async () => {
    const changed = await store.load(view);
    if (changed) { view = changed; publish(); }
  };
  const changed = async () => {
    await reload();
    channel?.postMessage({ commit: view.baseline?.commit });
  };

  try {
    view = await store.load();
    if (view.baseline?.revoked) {
      blocked = true;
      activeStatus = { kind: 'revoked', message: 'You no longer have access to this list.' };
      onRevoked?.();
    }
    publish();
  } catch (error) {
    db.close();
    channel?.close();
    throw error;
  }
  const timeout = delay => {
    clearTimeout(timer);
    timer = setTimeout(() => void wake(), delay);
  };

  async function pull(fence, { snapshot = false, scheduled } = {}) {
    const previous = view.baseline?.cursor;
    const installed = [];
    let page;
    const read = scheduled ? async endpoint => {
      const start = performance.now();
      try {
        return await request(endpoint);
      } finally {
        interaction(scheduled.read, performance.now() - start);
      }
    } : request;
    try {
      let endpoint = !snapshot && previous ? '/changes?cursor=' + encodeURIComponent(previous) : '/snapshot';
      let prior = null;
      const initial = await read(endpoint);
      page = readPage(initial.value, shareId);
      const expected = snapshot || !previous ? 'snapshot' : 'changes';
      if (page.mode !== expected) { throw new Error('Unexpected sync page mode'); }
      if (page.mode === 'changes' && page.generation !== view.baseline?.generation) {
        throw new SyncError(httpStatus.gone, 'generation_changed');
      }
      if (!page.changes.length && !page.metadata.length && !page.nextPage && page.cursor === previous && page.mode === 'changes' && !view.actions.some(action => action.receipt)) {
        if (scheduled) { interaction(scheduled.empty); }
        return true;
      }
      await store.startTraversal(fence);
      do {
        if (prior) {
          endpoint = '/pages/' + encodeURIComponent(prior.nextPage);
          page = readPage((await read(endpoint)).value, shareId, prior);
        }
        signal.throwIfAborted();
        await store.stage(page, fence);
        prior = page;
      } while (page.nextPage);
    } catch (error) {
      if (!snapshot && ['cursor_expired', 'generation_changed'].includes(error.code)) { return pull(fence, { snapshot: true, scheduled }); }
      throw error;
    }

    signal.throwIfAborted();
    await store.install(page, {
      fence, afterInstall: action => installed.push(action),
      validate: rows => validateWorkspace(ordered(rows), shareId),
    });
    for (const action of installed) {
      if (transfers && action.operation.transferSource && transfers.pendingTransfer()?.id === action.operation.transferSource) {
        transfers.forgetTransfer();
      }
    }
    await changed();
    if (page.pageIndex > 0) { rerun = true; }
  }

  async function queueGuestTransfer(fence) {
    const source = transfers?.pendingTransfer();
    if (!source || !view.baseline?.cursor || view.actions.some(action => action.operation.transferSource === source.id)) { return; }
    const confirmed = ordered(view.entities);
    const merged = mergeGuestWorkspace(confirmed, source);
    const action = buildAction({ type: 'transfer', operation: 'mergeGuest', transferSource: source.id }, confirmed, merged.workspace, view);
    if (action) { await store.enqueue(action); }
    else if (transfers.pendingTransfer()?.id === source.id) { transfers.forgetTransfer(); }
    await changed();
  }

  const identities = action => action.changes.map(change => change.kind + '/' + change.id);
  function nextAction() {
    const held = new Set();
    const parents = new Set();
    let earliest = Infinity;
    for (const action of view.actions) {
      const ids = identities(action);
      const delay = (action.after ?? 0) - Date.now();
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
    if (Number.isFinite(earliest)) { timeout(earliest); }
  }

  async function send(action, fence) {
    if (!action.frozen) {
      const frozen = freezeAction(action, view);
      if (frozen.satisfied) {
        await store.discard(action.sequence, fence);
        await changed();
        return;
      }
      if (frozen.problem) {
        interaction('conflict');
        await store.update({ ...action, ...frozen }, fence);
        await changed();
        return;
      }
      action = { ...action, generation: view.baseline.generation, frozen: { ...frozen, through: view.baseline.through } };
      await store.update(action, fence);
    }
    const { frozen } = action;
    if (action.attempts || action.rebases) { interaction('retry'); }
    else { interaction('queue', Date.now() - action.createdAt); }
    const started = performance.now();
    try {
      let value;
      if (frozen.upload) {
        value = await upload(request, action, async uploadId => {
          action = { ...action, frozen: { ...frozen, uploadId } };
          await store.update(action, fence);
        });
      } else {
        const response = await request(frozen.path, {
          method: frozen.method, body: frozen.body, headers: { 'Content-Type': 'application/json',
            'Idempotency-Key': action.id, 'X-YouDo-Generation': action.generation, ...frozen.headers },
        });
        value = response.value;
      }
      const receipt = readReceipt(value, action.id);
      interaction('network', performance.now() - started);
      interaction('confirmation', Date.now() - action.createdAt);
      signal.throwIfAborted();
      if (blocked) { return; }
      await store.update({ ...action, receipt }, fence);

    } catch (error) {
      signal.throwIfAborted();
      if (blocked) { return; }
      if ([httpStatus.conflict, httpStatus.preconditionFailed].includes(error.status)) { interaction('conflict'); }
      if (error.status === httpStatus.preconditionFailed && ['patch', 'completeRecurring', 'reopenRecurring'].includes(action.operation.type) && (action.rebases ?? 0) < 2) {
        await pull(fence);
        const latest = view.actions.find(item => item.sequence === action.sequence);
        if (latest?.problem) { rejected.set(action.sequence, error.requestId); }
        else { await store.update({ ...action, id: mutationId(), frozen: null, rebases: (action.rebases ?? 0) + 1 }, fence); }
      } else if (error.code === 'upload_expired' && action.frozen?.upload && (action.rebases ?? 0) < 2) {
        await pull(fence);
        await store.update({ ...action, frozen: null, rebases: (action.rebases ?? 0) + 1 }, fence);
      } else if (error.code === 'generation_changed') {
        await pull(fence, { snapshot: true });
      } else if (error.status === httpStatus.unauthorized || error.code === 'page_expired') { throw error; }
      else if (temporary(error)) {
        const attempts = (action.attempts ?? 0) + 1;
        const delay = Math.max(error.retryAfter || 0, Math.min(60_000, 1000 * 2 ** Math.min(attempts - 1, 6)) * (0.8 + Math.random() * 0.4));
        await store.update({ ...action, attempts, after: Date.now() + delay }, fence);
        timeout(delay);
        throw error;
      } else {
        await pull(fence);
        await store.update({ ...action, problem: error.code ?? 'edit_rejected' }, fence);
        rejected.set(action.sequence, error.requestId);
      }
      await changed();
      return;
    }

    // A failed refresh must never move an acknowledged edit back to unsent.
    await pull(fence);
    await changed();
  }

  async function cycle(fence, scheduled) {
    await reload();
    const canBackOff = backoffHiddenReads && !shareId && scheduled === scheduledWakeEvents.get('hidden')
      && activeStatus.kind === 'synced' && view.baseline?.cursor && !view.actions.length
      && !transfers?.pendingTransfer();
    if (canBackOff && performance.now() < readAgainAt) { return; }
    readAgainAt = 0;
    const empty = await pull(fence, { scheduled });
    if (canBackOff && empty) {
      readAgainAt = performance.now() + hiddenReadDelay + Math.random() * hiddenReadJitter;
    }
    await queueGuestTransfer(fence);
    for (let count = 0; count < batchSize && !signal.aborted; count++) {
      const action = nextAction();
      if (!action) { break; }
      await send(action, fence);
      if (count === batchSize - 1) { rerun = true; }
    }
    activeStatus = { kind: 'synced' };
    publish();
  }

  async function own(scheduled) {
    const token = mutationId();
    if (!await store.claimLease(token, Date.now())) { return; }
    const renewal = setInterval(() => { void store.renewLease(token, Date.now()).catch(() => {}); }, 15_000);
    try { await cycle(token, scheduled); }
    finally {
      clearInterval(renewal);
      await store.releaseLease(token).catch(() => {});
    }
  }

  async function wake(visibility) {
    const scheduled = scheduledWakeEvents.get(visibility);
    if (scheduled) { interaction(scheduled.wake); }
    if (blocked || signal.aborted) { return; }
    if (running) { rerun = true; return; }
    running = true;
    try {
      let scheduledCycle = scheduled;
      do {
        rerun = false;
        if (navigator.locks) {
          await navigator.locks.request(storeName + '/' + scope, { signal }, () => cycle(null, scheduledCycle));
        } else { await own(scheduledCycle); }
        scheduledCycle = undefined;
      } while (rerun && !signal.aborted);
    } catch (error) {
      if (signal.aborted) { return; }
      if (error.status === httpStatus.unauthorized) { blocked = true; onExpired?.(); return; }
      if (error.status === httpStatus.notFound && shareId) {
        blocked = true;
        await store.purge();
        view = emptyView;
        activeStatus = { kind: 'revoked', message: 'You no longer have access to this list.' };
        publish();
        onRevoked?.();
        return;
      }
      if (error.code === 'page_expired') { timeout(1000); }
      activeStatus = temporary(error)
        ? { kind: 'offline', message: 'Couldn’t sync. Saved edits will be sent when you reconnect.' }
        : { kind: 'error', message: 'Couldn’t sync this workspace. Try again.' };
      activeStatus.requestId = error.requestId;
      publish();
    } finally { running = false; }
  }

  if (channel) { channel.onmessage = () => { void reload().then(wake).catch(() => {}); }; }
  signal.addEventListener('abort', () => {
    clearTimeout(timer);
    channel?.close();
    db.close();
  }, { once: true });

  return {
    wake,
    async enqueue(hint, before, after) {
      signal.throwIfAborted();
      if (blocked) { throw new Error('Sync is paused'); }
      const action = buildAction(hint, before, after, view);
      if (!action) { return null; }
      const sequence = await store.enqueue(action);
      if (sequence == null) { return null; }
      await changed();
      timeout(editDelay);
      return { ...action, sequence };
    },
    async resolve(choice, action = view.actions.find(item => item.problem)) {
      if (!action) { return; }
      let replacement;
      if (choice === 'device') {
        const edit = action.changes[0];
        const remote = view.entities.find(row => row.kind === edit.kind && row.id === edit.id);
        if (!remote || !action.remote || action.problem !== 'field_conflict') { return; }
        replacement = { ...action, id: mutationId(), problem: null, frozen: null, rebases: 0,
          changes: [{ ...edit, original: action.remote }] };
      }

      // Another tab may have resolved the conflict while the dialog was open.
      const applied = await store.resolve(action, replacement);
      const source = action.operation.transferSource;
      if (applied && source && transfers?.pendingTransfer()?.id === source) {
        transfers.forgetTransfer();
      }
      await changed();
      await wake();
    },
    resume() {
      if (activeStatus.kind !== 'revoked') { blocked = false; }
      return wake();
    },
    async hasPending() {
      return !!transfers?.pendingTransfer() || await hasAccountEdits(db, account);
    },
    async discardPending() {
      blocked = true;
      clearTimeout(timer);
      await discardAccountEdits(db, account);
      transfers?.forgetTransfer();
      await changed();
    },
    async undo(action) {
      await reload();
      const queued = view.actions.find(item => item.sequence === action.sequence);
      if (queued && !queued.frozen) {
        if (view.actions.slice(view.actions.indexOf(queued) + 1).some(item =>
          identities(item).some(id => identities(queued).includes(id)))) { throw new Error('A later edit depends on this change'); }
        await store.cancelUnsent(action.sequence);
        await changed();
        return;
      }
      if (queued && action.operation.type === 'patch') {
        const visible = project(ordered(view.entities), view.actions);
        const item = action.changes[0];
        const collection = item.kind + 's';
        const prior = Object.fromEntries(Object.keys(item.patch).map(key => [key, item.original[key] ?? null]));
        const inverse = { ...visible, [collection]: visible[collection].map(record => record.id === item.id
          ? { ...record, ...prior } : record) };
        return this.enqueue({ type: 'edit', kind: item.kind, id: item.id }, visible, inverse);
      }
      if (queued) { throw new Error('This change is still syncing. Try Undo again when it finishes.'); }
      const confirmed = ordered(view.entities);
      const { kind, id, original, desired, afterId } = action.changes[0];
      for (const item of action.changes) {
        const latest = view.entities.find(row => row.kind === item.kind && row.id === item.id);
        const fields = action.operation.type === 'patch' ? item.patch : item.desired;
        if (fields && (!latest || Object.keys(fields).some(field =>
          !sameValue(latest.value[field] ?? null, item.desired[field] ?? null)))) {
          throw new Error('This item changed since the edit.');
        }
      }
      if (action.operation.type === 'completeRecurring') {
        const next = { ...confirmed, tasks: confirmed.tasks.filter(item => item.id !== action.operation.successorId)
          .map(item => item.id === id ? original : item) };
        return this.enqueue({ type: 'completion', kind, id }, confirmed, next);
      }
      if (action.changes.length === 1 && original && desired) {
        const prior = Object.fromEntries(Object.keys(action.changes[0].patch ?? {}).map(key => [key, original[key] ?? null]));
        const next = { ...confirmed, [kind + 's']: confirmed[kind + 's'].map(item => item.id === id ? { ...item, ...prior } : item) };
        return this.enqueue({ type: 'edit', kind, id }, confirmed, next);
      }
      if (action.changes.length === 1 && !original && kind === 'task') {
        const next = { ...confirmed, tasks: confirmed.tasks.filter(item => item.id !== id) };
        return this.enqueue({ type: 'edit', kind, id }, confirmed, next);
      }
      const inverse = { ...action, id: mutationId(), operation: { type: 'restoreSelection' },
        generation: view.baseline.generation, changes: action.changes.map(item => {
          const row = view.entities.find(row => row.kind === item.kind && row.id === item.id);
          const tombstone = view.metadata.find(entry => entry.kind === 'tombstone' && entry.entity === item.kind && entry.id === item.id);
          if (!item.original || (!row && !tombstone)) { throw new Error('This item can no longer be restored.'); }
          return { kind: item.kind, id: item.id, original: item.desired, desired: item.original,
            afterId: item.afterId ?? afterId, deletedVersion: row ? undefined : tombstone.version,
            expectedVersion: row?.version };
        }) };
      await store.enqueue(inverse);
      await changed();
      timeout(editDelay);
    },
  };
}
