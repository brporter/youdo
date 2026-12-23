import 'fake-indexeddb/auto';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { buildAction } from '../src/sync/actions.js';
import { transport } from '../src/sync/protocol.js';
import { project } from '../src/sync/project.js';
import { metadataKey, openStore, purgeAccount, storeFor } from '../src/sync/store.js';
import { createTask } from '../src/tasks.js';
import { generation, readId, task, empty, base, row, baseline, replica, envelope, edited, edit, fail, withRunner, editHint } from './sync-fixtures.js';

afterEach(() => vi.restoreAllMocks());

describe('polling and projection edge cases',()=>{
  it('recovers a new generation reported by a mutation without replaying old intent',async()=>{
    await withRunner({fetch(path,_,{state}){
      if(path==='/tasks/t7') {
        state.generation=readId;
        return fail(410,'generation_changed');
      }
    }},async({runner,events,state})=>{
      await runner.wake();
      await runner.enqueue(editHint,base,edited({title:'Old generation'}));
      await runner.wake();
      expect(events.at(-1).conflict.problem).toBe('generation_changed');
      expect(state.requests.filter(req=>req.path==='/snapshot')).toHaveLength(2);
    });
  });

  it('debounces edits and consumes remote notifications without a Web Locks API',async()=>{
    class Channel {
      constructor(){ this.messages=[]; Channel.instance=this; }
      postMessage(message){ this.messages.push(message); }
      close(){ this.closed=true; }
    }
    vi.stubGlobal('navigator',{});
    vi.stubGlobal('BroadcastChannel',Channel);
    vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
    try {
      await withRunner({},async({runner,events,state})=>{
        await runner.wake();
        await runner.enqueue(editHint,base,edited({title:'Debounced'}));
        expect(state.requests.filter(req=>req.path==='/tasks/t7')).toHaveLength(0);
        await vi.advanceTimersByTimeAsync(450);
        // Wait for the IndexedDB transaction and request triggered by the timer.
        await vi.waitFor(()=>expect(events.at(-1).pending).toBe(0));
        const count=state.requests.length;
        Channel.instance.onmessage({data:{commit:99}});
        await vi.waitFor(()=>expect(state.requests.length).toBeGreaterThan(count));
        expect(Channel.instance.messages.length).toBeGreaterThan(0);
      });
      expect(Channel.instance.closed).toBe(true);
      // A delivery already queued when the channel closed must be harmless.
      Channel.instance.onmessage();
      await Promise.resolve();
    } finally { vi.useRealTimers(); vi.unstubAllGlobals(); }
  });

  it('renewal and release tolerate another tab taking over an expired lease',async()=>{
    vi.stubGlobal('navigator',{});
    vi.useFakeTimers({toFake:['setInterval','clearInterval']});
    let release;
    let started;
    const reading=new Promise(resolve=>{started=resolve;});
    try {
      await withRunner({fetch(path,_,{preparePage}) {
        if(path==='/snapshot') { started(); return new Promise(resolve=>{release=()=>resolve(Response.json(preparePage('snapshot',[row('task',task)])));}); }
      }},async({runner,store,state})=>{
        const pending=runner.wake();
        await reading;
        const first=(await store.load()).baseline.lease;
        await vi.advanceTimersByTimeAsync(15_000);
        await vi.waitFor(()=>expect(store.load()).resolves.toMatchObject({baseline:{lease:{token:first.token}}}));
        const future=Date.now()+60_000;
        expect(await store.claimLease('other',future)).toBe(true);
        await vi.advanceTimersByTimeAsync(15_000);
        release();
        await pending;
        expect((await store.load()).baseline.lease.token).toBe('other');
        await runner.wake();
        expect(state.requests).toHaveLength(1);
      });
    } finally { vi.useRealTimers(); vi.unstubAllGlobals(); }
  });

  it('undos a recurring completion by removing its acknowledged successor',async()=>{
    const recurring={...task,repeat:'daily',due:'2030-01-01'};
    const completed={...recurring,completedAt:1,successorId:'next'};
    const successor={...recurring,id:'next',due:'2030-01-02'};
    const start={...base,tasks:[recurring]};
    const finish={...base,tasks:[completed,successor]};
    await withRunner({state:{rows:[row('task',recurring)]},fetch(path,init,{answer,advance}){
      if(path!=='/commands') { return; }
      const command=JSON.parse(init.body);
      if(command.type==='completeRecurring') { return answer(init,advance([row('task',completed),row('task',successor)])[0].version); }
      expect(command.type).toBe('reopenRecurring');
      return answer(init,advance([row('task',recurring),{kind:'task',id:'next',deleted:true}])[0].version);
    }},async({runner,events})=>{
      await runner.wake();
      const action=await runner.enqueue({...editHint,type:'completion'},start,finish);
      await runner.wake();
      await runner.undo(action);
      await runner.wake();
      expect(events.at(-1).data.tasks).toEqual([recurring]);
    });
  });

  it('preserves a staged guest transfer while a rejected upload awaits review',async()=>{
    const guest=createTask({id:'guest',title:'Guest'});
    const transfers={
      pendingTransfer:()=>({id:'pending',workspace:{...empty,tasks:[guest]}}),
      forgetTransfer:vi.fn()};
    await withRunner({transfers,fetch(path){if(path==='/uploads'){ return fail(422,'invalid_record'); }}},async({runner,state,events})=>{
      await runner.wake();
      await runner.wake();
      expect(state.requests.filter(req=>req.path==='/uploads')).toHaveLength(1);
      expect(events.at(-1).pending).toBe(1);
      expect(transfers.forgetTransfer).not.toHaveBeenCalled();
    });
  });

  it('handles opaque proxy failures and IndexedDB schema errors explicitly',async()=>{
    vi.spyOn(globalThis,'fetch').mockResolvedValueOnce(new Response('Service unavailable',{status:503}));
    await expect(transport('1',null,new AbortController().signal)('/snapshot')).rejects.toMatchObject({status:503});
    const original=indexedDB.open.bind(indexedDB);
    const higher=await new Promise(resolve=>{
      const request=original('future-item-sync',2);
      request.onsuccess=()=>resolve(request.result);
    });
    higher.close();
    vi.spyOn(indexedDB,'open').mockImplementationOnce(()=>original('future-item-sync',1));
    await expect(openStore()).rejects.toMatchObject({name:'VersionError'});
    expect(metadataKey({kind:'listInfo',id:'l1'})).toEqual(['listInfo']);
    const competing={...task,title:'Competing'};
    const local=buildAction(editHint,empty,base,{...replica,entities:[]});
    expect(project({...base,tasks:[competing]},[local]).tasks).toEqual([task]);
  });
});

it('account deletion revokes personal and shared caches for just that account', async () => {
  const db = await openStore();
  const scopes = ['123/personal', '123/share/8', '1234/personal'];
  const replicas = scopes.map(scope => storeFor(db, scope));
  for (const store of replicas) {
    await store.enqueue(edit(edited({ title: 'Draft' })));
  }
  await purgeAccount('123');
  for (const store of replicas.slice(0, 2)) {
    expect(await store.load()).toMatchObject({ baseline: { revoked: true }, actions: [] });
  }
  expect((await replicas[2].load()).actions).toHaveLength(1);
  db.close();
});

it('receipt survives failed read', async () => {
  await withRunner({fetch(path,init,{state}) {
    if (state.revision === 43 && path.startsWith('/changes')) { return fail(503,'unavailable'); }
  }}, async ({runner,store,state}) => {
    await runner.wake();
    await runner.enqueue(editHint,base,edited({title:'New'}));
    await runner.wake();
    expect(state.revision).toBe(43);
    expect((await store.load()).actions[0].receipt?.committedThrough).toBe('43');
  });
});
it('choosing server dismisses guest conflict', async () => {
  let pending={id:'pending',workspace:{...empty,tasks:[createTask({id:'guest',title:'Guest'})]}};
  const transfers={pendingTransfer:()=>pending,forgetTransfer:()=>{pending=null;}};
  await withRunner({transfers,fetch(path){
    if(path==='/uploads'){return fail(422,'invalid_record');}
  }},async({runner,state,events})=>{
    await runner.wake();
    expect(events.at(-1).conflict.problem).toBe('invalid_record');
    await runner.resolve('server');
    expect(state.requests.filter(req=>req.path==='/uploads')).toHaveLength(1);
  });
});
it('malformed delta keeps previous cursor', async () => {
  await withRunner({},async ({runner,advance,store})=>{
    await runner.wake();
    advance([row('task',{id:'t7'})]);
    await runner.wake();
    expect((await store.load()).baseline.cursor).toBe('cursor-42');
  });
});
it('child waits for delayed parent', async () => {
  const list = {id:'newlist',name:'New',groupId:'',sort:'manual'};
  const withList = {...base,lists:[list]};
  const child = createTask({id:'child',title:'Buy',listId:list.id});
  await withRunner({fetch(path){
    if(path==='/lists/newlist'){return fail(503,'unavailable');}
    if(path==='/tasks/child'){return fail(422,'invalid_reference');}
  }},async ({runner,state})=>{
    await runner.wake();
    await runner.enqueue({type:'edit',kind:'list',id:list.id},base,withList);
    await runner.enqueue({type:'edit',kind:'task',id:child.id},withList,{...withList,tasks:[task,child]});
    await runner.wake();
    await runner.wake();
    expect(state.requests.map(r=>r.path)).not.toContain('/tasks/child');
  });
});
it('discard releases reminder', async () => {
  await withRunner({},async ({runner,store})=>{
    await runner.wake();
    const action = edit(edited({reminderDelivered:true}));
    action.operation.reminderClaim=123;
    await store.enqueue(action);
    await store.discardPending();
    expect(await store.enqueue(action)).not.toBeNull();
  });
});

it('rejects a snapshot returned for a changes request', async () => {
  await withRunner({ fetch(path) {
    if (path.startsWith('/changes')) { return Response.json(envelope([])); }
  } }, async ({ runner, store }) => {
    await runner.wake();
    await runner.wake();
    expect((await store.load()).entities).toHaveLength(1);
  });
});

it('sign-out considers closed shares and isolates other accounts', async () => {
  await withRunner({}, async ({ runner, account }) => {
    const db = await openStore();
    try {
      const shared = storeFor(db, account + '/share/123');
      const unrelated = storeFor(db, account + '0/share/123');
      const draft = edit(edited({ title: 'Local' }));
      await shared.enqueue(draft);
      await unrelated.enqueue(draft);
      expect(await runner.hasPending()).toBe(true);
      await runner.discardPending();
      expect((await shared.load()).actions).toEqual([]);
      expect((await unrelated.load()).actions).toHaveLength(1);
    } finally { db.close(); }
  });
});

it('does not discard an edit another tab already retried', async () => {
  await withRunner({}, async ({ runner, store, events, advance }) => {
    await runner.wake();
    await runner.enqueue(editHint, base, edited({ title: 'Local' }));
    advance([row('task', { ...task, title: 'Remote' })]);
    await runner.wake();
    const conflict = events.at(-1).conflict;
    await store.update({ ...conflict, id: readId, problem: null, after: Date.now() + 60000 });
    await runner.resolve('server', conflict);
    expect((await store.load()).actions[0]?.id).toBe(readId);
  });
});
