import { readFile } from 'node:fs/promises';
import { expect, test } from '@playwright/test';

for (const width of [320, 1440]) {
  test('review backups and recover a deletion request at ' + width + 'px', async ({ page }) => {
    await page.setViewportSize({ width, height: 700 });
    const workspace = { tasks: [], lists: [], groups: [] };
    const account = { id: '7', provider: 'microsoft' };
    const receipt = { id: 'a'.repeat(43), claim: 'b'.repeat(43) };
    let deleted = false;
    await page.route('**/api/session', route => route.fulfill({
      json: { account: deleted ? null : account, providers: ['microsoft'] },
    }));
    await page.route('**/api/workspace', route => route.fulfill({ json: { revision: 1, workspace } }));
    await page.route('**/api/v1/account-deletions', route => route.fulfill({ json: receipt }));
    await page.route('**/api/v1/account-deletions/*', route => route.fulfill({ json: { completed: deleted } }));
    await page.goto('/');
    const click = name => page.getByRole('button', { name, exact: true }).click();
    if (width === 320) { await click('Lists'); }
    await click('Data settings');
    await click('Sync now');
    await click('Export workspace');
    const download = page.waitForEvent('download');
    await click('Download backup');
    await page.getByLabel('Import workspace').setInputFiles({
      name: 'backup.json', mimeType: 'application/json', buffer: await readFile(await (await download).path()),
    });
    await expect(page.getByText('0 tasks, 0 lists, 0 groups')).toBeVisible();
    await click('Cancel import');
    await click('Delete account');
    await click('Confirm identity and delete');
    const dialog = page.getByRole('dialog', { name: 'Data settings' });
    await expect(dialog.getByRole('link')).toHaveAttribute('href', '/auth/delete/' + receipt.id);
    expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);

    // Provider confirmation invalidates the session before the tab returns.
    deleted = true;
    await page.reload();
    await click('Check deletion status');
    await expect(dialog.getByText('Account deleted.')).toBeVisible();
  });
}
