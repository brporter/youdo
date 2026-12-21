import { createPrivateKey, sign } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

const [team, keyId, servicesId, keyPath] = process.argv.slice(2);
const identifier = /^[A-Z0-9]{10}$/;
const bundle = 'com.getyoudo.ios';
if (!identifier.test(team) || !identifier.test(keyId) || !/^[\w.-]+$/.test(servicesId ?? '') || servicesId === bundle || !keyPath) {
  throw new Error('Supply the Apple team ID, key ID, web Services ID and private key path.');
}

const key = createPrivateKey(readFileSync(keyPath));
if (key.asymmetricKeyDetails?.namedCurve !== 'prime256v1') {
  throw new Error('Expected a P-256 Sign in with Apple key.');
}

const now = Math.floor(Date.now() / 1000);
const lifetime = 90 * 24 * 60 * 60;
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');

// Apple requires a separate signed client secret for each client ID.
function secret(subject) {
  const header = encode({ alg: 'ES256', kid: keyId });
  const claims = encode({ iss: team, iat: now, exp: now + lifetime, aud: 'https://appleid.apple.com', sub: subject });
  const data = header + '.' + claims;
  const signature = sign('sha256', Buffer.from(data), { key, dsaEncoding: 'ieee-p1363' });
  return data + '.' + signature.toString('base64url');
}

const file = join(homedir(), '.config', 'youdo-local', 'apple-' + now + '.env');
writeFileSync(file, [
  'YOUDO_APPLE_CLIENT_ID=' + servicesId,
  'YOUDO_APPLE_CLIENT_SECRET=' + secret(servicesId),
  'YOUDO_APPLE_IOS_CLIENT_ID=' + bundle,
  'YOUDO_APPLE_IOS_CLIENT_SECRET=' + secret(bundle),
  '',
].join('\n'), { flag: 'wx', mode: 0o600 });
console.log('Saved', file, '— rotate before', new Date((now + lifetime) * 1000).toISOString());
