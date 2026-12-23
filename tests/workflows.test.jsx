// @vitest-environment jsdom
import { expect, test, vi } from 'vitest';
import { act, fireEvent, screen, within } from '@testing-library/react';
import { dateKey, emptyWorkspace } from '../src/tasks.js';
import { guest, button, input, click, dialogButton, field, data, task, list, start } from './workflow-fixtures.jsx';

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
    if (url === '/api/session') { return Promise.resolve(Response.json({ account: { id: '7' }, providers: [] })); }
    if (url === '/auth/logout') { return new Promise(resolve => { finish = resolve; }); }
    return Promise.resolve(new Response(null, { status: 404 }));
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
