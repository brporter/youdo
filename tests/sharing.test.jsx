// @vitest-environment jsdom
import './dialog-environment.js';
import { afterEach, expect, test, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { Root } from '../src/main';
import { createTask, emptyWorkspace, workspaceStorage } from '../src/tasks';
import { InvitationDialog, pendingInvitation, SharedTasks, SharingDialog } from '../src/sharing';

afterEach(() => {
  cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); localStorage.clear(); sessionStorage.clear(); history.replaceState(null, '', '/');
});
const click = (label, root = screen) => fireEvent.click(root.getByRole('button', { name: label, exact: true }));
const field = (label, value) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const received = { id: '2', owned: false, name: 'Household', listId: 'list1', sort: 'manual' };
const owned = { ...received, owned: true, pending: true, email: 'friend@example.com' };
const token = 'a'.repeat(43);
const result = (status = 204) => new Response(null, { status });

test('owners invite collaborators, see shared navigation, and confirm revocation', async () => {
  const workspace = { ...emptyWorkspace(), lists: [{ id: 'list1', name: 'Household', groupId: '', sort: 'manual' }] };
  workspaceStorage('1').write(workspace);
  let grants = [];
  vi.stubGlobal('fetch', vi.fn(async (url, options) => {
    if (url === '/api/session') return Response.json({ sharing:true, account:{ id:'1' }, providers:[] });
    if (url === '/api/workspace') return Response.json({ workspace, revision:1 });
    if (options.method === 'POST') {
      expect(JSON.parse(options.body)).toEqual({ listId:'list1', email:owned.email });
      grants = [owned]; return result(201);
    }
    if (options.method === 'DELETE') { grants = []; return result(); }
    return Response.json(grants);
  }));
  render(<Root />);
  await screen.findByRole('button', { name: 'Options for Household' });
  click('Options for Household'); click('Share list');
  expect(screen.getByRole('dialog', { name: 'Share Household' })).toBeTruthy();
  expect(screen.getByRole('heading', { name: 'Today' })).toBeTruthy();
  field('Email address', owned.email); click('Send invitation');
  await screen.findByText('Invitation sent.');
  await screen.findByRole('button', { name:'Household (shared list)' });
  click('Remove access'); click('Cancel'); click('Remove access'); click('Remove access');
  await screen.findByText('Access removed.');
  click('Close dialog', within(await screen.findByRole('dialog', { name: 'Share Household' })));
  click('Household'); click('List options'); click('Share list');
  expect(screen.getByRole('dialog', { name: 'Share Household' })).toBeTruthy();
});

test('a personal link survives sign-in, accepts once, and opens the received list', async () => {
  history.replaceState(null,'','/#invite=' + token);
  let account = null, grants = [];
  vi.stubGlobal('fetch', vi.fn(async (url, options) => {
    if (url === '/api/session') return Response.json({ sharing:true, account, providers:['google'] });
    if (url === '/api/workspace') return Response.json({ revision:0, workspace:emptyWorkspace() });
    if (url === '/api/shares/accept') {
      expect(JSON.parse(options.body)).toEqual({ token }); grants = [received]; return Response.json({ id:'2' });
    }
    if (url === '/api/shares/2') return Response.json({ revision:0, tasks:[] });
    return Response.json(grants);
  }));
  render(<Root />);
  click('Sign In', within(await screen.findByRole('dialog', { name:'Shared list invitation' })));
  expect(location.hash).toBe('');
  expect(screen.getByRole('link', { name:'Sign in with Google' })).toBeTruthy();
  cleanup(); account = { id:'2' }; render(<Root />);
  await screen.findByRole('button', { name:'Accept invitation' });
  click('Accept invitation');
  await screen.findByRole('heading', { name:'Household' });
  expect(screen.queryByRole('button', {name:'List options'})).toBeNull();
  expect(sessionStorage.getItem('youdo.list-invitation')).toBeNull();
  click('Inbox');
  click('Household (shared list)');
  await screen.findByText('This list is empty.');
});

test('failed and canceled invitations preserve or clear the link appropriately', async () => {
  const finish = vi.fn();
  vi.stubGlobal('fetch', vi.fn(async() => result(404)));
  render(<InvitationDialog token={token} account="2" finish={finish} />);
  click('Accept invitation'); await screen.findByRole('alert');
  click('Cancel'); expect(finish).toHaveBeenCalled();
  vi.spyOn(Storage.prototype,'getItem').mockImplementation(() => { throw Error(); });
  expect(pendingInvitation()).toBeUndefined();
  click('Close dialog');
});

test('unavailable email delivery leaves the address available for retry', async () => {
  vi.stubGlobal('fetch',vi.fn(async () => result(502)));
  render(<SharingDialog list={{name:'Household',id:'list1'}} account="1" shares={[]} close={vi.fn()} />);
  field('Email address',owned.email); click('Send invitation');
  await screen.findByText(/could not be delivered/);
  expect(screen.getByLabelText('Email address').value).toBe(owned.email);
});

test('collaborators create, edit, prioritize, complete, reopen and delete shared tasks', async () => {
  let snapshot={ revision:1, tasks:[] };
  const writes = [];
  vi.stubGlobal('fetch', vi.fn(async (_url, options) => {
    if (options.method === 'PUT') {
      const {revision,tasks} = JSON.parse(options.body);
      expect(revision).toBe(snapshot.revision); writes.push(tasks);
      snapshot={ revision:revision+1, tasks };
    }
    return Response.json(snapshot);
  }));
  render(<SharedTasks share={received} account="2" />);
  await screen.findByText('This list is empty.');
  field('Task title','Milk'); click('Add task');
  await screen.findByRole('button',{name:'Milk'});
  click('Priority for Milk'); await waitFor(() => expect(snapshot.tasks[0].priority).toBe(true));
  click('Milk'); field('Task name','Oat milk'); field('Notes','Unsweetened'); click('Save changes');
  await screen.findByRole('button',{name:'Oat milk'});
  fireEvent.click(screen.getByRole('checkbox',{name:'Complete Oat milk'}));
  await screen.findByRole('checkbox',{name:'Reopen Oat milk'});
  fireEvent.click(screen.getByRole('checkbox',{name:'Reopen Oat milk'}));
  await screen.findByRole('checkbox',{name:'Complete Oat milk'});
  click('Oat milk'); click('Delete task'); click('Cancel'); click('Delete task'); click('Delete task');
  await screen.findByText('This list is empty.');
  expect(writes).toHaveLength(6);
});

test('recurring completions and conflicts retain the latest shared data', async () => {
  const old=createTask({id:'old',title:'Water',listId:'list1',completedAt:1,successorId:'next'});
  const next=createTask({id:'next',title:'Next',listId:'list1'});
  let snapshot={revision:2,tasks:[old,next]}, status=200;
  vi.stubGlobal('fetch',vi.fn(async (_url,options) => {
    if(status !== 200) return result(status);
    if(options.method==='PUT') snapshot={revision:3,tasks:JSON.parse(options.body).tasks};
    return Response.json(snapshot);
  }));
  render(<SharedTasks share={received} account="2" />);
  const check=await screen.findByRole('checkbox',{name:'Reopen Water'});
  fireEvent.click(check); click('Cancel'); fireEvent.click(check); click('Reopen task');
  await screen.findByRole('checkbox',{name:'Complete Water'});
  click('Water'); field('Task name','Draft');
  snapshot={revision:4,tasks:[{...old,title:'Changed elsewhere'}]};
  await act(async()=>fireEvent.focus(window));
  click('Save changes'); await screen.findByText(/This task changed/); click('Close dialog');
  fireEvent.click(screen.getByRole('checkbox',{name:'Reopen Changed elsewhere'}));
  await screen.findByText(/Only the latest/);
  status=409; field('Task title','Retry'); click('Add task');
  await screen.findByText(/Review the latest version/);
  status=404; await act(async()=>fireEvent.focus(window));
  expect(screen.queryByRole('checkbox')).toBeNull();
});

test('a temporary catalog failure is shown and cleared on retry', async () => {
  let online=false;
  vi.stubGlobal('fetch',vi.fn(async url => {
    if (url === '/api/session') return Response.json({ sharing:true, account:{id:'2'}, providers:[] });
    if (url === '/api/workspace') return Response.json({revision:1,workspace:emptyWorkspace()});
    return online ? Response.json([received]) : result(503);
  }));
  render(<Root />);
  await screen.findByRole('alert');
  online=true;
  await act(async()=>fireEvent.focus(window));
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByRole('button',{name:'Household (shared list)'})).toBeTruthy();
});
