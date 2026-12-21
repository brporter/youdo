import { watchAccount } from './live.js';
import { useEffect, useRef, useState } from 'react';
import { createRunner } from './runner.js';

const backoffHiddenReads = import.meta.env.VITE_YOUDO_HIDDEN_SYNC_BACKOFF === '1';

export function useItemSync(account, shareId, legacy, onExpired, onRevoked) {
  const ref = useRef(null);
  const [state, setState] = useState(null);
  useEffect(() => {
    if (!account) return;
    const controller = new AbortController();
    const wake = () => { void ref.current?.wake(); };
    let settled = false;
    createRunner({
      account, shareId, legacy, signal: controller.signal, onChange: setState, onExpired, onRevoked,
      backoffHiddenReads,
    }).then(runner => {
      if (!controller.signal.aborted) {
        ref.current = runner;
        settled = true;
        wake();
      }
    }).catch(() => {
      if (!controller.signal.aborted) setState({
        status: { kind: 'error', message: 'Couldn’t open your saved workspace. Export a copy before clearing browser data.' },
      });
    });
    const unwatch = watchAccount(account, wake, () => {
      void ref.current?.wake(document.hidden ? 'hidden' : 'visible');
    });
    window.addEventListener('online', wake);
    window.addEventListener('focus', wake);
    const visible = () => { if (!document.hidden) wake(); };
    document.addEventListener('visibilitychange', visible);
    const olderTab = event => {
      if (event.key === legacy?.key && settled) {
        setState(previous => ({ ...previous, status: {
          kind: 'error', message: 'An older tab saved edits. Export a copy from that tab, then reload it.',
        } }));
      }
    };
    window.addEventListener('storage', olderTab);
    return () => {
      unwatch();
      ref.current = null;
      controller.abort();
      window.removeEventListener('online', wake);
      window.removeEventListener('focus', wake);
      document.removeEventListener('visibilitychange', visible);
      window.removeEventListener('storage', olderTab);
    };
  }, [account, shareId, legacy, onExpired, onRevoked]);
  return [state, ref];
}
