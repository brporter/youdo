import { constants } from 'node:http2';
import { setTimeout as delay } from 'node:timers/promises';

// RustRover starts both configurations in parallel. Only print Vite's
// browser URL once the backend has compiled and run its migrations.
const deadline = Date.now() + 300_000;
console.log('Waiting for the YouDo backend on port 8080…');
while (true) {
  const response = await fetch('http://127.0.0.1:8080/health', {
    signal: AbortSignal.timeout(1500),
    redirect: 'manual',
  }).catch(() => null);
  if (response?.status === constants.HTTP_STATUS_OK) { break; }
  if (Date.now() >= deadline) {
    throw new Error('Backend unavailable after five minutes. Check the YouDo backend console.');
  }
  await delay(500);
}
