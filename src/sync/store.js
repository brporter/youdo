import { httpStatus } from '../http.js';
import { appStorageKey } from '../app-path.js';

export const storeName = appStorageKey('youdo.sync-v2');
const stores = ['scopes', 'entities', 'metadata', 'actions', 'staging'];

function result(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

export async function openStore() {
  const request = indexedDB.open(storeName, 1);
  request.onupgradeneeded = () => {
    const db = request.result;
    db.createObjectStore('scopes');
    for (const name of ['entities', 'metadata', 'staging']) db.createObjectStore(name);
    const actions = db.createObjectStore('actions', { autoIncrement: true });
    actions.createIndex('scope', 'scope');
  };
  return result(request);
}

function range(scope) {
  return IDBKeyRange.bound([scope], [scope, []]);
}

export function metadataKey(item) {
  if (item.kind === 'order') { return ['order', item.collection, item.scopeId, item.section]; }
  if (item.kind === 'content') { return ['content', item.listId]; }
  if (item.kind === 'tombstone') { return ['tombstone', item.entity, item.id]; }
  return ['listInfo'];
}

export async function transact(db, names, mode, run) {
  const transaction = db.transaction(names, mode, mode === 'readwrite' ? { durability: 'strict' } : undefined);
  const finished = new Promise((resolve, reject) => {
    transaction.oncomplete = resolve;
    transaction.onabort = () => reject(transaction.error ?? new Error('Sync storage transaction stopped'));
  });
  finished.catch(() => {});
  try {
    const value = await run(Object.fromEntries(names.map(name => [name, transaction.objectStore(name)])));
    await finished;
    return value;
  } catch (error) {
    try { transaction.abort(); } catch { /* The transaction has already stopped. */ }
    await finished.catch(() => {});
    throw error;
  }
}

export function scopeFor(account, shareId) {
  return shareId ? account + '/share/' + shareId : account + '/personal';
}

export async function pruneShares(account, available, grants) {
  if (!globalThis.indexedDB) { return; }
  const db = await openStore();
  try {
    const prefix = account + '/share/';
    const scopes = await transact(db, ['scopes'], 'readonly', tables => result(tables.scopes.getAllKeys()));
    const known = new Set([...scopes, ...grants.map(id => scopeFor(account, id))]);
    const missing = [...known].filter(scope => scope.startsWith(prefix) && !available.has(scope.slice(prefix.length)));
    await Promise.all(missing.map(scope => storeFor(db, scope).purge()));
  } finally {
    db.close();
  }
}

// A discarded delivery must be eligible for a new claim on the next wake.
function discard(tables, action, key) {
  const when = action.operation.reminderClaim;
  if (when != null && !action.receipt) {
    tables.metadata.delete([action.scope, 'reminderClaim', action.changes[0].id, when]);
  }
  tables.actions.delete(key);
}

function accountRange(account) {
  return IDBKeyRange.bound(account + '/', account + '0', false, true);
}

export function hasAccountEdits(db, account) {
  return transact(db, ['actions'], 'readonly', async tables =>
    await result(tables.actions.index('scope').count(accountRange(account))) > 0);
}

// Apply the decision across all lists in one transaction, including closed shares.
export function discardAccountEdits(db, account) {
  return transact(db, ['actions', 'metadata', 'scopes'], 'readwrite', async tables => {
    const range = accountRange(account);
    const index = tables.actions.index('scope');
    const actions = await result(index.getAll(range));
    const keys = await result(index.getAllKeys(range));
    actions.forEach((action, i) => discard(tables, action, keys[i]));
    for (const scope of new Set(actions.map(action => action.scope))) {
      const stored = await result(tables.scopes.get(scope));
      tables.scopes.put({ ...stored, commit: stored.commit + 1 }, scope);
    }
  });
}

export function storeFor(db, scope) {
  async function change(names, fence, write) {
    return transact(db, ['scopes', ...names], 'readwrite', async tables => {
      const baseline = await result(tables.scopes.get(scope)) ?? { commit: 0 };
      if (baseline.revoked) { throw Object.assign(new Error('Access removed'), { status: httpStatus.notFound }); }
      if (fence && baseline.lease?.token !== fence) { throw new Error('Sync lease changed'); }
      const value = await write(tables, baseline);
      tables.scopes.put({ ...baseline, commit: baseline.commit + 1 }, scope);
      return value;
    });
  }

  return {
    async load(previous) {
      return transact(db, ['scopes', 'entities', 'metadata', 'actions'], 'readonly', async tables => {
        const baseline = await result(tables.scopes.get(scope));
        const prior = previous?.scope === scope ? previous.baseline : null;
        if (prior && baseline?.commit === prior.commit) { return null; }

        // Local writes change the queue without changing the installed rows.
        const reuse = prior?.cursor && baseline?.cursor === prior.cursor &&
          baseline.generation === prior.generation && baseline.through === prior.through;
        const [entities, metadata, actions, sequence] = await Promise.all([
          reuse ? previous.entities : result(tables.entities.getAll(range(scope))),
          result(tables.metadata.getAll(range(scope))), result(tables.actions.index('scope').getAll(scope)),
          result(tables.actions.index('scope').getAllKeys(scope)),
        ]);
        return { scope, baseline, entities, metadata: metadata.filter(item => item.kind !== 'reminderClaim'), actions: actions.map((action, index) => ({ ...action, sequence: sequence[index] }))
          .sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0) || a.sequence - b.sequence) };
      });
    },
    enqueue(action) {
      return change(['actions', 'metadata'], null, async tables => {
        const when = action.operation.reminderClaim;
        if (when != null) {
          const key = [scope, 'reminderClaim', action.changes[0].id, when];
          if (await result(tables.metadata.getKey(key))) { return null; }
          tables.metadata.put({ kind: 'reminderClaim' }, key);
        }
        return result(tables.actions.add({ ...action, scope }));
      });
    },
    resolve(reviewed, replacement) {
      return change(['actions', 'metadata'], null, async tables => {
        const current = await result(tables.actions.get(reviewed.sequence));
        if (current?.scope !== scope || current.id !== reviewed.id || current.problem !== reviewed.problem) {
          return false;
        }
        if (replacement) {
          tables.actions.put({ ...replacement, scope }, reviewed.sequence);
        } else {
          discard(tables, current, reviewed.sequence);
        }
        return true;
      });
    },
    update(action, fence) {
      return change(['actions'], fence, async tables => {
        const previous = await result(tables.actions.get(action.sequence));
        if (!previous || previous.scope !== scope) { throw new Error('Pending edit changed'); }
        tables.actions.put({ ...action, scope }, action.sequence);
      });
    },
    cancelUnsent(sequence) {
      return change(['actions', 'metadata'], null, async tables => {
        const previous = await result(tables.actions.get(sequence));
        if (!previous || previous.scope !== scope || previous.frozen) { throw new Error('This edit is already syncing.'); }
        discard(tables, previous, sequence);
      });
    },
    discard(sequence, fence) {
      return change(['actions', 'metadata'], fence, async tables => {
        const previous = await result(tables.actions.get(sequence));
        if (previous?.scope === scope) { discard(tables, previous, sequence); }
      });
    },
    startTraversal(fence) {
      return change(['staging'], fence, tables => { tables.staging.delete(range(scope)); });
    },
    stage(page, fence) {
      return change(['staging'], fence, tables => { tables.staging.put(page, [scope, page.pageIndex]); });
    },
    install(page, { fence, afterInstall, validate }) {
      return change(['staging', 'entities', 'metadata', 'actions'], fence, async (tables, baseline) => {
        const count = await result(tables.staging.count(range(scope)));
        if (count !== page.pageIndex + 1) { throw new Error('Incomplete staged sync read'); }
        if (page.mode === 'snapshot') {
          tables.entities.delete(range(scope));
          tables.metadata.delete(range(scope));
        }
        // Keep just one page in memory and commit the entire traversal atomically.
        for (let index = 0; index < count; index++) {
          const slice = await result(tables.staging.get([scope, index]));
          if (slice?.readId !== page.readId || (index === page.pageIndex && slice.cursor !== page.cursor)) {
            throw new Error('Incomplete staged sync read');
          }
          for (const row of slice.changes) {
            const key = [scope, row.kind, row.id];
            if (row.deleted) {
              tables.entities.delete(key);
              tables.metadata.put({ kind: 'tombstone', entity: row.kind, id: row.id, version: row.version },
                [scope, 'tombstone', row.kind, row.id]);
              if (row.kind === 'list') {
                tables.metadata.delete([scope, 'content', row.id]);
                for (const section of ['open', 'done']) tables.metadata.delete([scope, 'order', 'tasks', row.id, section]);
              }
              if (row.kind === 'group') { tables.metadata.delete([scope, 'order', 'lists', row.id, 'all']); }
            } else {
              tables.entities.put(row, key);
              tables.metadata.delete([scope, 'tombstone', row.kind, row.id]);
            }
          }
          for (const item of slice.metadata) tables.metadata.put(item, [scope, ...metadataKey(item)]);
        }
        if (validate) { await validate(await result(tables.entities.getAll(range(scope)))); }
        const actions = await result(tables.actions.index('scope').getAll(scope));
        const keys = await result(tables.actions.index('scope').getAllKeys(scope));
        actions.forEach((action, index) => {
          if (action.generation && action.generation !== page.generation) {
            tables.actions.put({ ...action, problem: 'generation_changed' }, keys[index]);
          } else if (action.receipt && BigInt(action.receipt.committedThrough) <= BigInt(page.through)) {
            afterInstall?.(action);
            tables.actions.delete(keys[index]);
          }
        });
        Object.assign(baseline, { cursor: page.cursor, generation: page.generation, through: page.through });
        tables.staging.delete(range(scope));
      });
    },
    discardPending() {
      return change(['actions', 'metadata'], null, async tables => {
        const actions = tables.actions.index('scope');
        const keys = await result(actions.getAllKeys(scope));
        const pending = await result(actions.getAll(scope));
        pending.forEach((action, index) => discard(tables, action, keys[index]));
      });
    },
    claimLease(token, now) {
      return change([], null, (_, baseline) => {
        if (baseline.lease && baseline.lease.until > now && baseline.lease.token !== token) { return false; }
        const fence = (baseline.fence ?? 0) + 1;
        baseline.fence = fence;
        baseline.lease = { token, until: now + 45_000 };
        return true;
      });
    },
    renewLease(token, now) {
      return change([], token, (_, baseline) => { baseline.lease.until = now + 45_000; });
    },
    releaseLease(token) {
      return change([], token, (_, baseline) => { delete baseline.lease; });
    },
    purge() {
      return transact(db, stores, 'readwrite', async tables => {
        for (const name of ['entities', 'metadata', 'staging']) tables[name].delete(range(scope));
        const keys = await result(tables.actions.index('scope').getAllKeys(scope));
        for (const key of keys) tables.actions.delete(key);
        tables.scopes.put({ revoked: true, commit: 0 }, scope);
      });
    },
  };
}

// Revoke personal and shared replicas so stale tabs cannot write them back.
export async function purgeAccount(account) {
  const db = await openStore();
  try {
    const scopes = await transact(db, ['scopes'], 'readonly', tables => result(tables.scopes.getAllKeys()));
    const owned = scopes.filter(scope => scope.startsWith(account + '/'));
    await Promise.all(owned.map(scope => storeFor(db, scope).purge()));
  } finally {
    db.close();
  }
}
