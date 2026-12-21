import { useState } from 'react';
import { appPath } from './app-path.js';
import { checkDeletion, pendingDeletion, prepareDeletion } from './deletion.js';

export function AccountDeletion({ session }) {
  const [receipt, setReceipt] = useState(pendingDeletion);
  const [review, setReview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const { account } = session;

  async function proceed() {
    setBusy(true);
    setMessage('');
    try {
      if (!receipt) {
        setReceipt(await prepareDeletion(account.id));
        setReview(false);
        return;
      }

      const result = await checkDeletion(receipt);
      setReceipt(pendingDeletion());
      setMessage(result.message);
      if (result.account) { session.onDeleted(result); }
    } catch {
      setMessage('Could not ' + (receipt ? 'check' : 'start') + ' account deletion. Try again.');
    } finally {
      setBusy(false);
    }
  }

  if (receipt) {
    return <div className="form-stack">
      <p>Confirm your identity in a new tab, then return here to check deletion status.</p>
      {(!account || receipt.account === account.id) &&
        <a className="button destructive" href={appPath('/auth/delete/' + receipt.id)}
          target="_blank" rel="noopener noreferrer">Continue account deletion</a>}
      <button className="button secondary" disabled={busy} onClick={proceed}>Check deletion status</button>
      {message && <p role="status">{message}</p>}
    </div>;
  }

  return <>
    {message && <p role="status">{message}</p>}
    {['apple', 'microsoft', 'google'].includes(account?.provider) && (review ? <>
      <p>Permanently delete your account, synced lists, tasks and local account edits? Other devices will lose access. Export a backup first to keep a copy.</p>
      <div className="dialog-inline">
        <button className="button secondary" disabled={busy} onClick={() => setReview(false)}>Cancel deletion</button>
        <button className="button destructive" disabled={busy} onClick={proceed}>Confirm identity and delete</button>
      </div>
    </> : <button className="button text-danger" onClick={() => setReview(true)}>Delete account</button>)}
  </>;
}
