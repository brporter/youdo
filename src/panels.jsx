import { useEffect, useRef, useState } from 'react';
import { Icon } from './icons';
import { dateInputValue, INBOX, listName, newId, views } from './tasks';
import { parseWorkspaceBackup } from './sync';

export function IconButton({ icon, label, ...props }) {
  return <button type="button" className="icon-button" aria-label={label} title={label} {...props}>
    <Icon name={icon} />
  </button>;
}

export function Sidebar({ data, view, navigate, openDialog, query, setQuery, syncStatus }) {
  const [collapsed, setCollapsed] = useState([]);
  function navItem(id, label, icon) {
    return <button type="button" className="nav-item" aria-current={view === id ? 'page' : undefined}
      onClick={() => navigate(id)} key={id}><Icon name={icon} size={18} /><span>{label}</span></button>;
  }
  return <>
    <div className="brand"><Icon name="logo" size={34} /><span>YouDo</span></div>
    <div className="search">
      <Icon name="search" size={17} />
      <input aria-label="Search tasks" placeholder="Search tasks" value={query}
        onChange={event => { setQuery(event.target.value); navigate('search', false); }}
        onKeyDown={event => { if (event.key === 'Enter') navigate('search'); }} />
    </div>
    <nav aria-label="Lists" className="list-nav">
      <div className="built-in">{views.map(item => navItem(item.id, item.label, item.icon))}</div>
      <div className="lists-heading">
        <h2>My lists</h2>
        <IconButton icon="more" label="Manage lists and groups" onClick={() => openDialog({ kind: 'organize' })} />
      </div>
      {data.lists.filter(list => !list.groupId).map(list => navItem(list.id, list.name, 'list'))}
      {data.groups.map(group => {
        const expanded = !collapsed.includes(group.id);
        return <div className="nav-group" key={group.id}>
          <button type="button" className="nav-item group-toggle" aria-expanded={expanded}
            onClick={() => setCollapsed(expanded ? [...collapsed, group.id] : collapsed.filter(id => id !== group.id))}>
            <Icon name="folder" size={17} /><span>{group.name}</span><Icon name={expanded ? 'down' : 'right'} size={14} />
          </button>
          {expanded && <div className="group-children">
            {data.lists.filter(list => list.groupId === group.id).map(list => navItem(list.id, list.name, 'list'))}
          </div>}
        </div>;
      })}
      <button type="button" className="nav-item new-list" onClick={() => openDialog({ kind: 'newList' })}>
        <Icon name="plus" size={18} />New list
      </button>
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

export function ListDialog({ dialog, data, close, commit, navigate, setDialog, error }) {
  const list = data.lists.find(item => item.id === dialog.id);
  const group = data.groups.find(item => item.id === dialog.id);
  const [name, setName] = useState((dialog.kind.endsWith('Group') ? group : list)?.name ?? '');
  const [groupId, setGroupId] = useState(list?.groupId ?? '');
  const [destination, setDestination] = useState(INBOX);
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

  if (dialog.kind === 'deleteList' && list) {
    return <Modal title={'Delete ' + list.name} close={close}>
      <form className="form-stack" onSubmit={event => {
        event.preventDefault();
        const saved = commit(current => ({
          ...current, lists: current.lists.filter(item => item.id !== list.id),
          tasks: destination === '' ? current.tasks.filter(task => task.listId !== list.id)
            : current.tasks.map(task => task.listId === list.id ? { ...task, listId: destination } : task),
        }), 'List deleted', { undoable: true });
        if (saved) { close(); navigate(INBOX); }
      }}>
        {affected.length > 0 ? <label><span id="delete-destination-label">What should happen to the {affected.length === 1 ? 'task' : affected.length + ' tasks'}?</span>
          <select aria-labelledby="delete-destination-label" value={destination} onChange={event => setDestination(event.target.value)}>
            <option value={INBOX}>Move to Inbox</option>
            {data.lists.filter(item => item.id !== list.id).map(item => <option key={item.id} value={item.id}>Move to {item.name}</option>)}
            <option value="">Delete the tasks</option>
          </select>
        </label> : <p>This list is empty.</p>}
        {error && <p className="error" role="alert">{error}</p>}
        <div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button>
          <button className="button destructive">Delete list</button></div>
      </form>
    </Modal>;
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
      }), existing ? 'Changes saved' : (isGroup ? 'Group created' : 'List created'));
      if (saved) { close(); if (!existing && !isGroup) navigate(id); }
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
          if (!isGroup) { setDialog({ kind: 'deleteList', id: list.id }); return; }
          if (commit(current => ({
            ...current, groups: current.groups.filter(item => item.id !== group.id),
            lists: current.lists.map(item => item.groupId === group.id ? { ...item, groupId: '' } : item),
          }), 'Lists ungrouped', { undoable: true })) close();
        }}>{isGroup ? 'Ungroup lists' : 'Delete list'}</button>
      </div>}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="dialog-actions"><button type="button" className="button secondary" onClick={close}>Cancel</button>
        <button className="button primary" disabled={!name.trim()}>{existing ? 'Save changes' : 'Create ' + label}</button></div>
    </form>
  </Modal>;
}

export function TaskEditor({ task, data, today, save, plan, remove, error, sort, reorder }) {
  const fields = {
    title: task.title, notes: task.notes, steps: task.steps, due: task.due,
    reminder: task.reminder === null ? '' : dateInputValue(task.reminder),
    repeat: task.repeat, listId: task.listId,
  };
  const [draft, setDraft] = useState(null);
  const [step, setStep] = useState('');
  const values = { ...fields, ...draft };
  function edit(changes) {
    setDraft(previous => ({ ...previous, ...changes }));
  }
  function addStep() {
    if (!step.trim()) return;
    edit({ steps: [...values.steps, { id: newId(), title: step.trim(), done: false }] });
    setStep('');
  }
  const hasToday = task.selectedDate === today;
  const ordered = sort === 'manual' ? data.tasks.filter(item => item.listId === task.listId && item.completedAt == null) : [];
  const position = ordered.findIndex(item => item.id === task.id);
  return <form className="task-editor form-stack" onSubmit={event => {
    event.preventDefault();
    const title = values.title.trim();
    if (!title) return;
    const reminder = values.reminder ? new Date(values.reminder).getTime() : null;
    const steps = values.steps.filter(item => item.title.trim()).map(item => ({ ...item, title: item.title.trim() }));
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
    if (save(task.id, changes)) { setDraft(null); setStep(''); }
  }}>
    <label>Task name<input value={values.title} required onChange={event => edit({ title: event.target.value })} /></label>
    {task.completedAt == null && <button type="button" className="plan-button" aria-pressed={hasToday} onClick={() => plan(task.id)}>
      <Icon name="sun" size={18} />{hasToday ? 'Remove from Today' : 'Add to Today'}
    </button>}
    <fieldset className="steps">
      <legend>Steps</legend>
      {values.steps.map((item, index) => <div className="step" key={item.id}>
        <input type="checkbox" aria-label={'Complete step ' + item.title} checked={item.done}
          onChange={event => edit({ steps: values.steps.map(entry => entry.id === item.id ? { ...entry, done: event.target.checked } : entry) })} />
        <input aria-label={'Step ' + (index + 1)} value={item.title}
          onChange={event => edit({ steps: values.steps.map(entry => entry.id === item.id ? { ...entry, title: event.target.value } : entry) })} />
        <IconButton icon="close" label={'Remove step ' + (index + 1)}
          onClick={() => edit({ steps: values.steps.filter(entry => entry.id !== item.id) })} />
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
    {position >= 0 && ordered.length > 1 && <div className="dialog-inline reorder-task">
      <button type="button" className="button secondary" disabled={position === 0} onClick={() => reorder(task.id, -1)}>Move up</button>
      <button type="button" className="button secondary" disabled={position === ordered.length - 1} onClick={() => reorder(task.id, 1)}>Move down</button>
    </div>}
    {error && <p className="error" role="alert">{error}</p>}
    <div className="editor-actions">
      <IconButton icon="trash" label="Delete task" onClick={() => remove(task.id)} />
      <button className="button primary" disabled={(!draft && !step.trim()) || !values.title.trim()}>Save changes</button>
    </div>
  </form>;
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

const providerLabels = { microsoft: 'Microsoft', google: 'Google', apple: 'Apple' };

export function SignInDialog({ close, continueAsGuest, providers, startSignIn, hasLocalData }) {
  return <Modal title="Sign in to YouDo" close={close}>
    <p>{hasLocalData
      ? 'Your lists and tasks from this browser will be added to your account.'
      : 'Sign in to save your lists to your account and use them on other devices.'}</p>
    <div className="form-stack">
      {providers.filter(provider => Object.hasOwn(providerLabels, provider)).map((provider, index) => (
        <a className={'button ' + (index === 0 ? 'primary' : 'secondary')} key={provider}
          href={'/auth/' + provider + '/start'} onClick={startSignIn} data-initial-focus={index === 0 ? '' : undefined}>
          Sign in with {providerLabels[provider]}
        </a>
      ))}
      <div className="guest-choice">
        <p id="guest-storage">If you continue without signing in, your lists and tasks will be stored only in this browser. Clearing site data will remove them.</p>
        <button className="button secondary" type="button" onClick={continueAsGuest} aria-describedby="guest-storage">
          Continue without signing in
        </button>
      </div>
    </div>
  </Modal>;
}

export function DataDialog({ close, data, session, sync, error, importWorkspace }) {
  const [notice, setNotice] = useState(null);
  const [accessKey, setAccessKey] = useState('');
  function download() {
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
    try {
      if (file.size > 4_000_000) throw new Error('Choose a YouDo backup smaller than 4 MB.');
      const result = importWorkspace(parseWorkspaceBackup(await file.text()));
      setNotice(result ? { text: result } : null);
    } catch (cause) {
      setNotice({ text: cause instanceof SyntaxError ? 'Choose a valid YouDo JSON backup.' : cause.message, error: true });
    }
  }
  const { status } = sync;
  return <Modal title="Data settings" close={close}>
    <div className="form-stack">
      <p role="status">{status.message ?? syncMessages[status.kind]}</p>
      {session.account && <button type="button" className="button secondary" onClick={async () => {
        try { await session.signOut(); }
        catch { setNotice({ error: true, text: 'Could not sign out. Try again.' }); }
      }}>Sign out</button>}
      {session.account && session.moveLegacy && <details open>
        <summary>Move data from an earlier YouDo installation</summary>
        <form className="form-stack" onSubmit={async event => {
          event.preventDefault();
          setAccessKey('');
          try {
            const response = await fetch('/api/workspace/claim', {
              method: 'POST', headers: { 'Content-Type': 'application/json', 'X-YouDo-Account': session.account.id },
              body: JSON.stringify({ key: accessKey.trim() }),
            });
            if (response.status === 401) { session.onExpired(); return; }
            if (response.status === 409) throw new Error('This workspace was already moved, or your account already has synced tasks.');
            if (response.status === 403) throw new Error('The previous access key was rejected.');
            if (!response.ok) throw new Error('The existing workspace could not be moved.');
            setNotice({ text: 'Workspace moved to your account.' });
            void sync.retry();
          } catch (cause) { setNotice({ error: true, text: cause.message }); }
        }}>
          <label>Previous access key
            <input type="password" value={accessKey} autoComplete="off" onChange={event => setAccessKey(event.target.value)} />
          </label>
          <button className="button secondary" disabled={!/^[a-f0-9]{64}$/i.test(accessKey.trim())}>Move workspace to this account</button>
        </form>
      </details>}
      {status.kind === 'conflict' && <div className="dialog-inline">
        <button type="button" className="button secondary" onClick={() => sync.resolve('server')}>Use server version</button>
        <button type="button" className="button secondary" onClick={() => sync.resolve('device')}>Keep this device</button>
      </div>}
      {['offline', 'error'].includes(status.kind) && <button type="button" className="button secondary"
        onClick={() => sync.retry()}>Try saving again</button>}
      <button type="button" className="button secondary" onClick={download}>Export workspace</button>
      <label>Import workspace<input type="file" accept=".json,application/json" onChange={importFile} /></label>
      {notice && <p className={notice.error ? 'error' : 'muted'} role={notice.error ? 'alert' : 'status'}>{notice.text}</p>}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="dialog-actions"><button className="button primary" onClick={close}>Done</button></div>
    </div>
  </Modal>;
}
