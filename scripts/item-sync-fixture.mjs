export function makeWorkspace(listCount, tasksPerList) {
  const groups = Array.from({ length: Math.ceil(listCount / 10) }, (_, i) => ({
    id: 'g' + i, name: 'Group ' + i,
  }));
  const lists = Array.from({ length: listCount }, (_, i) => ({
    id: 'l' + i, groupId: groups[Math.floor(i / 10)].id, name: 'List ' + i, sort: 'manual',
  }));
  const tasks = Array.from({ length: listCount * tasksPerList }, (_, i) => ({
    id: 't' + i, listId: lists[Math.floor(i / tasksPerList)].id, title: 'Task ' + i,
    due: '', selectedDate: '', repeat: '', priority: false, notes: '', steps: [],
    reminder: null, reminderDelivered: false, completedAt: null,
  }));
  return { groups, lists, tasks };
}
