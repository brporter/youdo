// @vitest-environment jsdom
import './dialog-environment.js';
import 'fake-indexeddb/auto';
import { constants } from 'node:http2';
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { Root } from '../src/main.jsx';
import { SharedTasks, useShares } from '../src/sharing.jsx';
import { createRunner } from '../src/sync/runner.js';
import { openStore, storeFor } from '../src/sync/store.js';
import { useItemSync } from '../src/sync/useItemSync.js';
import { createTask, emptyWorkspace } from '../src/tasks.js';

vi.mock('../src/sync/runner.js', () => ({ createRunner: vi.fn() }));
const account = { id:'41' };
const item = createTask({ id:'t7',title:'Coffee' });
const workspace = { ...emptyWorkspace(), tasks:[item] };
const grant = { id:'31', owned:false, name:'Household', listId:'work', sort:'manual' };
const button=(name,root=screen)=>root.getByRole('button',{name,exact:true});
const click=(name,root)=>fireEvent.click(button(name,root));

afterEach(()=>{
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  createRunner.mockReset();
  localStorage.clear();
  sessionStorage.clear();
  history.replaceState(null,'','/');
});

function harness(initial = {}) {
  let state={data:workspace,ready:true,status:{kind:'synced'},pending:0,...initial};
  let publish;
  const update=next=>{
    state={...state,...next};
    publish?.(state);
  };
  const runner={
    wake:vi.fn().mockResolvedValue(undefined),
    enqueue:vi.fn(async(_hint,_before,after)=>{
      update({data:after,pending:1});
      return {id:'edit'};
    }),
    undo:vi.fn(async()=>update({data:workspace,pending:0})),
    resolve:vi.fn(async()=>update({conflict:null,status:{kind:'synced'}})),
    discardPending:vi.fn(async()=>update({pending:0})),
    resume:vi.fn().mockResolvedValue(undefined),
  };
  createRunner.mockImplementation(async input=>{
    publish=input.onChange;
    publish(state);
    return runner;
  });
  return { runner, update };
}

function sessionFetch(overrides = {}) {
  const calls = vi.fn(async url=>{
    if(url==='/api/session') { return Response.json({account,providers:[],...overrides.session}); }
    if(url==='/auth/logout') { return new Response(null,{status:overrides.logout ?? 204}); }
    if(url==='/api/v2/shares') { return Response.json(overrides.shares ?? []); }
    throw Error('Unexpected request '+url);
  });
  vi.stubGlobal('fetch',calls);
  return calls;
}

test('an item-based completion commits through the runner and can be undone',async()=>{
  sessionFetch();
  const {runner}=harness();
  render(<Root />);
  click('Inbox', within(await screen.findByRole('navigation',{name:'Lists'})));
  fireEvent.click(await screen.findByRole('checkbox',{name:'Complete Coffee'}));
  await screen.findByRole('button',{name:'Undo'});
  expect(runner.enqueue).toHaveBeenCalledWith(expect.objectContaining({type:'completion',id:'t7'}),workspace,
    expect.objectContaining({tasks:[expect.objectContaining({completedAt:expect.any(Number)})]}));
  click('Undo');
  await screen.findByRole('checkbox',{name:'Complete Coffee'});
  expect(runner.undo).toHaveBeenCalledWith({id:'edit'});
});

test('account settings offer both conflict outcomes',async()=>{
  const conflict={ operation:{type:'patch'},changes:[{desired:{title:'Local'}}],remote:{title:'Remote'} };
  const {runner,update}=harness({conflict,status:{kind:'conflict'}});
  sessionFetch();
  render(<Root />);
  fireEvent.click(await screen.findByRole('button',{name:'Resolve conflict'}));
  const dialog=within(await screen.findByRole('dialog',{name:'Data settings'}));
  await dialog.findByText('Your edit · Local');
  click('Use current version',dialog);
  expect(runner.resolve).toHaveBeenCalledWith('server', conflict);
  act(()=>update({conflict,status:{kind:'conflict'}}));
  click('Keep my edit',dialog);
  expect(runner.resolve).toHaveBeenCalledWith('device', conflict);
});

test('sign-out decisions protect queued edits and resume the runner if logout fails',async()=>{
  const {runner,update}=harness({pending:1});
  const calls=sessionFetch({logout:503});
  render(<Root />);
  await screen.findByRole('button',{name:'Sign Out',exact:true});
  await waitFor(()=>expect(runner.wake).toHaveBeenCalled());
  const signOut=async()=>{
    click('Sign Out');
    return within(await screen.findByRole('dialog',{name:'Sign out with saved edits?'}));
  };
  click('Close dialog',await signOut());
  click('Stay signed in and sync',await signOut());
  await waitFor(()=>expect(runner.wake).toHaveBeenCalledTimes(2));
  click('Sign out and keep edits on this device',await signOut());
  await screen.findByText('Could not sign out. Try again.');
  expect(runner.discardPending).not.toHaveBeenCalled();
  act(()=>update({pending:1}));
  click('Discard local edits and sign out',await signOut());
  await waitFor(()=>expect(runner.resume).toHaveBeenCalledOnce());
  expect(runner.discardPending).not.toHaveBeenCalled();
  calls.mockResolvedValueOnce(new Response(null, { status: constants.HTTP_STATUS_NO_CONTENT }));
  click('Discard local edits and sign out', await signOut());
  await waitFor(() => expect(runner.discardPending).toHaveBeenCalledOnce());
  expect(calls.mock.calls.filter(([url])=>url==='/auth/logout')).toHaveLength(3);
});

test('overdue reminders wait for the runner and show retryable storage errors',async()=>{
  const overdue={...item,reminder:0};
  const {runner,update}=harness({data:{...workspace,tasks:[]}});
  runner.enqueue.mockRejectedValue(new Error('storage failed'));
  sessionFetch();
  render(<Root />);
  await waitFor(()=>expect(runner.wake).toHaveBeenCalled());
  act(()=>update({data:{...workspace,tasks:[overdue]}}));
  await screen.findByText('Reminder status could not be saved. YouDo will retry.');
  expect(runner.enqueue).toHaveBeenCalledWith(expect.objectContaining({reminderClaim:0}),expect.anything(),expect.anything());
});

test('a scoped collaborator uses item edits, resolves a conflict, and closes private details on revocation',async()=>{
  const change={operation:{type:'patch'},problem:'field_conflict'};
  const {runner,update}=harness({data:{...emptyWorkspace(),tasks:[{...item,listId:'work'}]},conflict:change});
  render(<SharedTasks account={account.id} share={grant} />);
  await screen.findByRole('button',{name:'Coffee'});
  click('Keep my edit');
  act(()=>update({conflict:change}));
  click('Use current version');
  expect(runner.resolve.mock.calls).toEqual([['device', change], ['server', change]]);
  click('Priority for Coffee');
  await waitFor(()=>expect(runner.enqueue).toHaveBeenCalledWith(expect.objectContaining({id:'t7'}),expect.anything(),expect.anything()));
  click('Coffee');
  expect(screen.getByRole('dialog',{name:'Edit shared task'})).toBeTruthy();
  act(()=>update({data:emptyWorkspace(),ready:false,conflict:null,status:{kind:'revoked',message:'Access removed'}}));
  await screen.findByText('Access removed');
  expect(screen.queryByRole('dialog',{name:'Edit shared task'})).toBeNull();
});

test('only a current unchanged catalog clears a sharing failure and request ID', async () => {
  const requestId = 'a'.repeat(32);
  const unchanged = () => new Response(null, { status: constants.HTTP_STATUS_NOT_MODIFIED });
  const pending = Promise.withResolvers();
  vi.stubGlobal('fetch', vi.fn()
    .mockResolvedValueOnce(Response.json([grant], { headers: { ETag: '"one"' } }))
    .mockReturnValueOnce(pending.promise)
    .mockResolvedValueOnce(new Response(null, {
      status: constants.HTTP_STATUS_SERVICE_UNAVAILABLE, headers: { 'X-Request-ID': requestId },
    }))
    .mockResolvedValueOnce(unchanged()));
  const { result } = renderHook(() => useShares(account.id));
  await waitFor(() => expect(result.current.shares).toEqual([grant]));

  const older = result.current.refresh();
  await act(() => result.current.refresh());
  pending.resolve(unchanged());
  await act(() => older);
  expect(result.current.requestId).toBe(requestId);
  expect(result.current.error).toBeTruthy();

  await act(() => result.current.refresh());
  expect(result.current.error).toBeFalsy();
  expect(result.current.requestId).toBeUndefined();
  expect(result.current.shares).toEqual([grant]);
});

test('the v2 catalog uses conditional requests and removes locally cached revoked grants',async()=>{
  const db=await openStore();
  const store=storeFor(db,account.id+'/share/'+grant.id);
  const fetch=vi.fn().mockResolvedValueOnce(Response.json([grant],{headers:{ETag:'"one"'}}))
    .mockResolvedValueOnce(new Response(null,{status:304}))
    .mockResolvedValueOnce(Response.json([],{headers:{ETag:'"two"'}}));
  vi.stubGlobal('fetch',fetch);
  const {result}=renderHook(()=>useShares(account.id));
  try {
    await waitFor(()=>expect(result.current.shares).toEqual([grant]));
    await act(()=>result.current.refresh());
    expect(fetch.mock.calls[1][1].headers['If-None-Match']).toBe('"one"');
    expect(result.current.shares).toEqual([grant]);
    await act(()=>result.current.refresh());
    expect(result.current.shares).toEqual([]);
    expect((await store.load()).baseline.revoked).toBe(true);
  } finally { db.close(); }
});

test('item sync wakes on browser events, and aborts on unmount',async()=>{
  const {runner}=harness();
  const {result,unmount}=renderHook(()=>useItemSync(account.id));
  await waitFor(()=>expect(result.current[1].current).toBe(runner));
  fireEvent(window,new Event('online'));
  fireEvent(window,new Event('focus'));
  expect(runner.wake).toHaveBeenCalledTimes(3);
  const signal=createRunner.mock.calls[0][0].signal;
  unmount();
  expect(signal.aborted).toBe(true);
  createRunner.mockRejectedValue(new Error('Storage failed'));
  const failed=renderHook(()=>useItemSync(account.id));
  await waitFor(()=>expect(failed.result.current[0].status.message).toContain('Couldn’t open'));
});

test('scheduled item sync reports document visibility on each tick',async()=>{
  const {runner}=harness();
  const hide=vi.spyOn(document,'hidden','get').mockReturnValue(false);
  const timer=vi.spyOn(globalThis,'setInterval');
  const {result,unmount}=renderHook(()=>useItemSync(account.id,undefined,undefined));
  try {
    await waitFor(()=>expect(result.current[1].current).toBe(runner));
    const [tick]=timer.mock.calls.find(([,delay])=>delay===10_000);
    tick();
    expect(runner.wake).toHaveBeenLastCalledWith('visible');
    hide.mockReturnValue(true);
    tick();
    expect(runner.wake).toHaveBeenLastCalledWith('hidden');
    const count=runner.wake.mock.calls.length;
    fireEvent(document,new Event('visibilitychange'));
    expect(runner.wake).toHaveBeenCalledTimes(count);
    hide.mockReturnValue(false);
    fireEvent(document,new Event('visibilitychange'));
    expect(runner.wake).toHaveBeenLastCalledWith();
  } finally {
    unmount();
    timer.mockRestore();
    hide.mockRestore();
  }
});

test('cold catalog removes a revoked share even without an earlier refresh', async () => {
  const db = await openStore();
  const store = storeFor(db, account.id + '/share/987');
  try {
    await store.enqueue({ operation: {} });
    vi.stubGlobal('fetch', vi.fn(async () => Response.json([])));
    renderHook(() => useShares(account.id));
    await waitFor(async () => expect((await store.load()).baseline.revoked).toBe(true));
  } finally { db.close(); }
});
