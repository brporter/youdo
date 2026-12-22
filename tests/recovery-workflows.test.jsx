// @vitest-environment jsdom
import { expect, test, vi } from 'vitest';
import { fireEvent, screen, within } from '@testing-library/react';
import { emptyWorkspace } from '../src/tasks.js';
import { guest, user, button, input, click, dialogButton, field, data, task, list, start } from './workflow-fixtures.jsx';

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
