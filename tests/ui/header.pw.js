import { serveSnapshot } from './snapshot.js';
import { expect, test } from '@playwright/test';
import { createTask } from '../../src/tasks.js';

async function expectAligned(page, accountAction) {
  const suggestions = page.getByRole('button', { name: 'Suggestions', exact: true });
  const account = page.getByRole('button', { name: accountAction, exact: true });
  for (const button of [suggestions, account]) await expect(button).toBeInViewport({ ratio: 1 });
  const left = await suggestions.boundingBox();
  const right = await account.boundingBox();
  expect(Math.abs(left.y - right.y), 'top edges').toBeLessThanOrEqual(1);
  expect(Math.abs(left.y + left.height - right.y - right.height), 'bottom edges').toBeLessThanOrEqual(1);
  expect(right.x - left.x - left.width, 'space between adjacent buttons').toBeCloseTo(8, 0);
}

for (const width of [320, 390, 660, 661, 1050, 1051, 1440]) {
  test('Today header at ' + width + 'px', async ({ page }) => {
    await page.setViewportSize({ width, height: 760 });
    await page.route('**/api/session', route => route.fulfill({ json: { account: { id: '7' }, providers: [] } }));
    await page.clock.setFixedTime(new Date(2030, 0, 10, 12));
    const tasks = Array.from({ length: 24 }, (_, index) =>
      createTask({ title: 'Task ' + index, selectedDate: '2030-01-10' }));
    await serveSnapshot(page, { groups: [], lists: [], tasks });
    await page.goto('/');
    await expectAligned(page, 'Sign Out');
    await expect(page.locator('.task-row')).toHaveCount(tasks.length);
    const main = page.getByRole('main');
    expect(await main.evaluate(element => { element.scrollTop = 400; return element.scrollTop; })).toBeGreaterThan(0);
    await expectAligned(page, 'Sign Out');
    await page.getByRole('button', { name: 'Suggestions', exact: true }).click();
    await expect(page.getByRole('complementary', { name: 'Suggestions' })).toBeVisible();
    await expectAligned(page, 'Sign Out');
    await page.getByRole('button', { name: 'Back to list' }).click();
    await expectAligned(page, 'Sign Out');
  });
}

test('guest sign-in shares the Suggestions row', async ({ page }) => {
  await page.route('**/api/session', route => route.fulfill({ json: { account: null, providers: [] } }));
  await page.goto('/');
  await expectAligned(page, 'Sign In');
});

async function measureWorkspace(page, signedIn, width, view) {
  const account = page.getByRole('button', { name: signedIn ? 'Sign Out' : 'Sign In', exact: true });
  const brand = page.locator('.brand span');
  await expect(page.locator('.brand img')).toBeInViewport({ ratio: 1 });
  await expect(page.locator('.brand img')).toHaveJSProperty('complete', true);
  expect(await page.locator('.brand img').evaluate(image => image.naturalWidth)).toBeGreaterThan(0);
  await expect(brand).toHaveText('YouDo');
  await expect(brand).toBeInViewport({ ratio: 1 });
  await expect(account).toBeInViewport({ ratio: 1 });
  const header = page.locator('.workspace-header');
  const brandBox = await brand.boundingBox();
  const headerBox = await header.boundingBox();
  if (width <= 1050) {
    expect(width - brandBox.x - brandBox.width).toBeCloseTo(16, 0);
    expect(headerBox.y).toBe(0);
    expect(brandBox.y + brandBox.height).toBeLessThan(headerBox.height);
    await expect(header).toHaveCSS('border-bottom-style', 'solid');
    await expect(header).not.toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
    expect((await account.boundingBox()).y).toBeGreaterThanOrEqual(headerBox.height);
  }
  const positions = { brand: brandBox, header: headerBox, account: await account.boundingBox() };
  for (const selector of ['.view-heading', '.view-actions', '.composer', '.task-title', '.content-search',
    '.sort-field', '.pane-header', '.pane-description', '.task-editor', '.empty-state']) {
    const element = page.locator(selector).first();
    if (await element.isVisible()) { positions[selector] = await element.boundingBox(); }
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth), view + ' fits viewport').toBe(width);
  return positions;
}

for (const width of [320, 390, 768, 1440]) {
  test('workspace geometry matches across account states at ' + width + 'px', async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.clock.setFixedTime(new Date(2030, 0, 10, 12));
    const workspace = {
      groups: [], lists: [{ id: 'home', name: 'Household', groupId: '', sort: 'manual' }],
      tasks: [createTask({ title: 'Groceries', listId: 'home', selectedDate: '2030-01-10' })],
    };
    await page.addInitScript(data => {
      localStorage.setItem('youdo.workspace.guest.v1', JSON.stringify(data));
    }, workspace);
    let signedIn = false;
    await page.route('**/api/session', route => route.fulfill({ json: { account: signedIn ? { id: '7' } : null, providers: [] } }));
    await serveSnapshot(page, workspace);
    const reference = new Map();
    async function check(view) {
      const geometry = await measureWorkspace(page, signedIn, width, view);
      if (signedIn) { expect(geometry, view).toEqual(reference.get(view)); }
      else { reference.set(view, geometry); }
    }
    async function navigate(name) {
      if (width <= 1050) { await page.getByRole('button', { name: 'Lists', exact: true }).click(); }
      await page.getByRole('button', { name, exact: true }).click();
    }
    for (const accountState of [false, true]) {
      signedIn = accountState;
      await page.goto('/');
      await expect(page.locator('.task-title')).toContainText('Groceries');
      await check('Today');
      await page.getByRole('button', { name: 'Suggestions', exact: true }).click();
      await check('Suggestions');
      await page.getByRole('button', { name: 'Back to list' }).click();
      for (const view of ['Inbox', 'Upcoming', 'Priority', 'Completed', 'Household']) {
        await navigate(view);
        await check(view);
      }
      await expect(page.getByRole('combobox', { name: 'Sort tasks' })).toHaveCSS('opacity', '1');
      await page.locator('.task-title').click();
      await check('Task details');
      await page.getByRole('button', { name: 'Back to list' }).click();
      if (width <= 1050) { await page.getByRole('button', { name: 'Lists', exact: true }).click(); }
      await page.getByRole('textbox', { name: 'Search tasks', exact: true }).fill('Groceries');
      await check('Search');
    }
  });
}

test('mobile sign-out swaps the toolbar button in place and opens sign-in again', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/api/session', route => route.fulfill({ json: { account: { id: '7' }, providers: ['google'] } }));
  await serveSnapshot(page, { groups: [], lists: [], tasks: [] });
  await page.route('**/auth/logout', route => route.fulfill({ status: 204 }));
  await page.goto('/');
  const signedIn = await measureWorkspace(page, true, 390, 'Today');
  await page.getByRole('button', { name: 'Sign Out' }).click();
  expect(await measureWorkspace(page, false, 390, 'Today')).toEqual(signedIn);
  await page.getByRole('button', { name: 'Sign In' }).click();
  const dialog = page.getByRole('dialog', { name: 'Sign in to YouDo' });
  const provider = await dialog.getByRole('link', { name: 'Sign in with Google' }).boundingBox();
  const guest = await dialog.getByRole('button', { name: 'Continue without signing in' }).boundingBox();
  expect(guest.x).toBe(provider.x);
  expect(guest.width).toBe(provider.width);
});
