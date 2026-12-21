import { watchAccount } from './sync/live.js';
import { useCallback, useEffect, useRef, useState } from 'react';
import { syncWorkspace } from './sync';

export function useSync(workspace, storage, session) {
  const [status, setStatus] = useState({ kind: session.account ? 'checking' : 'local' });
  const [importNotice, setImportNotice] = useState('');
  const active = useRef(null);
  const { onExpired } = session;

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
      const next = await syncWorkspace(current, pending.resolution);
      if (current !== active.current) break;
      if (next.kind === 'unauthorized') {
        onExpired();
        break;
      }
      if (next.imported) {
        setImportNotice(next.imported.copied
          ? 'Your lists and tasks were added to your account. Conflicting versions were kept as copies.'
          : 'Your lists and tasks from this browser were added to your account.');
      }
      // A concurrent writer may win the revision check. The next poll retries.
      setStatus(next.kind === 'retry' ? { kind: 'checking' } : next);
      pending = current.queued;
    } while (pending);
    current.running = false;
  }, [onExpired]);

  useEffect(() => {
    if (!session.account || session.itemSync) return;
    const controller = new AbortController();
    active.current = { storage, accountId: session.account.id, signal: controller.signal, running: false, queued: null };
    const trigger = () => { void run(); };
    const unwatch = watchAccount(session.account.id, trigger);
    trigger();
    window.addEventListener('online', trigger);
    window.addEventListener('focus', trigger);
    return () => {
      unwatch();
      active.current = null;
      controller.abort();
      window.removeEventListener('online', trigger);
      window.removeEventListener('focus', trigger);
    };
  }, [session.account, session.itemSync, storage, run]);

  useEffect(() => {
    if (!session.account || session.itemSync) return;
    const timer = window.setTimeout(() => { void run(); }, 450);
    return () => window.clearTimeout(timer);
  }, [workspace, session.account, session.itemSync, run]);

  return { status, importNotice, dismissImportNotice: () => setImportNotice(''), retry: run, resolve: choice => run({ revision: status.revision, choice }) };
}
