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
    account: { id: '7' }, providers: [], itemSync: true, sharing: true,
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
