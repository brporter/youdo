// @vitest-environment jsdom
import { afterEach, expect, test, vi } from 'vitest';
import { watchAccount } from '../src/sync/live.js';

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('one socket per account, catch up on connect and cancel the fallback when recovered', async () => {
  vi.useFakeTimers();
  const sockets = [];
  vi.stubGlobal('WebSocket', class {
    constructor(url, protocol) { sockets.push(this); this.url = url; this.protocol = protocol; }
    close() { this.onclose(); }
  });
  const fetch = vi.fn().mockResolvedValueOnce({ status: 204 }).mockResolvedValueOnce(new Response(null))
    .mockImplementation(() => new Promise(() => {}));
  vi.stubGlobal('fetch', fetch);
  const first = vi.fn(), second = vi.fn();
  const leave = watchAccount('19', first);
  const stop = watchAccount('19', second);
  expect(sockets).toHaveLength(1);
  expect(sockets[0].protocol).toBe('youdo.19');
  expect(sockets[0].url.pathname).toBe('/api/v2/live');
  sockets[0].onmessage({ data: 'ready' });
  leave();
  sockets[0].onmessage({ data: 'changed' });
  sockets[0].close();
  await vi.advanceTimersByTimeAsync(1600);
  expect(first).toHaveBeenCalledTimes(1);
  expect(second).toHaveBeenCalledTimes(3);
  expect(fetch.mock.calls[0][1].headers).toEqual({ 'X-YouDo-Account': '19' });
  const signal = fetch.mock.calls[2][1].signal;
  expect(signal.aborted).toBe(false);
  sockets[1].onmessage();
  expect(signal.aborted).toBe(true);
  expect(second).toHaveBeenCalledTimes(4);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(second).toHaveBeenCalledTimes(5);
  stop();
});

test('handshake timeout, unavailable sockets and failed waits back off', async () => {
  vi.useFakeTimers();
  let attempts = 0;
  vi.stubGlobal('WebSocket', class {
    constructor() { if (++attempts > 1) { throw Error(); } }
    close() { this.onclose(); }
  });
  const fetch = vi.fn().mockRejectedValueOnce(Error()).mockResolvedValue({ status: 503 });
  vi.stubGlobal('fetch', fetch);
  const wake = vi.fn();
  const stop = watchAccount('20', wake);
  await vi.advanceTimersByTimeAsync(9600);
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(wake).not.toHaveBeenCalled();
  stop();
  await vi.advanceTimersByTimeAsync(60000);
  expect(attempts).toBe(2);
});
