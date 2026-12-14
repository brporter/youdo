import { appStorageKey } from './app-path.js';
import { INBOX, validateWorkspace } from './validation.js';
export { INBOX, isWorkspace } from './validation.js';

const legacyKey = appStorageKey('youdo.workspace.v1');
export const views = [
  { id: 'today', label: 'Today', icon: 'sun' },
  { id: 'inbox', label: 'Inbox', icon: 'inbox' },
  { id: 'upcoming', label: 'Upcoming', icon: 'calendar' },
  { id: 'priority', label: 'Priority', icon: 'flag' },
  { id: 'completed', label: 'Completed', icon: 'checkCircle' },
];

export function emptyWorkspace() {
  return { tasks: [], lists: [], groups: [] };
}

export function workspaceStorage(accountId) {
  const key = appStorageKey(accountId ? 'youdo.workspace.account.' + accountId : 'youdo.workspace.guest.v1');

  function read() {
    let raw = localStorage.getItem(key);
    if (!accountId && raw === null) {
      const previous = localStorage.getItem(legacyKey);
      // An old synced cache can contain the former owner's private workspace.
      if (previous !== null && !JSON.parse(previous)?.sync) raw = previous;
    }
    if (raw === null) return { workspace: emptyWorkspace(), sync: null };
    const data = JSON.parse(raw);
    const workspace = validateWorkspace(data);
    const { sync } = data;
    if (sync && (!Number.isSafeInteger(sync.revision) || sync.revision < 0)) throw new Error('Invalid sync revision');
    if (sync) validateWorkspace(sync.base);
    return { workspace, sync: sync ?? null };
  }

  function write(workspace, sync = read().sync) {
    validateWorkspace(workspace);
    localStorage.setItem(key, JSON.stringify(sync ? { ...workspace, sync } : workspace));
  }

  const transferKey = key + '.guest-transfer';

  function pendingTransfer() {
    const raw = localStorage.getItem(transferKey);
    return raw === null ? null : JSON.parse(raw);
  }

  function stageTransfer(workspace) {
    if (pendingTransfer() || !Object.values(workspace).some(items => items.length)) return;
    localStorage.setItem(transferKey, JSON.stringify({ id: newId(), workspace }));
  }

  function forgetTransfer() {
    localStorage.removeItem(transferKey);
  }

  return { key, read, write, pendingTransfer, stageTransfer, forgetTransfer };
}

export function newId() {
  return globalThis.crypto.randomUUID?.() ?? Array.from(
    globalThis.crypto.getRandomValues(new Uint32Array(4)), value => value.toString(16).padStart(8, '0'),
  ).join('');
}

export function dateKey(date = new Date()) {
  const monthAndDay = [date.getMonth() + 1, date.getDate()]
    .map(value => String(value).padStart(2, '0')).join('-');
  return String(date.getFullYear()).padStart(4, '0') + '-' + monthAndDay;
}

export function localDate(key) {
  return new Date(key + 'T12:00:00');
}

export function plusDays(key, days) {
  const date = localDate(key);
  date.setDate(date.getDate() + days);
  return dateKey(date);
}

export function prettyDate(key, options = { month: 'short', day: 'numeric' }) {
  return new Intl.DateTimeFormat(undefined, options).format(localDate(key));
}

export function dateInputValue(timestamp) {
  const date = new Date(timestamp);
  return dateKey(date) + 'T' + [date.getHours(), date.getMinutes()]
    .map(value => String(value).padStart(2, '0')).join(':');
}

export function scheduledDate(task) {
  return task.due || (task.reminder != null && !task.reminderDelivered ? dateKey(new Date(task.reminder)) : '');
}

export function listName(lists, id) {
  return lists.find(list => list.id === id)?.name ?? 'Inbox';
}

export function createTask(fields) {
  return {
    id: newId(), title: '', listId: INBOX, due: '', reminder: null, reminderDelivered: false,
    priority: false, selectedDate: '', completedAt: null, notes: '', steps: [],
    repeat: '', anchorDay: null, successorId: null, ...fields,
  };
}

export function updateTask(data, id, changes) {
  return { ...data, tasks: data.tasks.map(task => task.id === id ? { ...task, ...changes } : task) };
}

function normalizeSearch(value) {
  return value.trim().replace(/\s+/g, ' ').toLocaleLowerCase();
}

export function visibleTasks(tasks, view, today, query) {
  switch (view) {
    case 'today': return tasks.filter(task => task.selectedDate === today);
    case 'upcoming': return tasks.filter(task => task.completedAt == null && scheduledDate(task));
    case 'priority': return tasks.filter(task => task.priority && task.completedAt == null);
    case 'completed': return tasks.filter(task => task.completedAt != null).sort((a, b) => b.completedAt - a.completedAt);
    case 'search': {
      const term = normalizeSearch(query);
      return term ? tasks.filter(task => [task.title, task.notes, ...task.steps.map(step => step.title)]
        .some(value => normalizeSearch(value).includes(term))) : [];
    }
    default: return tasks.filter(task => task.listId === view);
  }
}

export function matchingTasks(tasks, title) {
  const term = normalizeSearch(title);
  if (!term) return [];

  const exact = [];
  const prefix = [];
  const partial = [];
  for (const task of tasks) {
    const name = normalizeSearch(task.title);
    if (name === term) exact.push(task);
    else if (name.startsWith(term)) prefix.push(task);
    else if (name.includes(term)) partial.push(task);
  }
  return [...exact, ...prefix, ...partial];
}

export function suggestions(tasks, today) {
  const yesterday = plusDays(today, -1);
  const reasons = [
    ['From yesterday', task => task.selectedDate === yesterday],
    ['Overdue', task => task.due && task.due < today],
    ['Due today', task => task.due === today],
    ['Priority', task => task.priority],
  ];
  const eligible = tasks.filter(task => task.completedAt == null && task.selectedDate !== today);
  return reasons.flatMap(([reason, matches], index) => eligible
    .filter(task => matches(task) && !reasons.slice(0, index).some(([, earlier]) => earlier(task)))
    .map(task => ({ task, reason })));
}

export function sortTasks(tasks, sort) {
  const copy = [...tasks];
  if (sort === 'date' || sort === 'scheduled') {
    const date = task => (sort === 'date' ? task.due : scheduledDate(task)) || '9999-99-99';
    copy.sort((a, b) => date(a).localeCompare(date(b)));
  }
  if (sort === 'priority') copy.sort((a, b) => Number(b.priority) - Number(a.priority));
  if (sort === 'title') copy.sort((a, b) => a.title.localeCompare(b.title));
  return copy;
}

export function moveItem(items, id, direction, inScope) {
  const indices = items.flatMap((item, index) => inScope(item) ? [index] : []);
  const position = indices.findIndex(index => items[index].id === id);
  if (position < 0) return items;
  const from = indices[position];
  const to = indices[position + direction];
  if (to === undefined) return items;
  const reordered = [...items];
  [reordered[from], reordered[to]] = [reordered[to], reordered[from]];
  return reordered;
}

export function taskSection(task) {
  return task.listId + '/' + (task.completedAt == null ? 'open' : 'done');
}

export function reorderListTask(workspace, listId, id, target) {
  if (!workspace.lists.some(list => list.id === listId && list.sort === 'manual')) return workspace;
  const task = workspace.tasks.find(item => item.id === id && item.listId === listId);
  if (!task || id === target) return workspace;

  // Keep other lists and the opposite completion section in their existing slots.
  const inSection = item => taskSection(item) === taskSection(task);
  const ordered = workspace.tasks.filter(inSection);
  const from = ordered.indexOf(task);
  const to = typeof target === 'number' ? from + target : ordered.findIndex(item => item.id === target);
  if (to < 0 || to >= ordered.length) return workspace;
  ordered.splice(from, 1);
  ordered.splice(to, 0, task);
  let index = 0;
  return { ...workspace, tasks: workspace.tasks.map(item => inSection(item) ? ordered[index++] : item) };
}

export function nextDue(task, finishedOn) {
  const after = task.due > finishedOn ? task.due : finishedOn;
  if (task.repeat === 'monthly') {
    const date = localDate(task.due);
    const anchor = task.anchorDay ?? date.getDate();
    const boundary = localDate(after);
    date.setFullYear(boundary.getFullYear(), boundary.getMonth() + 1, 0);
    date.setDate(Math.min(date.getDate(), anchor));
    if (date <= boundary || after.slice(0, 7) === task.due.slice(0, 7)) {
      date.setMonth(date.getMonth() + 2, 0);
      date.setDate(Math.min(date.getDate(), anchor));
    }
    return dateKey(date);
  }
  if (task.repeat === 'daily') return plusDays(after, 1);
  if (task.repeat === 'weekdays') {
    let day = plusDays(after, 1);
    while ([0, 6].includes(localDate(day).getDay())) day = plusDays(day, 1);
    return day;
  }
  // UTC calendar dates measure days without daylight-saving transitions.
  const elapsed = (Date.parse(after) - Date.parse(task.due)) / 86_400_000;
  return plusDays(task.due, (Math.floor(elapsed / 7) + 1) * 7);
}

function shiftedReminder(reminder, oldDue, newDue) {
  if (reminder === null) return null;
  const days = (Date.parse(newDue) - Date.parse(oldDue)) / 86_400_000;
  const date = new Date(reminder);
  date.setDate(date.getDate() + days);
  return date.getTime();
}

export function completeTask(data, task, now) {
  if (!task.repeat || !task.due) return updateTask(data, task.id, { completedAt: now });

  const due = nextDue(task, dateKey(new Date(now)));
  if (due.length !== 10) return updateTask(data, task.id, { completedAt: now });
  const successor = createTask({
    title: task.title, listId: task.listId, due, priority: task.priority, notes: task.notes,
    repeat: task.repeat, anchorDay: task.anchorDay ?? localDate(task.due).getDate(),
    reminder: shiftedReminder(task.reminder, task.due, due),
    steps: task.steps.map(step => ({ ...step, done: false })),
  });
  const next = updateTask(data, task.id, { completedAt: now, successorId: successor.id });
  const index = next.tasks.findIndex(candidate => candidate.id === task.id);
  return { ...next, tasks: next.tasks.toSpliced(index + 1, 0, successor) };
}

export function reopenTask(data, task) {
  const next = updateTask(data, task.id, { completedAt: null, successorId: null });
  return { ...next, tasks: next.tasks.filter(candidate => candidate.id !== task.successorId) };
}
