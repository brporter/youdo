import { httpStatus } from './http.js';
import { watchAccount } from './sync/live.js';
import { browserOp, serverError, siteFetch } from './telemetry.js';
import { appStorageKey, appPath } from './app-path.js';
import { useCallback, useEffect, useRef, useState } from 'react';
import { pruneShares } from './sync/store.js';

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

export async function shareRequest(account, path, method, body) {
  const response = await siteFetch(browserOp.SHARES, appPath('/api/shares' + path), {
    method, cache: 'no-store', signal: AbortSignal.timeout(15000),
    headers: { 'X-YouDo-Account': account, 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
  if (!response.ok) {
    const messages = {
      [httpStatus.unauthorized]: 'Your session changed. Reload and sign in again.',
      [httpStatus.notFound]: 'This invitation or shared list is no longer available.',
      [httpStatus.conflict]: method === 'POST' ? 'This address already has an invitation or access.' : 'This list changed. Review the latest version and try again.',
      [httpStatus.unprocessableContent]: 'Check the email address or task details and try again.',
      [httpStatus.tooManyRequests]: 'The hourly invitation limit was reached. Try again later.',
      [httpStatus.badGateway]: 'The invitation email could not be delivered. Try again.',
      [httpStatus.unavailable]: 'Sharing is unavailable. Check the server’s email configuration and try again.',
    };
    throw serverError(response, messages[response.status] ?? 'Could not update sharing. Try again.');
  }
  return response.status === httpStatus.noContent || response.status === httpStatus.created ? null : response.json();
}

export function useShares(account) {
  const [shares, setShares] = useState(null);
  const [error, setError] = useState('');
  const sequence = useRef(0);
  const catalog = useRef({ etag: null, grants: [] });
  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const headers = { 'X-YouDo-Account': account };
      if (catalog.current.etag) { headers['If-None-Match'] = catalog.current.etag; }
      const response = await siteFetch(browserOp.SHARE_CATALOG, appPath('/api/v2/shares'), { headers, cache: 'no-store', redirect: 'error' });
      if (response.status === httpStatus.notModified) {
        // A successful retry keeps the cached catalog.
        if (request === sequence.current) {
          setError('');
        }
        return;
      }
      if (!response.ok) { throw serverError(response, 'Could not refresh sharing. Try again.'); }
      const rows = await response.json();
      if (request !== sequence.current) { return; }
      const available = new Set(rows.map(share => share.id));
      await pruneShares(account, available, catalog.current.grants);
      if (request !== sequence.current) { return; }
      const grants = rows.filter(share => !share.owned).map(share => share.id);
      catalog.current = { etag: response.headers.get('ETag'), grants };
      setShares(rows);
      setError('');
    } catch (cause) {
      if (request === sequence.current) { setError(cause); }
    }
  }, [account]);
  useEffect(() => {
    if (!account) { return; }
    refresh();
    const unwatch = watchAccount(account, refresh);
    window.addEventListener('focus', refresh);
    return () => { sequence.current++; unwatch(); window.removeEventListener('focus', refresh); };
  }, [account, refresh]);
  return { shares: shares ?? [], ready: shares !== null, refresh, error: error?.message, requestId: error?.requestId };
}

export function clearInvitation() {
  try { sessionStorage.removeItem(invitationKey); } catch { /* Storage may be unavailable. */ }
  if (location.hash.startsWith('#invite=')) { history.replaceState(null, '', location.pathname + location.search); }
}
