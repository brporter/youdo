import { interaction } from '../telemetry.js';
import { emptyWorkspace } from '../tasks.js';
import { validateWorkspace } from '../validation.js';
import { mergeGuestWorkspace, sameValue } from '../sync.js';
import { buildAction, freezeAction, migrateLegacy, mutationId } from './actions.js';
import { readPage, readReceipt, SyncError, transport } from './protocol.js';
import { ordered, project } from './project.js';
import { openStore, storeFor, storeName } from './store.js';

const encoder = new TextEncoder();
const partSize = 1048576;
const emptyView = { entities: [], metadata: [], actions: [] };
const temporary = error => !error.status || error.status === 429 || error.status >= 500;
const hiddenReadDelay = 50_000;
const hiddenReadJitter = 10_000;
const scheduledWakeEvents = new Map([
  ['visible', { wake: 'syncVisibleWake', read: 'syncVisibleRead', empty: 'syncVisibleEmpty' }],
  ['hidden', { wake: 'syncHiddenWake', read: 'syncHiddenRead', empty: 'syncHiddenEmpty' }],
]);

async function hash(bytes) {
  return new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
    .reduce((text, byte) => text + byte.toString(16).padStart(2, '0'), '');
}

async function upload(request, action, saveUpload) {
  const { frozen } = action;
  const plan = frozen.upload;
  const bytes = encoder.encode(plan.payload);
  const parts = [];
  for (let index = 0; index < plan.parts.length; index++) {
    const body = bytes.subarray(index * partSize, (index + 1) * partSize);
    parts.push({ index, bytes: body.length, sha256: await hash(body) });
  }
  const source = JSON.parse(plan.payload);
  const counts = { groups: 0, lists: 0, tasks: 0 };
  if (source.records) for (const record of source.records) counts[record.kind + 's']++;
  else for (const collection of Object.keys(counts)) counts[collection] = source[collection]?.length ?? 0;
  const headers = (key, type = 'application/json') => ({
    'Idempotency-Key': key, 'X-YouDo-Generation': action.generation, 'Content-Type': type,
  });
  const commit = async id => (await request('/uploads/' + id + '/commit',
    { method: 'POST', headers: headers(plan.commit), body: '{}' })).value;
  // Check a known upload's final receipt before replaying staging writes which may have been removed.
  if (frozen.uploadId) {
    try { return await commit(frozen.uploadId); }
    catch (error) {
      if (error.status !== 409 || error.code !== 'structural_conflict') throw error;
    }
  }
  const start = await request('/uploads', { method: 'POST', headers: headers(plan.start),
    body: JSON.stringify({ operation: plan.operation, transferId: plan.transferId,
      expectedHead: frozen.through, bytes: bytes.length, parts, counts }) });
  const id = start.value.uploadId;
  if (typeof id !== 'string' || !/^[0-9a-f-]{36}$/i.test(id)) throw new Error('Invalid upload ID');
  for (const part of parts) {
    const content = bytes.subarray(part.index * partSize, part.index * partSize + part.bytes);
    await request('/uploads/' + id + '/parts/' + part.index, {
      method: 'PUT', headers: headers(plan.parts[part.index], 'application/octet-stream'), body: content,
    });
  }
  await saveUpload(id);
  return commit(id);
}

export async function createRunner({ account, shareId, legacy, signal, onChange, onExpired, onRevoked, backoffHiddenReads }) {
  const scope = shareId ? account + '/share/' + shareId : account + '/personal';
  const db = await openStore();
  if (signal.aborted) { db.close(); throw signal.reason; }
  const store = storeFor(db, scope);
  const request = transport(account, shareId, signal);
  const channel = typeof BroadcastChannel === 'function' ? new BroadcastChannel(storeName + '/' + scope) : null;
  let view = emptyView;
  let lastPublished;
  let lastData;
  let old;
  let running = false;
  let rerun = false;
  let blocked = false;
  let readAgainAt = 0;
  let timer;
  let activeStatus = { kind: 'checking' };
  const rejected = new Map();

  const publish = () => {
    if (signal.aborted) return;
    if (lastPublished !== view) {
      const confirmed = view.baseline?.cursor ? ordered(view.entities) : old?.workspace ?? emptyWorkspace();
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
    const changed = await store.load(view.baseline?.commit);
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
    if (!view.baseline?.cursor) old = legacy?.read();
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

  async function pull(fence, hydrate = false, incorporate = false, scheduled) {
    const previous = view.baseline?.cursor;
    const installed = [];
    const initialEntities = !previous && old ? [] : null;
    const initialMetadata = initialEntities ? [] : null;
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
      let endpoint = !hydrate && previous ? '/changes?cursor=' + encodeURIComponent(previous) : '/snapshot';
      let prior = null;
      const initial = await read(endpoint);
      page = readPage(initial.value, shareId);
      if (page.mode === 'changes' && page.generation !== view.baseline?.generation) {
        throw new SyncError(410, 'generation_changed');
      }
      if (!page.changes.length && !page.metadata.length && !page.nextPage && page.cursor === previous && page.mode === 'changes' && !incorporate && !view.actions.some(action => action.receipt)) {
        if (scheduled) interaction(scheduled.empty);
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
        initialEntities?.push(...page.changes);
        initialMetadata?.push(...page.metadata);
        prior = page;
      } while (page.nextPage);
    } catch (error) {
      if (!hydrate && ['cursor_expired', 'generation_changed'].includes(error.code)) return pull(fence, true, false, scheduled);
      throw error;
    }

    const migrated = initialEntities && migrateLegacy(old, {
      baseline: page, entities: initialEntities, metadata: initialMetadata,
    });
    signal.throwIfAborted();
    await store.install(page, {
      fence, migrate: migrated, afterInstall: action => installed.push(action),
      validate: page.mode === 'snapshot' && !shareId ? rows => validateWorkspace(ordered(rows)) : null,
    });
    for (const action of installed) {
      if (legacy && action.operation.transferSource && legacy.pendingTransfer()?.id === action.operation.transferSource) {
        legacy.forgetTransfer();
      }
    }
    await changed();
    if (page.pageIndex > 0) rerun = true;
  }

  async function queueGuestTransfer(fence) {
    const source = legacy?.pendingTransfer();
    if (!source || !view.baseline?.cursor || view.actions.some(action => action.operation.transferSource === source.id)) return;
    const confirmed = ordered(view.entities);
    const merged = mergeGuestWorkspace(confirmed, source);
    const action = buildAction({ type: 'transfer', operation: 'mergeGuest', transferSource: source.id }, confirmed, merged.workspace, view);
    if (action) await store.enqueue(action);
    else if (legacy.pendingTransfer()?.id === source.id) legacy.forgetTransfer();
    await changed();
  }

  const identities = action => action.changes.map(change => change.kind + '/' + change.id);
  function nextAction() {
    const held = new Set();
    for (const action of view.actions) {
      const ids = identities(action);
      const delay = (action.after ?? 0) - Date.now();
      if (!action.problem && !action.receipt && !ids.some(id => held.has(id))) {
        if (delay <= 0) return action;
        timeout(delay);
      }
      for (const id of ids) held.add(id);
    }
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
      if (blocked) return;
      await store.update({ ...action, receipt }, fence);
      await pull(fence, false, true);
    } catch (error) {
      signal.throwIfAborted();
      if (blocked) return;
      if ([409, 412].includes(error.status)) { interaction('conflict'); }
      if (error.status === 412 && ['patch', 'completeRecurring', 'reopenRecurring'].includes(action.operation.type) && (action.rebases ?? 0) < 2) {
        await pull(fence);
        const latest = view.actions.find(item => item.sequence === action.sequence);
        if (latest?.problem) { rejected.set(action.sequence, error.requestId); }
        else { await store.update({ ...action, id: mutationId(), frozen: null, rebases: (action.rebases ?? 0) + 1 }, fence); }
      } else if (error.code === 'upload_expired' && action.frozen?.upload && (action.rebases ?? 0) < 2) {
        await pull(fence);
        await store.update({ ...action, frozen: null, rebases: (action.rebases ?? 0) + 1 }, fence);
      } else if (error.code === 'generation_changed') {
        await pull(fence, true);
      } else if (error.status === 401 || error.code === 'page_expired') throw error;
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
    }
    await changed();
  }

  async function cycle(fence, scheduled) {
    await reload();
    const canBackOff = backoffHiddenReads && !shareId && scheduled === scheduledWakeEvents.get('hidden')
      && activeStatus.kind === 'synced' && view.baseline?.cursor && !view.actions.length
      && !legacy?.pendingTransfer();
    if (canBackOff && performance.now() < readAgainAt) return;
    readAgainAt = 0;
    const empty = await pull(fence, false, false, scheduled);
    if (canBackOff && empty) {
      readAgainAt = performance.now() + hiddenReadDelay + Math.random() * hiddenReadJitter;
    }
    await queueGuestTransfer(fence);
    for (let count = 0; count < 16 && !signal.aborted; count++) {
      const action = nextAction();
      if (!action) break;
      await send(action, fence);
      if (count === 15) rerun = true;
    }
    activeStatus = { kind: 'synced' };
    publish();
  }

  async function own(scheduled) {
    const token = mutationId();
    if (!await store.claimLease(token, Date.now())) return;
    const renewal = setInterval(() => { void store.renewLease(token, Date.now()).catch(() => {}); }, 15_000);
    try { await cycle(token, scheduled); }
    finally {
      clearInterval(renewal);
      await store.releaseLease(token).catch(() => {});
    }
  }

  async function wake(visibility) {
    const scheduled = scheduledWakeEvents.get(visibility);
    if (scheduled) interaction(scheduled.wake);
    if (blocked || signal.aborted) return;
    if (running) { rerun = true; return; }
    running = true;
    try {
      let scheduledCycle = scheduled;
      do {
        rerun = false;
        if (navigator.locks) {
          await navigator.locks.request(storeName + '/' + scope, { signal }, () => cycle(null, scheduledCycle));
        } else await own(scheduledCycle);
        scheduledCycle = undefined;
      } while (rerun && !signal.aborted);
    } catch (error) {
      if (signal.aborted) return;
      if (error.status === 401) { blocked = true; onExpired?.(); return; }
      if (error.status === 404 && shareId) {
        blocked = true;
        await store.purge();
        view = emptyView;
        activeStatus = { kind: 'revoked', message: 'You no longer have access to this list.' };
        publish();
        onRevoked?.();
        return;
      }
      if (error.code === 'page_expired') timeout(1000);
      activeStatus = temporary(error)
        ? { kind: 'offline', message: 'Couldn’t sync. Saved edits will be sent when you reconnect.' }
        : { kind: 'error', message: 'Couldn’t sync this workspace. Try again.' };
      activeStatus.requestId = error.requestId;
      publish();
    } finally { running = false; }
  }

  if (channel) channel.onmessage = () => { void reload().then(wake).catch(() => {}); };
  signal.addEventListener('abort', () => {
    clearTimeout(timer);
    channel?.close();
    db.close();
  }, { once: true });

  return {
    wake,
    async enqueue(hint, before, after) {
      signal.throwIfAborted();
      if (blocked) throw new Error('Sync is paused');
      const action = buildAction(hint, before, after, view);
      if (!action) return null;
      const sequence = await store.enqueue(action);
      if (sequence == null) return null;
      await changed();
      timeout(450);
      return { ...action, sequence };
    },
    async resolve(keep) {
      const action = view.actions.find(item => item.problem);
      if (!action) return;
      if (keep && action.operation.type === 'patch' && action.problem === 'field_conflict') {
        const remote = view.entities.find(row => row.kind === action.changes[0].kind && row.id === action.changes[0].id);
        if (!remote || !action.remote) return;
        await store.update({ ...action, id: mutationId(), problem: null, frozen: null, rebases: 0,
          changes: [{ ...action.changes[0], original: action.remote }] }, null);
      } else if (!keep) await store.discard(action.sequence, null);
      await changed();
      await wake();
    },
    resume() {
      if (activeStatus.kind !== 'revoked') blocked = false;
      return wake();
    },
    async discardPending() {
      blocked = true;
      clearTimeout(timer);
      await store.discardPending();
      await changed();
    },
    async claim(key) {
      const baseline = view.baseline;
      if (!baseline?.generation) throw new Error('Load your account before moving data.');
      const claimId = await store.claimId(mutationId());
      await wake();
      try {
        const { value } = await request('/claim', { method: 'POST', body: JSON.stringify({ key }),
          headers: { 'Content-Type': 'application/json', 'Idempotency-Key': claimId, 'X-YouDo-Generation': baseline.generation } });
        readReceipt(value, claimId);
        await wake();
        await store.finishClaim(claimId);
        return value;
      } catch (error) {
        if (error.status === 401) onExpired?.();
        const message = error.status === 403 ? 'The previous access key was rejected.'
          : error.status === 409 ? 'This workspace was already moved, or your account already has synced tasks.'
          : 'Couldn’t move this workspace. Try again with the same access key.';
        throw Object.assign(new Error(message), { requestId: error.requestId });
      }
    },
    async undo(action) {
      await reload();
      const queued = view.actions.find(item => item.sequence === action.sequence);
      if (queued && !queued.frozen) {
        if (view.actions.slice(view.actions.indexOf(queued) + 1).some(item =>
          identities(item).some(id => identities(queued).includes(id)))) throw new Error('A later edit depends on this change');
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
      if (queued) throw new Error('This change is still syncing. Try Undo again when it finishes.');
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
          if (!item.original || (!row && !tombstone)) throw new Error('This item can no longer be restored.');
          return { kind: item.kind, id: item.id, original: item.desired, desired: item.original,
            afterId: item.afterId ?? afterId, deletedVersion: row ? undefined : tombstone.version,
            expectedVersion: row?.version };
        }) };
      await store.enqueue(inverse);
      await changed();
      timeout(450);
    },
  };
}
