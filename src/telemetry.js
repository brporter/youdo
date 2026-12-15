import { appPath } from './app-path.js';

export const browserOp = Object.freeze({
  SESSION: 'session', LOGOUT: 'logout', CLAIM: 'claim',
  WORKSPACE_READ: 'workspace_read', WORKSPACE_WRITE: 'workspace_write',
  SHARES: 'shares', SHARE_CATALOG: 'share_catalog',
  SYNC_READ: 'sync_read', SYNC_WRITE: 'sync_write', SYNC_UPLOAD: 'sync_upload',
});

const operations = new Set(Object.values(browserOp));
const reportPath = appPath('/api/telemetry/browser');
const flushAt = 100;
const rowLimit = 1000;
const batchLimit = 2000;
const sampleLimit = 64;
const maxMillis = 0xffffffff;
const offlineLimit = 60_000;
let active;

function inScope(input) {
  try {
    const url = new URL(input?.url ?? input, location.href);
    return url.origin === location.origin && url.pathname !== reportPath &&
      (url.pathname.startsWith(appPath('/api/')) || url.pathname.startsWith(appPath('/auth/')));
  } catch {
    return false;
  }
}

function responseOutcome(status) {
  if (status >= 200 && status < 300) { return 'ok'; }
  if (status >= 300 && status < 400) { return 'redirect'; }
  if (status >= 400 && status < 500) { return 'client_error'; }
  if (status >= 500 && status < 600) { return 'server_error'; }
  return 'other';
}

function failureOutcome(error, signal) {
  const name = signal?.reason?.name ?? error?.name;
  if (name === 'TimeoutError') { return 'timeout'; }
  if (signal?.aborted || name === 'AbortError') { return 'aborted'; }
  return 'network';
}

export function siteFetch(operation, input, init) {
  const reporter = active;
  if (!reporter || !operations.has(operation) || !inScope(input)) { return fetch(input, init); }
  count(reporter, operation, 'started');
  const failed = error => {
    count(reporter, operation, failureOutcome(error, init?.signal ?? input?.signal));
    throw error;
  };
  try {
    return fetch(input, init).then(response => {
      count(reporter, operation, responseOutcome(response.status));
      return response;
    }, failed);
  } catch (error) {
    return failed(error);
  }
}

// Compact, bounded samples share the existing opt-in and offline expiry.
export function interaction(event, millis = 0) {
  if (!active?.enabled || !Number.isFinite(millis) || active.samples.length >= sampleLimit) { return; }
  active.samples.push([event, Math.min(maxMillis, Math.max(0, Math.round(millis)))]);
  active.total++;
  if (navigator.onLine === false) { holdOffline(active); }
  if (active.samples.length === sampleLimit) { flush(active); }
}

function clear(reporter) {
  reporter.samples = [];
  reporter.rows = new Map();
  reporter.total = 0;
  clearTimeout(reporter.expiry);
  reporter.expiry = undefined;
}

function count(reporter, operation, outcome) {
  if (active !== reporter || (!reporter.enabled && operation !== browserOp.SESSION)) { return; }
  const key = operation + '/' + outcome;
  const previous = reporter.rows.get(key)?.count ?? 0;
  if (reporter.total >= batchLimit || previous >= rowLimit) { return; }
  reporter.rows.set(key, { operation, outcome, count: previous + 1 });
  reporter.total++;
  if (navigator.onLine === false) { holdOffline(reporter); }
  if (reporter.total >= flushAt) { flush(reporter); }
}

function holdOffline(reporter) {
  if (reporter.total && reporter.expiry === undefined) {
    reporter.expiry = setTimeout(() => clear(reporter), offlineLimit);
  }
}

function flush(reporter, keepalive = false) {
  if (!reporter.enabled || !reporter.total || reporter.inFlight || (keepalive && reporter.finalSent)) { return; }
  if (navigator.onLine === false) { holdOffline(reporter); return; }
  if (keepalive) { reporter.finalSent = true; }
  const body = JSON.stringify({ version: 1, rows: [...reporter.rows.values()], samples: reporter.samples.length ? reporter.samples : undefined });
  clear(reporter);
  reporter.inFlight = true;
  // Delivery can be ambiguous. Each swapped batch is sent once.
  try {
    void fetch(reportPath, {
      method: 'POST', credentials: 'omit', redirect: 'error', keepalive,
      headers: { 'Content-Type': 'application/json' }, body, signal: AbortSignal.timeout(4000),
    }).catch(() => {}).finally(() => {
      reporter.inFlight = false;
      if (active === reporter && reporter.hidden) { flush(reporter, true); }
    });
  } catch {
    reporter.inFlight = false;
  }
}

export function startBrowserReports() {
  const reporter = { samples: [], rows: new Map(), total: 0, enabled: false, inFlight: false };
  active = reporter;
  const hide = () => { reporter.hidden = true; flush(reporter, true); };
  const visibility = () => {
    if (document.visibilityState === 'hidden') { hide(); }
    else { reporter.hidden = false; reporter.finalSent = false; }
  };
  const online = () => flush(reporter);
  const offline = () => holdOffline(reporter);
  let timer;
  function stop() {
    if (active === reporter) { active = undefined; }
    reporter.enabled = false;
    clear(reporter);
    clearInterval(timer);
    document.removeEventListener('visibilitychange', visibility);
    window.removeEventListener('pagehide', hide);
    window.removeEventListener('online', online);
    window.removeEventListener('offline', offline);
  }
  return {
    decide(enabled) {
      if (active !== reporter) { return; }
      if (enabled !== true) { stop(); return; }
      reporter.enabled = true;
      timer = setInterval(() => flush(reporter), 15_000 + Math.floor(Math.random() * 1000));
      document.addEventListener('visibilitychange', visibility);
      window.addEventListener('pagehide', hide);
      window.addEventListener('online', online);
      window.addEventListener('offline', offline);
    },
    stop,
  };
}

export function requestId(response) {
  const id = response.headers?.get('X-Request-ID');
  return /^[0-9a-f]{32}$/.test(id ?? '') && id !== '0'.repeat(32) ? id : undefined;
}

export function serverError(response, message) {
  return Object.assign(new Error(message), { status: response.status, requestId: requestId(response) });
}

const removals = { task: 'delete', list: 'remove', group: 'remove' };

export function legacyHint(before, after, equal) {
  if (!active?.enabled || !before) { return {}; }
  let change;
  try {
    for (const [collection, kind] of [['tasks', 'task'], ['lists', 'list'], ['groups', 'group']]) {
      if (!(collection in before) && !(collection in after)) { continue; }
      const old = new Map(before[collection].map(record => [record.id, record]));
      const next = new Map(after[collection].map(record => [record.id, record]));
      const common = [...old.keys()].filter(id => next.has(id));
      if (!equal(common, [...next.keys()].filter(id => old.has(id)))) { return {}; }
      for (const [id, record] of next) {
        const action = !old.has(id) ? 'create' : equal(record, old.get(id)) ? null : 'update';
        if (!action) { continue; }
        if (change) { change = 'batch_write'; break; }
        change = kind + '_' + action;
      }
      if (change === 'batch_write') { continue; }
      for (const id of old.keys()) {
        if (next.has(id)) { continue; }
        if (change) { change = 'batch_write'; break; }
        change = kind + '_' + removals[kind];
      }
    }
  } catch {
    return {};
  }
  return change ? { 'X-YouDo-Operation': change } : {};
}
