import { useCallback, useEffect, useRef, useState } from 'react';
import { ConfirmDialog, Modal } from './panels';
import { TaskRows } from './taskRows';
import { completeTask, createTask, dateKey, reopenTask, sortTasks } from './tasks';
import { sameValue } from './sync';

const invitationKey = 'youdo.list-invitation';
export function pendingInvitation() {
  const token = /^#invite=([A-Za-z0-9_-]{43})$/.exec(location.hash)?.[1];
  try {
    if (token) {
      sessionStorage.setItem(invitationKey, token);
      history.replaceState(null, '', location.pathname + location.search);
    }
    return sessionStorage.getItem(invitationKey);
  } catch { return token; }
}

async function api(account, path, method = 'GET', body) {
  const response = await fetch('/api/shares' + path, {
    method, cache: 'no-store', signal: AbortSignal.timeout(15000),
    headers: { 'X-YouDo-Account': account, 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
  if (!response.ok) {
    const messages = {
      401: 'Your session changed. Reload and sign in again.',
      404: 'This invitation or shared list is no longer available.',
      409: method === 'POST' ? 'This address already has an invitation or access.' : 'This list changed. Review the latest version and try again.',
      422: 'Check the email address or task details and try again.',
      429: 'The hourly invitation limit was reached. Try again later.',
      502: 'The invitation email could not be delivered. Try again.',
      503: 'Sharing is unavailable. Check the server’s email configuration and try again.',
    };
    throw Object.assign(new Error(messages[response.status] ?? 'Could not update sharing. Try again.'), { status: response.status });
  }
  return response.status === 204 || response.status === 201 ? null : response.json();
}

export function useShares(account) {
  const [shares, setShares] = useState([]);
  const [error, setError] = useState('');
  const sequence = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const rows = await api(account, '');
      if (request === sequence.current) { setShares(rows); setError(''); }
    } catch (cause) {
      if (request === sequence.current) setError(cause.message);
    }
  }, [account]);
  useEffect(() => {
    if (!account) return;
    refresh();
    const timer = setInterval(refresh, 10000);
    window.addEventListener('focus', refresh);
    return () => { sequence.current++; clearInterval(timer); window.removeEventListener('focus', refresh); };
  }, [account, refresh]);
  return { shares, refresh, error };
}

export function SharingDialog({ list, account, shares, refresh, close }) {
  const [email, setEmail] = useState('');
  const [remove, setRemove] = useState(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  async function update() {
    setBusy(true); setError(''); setMessage('');
    try {
      if (remove) await api(account, '/' + remove.id, 'DELETE');
      else await api(account, '', 'POST', { listId: list.id, email: email.trim() });
      setMessage(remove ? 'Access removed.' : 'Invitation sent.');
      setRemove(null); setEmail(''); await refresh();
    } catch (cause) { setError(cause.message); }
    finally { setBusy(false); }
  }
  if (remove) return <ConfirmDialog title="Remove access?" action="Remove access" close={() => setRemove(null)} confirm={update} busy={busy} error={error}>
    Remove access to {list.name} for {remove.email}?
  </ConfirmDialog>;
  return <Modal title={'Share ' + list.name} close={close}>
    <p>Invite someone to add, edit, and complete tasks in this list.</p>
    <form className="form-stack" onSubmit={event => { event.preventDefault(); void update(); }}>
      <label>Email address<input type="email" required maxLength={254} value={email} data-initial-focus onChange={event => setEmail(event.target.value)} /></label>
      <button className="button primary" disabled={busy || !email.trim()}>Send invitation</button>
    </form>
    <div className="management">{shares.map(share => <div key={share.id}>
      <span>{share.email}<small>{share.pending ? ' · Invited' : ' · Collaborator'}</small></span>
      <button className="button text-danger" disabled={busy} onClick={() => { setError(''); setRemove(share); }}>Remove access</button>
    </div>)}</div>
    {message && <p role="status">{message}</p>}{error && <p role="alert" className="error">{error}</p>}
  </Modal>;
}

export function InvitationDialog({ token, account, finish, signIn }) {
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  function done(id) {
    try { sessionStorage.removeItem(invitationKey); } catch { /* Storage may be unavailable. */ }
    if (location.hash.startsWith('#invite=')) history.replaceState(null, '', location.pathname + location.search);
    finish(id);
  }
  return <Modal title="Shared list invitation" close={() => done()}>
    <p>{account ? 'Accept this invitation to collaborate using your signed-in account.' : 'Sign in to accept your invitation.'}</p>
    {error && <p role="alert" className="error">{error}</p>}
    <div className="dialog-actions"><button className="button secondary" onClick={() => done()}>Cancel</button>
      <button className="button primary" disabled={busy} onClick={async () => {
        if (!account) { signIn(); return; }
        setBusy(true);
        try { const result = await api(account, '/accept', 'POST', { token }); done(result.id); }
        catch (cause) { setError(cause.message); setBusy(false); }
      }}>{account ? 'Accept invitation' : 'Sign In'}</button></div>
  </Modal>;
}

export function SharedTasks({ account, share }) {
  const [snapshot, setSnapshot] = useState(null);
  const [busy, setBusy] = useState(false);
  const [title, setTitle] = useState('');
  const [dialog, setDialog] = useState(null);
  const [error, setError] = useState('');
  const path = '/' + share.id;
  const refresh = useCallback(async () => {
    try {
      const next = await api(account, path);
      setSnapshot(old => old && old.revision > next.revision ? old : next);
    } catch (cause) {
      if (cause.status === 404 || cause.status === 401) { setSnapshot(null); setDialog(null); }
      setError(cause.message);
    }
  }, [account, path]);
  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, 10000);
    window.addEventListener('focus', refresh);
    return () => { clearInterval(timer); window.removeEventListener('focus', refresh); };
  }, [refresh]);
  async function write(tasks) {
    setBusy(true); setError('');
    try {
      const next = await api(account, path, 'PUT', { revision: snapshot.revision, tasks });
      setSnapshot(next); setDialog(null);
      return true;
    } catch (cause) { await refresh(); setError(cause.message); return false; }
    finally { setBusy(false); }
  }
  function currentTask(original) {
    const task = snapshot.tasks.find(item => item.id === original.id);
    if (sameValue(original, task)) return task;
    setError('This task changed. Close and reopen its details to see the latest version.');
  }
  function complete(id) {
    const task = snapshot.tasks.find(item => item.id === id);
    if (task.completedAt != null && task.successorId) {
      const next = snapshot.tasks.find(item => item.id === task.successorId && item.completedAt == null);
      if (!next) { setError('Only the latest repeating occurrence can be reopened.'); return; }
      setDialog({ kind: 'reopen', task, next }); return;
    }
    void write((task.completedAt == null ? completeTask(snapshot, task, Date.now()) : reopenTask(snapshot, task)).tasks);
  }
  const alert = error && <p className="error banner" role="alert">{error}</p>;
  return <>
    {!dialog && alert}
    {snapshot && <fieldset disabled={busy} className="shared-tasks">
      <form className="composer" onSubmit={async e => {
        e.preventDefault();
        if (await write([...snapshot.tasks, createTask({ title: title.trim(), listId: share.listId })])) setTitle('');
      }}><div className="composer-line"><input required aria-label="Task title" placeholder="Add a task" value={title} onChange={e => setTitle(e.target.value)} />
        <button className="button primary" disabled={!title.trim()}>Add task</button></div></form>
      <TaskRows tasks={sortTasks(snapshot.tasks, share.sort)} today={dateKey()} taskSource={() => ''} complete={complete}
        prioritize={task => write(snapshot.tasks.map(t => t.id === task.id ? { ...t, priority: !t.priority } : t))}
        open={id => { const task = snapshot.tasks.find(t => t.id === id); setError(''); setDialog({ kind: 'edit', task, title: task.title, notes: task.notes }); }} />
      {!snapshot.tasks.length && <p className="pane-empty">This list is empty.</p>}
    </fieldset>}
    {dialog?.kind === 'edit' && <Modal title="Edit shared task" close={() => setDialog(null)}>
      <form className="form-stack" onSubmit={e => {
        e.preventDefault();
        if (currentTask(dialog.task)) void write(snapshot.tasks.map(t => t.id === dialog.task.id ? { ...t, title: dialog.title.trim(), notes: dialog.notes } : t));
      }}>
        <label>Task name<input required data-initial-focus value={dialog.title} onChange={e => setDialog({ ...dialog, title: e.target.value })} /></label>
        <label>Notes<textarea value={dialog.notes} onChange={e => setDialog({ ...dialog, notes: e.target.value })} /></label>
        {alert}<div className="dialog-actions">
          <button type="button" className="button text-danger" disabled={busy} onClick={() => setDialog({ ...dialog, kind: 'delete' })}>Delete task</button>
          <button className="button primary" disabled={busy || !dialog.title.trim()}>Save changes</button>
        </div>
      </form>
    </Modal>}
    {dialog?.kind === 'delete' && <ConfirmDialog title="Delete task?" action="Delete task" busy={busy} error={error}
      close={() => setDialog({ ...dialog, kind: 'edit' })} confirm={() => {
        if (currentTask(dialog.task)) void write(snapshot.tasks.filter(t => t.id !== dialog.task.id));
      }}>Delete {dialog.task.title} from this shared list?</ConfirmDialog>}
    {dialog?.kind === 'reopen' && <ConfirmDialog title="Reopen repeating task?" action="Reopen task" busy={busy} error={error}
      close={() => setDialog(null)} confirm={() => {
        if (currentTask(dialog.task) && currentTask(dialog.next)) void write(reopenTask(snapshot, dialog.task).tasks);
      }}>Remove the next occurrence of {dialog.next.title} and reopen this task?</ConfirmDialog>}
  </>;
}
