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
  if (item.kind === 'order') return ['order', item.collection, item.scopeId, item.section];
  if (item.kind === 'content') return ['content', item.listId];
  if (item.kind === 'tombstone') return ['tombstone', item.entity, item.id];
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

export function storeFor(db, scope) {
  async function change(names, fence, write) {
    return transact(db, ['scopes', ...names], 'readwrite', async tables => {
      const baseline = await result(tables.scopes.get(scope)) ?? { commit: 0 };
      if (baseline.revoked) throw Object.assign(new Error('Access removed'), { status: 404 });
      if (fence && baseline.lease?.token !== fence) throw new Error('Sync lease changed');
      const value = await write(tables, baseline);
      tables.scopes.put({ ...baseline, commit: baseline.commit + 1 }, scope);
      return value;
    });
  }

  return {
    async load(since) {
      return transact(db, ['scopes', 'entities', 'metadata', 'actions'], 'readonly', async tables => {
        const baseline = await result(tables.scopes.get(scope));
        if (since !== undefined && baseline?.commit === since) return null;
        const [entities, metadata, actions, sequence] = await Promise.all([
          result(tables.entities.getAll(range(scope))),
          result(tables.metadata.getAll(range(scope))), result(tables.actions.index('scope').getAll(scope)),
          result(tables.actions.index('scope').getAllKeys(scope)),
        ]);
        return { baseline, entities, metadata: metadata.filter(item => item.kind !== 'reminderClaim'), actions: actions.map((action, index) => ({ ...action, sequence: sequence[index] }))
          .sort((a, b) => (a.createdAt ?? 0) - (b.createdAt ?? 0) || a.sequence - b.sequence) };
      });
    },
    enqueue(action) {
      return change(['actions', 'metadata'], null, async tables => {
        const when = action.operation.reminderClaim;
        if (when != null) {
          const key = [scope, 'reminderClaim', action.changes[0].id, when];
          if (await result(tables.metadata.getKey(key))) return null;
          tables.metadata.put({ kind: 'reminderClaim' }, key);
        }
        return result(tables.actions.add({ ...action, scope }));
      });
    },
    update(action, fence) {
      return change(['actions'], fence, async tables => {
        const previous = await result(tables.actions.get(action.sequence));
        if (!previous || previous.scope !== scope) throw new Error('Pending edit changed');
        tables.actions.put({ ...action, scope }, action.sequence);
      });
    },
    cancelUnsent(sequence) {
      return change(['actions'], null, async tables => {
        const previous = await result(tables.actions.get(sequence));
        if (!previous || previous.scope !== scope || previous.frozen) throw new Error('This edit is already syncing.');
        tables.actions.delete(sequence);
      });
    },
    discard(sequence, fence) {
      return change(['actions'], fence, async tables => {
        const previous = await result(tables.actions.get(sequence));
        if (previous?.scope === scope) tables.actions.delete(sequence);
      });
    },
    startTraversal(fence) {
      return change(['staging'], fence, tables => { tables.staging.delete(range(scope)); });
    },
    stage(page, fence) {
      return change(['staging'], fence, tables => { tables.staging.put(page, [scope, page.pageIndex]); });
    },
    install(page, { migrate, fence, afterInstall, validate }) {
      return change(['staging', 'entities', 'metadata', 'actions'], fence, async (tables, baseline) => {
        const pages = await result(tables.staging.getAll(range(scope)));
        if (pages.length !== page.pageIndex + 1 || pages.at(-1)?.cursor !== page.cursor) throw new Error('Incomplete staged sync read');
        if (page.mode === 'snapshot') {
          tables.entities.delete(range(scope));
          tables.metadata.delete(range(scope));
        }
        for (const slice of pages) {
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
              if (row.kind === 'group') tables.metadata.delete([scope, 'order', 'lists', row.id, 'all']);
            } else {
              tables.entities.put(row, key);
              tables.metadata.delete([scope, 'tombstone', row.kind, row.id]);
            }
          }
          for (const item of slice.metadata) tables.metadata.put(item, [scope, ...metadataKey(item)]);
        }
        if (validate) await validate(await result(tables.entities.getAll(range(scope))));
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
        if (!baseline.cursor && migrate) {
          for (const action of migrate) tables.actions.add({ ...action, scope, createdAt: 0 });
        }
        Object.assign(baseline, { cursor: page.cursor, generation: page.generation, through: page.through });
        tables.staging.delete(range(scope));
      });
    },
    claimId(proposed) {
      return change([], null, (_, baseline) => {
        baseline.claimId ??= proposed;
        return baseline.claimId;
      });
    },
    finishClaim(id) {
      return change([], null, (_, baseline) => {
        if (baseline.claimId === id) delete baseline.claimId;
      });
    },
    discardPending() {
      return change(['actions'], null, async tables => {
        const keys = await result(tables.actions.index('scope').getAllKeys(scope));
        for (const key of keys) tables.actions.delete(key);
      });
    },
    claimLease(token, now) {
      return change([], null, (_, baseline) => {
        if (baseline.lease && baseline.lease.until > now && baseline.lease.token !== token) return false;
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
