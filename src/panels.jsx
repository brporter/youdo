import { afterEdit } from './edit-result.js';
import { useEffect, useRef, useState } from 'react';
import { Icon } from './icons';
import { dateInputValue, INBOX, listName, newId, taskSection, views } from './tasks';

export function IconButton({ icon, label, ...props }) {
  return <button type="button" className="icon-button" aria-label={label} title={label} {...props}>
    <Icon name={icon} />
  </button>;
}

export function Sidebar({ data, view, navigate, openDialog, query, setQuery, openSearch, syncStatus, canShare, shares = [] }) {
  const [collapsed, setCollapsed] = useState([]);
  const [menuId, setMenuId] = useState(null);
  const openRow = useRef(null);
  useEffect(() => {
    if (menuId === null) { return; }
    const dismiss = event => {
      if (!openRow.current?.contains(event.target)) { setMenuId(null); }
    };
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('focusin', dismiss);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('focusin', dismiss);
    };
  }, [menuId]);
  function navItem(id, label, icon) {
    return <button type="button" className="nav-item" aria-label={icon === 'sharedList' ? label + ' (shared list)' : undefined} aria-current={view === id ? 'page' : undefined}
      onClick={() => { setMenuId(null); navigate(id); }} key={id}><Icon name={icon} size={18} /><span>{label}</span></button>;
  }
  function listNav(list) {
    const shared = shares.some(share => share.owned && share.listId === list.id);
    const expanded = menuId === list.id;
    function action(kind) {
      setMenuId(null);
      openDialog({ kind, id: list.id });
    }
    return <div className="list-nav-row menu-anchor" key={list.id}
      ref={expanded ? openRow : undefined}
      onKeyDown={event => {
        if (expanded && event.key === 'Escape') {
          event.preventDefault(); event.stopPropagation();
          setMenuId(null);
          event.currentTarget.querySelector('[aria-expanded]').focus();
        }
      }}>
      {navItem(list.id, list.name, shared ? 'sharedList' : 'list')}
      <IconButton icon="more" label={'Options for ' + list.name} aria-expanded={expanded}
        onClick={() => setMenuId(expanded ? null : list.id)} />
      {expanded && <div className="popover">
        <button onClick={() => action('editList')}>Edit list</button>
        <button disabled={!canShare} onClick={() => action('share')}>Share list</button>
        <button onClick={() => action('deleteList')}>Delete list</button>
      </div>}
    </div>;
  }
  const received = shares.filter(share => !share.owned);
  return <>
    <div className="search">
      <Icon name="search" size={17} />
      <input aria-label="Search tasks" placeholder="Search tasks" value={query}
        onChange={event => { setQuery(event.target.value); openSearch(); }}
        onKeyDown={event => { if (event.key === 'Enter') { navigate('search'); } }} />
    </div>
    <nav aria-label="Lists" className="list-nav">
      <div className="built-in">{views.map(item => navItem(item.id, item.label, item.icon))}</div>
      <div className="lists-heading">
        <h2>My lists</h2>
        <IconButton icon="more" label="Manage lists and groups" onClick={() => openDialog({ kind: 'organize' })} />
      </div>
      {data.lists.filter(list => !list.groupId).map(listNav)}
      {data.groups.map(group => {
        const expanded = !collapsed.includes(group.id);
        return <div className="nav-group" key={group.id}>
          <button type="button" className="nav-item group-toggle" aria-expanded={expanded}
            onClick={() => setCollapsed(expanded ? [...collapsed, group.id] : collapsed.filter(id => id !== group.id))}>
            <Icon name="folder" size={17} /><span>{group.name}</span><Icon name={expanded ? 'down' : 'right'} size={14} />
          </button>
          {expanded && <div className="group-children">
            {data.lists.filter(list => list.groupId === group.id).map(listNav)}
          </div>}
        </div>;
      })}
      <button type="button" className="nav-item new-list" onClick={() => openDialog({ kind: 'newList' })}>
        <Icon name="plus" size={18} />New list
      </button>
      {received.length > 0 && <><div className="lists-heading"><h2>Shared with me</h2></div>
        {received.map(share => navItem('shared:' + share.id, share.name, 'sharedList'))}</>}
    </nav>
    <button type="button" className="nav-item data-settings" onClick={() => openDialog({ kind: 'data' })}>
      <Icon name="cloud" size={18} /><span>Data settings</span>
      {['offline', 'error', 'conflict'].includes(syncStatus) && <span className="sync-attention">
        {syncStatus === 'offline' ? 'Offline' : 'Saving issue'}
      </span>}
    </button>
  </>;
}

export function Modal({ title, close, children, drawer = false }) {
  const ref = useRef(null);
  useEffect(() => {
    const dialog = ref.current;
    dialog.showModal();
    dialog.querySelector('[data-initial-focus]')?.focus();
    return () => { if (dialog.open) { dialog.close(); } };
  }, []);
  return <dialog ref={ref} className={drawer ? 'modal drawer' : 'modal'} aria-label={title}
    onCancel={event => { event.preventDefault(); close(); }}>
    <header className="modal-header">
      <h2>{title}</h2><IconButton icon="close" label="Close dialog" onClick={close} />
    </header>
    {children}
  </dialog>;
}

export function RequestDetails({ id }) {
  const [copy, setCopy] = useState(null);
  if (!id) { return null; }
  return <details className="request-details"><summary>Request details</summary>
    <p>Request ID <code>{id}</code></p>
    <button type="button" className="button secondary" onClick={async () => {
      try { await navigator.clipboard.writeText(id); setCopy({ id, message: 'Copied' }); }
      catch { setCopy({ id, message: 'Copy unavailable' }); }
    }}>Copy request ID</button>
    {copy?.id === id && <span role="status">{copy.message}</span>}
  </details>;
}

export function ConfirmDialog({ title, action, close, confirm, error, requestId, busy = false, children }) {
  return <Modal title={title} close={close}>
    <p>{children}</p>
    {error && <p className="error" role="alert">{error}</p>}
    <RequestDetails id={requestId} />
    <div className="dialog-actions">
      <button type="button" className="button secondary" onClick={close} data-initial-focus>Cancel</button>
      <button type="button" className="button destructive" disabled={busy} onClick={confirm}>{action}</button>
    </div>
  </Modal>;
}

export function ListDialog({ dialog, data, view, close, commit, navigate, setDialog, error }) {
  const list = data.lists.find(item => item.id === dialog.id);
  const group = data.groups.find(item => item.id === dialog.id);
  const [name, setName] = useState((dialog.kind.endsWith('Group') ? group : list)?.name ?? '');
  const [groupId, setGroupId] = useState(list?.groupId ?? '');
  const [destination, setDestination] = useState(INBOX);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteContents, setDeleteContents] = useState(false);
  const directDelete = dialog.kind === 'deleteList';
  const cancelDelete = directDelete ? close : () => setConfirmDelete(false);
  const [confirmUngroup, setConfirmUngroup] = useState(false);
  const affected = data.tasks.filter(task => task.listId === list?.id);

  if (dialog.kind === 'organize') {
    return <Modal title="Manage lists and groups" close={close}>
      <div className="management">
        {data.groups.map(item => <div key={item.id}>
          <Icon name="folder" size={17} /><span>{item.name}</span>
          <button className="button secondary" onClick={() => setDialog({ kind: 'editGroup', id: item.id })}>Edit group</button>
        </div>)}
        {data.lists.map(item => <div key={item.id}>
          <Icon name="list" size={17} /><span>{item.name}</span>
          <button className="button secondary" onClick={() => setDialog({ kind: 'editList', id: item.id })}>Edit list</button>
        </div>)}
        {!data.groups.length && !data.lists.length && <p className="muted">Create a list to organize related tasks.</p>}
      </div>
      <div className="dialog-actions">
        <button className="button secondary" onClick={() => setDialog({ kind: 'newGroup' })}>New group</button>
        <button className="button primary" onClick={() => setDialog({ kind: 'newList' })}>New list</button>
      </div>
    </Modal>;
  }

  if ((directDelete || confirmDelete) && list) {
    function removeList() {
      const saved = commit(current => ({
        ...current, lists: current.lists.filter(item => item.id !== list.id),
        tasks: destination === '' ? current.tasks.filter(task => task.listId !== list.id)
          : current.tasks.map(task => task.listId === list.id ? { ...task, listId: destination } : task),
      }), 'List deleted', { undoable: true, intent: { type: 'removeList', kind: 'list', id: list.id, destination } });
      afterEdit(saved, success => {
        if (!success) { return; }
        close();
        if (view === list.id) { navigate(destination || INBOX); }
      });
    }

    if (deleteContents) {
      return <ConfirmDialog title="Delete list and tasks?" action="Delete list and tasks" error={error}
        close={() => setDeleteContents(false)} confirm={removeList}>
        Delete <strong>{list.name}</strong> and every task in it?
      </ConfirmDialog>;
    }

    return <Modal key="delete-list" title={'Delete ' + list.name} close={cancelDelete}>
      <form className="form-stack" onSubmit={event => {
        event.preventDefault();
        if (!destination) {
          setDeleteContents(true);
          return;
        }
        removeList();
      }}>
        {affected.length > 0 ? <label><span id="delete-destination-label">What should happen to the {affected.length === 1 ? 'task' : affected.length + ' tasks'}?</span>
          <select aria-labelledby="delete-destination-label" value={destination} onChange={event => setDestination(event.target.value)}>
            <option value={INBOX}>Move to Inbox</option>
            {data.lists.filter(item => item.id !== list.id).map(item => <option key={item.id} value={item.id}>Move to {item.name}</option>)}
            <option value="">Delete the tasks</option>
          </select>
        </label> : <p>This list is empty.</p>}
        {error && <p className="error" role="alert">{error}</p>}
        <div className="dialog-actions"><button type="button" className="button secondary" onClick={cancelDelete}>Cancel</button>
          <button className="button destructive">Delete list</button></div>
      </form>
    </Modal>;
  }

  if (confirmUngroup && group) {
    return <ConfirmDialog title="Ungroup lists?" action="Ungroup lists" close={() => setConfirmUngroup(false)}
      error={error} confirm={() => {
        afterEdit(commit(current => ({
          ...current, groups: current.groups.filter(item => item.id !== group.id),
          lists: current.lists.map(item => item.groupId === group.id ? { ...item, groupId: '' } : item),
        }), 'Lists ungrouped', { undoable: true, intent: { type: 'removeGroup', kind: 'group', id: group.id } }), saved => { if (saved) { close(); } });
      }}>
      Remove the group <strong>{group.name}</strong>? Its lists and tasks will stay in your workspace.
    </ConfirmDialog>;
  }

  const isGroup = dialog.kind.endsWith('Group');
  const existing = isGroup ? group : list;
  const label = isGroup ? 'group' : 'list';
  return <Modal title={(existing ? 'Edit ' : 'New ') + label} close={close}>
    <form className="form-stack" onSubmit={event => {
      event.preventDefault();
      const title = name.trim();
      if (!title) { return; }
      const id = existing?.id ?? newId();
      const collection = isGroup ? 'groups' : 'lists';
      const fields = isGroup ? { name: title } : { name: title, groupId };
      const saved = commit(current => ({
        ...current, [collection]: existing ? current[collection].map(item => item.id === id ? { ...item, ...fields } : item)
          : [...current[collection], { id, ...fields, ...(isGroup ? {} : { sort: 'manual' }) }],
      }), existing ? 'Changes saved' : (isGroup ? 'Group created' : 'List created'), { intent: { type: 'edit', kind: label, id } });
      afterEdit(saved, success => { if (success) { close(); if (!existing && !isGroup) { navigate(id); } } });
    }}>
      <label>{isGroup ? 'Group name' : 'List name'}<input required maxLength={80} value={name}
        onChange={event => setName(event.target.value)} data-initial-focus /></label>
      {!isGroup && data.groups.length > 0 && <label><span id="list-group-label">Group</span>
        <select aria-labelledby="list-group-label" value={groupId} onChange={event => setGroupId(event.target.value)}>
          <option value="">No group</option>
          {data.groups.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select>
      </label>}
      {existing && <div className="dialog-inline">
        <button className="button secondary" type="button" onClick={() => setDialog({ kind: 'organize' })}>Manage lists</button>
        <button className="button text-danger" type="button" onClick={() => {
          if (isGroup) { setConfirmUngroup(true); }
          else { setDestination(INBOX); setConfirmDelete(true); }
        }}>{isGroup ? 'Ungroup lists' : 'Delete list'}</button>
      </div>}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button>
        <button className="button primary" disabled={!name.trim()}>{existing ? 'Save changes' : 'Create ' + label}</button></div>
    </form>
  </Modal>;
}

export function TaskEditor({ task, data, today, save, plan, remove, removeStep, error, sort, reorder, editorDraft, updateDraft }) {
  const fields = {
    title: task.title, priority: task.priority, notes: task.notes, steps: task.steps, due: task.due,
    reminder: task.reminder === null ? '' : dateInputValue(task.reminder),
    repeat: task.repeat, listId: task.listId,
  };
  const { changes: draft, step = '', baseSteps, original } = editorDraft ?? {};
  const setStep = step => updateDraft({ changes: draft, step, baseSteps, original });
  const [stepToRemove, setStepToRemove] = useState(null);
  const values = { ...fields, ...draft };
  function edit(changes) {
    const snapshot = { ...original };
    for (const key of Object.keys(changes)) if (!Object.hasOwn(snapshot, key)) { snapshot[key] = task[key]; }
    updateDraft({ changes: { ...draft, ...changes }, step, original: snapshot,
      baseSteps: baseSteps ?? (changes.steps ? task.steps : undefined) });
  }
  function addStep() {
    if (!step.trim()) { return; }
    updateDraft({ changes: { ...draft, steps: [...values.steps, { id: newId(), title: step.trim(), done: false }] }, step: '', original, baseSteps: baseSteps ?? task.steps });
  }
  const hasToday = task.selectedDate === today;
  const ordered = sort === 'manual' ? data.tasks.filter(item => taskSection(item) === taskSection(task)) : [];
  const position = ordered.findIndex(item => item.id === task.id);
  const canReorder = position >= 0 && ordered.length > 1;
  return <>
    <section className="task-quick-actions" aria-label="Immediate actions">
      <p className="muted">These actions save immediately.</p>
      <button type="button" className="plan-button" aria-pressed={hasToday} onClick={() => plan(task.id)}>
        <Icon name="sun" size={18} />{hasToday ? 'Remove from Today' : 'Add to Today'}
      </button>
      {canReorder && <div className="dialog-inline reorder-task">
        <button type="button" className="button secondary" disabled={position === 0} onClick={() => reorder(task.id, -1)}>Move up</button>
        <button type="button" className="button secondary" disabled={position === ordered.length - 1} onClick={() => reorder(task.id, 1)}>Move down</button>
      </div>}
    </section>
    <form className="task-editor form-stack" onSubmit={event => {
    event.preventDefault();
    const title = values.title.trim();
    if (!title) { return; }
    const reminder = values.reminder ? new Date(values.reminder).getTime() : null;
    const steps = values.steps.map(item => ({ ...item, title: item.title.trim() }));
    if (step.trim()) { steps.push({ id: newId(), title: step.trim(), done: false }); }
    const changes = { ...draft };
    if ('title' in changes) { changes.title = title; }
    if ('steps' in changes || step.trim()) { changes.steps = steps; }
    if ('reminder' in changes) {
      changes.reminder = reminder;
      if (reminder !== task.reminder) { Object.assign(changes, { reminderDelivered: false, reminderDismissed: false }); }
    }
    if ('due' in changes || 'repeat' in changes) {
      changes.repeat = values.due ? values.repeat : '';
      if (values.due !== task.due || changes.repeat !== task.repeat) { changes.anchorDay = null; }
    }
    afterEdit(save(task.id, changes, baseSteps ?? task.steps, original), saved => { if (saved) { updateDraft(null); } });
  }}>
    <label>Task name<input value={values.title} required onChange={event => edit({ title: event.target.value })} /></label>
    <label className="checkbox-label"><input type="checkbox" checked={values.priority}
      onChange={event => edit({ priority: event.target.checked })} />Priority</label>
    <fieldset className="steps">
      <legend>Steps</legend>
      {values.steps.map((item, index) => <div className="step" key={item.id}>
        <input type="checkbox" aria-label={'Complete step ' + item.title} checked={item.done}
          onChange={event => edit({ steps: values.steps.map(entry => entry.id === item.id ? { ...entry, done: event.target.checked } : entry) })} />
        <input required pattern={'.*\\S.*'} aria-label={'Step ' + (index + 1)} value={item.title}
          onChange={event => edit({ steps: values.steps.map(entry => entry.id === item.id ? { ...entry, title: event.target.value } : entry) })} />
        <IconButton icon="close" label={'Remove step ' + (index + 1)}
          onClick={() => setStepToRemove({ item, original: (baseSteps ?? task.steps).find(step => step.id === item.id) })} />
      </div>)}
      <div className="step new-step"><input aria-label="New step" placeholder="Add a step" value={step}
        onChange={event => setStep(event.target.value)} onKeyDown={event => {
          if (event.key === 'Enter') { event.preventDefault(); addStep(); }
        }} /><IconButton icon="plus" label="Add step" onClick={addStep} disabled={!step.trim()} /></div>
    </fieldset>
    <label>Due date<input type="date" value={values.due} onChange={event => edit({ due: event.target.value })} /></label>
    <label>Reminder<input type="datetime-local" value={values.reminder}
      onChange={event => edit({ reminder: event.target.value })} /></label>
    <label><span id="repeat-label">Repeat</span><select aria-labelledby="repeat-label" value={values.due ? values.repeat : ''} disabled={!values.due}
      onChange={event => edit({ repeat: event.target.value })}>
      <option value="">Never</option><option value="daily">Daily</option><option value="weekdays">Weekdays</option>
      <option value="weekly">Weekly</option><option value="monthly">Monthly</option>
    </select></label>
    <label><span id="task-list-label">List</span><select aria-labelledby="task-list-label" value={values.listId} onChange={event => edit({ listId: event.target.value })}>
      <option value={INBOX}>Inbox</option>
      {data.lists.map(item => <option value={item.id} key={item.id}>{item.name}</option>)}
    </select></label>
    <label>Notes<textarea rows={4} value={values.notes} onChange={event => edit({ notes: event.target.value })} /></label>
    {error && <p className="error" role="alert">{error}</p>}
    {(draft || step.trim()) && <div className="dialog-inline">
      <span className="muted">Unsaved edits</span>
      <button type="button" className="button secondary" onClick={() => updateDraft(null)}>Discard edits</button>
    </div>}
    <div className="editor-actions">
      <IconButton icon="trash" label="Delete task" onClick={() => remove(task)} />
      <button className="button primary" disabled={(!draft && !step.trim()) || !values.title.trim()}>Save changes</button>
    </div>
  </form>
    {stepToRemove && <ConfirmDialog title="Remove step?" action="Remove step" error={error} close={() => setStepToRemove(null)}
      confirm={() => {
        const { item, original } = stepToRemove;
        afterEdit(original ? removeStep(task.id, original) : true, saved => {
          if (!saved) { return; }
          if (draft?.steps) { edit({ steps: draft.steps.filter(entry => entry.id !== item.id) }); }
          setStepToRemove(null);
        });
      }}>
      Remove <strong>{stepToRemove.item.title.trim() || 'this step'}</strong> from <strong>{task.title}</strong>?
    </ConfirmDialog>}
  </>;
}

export function SuggestionPanel({ suggestions, lists, plan, notice }) {
  return suggestions.length ? <ul className="suggestions">
    {suggestions.map(({ task, reason }) => <li key={task.id}>
      <div><strong>{task.title}</strong><small>{listName(lists, task.listId)} · {reason}</small></div>
      <IconButton icon="plus" label={'Add ' + task.title + ' to Today'} onClick={() => plan(task.id)} />
    </li>)}
  </ul> : <p className="pane-empty muted" tabIndex={-1} ref={notice}>No suggestions right now.</p>;
}
