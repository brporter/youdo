import { sign } from 'node:crypto';
import { readFileSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const repository = '/repos/brporter/youdo';
const keyPath = join(homedir(), '.config/youdo-local/ios-check.pem');

async function request(path, token, method = 'GET', body) {
  const response = await fetch('https://api.github.com' + path, {
    method, redirect: 'error', signal: AbortSignal.timeout(30_000),
    headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    throw new Error(`GitHub ${method} ${path} returned ${response.status}`);
  }

  return response.json();
}

function encode(value) {
  return Buffer.from(JSON.stringify(value)).toString('base64url');
}

// Authenticate the App separately from the short-lived repository token.
function appToken(appId) {
  const key = statSync(keyPath);
  if (key.uid !== process.getuid() || (key.mode & 0o077) !== 0) {
    throw new Error('Keep the App key private to the current user (mode 0600).');
  }

  const now = Math.floor(Date.now() / 1000);
  const header = encode({ alg: 'RS256', typ: 'JWT' });
  const claims = encode({ iss: appId, iat: now - 60, exp: now + 300 });
  const message = header + '.' + claims;
  return message + '.' + sign('RSA-SHA256', Buffer.from(message), readFileSync(keyPath)).toString('base64url');
}

export async function startCheck(sha, appId) {
  if (!Number.isSafeInteger(appId) || appId <= 0) {
    throw new Error('Set IOS_CHECK_APP_ID to the numeric GitHub App ID.');
  }

  const jwt = appToken(appId);
  const installation = await request(repository + '/installation', jwt);
  const { token } = await request(`/app/installations/${installation.id}/access_tokens`, jwt, 'POST', {
    repositories: ['youdo'], permissions: { checks: 'write' },
  });
  const path = repository + '/check-runs';
  const { id } = await request(path, token, 'POST', {
    name: 'Local iOS', head_sha: sha, status: 'in_progress',
  });

  return async (conclusion, summary) => {
    await request(`${path}/${id}`, token, 'PATCH', {
      status: 'completed', conclusion, completed_at: new Date().toISOString(),
      output: { title: 'Local iOS', summary },
    });
  };
}
