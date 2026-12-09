import { expect, test, vi } from 'vitest';
import * as tasks from '../src/tasks.js';

const task = (id, fields = {}) => tasks.createTask({ id, title: id, ...fields });
const today = '2028-02-29';

test('views, searches, and suggestions use the first applicable reason', () => {
  const items = [
    task('old', { due: '2028-02-27', selectedDate: '2028-02-28', notes: '#Travel' }),
    task('late', { due: '2028-02-28', steps: [{ title: 'Travel' }] }),
    task('due', { due: today, priority: true }),
    task('flag', { priority: true }),
    task('now', { selectedDate: today }),
    task('done', { completedAt: 0, priority: true }),
    task('recent', { completedAt: 1, listId: 'work' }),
  ];
  const view = (id, term = '') => tasks.visibleTasks(items, id, today, term).map((item) => item.id);
  expect(view('today')).toEqual(['now']);
  expect(view('priority')).toEqual(['due', 'flag']);
  expect(view('upcoming')).toEqual(['old', 'late', 'due']);
  expect(view('completed')).toEqual(['recent', 'done']);
  expect(view('work')).toEqual(['recent']);
  expect(view('search', ' TRAVEL ')).toEqual(['old', 'late']);
  expect(view('search')).toEqual([]);
  expect(tasks.suggestions(items, today).map(({ task, reason }) => [task.id, reason])).toEqual([
    ['old', 'From yesterday'],
    ['late', 'Overdue'],
    ['due', 'Due today'],
    ['flag', 'Priority'],
  ]);
});

test('matches, sorts, and moves leave original order intact outside their scope', () => {
  const items = [task('my List'), task('List two', { due: '9999-12-31' }), task('LIST', { priority: true })];
  expect(tasks.matchingTasks(items, ' list ')).toEqual([items[2], items[1], items[0]]);
  expect(tasks.matchingTasks(items, ' ')).toEqual([]);
  expect(tasks.sortTasks(items, 'date')[0]).toBe(items[1]);
  expect(tasks.sortTasks(items, 'priority')[0]).toBe(items[2]);
  expect(tasks.sortTasks(items, 'title')[0]).toBe(items[2]);
  expect(tasks.sortTasks(items, 'manual')).toEqual(items);
  const scope = (item) => item !== items[1];
  expect(tasks.moveItem(items, 'LIST', -1, scope)).toEqual([items[2], items[1], items[0]]);
  expect(tasks.moveItem(items, 'my List', -1, scope)).toBe(items);
  expect(tasks.moveItem(items, 'missing', 1, scope)).toBe(items);
});

test.each([
  ['monthly', '2028-01-31', '2028-01-30', '2028-02-29'],
  ['monthly', '2028-02-29', '2028-03-02', '2028-03-31'],
  ['daily', '2028-02-29', '2028-03-02', '2028-03-03'],
  ['weekdays', '2028-03-03', '2028-03-03', '2028-03-06'],
  ['weekly', '2028-02-29', '2028-03-19', '2028-03-21'],
])('%s recurrence from %s completed on %s', (repeat, due, finished, next) => {
  expect(tasks.nextDue({ repeat, due, anchorDay: 31 }, finished)).toBe(next);
});

test('completion and reopening preserve the chain, step state and local reminder time', () => {
  const reminder = new Date('2028-01-30T10:45').getTime();
  const one = task('one', {
    due: '2028-01-31',
    repeat: 'monthly',
    reminder,
    steps: [{ id: 's', title: 'step', done: true }],
  });
  const base = { ...tasks.emptyWorkspace(), tasks: [one, task('other')] };
  const done = tasks.completeTask(base, one, tasks.localDate(one.due).getTime());
  const [old, next] = done.tasks;
  expect(old.successorId).toBe(next.id);
  expect(next).toMatchObject({
    due: today,
    anchorDay: 31,
    completedAt: null,
    steps: [{ ...one.steps[0], done: false }],
  });
  expect(tasks.dateInputValue(next.reminder)).toBe('2028-02-28T10:45');
  expect(tasks.reopenTask(done, old)).toEqual(base);
  expect(tasks.completeTask(base, base.tasks[1], 0).tasks[1].completedAt).toBe(0);
  expect(tasks.completeTask(base, { ...one, reminder: null }, 0).tasks[1].reminder).toBeNull();
  expect(tasks.completeTask(base, { ...one, due: '9999-12-31' }, 0).tasks).toHaveLength(2);
});

test('date formatting, reminder-only schedules, names and fallback IDs', () => {
  expect(tasks.prettyDate(today)).toBe(
    new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(tasks.localDate(today)),
  );
  expect(tasks.scheduledDate({ reminder: 0 })).toBe(tasks.dateKey(new Date(0)));
  expect(tasks.scheduledDate({ reminder: 0, reminderDelivered: true })).toBe('');
  expect(tasks.listName([], 'absent')).toBe('Inbox');
  expect(tasks.listName([{ id: 'a', name: 'Work' }], 'a')).toBe('Work');
  vi.spyOn(crypto, 'randomUUID').mockImplementationOnce(() => undefined);
  expect(tasks.newId()).toMatch(/^[0-9a-f]{32}$/);
  vi.restoreAllMocks();
});

test('manual moves preserve other sections and ignore stale drop targets or sort changes', () => {
  const workspace = {
    lists: [{ id: 'work', name: 'Work', groupId: '', sort: 'manual' }],
    groups: [],
    tasks: [
      task('first', { listId: 'work', completedAt: 0 }), task('other'),
      task('open', { listId: 'work' }), task('middle', { listId: 'work', completedAt: 1 }),
      task('last', { listId: 'work', completedAt: 2 }),
    ],
  };
  const move = (id, target) => tasks.reorderListTask(workspace, 'work', id, target);
  expect(move('last', 'first').tasks.map(item => item.id)).toEqual(['last', 'other', 'open', 'first', 'middle']);
  expect(move('first', 'other')).toBe(workspace);
  expect(move('first', 'open')).toBe(workspace);
  expect(move('absent', 'first')).toBe(workspace);
  expect(move('first', 'first')).toBe(workspace);
  workspace.lists[0].sort = 'date';
  expect(move('first', 'last')).toBe(workspace);
});

test('search and capture collapse whitespace, and due sorting ignores reminders', () => {
  const reminder = task('Buy  milk', { reminder: new Date('2030-02-03T12:00:00').getTime() });
  const due = task('Due', { due: '2030-02-04' });
  expect(tasks.visibleTasks([reminder], 'search', '', 'Buy milk')).toEqual([reminder]);
  expect(tasks.matchingTasks([reminder], 'Buy milk')).toEqual([reminder]);
  expect(tasks.sortTasks([reminder, due], 'date')).toEqual([due, reminder]);
  expect(tasks.sortTasks([due, reminder], 'scheduled')).toEqual([reminder, due]);
});
