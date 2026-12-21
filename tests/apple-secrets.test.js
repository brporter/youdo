import { expect, test } from 'vitest';
import { execFileSync } from 'node:child_process';
import { generateKeyPairSync, verify } from 'node:crypto';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

test('Apple secrets stay private and each signed token matches its client', () => {
  const home = mkdtempSync(join(tmpdir(), 'youdo-test-'));
  try {
    const output = join(home, '.config', 'youdo-local');
    mkdirSync(output, { recursive: true });
    const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
    const key = join(home, 'fixture.p8');
    writeFileSync(key, privateKey.export({ type: 'pkcs8', format: 'pem' }));
    const log = execFileSync(process.execPath, ['scripts/apple-secrets.mjs', 'A123456789', 'B123456789', 'test.web', key],
      { env: { ...process.env, HOME: home }, encoding: 'utf8' });
    const file = join(output, readdirSync(output)[0]);
    expect(statSync(file).mode & 0o777).toBe(0o600);
    const config = Object.fromEntries(readFileSync(file, 'utf8').trim().split('\n').map(line => line.split('=')));
    for (const prefix of ['YOUDO_APPLE_', 'YOUDO_APPLE_IOS_']) {
      const token = config[prefix + 'CLIENT_SECRET'];
      expect(log).not.toContain(token);
      const [header, body, signature] = token.split('.');
      const claims = JSON.parse(Buffer.from(body, 'base64url'));
      expect(claims.sub).toBe(config[prefix + 'CLIENT_ID']);
      expect(claims.aud).toBe('https://appleid.apple.com');
      expect(verify('sha256', Buffer.from(header + '.' + body), { key: publicKey, dsaEncoding: 'ieee-p1363' },
        Buffer.from(signature, 'base64url'))).toBe(true);
    }
  } finally {
    rmSync(home, { recursive: true });
  }
});
