import 'fake-indexeddb/auto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createTask } from '../src/tasks.js';
import { generation, task, empty, base, row, edited, edit, fail, withRunner, editHint, transferHint } from './sync-fixtures.js';

afterEach(() => vi.restoreAllMocks());

describe('bulk sync and undo', () => {
  it('import retries staging after expiry and checks a restored upload before sending parts', async () => {
    const added = createTask({ id:'bulk',title:'Imported' });
    let stageCount = 0;
    let commits = 0;
    const uploads = [];
    await withRunner({ fetch(path, init, { answer, advance }) {
      if (path === '/uploads') {
        stageCount++;
        const manifest = JSON.parse(init.body);
        expect(manifest.operation).toBe('mergeBackup');
        expect(manifest.counts).toEqual({groups:0,lists:0,tasks:1});
        expect(manifest.parts[0].sha256).toMatch(/^[a-f0-9]{64}$/);
        uploads.push(init.headers['Idempotency-Key']);
        return Response.json({ uploadId:generation });
      }
      if (path.endsWith('/parts/0')) {
        expect(JSON.parse(new TextDecoder().decode(init.body)).tasks[0]).toEqual(added);
        expect(init.headers['Content-Type']).toBe('application/octet-stream');
        return Response.json({});
      }
      if (path.endsWith('/commit')) {
        commits++;
        if (commits===1) { return fail(410,'upload_expired'); }
        if (commits===2) { return fail(503,'temporarily_unavailable'); }
        if (commits===3) { return fail(409,'structural_conflict'); }
        const [change]=advance([row('task',added)]);
        return answer(init,change.version);
      }
    } }, async ({runner,events,store,state}) => {
      await runner.wake();
      await runner.enqueue(transferHint,base,{ ...base,tasks:[task,added] });
      await runner.wake();
      expect(events.at(-1).data.tasks).toContainEqual(added);
      expect((await store.load()).actions[0].rebases).toBe(1);
      expect(stageCount).toBe(2);
      expect(events.at(-1).status.kind).toBe('offline');
      vi.useFakeTimers({ toFake: ['Date'] });
      try {
        vi.setSystemTime(new Date(Date.now()+9000));
        await runner.wake();
      } finally { vi.useRealTimers(); }
      expect(stageCount).toBe(3);
      expect(new Set(uploads).size).toBe(2);
      expect(state.requests.filter(req=>req.path.endsWith('/parts/0'))).toHaveLength(3);
      expect(events.at(-1).pending).toBe(0);
    });
  });

  it('clears the guest transfer only after applying the receipt', async () => {
    const guest=createTask({ id:'guest',title:'Guest task' });
    const transfers={
      pendingTransfer:vi.fn(() => ({id:'transfer',workspace:{ ...empty,tasks:[guest] }})) };
    transfers.forgetTransfer=vi.fn(() => transfers.pendingTransfer.mockReturnValue(null));
    await withRunner({ transfers, fetch(path,init,{answer,advance}) {
      if (path === '/uploads') {
        expect(JSON.parse(init.body).operation).toBe('mergeGuest');
        return Response.json({uploadId:generation});
      }
      if (path.includes('/parts/')) { return Response.json({}); }
      if (path.endsWith('/commit')) { return answer(init,advance([row('task',guest)])[0].version); }
    } }, async ({runner,events}) => {
      await runner.wake();
      expect(events.at(-1).pending).toBe(0);
      expect(events.at(-1).data.tasks).toContainEqual(guest);
      expect(transfers.forgetTransfer).toHaveBeenCalledOnce();
    });

    transfers.pendingTransfer.mockReturnValue({id:'already-present',workspace:base});
    await withRunner({transfers},async({runner,state})=>{
      await runner.wake();
      expect(state.requests.every(req=>!req.path.includes('uploads'))).toBe(true);
      expect(transfers.forgetTransfer).toHaveBeenCalledTimes(2);
    });
  });

  it('undos queued edits, completed patches, task creations, and compound restores', async () => {
    const fresh=createTask({id:'fresh',title:'New task'});
    await withRunner({ fetch(path, init, { advance,answer }) {
      if (path === '/tasks/fresh' && init.method==='PUT') {
        const [change]=advance([row('task',fresh)]);
        return answer(init,change.version);
      }
      if(path==='/uploads') {
        expect(JSON.parse(init.body).operation).toBe('restoreSelection');
        return Response.json({uploadId:generation});
      }
      if(path.includes('/parts/')) {
        expect(JSON.parse(new TextDecoder().decode(init.body)).records[0].kind).toBe('task');
        return Response.json({});
      }
      if(path.endsWith('/commit')) { return answer(init,advance([row('task',task)])[0].version); }
    } },async({ runner,events,state,advance })=>{
      await runner.wake();
      const first=await runner.enqueue(editHint,base,edited({title:'First'}));
      const dependent=await runner.enqueue(editHint,edited({title:'First'}),edited({title:'Dependent'}));
      await expect(runner.undo(first)).rejects.toThrow('depends');
      await runner.undo(dependent);
      await runner.undo(first);
      expect(events.at(-1).pending).toBe(0);

      const second=await runner.enqueue(editHint,base,edited({title:'Undo this'}));
      await runner.wake();
      advance([row('task',{...state.rows[0].value,notes:'Keep this note'})]);
      await runner.wake();
      await runner.undo(second);
      await runner.wake();
      expect(state.rows[0].value).toMatchObject({ title:task.title,notes:'Keep this note' });

      const before=events.at(-1).data;
      const created=await runner.enqueue({ ...editHint,id:'fresh' },before,{...before,tasks:[...before.tasks,fresh]});
      await runner.wake();
      await runner.undo(created);
      await runner.wake();
      expect(state.rows.map(row=>row.id)).toEqual(['t7']);

      const deleted=await runner.enqueue(editHint,events.at(-1).data,empty);
      await runner.wake();
      expect(state.rows).toHaveLength(0);
      const unrelated=createTask({id:'unrelated',title:'Unrelated'});
      advance([row('task',unrelated)]);
      await runner.wake();
      await runner.undo(deleted);
      await runner.wake();
      expect(events.at(-1).data.tasks).toEqual(expect.arrayContaining([task,unrelated]));
      const conflict=await runner.enqueue(editHint,base,edited({title:'Before conflict'}));
      await runner.wake();
      advance([row('task',{...task,title:'After another edit'})]);
      await runner.wake();
      await expect(runner.undo(conflict)).rejects.toThrow('changed since');
    });
  });

  it('queues an inverse while a patch is on the wire', async () => {
    let release;
    let started;
    const firstWrite=new Promise(resolve=>{started=resolve;});
    await withRunner({fetch(path){
      if(path==='/tasks/t7' && !release) { started(); return new Promise(resolve=>{release=resolve;}); }
    }},async ({runner,state})=>{
      await runner.wake();
      const action=await runner.enqueue(editHint,base,edited({title:'Unsent response'}));
      const pending=runner.wake();
      await firstWrite;
      await runner.undo(action);
      release(fail(503,'temporarily_unavailable'));
      await pending;
      expect(state.requests.filter(req=>req.path==='/tasks/t7')).toHaveLength(1);
    });
  });
});
