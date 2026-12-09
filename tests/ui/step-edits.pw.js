import { expect, test } from '@playwright/test';
import { createTask } from '../../src/tasks.js';

test('independent step edits survive across tabs and overlapping edits keep the draft', async ({ page, context }) => {
  await context.route('**/api/session', route => route.fulfill({ json: { account: null, providers: [] } }));
  await page.goto('/');
  const task = createTask({ title: 'Packing', steps: [{ id: 'first', title: 'Shoes', done: false }] });
  await page.evaluate(task => localStorage.setItem('youdo.workspace.guest.v1',
    JSON.stringify({ tasks: [task], lists: [], groups: [] })), task);
  await page.reload();
  const other = await context.newPage();
  await other.goto('/');
  for (const tab of [page, other]) {
    await tab.getByRole('button', { name: 'Inbox', exact: true }).click();
    await tab.getByRole('button', { name: /Packing.*steps/ }).click();
  }
  const step = tab => tab.getByRole('textbox', { name: 'Step 1', exact: true });
  const save = tab => tab.getByRole('button', { name: 'Save changes', exact: true }).click();
  await step(page).fill('Boots');
  await other.getByRole('textbox', { name: 'New step' }).fill('Socks');
  await save(other);
  await save(page);
  await expect(page.getByRole('textbox', { name: 'Step 2' })).toHaveValue('Socks');
  await expect(step(other)).toHaveValue('Boots');
  await step(page).fill('Sandals');
  await step(other).fill('Trainers');
  await save(other);
  await save(page);
  await expect(page.getByRole('alert')).toContainText('A step changed elsewhere');
  await expect(step(page)).toHaveValue('Sandals');
  await page.getByRole('button', { name: 'Discard edits' }).click();
  await expect(step(page)).toHaveValue('Trainers');
});
