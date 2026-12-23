import { DndContext, KeyboardSensor, PointerSensor, useSensor, useSensors } from '@dnd-kit/core';
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { Icon } from './icons';
import { IconButton } from './panels';
import { prettyDate, scheduledDate } from './tasks';

function TaskRow({ task, today, source, open, complete, prioritize, handle, rowRef, style }) {
  const done = task.completedAt != null;
  const date = scheduledDate(task);
  const overdue = !done && date && date < today;
  return <li ref={rowRef} style={style} className={'task-row' + (handle ? ' reorderable' : '') + (done ? ' task-done' : '')}>
    {handle}
    <label className="task-check-target">
      <input className="task-check" type="checkbox" checked={done}
        aria-label={(done ? 'Reopen ' : 'Complete ') + task.title} onChange={() => complete(task.id)} />
    </label>
    <button className="task-title" type="button" onClick={event => open(task.id, event.currentTarget)}>
      <span>{task.title}</span>
      <span className="task-meta">
        {source && <span><Icon name="list" size={13} />{source}</span>}
        {date && <span className={overdue ? 'overdue' : undefined}>
          <Icon name={task.due ? 'calendar' : 'bell'} size={13} />
          {overdue ? 'Overdue · ' : ''}{date === today ? 'Today' : prettyDate(date)}
        </span>}
        {task.steps.length > 0 && <span><Icon name="check" size={13} />
          {task.steps.filter(step => step.done).length} of {task.steps.length} steps</span>}
        {task.repeat && <span><Icon name="repeat" size={13} />Repeats</span>}
      </span>
    </button>
    <IconButton icon="flag" label={'Priority for ' + task.title} aria-pressed={task.priority}
      onClick={() => prioritize(task)} />
  </li>;
}

const dragAccessibility = {
  announcements: {
    onDragStart: ({ active }) => 'Picked up ' + active.data.current.title + '.',
    onDragOver: ({ active, over }) => over
      ? active.data.current.title + ', position ' + (over.data.current.sortable.index + 1) + ' of ' + over.data.current.sortable.items.length + '.'
      : 'Outside the list.',
    onDragEnd: ({ active, over }) => over ? 'Dropped ' + active.data.current.title + '.' : 'Order unchanged.',
    onDragCancel: () => 'Reordering canceled.',
  },
};

function SortableRow({ task, ...props }) {
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } =
    useSortable({ id: task.id, data: { title: task.title } });
  const handle = <button type="button" className="drag-handle" ref={setActivatorNodeRef}
    {...attributes} {...listeners} aria-label={'Reorder ' + task.title} title={'Reorder ' + task.title}>
    <Icon name="grip" size={16} />
  </button>;
  return <TaskRow {...props} task={task} handle={handle} rowRef={setNodeRef}
    style={{ transform: CSS.Transform.toString(transform), transition, zIndex: isDragging ? 1 : undefined }} />;
}

export function TaskRows({ tasks, onReorder, taskSource, ...props }) {
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const sortable = onReorder && tasks.length > 1;
  const Row = sortable ? SortableRow : TaskRow;
  const rows = <ul className="task-list">{tasks.map(task =>
    <Row key={task.id} task={task} {...props} source={taskSource(task)} />)}</ul>;
  if (!sortable) { return rows; }
  return <DndContext sensors={sensors} accessibility={dragAccessibility} onDragEnd={({ active, over }) => {
    if (over && active.id !== over.id) { onReorder(active.id, over.id); }
  }}>
    <SortableContext items={tasks} strategy={verticalListSortingStrategy}>{rows}</SortableContext>
  </DndContext>;
}
