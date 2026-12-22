import { appPath } from '../app-path.js';

const connections = new Map();
const firstRetry = 1000;
const maxRetry = 60_000;
const handshakeLimit = 8000;
const pollLimit = 32_000;
const fallbackInterval = 10_000;
const safetyInterval = 60_000;
const changed = 200;
const idle = 204;

function connect(account, listeners) {
  let socket;
  let timer;
  let poll;
  let delay = firstRetry;
  let stopped = false;
  let safetyTimer;
  let currentInterval;

  function schedule(interval) {
    if (interval === currentInterval) { return; }
    currentInterval = interval;
    clearInterval(safetyTimer);
    safetyTimer = setInterval(() => {
      for (const reconcile of listeners.values()) { reconcile(); }
    }, interval);
  }

  function wake() {
    for (const listener of listeners.keys()) { listener(); }
  }

  // Keep polling while a replacement socket connects. A ready message covers any gap.
  async function wait(controller) {
    const { signal } = controller;
    while (!signal.aborted) {
      try {
        const response = await fetch(appPath('/api/v2/wait'), {
          headers: { 'X-YouDo-Account': account },
          signal: AbortSignal.any([signal, AbortSignal.timeout(pollLimit)]),
          cache: 'no-store',
          redirect: 'error',
        });
        if (signal.aborted) { return; }
        if (response.status === idle) { continue; }
        if (response.status !== changed || (await response.text()) !== '') { break; }
        if (signal.aborted) { return; }
        wake();
      } catch { break; }
    }
    if (!signal.aborted) { poll = null; }
  }

  function retry() {
    if (stopped) { return; }
    clearTimeout(timer);
    schedule(fallbackInterval);
    if (!poll) {
      poll = new AbortController();
      void wait(poll);
    }
    timer = setTimeout(open, delay * (1 + Math.random() / 2));
    delay = Math.min(maxRetry, delay * 2);
  }

  function open() {
    try {
      const url = new URL(appPath('/api/v2/live'), location.href);
      url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
      socket = new WebSocket(url, 'youdo.' + account);
    } catch {
      retry();
      return;
    }
    timer = setTimeout(() => socket.close(), handshakeLimit);
    socket.onclose = retry;
    socket.onmessage = () => {
      schedule(safetyInterval);
      clearTimeout(timer);
      poll?.abort();
      poll = null;
      delay = firstRetry;
      wake();
    };
  }

  schedule(fallbackInterval);
  open();
  return () => {
    stopped = true;
    clearInterval(safetyTimer);
    clearTimeout(timer);
    poll?.abort();
    socket?.close();
  };
}

// The personal workspace and any open share use the same authenticated connection.
export function watchAccount(account, wake, reconcile = wake) {
  let entry = connections.get(account);
  if (!entry) {
    const listeners = new Map();
    entry = { listeners, close: connect(account, listeners) };
    connections.set(account, entry);
  }
  entry.listeners.set(wake, reconcile);
  return () => {
    entry.listeners.delete(wake);
    if (!entry.listeners.size) {
      entry.close();
      connections.delete(account);
    }
  };
}
