import { serveSnapshot } from './snapshot.js';
import { expect, test } from '@playwright/test';

for (const width of [390, 1440]) {
  test('list actions target the selected sidebar row at ' + width + 'px', async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.route('**/api/session', route => route.fulfill({
      json: { account: { id: '7' }, providers: [], sharing: true },
    }));
    await serveSnapshot(page, { groups: [], tasks: [],
        lists: ['Home', 'Work'].map(name => ({ id: name, name, groupId: '', sort: 'manual' })) });
    await page.route('**/api/v2/shares', route => route.fulfill({ json: [] }));
    await page.goto('/');
    if (width === 390) { await page.getByRole('button', { name: 'Lists', exact: true }).click(); }
    const header = page.locator('.lists-heading').filter({ hasText: 'My lists' });
    await header.getByRole('button', { name: 'Manage lists and groups' }).click();
    const manager = page.getByRole('dialog', { name: 'Manage lists and groups' });
    await expect(manager).toBeVisible();
    await manager.getByRole('button', { name: 'Close dialog' }).click();
    if (width === 390) { await page.getByRole('button', { name: 'Lists', exact: true }).click(); }
    await page.getByRole('button', { name: 'Options for Work' }).click();
    await page.getByRole('button', { name: 'Options for Home' }).click();
    await expect(page.getByRole('button', { name: 'Options for Work' })).toHaveAttribute('aria-expanded', 'false');
    await page.getByRole('button', { name: 'Share list' }).click();
    await expect(page.getByRole('dialog', { name: 'Share Home' })).toBeVisible();
    await page.getByRole('button', { name: 'Close dialog' }).click();
    await expect(page.getByRole('heading', { name: 'Today' })).toBeVisible();
  });
}

test('refresh restores the selected account list after sync starts', async ({ page }) => {
  await page.route('**/api/session', route => route.fulfill({
    json: { account: { id: '7' }, providers: [] },
  }));
  await serveSnapshot(page, { groups: [], tasks: [],
    lists: [{ id: 'work', name: 'Work', groupId: '', sort: 'manual' }] });
  await page.goto('/');
  await page.getByRole('button', { name: 'Work', exact: true }).click();
  const heading = page.getByRole('heading', { name: 'Work', exact: true });
  await expect(heading).toBeVisible();
  await page.reload();
  await expect(heading).toBeVisible();
});

test('each guest tab restores its own list', async ({ page, context }) => {
  await context.route('**/api/session', route => route.fulfill({ json: { account: null, providers: [] } }));
  const other = await context.newPage();
  for (const [tab, name] of [[page, 'Inbox'], [other, 'Upcoming']]) {
    await tab.goto('/');
    await tab.getByRole('button', { name, exact: true }).click();
  }
  await Promise.all([page.reload(), other.reload()]);
  await expect(page.getByRole('heading', { name: 'Inbox', exact: true })).toBeVisible();
  await expect(other.getByRole('heading', { name: 'Upcoming', exact: true })).toBeVisible();
});
