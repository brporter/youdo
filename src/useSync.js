import { useCallback, useEffect, useRef, useState } from 'react';
import { syncWorkspace } from './sync';

export function useSync(workspace) {
  const [status, setStatus] = useState({ kind: 'checking' });
  const running = useRef(false);
  const queued = useRef(null);
  const mounted = useRef(false);

  const run = useCallback(async (resolution) => {
    if (running.current) {
      if (resolution || !queued.current) queued.current = { resolution };
      return;
    }
    running.current = true;
    let pending = { resolution };
    do {
      queued.current = null;
      const next = await syncWorkspace(pending.resolution);
      // A concurrent writer may win the revision check. The next poll retries
      // without spinning if several devices remain active.
      if (mounted.current) setStatus(next.kind === 'retry' ? { kind: 'checking' } : next);
      pending = queued.current;
    } while (mounted.current && pending);
    running.current = false;
  }, []);

  useEffect(() => {
    mounted.current = true;
    const trigger = () => { void run(); };
    trigger();
    const poll = window.setInterval(trigger, 10_000);
    window.addEventListener('online', trigger);
    window.addEventListener('focus', trigger);
    return () => {
      mounted.current = false;
      window.clearInterval(poll);
      window.removeEventListener('online', trigger);
      window.removeEventListener('focus', trigger);
    };
  }, [run]);

  useEffect(() => {
    const timer = window.setTimeout(() => { void run(); }, 450);
    return () => window.clearTimeout(timer);
  }, [workspace, run]);

  return { status, retry: run, resolve: choice => run({ revision: status.revision, choice }) };
}
