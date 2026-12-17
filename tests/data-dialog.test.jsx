// @vitest-environment jsdom
import './dialog-environment.js';
import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { DataDialog } from '../src/panels';
import { emptyWorkspace } from '../src/tasks.js';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});
function setup(status = { kind: 'offline' }) {
  const session = { account: { id: '42' }, moveLegacy: true, onExpired: vi.fn(), signOut: vi.fn() };
  const sync = { status, resolve: vi.fn(), retry: vi.fn() };
  render(<DataDialog data={emptyWorkspace()} session={session} sync={sync} close={() => {}} />);
  return { sync, session };
}
const click = (name) => fireEvent.click(screen.getByRole('button', { name }));
test.each([
  [200, 'Workspace moved to your account.'],
  [403, 'The previous access key was rejected.'],
  [409, 'This workspace was already moved'],
  [503, 'The existing workspace could not be moved.'],
  [401, null],
])('legacy claim handles status %i', async (status, message) => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(null, { status })),
  );
  const { sync, session } = setup();
  const key = 'a'.repeat(64);
  fireEvent.change(screen.getByLabelText('Previous access key'), { target: { value: key } });
  click('Move workspace to this account');
  expect(fetch.mock.calls[0]).toEqual([
    '/api/workspace/claim',
    {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-YouDo-Account': '42' },
      body: JSON.stringify({ key }),
    },
  ]);
  expect(screen.getByLabelText('Previous access key').value).toBe('');
  if (message) await screen.findByText(message, { exact: false });
  else await vi.waitFor(() => expect(session.onExpired).toHaveBeenCalledOnce());
  expect(sync.retry).toHaveBeenCalledTimes(status === 200 ? 1 : 0);
});
test('settings export creates a JSON download and releases the object URL', () => {
  vi.useFakeTimers();
  const revoke = vi.fn(),
    create = vi.fn(() => 'blob:test');
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = create;
      static revokeObjectURL = revoke;
    },
  );
  const download = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function () {
    expect(this.download).toBe('youdo-workspace.json');
    expect(this.href).toBe('blob:test');
  });
  const { sync } = setup();
  click('Export workspace');
  click('Cancel export');
  expect(download).not.toHaveBeenCalled();
  click('Export workspace');
  click('Download backup');
  expect(download).toHaveBeenCalledOnce();
  expect(create.mock.calls[0][0].type).toBe('application/json');
  vi.advanceTimersByTime(1000);
  expect(revoke).toHaveBeenCalledWith('blob:test');
  click('Try saving again');
  expect(sync.retry).toHaveBeenCalledOnce();
});
test('settings expose explicit device conflict resolution', () => {
  const { sync } = setup({ kind: 'conflict' });
  click('Keep this device');
  expect(sync.resolve).toHaveBeenCalledWith('device');
});

test('manual sync is available even after a successful sync', () => {
  const { sync } = setup({ kind: 'synced' });
  click('Sync now');
  expect(sync.retry).toHaveBeenCalledOnce();
});

test('deletion retries failed requests and handles expired confirmation', async () => {
  vi.stubGlobal('fetch', vi.fn()
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockResolvedValueOnce(Response.json({ id: '../invalid', claim: 'invalid' }))
    .mockResolvedValueOnce(Response.json({ id: 'a'.repeat(43), claim: 'b'.repeat(43) }))
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockResolvedValueOnce(new Response(null, { status: 404 })));
  const session = { account: { id: '9', provider: 'microsoft' } };
  render(<DataDialog data={emptyWorkspace()} session={session} sync={{ status: { kind: 'synced' } }} />);
  click('Delete account');
  for (let i = 0; i < 2; i++) {
    click('Confirm identity and delete');
    await screen.findByText(/Could not start/);
  }
  click('Confirm identity and delete');
  await screen.findByText('Continue account deletion');
  click('Check deletion status');
  await screen.findByText(/Could not check/);
  click('Check deletion status');
  await screen.findByText(/Deletion request expired/);
  expect(screen.getByText('Delete account')).toBeTruthy();
});
