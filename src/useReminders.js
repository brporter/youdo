import { useEffect, useRef, useState } from 'react';

export function useReminders(scope, reminders, open) {
  const key = scope + '.notifications';
  const alerts = useRef(new Map());
  const [message, setMessage] = useState('');
  const [since, setSince] = useState(() => {
    try {
      return localStorage.getItem(key) === 'on' ? Date.now() : null;
    } catch {
      return null;
    }
  });

  async function toggle() {
    try {
      if (since !== null) {
        localStorage.removeItem(key);
        setSince(null);
        return;
      }
      if (await Notification.requestPermission() !== 'granted') {
        setMessage('Allow notifications in your browser settings to receive reminders.');
        return;
      }
      localStorage.setItem(key, 'on');
      setSince(Date.now());
      setMessage('');
    } catch {
      setMessage('Could not update reminders in this browser.');
    }
  }

  useEffect(() => {
    const shown = alerts.current;
    return () => {
      for (const alert of shown.values()) { alert.close(); }
      shown.clear();
    };
  }, []);

  useEffect(() => {
    // Keep missed reminders in the app without replaying old alerts on reload.
    const wanted = new Map();
    if (since !== null && globalThis.Notification?.permission === 'granted') {
      for (const task of reminders) {
        if (task.reminder >= since) { wanted.set(scope + '/' + task.id + '/' + task.reminder, task); }
      }
    }

    for (const [tag, alert] of alerts.current) {
      if (!wanted.has(tag)) {
        alert.close();
        alerts.current.delete(tag);
      }
    }

    for (const [tag, task] of wanted) {
      if (!alerts.current.has(tag)) {
        try {
          alerts.current.set(tag, new Notification('YouDo', { body: 'A task reminder is due.', tag }));
        } catch {
          setMessage('This browser only supports reminders inside YouDo.');
          return;
        }
      }
      alerts.current.get(tag).onclick = () => {
        window.focus();
        open(task);
      };
    }
  }, [since, scope, reminders, open]);

  return globalThis.Notification && { enabled: since !== null, toggle, message };
}
