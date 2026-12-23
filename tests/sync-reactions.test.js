import 'fake-indexeddb/auto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as telemetry from '../src/telemetry.js';
import { generation, readId, task, empty, base, row, baseline, edited, edit, fail, runnerFixture, withRunner, editHint } from './sync-fixtures.js';

afterEach(() => vi.restoreAllMocks());

describe('durable item sync reactions', () => {
  it('backs off only unchanged scheduled hidden reads in a synced personal workspace', async () => {
    let now = 0;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    await withRunner({backoffHiddenReads: true}, async ({ runner, state }) => {
      await runner.wake();
      await runner.wake('hidden');
      now += 10_000;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(2);
      now += 50_000;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(3);
      await runner.wake('visible');
      expect(state.requests).toHaveLength(4);
      await runner.wake('hidden');
      const action = await runner.enqueue(editHint, base, edited({title:'Edit while hidden'}));
      expect(action).toBeTruthy();
      await runner.wake('hidden');
      expect(state.requests.some(({init})=>init.method==='PATCH')).toBe(true);
    });
  });

  it('keeps checking shared workspaces for revocation while hidden', async () => {
    const onRevoked = vi.fn();
    let revoked = false;
    await withRunner({backoffHiddenReads: true, shareId:'31', onRevoked, fetch() {
      if (revoked) { return fail(404, 'workspace_not_found'); }
    }}, async ({ runner, state }) => {
      await runner.wake();
      await runner.wake('hidden');
      revoked = true;
      await runner.wake('hidden');
      expect(state.requests).toHaveLength(3);
      expect(onRevoked).toHaveBeenCalledOnce();
    });
  });

  it('counts visible and hidden scheduled wakes, actual reads and empty changes', async () => {
    const interaction = vi.spyOn(telemetry, 'interaction');
    await withRunner({}, async ({ runner, state }) => {
      await runner.wake('visible');
      await runner.wake('hidden');
      await runner.wake();
      expect(state.requests.map(entry => entry.path)).toEqual([
        '/snapshot', '/changes?cursor=cursor-42', '/changes?cursor=cursor-42',
      ]);
      expect(interaction.mock.calls.map(([name]) => name)).toEqual([
        'syncVisibleWake', 'syncVisibleRead', 'syncHiddenWake', 'syncHiddenRead', 'syncHiddenEmpty',
      ]);
    });
  });

  it('walks pages before sending edits and hydrates again after a stale cursor', async () => {
    let paged = false;
    let rotate = false;
    await withRunner({ fetch(path, _, { state, preparePage }) {
      if (path === '/snapshot' && !paged) {
        paged = true;
        return Response.json({ ...preparePage('snapshot', []), cursor:null, nextPage:'next' });
      }
      if (path === '/pages/next') { return Response.json({ ...preparePage('snapshot', state.rows), pageIndex:1 }); }
      if (path.startsWith('/changes') && rotate) {
        rotate = false; state.generation = readId;
        return Response.json(preparePage('changes', []));
      }
    } }, async ({ runner, events, state }) => {
      await runner.wake();
      expect(state.requests.map(request => request.path)).toEqual(['/snapshot','/pages/next','/changes?cursor=cursor-42']);
      rotate = true;
      await runner.wake();
      expect(state.requests.at(-1).path).toBe('/snapshot');
      expect(events.at(-1).data.tasks).toEqual([task]);
    });
  });

  it('reissues stale field edits with a new key and leaves overlapping edits for review', async () => {
    let stale = true;
    const writes = [];
    await withRunner({ fetch(path, init, { state, advance }) {
      if (path !== '/tasks/t7') { return; }
      writes.push(init);
      if (stale) {
        stale = false;
        advance([{ ...state.rows[0], value: { ...task, notes: 'Concurrent note' } }]);
        return fail(412,'version_conflict');
      }
    } }, async ({ runner, events, advance, state }) => {
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Rebased'}));
      await runner.wake();
      expect(writes.map(write => write.headers['If-Match'])).toEqual(['"42"','"43"']);
      expect(writes[0].headers['Idempotency-Key']).not.toBe(writes[1].headers['Idempotency-Key']);
      expect(events.at(-1).data.tasks[0]).toMatchObject({ title:'Rebased', notes:'Concurrent note' });
      const current = events.at(-1).data;
      await runner.enqueue(editHint,current,{ ...current,tasks:[{ ...current.tasks[0],title:'My title' }] });
      advance([{ ...state.rows[0],value:{ ...state.rows[0].value,title:'Server title' } }]);
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('conflict');
      expect(events.at(-1).conflict.remote.title).toBe('Server title');
      await runner.resolve('device');
      expect(events.at(-1).status.kind).toBe('synced');
      expect(state.rows[0].value.title).toBe('My title');
      await runner.resolve('server');
    });
  });

  it('retires satisfied edits and discards rejected changes explicitly', async () => {
    let rejected = false;
    const requestId = 'a'.repeat(32);
    await withRunner({ fetch(path) {
      if (path === '/tasks/t7' && rejected) { return fail(422,'invalid_record', {'X-Request-ID': requestId}); }
    } }, async ({ runner, events, advance, state }) => {
      await runner.wake();
      expect(await runner.enqueue(editHint,base,base)).toBeNull();
      const next = edited({title:'Satisfied remotely'});
      await runner.enqueue(editHint,base,next);
      advance([row('task',next.tasks[0])]);
      await runner.wake();
      expect(events.at(-1).pending).toBe(0);
      expect(state.requests.every(req => req.path !== '/tasks/t7')).toBe(true);
      rejected = true;
      await runner.enqueue(editHint,next,edited({title:'Rejected'}));
      await runner.wake();
      expect(events.at(-1).conflict.problem).toBe('invalid_record');
      expect(events.at(-1).status.requestId).toBe(requestId);
      expect(events.at(-1).conflict.requestId).toBeUndefined();
      await runner.resolve('server');
      expect(events.at(-1).status.requestId).toBeUndefined();
      expect(events.at(-1).data.tasks[0].title).toBe('Satisfied remotely');
      await runner.enqueue(editHint,next,edited({title:'Discard'}));
      await runner.discardPending();
      await expect(runner.enqueue(editHint,next,base)).rejects.toThrow('paused');
      await runner.resume();
      expect(events.at(-1).pending).toBe(0);
      const reminder = { ...editHint, reminderClaim:123 };
      expect(await runner.enqueue(reminder,next,edited({title:'Reminder'}))).toBeTruthy();
      expect(await runner.enqueue(reminder,next,edited({title:'Reminder'}))).toBeNull();
    });
  });

  it('preserves a frozen edit across rate limiting and pauses on authentication failure', async () => {
    vi.useFakeTimers({ toFake:['Date'] });
    const onExpired = vi.fn();
    const writes = [];
    try {
      await withRunner({ onExpired, fetch(path, init) {
        if (path !== '/tasks/t7') { return; }
        writes.push(init);
        if (writes.length === 1) { return fail(429,'rate_limited',{ 'Retry-After':'8' }); }
        return fail(401,'session_expired');
      } }, async ({ runner, store, events }) => {
        await runner.wake();
        await runner.enqueue(editHint,base,edited({title:'Retry'}));
        await runner.wake();
        expect(events.at(-1).status.kind).toBe('offline');
        expect((await store.load()).actions[0].attempts).toBe(1);
        await runner.wake();
        expect(writes).toHaveLength(1);
        vi.setSystemTime(new Date(Date.now()+9000));
        await runner.wake();
        expect(onExpired).toHaveBeenCalledOnce();
        expect(writes[0].headers).toEqual(writes[1].headers);
        expect(writes[0].body).toBe(writes[1].body);
      });
    } finally { vi.useRealTimers(); }
  });

  it('closes the runner when initial publication fails', async () => {
    await expect(runnerFixture({
      shareId: '31', beforeOpen: store => store.purge(),
      onRevoked() { throw new Error('Failed to open share'); },
    })).rejects.toThrow('Failed to open share');
  });

  it('purges a revoked share, including one revoked before opening the runner', async () => {
    const onRevoked=vi.fn();
    await withRunner({ shareId:'31', onRevoked, fetch(path) {
      if (path.startsWith('/changes')) { return fail(404,'unavailable'); }
    } }, async ({ runner, events, store }) => {
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Shared edit'}));
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('revoked');
      expect(await store.load()).toMatchObject({ baseline:{revoked:true}, actions:[], entities:[] });
      await runner.resume();
      expect(onRevoked).toHaveBeenCalledOnce();
    });
    await withRunner({ shareId:'31', onRevoked, beforeOpen: store => store.purge() }, async ({ events, runner, state }) => {
      expect(events.at(-1).status.kind).toBe('revoked');
      await runner.wake();
      expect(state.requests).toEqual([]);
    });
    const controller=new AbortController();
    controller.abort(new Error('Cancelled'));
    await expect(runnerFixture({controller})).rejects.toThrow('Cancelled');
  });

  it('resumes an expired traversal', async () => {
    let paged = false;
    await withRunner({ fetch(path, init, { preparePage }) {
      if (path === '/snapshot' && !paged) { paged = true; return Response.json({ ...preparePage('snapshot',[]),cursor:null,nextPage:'old' }); }
      if (path === '/pages/old') { return fail(410,'page_expired'); }
    } }, async ({runner,events}) => {
      await runner.wake();
      expect(events.at(-1).status.kind).toBe('error');
      await runner.wake();
    });
  });
});
