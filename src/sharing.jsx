import { useEffect, useState } from 'react';
import { clearInvitation, shareRequest } from './useShares.js';
export { pendingInvitation, useShares } from './useShares.js';
import { ConfirmDialog, Modal, RequestDetails } from './panels';
import { TaskRows } from './taskRows';
import { openSuccessor, toggleTask, createTask, dateKey, emptyWorkspace, reopenTask, sortTasks } from './tasks';
import { sameValue } from './sync';
import { useItemSync } from './sync/useItemSync.js';

export function SharingDialog({ list, account, shares, refresh, close }) {
  const [email, setEmail] = useState('');
  const [remove, setRemove] = useState(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  async function update() {
    setBusy(true); setError(''); setMessage('');
    try {
      if (remove) { await shareRequest(account, '/' + remove.id, 'DELETE'); }
      else { await shareRequest(account, '', 'POST', { listId: list.id, email: email.trim() }); }
      setMessage(remove ? 'Access removed.' : 'Invitation sent.');
      setRemove(null); setEmail(''); await refresh();
    } catch (cause) { setError(cause); }
    finally { setBusy(false); }
  }
  if (remove) { return <ConfirmDialog title="Remove access?" action="Remove access" close={() => setRemove(null)} confirm={update} busy={busy} error={error?.message ?? error} requestId={error?.requestId}>
    Remove access to {list.name} for {remove.email}?
  </ConfirmDialog>; }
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
    clearInvitation();
    finish(id);
  }
  return <Modal title="Shared list invitation" close={() => done()}>
    <p>{account ? 'Accept this invitation to collaborate using your signed-in account.' : 'Sign in to accept your invitation.'}</p>
    {error && <p role="alert" className="error">{error.message}</p>}<RequestDetails id={error?.requestId} />
    <div className="dialog-actions"><button className="button secondary" onClick={() => done()}>Cancel</button>
      <button className="button primary" disabled={busy} onClick={async () => {
        if (!account) { signIn(); return; }
        setBusy(true);
        try { const result = await shareRequest(account, '/accept', 'POST', { token }); done(result.id); }
        catch (cause) { setError(cause); setBusy(false); }
      }}>{account ? 'Accept invitation' : 'Sign In'}</button></div>
  </Modal>;
}

export function SharedTasks({ account, share, onExpired }) {
  const [item, runner] = useItemSync(account, share.id, null, onExpired);
  const snapshot = item?.ready ? item.data : null;
  const [busy, setBusy] = useState(false);
  const [title, setTitle] = useState('');
  const [dialog, setDialog] = useState(null);
  const [error, setError] = useState('');
  const itemStatus = item?.status;
  useEffect(() => {
    if (itemStatus?.kind === 'revoked') { setDialog(null); setTitle(''); }
  }, [itemStatus?.kind]);
  async function write(tasks, type, id) {
    setBusy(true); setError('');
    try {
      if (!runner.current) { return false; }
      await runner.current.enqueue({ type, kind: 'task', id }, snapshot, { ...emptyWorkspace(), tasks });
      setDialog(null);
      return true;
    } catch (cause) { setError(cause); return false; }
    finally { setBusy(false); }
  }
  function currentTask(original) {
    const task = snapshot.tasks.find(item => item.id === original.id);
    if (sameValue(original, task)) { return task; }
    setError('This task changed. Close and reopen its details to see the latest version.');
  }
  function complete(id) {
    const task = snapshot.tasks.find(item => item.id === id);
    if (task.completedAt != null && task.successorId) {
      const next = openSuccessor(snapshot, task);
      if (!next) { setError('Only the latest repeating occurrence can be reopened.'); return; }
      setDialog({ kind: 'reopen', task, next }); return;
    }
    void write(toggleTask(snapshot, task, Date.now()).tasks, 'completion', task.id);
  }
  const message = error?.message || error || itemStatus?.message;
  const alert = message && <><p className="error banner" role="alert">{message}</p><RequestDetails id={error ? error.requestId : itemStatus?.requestId} /></>;
  return <>
    {!dialog && alert}
    {item?.conflict && <div className="dialog-inline">
      <button type="button" className="button secondary" onClick={() => runner.current?.resolve('server', item.conflict)}>Use current version</button>
      {item.conflict.problem === 'field_conflict' && <button type="button" className="button secondary"
        onClick={() => runner.current?.resolve('device', item.conflict)}>Keep my edit</button>}
    </div>}
    {snapshot && <fieldset disabled={busy} className="shared-tasks">
      <form className="composer" onSubmit={async e => {
        e.preventDefault();
        const task = createTask({ title: title.trim(), listId: share.listId });
        if (await write([...snapshot.tasks, task], 'edit', task.id)) { setTitle(''); }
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
        if (currentTask(dialog.task)) { void write(snapshot.tasks.map(t => t.id === dialog.task.id ? { ...t, title: dialog.title.trim(), notes: dialog.notes } : t), 'edit', dialog.task.id); }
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
        if (currentTask(dialog.task)) { void write(snapshot.tasks.filter(t => t.id !== dialog.task.id), 'edit', dialog.task.id); }
      }}>Delete {dialog.task.title} from this shared list?</ConfirmDialog>}
    {dialog?.kind === 'reopen' && <ConfirmDialog title="Reopen repeating task?" action="Reopen task" busy={busy} error={error?.message ?? error} requestId={error?.requestId}
      close={() => setDialog(null)} confirm={() => {
        if (currentTask(dialog.task) && currentTask(dialog.next)) { void write(reopenTask(snapshot, dialog.task).tasks, 'completion', dialog.task.id); }
      }}>Remove the next occurrence of {dialog.next.title} and reopen this task?</ConfirmDialog>}
  </>;
}
