import { watchAccount } from './sync/live.js';
import { browserOp, legacyHint, serverError, siteFetch } from './telemetry.js';
import { appStorageKey, appPath } from './app-path.js';
import { useCallback, useEffect, useRef, useState } from 'react';
import { ConfirmDialog, Modal, RequestDetails } from './panels';
import { TaskRows } from './taskRows';
import { completeTask, createTask, dateKey, emptyWorkspace, reopenTask, sortTasks } from './tasks';
import { sameValue } from './sync';
import { useItemSync } from './sync/useItemSync.js';
import { openStore, storeFor } from './sync/store.js';

const invitationKey = appStorageKey('youdo.list-invitation');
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

async function api(account, path, method = 'GET', body, hint) {
  const response = await siteFetch(path ? browserOp.SHARES : method === 'GET' ? browserOp.SHARE_CATALOG : browserOp.SHARES, appPath('/api/shares' + path), {
    method, cache: 'no-store', signal: AbortSignal.timeout(15000),
    headers: { 'X-YouDo-Account': account, 'Content-Type': 'application/json', ...hint }, body: JSON.stringify(body),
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
    throw serverError(response, messages[response.status] ?? 'Could not update sharing. Try again.');
  }
  return response.status === 204 || response.status === 201 ? null : response.json();
}

const NOT_MODIFIED = 304;

export function useShares(account, itemSync) {
  const [shares, setShares] = useState([]);
  const [error, setError] = useState('');
  const sequence = useRef(0);
  const catalog = useRef({ etag: null, rows: [] });
  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      let rows;
      if (itemSync) {
        const headers = { 'X-YouDo-Account': account };
        if (catalog.current.etag) headers['If-None-Match'] = catalog.current.etag;
        const response = await siteFetch(browserOp.SHARE_CATALOG, appPath('/api/v2/shares'), { headers, cache: 'no-store', redirect: 'error' });
        if (response.status === NOT_MODIFIED) {
          // A successful retry keeps the cached catalog.
          if (request === sequence.current) {
            setError('');
          }
          return;
        }
        if (!response.ok) throw serverError(response, 'Could not refresh sharing. Try again.');
        rows = await response.json();
        if (request !== sequence.current) return;
        const available = new Set(rows.map(share => share.id));
        const revoked = catalog.current.rows.filter(share => !share.owned && !available.has(share.id));
        if (revoked.length) {
          const db = await openStore();
          try { await Promise.all(revoked.map(share => storeFor(db, account + '/share/' + share.id).purge())); }
          finally { db.close(); }
        }
        catalog.current = { etag: response.headers.get('ETag'), rows };
      } else rows = await api(account, '');
      if (request === sequence.current) { setShares(rows); setError(''); }
    } catch (cause) {
      if (request === sequence.current) setError(cause);
    }
  }, [account, itemSync]);
  useEffect(() => {
    if (!account) return;
    refresh();
    const unwatch = watchAccount(account, refresh);
    window.addEventListener('focus', refresh);
    return () => { sequence.current++; unwatch(); window.removeEventListener('focus', refresh); };
  }, [account, refresh]);
  return { shares, refresh, error: error?.message, requestId: error?.requestId };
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
    } catch (cause) { setError(cause); }
    finally { setBusy(false); }
  }
  if (remove) return <ConfirmDialog title="Remove access?" action="Remove access" close={() => setRemove(null)} confirm={update} busy={busy} error={error?.message ?? error} requestId={error?.requestId}>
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
    {message && <p role="status">{message}</p>}{error && <p role="alert" className="error">{error.message}</p>}<RequestDetails id={error?.requestId} />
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
    {error && <p role="alert" className="error">{error.message}</p>}<RequestDetails id={error?.requestId} />
    <div className="dialog-actions"><button className="button secondary" onClick={() => done()}>Cancel</button>
      <button className="button primary" disabled={busy} onClick={async () => {
        if (!account) { signIn(); return; }
        setBusy(true);
        try { const result = await api(account, '/accept', 'POST', { token }); done(result.id); }
        catch (cause) { setError(cause); setBusy(false); }
      }}>{account ? 'Accept invitation' : 'Sign In'}</button></div>
  </Modal>;
}

export function SharedTasks({ account, share, itemSync, onExpired }) {
  const [legacySnapshot, setSnapshot] = useState(null);
  const [item, runner] = useItemSync(itemSync && account, share.id, null, onExpired);
  const snapshot = itemSync ? (item?.ready ? item.data : null) : legacySnapshot;
  const [busy, setBusy] = useState(false);
  const [title, setTitle] = useState('');
  const [dialog, setDialog] = useState(null);
  const [error, setError] = useState('');
  const [readError, setReadError] = useState(null);
  const path = '/' + share.id;
  const refresh = useCallback(async () => {
    try {
      const next = await api(account, path);
      setSnapshot(old => old && old.revision > next.revision ? old : next);
      setReadError(null);
    } catch (cause) {
      if (cause.status === 404 || cause.status === 401) { setSnapshot(null); setDialog(null); }
      setReadError(cause);
    }
  }, [account, path]);
  useEffect(() => {
    if (itemSync) return;
    refresh();
    const unwatch = watchAccount(account, refresh);
    window.addEventListener('focus', refresh);
    return () => { unwatch(); window.removeEventListener('focus', refresh); };
  }, [account, refresh, itemSync]);
  const itemStatus = item?.status;
  useEffect(() => {
    if (itemStatus?.kind === 'revoked') { setDialog(null); setTitle(''); }
  }, [itemStatus?.kind]);
  async function write(tasks, type, id) {
    setBusy(true); setError('');
    try {
      if (itemSync) {
        if (!runner.current) return false;
        await runner.current.enqueue({ type, kind: 'task', id }, snapshot, { ...emptyWorkspace(), tasks });
      } else {
        const hint = legacyHint({ tasks: snapshot.tasks }, { tasks }, sameValue);
        const next = await api(account, path, 'PUT', { revision: snapshot.revision, tasks }, hint);
        setSnapshot(next);
      }
      setDialog(null);
      return true;
    } catch (cause) { if (!itemSync) await refresh(); setError(cause); return false; }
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
    void write((task.completedAt == null ? completeTask(snapshot, task, Date.now()) : reopenTask(snapshot, task)).tasks, 'completion', task.id);
  }
  const problem = error || readError;
  const message = problem?.message || problem || itemStatus?.message;
  const alert = message && <><p className="error banner" role="alert">{message}</p><RequestDetails id={problem ? problem.requestId : itemStatus?.requestId} /></>;
  return <>
    {!dialog && alert}
    {item?.conflict && <div className="dialog-inline">
      <button type="button" className="button secondary" onClick={() => runner.current?.resolve(false)}>Use current version</button>
      {item.conflict.problem === 'field_conflict' && <button type="button" className="button secondary"
        onClick={() => runner.current?.resolve(true)}>Keep my edit</button>}
    </div>}
    {snapshot && <fieldset disabled={busy} className="shared-tasks">
      <form className="composer" onSubmit={async e => {
        e.preventDefault();
        const task = createTask({ title: title.trim(), listId: share.listId });
        if (await write([...snapshot.tasks, task], 'edit', task.id)) setTitle('');
      }}><div className="composer-line"><input required aria-label="Task title" placeholder="Add a task" value={title} onChange={e => setTitle(e.target.value)} />
        <button className="button primary" disabled={!title.trim()}>Add task</button></div></form>
      <TaskRows tasks={sortTasks(snapshot.tasks, share.sort)} today={dateKey()} taskSource={() => ''} complete={complete}
        prioritize={task => write(snapshot.tasks.map(t => t.id === task.id ? { ...t, priority: !t.priority } : t), 'edit', task.id)}
        open={id => { const task = snapshot.tasks.find(t => t.id === id); setError(''); setDialog({ kind: 'edit', task, title: task.title, notes: task.notes }); }} />
      {!snapshot.tasks.length && <p className="pane-empty">This list is empty.</p>}
    </fieldset>}
    {dialog?.kind === 'edit' && <Modal title="Edit shared task" close={() => setDialog(null)}>
      <form className="form-stack" onSubmit={e => {
        e.preventDefault();
        if (currentTask(dialog.task)) void write(snapshot.tasks.map(t => t.id === dialog.task.id ? { ...t, title: dialog.title.trim(), notes: dialog.notes } : t), 'edit', dialog.task.id);
      }}>
        <label>Task name<input required data-initial-focus value={dialog.title} onChange={e => setDialog({ ...dialog, title: e.target.value })} /></label>
        <label>Notes<textarea value={dialog.notes} onChange={e => setDialog({ ...dialog, notes: e.target.value })} /></label>
        {alert}<div className="dialog-actions">
          <button type="button" className="button text-danger" disabled={busy} onClick={() => setDialog({ ...dialog, kind: 'delete' })}>Delete task</button>
          <button className="button primary" disabled={busy || !dialog.title.trim()}>Save changes</button>
        </div>
      </form>
    </Modal>}
    {dialog?.kind === 'delete' && <ConfirmDialog title="Delete task?" action="Delete task" busy={busy} error={error?.message ?? error} requestId={error?.requestId}
      close={() => setDialog({ ...dialog, kind: 'edit' })} confirm={() => {
        if (currentTask(dialog.task)) void write(snapshot.tasks.filter(t => t.id !== dialog.task.id), 'edit', dialog.task.id);
      }}>Delete {dialog.task.title} from this shared list?</ConfirmDialog>}
    {dialog?.kind === 'reopen' && <ConfirmDialog title="Reopen repeating task?" action="Reopen task" busy={busy} error={error?.message ?? error} requestId={error?.requestId}
      close={() => setDialog(null)} confirm={() => {
        if (currentTask(dialog.task) && currentTask(dialog.next)) void write(reopenTask(snapshot, dialog.task).tasks, 'completion', dialog.task.id);
      }}>Remove the next occurrence of {dialog.next.title} and reopen this task?</ConfirmDialog>}
  </>;
}
