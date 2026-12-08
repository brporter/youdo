// @vitest-environment jsdom
import './dialog-environment.js';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Root } from '../src/main';
import { createTask, dateKey, emptyWorkspace, workspaceStorage } from '../src/tasks.js';

const guest = workspaceStorage();
const user = () => userEvent.setup();
const button = (name) => screen.getByRole('button', { name, exact: true });
const input = (name) => screen.getByLabelText(name, { exact: true });
const click = (name) => fireEvent.click(button(name));
const field = (name, value) => fireEvent.change(input(name), { target: { value } });
const data = () => guest.read().workspace;
const task = (id, fields = {}) => createTask({ id, title: id, ...fields });
const list = (id, name = id) => ({ id, name, groupId: '', sort: 'manual' });
async function start() {
  render(<Root />);
  await screen.findByRole('heading', { name: 'Today' });
}
beforeEach(() => {
  window.history.replaceState(null, '', '/');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => Response.json({ account: null, providers: [] })),
  );
});
afterEach(() => {
  cleanup();
  localStorage.clear();
  sessionStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

test('capture, edit, plan, reorder, complete a series, reopen, delete and undo', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(new Date('2029-06-10T12:00:00'));
  await start();
  click('New list');
  field('List name', 'Work');
  click('Create list');
  field('Task title', 'First');
  click('Add task');
  field('Task title', 'Second');
  click('Add task');
  field('Task title', 'Fir');
  click(/First.*Edit/);
  field('Due date', '2030-01-31');
  field('Repeat', 'monthly');
  field('Reminder', '2030-01-30T12:30');
  field('Notes', 'Travel');
  field('New step', 'Pack');
  click('Add step');
  field('Step 1', 'Pack bag');
  fireEvent.click(input('Complete step Pack bag'));
  field('New step', 'Book');
  fireEvent.keyDown(input('New step'), { key: 'Enter' });
  click('Remove step 2');
  field('New step', 'Reserve');
  click('Save changes');
  expect(data().tasks[0].steps.map((s) => [s.title, s.done])).toEqual([
    ['Pack bag', true],
    ['Reserve', false],
  ]);
  click('Move down');
  expect(data().tasks[1].title).toBe('First');
  click('Move up');
  click('Add to Today');
  click('Back to list');
  click('Today');
  expect(button(/First.*Work/)).toBeTruthy();
  click('Upcoming');
  fireEvent.click(input('Complete First'));
  expect(data().tasks.map((t) => t.due)).toEqual(['2030-01-31', '2030-02-28', '']);
  click('Undo');
  expect(data().tasks).toHaveLength(2);
  fireEvent.click(input('Complete First'));
  click('Completed');
  fireEvent.click(input('Reopen First'));
  click('Reopen task');
  expect(data().tasks[0].completedAt).toBeNull();
  click('Today');
  click(/First.*Work/);
  click('Remove from Today');
  click('Delete task');
  expect(data().tasks).toHaveLength(1);
  click('Undo');
  expect(data().tasks).toHaveLength(2);
});

test('group and list management preserves destination tasks with imported list identifiers', async () => {
  guest.write({
    tasks: [task('one', { listId: 'old' })],
    groups: [{ id: 'old', name: 'Group' }],
    lists: [
      list('delete', 'Destination'),
      list('constructor', 'Constructor'),
      { ...list('old', 'Source'), groupId: 'old' },
    ],
  });
  await start();
  click('Constructor');
  expect(screen.getByText('This list is empty')).toBeTruthy();
  click('Manage lists and groups');
  click('Edit group');
  expect(input('Group name').value).toBe('Group');
  field('Group name', 'Shared');
  click('Save changes');
  click('Shared');
  click('Shared');
  click('Source');
  click('List options');
  click('Edit list');
  click('Delete list');
  field('What should happen to the task?', 'delete');
  click('Delete list');
  expect(data().tasks[0].listId).toBe('delete');
  click('Undo');
  click('Manage lists and groups');
  click('Edit group');
  click('Ungroup lists');
  expect(data().lists.every((l) => !l.groupId)).toBe(true);
  click('Manage lists and groups');
  click('New group');
  field('Group name', 'Team');
  click('Create group');
  click('Source');
  click('List options');
  click('Move list up');
  click('Move list down');
  click('Edit list');
  field('Group', data().groups[0].id);
  click('Save changes');
  field('Sort tasks', 'priority');
  expect(data().lists.find((l) => l.name === 'Source')).toMatchObject({
    groupId: data().groups[0].id,
    sort: 'priority',
  });
});

test('suggestions, reminders, drawer, search, priority and completed sections', async () => {
  guest.write({
    ...emptyWorkspace(),
    tasks: [task('follow', { title: 'Follow up', priority: true, reminder: 0, notes: '#tag' })],
  });
  await start();
  fireEvent.click(await screen.findByRole('button', { name: 'Dismiss reminder for Follow up' }));
  click('Suggestions');
  click('Add Follow up to Today');
  expect(screen.getByText('No suggestions right now.')).toBeTruthy();
  fireEvent.keyDown(document.querySelector('.workspace'), { key: 'Escape' });
  click('Priority for Follow up');
  expect(data().tasks[0].priority).toBe(false);
  fireEvent.click(input('Complete Follow up'));
  click(/Completed 1/);
  fireEvent.click(input('Reopen Follow up'));
  click('Lists');
  const drawer = within(screen.getByRole('dialog'));
  fireEvent.change(drawer.getByLabelText('Search tasks'), { target: { value: '#TAG' } });
  fireEvent.keyDown(drawer.getByLabelText('Search tasks'), { key: 'Enter' });
  expect(screen.getByRole('heading', { name: 'Search' })).toBeTruthy();
  field('Search all tasks', 'absent');
  expect(screen.getByText('No matching tasks')).toBeTruthy();
  click('Clear search');
  click('Priority');
  field('Task title', 'New flag');
  click('Capture options');
  field('Due date', dateKey());
  click('Add task');
  expect(data().tasks.at(-1).priority).toBe(true);
});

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
  await act(async () => finish(Response.json({ account: null, providers: ['google', 'unknown', 'apple'] })));
  const link = screen.getByRole('link', { name: 'Sign in with Google' });
  expect(link.getAttribute('href')).toBe('/auth/google/start');
  link.addEventListener('click', (event) => event.preventDefault(), { once: true });
  fireEvent.click(link);
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBe('yes');
  click('Continue without signing in');
  await waitFor(() => expect(document.activeElement).toBe(input('Task title')));
  expect(localStorage.getItem('youdo.continue-as-guest')).toBe('yes');
  click('Sign in');
  click('Close dialog');
});

test('corrupt local storage reports a load error and cannot be overwritten by capture', async () => {
  const invalid = JSON.stringify({ tasks: [{}], lists: [], groups: [] });
  localStorage.setItem(guest.key, invalid);
  await start();
  expect(screen.getByText(/saved tasks could not be loaded/)).toBeTruthy();
  field('Task title', 'Draft');
  click('Add task');
  expect(input('Task title').value).toBe('Draft');
  expect(screen.getByText(/Changes could not be saved/)).toBeTruthy();
  expect(localStorage.getItem(guest.key)).toBe(invalid);
});

test('backup import, duplicate import, and schema errors', async () => {
  await start();
  click('Data settings');
  const importFile = async (data) =>
    user().upload(input('Import workspace'), new File([data], 'backup.json', { type: 'application/json' }));
  const backup = JSON.stringify({ ...emptyWorkspace(), tasks: [task('imported')] });
  await importFile(backup);
  await screen.findByText('Workspace imported.');
  await importFile(backup);
  await screen.findByText('This backup is already in your workspace.');
  await importFile('{');
  await screen.findByText('Choose a valid YouDo JSON backup.');
  await importFile('{}');
  await screen.findByText('Choose a YouDo workspace backup.');
  click('Done');
  expect(data().tasks[0].title).toBe('imported');
});

test('guest transfer, sync notices, sign out and session expiration', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('guest')] });
  window.history.replaceState(null, '', '/?auth=complete');
  sessionStorage.setItem('youdo.pending-sign-in', 'yes');
  let remote = { workspace: emptyWorkspace(), revision: 0 };
  fetch.mockImplementation(async (url, opts) => {
    if (url === '/api/session') return Response.json({ account: { id: '42' }, providers: ['google'] });
    if (url === '/auth/logout') return new Response(null, { status: 204 });
    if (opts.method === 'PUT') remote = { workspace: JSON.parse(opts.body).workspace, revision: 1 };
    return Response.json(remote);
  });
  await start();
  await screen.findByText(/tasks from this browser were added/);
  click('Dismiss import message');
  expect(data()).toEqual(emptyWorkspace());
  expect(window.location.search).toBe('');
  click('Data settings');
  click('Sign out');
  await waitFor(() => expect(screen.queryByText('Sign out')).toBeNull());
  expect(workspaceStorage('42').read().workspace.tasks[0].title).toBe('guest');
});

test('external storage events refresh the active list and preserve a newer edit during undo', async () => {
  const item = task('item', { listId: 'work' });
  guest.write({ tasks: [item], lists: [list('work')], groups: [] });
  await start();
  click('work');
  fireEvent.click(input('Complete item'));
  guest.write({ ...emptyWorkspace(), tasks: [task('new')] });
  click('Undo');
  expect(
    screen.getByText('Undo is no longer available because the workspace changed.', {
      selector: '.toast span',
    }),
  ).toBeTruthy();
  fireEvent(window, new StorageEvent('storage', { key: guest.key }));
  expect(screen.getByRole('heading', { name: 'Inbox' })).toBeTruthy();
  click('Dismiss message');
  localStorage.setItem(guest.key, 'broken');
  fireEvent(window, new StorageEvent('storage', { key: guest.key }));
  expect(screen.getByRole('alert').textContent).toContain('could not be loaded');
});

test('failed sign-in clears pending transfer and static or offline hosting still supports guest capture', async () => {
  window.history.replaceState(null, '', '/?auth=failed');
  sessionStorage.setItem('youdo.pending-sign-in', 'yes');
  fetch.mockResolvedValueOnce(new Response('<html>'));
  await start();
  expect(screen.getByRole('alert').textContent).toContain('Sign-in failed');
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBeNull();
  cleanup();
  fetch.mockRejectedValueOnce(new Error('offline'));
  await start();
  field('Task title', 'Offline');
  click('Capture options');
  fireEvent.click(input('Mark as priority'));
  click('Add task');
  expect(data().tasks[0].priority).toBe(true);
});

test('stale recurring reopen confirmation leaves the changed successor intact', async () => {
  const original = task('first', { completedAt: 1, successorId: 'next' });
  guest.write({ ...emptyWorkspace(), tasks: [original, task('next')] });
  await start();
  click('Completed');
  fireEvent.click(input('Reopen first'));
  guest.write({ ...emptyWorkspace(), tasks: [original, task('next', { completedAt: 2 })] });
  click('Reopen task');
  expect(data().tasks).toHaveLength(2);
  click('Cancel');
  fireEvent(window, new StorageEvent('storage', { key: guest.key }));
  fireEvent.click(input('Reopen first'));
  expect(screen.getByText(/Only the latest occurrence/, { selector: '.toast span' })).toBeTruthy();
});

test('sync conflicts can be resolved, queued checks detect session expiry and preserve private storage', async () => {
  const account = workspaceStorage('42');
  const base = { ...emptyWorkspace(), tasks: [task('t')] };
  account.write({ ...base, tasks: [task('t', { notes: 'local' })] }, { revision: 1, base });
  const remote = { revision: 2, workspace: { ...base, tasks: [task('t', { notes: 'remote' })] } };
  fetch.mockImplementation(async (url) =>
    url === '/api/session' ? Response.json({ account: { id: '42' }, providers: [] }) : Response.json(remote),
  );
  await start();
  fireEvent.click(await screen.findByText('Resolve conflict'));
  click('Use server version');
  await screen.findByText('Your lists and tasks are saved to your account.');
  expect(account.read().workspace.tasks[0].notes).toBe('remote');
  let settle;
  fetch
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          settle = resolve;
        }),
    )
    .mockResolvedValueOnce(new Response(null, { status: 401 }));
  fireEvent(window, new Event('focus'));
  fireEvent(window, new Event('online'));
  await act(async () => settle(Response.json(remote)));
  expect(await screen.findByText(/Your session ended/)).toBeTruthy();
  expect(data().tasks).toHaveLength(0);
});

test('undo write failures preserve recovery and reminder delivery retries after a storage failure', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('item', { selectedDate: dateKey() })] });
  await start();
  fireEvent.click(input('Complete item'));
  const set = vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => {
    throw new Error('quota');
  });
  click('Undo');
  expect(screen.getByRole('alert').textContent).toContain('could not be saved');
  click('Undo');
  expect(data().tasks[0].completedAt).toBeNull();
  guest.write({ ...emptyWorkspace(), tasks: [task('alarm', { reminder: 1 })] });
  set.mockImplementationOnce(() => {
    throw new Error('quota');
  });
  fireEvent(window, new StorageEvent('storage', { key: guest.key }));
  expect(screen.getByText(/Reminder status could not be saved/)).toBeTruthy();
  fireEvent(window, new StorageEvent('storage', { key: guest.key }));
  click('alarm');
  expect(input('Task name').value).toBe('alarm');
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
      : Response.json({ revision: 0, workspace: emptyWorkspace() }),
  );
  await start();
  expect(await screen.findByText(/Your lists could not be added/)).toBeTruthy();
  expect(data().tasks[0].id).toBe('local');
});

test('list deletion can explicitly discard tasks; dialog cancel leaves them intact', async () => {
  guest.write({ tasks: [task('old', { listId: 'a' }), task('keep')], lists: [list('a')], groups: [] });
  await start();
  click('Lists');
  fireEvent(screen.getByRole('dialog'), new Event('cancel', { cancelable: true }));
  click('a');
  click('List options');
  click('Edit list');
  click('Manage lists');
  click('Edit list');
  click('Delete list');
  field('What should happen to the task?', '');
  click('Delete list');
  expect(data().tasks.map((t) => t.id)).toEqual(['keep']);
  click('Manage lists and groups');
  fireEvent.click(within(screen.getByRole('dialog')).getByText('New list'));
  click('Cancel');
  click('Inbox');
  click('keep');
  field('Task name', 'new title');
  field('List', 'inbox');
  click('Save changes');
  expect(data().tasks[0].title).toBe('new title');
});

test('a quota error during backup import keeps the original workspace intact', async () => {
  await start();
  click('Data settings');
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => {
    throw new Error('quota');
  });
  await user().upload(
    input('Import workspace'),
    new File([JSON.stringify({ ...emptyWorkspace(), tasks: [task('x')] })], 'data.json', {
      type: 'application/json',
    }),
  );
  await screen.findByText(/Changes could not be saved/);
  expect(data()).toEqual(emptyWorkspace());
});

test('delivery while undo is available preserves the reminder on the restored workspace', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  try {
    const now = new Date('2029-06-10T12:00:00');
    vi.setSystemTime(now);
    guest.write({
      ...emptyWorkspace(),
      tasks: [task('one', { selectedDate: dateKey() }), task('alarm', { reminder: now.getTime() + 100 })],
    });
    await start();
    fireEvent.click(input('Complete one'));
    vi.setSystemTime(now.getTime() + 1000);
    fireEvent(window, new Event('focus'));
    await screen.findByRole('button', { name: 'Dismiss reminder for alarm' });
    click('Undo');
    expect(data().tasks[0].completedAt).toBeNull();
    expect(data().tasks[1].reminderDelivered).toBe(true);
  } finally {
    vi.useRealTimers();
  }
});

test('malformed session metadata cannot select the guest cache for account sync', async () => {
  fetch.mockResolvedValueOnce(Response.json({ account: { provider: 'google' }, providers: [] }));
  await start();
  expect(fetch).toHaveBeenCalledTimes(1);
  field('Task title', 'Guest');
  click('Add task');
  expect(data().tasks[0].title).toBe('Guest');
});

test('account edits are debounced and transient save feedback expires', async () => {
  let remote = { revision: 0, workspace: emptyWorkspace() };
  fetch.mockImplementation(async (url, options) => {
    if (url === '/api/session') return Response.json({ account: { id: '7' }, providers: [] });
    if (options.method === 'PUT') remote = { revision: 1, workspace: JSON.parse(options.body).workspace };
    return Response.json(remote);
  });
  await start();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  field('Task title', 'Local edit');
  click('Add task');
  expect(remote.workspace.tasks).toHaveLength(0);
  await act(async () => vi.advanceTimersByTimeAsync(450));
  expect(remote.workspace.tasks[0].title).toBe('Local edit');
  await act(async () => vi.advanceTimersByTimeAsync(4500));
  expect(screen.queryByText('Task added')).toBeNull();
});
