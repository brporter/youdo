import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { constants } from 'node:http2';
import { expect, test } from '@playwright/test';

const prefix = '/admin/telemetry';
const dashboard = prefix + '/d/youdo-phase1/youdo-operations';
const query = prefix + '/api/ds/query';
const dashboardApi = prefix + '/api/dashboards/uid/youdo-phase1';
const origin = process.env.YOUDO_BASE_URL;
const admin = process.env.YOUDO_SMOKE_ADMIN;
const member = process.env.YOUDO_SMOKE_MEMBER;
const cookie = token => ({ Cookie: '__Host-youdo-session=' + token });
const requestId = /^[0-9a-f]{32}$/;
const queryHeaders = { Origin: origin, 'Content-Type': 'application/json' };
const prom = { type: 'prometheus', uid: 'youdo-prom' };
const tempo = { type: 'tempo', uid: 'youdo-tempo' };
const fixture = JSON.parse(readFileSync(new URL('../../deploy/vm/telemetry/grafana/dashboards/youdo-operations.json', import.meta.url)));
const alertRules = prefix + '/api/prometheus/grafana/api/v1/rules';
const alertStates = alertRules + '?dashboard_uid=' + fixture.uid;
const annotations = prefix + '/api/annotations';
const annotationDashboard = 'dashboardUID=' + fixture.uid;
const workspaceMetric = 'youdo_http_requests_total';
const work = { traffic: 'app', route: '/api/workspace' };

function compose(...args) {
  return execFileSync('docker', ['compose', '--env-file', process.env.YOUDO_SMOKE_ENV_FILE, '-p', process.env.YOUDO_SMOKE_PROJECT,
    '-f', 'deploy/vm/docker-compose.yml', '-f', 'deploy/vm/telemetry/smoke.compose.yaml', '--profile', 'telemetry', ...args],
  { cwd: process.env.YOUDO_SMOKE_COMPOSE_ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

async function request(path, init = {}) {
  return fetch(origin + path, { redirect: 'manual', ...init });
}

function metrics() {
  return compose('exec', '-T', 'prometheus', 'wget', '-qO-', 'http://collector:8889/metrics');
}

function sample(text, name, labels = {}) {
  return text.split('\n').filter(line => line.startsWith(name + '{') || line.startsWith(name + ' '))
    .filter(line => Object.entries(labels).every(([key, value]) => line.includes(key + '="' + value + '"')))
    .reduce((sum, line) => sum + Number(line.split(' ').at(-1)), 0);
}

function dsQuery(queries) {
  const now = Date.now();
  return request(query, { method: 'POST', headers: { ...queryHeaders, ...cookie(admin) },
    body: JSON.stringify({ from: String(now - 300_000), to: String(now), queries }) });
}

test('alert states require a YouDo admin and the provisioned dashboard', async () => {
  expect((await request(alertStates)).status).toBe(constants.HTTP_STATUS_UNAUTHORIZED);
  expect((await request(alertStates, { headers: cookie(member) })).status).toBe(constants.HTTP_STATUS_FORBIDDEN);

  const headers = cookie(admin);
  const lookup = await request(alertStates, { headers });
  expect(lookup.status).toBe(constants.HTTP_STATUS_OK);
  expect(await lookup.json()).toMatchObject({ status: 'success', data: { groups: [] } });

  for (const path of [alertRules, alertRules + '?dashboard_uid=other', alertStates + '&dashboard_uid=other', alertStates + '&type=alert']) {
    expect((await request(path, { headers })).status, path).toBe(constants.HTTP_STATUS_NOT_FOUND);
  }
  expect((await request(alertStates, { method: 'POST', headers })).status).toBe(constants.HTTP_STATUS_FORBIDDEN);
});

test('annotations allow only reads for the provisioned dashboard', async () => {
  const now = Date.now();
  const range = new URLSearchParams({ from: now - 300_000, to: now, limit: 100, matchAny: false });
  const lookup = annotations + '?' + range + '&' + annotationDashboard;
  expect((await request(lookup)).status).toBe(constants.HTTP_STATUS_UNAUTHORIZED);
  expect((await request(lookup, { headers: cookie(member) })).status).toBe(constants.HTTP_STATUS_FORBIDDEN);

  const headers = cookie(admin);
  for (const path of [lookup, annotations + '?' + annotationDashboard + '&' + range]) {
    const response = await request(path, { headers });
    expect(response.status).toBe(constants.HTTP_STATUS_OK);
    expect(await response.json()).toEqual([]);
  }

  for (const path of [annotations, annotations + '?dashboardUID=other', lookup + '&dashboardUID=other',
    lookup + '&' + annotationDashboard, lookup + '&%64ashboardUID=other', lookup + '&dashboardId=1']) {
    expect((await request(path, { headers })).status, path).toBe(constants.HTTP_STATUS_NOT_FOUND);
  }
  expect((await request(lookup, { method: 'POST', headers })).status).toBe(constants.HTTP_STATUS_FORBIDDEN);
});

test('admin dashboard through the release proxy and real data sources', async ({ page, context }, testInfo) => {
  test.setTimeout(120_000);
  const deniedPaths = [prefix, prefix + '/', dashboard, dashboardApi, prefix + '/api/user',
    prefix + '/api/datasources/uid/youdo-tempo', prefix + '/public/build/missing.js'];
  for (const path of deniedPaths) {
    expect((await request(path)).status, path).toBe(401);
    expect((await request(path, { headers: cookie(member) })).status, path).toBe(403);
  }
  const tracePath = prefix + '/api/datasources/proxy/uid/youdo-tempo/api/traces/' + '1'.repeat(32);
  expect((await request(tracePath)).status).toBe(401);
  for (const token of [undefined, member]) {
    const headers = token ? { ...queryHeaders, ...cookie(token) } : queryHeaders;
    expect((await request(query, { method: 'POST', headers, body: '{}' })).status).toBe(token ? 403 : 401);
  }
  expect((await request(dashboardApi, { headers: {
    ...cookie(member), 'X-YouDo-Grafana-User': 'yd-1', 'X-Forwarded-User': 'yd-1',
  } })).status).toBe(403);
  expect((await request(dashboardApi, { headers: { Authorization: 'Bearer fake' } })).status).toBe(403);
  expect((await request(dashboardApi, { headers: { ...cookie(admin), Authorization: 'Bearer fake' } })).status).toBe(403);
  expect((await request(query, { method: 'POST', headers: cookie(admin), body: '{}' })).status).toBe(403);
  expect((await request(query, { method: 'POST', headers: { ...cookie(admin), ...queryHeaders, Origin: 'https://elsewhere.invalid' }, body: '{}' })).status).toBe(403);
  expect((await request(prefix + '/api/admin/users', { headers: cookie(admin) })).status).toBe(404);

  await page.goto(prefix + '/');
  await expect(page.getByRole('link', { name: /Google/ })).toBeVisible();
  expect(new URL(page.url()).search).toBe('');

  const anonymous = await request('/api/workspace?canary=synthetic-private-value');
  expect(anonymous.status).toBe(401);
  const id = anonymous.headers.get('x-request-id');
  expect(id).toMatch(requestId);
  expect((await request('/health')).headers.get('x-request-id')).not.toBe(id);
  expect((await request('/.well-known/apple-app-site-association')).headers.get('x-request-id')).toMatch(requestId);
  const userResponse = await request(prefix + '/api/user', { headers: cookie(admin) });
  expect(userResponse.status).toBe(200);
  expect(userResponse.headers.get('set-cookie')).toBeNull();
  expect(userResponse.headers.get('x-youdo-grafana-user')).toBeNull();
  const user = await userResponse.json();
  expect(user.isGrafanaAdmin).toBe(false);
  const orgs = await (await request(prefix + '/api/user/orgs', { headers: cookie(admin) })).json();
  expect(orgs.map(org => org.role)).toEqual(['Viewer']);

  const definition = await request(dashboardApi, { headers: cookie(admin) });
  expect(definition.status).toBe(200);
  const { dashboard: saved } = await definition.json();
  expect(saved.panels.map(panel => panel.id)).toEqual(fixture.panels.map(panel => panel.id));
  expect(saved.panels.find(panel => panel.id === 21).datasource.uid).toBe('youdo-tempo');

  await context.addCookies([{ name: '__Host-youdo-session', value: admin, url: origin, secure: true, httpOnly: true }]);
  const denied = new Set();
  page.on('response', response => {
    if (response.status() >= 400 && new URL(response.url()).pathname.startsWith(prefix)) {
      denied.add(new URL(response.url()).pathname.replace(/(avatar\/|grafana-page-history:).+$/, '$1…') + ' ' + response.status());
    }
  });

  await expect.poll(async () => {
    const reply = await dsQuery([{ refId: 'A', datasource: prom, expr: 'youdo_http_requests_total{traffic="app",status="401"}', instant: true, range: false, format: 'table' }]);
    if (!reply.ok) { return ''; }
    return JSON.stringify(await reply.json());
  }, { timeout: 45_000, intervals: [1000, 2000] }).toContain('youdo_http_requests_total');

  const started = Date.now();
  await expect.poll(() => {
    try {
      return compose('exec', '-T', 'prometheus', 'wget', '-qO-', 'http://tempo-query:3200/api/traces/' + id);
    } catch { return ''; }
  }, { timeout: 30_000, intervals: [1000, 2000] }).toContain('GET /api/workspace');
  console.log('Trace visible after polling for ' + (Date.now() - started) + ' ms');

  page.on('pageerror', error => console.log('Grafana page error', error.message));
  try {
    const [annotationRead] = await Promise.all([
      page.waitForResponse(response => new URL(response.url()).pathname === annotations, { timeout: 30_000 }),
      page.goto(dashboard),
    ]);
    expect(annotationRead.status()).toBe(constants.HTTP_STATUS_OK);
    await expect(page.getByRole('heading', { name: 'Task activity', exact: true })).toBeVisible({ timeout: 30_000 });
    const field = page.getByRole('textbox', { name: 'Request ID' });
    await field.fill(id);
    await field.press('Enter');
    const viewer = page.getByRole('region', { name: 'Find a request' });
    await viewer.scrollIntoViewIfNeeded();
    await expect(viewer.getByText('GET /api/workspace', { exact: true }).first()).toBeVisible({ timeout: 15_000 });
  } finally {
    const optional = /api\/frontend-metrics|apis\/(iam|userstorage)\.grafana\.app|avatar\/|ofrep\//;
    expect([...denied].filter(route => !optional.test(route))).toEqual([]);
  }

  expect((await request(prefix + '/find?traceId=abc', { headers: cookie(admin) })).status).toBe(400);
  const lookup = await request(prefix + '/find?traceId=' + id, { headers: cookie(admin) });
  expect(lookup.status).toBe(303);
  expect(lookup.headers.get('location')).toBe(dashboard + '?var-traceId=' + id);
  expect((await request(prefix + '/find')).status).toBe(401);

  const invalid = await dsQuery([{ datasource: tempo, refId: 'A', queryType: 'traceId', query: 'not-a-trace' }]);
  const invalidPayload = await invalid.json();
  expect(invalidPayload.results?.A?.frames?.length ?? 0).toBe(0);

  const session = await (await request('/api/session', { headers: cookie(member) })).json();
  const headers = { ...cookie(member), 'X-YouDo-Account': session.account.id };
  const body = JSON.stringify({ baseRevision: 99, workspace: { tasks: [], lists: [], groups: [] } });
  const write = () => request('/api/workspace', { method: 'PUT', headers: { ...headers, ...queryHeaders }, body });

  expect((await request('/api/workspace', { headers })).status).toBe(200);
  expect((await write()).status).toBe(409);
  await expect.poll(() => sample(metrics(), workspaceMetric, { ...work, status: '409' }), { timeout: 15_000 }).toBeGreaterThan(0);
  const before = metrics();
  for (let i = 0; i < 10; i++) {
    expect((await request('/api/workspace', { headers })).status).toBe(200);
  }
  for (let i = 0; i < 2; i++) {
    expect((await request('/api/workspace')).status).toBe(401);
  }
  const stale = await write();
  expect(stale.status).toBe(409);
  const sizes = { operation: 'workspace_write', protocol: 'v1', result: 'failed' };
  const delta = (name, labels) => sample(metrics(), name, labels) - sample(before, name, labels);
  for (const [status, count] of [['200', 10], ['401', 2], ['409', 1]]) {
    await expect.poll(() => delta(workspaceMetric, { ...work, status }), { timeout: 15_000 }).toBe(count);
  }
  expect(delta(workspaceMetric, work)).toBe(13);
  expect(delta('youdo_http_request_body_bytes_sum', sizes)).toBe(Buffer.byteLength(body));
  expect(delta('youdo_http_response_body_bytes_count', sizes)).toBe(1);
  const active = metrics();
  for (const name of ['youdo_http_duration_seconds_bucket','youdo_http_request_body_bytes_bucket',
    'youdo_http_response_body_bytes_bucket','youdo_telemetry_heartbeat_seconds',
    'youdo_signup_refresh_seconds','youdo_account_signups_total','youdo_phase_duration_seconds_bucket']) {
    expect(active).toContain(name);
  }
  for (const [series, label] of [
    ['youdo_mail_attempts_total', 'kind="initial"'],
    ['youdo_mail_attempts_total', 'kind="resend"'],
    ['youdo_mail_results_total', 'outcome="failure"'],
    ['youdo_mail_results_total', 'outcome="success"'],
  ]) {
    expect(active.split('\n').some(line =>
      line.startsWith(series + '{') && line.includes('provider="smtp2go"') && line.includes(label))).toBe(true);
  }
  expect(active).not.toContain('synthetic-private-value');
  expect(active).not.toContain(member);
  console.log('Workspace counter deltas', { total: 13, failed: 3, requestBytes: Buffer.byteLength(body) });

  const foreground = await context.newPage();
  await foreground.route('**/api/workspace', route => route.abort('failed'));
  const browserBaseline = metrics();
  const attempt = foreground.waitForEvent('requestfailed', request => request.url().endsWith('/api/workspace'));
  await foreground.goto(origin);
  await attempt;
  await foreground.getByRole('button', { name: 'Inbox', exact: true }).click();
  await expect(foreground.getByRole('heading', { name: 'Inbox', exact: true })).toBeVisible();
  const batch = foreground.waitForResponse(response => response.url().endsWith('/api/telemetry/browser'));
  await foreground.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide')));
  expect((await batch).status()).toBe(204);
  await foreground.close();
  await expect.poll(() => sample(metrics(), 'youdo_browser_results_total', { operation: 'workspace_read', outcome: 'network' })
    - sample(browserBaseline, 'youdo_browser_results_total', { operation: 'workspace_read', outcome: 'network' }), { timeout: 15_000 }).toBe(1);
  expect(sample(metrics(), workspaceMetric, work)).toBe(sample(browserBaseline, workspaceMetric, work));
  const filters = text => sample(text, 'youdo_browser_interactions_total', { operation: 'filter' });
  expect(filters(metrics()) - filters(browserBaseline)).toBe(1);

  // Discover the real containers through Grafana's provisioned Prometheus source.
  const resourceNames = ['cpu_seconds_total', 'memory_bytes', 'memory_limit_bytes',
    'network_receive_bytes_total', 'network_transmit_bytes_total', 'disk_read_bytes_total', 'disk_write_bytes_total'];
  const resources = resourceNames.map((name, index) => ({
    refId: String(index), datasource: prom, expr: 'youdo_container_' + name, instant: true, range: false,
  }));
  await expect.poll(async () => {
    const response = await dsQuery(resources);
    if (!response.ok) { return []; }
    const { results } = await response.json();
    return resources.map(({ refId }) => (results[refId]?.frames ?? []).flatMap(frame =>
      frame.schema.fields.map(field => field.labels?.service).filter(Boolean)).sort());
  }, { timeout: 30_000 }).toEqual(resourceNames.map(() =>
    ['app', 'collector', 'container-metrics', 'dashboard-gate', 'db', 'grafana', 'prometheus', 'tempo']));
  const cpu = page.getByRole('region', { name: 'CPU utilization', exact: true });
  await cpu.scrollIntoViewIfNeeded();
  await expect(cpu).toBeVisible();

  for (const panel of fixture.panels) {
    const queries = (panel.targets ?? []).filter(target => target.expr).map(target => ({
      ...target,
      expr: target.expr.replaceAll('$__rate_interval','1m').replaceAll('$__range','5m')
        .replaceAll('$action','.*').replaceAll('$protocol','.*').replaceAll('$operation','.*').replaceAll('$result','success'),
      instant: true, range: false,
    }));
    if (!queries.length) { continue; }
    if (panel.id === 27) {
      await expect.poll(async () => {
        const response = await dsQuery(queries);
        const { results } = await response.json();
        return queries.map(target => results?.[target.refId]?.frames?.[0]?.data?.values?.[1]?.[0]);
      }, { timeout: 20_000 }).toEqual([0, 0, 0, 0]);
      const mail = page.getByRole('region', { name: 'SMTP2GO invitation emails' });
      await mail.scrollIntoViewIfNeeded();
      for (const { legendFormat } of queries) {
        await expect(mail.getByText(legendFormat, { exact: true })).toBeVisible();
      }
    }
    const response = await dsQuery(queries);
    expect(response.ok, panel.title).toBe(true);
    const { results } = await response.json();
    for (const target of queries) {
      expect(results[target.refId]?.error, panel.title + ' / ' + target.refId).toBeUndefined();
    }
  }

  await page.screenshot({ path: testInfo.outputPath('youdo-operations.png'), fullPage: true });

  compose('exec', '-T', 'db', 'psql', '-Xq', '-U', 'youdo', '-d', 'youdo', '-c',
    "UPDATE accounts SET admin=false WHERE subject='telemetry-admin'");
  expect((await request(dashboardApi, { headers: cookie(admin) })).status).toBe(403);
  expect((await request(tracePath, { headers: cookie(admin) })).status).toBe(403);
});

test('committed activity counts unique writes and times each action', async ({ page, context }, testInfo) => {
  test.setTimeout(60_000);
  const sql = statement => compose('exec', '-T', 'db', 'psql', '-XqAt', '-v', 'ON_ERROR_STOP=1',
    '-U', 'youdo', '-d', 'youdo', '-c', statement).trim();
  const [account, generation] = sql(`UPDATE account_workspaces SET storage_version=2
    WHERE account_id=(SELECT id FROM accounts WHERE subject='telemetry-member')
    RETURNING account_id,generation`).split('|');
  const send = async (method, path, value, status, headers = {}, key = crypto.randomUUID()) => {
    const response = await request('/api/v2/' + path, {
      method, body: JSON.stringify(value), headers: {
        ...cookie(member), ...queryHeaders, 'X-YouDo-Account': account, 'X-YouDo-Generation': generation,
        'Idempotency-Key': key, ...headers,
      },
    });
    const result = await response.json();
    expect(response.status, JSON.stringify(result)).toBe(status);
    return result;
  };
  const create = (path, value, key) => send('PUT', path, { value }, constants.HTTP_STATUS_CREATED, { 'If-None-Match': '*' }, key);
  sql("UPDATE sync_deployment SET mode='rows'");
  try {
    await create('lists/work', { id: 'work', name: 'Work', groupId: '', sort: 'manual' });
    const task = id => ({ id, title: 'synthetic-private-value', listId: 'work', priority: false,
      due: '', repeat: '', selectedDate: '', reminder: null, reminderDelivered: false, completedAt: null,
      steps: [], notes: '', anchorDay: null, successorId: null });
    const key = crypto.randomUUID();
    const first = await create('tasks/first', task('first'), key);
    await create('tasks/first', task('first'), key);
    const last = await create('tasks/last', task('last'));
    const patch = (version, status) => send('PATCH', 'tasks/first', { title: 'Edited' }, status, { 'If-Match': '"' + version + '"' });
    const edited = await patch(first.committedThrough, constants.HTTP_STATUS_OK);
    await patch(edited.committedThrough, constants.HTTP_STATUS_OK);
    await patch(first.committedThrough, constants.HTTP_STATUS_PRECONDITION_FAILED);
    const orderVersion = sql("SELECT version FROM order_scopes WHERE scope_id='work' AND section='open'");
    await send('POST', 'commands', { type: 'moveBefore', kind: 'task', id: 'last', beforeId: 'first',
      listId: 'work', section: 'open', expectedVersion: last.committedThrough, orderVersion }, constants.HTTP_STATUS_OK);
    const committed = 'youdo_mutations_committed_total';
    const duration = 'youdo_operation_duration_seconds_count';
    const attempts = 'youdo_operations_total';
    await expect.poll(() => {
      const text = metrics();
      const count = (name, operation, outcome) => sample(text, name,
        { operation, scope: 'personal', protocol: 'v2', ...(outcome ? { outcome } : {}) });
      return [
        ...['task_create', 'task_rename', 'task_reorder'].flatMap(action =>
          [count(committed, action), count(duration, action)]),
        count(attempts, 'task_create', 'replayed'), count(attempts, 'task_rename', 'noop'),
        count(attempts, 'task_rename', 'conflict'),
        sample(text, 'youdo_operation_items_total', { operation: 'task_reorder' }),
        sample(text, 'youdo_operation_phase_duration_seconds_count', { operation: 'task_reorder', phase: 'db.commit' }),
      ];
    }, { timeout: 20_000 }).toEqual([2, 2, 1, 1, 1, 1, 1, 1, 1, 2, 1]);
    expect(metrics()).not.toContain('synthetic-private-value');
    sql("UPDATE accounts SET admin=true WHERE subject='telemetry-admin'");
    await context.addCookies([{ name: '__Host-youdo-session', value: admin, url: origin, secure: true, httpOnly: true }]);

    // The first occurrence of a sparse action should have a latency estimate.
    const latency = fixture.panels.find(panel => panel.title === 'Task processing time · p95');
    const queries = latency.targets.map(target => ({
      ...target, expr: target.expr.replaceAll('$__rate_interval', '5m'), instant: true, range: false,
    }));
    await expect.poll(async () => {
      const { results } = await (await dsQuery(queries)).json();
      return queries.every(({ refId }) => results?.[refId]?.frames?.[0]?.data?.values?.[1]?.[0] > 0);
    }, { timeout: 20_000 }).toBe(true);
    await page.goto(dashboard);
    const performance = page.getByRole('region', { name: 'Operation performance' });
    await expect(performance.getByText('task_reorder', { exact: true }).first()).toBeVisible({ timeout: 15_000 });
    await page.screenshot({ path: testInfo.outputPath('activity.png') });
  } finally {
    sql("UPDATE sync_deployment SET mode='documents'");
  }
});

test('a telemetry outage leaves the app serving and fails dashboard authorization closed', async () => {
  test.setTimeout(100_000);
  const pg = (...args) => compose('exec', '-T', 'db', 'psql', '-Xq', '-U', 'youdo', '-d', 'youdo', ...args);
  pg('-c', "UPDATE accounts SET admin=true WHERE subject='telemetry-admin'");
  expect((await request(dashboardApi, { headers: cookie(admin) })).status).toBe(200);

  compose('stop', 'tempo');
  try {
    for (let i = 0; i < 6; i++) {
      const reply = await request('/api/workspace');
      expect(reply.status).toBe(401);
      expect(reply.headers.get('x-request-id')).toMatch(requestId);
    }
    await expect.poll(() => {
      const text = compose('exec', '-T', 'prometheus', 'wget', '-qO-', 'http://collector:8888/metrics');
      return text.split('\n').filter(line => !line.startsWith('#') && /send_failed_spans/.test(line))
        .map(line => [line.split('{')[0], Number(line.split(' ').at(-1))]);
    }, { timeout: 45_000, intervals: [1000, 2500] })
      .toContainEqual(['otelcol_exporter_send_failed_spans', expect.any(Number)]);
    await expect.poll(async () => {
      const reply = await dsQuery([{
        refId: 'A', datasource: prom, expr: 'sum(otelcol_exporter_send_failed_spans{job="youdo-collector"})',
        instant: true, range: false, format: 'table',
      }]);
      const payload = await reply.json();
      return payload.results?.A?.frames?.[0]?.data?.values?.[1]?.[0] ?? 0;
    }, { timeout: 15_000 }).toBeGreaterThan(0);
    expect((await request('/ready')).status).toBe(200);
  } finally {
    compose('start', 'tempo');
  }

  compose('stop', 'collector');
  try {
    expect((await request('/api/session')).status).toBe(200);
    expect((await request('/health')).headers.get('x-request-id')).toMatch(requestId);
  } finally {
    compose('start', 'collector');
  }

  compose('stop', 'db');
  try {
    expect((await request(dashboardApi, { headers: cookie(admin) })).status).toBe(503);
    expect((await request('/health')).status).toBe(200);
  } finally {
    compose('up', '-d', '--wait', 'db');
  }

  compose('stop', 'app');
  try {
    expect((await request(dashboardApi, { headers: cookie(admin) })).status).toBeGreaterThanOrEqual(500);
  } finally {
    compose('up', '-d', '--wait', 'app');
  }
});

test('telemetry devcontainer restarts the container metrics exporter', () => {
  const config = new URL('../../.devcontainer/telemetry/devcontainer.json', import.meta.url);
  const { runServices } = JSON.parse(readFileSync(config));

  expect(runServices).toContain('container-metrics');
});
