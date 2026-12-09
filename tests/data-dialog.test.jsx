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
  expect(download).toHaveBeenCalledOnce();
  expect(create.mock.calls[0][0].type).toBe('application/json');
  vi.advanceTimersByTime(1000);
  expect(revoke).toHaveBeenCalledWith('blob:test');
  click('Try saving again');
  expect(sync.retry).toHaveBeenCalledOnce();
});
test('settings expose explicit device conflict resolution and signout failure', async () => {
  const { sync, session } = setup({ kind: 'conflict' });
  click('Keep this device');
  expect(sync.resolve).toHaveBeenCalledWith('device');
  session.signOut.mockRejectedValue(new Error());
  click('Sign out');
  expect(await screen.findByRole('alert')).toHaveProperty('textContent', 'Could not sign out. Try again.');
});
