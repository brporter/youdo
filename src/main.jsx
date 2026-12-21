import { pendingDeletion } from './deletion';
import { useReminders } from './useReminders';
import { interaction, browserOp, siteFetch, startBrowserReports } from './telemetry.js';
import { afterEdit } from './edit-result.js';
import { appStorageKey, appPath } from './app-path.js';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { InvitationDialog, pendingInvitation, SharedTasks, SharingDialog, useShares } from './sharing';
import { TaskRows } from './taskRows';
import { Icon } from './icons';
import { ConfirmDialog, IconButton, ListDialog, Modal, Sidebar, SuggestionPanel, TaskEditor, DataDialog, RequestDetails, SignInDialog } from './panels';
import {
  completeTask, createTask, dateKey, emptyWorkspace, INBOX, listName, matchingTasks, moveItem, plusDays,
  prettyDate, reopenTask, reorderListTask, scheduledDate, sortTasks,
  suggestions, updateTask, views, visibleTasks, workspaceStorage,
} from './tasks';
import { mergeSteps, StepConflict, mergeWorkspaces, sameValue, SYNC_EVENT } from './sync';
import { useSync } from './useSync';
import { useItemSync } from './sync/useItemSync.js';
import './style.css';

const saveError = 'Changes could not be saved to this browser. Try again.';
const emptyMessages = {
  today: ['Your day is open', 'Add a task or open Suggestions to choose work from your lists.'],
  inbox: ['Inbox is empty', 'Add a task here to capture it for later.'],
  upcoming: ['Nothing scheduled', 'Add a task with a due date to see it here.'],
  priority: ['No priority tasks', 'Flag a task to see it here.'],
  completed: ['No completed tasks', 'Tasks you finish will appear here.'],
};

function Composer({ view, today, tasks, taskSource, edit, reopen, remove, add, error, inputRef }) {
  const [title, setTitle] = useState('');
  const [due, setDue] = useState(view === 'upcoming' ? today : '');
  const [priority, setPriority] = useState(view === 'priority');
  const [options, setOptions] = useState(view === 'upcoming');
  const matches = matchingTasks(tasks, title);
  return <form className="composer" onSubmit={event => {
    event.preventDefault();
    if (!title.trim() || (view === 'upcoming' && !due)) return;
    afterEdit(add({ title: title.trim(), due, priority }), saved => {
      if (saved) {
        setTitle('');
        setDue(view === 'upcoming' ? today : '');
        setPriority(view === 'priority');
        inputRef.current?.focus();
      }
    });
  }}>
    <div className="composer-line">
      <Icon name="plus" size={20} />
      <input ref={inputRef} aria-label="Task title" placeholder="Add a task" value={title} required
        onChange={event => setTitle(event.target.value)} />
      {view !== 'upcoming' && <IconButton icon="calendar" label="Capture options" aria-expanded={options}
        onClick={() => setOptions(!options)} />}
      <button className="button primary" disabled={!title.trim() || (view === 'upcoming' && !due)}>Add task</button>
    </div>
    <span className="status-region" role="status">
      {matches.length > 0 && (matches.length === 1 ? 'One matching task' : matches.length + ' matching tasks')}
    </span>
    {matches.length > 0 && <ul className="composer-matches" aria-label="Matching tasks">
      {matches.map(task => {
        const context = [taskSource(task), task.completedAt != null && 'Completed'].filter(Boolean).join(' · ');
        return <li key={task.id}>
          <button type="button" className="composer-match" onClick={() => edit(task.id)}>
            <span>
              <span className="composer-match-title">{task.title}</span>
              {context && <small>{context}</small>}
            </span>
            <span className="composer-match-action">Edit</span>
          </button>
          <div className="composer-match-actions">
            {task.completedAt != null && <button type="button" className="button secondary" aria-label={'Reopen ' + task.title}
              onClick={() => reopen(task.id)}>Reopen</button>}
            <button type="button" className="button text-danger" aria-label={'Delete ' + task.title}
              onClick={() => remove(task)}>Delete</button>
          </div>
        </li>;
      })}
    </ul>}
    {options && <div className="composer-options">
      <label>Due date<input type="date" value={due} required={view === 'upcoming'} onChange={event => setDue(event.target.value)} /></label>
      {view !== 'priority' && <label className="checkbox-label"><input type="checkbox" checked={priority}
        onChange={event => setPriority(event.target.checked)} />Mark as priority</label>}
    </div>}
    {error && <p className="error composer-error" role="alert">{error}</p>}
  </form>;
}

function useWorkspace(storage) {
  const [state, setState] = useState(() => {
    try { return { data: storage.read().workspace, loadError: '' }; }
    catch { return { data: emptyWorkspace(), loadError: 'Your saved tasks could not be loaded. Reload to try again.' }; }
  });
  useEffect(() => {
    function refresh(event) {
      if (event.type === 'storage' && event.key !== storage.key && event.key !== null) return;
      if (event.type === SYNC_EVENT && event.detail !== storage.key) return;
      try { setState({ data: storage.read().workspace, loadError: '' }); }
      catch { setState(previous => ({ ...previous, loadError: 'Your saved tasks could not be loaded. Reload to try again.' })); }
    }
    window.addEventListener('storage', refresh);
    window.addEventListener(SYNC_EVENT, refresh);
    return () => {
      window.removeEventListener('storage', refresh);
      window.removeEventListener(SYNC_EVENT, refresh);
    };
  }, [storage]);
  return [state, setState];
}

function deviceWorkspace(storage) {
  try {
    if (storage.pendingTransfer()) { return null; }
    const source = workspaceStorage().read().workspace;
    return Object.values(source).some(items => items.length) ? source : null;
  } catch {
    return null;
  }
}

function App({ storage, session }) {
  const [{ data: legacyData, loadError }, setWorkspace] = useWorkspace(storage);
  const [itemState, itemRunner] = useItemSync(session.itemSync && session.account?.id, null, storage, session.onExpired);
  const data = itemState?.data ?? legacyData;
  const legacySync = useSync(data, storage, session);
  const sync = session.itemSync ? {
    status: itemState?.status ?? { kind: 'checking' }, conflict: itemState?.conflict,
    retry: () => itemRunner.current?.wake(), resolve: choice => itemRunner.current?.resolve(choice === 'device'),
    claim: key => itemRunner.current?.claim(key),
  } : legacySync;
  const [view, setView] = useState('today');
  const [invitation, setInvitation] = useState(pendingInvitation);
  const sharing = useShares(session.sharing && session.account?.id, session.itemSync);
  const sharedView = view.startsWith('shared:');
  const received = sharing.shares.find(share => !share.owned && 'shared:' + share.id === view);
  const ownedShares = sharing.shares.filter(share => share.owned && share.listId === view);
  const [query, setQuery] = useState('');
  const [drafts, setDrafts] = useState(() => new Map());
  function updateDraft(id, draft) {
    if (!draft) setFailure(null);
    setDrafts(current => {
      const next = new Map(current);
      if (draft) next.set(id, draft);
      else next.delete(id);
      return next;
    });
  }
  const searchInput = useRef(null);
  const [pane, setPane] = useState(null);
  const [drawer, setDrawer] = useState(false);
  const [dialog, setDialog] = useState(() => session.moveLegacy || session.suggestLink || pendingDeletion() ? { kind: 'data' } : null);
  // Keep the reviewed snapshot stable if another tab edits the guest workspace.
  const deviceTasks = useMemo(() => session.account && dialog?.kind === 'data'
    ? deviceWorkspace(storage) : null, [session.account, dialog, storage]);
  const [clock, setClock] = useState(Date.now);
  const [completedOpen, setCompletedOpen] = useState(false);
  const [feedback, setFeedback] = useState(null);
  const [undoEntry, setUndoEntry] = useState(null);
  const [failure, setFailure] = useState(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  const [signOutFailure, setSignOutFailure] = useState(null);
  const signOutError = 'Could not sign out. Try again.';
  const [confirmSignOut, setConfirmSignOut] = useState(null);
  async function requestSignOut(location, decision) {
    if (itemState?.pending && !decision) { setConfirmSignOut(location); return; }
    setConfirmSignOut(null);
    setSigningOut(true);
    setSignOutFailure(null);
    try {
      if (decision === 'discard') await itemRunner.current?.discardPending();
      await session.signOut();
    }
    catch {
      if (decision === 'discard') void itemRunner.current?.resume();
      setSignOutFailure(location);
    }
    finally { setSigningOut(false); }
  }
  const focusReturn = useRef(null);
  const afterRender = useRef(null);
  const viewHeading = useRef(null);
  const composerInput = useRef(null);
  const paneBack = useRef(null);
  const suggestionEmpty = useRef(null);
  const undoButton = useRef(null);
  const main = useRef(null);
  const scrollPosition = useRef(0);
  const today = dateKey(new Date(clock));
  const activeList = data.lists.find(list => list.id === view);
  const activeView = views.find(item => item.id === view);
  const activeTask = data.tasks.find(task => task.id === pane?.id);
  const showPane = pane?.kind === 'suggestions' || Boolean(activeTask);
  const contextError = location => failure?.location === location ? failure.message : '';

  function commit(transform, message, { undoable = false, location = 'main', intent } = {}) {
    const started = performance.now();
    function fail(error) {
      setFailure({ location, message: error instanceof StepConflict ? error.message : saveError });
      return false;
    }
    try {
      const before = session.itemSync ? data : storage.read().workspace;
      const after = transform(before);
      if (after === before) return false;
      function finish(action) {
        interaction(intent?.type ?? 'edit');
        requestAnimationFrame(() => interaction('render', performance.now() - started));
        setFailure(null);
        setUndoEntry(undoable ? (session.itemSync ? { action } : { before, after }) : null);
        setFeedback(message ? { message } : null);
        return true;
      }
      if (session.itemSync) {
        if (!itemRunner.current || !intent) throw new Error('Could not open the edit queue');
        return itemRunner.current.enqueue(intent, before, after).then(action => action ? finish(action) : false).catch(fail);
      }
      storage.write(after);
      setWorkspace({ data: after, loadError: '' });
      return finish();
    } catch (error) { return fail(error); }
  }

  useEffect(() => {
    if (!feedback || undoEntry) return;
    const timer = window.setTimeout(() => setFeedback(null), 4500);
    return () => window.clearTimeout(timer);
  }, [feedback, undoEntry]);

  async function undo() {
    if (!undoEntry) return;
    interaction('undo');
    try {
      if (session.itemSync) {
        if (!itemRunner.current) return;
        await itemRunner.current.undo(undoEntry.action);
      } else {
      if (!sameValue(storage.read().workspace, undoEntry.after)) {
        setUndoEntry(null);
        setFeedback({ message: 'Undo is no longer available because the workspace changed.' });
        return;
      }
      storage.write(undoEntry.before);
      setWorkspace({ data: undoEntry.before, loadError: '' });
      }
      setUndoEntry(null);
      setFailure(null);
      setFeedback({ message: 'Change undone' });
      requestAnimationFrame(() => (showPane ? paneBack.current : viewHeading.current)?.focus());
    } catch (error) { setFailure({ location: 'undo', message: session.itemSync ? error.message : saveError }); }
  }

  useEffect(() => {
    function tick() { setClock(Date.now()); }
    const id = window.setInterval(tick, 5_000);
    const now = new Date();
    const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
    const rollover = window.setTimeout(tick, Math.max(0, midnight.getTime() - now.getTime()));
    window.addEventListener('focus', tick);
    document.addEventListener('visibilitychange', tick);
    return () => {
      window.clearInterval(id);
      window.clearTimeout(rollover);
      window.removeEventListener('focus', tick);
      document.removeEventListener('visibilitychange', tick);
    };
  }, [today]);

  // A reminder stays visible until dismissed, including after a reload.
  useEffect(() => {
    if (!data.tasks.some(task => task.completedAt == null && !task.reminderDelivered && task.reminder !== null && task.reminder <= clock)) return;
    if (session.itemSync) {
      if (!itemRunner.current) return;
      for (const task of data.tasks.filter(task => task.completedAt == null && !task.reminderDelivered
        && task.reminder !== null && task.reminder <= clock)) {
        const after = updateTask(data, task.id, { reminderDelivered: true });
        void itemRunner.current.enqueue({ type: 'edit', kind: 'task', id: task.id, reminderClaim: task.reminder }, data, after).catch(() => {
          setFailure({ location: 'reminder', message: 'Reminder status could not be saved. YouDo will retry.' });
        });
      }
      return;
    }
    try {
      const current = storage.read().workspace;
      const updated = {
        ...current, tasks: current.tasks.map(task => task.completedAt == null && !task.reminderDelivered &&
          task.reminder !== null && task.reminder <= clock ? { ...task, reminderDelivered: true } : task),
      };
      if (sameValue(current, updated)) return;
      storage.write(updated);
      setWorkspace({ data: updated, loadError: '' });
      // Keep an existing undo available when only delivery flags changed.
      setUndoEntry(entry => entry && sameValue(entry.after, current) ? {
        before: { ...entry.before, tasks: entry.before.tasks.map(task => {
          const delivered = updated.tasks.find(item => item.id === task.id);
          return delivered && delivered.reminder === task.reminder && delivered.reminderDelivered
            ? { ...task, reminderDelivered: true } : task;
        }) }, after: updated,
      } : entry);
      setFailure(previous => previous?.location === 'reminder' ? null : previous);
    } catch { setFailure({ location: 'reminder', message: 'Reminder status could not be saved. YouDo will retry.' }); }
  }, [clock, data, session.itemSync]);

  useEffect(() => {
    if (activeList || activeView || view === 'search' || sharedView) return;
    setView(INBOX);
  }, [activeList, activeView, view, sharedView]);

  useLayoutEffect(() => {
    const action = afterRender.current;
    afterRender.current = null;
    action?.();
  });

  function navigate(id, closeDrawer = true) {
    if (id !== view) { interaction(views.some(item => item.id === id) ? 'filter' : 'navigate'); }
    setView(id);
    setPane(null);
    setFailure(null);
    setCompletedOpen(false);
    setMenuOpen(false);
    if (closeDrawer) {
      setDrawer(false);
      if (id === view && !showPane && !drawer) viewHeading.current?.focus();
      else afterRender.current = () => viewHeading.current?.focus();
    }
    if (main.current) main.current.scrollTop = 0;
  }

  function openPane(next, opener) {
    focusReturn.current = opener;
    scrollPosition.current = main.current?.scrollTop ?? 0;
    setPane(next);
    setFailure(null);
    afterRender.current = () => paneBack.current?.focus();
  }

  function closePane() {
    setPane(null);
    setFailure(null);
    afterRender.current = () => {
      if (main.current) main.current.scrollTop = scrollPosition.current;
      const target = focusReturn.current?.isConnected ? focusReturn.current : viewHeading.current;
      target?.focus({ preventScroll: true });
    };
  }

  function openDialog(next) {
    setFailure(null);
    setMenuOpen(false);
    setDrawer(false);
    setDialog(next);
  }

  function closeDialog() {
    setDialog(null);
    setFailure(null);
  }

  function addTask(fields) {
    const task = createTask({ ...fields, listId: activeList?.id ?? INBOX, selectedDate: view === 'today' ? dateKey() : '' });
    return commit(current => ({ ...current, tasks: [...current.tasks, task] }), 'Task added', { location: 'composer', intent: { type: 'edit', kind: 'task', id: task.id } });
  }

  function changeTask(id, changes, message, location = 'main') {
    return commit(current => current.tasks.some(task => task.id === id) ? updateTask(current, id, changes) : current,
      message, { location, intent: { type: 'edit', kind: 'task', id } });
  }

  function toggleToday(id) {
    const selected = data.tasks.find(task => task.id === id)?.selectedDate === dateKey();
    const source = document.activeElement;
    afterEdit(changeTask(id, { selectedDate: selected ? '' : dateKey() },
      selected ? 'Removed from Today' : 'Added to Today', 'pane'), saved => {
      if (!saved || pane?.kind !== 'suggestions') return;
      requestAnimationFrame(() => {
        if (!source?.isConnected) {
          (document.querySelector('.suggestions button') ?? suggestionEmpty.current ?? paneBack.current)?.focus();
        }
      });
    });
  }

  async function toggleCompletion(id) {
    const task = data.tasks.find(item => item.id === id);
    if (!task) return;
    if (task.completedAt != null && task.successorId) {
      const successor = data.tasks.find(item => item.id === task.successorId);
      if (!successor || successor.completedAt != null) {
        setFeedback({ message: 'Only the latest occurrence with an open successor can be reopened.' });
        return;
      }
      openDialog({ kind: 'reopen', id, successorId: successor.id, successorTitle: successor.title, successorDue: successor.due });
      return;
    }
    const now = Date.now();
    const source = document.activeElement;
    const saved = await commit(current => {
      const latest = current.tasks.find(item => item.id === id);
      if (!latest || latest.completedAt !== task.completedAt) return current;
      return latest.completedAt != null ? reopenTask(current, latest) : completeTask(current, latest, now);
    }, task.completedAt != null ? 'Task reopened' : 'Task completed', { undoable: true, intent: { type: 'completion', kind: 'task', id } });
    if (saved) requestAnimationFrame(() => {
      if (!source?.isConnected) undoButton.current?.focus();
    });
  }

  function requestTaskDeletion(task) {
    openDialog({ kind: 'deleteTask', id: task.id, title: task.title });
  }

  function confirmTaskDeletion() {
    const saved = commit(current => {
      const tasks = current.tasks.filter(task => task.id !== dialog.id);
      return tasks.length === current.tasks.length ? current : { ...current, tasks };
    }, 'Task deleted', { undoable: true, location: 'dialog', intent: { type: 'edit', kind: 'task', id: dialog.id } });
    afterEdit(saved, success => {
      if (!success) return;
      updateDraft(dialog.id, null);
      closeDialog();
      if (activeTask?.id === dialog.id) closePane();
      else afterRender.current = () => composerInput.current?.focus();
    });
  }

  const todo = sortTasks(visibleTasks(data.tasks, view, today, query), activeList?.sort);
  const taskSource = task => activeList || view === INBOX ? '' : listName(data.lists, task.listId);
  const open = todo.filter(task => task.completedAt == null);
  const completed = todo.filter(task => task.completedAt != null);
  const suggested = pane?.kind === 'suggestions' ? suggestions(data.tasks, today) : [];
  const reminders = data.tasks.filter(task => task.reminderDelivered && !task.reminderDismissed && task.completedAt == null);
  const notifications = useReminders(storage.key, reminders, task => {
    setDialog(null);
    navigate(task.listId);
    openPane({ kind: 'task', id: task.id }, viewHeading.current);
  });
  const heading = activeView?.label ?? activeList?.name ?? received?.name ?? (sharedView ? 'Shared list' : 'Search');
  const icon = sharedView || ownedShares.length ? 'sharedList' : activeView?.icon ?? (activeList ? 'list' : 'search');
  const todayDate = prettyDate(today, { weekday: 'long', month: 'long', day: 'numeric' });
  const subtitle = view === 'today' ? todayDate : ({
    inbox: 'Tasks without a list', upcoming: 'Due dates and reminders', priority: 'Flagged tasks', completed: 'Finished tasks across your lists',
  })[activeView?.id];
  const empty = view === 'search' ? (query.trim() ? ['No matching tasks', 'Try another title, step, note, or hashtag.'] : ['Search your tasks', 'Enter a title, step, note, or hashtag.'])
    : emptyMessages[activeView?.id] ?? ['This list is empty', 'Add a task to get started.'];
  const shareTarget = dialog?.kind === 'share' && data.lists.find(list => list.id === dialog.id);
  function search(value) {
    if (!query && value) { interaction('search'); }
    setQuery(value);
  }

  const sidebarProps = { data, canShare: session.sharing && session.account, shares: sharing.shares, view, navigate, openDialog, query, setQuery: search, openSearch: () => {
    navigate('search', drawer);
    if (drawer) afterRender.current = () => searchInput.current?.focus();
  }, syncStatus: sync.status.kind };
  const canSignIn = !session.account;
  const developmentLogin = import.meta.env.DEV && session.developmentLogin === true;
  const welcome = canSignIn && (session.providers.length > 0 || developmentLogin) && !session.guestChoice && !drawer && !dialog && !invitation;
  const showSignIn = welcome || (canSignIn && dialog?.kind === 'signin');

  function continueAsGuest() {
    session.continueAsGuest();
    closeDialog();
    if (welcome) requestAnimationFrame(() => composerInput.current?.focus());
  }
  const siblingLists = activeList ? data.lists.filter(list => list.groupId === activeList.groupId) : [];
  const listIndex = siblingLists.findIndex(list => list.id === view);

  function renderRows(tasks) {
    return <TaskRows key={'tasks-' + view} tasks={tasks} today={today} taskSource={taskSource}
      open={(id, opener) => openPane({ kind: 'task', id }, opener)} complete={toggleCompletion}
      prioritize={task => changeTask(task.id, { priority: !task.priority }, task.priority ? 'Priority removed' : 'Marked as priority')}
      onReorder={activeList?.sort === 'manual' ? (id, targetId) =>
        commit(current => reorderListTask(current, view, id, targetId), 'Task order saved', { intent: { type: 'reorder', kind: 'task', id } }) : undefined} />;
  }

  const viewHeadingBlock = (
    <div className="view-heading">
      <span className="view-icon"><Icon name={icon} size={25}/></span>
      <div><h1 ref={viewHeading} tabIndex={-1}>{heading}</h1>{subtitle && <p>{subtitle}</p>}</div>
    </div>
  );
  const viewActions = (
    <div className="view-actions">
      {activeList && <div className="list-tools">
        <label className="sort-field"><Icon name="sort" size={18} /><select aria-label="Sort tasks" value={activeList.sort}
          onChange={event => {
            const sort = event.target.value;
            commit(current => ({ ...current, lists: current.lists.map(list => list.id === view ? { ...list, sort } : list) }), 'Sort order saved', { intent: { type: 'edit', kind: 'list', id: view } });
          }}>
          <option value="manual">Manual order</option><option value="date">Due date</option>
          <option value="priority">Priority</option><option value="title">Title</option>
        </select></label>
        <div className="menu-anchor">
          <IconButton icon="more" label="List options" aria-expanded={menuOpen} onClick={() => setMenuOpen(!menuOpen)} />
          {menuOpen && <div className="popover">
            {session.sharing && session.account && <button onClick={() => openDialog({ kind: 'share', id: view })}>Share list</button>}
            <button onClick={() => openDialog({ kind: 'editList', id: view })}>Edit list</button>
            <button disabled={listIndex <= 0} onClick={() => {
              commit(current => ({ ...current, lists: moveItem(current.lists, view, -1, list => list.groupId === activeList.groupId) }), 'List moved', { intent: { type: 'reorder', kind: 'list', id: view } });
            }}>Move list up</button>
            <button disabled={listIndex >= siblingLists.length - 1} onClick={() => {
              commit(current => ({ ...current, lists: moveItem(current.lists, view, 1, list => list.groupId === activeList.groupId) }), 'List moved', { intent: { type: 'reorder', kind: 'list', id: view } });
            }}>Move list down</button>
          </div>}
        </div>
      </div>}
      {view === 'today' && <button className="button secondary" aria-expanded={pane?.kind === 'suggestions'}
        onClick={event => pane?.kind === 'suggestions' ? closePane() : openPane({ kind: 'suggestions' }, event.currentTarget)}>
        <Icon name="bulb" size={18} />Suggestions
      </button>}
      <button className="button secondary account-button" data-size-label="Sign Out" disabled={signingOut} onClick={async () => {
        if (canSignIn) {
          openDialog({ kind: 'signin' });
          return;
        }
        await requestSignOut('toolbar');
      }}><span>{canSignIn ? 'Sign In' : 'Sign Out'}</span></button>
    </div>
  );

  return <div className={'workspace' + (showPane ? ' has-pane' : '')} onKeyDown={event => {
    if (event.key === 'Escape' && !dialog && !drawer && !showSignIn && !event.target.closest('dialog')) {
      if (menuOpen) { setMenuOpen(false); return; }
      if (showPane) { event.preventDefault(); closePane(); }
    }
  }}>
    <header className="workspace-header">
      <button className="button secondary lists-toggle" onClick={() => setDrawer(true)}><Icon name="list" size={17} />Lists</button>
      <div className="brand"><Icon name="logo" size={34} /><span>YouDo</span></div>
    </header>
    <aside className="sidebar"><Sidebar {...sidebarProps} /></aside>
    <div className="list-column">
      <header className="view-header">
        {viewHeadingBlock}{viewActions}
        {signOutFailure === 'toolbar' && <p className="error account-action-error" role="alert">{signOutError}</p>}
      </header>
      <main ref={main} className="main-content">
        <div className="content-inner">
          {sharing.error && <><p className="error banner" role="alert">{sharing.error}</p><RequestDetails id={sharing.requestId} /></>}
          {sharedView && (received ? <SharedTasks key={view} account={session.account.id} share={received} itemSync={session.itemSync} onExpired={session.onExpired} /> :
            <p role="status">This shared list is unavailable.</p>)}
          {!sharedView && <>
          {loadError && <p className="error banner" role="alert">{loadError}</p>}
          {session.deletionNotice && <p role="status">{session.deletionNotice}</p>}
          {session.authError && <p className="error banner" role="alert">{session.authError}</p>}
          {sync.importNotice && <div className="transfer-notice">
            <p role="status">{sync.importNotice}</p>
            <IconButton icon="close" label="Dismiss import message" onClick={sync.dismissImportNotice} />
          </div>}
          {sync.status.kind === 'conflict' && <div className="sync-banner">
            <p role="status">This device and the server have conflicting changes.</p>
            <button className="button secondary" onClick={() => openDialog({ kind: 'data' })}>Resolve conflict</button>
          </div>}
          {view === 'search' && <div className="content-search search"><Icon name="search" size={18} />
            <input ref={searchInput} aria-label="Search all tasks" value={query} placeholder="Search titles, notes, steps, and hashtags"
              onChange={event => search(event.target.value)} />
            {query && <IconButton icon="close" label="Clear search" onClick={() => setQuery('')} />}
          </div>}
          {view !== 'completed' && view !== 'search' &&
            <Composer key={view} view={view} today={today} tasks={todo} taskSource={taskSource}
              edit={id => openPane({ kind: 'task', id }, composerInput.current)}
              reopen={toggleCompletion} remove={requestTaskDeletion} add={addTask} error={contextError('composer')} inputRef={composerInput} />}
          {contextError('main') && <p className="error banner" role="alert">{contextError('main')}</p>}
          {contextError('reminder') && <p className="error banner" role="alert">{contextError('reminder')}</p>}
          {!!reminders.length && <section className="reminders" aria-label="Reminders" aria-live="polite">
            {reminders.map(task => <div key={task.id} className="reminder">
              <Icon name="bell" size={18} /><div><strong>Reminder</strong>
                <button className="link-button" onClick={event => openPane({ kind: 'task', id: task.id }, event.currentTarget)}>{task.title}</button>
              </div><IconButton icon="close" label={'Dismiss reminder for ' + task.title}
                onClick={() => changeTask(task.id, { reminderDismissed: true }, 'Reminder dismissed')} />
            </div>)}
          </section>}
          {!todo.length && <div className="empty-state">
            <span className="empty-icon"><Icon name={icon} size={30} /></span>
            <h2>{empty[0]}</h2><p>{empty[1]}</p>
          </div>}
          {view === 'upcoming' && [
            ['Overdue', task => scheduledDate(task) < today], ['Today', task => scheduledDate(task) === today],
            ['Tomorrow', task => scheduledDate(task) === plusDays(today, 1)], ['Later', task => scheduledDate(task) > plusDays(today, 1)],
          ].map(([name, filter]) => {
            const tasks = sortTasks(open.filter(filter), 'scheduled');
            return tasks.length > 0 && <section className="task-section" key={name}><h2>{name}</h2>{renderRows(tasks)}</section>;
          })}
          {view !== 'upcoming' && (view === 'completed' || view === 'search' ? renderRows(todo) : renderRows(open))}
          {view !== 'search' && view !== 'completed' && !!completed.length && <section className="completed-section">
            <button className="completed-toggle" aria-expanded={completedOpen} onClick={() => setCompletedOpen(!completedOpen)}>
              <Icon name={completedOpen ? 'down' : 'right'} size={16} />Completed <span>{completed.length}</span>
            </button>
            {completedOpen && renderRows(completed)}
          </section>}
          </>}
        </div>
      </main>
    </div>
    {showPane && <aside className="side-pane" aria-label={activeTask ? 'Task details' : 'Suggestions'}>
      <header className="pane-header">
        <button ref={paneBack} type="button" className="icon-button pane-back" aria-label="Back to list" onClick={closePane}>
          <Icon name="back" size={19} />
        </button>
        <h2>{activeTask ? 'Task details' : 'Suggestions'}</h2>
      </header>
      {activeTask ? <TaskEditor key={activeTask.id} task={activeTask} data={data} today={today}
        save={(id, changes, baseSteps, original) => commit(current => {
          const task = current.tasks.find(item => item.id === id);
          if (!task) return current;
          const patch = changes.steps ? { ...changes, steps: mergeSteps(baseSteps, changes.steps, task.steps) } : changes;
          return updateTask(current, id, patch);
        }, 'Task saved', { location: 'pane', intent: { type: 'edit', kind: 'task', id,
          original: original && Object.fromEntries(Object.entries(original).filter(([field]) => field !== 'steps')) } })}
        editorDraft={drafts.get(activeTask.id)} updateDraft={draft => updateDraft(activeTask.id, draft)}
        removeStep={(id, original) => commit(current => {
          const task = current.tasks.find(item => item.id === id);
          return task ? updateTask(current, id, { steps: mergeSteps([original], [], task.steps) }) : current;
        }, 'Step removed', { location: 'pane', undoable: true, intent: { type: 'edit', kind: 'task', id } })}
        plan={toggleToday} remove={requestTaskDeletion} error={contextError('pane')}
        sort={activeTask.listId === activeList?.id ? activeList?.sort : undefined} reorder={(id, direction) => commit(current =>
          reorderListTask(current, view, id, direction), 'Task order saved', { location: 'pane', intent: { type: 'reorder', kind: 'task', id } })} />
        : <>
          <p className="pane-description">Choose tasks from your lists to work on today.</p>
          {contextError('pane') && <p className="error banner" role="alert">{contextError('pane')}</p>}
          <SuggestionPanel suggestions={suggested} lists={data.lists} plan={toggleToday} notice={suggestionEmpty} />
        </>}
    </aside>}
    {drawer && <Modal title="Lists" close={() => setDrawer(false)} drawer><Sidebar {...sidebarProps} /></Modal>}
    {dialog?.kind === 'deleteTask' && <ConfirmDialog title="Delete task?" action="Delete task"
      close={closeDialog} confirm={confirmTaskDeletion} error={contextError('dialog')}>
      Delete <strong>{dialog.title}</strong> from your workspace?
    </ConfirmDialog>}
    {dialog?.kind === 'reopen' && <Modal title="Reopen repeating task?" close={closeDialog}>
      <p>This will remove its next occurrence, <strong>{dialog.successorTitle}</strong>
        {dialog.successorDue ? ' · ' + prettyDate(dialog.successorDue) : ''}.</p>
      {contextError('dialog') && <p className="error" role="alert">{contextError('dialog')}</p>}
      <div className="dialog-actions">
        <button className="button secondary" onClick={closeDialog}>Cancel</button>
        <button className="button primary" onClick={() => {
          afterEdit(commit(current => {
            const task = current.tasks.find(item => item.id === dialog.id);
            const successor = current.tasks.find(item => item.id === dialog.successorId);
            if (task?.completedAt == null || !successor || task.successorId !== successor.id || successor.completedAt != null) return current;
            return reopenTask(current, task);
          }, 'Task reopened', { undoable: true, location: 'dialog', intent: { type: 'completion', kind: 'task', id: dialog.id } }), success => {
            if (success) closeDialog();
            else setFeedback({ message: 'The occurrence may have changed. Refresh the task and try again.' });
          });
        }}>Reopen task</button>
      </div>
    </Modal>}
    {invitation && !showSignIn && <InvitationDialog token={invitation} account={session.account?.id}
      signIn={() => openDialog({ kind: 'signin' })} finish={async id => {
        setInvitation(null);
        if (id) { await sharing.refresh(); navigate('shared:' + id); }
      }} />}
    {shareTarget && <SharingDialog list={shareTarget} account={session.account.id}
      shares={sharing.shares.filter(share => share.owned && share.listId === shareTarget.id)} refresh={sharing.refresh} close={closeDialog} />}
    {showSignIn && <SignInDialog close={welcome ? continueAsGuest : closeDialog}
      continueAsGuest={continueAsGuest} providers={session.providers} developmentLogin={developmentLogin} startSignIn={session.startSignIn}
      hasLocalData={Boolean(data.tasks.length || data.lists.length || data.groups.length)} />}
    {confirmSignOut && <Modal title="Sign out with saved edits?" close={() => setConfirmSignOut(null)}>
      <p>Some edits are still waiting to sync. Edits the server already received may appear on your other devices.</p>
      <div className="form-stack">
        <button type="button" className="button secondary" onClick={() => {
          setConfirmSignOut(null);
          void sync.retry();
        }}>Stay signed in and sync</button>
        <button type="button" className="button secondary" onClick={() => requestSignOut(confirmSignOut, 'keep')}>Sign out and keep edits on this device</button>
        <button type="button" className="button text-danger" onClick={() => requestSignOut(confirmSignOut, 'discard')}>Discard local edits and sign out</button>
      </div>
    </Modal>}
    {dialog?.kind === 'data' && <DataDialog close={closeDialog} data={data} session={session} sync={sync} error={contextError('dialog')}
      onSignOut={() => requestSignOut('settings')} signingOut={signingOut} signOutError={signOutFailure === 'settings' && signOutError}
      notifications={notifications} deviceTasks={deviceTasks} transfer={source => {
        storage.stageTransfer(source);
        void sync.retry();
      }}
      importWorkspace={async backup => {
        const current = session.itemSync ? data : storage.read().workspace;
        const merged = mergeWorkspaces(emptyWorkspace(), current, backup);
        if (!merged) throw new Error('Some imported records differ from records already in this workspace.');
        if (sameValue(current, merged)) return 'This backup is already in your workspace.';
        if (await commit(latest => {
          const next = mergeWorkspaces(emptyWorkspace(), latest, backup);
          if (!next) throw new Error('Workspace changed during import');
          return next;
        }, 'Workspace imported', { location: 'dialog', undoable: !session.itemSync, intent: { type: 'transfer' } })) return 'Workspace imported.';
        return '';
      }} />}
    {dialog && !['deleteTask', 'reopen', 'data', 'signin', 'share'].includes(dialog.kind) && <ListDialog key={dialog.kind + (dialog.id ?? '')}
      dialog={dialog} data={data} view={view} close={closeDialog} commit={(transform, message, options) =>
        commit(transform, message, { ...options, location: 'dialog' })}
      navigate={navigate} setDialog={openDialog} error={contextError('dialog')} />}
    <div className="status-region" role="status" aria-live="polite">{feedback?.message}</div>
    {feedback && <div className="toast">
      <span>{feedback.message}</span>{undoEntry && <button ref={undoButton} className="button undo" onClick={undo}>Undo</button>}
      <IconButton icon="close" label="Dismiss message" onClick={() => { setFeedback(null); setUndoEntry(null); }} />
      {contextError('undo') && <span className="toast-error" role="alert">{contextError('undo')}</span>}
    </div>}
  </div>;
}

const guestChoiceKey = appStorageKey('youdo.continue-as-guest');
const offlineAccountKey = appStorageKey('youdo.offline-account');
function checkedOfflineAccount() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(offlineAccountKey));
    if (saved?.itemSync && /^[1-9]\d*$/.test(saved.account?.id)) {
      const { account, providers, sharing, itemSync, developmentLogin } = saved;
      return { account, providers, sharing, itemSync, developmentLogin };
    }
  } catch { /* The signed-in cache is optional. */ }
  return null;
}
function rememberOfflineAccount(result) {
  try {
    if (result?.account && result.itemSync) {
      const { account, providers, sharing, itemSync, developmentLogin } = result;
      sessionStorage.setItem(offlineAccountKey, JSON.stringify({ account, providers, sharing, itemSync, developmentLogin }));
    }
    else sessionStorage.removeItem(offlineAccountKey);
  } catch { /* The signed-in cache is optional. */ }
}
const pendingSignInKey = appStorageKey('youdo.pending-sign-in');

export function Root() {
  const [guestChoice, setGuestChoice] = useState(() => {
    try { return localStorage.getItem(guestChoiceKey) === 'yes'; } catch { return false; }
  });
  const [moveLegacy] = useState(() => window.location.hash === '#move-data');
  const [sessionAttempt, setSessionAttempt] = useState(0);
  const [identity, setIdentity] = useState({ account: null, providers: [], loading: true });
  const [deletionNotice, setDeletionNotice] = useState('');
  const [authError, setAuthError] = useState(() => new URLSearchParams(window.location.search).get('auth') === 'failed'
    ? 'Sign-in failed. Try again.' : '');
  const storage = useMemo(() => workspaceStorage(identity.account?.id), [identity.account?.id]);
  const onExpired = useCallback(() => {
    rememberOfflineAccount(null);
    setIdentity(current => ({ ...current, account: null }));
    setAuthError('Your session ended. Sign in again to access your account.');
  }, []);

  function continueAsGuest() {
    setGuestChoice(true);
    try { localStorage.setItem(guestChoiceKey, 'yes'); } catch { /* Keep the choice for this page. */ }
  }

  function startSignIn() {
    try { sessionStorage.setItem(pendingSignInKey, 'yes'); } catch { /* The provider can still sign in. */ }
  }

  useEffect(() => {
    try { sessionStorage.removeItem(appStorageKey('youdo.sync-access-key')); } catch { /* Storage may be blocked. */ }
    const url = new URL(window.location.href);
    const outcome = url.searchParams.get('auth');
    if (outcome === 'failed') {
      try { sessionStorage.removeItem(pendingSignInKey); } catch { /* Storage may be blocked. */ }
      url.searchParams.delete('auth');
      window.history.replaceState(null, '', url);
    }
    const controller = new AbortController();
    const reports = startBrowserReports();
    siteFetch(browserOp.SESSION, appPath('/api/session'), { cache: 'no-store', signal: AbortSignal.any([controller.signal, AbortSignal.timeout(8000)]) }).then(response => {
      if (!response.ok || !response.headers.get('content-type')?.includes('application/json')) return null;
      return response.json();
    }).then(result => {
      if (Array.isArray(result?.providers) && (result.account === null ||
        (typeof result.account?.id === 'string' && /^[1-9]\d*$/.test(result.account.id)))) {
        if (outcome === 'complete' && result.account) {
          result.suggestLink = result.signIns?.suggested;
          try {
            if (sessionStorage.getItem(pendingSignInKey) === 'yes') {
              workspaceStorage(result.account.id).stageTransfer(workspaceStorage().read().workspace);
              sessionStorage.removeItem(pendingSignInKey);
            }
            url.searchParams.delete('auth');
            window.history.replaceState(null, '', url);
          } catch {
            setAuthError('Your lists could not be added to your account. They are still stored in this browser.');
          }
        }
        if (result.account) {
          const marker = appStorageKey('youdo.item-sync.' + result.account.id);
          try {
            if (result.itemSync) localStorage.setItem(marker, '1');
            else result.itemSync = localStorage.getItem(marker) === '1';
          } catch { /* The row store reports storage failures independently. */ }
        }
        reports.decide(result.browserTelemetry);
        rememberOfflineAccount(result);
        setIdentity({ ...result, loading: false });
      } else {
        reports.decide(false);
        setIdentity(current => ({ ...current, loading: false, unavailable: true }));
      }
    }).catch(() => {
      reports.decide(false);
      if (!controller.signal.aborted) {
        const stored = outcome ? null : checkedOfflineAccount();
        setIdentity(current => stored ? { ...stored, loading: false } : { ...current, loading: false, unavailable: true });
      }
    });
    return () => { reports.stop(); controller.abort(); };
  }, [sessionAttempt]);

  function onDeleted({ account, message }) {
    if (identity.account?.id === account) {
      rememberOfflineAccount(null);
      continueAsGuest();
      setIdentity(current => ({ ...current, account: null }));
    }
    setAuthError('');
    setDeletionNotice(message);
  }

  async function signOut() {
    const response = await siteFetch(browserOp.LOGOUT, appPath('/auth/logout'), { method: 'POST', headers: { 'X-YouDo-Account': identity.account.id } });
    if (!response.ok) throw new Error('Could not sign out. Try again.');
    rememberOfflineAccount(null);
    setAuthError('');
    continueAsGuest();
    setIdentity(current => ({ ...current, account: null }));
  }

  if (identity.loading) return <p role="status">Loading workspace…</p>;
  if (identity.unavailable) return <main className="session-recovery">
    <h1>Couldn’t check your sign-in</h1>
    <p role="alert">{authError || 'Try again to open your account, or continue with tasks stored in this browser.'}</p>
    <div className="dialog-actions">
      <button className="button secondary" onClick={() => {
        continueAsGuest();
        setIdentity(current => ({ ...current, unavailable: false }));
      }}>Continue without signing in</button>
      <button className="button primary" onClick={() => {
        setIdentity(current => ({ ...current, loading: true }));
        setSessionAttempt(current => current + 1);
      }}>Try again</button>
    </div>
  </main>;
  return <App key={storage.key} storage={storage} session={{ ...identity, guestChoice, continueAsGuest, startSignIn, moveLegacy: moveLegacy && Boolean(identity.account), authError, deletionNotice, signOut, onExpired, onDeleted }} />;
}
