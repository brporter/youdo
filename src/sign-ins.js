import { appPath } from './app-path.js';

export const providerLabels = Object.freeze({ apple: 'Apple', microsoft: 'Microsoft', google: 'Google' });
const endpoint = appPath('/api/v1/sign-ins');

export async function signIns(account, path = '', data) {
  const response = await fetch(endpoint + path, {
    method: data ? 'POST' : 'GET',
    headers: { 'X-YouDo-Account': account, 'Content-Type': 'application/json' },
    body: JSON.stringify(data), cache: 'no-store', redirect: 'error', signal: AbortSignal.timeout(15000),
  });
  if (!response.ok) { throw new Error(); }
  return response.json();
}
