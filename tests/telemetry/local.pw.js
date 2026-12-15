import { execFileSync } from 'node:child_process';
import { expect, test } from '@playwright/test';

const dashboard = '/admin/telemetry/d/youdo-phase1/youdo-operations';
const dashboardApi = '/admin/telemetry/api/dashboards/uid/youdo-phase1';

function role(action) {
  execFileSync('./scripts/local-telemetry.sh', [action], { stdio: 'pipe' });
}

test('debug Vite path records an item and checks the local role live', async ({ page, context }, testInfo) => {
  test.setTimeout(110_000);
  await page.goto('/admin/telemetry/');
  await page.getByRole('button', { name: 'Sign in as developer' }).click();
  await expect(page.getByRole('heading', { name: 'Today' })).toBeVisible();
  role('revoke');
  expect((await page.request.get(dashboardApi)).status()).toBe(403);
  role('grant');
  try {
    await page.reload();
    await page.getByRole('button', { name: 'Data settings' }).click();
    await expect(page.getByRole('link', { name: 'Telemetry' })).toHaveAttribute('href', '/admin/telemetry/');
    await page.getByRole('button', { name: 'Done' }).click();
    await page.getByRole('button', { name: 'Inbox', exact: true }).click();
    const put = page.waitForResponse(response => response.url().includes('/api/v2/tasks/') && response.request().method() === 'PUT');
    const title = 'Local telemetry Café ' + Date.now();
    await page.getByRole('textbox', { name: 'Task title' }).fill(title);
    await page.getByRole('button', { name: 'Add task' }).click();
    const recorded = await put;
    expect(recorded.status()).toBe(201);
    const id = recorded.headers()['x-request-id'];
    expect(id).toMatch(/^[a-f0-9]{32}$/);

    const sent = recorded.request();
    const sentHeaders = sent.headers();
    const replay = await page.request.put(recorded.url(), {
      headers: {
        Origin: 'http://127.0.0.1:5173',
        'Content-Type': sentHeaders['content-type'],
        'If-None-Match': sentHeaders['if-none-match'],
        'Idempotency-Key': sentHeaders['idempotency-key'],
        'X-YouDo-Account': sentHeaders['x-youdo-account'],
        'X-YouDo-Generation': sentHeaders['x-youdo-generation'],
      },
      data: sent.postDataBuffer(),
    });
    expect(replay.status()).toBe(201);
    expect(await replay.json()).toEqual(await recorded.json());
    expect(replay.headers()['x-request-id']).toMatch(/^[a-f0-9]{32}$/);
    expect(replay.headers()['x-request-id']).not.toBe(id);

    const report = page.waitForResponse(response => response.url().endsWith('/api/telemetry/browser'), { timeout: 25_000 });
    const other = await context.newPage();
    const failures = new Set();
    other.on('response', response => {
      if (response.status() >= 400 && response.url().startsWith('http://127.0.0.1:5173')) {
        failures.add(new URL(response.url()).pathname + ' ' + response.status());
      }
    });
    await other.goto(dashboard);
    await expect(other.getByRole('heading', { name: 'Task activity', exact: true })).toBeVisible({
      timeout: 12_000,
    }).catch(error => { console.log('Local dashboard response failures', [...failures]); throw error; });
    const trace = other.getByRole('region', { name: 'Find a request' });
    await trace.scrollIntoViewIfNeeded();
    await expect.poll(async () => {
      const response = await page.request.get('/admin/telemetry/api/datasources/proxy/uid/youdo-tempo/api/traces/' + id);
      return response.ok() ? response.text() : '';
    }, { timeout: 30_000 }).toContain('task_create');
    const replayId = replay.headers()['x-request-id'];
    await expect.poll(async () => {
      const response = await page.request.get('/admin/telemetry/api/datasources/proxy/uid/youdo-tempo/api/traces/' + replayId);
      return response.ok() ? response.text() : '';
    }, { timeout: 30_000 }).toContain('replayed');
    const field = other.getByRole('textbox', { name: 'Request ID' });
    await field.fill(id);
    await field.press('Enter');
    await expect(trace.getByText('PUT /api/v2/tasks/{id}', { exact: true }).first()).toBeVisible();
    expect((await report).status()).toBe(204);
    await other.screenshot({ path: testInfo.outputPath('youdo-local.png') });
    await other.reload();
    await expect(other.getByRole('heading', { name: 'Task activity', exact: true })).toBeVisible();
  } finally {
    role('revoke');
  }
  expect((await page.request.get(dashboardApi)).status()).toBe(403);
});
