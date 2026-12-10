import { expect, test } from '@playwright/test';

for (const width of [390, 1440]) {
  test('list actions target the selected sidebar row at ' + width + 'px', async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.route('**/api/session', route => route.fulfill({
      json: { account: { id: '7' }, providers: [], sharing: true },
    }));
    await page.route('**/api/workspace', route => route.fulfill({
      json: { revision: 1, workspace: { groups: [], tasks: [],
        lists: ['Home', 'Work'].map(name => ({ id: name, name, groupId: '', sort: 'manual' })) } },
    }));
    await page.route('**/api/shares', route => route.fulfill({ json: [] }));
    await page.goto('/');
    if (width === 390) await page.getByRole('button', { name: 'Lists', exact: true }).click();
    const header = page.locator('.lists-heading').filter({ hasText: 'My lists' });
    await header.getByRole('button', { name: 'Manage lists and groups' }).click();
    const manager = page.getByRole('dialog', { name: 'Manage lists and groups' });
    await expect(manager).toBeVisible();
    await manager.getByRole('button', { name: 'Close dialog' }).click();
    if (width === 390) await page.getByRole('button', { name: 'Lists', exact: true }).click();
    await page.getByRole('button', { name: 'Options for Work' }).click();
    await page.getByRole('button', { name: 'Options for Home' }).click();
    await expect(page.getByRole('button', { name: 'Options for Work' })).toHaveAttribute('aria-expanded', 'false');
    await page.getByRole('button', { name: 'Share list' }).click();
    await expect(page.getByRole('dialog', { name: 'Share Home' })).toBeVisible();
    await page.getByRole('button', { name: 'Close dialog' }).click();
    await expect(page.getByRole('heading', { name: 'Today' })).toBeVisible();
  });
}
