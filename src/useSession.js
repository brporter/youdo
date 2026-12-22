import { useCallback, useEffect, useMemo, useState } from 'react';
import { browserOp, siteFetch, startBrowserReports } from './telemetry.js';
import { appStorageKey, appPath } from './app-path.js';
import { guestStorage, accountTransfers } from './workspaceStorage.js';

const guestChoiceKey = appStorageKey('youdo.continue-as-guest');
const offlineAccountKey = appStorageKey('youdo.offline-account');
function checkedOfflineAccount() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(offlineAccountKey));
    if (/^[1-9]\d*$/.test(saved?.account?.id)) {
      const { account, providers, sharing, developmentLogin } = saved;
      return { account, providers, sharing, developmentLogin };
    }
  } catch { /* The signed-in cache is optional. */ }
  return null;
}
function rememberOfflineAccount(result) {
  try {
    if (result?.account) {
      const { account, providers, sharing, developmentLogin } = result;
      sessionStorage.setItem(offlineAccountKey, JSON.stringify({ account, providers, sharing, developmentLogin }));
    }
    else { sessionStorage.removeItem(offlineAccountKey); }
  } catch { /* The signed-in cache is optional. */ }
}
const pendingSignInKey = appStorageKey('youdo.pending-sign-in');

function validSession(result) {
  return Array.isArray(result?.providers) && (result.account === null ||
    (typeof result.account?.id === 'string' && /^[1-9]\d*$/.test(result.account.id)));
}

function finishSignIn(url, accountId, setError) {
  try {
    if (sessionStorage.getItem(pendingSignInKey) === 'yes') {
      accountTransfers(accountId).stageTransfer(guestStorage().read().workspace);
      sessionStorage.removeItem(pendingSignInKey);
    }
    url.searchParams.delete('auth');
    window.history.replaceState(null, '', url);
  } catch {
    setError('Your lists could not be added to your account. They are still stored in this browser.');
  }
}

export function useSession() {
  const [guestChoice, setGuestChoice] = useState(() => {
    try { return localStorage.getItem(guestChoiceKey) === 'yes'; } catch { return false; }
  });
  const [sessionAttempt, setSessionAttempt] = useState(0);
  const [identity, setIdentity] = useState({ account: null, providers: [], loading: true });
  const [deletionNotice, setDeletionNotice] = useState('');
  const [authError, setAuthError] = useState(() => new URLSearchParams(window.location.search).get('auth') === 'failed'
    ? 'Sign-in failed. Try again.' : '');
  const storage = useMemo(() => identity.account ? accountTransfers(identity.account.id) : guestStorage(), [identity.account?.id]);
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
      if (!response.ok || !response.headers.get('content-type')?.includes('application/json')) { return null; }
      return response.json();
    }).then(result => {
      if (!validSession(result)) {
        reports.decide(false);
        setIdentity(current => ({ ...current, loading: false, unavailable: true }));
        return;
      }

      if (outcome === 'complete' && result.account) {
        result.suggestLink = result.signIns?.suggested;
        finishSignIn(url, result.account.id, setAuthError);
      }

      reports.decide(result.browserTelemetry);
      rememberOfflineAccount(result);
      setIdentity({ ...result, loading: false });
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

  async function signOut(discardRunner) {
    const response = await siteFetch(browserOp.LOGOUT, appPath('/auth/logout'), { method: 'POST', headers: { 'X-YouDo-Account': identity.account.id } });
    if (!response.ok) { throw new Error('Could not sign out. Try again.'); }
    await discardRunner?.discardPending();
    rememberOfflineAccount(null);
    setAuthError('');
    continueAsGuest();
    setIdentity(current => ({ ...current, account: null }));
  }

  return { identity, storage, guestChoice, continueAsGuest, startSignIn, authError,
    deletionNotice, signOut, onExpired, onDeleted, setIdentity, setSessionAttempt };
}
