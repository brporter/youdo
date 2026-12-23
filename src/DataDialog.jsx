import { useState } from 'react';
import { SignInMethods } from './SignInMethods';
import { AccountDeletion } from './AccountDeletion';
import { parseWorkspaceBackup } from './validation.js';
import { Modal, RequestDetails } from './panels.jsx';

const syncMessages = {
  checking: 'Checking for changes…',
  local: 'Your lists and tasks are saved only in this browser.',
  synced: 'Your lists and tasks are saved to your account.',
  conflict: 'This device and the server have conflicting changes. Choose which version to keep. Export this device’s workspace first if you want a copy.',
};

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
    if (!file) { return; }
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
      {status.kind === 'conflict' && sync.conflict && <div className="form-stack">
        {sync.conflict.changes[0]?.desired?.title && <p>Your edit · {sync.conflict.changes[0].desired.title}</p>}
        {sync.conflict.remote?.title && <p>Current task · {sync.conflict.remote.title}</p>}
        <div className="dialog-inline">
          <button type="button" className="button secondary" onClick={() => sync.resolve('server')}>Use current version</button>
          {sync.conflict.operation.type === 'patch' && sync.conflict.remote && <button type="button" className="button secondary"
            onClick={() => sync.resolve('device')}>Keep my edit</button>}
        </div>
      </div>}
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
      <RequestDetails id={status.requestId} />
      <RequestDetails id={notice?.requestId} />
      {session.browserTelemetry === true && <p className="muted">YouDo measures how often site requests run and how they end.</p>}
      {notice && <p className={notice.error ? 'error' : 'muted'} role={notice.error ? 'alert' : 'status'}>{notice.text}</p>}
      {error && <p className="error" role="alert">{error}</p>}
      <div className="dialog-actions"><button className="button primary" onClick={close}>Done</button></div>
    </div>
  </Modal>;
}
