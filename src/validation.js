export const INBOX = 'inbox';
const reserved = ['today', INBOX, 'upcoming', 'priority', 'completed', 'search'];
const idPattern = /^[A-Za-z0-9_-]{1,80}$/;
export const listSorts = Object.freeze(['manual', 'date', 'priority', 'title']);
export const validId = value => typeof value === 'string' && idPattern.test(value);

export function isWorkspace(data) {
  return Array.isArray(data?.tasks) && Array.isArray(data.lists) && Array.isArray(data.groups);
}

function validRecords(items, validRecord) {
  const ids = new Set();
  return Array.isArray(items) && items.every(item => {
    if (!item || !validId(item.id) || ids.has(item.id) || !validRecord(item)) { return false; }
    ids.add(item.id);
    return true;
  });
}

function validDate(value) {
  if (value === '') { return true; }
  return typeof value === 'string' && !value.startsWith('0000-') && /^\d{4}-\d{2}-\d{2}$/.test(value) &&
    !Number.isNaN(Date.parse(value)) && new Date(value).toISOString().startsWith(value + 'T');
}

function validTimestamp(value) {
  return value == null || (Number.isSafeInteger(value) && Math.abs(value) <= 8_640_000_000_000_000);
}

const textPresent = value => typeof value === 'string' && /[^\p{White_Space}\uFEFF]/u.test(value);

export function parseWorkspaceBackup(raw) {
  return validateWorkspace(JSON.parse(raw));
}

export function validateWorkspace(value, shareId) {
  if (!isWorkspace(value)) { throw new Error('Choose a YouDo workspace backup.'); }
  const { tasks, lists, groups } = value;
  if (!validRecords(groups, group => textPresent(group.name))) { throw new Error('The backup has invalid groups.'); }
  const groupIndex = new Set(groups.map(group => group.id));
  if (!validRecords(lists, list => textPresent(list.name) && !reserved.includes(list.id) &&
    (list.groupId === '' || groupIndex.has(list.groupId)) &&
    listSorts.includes(list.sort))) { throw new Error('The backup has invalid lists.'); }
  const listIndex = new Set(lists.map(list => list.id));
  if (!validRecords(tasks, task => textPresent(task.title) && (shareId ? validId(task.listId) : task.listId === INBOX || listIndex.has(task.listId)) &&
    validDate(task.due) && validDate(task.selectedDate) &&
    ['', 'daily', 'weekdays', 'weekly', 'monthly'].includes(task.repeat) && (!task.repeat || task.due) &&
    validTimestamp(task.reminder) && validTimestamp(task.completedAt) &&
    (task.anchorDay == null || (Number.isInteger(task.anchorDay) && task.anchorDay >= 1 && task.anchorDay <= 31)) &&
    (task.successorId == null || (validId(task.successorId) && task.successorId !== task.id)) &&
    typeof task.priority === 'boolean' && typeof task.reminderDelivered === 'boolean' &&
    (task.reminderDismissed === undefined || typeof task.reminderDismissed === 'boolean') && typeof task.notes === 'string' &&
    validRecords(task.steps, step => textPresent(step.title) && typeof step.done === 'boolean'))) {
    throw new Error('The backup has invalid tasks.');
  }
  return { tasks: tasks.map(task => ({ reminder: null, completedAt: null, ...task })), lists, groups };
}
