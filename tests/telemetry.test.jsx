// @vitest-environment jsdom
import './dialog-environment.js';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { interaction, browserOp, legacyHint, requestId, siteFetch, startBrowserReports } from '../src/telemetry.js';
import { RequestDetails } from '../src/panels.jsx';
import { Root } from '../src/main.jsx';
import { sameValue } from '../src/sync.js';

const endpoint = '/api/telemetry/browser';
const id = 'ab0123456789abcdef0123456789abcd';
const empty = () => new Response(null, { status: 204 });
let reports;

afterEach(() => {
  reports?.stop();
  reports = undefined;
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  localStorage.clear();
  sessionStorage.clear();
  history.replaceState(null, '', '/');
});

function activate(fetcher = vi.fn(async () => empty())) {
  vi.stubGlobal('fetch', fetcher);
  reports = startBrowserReports();
  return fetcher;
}

const batches = fetcher => fetcher.mock.calls.filter(([url]) => url === endpoint);
const rows = fetcher => JSON.parse(batches(fetcher).at(-1)[1].body).rows;

test('consent includes the first session and preserves fetch inputs, responses and failures', async () => {
  vi.useFakeTimers();
  const response = empty();
  const fetcher = activate(vi.fn(() => Promise.resolve(response)));
  const options = { credentials: 'same-origin', body: 'é', method: 'PUT', keepalive: true };
  const initial = siteFetch(browserOp.SESSION, '/api/session');
  expect(fetcher).toHaveBeenCalledTimes(1);
  expect(await initial).toBe(response);
  reports.decide(true);
  await expect(siteFetch(browserOp.WORKSPACE_WRITE, '/api/workspace', options)).resolves.toBe(response);
  expect(fetcher.mock.calls.at(-1)[1]).toBe(options);
  await siteFetch(browserOp.SESSION, 'https://outside.invalid/api/session');
  await siteFetch(browserOp.SESSION, '/site.js');
  await siteFetch(browserOp.SESSION, 'http://[');
  await siteFetch('unknown', '/api/session');
  await siteFetch(browserOp.SESSION, endpoint);
  fetcher.mockClear();
  for (const [status, outcome] of [[304, 'redirect'], [401, 'client_error'], [409, 'client_error'], [503, 'server_error'], [0, 'other']]) {
    fetcher.mockResolvedValueOnce({ status });
    await siteFetch(browserOp.SHARES, '/api/shares');
    expect(outcome).toBeTruthy();
  }
  const failure = new TypeError('offline');
  fetcher.mockImplementationOnce(() => { throw failure; });
  expect(() => siteFetch(browserOp.SHARES, '/api/shares')).toThrow(failure);
  for (const name of ['AbortError', 'TimeoutError']) {
    const controller = new AbortController();
    controller.abort(new DOMException('stopped', name));
    fetcher.mockRejectedValueOnce(failure);
    await expect(siteFetch(browserOp.SHARES, '/api/shares', { signal: controller.signal })).rejects.toBe(failure);
  }

  await vi.advanceTimersByTimeAsync(16_000);
  expect(batches(fetcher)).toHaveLength(1);
  expect(batches(fetcher)[0][1]).toMatchObject({ method: 'POST', credentials: 'omit', redirect: 'error', keepalive: false });
  expect(Object.fromEntries(rows(fetcher).map(row => [row.operation + '/' + row.outcome, row.count]))).toEqual({
    'session/started': 1, 'session/ok': 1, 'workspace_write/started': 1, 'workspace_write/ok': 1,
    'shares/started': 8, 'shares/redirect': 1, 'shares/client_error': 2, 'shares/server_error': 1,
    'shares/other': 1, 'shares/network': 1, 'shares/aborted': 1, 'shares/timeout': 1,
  });
  await vi.advanceTimersByTimeAsync(16_000);
  expect(batches(fetcher)).toHaveLength(1);
});

test('threshold, overlapping flushes, hidden and pagehide send each batch once', async () => {
  vi.useFakeTimers();
  const { promise, resolve } = Promise.withResolvers();
  const fetcher = activate(vi.fn(url => url === endpoint ? promise : Promise.resolve(empty())));
  reports.decide(true);
  for (let i = 0; i < 50; i++) { await siteFetch(browserOp.SYNC_WRITE, '/api/v2/tasks/t1'); }
  expect(batches(fetcher)).toHaveLength(1);
  await siteFetch(browserOp.SYNC_READ, '/api/v2/snapshot');
  const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
  document.dispatchEvent(new Event('visibilitychange'));
  window.dispatchEvent(new Event('pagehide'));
  expect(batches(fetcher)).toHaveLength(1);
  resolve(empty());
  await vi.advanceTimersByTimeAsync(0);
  expect(batches(fetcher)).toHaveLength(2);
  expect(batches(fetcher)[1][1].keepalive).toBe(true);
  expect(rows(fetcher)).toEqual([
    { operation: 'sync_read', outcome: 'started', count: 1 },
    { operation: 'sync_read', outcome: 'ok', count: 1 },
  ]);
  visibility.mockReturnValue('visible');
  document.dispatchEvent(new Event('visibilitychange'));
  window.dispatchEvent(new Event('pagehide'));
  expect(batches(fetcher)).toHaveLength(2);
});

test('offline expiry, rejected reports and cleanup leave no queued request', async () => {
  vi.useFakeTimers();
  const online = vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(false);
  const fetcher = activate(vi.fn(async url => {
    if (url === endpoint) { throw new Error('blocked'); }
    return empty();
  }));
  reports.decide(true);
  await siteFetch(browserOp.LOGOUT, '/auth/logout');
  window.dispatchEvent(new Event('offline'));
  await vi.advanceTimersByTimeAsync(60_000);
  expect(batches(fetcher)).toHaveLength(0);
  online.mockReturnValue(true);
  window.dispatchEvent(new Event('online'));
  expect(batches(fetcher)).toHaveLength(0);
  await siteFetch(browserOp.CLAIM, '/api/workspace/claim');
  await vi.advanceTimersByTimeAsync(16_000);
  expect(batches(fetcher)).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(16_000);
  expect(batches(fetcher)).toHaveLength(1);
  fetcher.mockImplementationOnce(() => { throw new Error('blocked synchronously'); });
  expect(() => siteFetch(browserOp.CLAIM, '/api/workspace/claim')).toThrow('blocked synchronously');
  fetcher.mockImplementationOnce(() => { throw new Error('blocked synchronously'); });
  window.dispatchEvent(new Event('pagehide'));
  expect(batches(fetcher)).toHaveLength(2);
  reports.stop();
  reports.decide(true);
  await vi.advanceTimersByTimeAsync(16_000);
  expect(batches(fetcher)).toHaveLength(2);
});

test('missing opt-in drops pending session data', async () => {
  const fetcher = activate();
  await siteFetch(browserOp.WORKSPACE_READ, '/api/workspace');
  await siteFetch(browserOp.SESSION, '/api/session');
  reports.decide(undefined);
  window.dispatchEvent(new Event('pagehide'));
  expect(batches(fetcher)).toHaveLength(0);
});

test('legacy hints classify edits and suppress reordered or invalid input', () => {
  activate();
  expect(legacyHint({}, {}, sameValue)).toEqual({});
  reports.decide(true);
  const tasks = Array.from({ length: 10_000 }, (_, index) => ({ id: 't' + index, title: 'Task ' + index }));
  const before = { tasks, lists: [], groups: [] };
  const updated = { ...before, tasks: [...tasks.slice(0, -1), { ...tasks.at(-1), title: 'Changed' }] };
  const start = performance.now();
  expect(legacyHint(before, updated, sameValue)).toEqual({ 'X-YouDo-Operation': 'task_update' });
  console.log('10,000-task telemetry classification', Math.round(performance.now() - start), 'ms');
  for (const [next, hint] of [
    [{ ...before, tasks: [...tasks, { id: 'new' }] }, 'task_create'],
    [{ ...before, tasks: tasks.slice(1) }, 'task_delete'],
    [{ ...before, tasks: tasks.slice(2) }, 'batch_write'],
    [{ ...updated, lists: [{ id: 'new' }] }, 'batch_write'],
    [{ ...before, lists: [{ id: 'new' }] }, 'list_create'],
  ]) { expect(legacyHint(before, next, sameValue)).toEqual({ 'X-YouDo-Operation': hint }); }
  expect(legacyHint(before, { ...before, tasks: [...tasks].reverse() }, sameValue)).toEqual({});
  expect(legacyHint(before, before, sameValue)).toEqual({});
  expect(legacyHint(null, before, sameValue)).toEqual({});
  expect(legacyHint(before, { ...before, tasks: null }, sameValue)).toEqual({});
});

test('request IDs are selectable and copyable', async () => {
  expect(requestId(new Response(null, { headers: { 'X-Request-ID': id } }))).toBe(id);
  expect(requestId(new Response(null, { headers: { 'X-Request-ID': 'bad' } }))).toBeUndefined();
  expect(requestId(new Response(null, { headers: { 'X-Request-ID': '0'.repeat(32) } }))).toBeUndefined();
  const writeText = vi.fn().mockResolvedValueOnce().mockRejectedValueOnce(new Error('blocked'));
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  render(<RequestDetails id={id} />);
  screen.getByText('Request details').parentNode.open = true;
  expect(screen.getByText(id)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Copy request ID' }));
  await screen.findByText('Copied');
  fireEvent.click(screen.getByRole('button', { name: 'Copy request ID' }));
  await screen.findByText('Copy unavailable');
  expect(writeText).toHaveBeenCalledWith(id);
});

test('dashboard landing opens the provider dialog after a remembered guest choice', async () => {
  localStorage.setItem('youdo.continue-as-guest', 'yes');
  history.replaceState(null, '', '/?adminSignIn=1');
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({ account: null, providers: ['google'] })));
  render(<Root />);
  await screen.findByRole('link', { name: /Google/ });
  expect(location.search).toBe('');
});

test('a saved offline identity cannot carry dashboard authority', async () => {
  sessionStorage.setItem('youdo.offline-account', JSON.stringify({
    account: { id: '41' }, providers: [], itemSync: true, admin: true, dashboardEnabled: true,
  }));
  vi.stubGlobal('fetch', vi.fn(async () => { throw new Error('offline'); }));
  render(<Root />);
  await waitFor(() => expect(screen.queryByText('Loading workspace…')).toBeNull());
  expect(screen.queryByRole('link', { name: 'Telemetry' })).toBeNull();
});

test('activity samples are bounded, opt-in and separate from fetch attempts', () => {
  const fetcher = activate();
  interaction('edit');
  reports.decide(true);
  interaction('reorder');
  interaction('render', 12.7);
  interaction('queue', Number.NaN);
  interaction('queue', -100);
  interaction('confirmation', 1234);
  window.dispatchEvent(new Event('pagehide'));
  expect(JSON.parse(batches(fetcher)[0][1].body)).toEqual({
    version: 1, rows: [], samples: [['reorder', 0], ['render', 13], ['queue', 0], ['confirmation', 1234]],
  });
});
