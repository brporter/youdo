import { serveSnapshot } from './snapshot.js';
import { expect, test } from '@playwright/test';
import { makeWorkspace } from '../../scripts/item-sync-fixture.mjs';

const generation = '0619fc95-e7dc-4353-b69d-8ffdf2e1a77a';
const readId = '675f88da-02c8-483e-a97a-678ddfc15425';

test('ordinary completion replays the frozen request after a lost reply', async ({ context, page }) => {
  const workspace = makeWorkspace(1, 8);
  workspace.tasks[7].title = 'Buy coffee';
  const records = Object.entries(workspace).flatMap(([collection, items]) => items.map((value, index) => ({
    kind: collection.slice(0, -1), id: value.id, version: '42', position: String((index + 1) * 1024), deleted: false, value,
  })));
  const attempts = [];
  const legacyRequests = [];
  let committed = false;
  const updates = () => records.filter(row => row.version === '43');
  const doc = (mode, changes) => ({
    mode, generation, scope: { type: 'personal' }, readId, pageIndex: 0,
    through: committed ? '43' : '42', changes, metadata: [], nextPage: null,
    cursor: committed ? 'cursor-43' : 'cursor-42',
  });

  await context.route('**/api/session', route => route.fulfill({ json: {
    account: { id: '7' }, providers: [], sharing: true,
  } }));
  await context.route('**/api/workspace**', route => {
    legacyRequests.push(route.request().url());
    return route.abort();
  });
  await context.route('**/api/v2/shares', route => route.fulfill({ json: [] }));
  await context.route('**/api/v2/snapshot', route => route.fulfill({ json: doc('snapshot', records) }));
  await context.route('**/api/v2/changes?*', route => {
    const cursor = new URL(route.request().url()).searchParams.get('cursor');
    return route.fulfill({ json: doc('changes', cursor === 'cursor-42' ? updates() : []) });
  });
  await context.route('**/api/v2/tasks/t7', async route => {
    const request = route.request();
    expect(request.method()).toBe('PATCH');
    const headers = request.headers();
    const body = request.postData();
    expect(body.length).toBeLessThan(100);
    expect(Object.keys(JSON.parse(body))).toEqual(['completedAt']);
    attempts.push({ key: headers['idempotency-key'], generation: headers['x-youdo-generation'], tag: headers['if-match'], body });
    if (attempts.length === 1) {
      expect(headers['if-match']).toBe('"42"');
      const record = records.find(record => record.id === 't7');
      record.version = '43';
      record.value.completedAt = JSON.parse(body).completedAt;
      committed = true;
      return route.abort();
    }
    expect(attempts.at(-1)).toEqual(attempts[0]);
    return route.fulfill({ json: {
      mutationId: attempts[0].key, committedThrough: '43',
      affected: [{ kind: 'task', id: 't7', version: '43', deleted: false }],
    } });
  });

  await page.goto('/');
  await page.getByRole('button', { name: 'List 0', exact: true }).click();
  await page.getByRole('checkbox', { name: 'Complete Buy coffee' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Task completed' })).toBeVisible();
  await expect.poll(() => attempts.length).toBe(1);
  await page.reload();
  await expect.poll(() => attempts.length, { timeout: 16_000 }).toBe(2);
  const other = await context.newPage();
  await other.goto('/');
  await other.getByRole('button', { name: 'List 0', exact: true }).click();
  await other.getByRole('button', { name: 'Completed 1' }).click();
  await expect(other.getByRole('checkbox', { name: 'Reopen Buy coffee' })).toBeVisible();
  expect(legacyRequests).toEqual([]);
});

test('an open list receives remote additions over socket and fallback', async ({ page }) => {
  let socket;
  let pending;
  const workspace = makeWorkspace(1, 3);
  let count = 1;
  await page.routeWebSocket('**/api/v2/live', connection => { socket = connection; });
  await page.route('**/api/v2/wait', route => { pending = route; });
  await page.route('**/api/session', route => route.fulfill({ json: { account: { id: '7' }, providers: [] } }));
  await serveSnapshot(page, { ...workspace, tasks: workspace.tasks.slice(0, count) });
  await page.route('**/api/v2/changes?*', route => {
    const since = Number(new URL(route.request().url()).searchParams.get('cursor').split('-')[1]);
    const changes = workspace.tasks.slice(since, count).map((value, index) => ({
      kind: 'task', id: value.id, version: String(since + index + 1),
      position: String((since + index + 1) * 1024), deleted: false, value,
    }));
    return route.fulfill({ json: {
      mode: 'changes', generation, scope: { type: 'personal' }, readId, pageIndex: 0,
      through: String(count), changes, metadata: [], nextPage: null, cursor: 'cursor-' + count,
    } });
  });

  await page.goto('/');
  await page.getByRole('button', { name: 'List 0', exact: true }).click();
  await expect(page.locator('.task-row')).toHaveCount(1);
  count++;
  socket.send('changed');
  await expect(page.locator('.task-row')).toHaveCount(2, { timeout: 3000 });
  await socket.close();
  await expect.poll(() => Boolean(pending)).toBe(true);
  expect(pending.request().headers()['x-youdo-account']).toBe('7');
  count++;
  await pending.fulfill({ status: 200 });
  await expect(page.locator('.task-row')).toHaveCount(3, { timeout: 3000 });
});
