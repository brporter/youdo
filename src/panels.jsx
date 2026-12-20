import { SignInMethods } from './SignInMethods';
import { AccountDeletion } from './AccountDeletion';
import { browserOp, serverError, siteFetch } from './telemetry.js';
import { afterEdit } from './edit-result.js';
import { appPath } from './app-path.js';
import { useEffect, useRef, useState } from 'react';
import { Icon } from './icons';
import { dateInputValue, INBOX, listName, newId, taskSection, views } from './tasks';
import { parseWorkspaceBackup } from './sync';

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
    if (menuId === null) return;
    const dismiss = event => {
      if (!openRow.current?.contains(event.target)) setMenuId(null);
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
        onKeyDown={event => { if (event.key === 'Enter') navigate('search'); }} />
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
    return () => { if (dialog.open) dialog.close(); };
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
        }), 'Lists ungrouped', { undoable: true, intent: { type: 'removeGroup', kind: 'group', id: group.id } }), saved => { if (saved) close(); });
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
      if (!title) return;
      const id = existing?.id ?? newId();
      const collection = isGroup ? 'groups' : 'lists';
      const fields = isGroup ? { name: title } : { name: title, groupId };
      const saved = commit(current => ({
        ...current, [collection]: existing ? current[collection].map(item => item.id === id ? { ...item, ...fields } : item)
          : [...current[collection], { id, ...fields, ...(isGroup ? {} : { sort: 'manual' }) }],
      }), existing ? 'Changes saved' : (isGroup ? 'Group created' : 'List created'), { intent: { type: 'edit', kind: label, id } });
      afterEdit(saved, success => { if (success) { close(); if (!existing && !isGroup) navigate(id); } });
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
          if (isGroup) setConfirmUngroup(true);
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
    for (const key of Object.keys(changes)) if (!Object.hasOwn(snapshot, key)) snapshot[key] = task[key];
    updateDraft({ changes: { ...draft, ...changes }, step, original: snapshot,
      baseSteps: baseSteps ?? (changes.steps ? task.steps : undefined) });
  }
  function addStep() {
    if (!step.trim()) return;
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
    if (!title) return;
    const reminder = values.reminder ? new Date(values.reminder).getTime() : null;
    const steps = values.steps.map(item => ({ ...item, title: item.title.trim() }));
    if (step.trim()) steps.push({ id: newId(), title: step.trim(), done: false });
    const changes = { ...draft };
    if ('title' in changes) changes.title = title;
    if ('steps' in changes || step.trim()) changes.steps = steps;
    if ('reminder' in changes) {
      changes.reminder = reminder;
      if (reminder !== task.reminder) Object.assign(changes, { reminderDelivered: false, reminderDismissed: false });
    }
    if ('due' in changes || 'repeat' in changes) {
      changes.repeat = values.due ? values.repeat : '';
      if (values.due !== task.due || changes.repeat !== task.repeat) changes.anchorDay = null;
    }
    afterEdit(save(task.id, changes, baseSteps ?? task.steps, original), saved => { if (saved) updateDraft(null); });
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
          if (!saved) return;
          if (draft?.steps) edit({ steps: draft.steps.filter(entry => entry.id !== item.id) });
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


const syncMessages = {
  checking: 'Checking for changes…',
  local: 'Your lists and tasks are saved only in this browser.',
  synced: 'Your lists and tasks are saved to your account.',
  conflict: 'This device and the server have conflicting changes. Choose which version to keep. Export this device’s workspace first if you want a copy.',
};

function GoogleLogo() {
  return (
    <svg className="provider-logo" viewBox="0 0 48 48" aria-hidden="true" focusable="false">
      <path
        fill="#4285F4"
        d="M45.12 24.5c0-1.56-.14-3.06-.4-4.5H24v8.51h11.84c-.51 2.75-2.06 5.08-4.39 6.64v5.52h7.11c4.16-3.83 6.56-9.47 6.56-16.17z"
      />
      <path
        fill="#34A853"
        d="M24 46c5.94 0 10.92-1.97 14.56-5.33l-7.11-5.52c-1.97 1.32-4.49 2.1-7.45 2.1-5.73 0-10.58-3.87-12.31-9.07H4.34v5.7C7.96 41.07 15.4 46 24 46z"
      />
      <path
        fill="#FBBC05"
        d="M11.69 28.18C11.25 26.86 11 25.45 11 24s.25-2.86.69-4.18v-5.7H4.34C2.85 17.09 2 20.45 2 24s.85 6.91 2.34 9.88l7.35-5.7z"
      />
      <path
        fill="#EA4335"
        d="M24 10.75c3.23 0 6.13 1.11 8.41 3.29l6.31-6.31C34.91 4.18 29.93 2 24 2 15.4 2 7.96 6.93 4.34 14.12l7.35 5.7c1.73-5.2 6.58-9.07 12.31-9.07z"
      />
    </svg>
  );
}

function AppleLogo() {
  return (
    <svg
      className="provider-logo"
      viewBox="0 0 384 512"
      fill="currentColor"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M318.7 268.7c-.2-36.7 16.4-64.4 50-84.8-18.8-26.9-47.2-41.7-84.7-44.6-35.5-2.8-74.3 20.7-88.5 20.7-15 0-49.4-19.7-76.4-19.7C63.3 141.2 4 184.8 4 273.5q0 39.3 14.4 81.2c12.8 36.7 59 126.7 107.2 125.2 25.2-.6 43-17.9 75.8-17.9 31.8 0 48.3 17.9 76.4 17.9 48.6-.7 90.4-82.5 102.6-119.3-65.2-30.7-61.7-90-61.7-91.9zm-56.6-164.2c27.3-32.4 24.8-61.9 24-72.5-24.1 1.4-52 16.4-67.9 34.9-17.5 19.8-27.8 44.3-25.6 71.9 26.1 2 49.9-11.4 69.5-34.3z" />
    </svg>
  );
}

function MicrosoftLogo() {
  return (
    <svg className="provider-logo" viewBox="0 0 23 23" aria-hidden="true" focusable="false">
      <rect x="1" y="1" width="10" height="10" fill="#f25022" />
      <rect x="12" y="1" width="10" height="10" fill="#7fba00" />
      <rect x="1" y="12" width="10" height="10" fill="#00a4ef" />
      <rect x="12" y="12" width="10" height="10" fill="#ffb900" />
    </svg>
  );
}

const providerLogos = { microsoft: MicrosoftLogo, google: GoogleLogo, apple: AppleLogo };
const providerLabels = { microsoft: 'Microsoft', google: 'Google', apple: 'Apple' };

export function SignInDialog({ close, continueAsGuest, providers, developmentLogin, startSignIn, hasLocalData }) {
  const configured = providers.filter(provider => Object.hasOwn(providerLabels, provider));
  return <Modal title="Sign in to YouDo" close={close}>
    {(configured.length > 0 || developmentLogin) && <p>{hasLocalData
      ? 'Your lists and tasks from this browser will be added to your account.'
      : 'Sign in to save your lists to your account and use them on other devices.'}</p>}
    <div className="form-stack sign-in-options">
      {configured.length > 1 && <p>Already use YouDo? Sign in as usual, then connect another provider in Data settings.</p>}
      {configured.map((provider, index) => {
        const Logo = providerLogos[provider];
        return <a className="button secondary provider-sign-in" key={provider}
          href={appPath('/auth/' + provider + '/start')} onClick={startSignIn} data-initial-focus={index === 0 ? '' : undefined}>
          <Logo />Sign in with {providerLabels[provider]}
        </a>;
      })}
      {import.meta.env.DEV && developmentLogin && <form method="post" action={appPath('/auth/development')} onSubmit={startSignIn}>
        <button className="button secondary" data-initial-focus={configured.length === 0 ? '' : undefined}>
          Sign in as developer
        </button>
      </form>}
      {configured.length === 0 && !developmentLogin && <p>Sign-in is unavailable on this server.</p>}
      <div className="guest-choice">
        <p id="guest-storage">If you continue without signing in, your lists and tasks will be stored only in this browser. Clearing site data will remove them.</p>
        <button className="button secondary" type="button" onClick={continueAsGuest} aria-describedby="guest-storage">
          Continue without signing in
        </button>
      </div>
    </div>
  </Modal>;
}

function WorkspaceCounts({ workspace }) {
  const count = (items, label) => items.length + ' ' + label + (items.length === 1 ? '' : 's');
  return <p>{[count(workspace.tasks, 'task'), count(workspace.lists, 'list'), count(workspace.groups, 'group')].join(', ')}</p>;
}

function DeviceTransfer({ source, transfer }) {
  const [review, setReview] = useState(false);
  const [message, setMessage] = useState('');
  if (message) { return <p role="status">{message}</p>; }
  if (!source) { return null; }
  if (!review) {
    return <button className="button secondary" onClick={() => setReview(true)}>Add device tasks to account</button>;
  }

  return <div className="form-stack">
    <WorkspaceCounts workspace={source} />
    <p>Add these browser tasks and lists to your account? Conflicting versions will be kept as copies.</p>
    <div className="dialog-inline">
      <button className="button secondary" onClick={() => setReview(false)}>Cancel transfer</button>
      <button className="button primary" onClick={() => {
        try {
          transfer(source);
          setMessage('Tasks queued for sync.');
        } catch {
          setMessage('Could not queue tasks. Reopen Data settings to try again.');
        }
      }}>Add tasks</button>
    </div>
  </div>;
}

export function DataDialog({ close, data, session, sync, error, notifications, deviceTasks, transfer, importWorkspace, onSignOut, signingOut, signOutError }) {
  const [notice, setNotice] = useState(null);
  const [accessKey, setAccessKey] = useState('');
  const [backup, setBackup] = useState(null);
  const [exporting, setExporting] = useState(false);
  const [importing, setImporting] = useState(false);

  function download() {
    setExporting(false);
    const file = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(file);
    const link = document.createElement('a');
    link.href = url;
    link.download = 'youdo-workspace.json';
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
  async function importFile(event) {
    const file = event.target.files?.[0];
    event.target.value = '';
    if (!file) return;
    setNotice(null);
    try {
      setBackup(parseWorkspaceBackup(await file.text()));
    } catch (cause) {
      setNotice({ text: cause instanceof SyntaxError ? 'Choose a valid YouDo JSON backup.' : cause.message, error: true });
    }
  }

  async function acceptImport() {
    setImporting(true);
    try {
      const result = await importWorkspace(backup);
      setBackup(null);
      setNotice(result ? { text: result } : null);
    } catch (cause) {
      setNotice({ text: cause.message, error: true });
    } finally {
      setImporting(false);
    }
  }
  const { status } = sync;
  return <Modal title="Data settings" close={close}>
    <div className="form-stack">
      <p role="status">{status.message ?? syncMessages[status.kind]}</p>
      {session.account && <button type="button" className="button secondary" disabled={signingOut} onClick={onSignOut}>Sign Out</button>}
      {signOutError && <p className="error" role="alert">{signOutError}</p>}
      {session.account && session.moveLegacy && <details open>
        <summary>Move data from an earlier YouDo installation</summary>
        <form className="form-stack" onSubmit={async event => {
          event.preventDefault();
          setAccessKey('');
          try {
            if (sync.claim) {
              await sync.claim(accessKey.trim());
              setNotice({ text: 'Workspace moved to your account.' });
              return;
            }
            const response = await siteFetch(browserOp.CLAIM, appPath('/api/workspace/claim'), {
              method: 'POST', headers: { 'Content-Type': 'application/json', 'X-YouDo-Account': session.account.id },
              body: JSON.stringify({ key: accessKey.trim() }),
            });
            if (response.status === 401) { session.onExpired(); return; }
            if (response.status === 409) throw serverError(response, 'This workspace was already moved, or your account already has synced tasks.');
            if (response.status === 403) throw serverError(response, 'The previous access key was rejected.');
            if (!response.ok) throw serverError(response, 'The existing workspace could not be moved.');
            setNotice({ text: 'Workspace moved to your account.' });
            void sync.retry();
          } catch (cause) { setNotice({ error: true, text: cause.message, requestId: cause.requestId }); }
        }}>
          <label>Previous access key
            <input type="password" value={accessKey} autoComplete="off" onChange={event => setAccessKey(event.target.value)} />
          </label>
          <button className="button secondary" disabled={!/^[a-f0-9]{64}$/i.test(accessKey.trim())}>Move workspace to this account</button>
        </form>
      </details>}
      {status.kind === 'conflict' && (sync.conflict ? <div className="form-stack">
        {sync.conflict.changes[0]?.desired?.title && <p>Your edit · {sync.conflict.changes[0].desired.title}</p>}
        {sync.conflict.remote?.title && <p>Current task · {sync.conflict.remote.title}</p>}
        <div className="dialog-inline">
          <button type="button" className="button secondary" onClick={() => sync.resolve('server')}>Use current version</button>
          {sync.conflict.operation.type === 'patch' && sync.conflict.remote && <button type="button" className="button secondary"
            onClick={() => sync.resolve('device')}>Keep my edit</button>}
        </div>
      </div> : <div className="dialog-inline">
        <button type="button" className="button secondary" onClick={() => sync.resolve('server')}>Use server version</button>
        <button type="button" className="button secondary" onClick={() => sync.resolve('device')}>Keep this device</button>
      </div>)}
      {['offline', 'error'].includes(status.kind) && <button type="button" className="button secondary"
        onClick={() => sync.retry()}>Try saving again</button>}
      {session.account && status.kind === 'synced' &&
        <button className="button secondary" onClick={() => sync.retry()}>Sync now</button>}
      {notifications && <>
        <button className="button secondary" onClick={notifications.toggle}>
          {notifications.enabled ? 'Disable browser reminders' : 'Enable browser reminders'}
        </button>
        <p className="muted" role="status">{notifications.message || 'Browser reminders work while YouDo is open.'}</p>
      </>}
      <DeviceTransfer source={deviceTasks} transfer={transfer} />
      {exporting ? <>
        <p>Anyone with this file can read your tasks and notes.</p>
        <div className="dialog-inline">
          <button className="button secondary" onClick={() => setExporting(false)}>Cancel export</button>
          <button className="button primary" onClick={download}>Download backup</button>
        </div>
      </> : <button className="button secondary" onClick={() => setExporting(true)}>Export workspace</button>}
      {backup ? <>
        <h3>Review import</h3>
        <WorkspaceCounts workspace={backup} />
        <div className="dialog-inline">
          <button className="button secondary" disabled={importing} onClick={() => setBackup(null)}>Cancel import</button>
          <button className="button primary" disabled={importing} onClick={acceptImport}>Import tasks</button>
        </div>
      </> : <label>Import workspace<input type="file" accept=".json,application/json" onChange={importFile} /></label>}
      <SignInMethods session={session} synced={status.kind === 'synced'} refresh={sync?.retry} />
      <AccountDeletion session={session} />
      <RequestDetails id={status.requestId ?? status.conflict?.requestId} />
      <RequestDetails id={notice?.requestId} />
      {session.browserTelemetry === true && <p className="muted">YouDo measures how often site requests run and how they end.</p>}
      {notice && <p className={notice.error ? 'error' : 'muted'} role={notice.error ? 'alert' : 'status'}>{notice.text}</p>}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="dialog-actions"><button className="button primary" onClick={close}>Done</button></div>
    </div>
  </Modal>;
}
