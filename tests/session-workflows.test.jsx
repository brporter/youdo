// @vitest-environment jsdom
import { accountTransfers } from '../src/workspaceStorage.js';
import { expect, test, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { emptyWorkspace } from '../src/tasks.js';
import { Root, server, expire, guest, button, input, click, field, data, task, list, start } from './workflow-fixtures.jsx';

test('loading protects workspace selection, then sign-in and guest choice are available', async () => {
  let finish;
  fetch.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  render(<Root />);
  expect(screen.queryByLabelText('Task title')).toBeNull();
  await act(async () => finish(Response.json({ account: null, providers: ['google', 'unknown', 'apple', 'microsoft'] })));
  const link = screen.getByRole('link', { name: 'Sign in with Google' });
  expect(link.getAttribute('href')).toBe('/auth/google/start');
  link.addEventListener('click', (event) => event.preventDefault(), { once: true });
  fireEvent.click(link);
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBe('yes');
  click('Continue without signing in');
  await waitFor(() => expect(document.activeElement).toBe(input('Task title')));
  expect(localStorage.getItem('youdo.continue-as-guest')).toBe('yes');
  click('Sign In');
  click('Close dialog');
});

test('sign-in stages guest tasks and sign-out retries', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('guest')] });
  window.history.replaceState(null, '', '/?auth=complete');
  sessionStorage.setItem('youdo.pending-sign-in', 'yes');
  fetch.mockImplementation(async (url, opts) => {
    if (url === '/api/session') { return Response.json({ account: { id: '42' }, providers: ['google'] }); }
    if (url === '/auth/logout') { return new Response(null, { status: 204 }); }
  });
  await start();
  expect(accountTransfers('42').pendingTransfer().workspace.tasks[0].title).toBe('guest');
  expect(window.location.search).toBe('');
  click('Suggestions');
  const signOut = button('Sign Out');
  fetch.mockImplementationOnce(async () => new Response(null, { status: 503 }));
  fireEvent.click(signOut);
  expect(signOut.disabled).toBe(true);
  await screen.findByText('Could not sign out. Try again.');
  expect(signOut.disabled).toBe(false);
  fireEvent.click(signOut);
  await waitFor(() => expect(screen.queryByText('Sign Out')).toBeNull());
});

test('failed sign-in clears pending transfer and static or offline hosting still supports guest capture', async () => {
  window.history.replaceState(null, '', '/?auth=failed');
  sessionStorage.setItem('youdo.pending-sign-in', 'yes');
  fetch.mockResolvedValueOnce(new Response('<html>'));
  render(<Root />);
  await screen.findByText('Couldn’t check your sign-in');
  expect(screen.getByRole('alert').textContent).toContain('Sign-in failed');
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBeNull();
  cleanup();
  fetch.mockRejectedValueOnce(new Error('offline'));
  render(<Root />);
  await screen.findByText('Couldn’t check your sign-in');
  click('Continue without signing in');
  field('Task title', 'Offline');
  click('Capture options');
  fireEvent.click(input('Mark as priority'));
  click('Add task');
  expect(data().tasks[0].priority).toBe(true);
});

test('transfer staging failure retains original guest data', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('local')] });
  window.history.replaceState(null, '', '/?auth=complete');
  sessionStorage.setItem('youdo.pending-sign-in', 'yes');
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => {
    throw new Error('quota');
  });
  fetch.mockImplementation(async (url) =>
    url === '/api/session'
      ? Response.json({ account: { id: '42' }, providers: [] })
      : new Response(null, { status: 404 }),
  );
  await start();
  expect(await screen.findByText(/Your lists could not be added/)).toBeTruthy();
  expect(data().tasks[0].id).toBe('local');
});

test('malformed session metadata cannot select the guest cache for account sync', async () => {
  fetch.mockResolvedValueOnce(Response.json({ account: { provider: 'google' }, providers: [] }));
  render(<Root />);
  await screen.findByText('Couldn’t check your sign-in');
  expect(fetch).toHaveBeenCalledTimes(1);
  click('Try again');
  await screen.findByRole('heading', { name: 'Today' });
  field('Task title', 'Guest');
  click('Add task');
  expect(data().tasks[0].title).toBe('Guest');
});

test('account edits queue immediately and stay private on expiry', async () => {
  fetch.mockResolvedValueOnce(Response.json({ account: { id: '7' }, providers: [] }));
  await start();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  field('Task title', 'Local edit');
  await act(async () => { click('Add task'); });
  await act(async () => vi.advanceTimersByTimeAsync(4500));
  expect(screen.queryByText('Task added')).toBeNull();
  expect(server.workspace.tasks[0].title).toBe('Local edit');
  act(() => expire());
  expect(data()).toEqual(emptyWorkspace());
  expect(screen.getByText(/Your session ended/)).toBeTruthy();
});

test('dropping a task saves its manual order to the account and restores it after a fresh load', async () => {
  const workTask = id => task(id, { listId: 'work' });
  server.workspace = {
      tasks: [workTask('A'), task('inbox-task'), workTask('B'), workTask('C')],
      lists: [list('work', 'Work')],
      groups: [],
  };
  fetch.mockImplementation(async () => Response.json({ account: { id: '7' }, providers: [] }));
  const rowTitles = () => [...document.querySelectorAll('.task-title > span:first-child')].map(el => el.textContent);
  await start();
  fireEvent.click(await screen.findByRole('button', { name: 'Work' }));

  // jsdom has no layout. Supply three row rectangles for the real drag sensor to hit-test.
  const measure = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function () {
    if (!this.matches('.task-row')) { return measure.call(this); }
    const index = Array.from(this.parentElement.children).indexOf(this);
    return new DOMRect(0, 60 * index, 320, 60);
  });
  const pointer = { pointerId: 1, isPrimary: true, button: 0, clientX: 16 };
  fireEvent.pointerDown(button('Reorder A'), { ...pointer, clientY: 30 });
  fireEvent.pointerMove(document, { ...pointer, clientY: 42 });
  fireEvent.pointerCancel(document, pointer);
  expect(rowTitles()).toEqual(['A', 'B', 'C']);
  fireEvent.pointerDown(button('Reorder A'), { ...pointer, clientY: 30 });
  fireEvent.pointerMove(document, { ...pointer, clientY: 42 });
  fireEvent.pointerMove(document, { ...pointer, clientY: 150 });
  expect(screen.getByText('A, position 3 of 3.')).toBeTruthy();
  fireEvent.pointerUp(document, { ...pointer, clientY: 150 });

  expect(rowTitles()).toEqual(['B', 'C', 'A']);
  await waitFor(() => expect(server.workspace.tasks.map(item => item.id)).toEqual(['B', 'inbox-task', 'C', 'A']));
  field('Sort tasks', 'title');
  expect(rowTitles()).toEqual(['A', 'B', 'C']);
  expect(screen.queryByRole('button', { name: 'Reorder A' })).toBeNull();
  await act(async () => { field('Sort tasks', 'manual'); });
  expect(rowTitles()).toEqual(['B', 'C', 'A']);

  cleanup();
  localStorage.clear();
  await start();
  // The drag sensor briefly consumes clicks after a drop.
  await waitFor(() => {
    click("Work");
    expect(rowTitles()).toEqual(["B", "C", "A"]);
  });
});

test('developer sign-in stages guest tasks for item sync', async () => {
  const browserTask = task('merge-test', { title: 'Browser task' });
  guest.write({ ...emptyWorkspace(), tasks: [browserTask] });
  localStorage.setItem('youdo.continue-as-guest', 'yes');
  fetch.mockResolvedValueOnce(Response.json({ account: null, providers: [], developmentLogin: true }));
  await start();
  click('Sign In');
  const dialog = within(screen.getByRole('dialog', { name: 'Sign in to YouDo' }));
  const developer = dialog.getByRole('button', { name: 'Sign in as developer' });
  expect(developer.form.getAttribute('action')).toBe('/auth/development');
  expect(developer.form.method).toBe('post');
  expect(dialog.getByText('Your lists and tasks from this browser will be added to your account.')).toBeTruthy();
  fireEvent.submit(developer.form);
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBe('yes');

  cleanup();
  window.history.replaceState(null, '', '/?auth=complete');
  fetch.mockImplementation(async (url, options) => {
    if (url === '/api/session') {
      return Response.json({ account: { id: '42', provider: 'development' }, providers: [], developmentLogin: true });
    }
  });
  await start();
  expect(accountTransfers('42').pendingTransfer().workspace.tasks).toEqual([browserTask]);
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBeNull();
});

test('signed-in users can move reviewed browser tasks without signing in again', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('Local')] });
  const account = { id: '42', provider: 'microsoft' };
  fetch.mockImplementation(async path => path === '/api/session'
    ? Response.json({ account, providers: ['microsoft'] })
    : new Response(null, { status: 404 }));
  await start();
  click('Data settings');
  click('Add device tasks to account');
  click('Cancel transfer');
  expect(guest.read().workspace.tasks).toHaveLength(1);
  click('Add device tasks to account');
  click('Add tasks');
  await waitFor(() => expect(accountTransfers(account.id).pendingTransfer().workspace.tasks[0]?.title).toBe('Local'));
});

test('device transfer failures preserve guest data and account settings', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('Local')] });
  fetch.mockImplementation(async path => path === '/api/session'
    ? Response.json({ account: { id: '42' }, providers: [] })
    : new Response(null, { status: 503 }));
  await start();
  click(/^Data settings/);
  click('Add device tasks to account');
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => { throw new Error('quota'); });
  click('Add tasks');
  screen.getByText(/Could not queue tasks/);
  expect(data().tasks[0].title).toBe('Local');
  click('Done');
  localStorage.setItem(guest.key, 'invalid');
  click(/^Data settings/);
  expect(screen.queryByText('Add device tasks to account')).toBeNull();
});

test('deletion requires identity confirmation and clears only the deleted account', async () => {
  const account = { id: '42', provider: 'apple' };
  const saved = accountTransfers(account.id);
  saved.stageTransfer({ ...emptyWorkspace(), tasks: [task('Private')] });
  guest.write({ ...emptyWorkspace(), tasks: [task('Local')] });
  const receipt = { id: 'a'.repeat(43), claim: 'b'.repeat(43) };
  const endpoint = '/api/v1/account-deletions';
  let completed = false;
  fetch.mockImplementation(async path => {
    if (path === '/api/session') { return Response.json({ account, providers: ['apple'] }); }
    if (path === endpoint) { return Response.json(receipt); }
    if (path === endpoint + '/' + receipt.id) { return Response.json({ completed, appleRevoked: false }); }
    return new Response(null, { status: 503 });
  });
  await start();
  click(/^Data settings/);
  click('Delete account');
  click('Cancel deletion');
  click('Delete account');
  click('Confirm identity and delete');
  const link = await screen.findByRole('link', { name: 'Continue account deletion' });
  expect(link.getAttribute('href')).toBe('/auth/delete/' + receipt.id);
  expect(fetch).toHaveBeenCalledWith(endpoint, expect.objectContaining({ method: 'POST', headers: { 'X-YouDo-Account': '42' } }));
  click('Check deletion status');
  await screen.findByText(/awaiting confirmation/);
  expect(saved.pendingTransfer().workspace.tasks).toHaveLength(1);
  click('Done');
  completed = true;
  click(/^Data settings/);
  click('Check deletion status');
  await screen.findByText(/Account deleted.*Apple/);
  expect(fetch).toHaveBeenCalledWith(endpoint + '/' + receipt.id, expect.objectContaining({
    headers: { 'X-YouDo-Deletion-Claim': receipt.claim },
  }));
  expect(saved.pendingTransfer()).toBeNull();
  expect(data().tasks[0].title).toBe('Local');
  expect(button('Sign In')).toBeTruthy();
});

test('guest selection survives refresh, stays private and falls back when deleted', async () => {
  guest.write({ ...emptyWorkspace(), lists: [list('work', 'Work')] });
  await start();
  click('Work');
  cleanup();
  render(<Root />);
  await screen.findByRole('heading', { name: 'Work' });
  cleanup();

  fetch.mockImplementationOnce(async () => Response.json({ account: { id: '7' }, providers: [] }));
  server.workspace = data();
  await start();
  cleanup();

  guest.write(emptyWorkspace());
  render(<Root />);
  await screen.findByRole('heading', { name: 'Inbox' });
  cleanup();
  render(<Root />);
  await screen.findByRole('heading', { name: 'Inbox' });
});

test('blocked tab storage still allows navigation', async () => {
  vi.stubGlobal('sessionStorage', {
    getItem() { throw Error('blocked'); },
    setItem() { throw Error('blocked'); },
    removeItem() { throw Error('blocked'); },
  });
  await start();
  click('Inbox');
  expect(screen.getByRole('heading', { name: 'Inbox' })).toBeTruthy();
  vi.unstubAllGlobals();
});
