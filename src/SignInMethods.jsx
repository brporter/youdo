import { useState } from 'react';
import { appPath } from './app-path.js';
import { signIns } from './sign-ins.js';
import { providerLabels as labels } from './providers.jsx';

export function SignInMethods({ session: { account, providers, suggestLink, signIns: initial }, synced, refresh }) {
  const [info, setInfo] = useState(suggestLink ? initial : null);
  const [id, setId] = useState();
  const [review, setReview] = useState();
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  if (!Object.hasOwn(labels, account?.provider)) { return null; }

  function cancel() {
    setReview(null);
    setId(null);
    setMessage('');
  }

  async function run(action) {
    setBusy(true);
    setMessage('');
    try {
      await action();
    } catch {
      setMessage('Couldn’t verify this change. Check your sign-ins and try again.');
    } finally {
      setBusy(false);
    }
  }

  async function start(provider) {
    const result = await signIns(account.id, '/' + provider, {});
    if (!/^[\w-]{43}$/.test(result.id)) { throw new Error(); }
    setId(result.id);
  }

  async function confirm() {
    await signIns(account.id, '', { id, version: review.version });
    cancel();
    setInfo(null);
    setMessage('Sign-in methods updated.');
    refresh();
  }

  const merging = review?.workspaces.length > 1;
  return <div className="form-stack">
    {!info ? <button className="button secondary" disabled={busy}
      onClick={() => run(async () => setInfo(await signIns(account.id)))}>Manage sign-in methods</button> : <>
      <h3>Sign-in methods</h3>
      <p>Signed in with {labels[account.provider]}. To remove this method, sign in with another one first.</p>
      {!synced && <p>Sync your changes before continuing.</p>}
      {!id && <>
        {info.suggested && <p>Another sign-in may use your email. Verify both accounts to connect them.</p>}
        {providers.filter(name => Object.hasOwn(labels, name) && name !== account.provider).map(name =>
          <button className="button secondary" disabled={busy || !synced} key={name}
            onClick={() => run(() => start(name))}>{info.methods.includes(name) ? 'Remove' : 'Connect'} {labels[name]}</button>)}
      </>}
      {id && !review && <>
        <a className="button secondary" target="_blank" rel="noopener noreferrer"
          href={appPath('/auth/link/' + id)}>Verify both sign-ins</a>
        <button className="button secondary" disabled={busy}
          onClick={() => run(async () => setReview(await signIns(account.id, '', { id })))}>Review change</button>
      </>}
      {review && <>
        <p>{review.remove ? 'Remove ' + labels[review.target] + ' from this account?' :
          'These sign-ins will have access to everything in this account. ' +
          [...new Set([...review.methods, review.target])].map(name => labels[name]).join(', ') + '.'}</p>
        {merging && <>
          {review.workspaces.map(({ tasks, lists, shares }, index) =>
            <p key={index}>{index ? 'Incoming' : 'Current'} workspace — {tasks} tasks, {lists} lists, {shares} shares</p>)}
          <p>Sync all devices first. This permanently combines both workspaces. Other devices will sign out.</p>
        </>}
        <button className="button primary" disabled={busy || !synced} onClick={() => run(confirm)}>
          {merging ? 'Merge accounts' : review.remove ? 'Remove sign-in' : 'Connect sign-in'}</button>
      </>}
      {id && <button className="button secondary" disabled={busy} onClick={cancel}>Cancel change</button>}
    </>}
    {message && <p role="status">{message}</p>}
  </div>;
}
