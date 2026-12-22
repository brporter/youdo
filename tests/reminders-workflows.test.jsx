// @vitest-environment jsdom
import { expect, test, vi } from 'vitest';
import { act, fireEvent, screen, within } from '@testing-library/react';
import { dateKey, emptyWorkspace } from '../src/tasks.js';
import { guest, button, input, click, field, data, task, list, start } from './workflow-fixtures.jsx';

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
