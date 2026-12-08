// @vitest-environment jsdom
import { afterEach, expect, test, vi } from 'vitest';
import { createTask, emptyWorkspace, workspaceStorage } from '../src/tasks.js';
import { syncWorkspace } from '../src/sync.js';

const local = workspaceStorage('123');
const guest = workspaceStorage();
const work = (title) => ({ ...emptyWorkspace(), tasks: [createTask({ id: title, title })] });
const snapshot = (workspace, revision = 1) => Response.json({ workspace, revision });
function sync(resolution) {
  return syncWorkspace(
    { storage: local, accountId: '123', signal: new AbortController().signal },
    resolution,
  );
}
afterEach(() => {
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

test.each([
  [401, 'unauthorized'],
  [413, 'error'],
  [422, 'error'],
  [503, 'offline'],
  [404, 'unavailable'],
])('GET %i yields %s', async (status, kind) => {
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(null, { status })));
  expect((await sync()).kind).toBe(kind);
});
test('static hosting, invalid snapshots, and browser persistence errors', async () => {
  const fetch = vi
    .fn()
    .mockResolvedValueOnce(new Response('', { headers: { 'Content-Type': 'text/html' } }))
    .mockResolvedValueOnce(Response.json({ revision: -1 }))
    .mockResolvedValueOnce(snapshot(work('one')))
    .mockResolvedValueOnce(snapshot(work('two')));
  vi.stubGlobal('fetch', fetch);
  expect((await sync()).kind).toBe('unavailable');
  expect((await sync()).kind).toBe('offline');
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => {
    throw new DOMException('full', 'QuotaExceededError');
  });
  expect((await sync()).kind).toBe('error');
  expect((await sync()).kind).toBe('synced');
  expect(local.read().workspace).toEqual(work('two'));
});

test('edits during GET decoding and PUT acknowledgment survive', async () => {
  const first = work('one'),
    second = work('two');
  vi.stubGlobal(
    'fetch',
    vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        headers: new Headers(),
        json: async () => {
          local.write(first);
          return { revision: 0, workspace: emptyWorkspace() };
        },
      })
      .mockImplementationOnce(async (_, options) => {
        expect(options.headers['X-YouDo-Account']).toBe('123');
        expect(JSON.parse(options.body)).toEqual({ baseRevision: 0, workspace: first });
        local.write(second);
        return snapshot(first);
      }),
  );
  expect((await sync()).kind).toBe('retry');
  expect(local.read()).toEqual({ workspace: second, sync: { revision: 1, base: first } });
});
test.each(['device', 'server'])('conflicts need a matching revision and honor %s choice', async (choice) => {
  const device = work('device'),
    server = work('server');
  local.write(device, { revision: 5, base: emptyWorkspace() });
  vi.stubGlobal(
    'fetch',
    vi
      .fn()
      .mockImplementation(async (_, options) =>
        options.method === 'PUT' ? snapshot(device, 2) : snapshot(server),
      ),
  );
  expect(await sync({ revision: 0, choice })).toEqual({ kind: 'conflict', revision: 1 });
  expect((await sync({ revision: 1, choice })).kind).toBe('synced');
  expect(local.read().workspace).toEqual(choice === 'device' ? device : server);
});

test('guest transfer survives failed saves, then clears only the staged guest version', async () => {
  const original = work('guest');
  guest.write(original);
  local.stageTransfer(original);
  const put = [409, 503, 200];
  vi.stubGlobal(
    'fetch',
    vi.fn().mockImplementation(async (_, options) => {
      if (options.method !== 'PUT') return snapshot(emptyWorkspace(), 0);
      const status = put.shift();
      return status === 200 ? snapshot(original) : new Response(null, { status });
    }),
  );
  expect((await sync()).kind).toBe('retry');
  expect((await sync()).kind).toBe('offline');
  expect(guest.read().workspace).toEqual(original);
  guest.write(work('new'));
  expect((await sync()).kind).toBe('synced');
  expect(local.pendingTransfer()).toBeNull();
  expect(guest.read().workspace).toEqual(work('new'));
  guest.write(original);
  local.stageTransfer(original);
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => snapshot(original)),
  );
  expect((await sync()).kind).toBe('synced');
  expect(guest.read().workspace).toEqual(emptyWorkspace());
});

test('oversized workspace remains local and browser locks serialize synchronization', async () => {
  const data = work('large');
  data.tasks[0].notes = 'é'.repeat(800000);
  local.write(data);
  const request = vi.fn((_key, _opts, fn) => fn());
  vi.stubGlobal('navigator', { locks: { request } });
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => snapshot(emptyWorkspace())),
  );
  expect((await sync()).kind).toBe('error');
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(request).toHaveBeenCalledOnce();
  expect(local.read().workspace).toEqual(data);
});
