import { useCallback, useEffect, useState } from 'react';
import { INBOX, views } from './tasks.js';

const defaultView = 'today';

function readView(key) {
  try { return sessionStorage.getItem(key) || defaultView; }
  catch { return defaultView; }
}

export function useListView(workspaceKey, lists, { ready, sharing }) {
  // Each tab remembers its own selection for each workspace.
  const key = workspaceKey + '.view';
  const [selected, select] = useState(() => readView(key));

  const navigate = useCallback(id => {
    select(id);
    if (id === 'search') { return; }

    try { sessionStorage.setItem(key, id); }
    catch { /* Navigation still works when storage is blocked. */ }
  }, [key]);

  // Wait for the relevant catalog before treating a missing list as deleted.
  const shared = selected.startsWith('shared:');
  const available = shared
    ? sharing?.shares.some(share => !share.owned && 'shared:' + share.id === selected)
    : selected === 'search' || views.some(view => view.id === selected)
      || lists.some(list => list.id === selected);
  const loaded = shared ? !sharing || sharing.ready : ready;

  useEffect(() => {
    if (loaded && !available) { navigate(INBOX); }
  }, [loaded, available, navigate]);

  return [available ? selected : defaultView, navigate];
}
