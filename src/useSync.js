import { useCallback, useEffect, useRef, useState } from 'react';
import { syncWorkspace } from './sync';

const keyStorage = 'youdo.sync-access-key';

function makeConnection(key) {
  if (!key || !/^[a-f0-9]{64}$/i.test(key)) return null;
  return { key, controller: new AbortController(), running: false, queued: null };
}

function savedConnection() {
  try {
    return makeConnection(sessionStorage.getItem(keyStorage));
  } catch {
    return null;
  }
}

export function useSync(workspace) {
  const [connection, setConnection] = useState(savedConnection);
  const active = useRef(connection);
  const [status, setStatus] = useState({ kind: connection ? 'checking' : 'local' });

  const changeConnection = useCallback((next, nextStatus) => {
    active.current?.controller.abort();
    active.current = next;
    try {
      if (next) sessionStorage.setItem(keyStorage, next.key);
      else sessionStorage.removeItem(keyStorage);
    } catch {
      // Sync still works for the current page when browser storage is restricted.
    }
    setConnection(next);
    setStatus(nextStatus);
  }, []);

  const run = useCallback(async (resolution) => {
    const current = active.current;
    if (!current) return;
    if (current.running) {
      if (resolution || !current.queued) current.queued = { resolution };
      return;
    }
    current.running = true;
    let pending = { resolution };
    do {
      current.queued = null;
      const next = await syncWorkspace({ key: current.key, signal: current.controller.signal }, pending.resolution);
      if (current !== active.current) break;
      if (['unauthorized', 'unavailable'].includes(next.kind)) {
        changeConnection(null, next);
        break;
      }
      // A concurrent writer may win the revision check. The next poll retries.
      setStatus(next.kind === 'retry' ? { kind: 'checking' } : next);
      pending = current.queued;
    } while (pending);
    current.running = false;
  }, [changeConnection]);

  useEffect(() => {
    if (!connection) return;
    const trigger = () => { void run(); };
    trigger();
    const poll = window.setInterval(trigger, 10_000);
    window.addEventListener('online', trigger);
    window.addEventListener('focus', trigger);
    return () => {
      window.clearInterval(poll);
      window.removeEventListener('online', trigger);
      window.removeEventListener('focus', trigger);
    };
  }, [connection, run]);

  useEffect(() => {
    if (!connection) return;
    const timer = window.setTimeout(() => { void run(); }, 450);
    return () => window.clearTimeout(timer);
  }, [workspace, connection, run]);

  return {
    status,
    connected: Boolean(connection),
    connect: key => {
      const next = makeConnection(key.trim());
      if (next) changeConnection(next, { kind: 'checking' });
    },
    disconnect: () => changeConnection(null, { kind: 'local' }),
    retry: run,
    resolve: choice => run({ revision: status.revision, choice }),
  };
}
