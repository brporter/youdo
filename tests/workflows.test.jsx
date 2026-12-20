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
const dialogButton = (title, name) => within(screen.getByRole('dialog', { name: title })).getByRole('button', { name });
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
  fireEvent.click(dialogButton('Remove step?', 'Cancel'));
  expect(input('Step 2').value).toBe('Book');
  click('Remove step 2');
  fireEvent.click(dialogButton('Remove step?', 'Remove step'));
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
  expect(data().tasks).toHaveLength(2);
  fireEvent.click(dialogButton('Delete task?', 'Cancel'));
  expect(input('Task name').value).toBe('First');
  click('Delete task');
  fireEvent.click(dialogButton('Delete task?', 'Delete task'));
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
  expect(screen.getByRole('heading', { name: 'Destination' })).toBeTruthy();
  click('Undo');
  click('Manage lists and groups');
  click('Edit group');
  click('Ungroup lists');
  fireEvent.click(dialogButton('Ungroup lists?', 'Cancel'));
  expect(data().groups[0].name).toBe('Shared');
  click('Ungroup lists');
  fireEvent.click(dialogButton('Ungroup lists?', 'Ungroup lists'));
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
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(document.activeElement).toBe(input('Search all tasks'));
  expect(screen.getByRole('heading', { name: 'Search' })).toBeTruthy();
  field('Search all tasks', 'absent');
  expect(screen.getByText('No matching tasks')).toBeTruthy();
  click('Clear search');
  fireEvent.keyDown(input('Search tasks'), { key: 'Enter' });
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
  await screen.findByText('1 task, 0 lists, 0 groups');
  click('Cancel import');
  expect(data()).toEqual(emptyWorkspace());
  await importFile(backup);
  click('Import tasks');
  await screen.findByText('Workspace imported.');
  await importFile(backup);
  click('Import tasks');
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
  click('Suggestions');
  const signOut = button('Sign Out');
  fetch.mockImplementationOnce(async () => new Response(null, { status: 503 }));
  fireEvent.click(signOut);
  expect(signOut.disabled).toBe(true);
  await screen.findByText('Could not sign out. Try again.');
  expect(signOut.disabled).toBe(false);
  fireEvent.click(signOut);
  await waitFor(() => expect(screen.queryByText('Sign Out')).toBeNull());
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
  field('List name', 'Tentative name');
  click('Delete list');
  field('What should happen to the task?', '');
  fireEvent.click(dialogButton('Delete a', 'Cancel'));
  expect(data().tasks.map((t) => t.id)).toEqual(['old', 'keep']);
  expect(input('List name').value).toBe('Tentative name');
  click('Delete list');
  field('What should happen to the task?', '');
  click('Delete list');
  expect(data().tasks).toHaveLength(2);
  click('Cancel');
  click('Delete list');
  click('Delete list and tasks');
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
  click('Import tasks');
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
  render(<Root />);
  await screen.findByText('Couldn’t check your sign-in');
  expect(fetch).toHaveBeenCalledTimes(1);
  click('Try again');
  await screen.findByRole('heading', { name: 'Today' });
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

test('dropping a task saves its manual order to the account and restores it after a fresh load', async () => {
  const workTask = id => task(id, { listId: 'work' });
  let remote = {
    revision: 1,
    workspace: {
      tasks: [workTask('A'), task('inbox-task'), workTask('B'), workTask('C')],
      lists: [list('work', 'Work')],
      groups: [],
    },
  };
  fetch.mockImplementation(async (url, options) => {
    if (url === '/api/session') return Response.json({ account: { id: '7' }, providers: [] });
    if (options.method === 'PUT') {
      const body = JSON.parse(options.body);
      expect(body.baseRevision).toBe(remote.revision);
      remote = { revision: remote.revision + 1, workspace: body.workspace };
    }
    return Response.json(remote);
  });
  const rowTitles = () => [...document.querySelectorAll('.task-title > span:first-child')].map(el => el.textContent);
  await start();
  fireEvent.click(await screen.findByRole('button', { name: 'Work' }));

  // jsdom has no layout. Supply three row rectangles for the real drag sensor to hit-test.
  const measure = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function () {
    if (!this.matches('.task-row')) return measure.call(this);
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
  await waitFor(() => expect(remote.workspace.tasks.map(item => item.id)).toEqual(['B', 'inbox-task', 'C', 'A']));
  field('Sort tasks', 'title');
  expect(rowTitles()).toEqual(['A', 'B', 'C']);
  expect(screen.queryByRole('button', { name: 'Reorder A' })).toBeNull();
  field('Sort tasks', 'manual');
  expect(rowTitles()).toEqual(['B', 'C', 'A']);

  cleanup();
  localStorage.clear();
  await start();
  fireEvent.click(await screen.findByRole('button', { name: 'Work' }));
  expect(rowTitles()).toEqual(['B', 'C', 'A']);
});

test('matching tasks offer Edit and Delete, and only the confirmed match is removed', async () => {
  const first = task('a', { title: 'Review', notes: 'First copy' });
  const second = task('b', { title: 'Review', notes: 'Second copy' });
  guest.write({ ...emptyWorkspace(), tasks: [first, second] });
  await start();
  click('Inbox');
  field('Task title', 'Rev');
  const matches = within(screen.getByRole('list', { name: 'Matching tasks' }));
  const [firstRow, secondRow] = matches.getAllByRole('listitem').map(row => within(row));
  fireEvent.click(firstRow.getByRole('button', { name: /Edit/ }));
  field('Notes', 'Unsaved first copy');
  const removeSecond = secondRow.getByRole('button', { name: 'Delete Review' });
  fireEvent.click(removeSecond);
  const dialog = screen.getByRole('dialog', { name: 'Delete task?' });
  expect(dialog.tagName).toBe('DIALOG');
  expect(dialog.open).toBe(true);
  expect(dialog.textContent).toContain('Review');
  expect(document.activeElement).toBe(within(dialog).getByText('Cancel'));
  fireEvent(dialog, new Event('cancel', { cancelable: true }));
  expect(data().tasks).toEqual([first, second]);
  expect(input('Task title').value).toBe('Rev');

  fireEvent.click(removeSecond);
  vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => { throw new Error('Quota'); });
  fireEvent.click(dialogButton('Delete task?', 'Delete task'));
  expect(within(screen.getByRole('dialog')).getByRole('alert').textContent).toContain('could not be saved');
  expect(data().tasks).toEqual([first, second]);
  fireEvent.click(dialogButton('Delete task?', 'Delete task'));
  expect(data().tasks).toEqual([first]);
  expect(matches.getAllByRole('listitem')).toHaveLength(1);
  expect(input('Task title').value).toBe('Rev');
  expect(input('Notes').value).toBe('Unsaved first copy');
  click('Undo');
  expect(data().tasks).toEqual([first, second]);
});

test('developer sign-in stages guest tasks and merges them into the account workspace', async () => {
  const browserTask = task('merge-test', { title: 'Browser task' });
  const accountTask = task('merge-test', { title: 'Account task' });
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
  let workspace = { ...emptyWorkspace(), tasks: [accountTask] };
  fetch.mockImplementation(async (url, options) => {
    if (url === '/api/session') {
      return Response.json({ account: { id: '42', provider: 'development' }, providers: [], developmentLogin: true });
    }
    if (options.method === 'PUT') {
      workspace = JSON.parse(options.body).workspace;
      return Response.json({ revision: 2, workspace });
    }
    return Response.json({ revision: 1, workspace });
  });
  await start();
  await screen.findByText(/Conflicting versions were kept as copies/);
  expect(workspace.tasks.map((item) => item.title)).toEqual(['Account task', 'Browser task (from this browser)']);
  expect(data()).toEqual(emptyWorkspace());
  expect(sessionStorage.getItem('youdo.pending-sign-in')).toBeNull();
});

test('task drafts survive navigation and confirmed step removal is saved immediately', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('entry', { steps: [{id:'first', title:'Pack', done:false}] })] });
  await start();
  click('Inbox');
  click(/entry.*steps/);
  field('Task name', 'Edited');
  click('Add to Today');
  click('Remove step 1');
  fireEvent.click(dialogButton('Remove step?', 'Remove step'));
  expect(data().tasks[0].steps).toEqual([]);
  click('Back to list');
  click('Today');
  click(/entry.*Inbox/);
  expect(input('Task name').value).toBe('Edited');
  click('Save changes');
  expect(data().tasks[0].title).toBe('Edited');
  field('Task name', 'Discard this');
  click('Discard edits');
  expect(input('Task name').value).toBe('Edited');
});

test('details can reorder completed tasks in a manual list', async () => {
  guest.write({ ...emptyWorkspace(), lists:[list('work')], tasks:['one','two'].map(id => task(id, { listId:'work', completedAt:1 })) });
  await start();
  click('work');
  click(/Completed 2/);
  click('two');
  click('Move up');
  expect(data().tasks.map(task => task.id)).toEqual(['two','one']);
});

test('a valid large workspace backup can be restored', async () => {
  const notes = 'a'.repeat(4_000_000);
  const backup = { ...emptyWorkspace(), tasks: [task('large', { notes })] };
  await start();
  click('Data settings');
  await user().upload(input('Import workspace'), new File([JSON.stringify(backup, null, 2)], 'youdo-workspace.json', { type: 'application/json' }));
  click('Import tasks');
  await screen.findByText('Workspace imported.');
  expect(data().tasks[0].notes.length).toBe(notes.length);
});

test('step edits merge against current storage and report a same-step conflict', async () => {
  const first = { id: 'a', title: 'First', done: false };
  const second = { id: 'b', title: 'Second', done: false };
  guest.write({ ...emptyWorkspace(), tasks: [task('entry', { steps: [first] })] });
  await start();
  click('Inbox');
  click(/entry.*steps/);
  field('Step 1', 'Local edit');
  const writeSteps = steps => guest.write({ ...data(), tasks: [{ ...data().tasks[0], steps }] });
  writeSteps([first, second]);
  click('Save changes');
  expect(data().tasks[0].steps).toEqual([{ ...first, title: 'Local edit' }, second]);
  field('Step 1', 'Draft');
  writeSteps([{ ...first, title: 'Other edit' }, second]);
  click('Save changes');
  expect(screen.getByRole('alert').textContent).toMatch(/step changed elsewhere/);
  expect(input('Step 1').value).toBe('Draft');
  expect(data().tasks[0].steps[0].title).toBe('Other edit');
});

test('detail ordering rechecks the latest sort mode before moving a task', async () => {
  guest.write({ ...emptyWorkspace(), lists: [list('work')], tasks: ['one','two'].map(id => task(id, { listId: 'work' })) });
  await start();
  click('work');
  click('one');
  guest.write({ ...data(), lists: [{ ...list('work'), sort: 'title' }] });
  click('Move down');
  expect(data().tasks.map(task => task.id)).toEqual(['one','two']);
});

test('settings and toolbar share logout pending state and show errors at the initiating control', async () => {
  let finish;
  fetch.mockImplementation(url => {
    if (url === '/api/session') return Promise.resolve(Response.json({ account: { id: '7' }, providers: [] }));
    if (url === '/auth/logout') return new Promise(resolve => { finish = resolve; });
    return Promise.resolve(Response.json({ revision: 0, workspace: emptyWorkspace() }));
  });
  await start();
  const toolbar = button('Sign Out');
  click('Data settings');
  const settings = dialogButton('Data settings', 'Sign Out');
  fireEvent.click(settings);
  expect(settings.disabled).toBe(true);
  expect(toolbar.disabled).toBe(true);
  fireEvent.click(settings);
  expect(fetch.mock.calls.filter(([url]) => url === '/auth/logout')).toHaveLength(1);
  await act(async () => finish(new Response(null, { status: 503 })));
  expect(within(screen.getByRole('dialog')).getByRole('alert').textContent).toMatch(/Could not sign out/);
  expect(toolbar.disabled).toBe(false);
});

test('reopening a completed match keeps the input, targets its ID and supports undo', async () => {
  const open = task('open', { title: 'Review', listId: 'work' });
  const done = task('done', { title: 'Review', listId: 'work', completedAt: 0 });
  guest.write({ ...emptyWorkspace(), lists: [list('work')], tasks: [open, done] });
  await start();
  click('work');
  field('Task title', 'Rev');
  const matches = within(screen.getByRole('list', { name: 'Matching tasks' }));
  expect(matches.getAllByRole('button', { name: 'Reopen Review' })).toHaveLength(1);
  fireEvent.click(matches.getByRole('button', { name: 'Reopen Review' }));
  expect(data().tasks).toEqual([open, { ...done, completedAt: null }]);
  expect(matches.queryByText('Completed')).toBeNull();
  expect(matches.queryByRole('button', { name: 'Reopen Review' })).toBeNull();
  expect(input('Task title').value).toBe('Rev');
  click('Undo');
  expect(data().tasks).toEqual([open, done]);
  expect(matches.getByRole('button', { name: 'Reopen Review' })).toBeTruthy();
});

test('reopening a recurring match requires confirmation before removing its successor', async () => {
  const original = task('original', { title: 'Water plants', completedAt: 1, successorId: 'next', repeat: 'daily', due: '2030-01-01' });
  const next = task('next', { title: 'Water plants', repeat: 'daily', due: '2030-01-02' });
  guest.write({ ...emptyWorkspace(), tasks: [original, next] });
  await start();
  click('Inbox');
  field('Task title', 'plants');
  click('Reopen Water plants');
  fireEvent.click(dialogButton('Reopen repeating task?', 'Cancel'));
  expect(data().tasks).toEqual([original, next]);
  click('Reopen Water plants');
  fireEvent.click(dialogButton('Reopen repeating task?', 'Reopen task'));
  expect(data().tasks).toEqual([{ ...original, completedAt: null, successorId: null }]);
  expect(input('Task title').value).toBe('plants');
});

test('sidebar actions edit and delete a grouped list while another list stays open', async () => {
  guest.write({ groups: [{ id: 'g', name: 'Group' }], lists: [
    list('a', 'First'), { ...list('b', 'Second'), groupId: 'g' },
  ], tasks: [task('keep', { listId: 'a' }), task('move', { listId: 'b' })] });
  await start();
  click('First');
  click('Options for Second');
  fireEvent.keyDown(button('Edit list'), { key: 'Escape' });
  expect(document.activeElement).toBe(button('Options for Second'));
  click('Options for Second');
  fireEvent.pointerDown(button('First'));
  expect(screen.queryByRole('button', { name: 'Edit list' })).toBeNull();
  click('Options for Second');
  click('Edit list');
  expect(input('List name').value).toBe('Second');
  field('List name', 'Renamed'); click('Save changes');
  click('Options for Renamed'); click('Delete list');
  fireEvent.click(dialogButton('Delete Renamed', 'Cancel'));
  expect(data().lists).toHaveLength(2);
  click('Options for Renamed'); click('Delete list');
  fireEvent.click(dialogButton('Delete Renamed', 'Delete list'));
  expect(data().lists.map(l => l.id)).toEqual(['a']);
  expect(data().tasks.map(t => t.listId)).toEqual(['a', 'inbox']);
  expect(screen.getByRole('heading', { name: 'First' })).toBeTruthy();
});

test('completed tasks can be planned and flagged from details', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('Report', { completedAt: 123 })] });
  await start();
  click('Completed');
  click(/^Report/);
  click('Add to Today');
  fireEvent.click(input('Priority'));
  click('Save changes');
  expect(data().tasks[0]).toMatchObject({ priority: true, selectedDate: dateKey(), completedAt: 123 });
});

test('signed-in users can move reviewed browser tasks without signing in again', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('Local')] });
  const account = { id: '42', provider: 'microsoft' };
  fetch.mockImplementation(async path => path === '/api/session'
    ? Response.json({ account, providers: ['microsoft'] })
    : Response.json({ revision: 1, workspace: emptyWorkspace() }));
  await start();
  click('Data settings');
  click('Add device tasks to account');
  click('Cancel transfer');
  expect(guest.read().workspace.tasks).toHaveLength(1);
  click('Add device tasks to account');
  click('Add tasks');
  await waitFor(() => expect(workspaceStorage(account.id).read().workspace.tasks[0]?.title).toBe('Local'));
});

test('conflicting backups leave local tasks intact', async () => {
  guest.write({ ...emptyWorkspace(), tasks: [task('existing')] });
  await start();
  click('Data settings');
  const backup = { ...emptyWorkspace(), tasks: [task('existing', { title: 'Other' })] };
  await user().upload(input('Import workspace'), new File([JSON.stringify(backup)], 'other.json', { type: 'application/json' }));
  click('Import tasks');
  await screen.findByText(/Some imported records differ/);
  expect(data().tasks[0].title).toBe('existing');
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

test('browser reminders open their task and close on dismissal', async () => {
  const close = vi.fn();
  const alerts = [];
  vi.stubGlobal('Notification', class {
    static requestPermission = async () => 'granted';
    static permission = 'granted';
    constructor(title, options) {
      this.close = close;
      alerts.push({ notification: this, title, options });
    }
  });
  vi.spyOn(window, 'focus').mockImplementation(() => {});
  vi.useFakeTimers({ toFake: ['Date'] });
  const now = Date.now();
  guest.write({ ...emptyWorkspace(), tasks: [task('t1', { title: 'Private', reminder: now + 1000 })] });
  await start();
  click(/^Data settings/);
  click('Enable browser reminders');
  await screen.findByText('Disable browser reminders');
  click('Done');
  vi.setSystemTime(now + 2000);
  fireEvent.focus(window);
  expect(alerts).toHaveLength(1);
  expect(JSON.stringify(alerts)).not.toContain('Private');
  act(() => alerts[0].notification.onclick());
  expect(input('Task name').value).toBe('Private');
  click('Back to list');
  click('Dismiss reminder for Private');
  expect(close).toHaveBeenCalled();
  click(/^Data settings/);
  click('Disable browser reminders');
  await screen.findByText('Enable browser reminders');
});

test('deletion requires identity confirmation and clears only the deleted account', async () => {
  const account = { id: '42', provider: 'apple' };
  const saved = workspaceStorage(account.id);
  saved.write({ ...emptyWorkspace(), tasks: [task('Private')] });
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
  expect(saved.read().workspace.tasks).toHaveLength(1);
  click('Done');
  completed = true;
  click(/^Data settings/);
  click('Check deletion status');
  await screen.findByText(/Account deleted.*Apple/);
  expect(fetch).toHaveBeenCalledWith(endpoint + '/' + receipt.id, expect.objectContaining({
    headers: { 'X-YouDo-Deletion-Claim': receipt.claim },
  }));
  expect(saved.read().workspace).toEqual(emptyWorkspace());
  expect(data().tasks[0].title).toBe('Local');
  expect(button('Sign In')).toBeTruthy();
});

test('notification errors keep in-app reminders available', async () => {
  const request = vi.fn().mockRejectedValueOnce(new Error()).mockResolvedValueOnce('denied').mockResolvedValue('granted');
  vi.stubGlobal('Notification', class {
    static requestPermission = request;
    static permission = 'granted';
    constructor() { throw new Error('unsupported'); }
  });
  vi.useFakeTimers({ toFake: ['Date'] });
  const now = Date.now();
  guest.write({ ...emptyWorkspace(), tasks: [task('Alert', { reminder: now + 1000 })] });
  await start();
  click('Data settings');
  click('Enable browser reminders');
  await screen.findByText(/Could not update reminders/);
  click('Enable browser reminders');
  await screen.findByText(/Allow notifications/);
  click('Enable browser reminders');
  await screen.findByText('Disable browser reminders');
  vi.setSystemTime(now + 2000);
  fireEvent.focus(window);
  await screen.findByText(/only supports reminders/);
  click('Done');
  expect(button('Dismiss reminder for Alert')).toBeTruthy();
});

test('blocked notification preferences do not prevent opening the workspace', async () => {
  const original = Storage.prototype.getItem;
  vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (key) {
    if (key.endsWith('.notifications')) { throw new Error('blocked'); }
    return original.call(this, key);
  });
  await start();
  expect(button('Data settings')).toBeTruthy();
});
