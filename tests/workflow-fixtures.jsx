import { guestStorage } from '../src/workspaceStorage.js';
import './dialog-environment.js';
import { afterEach, beforeEach, expect, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Root } from '../src/main';
import { createTask, emptyWorkspace } from '../src/tasks.js';
import { createRunner } from '../src/sync/runner.js';

vi.mock('../src/sync/runner.js', () => ({ createRunner: vi.fn() }));
const server = {};
let expire;
const guest = guestStorage();
const user = () => userEvent.setup();
const button = (name) => screen.getByRole('button', { name, exact: true });
const input = (name) => screen.getByLabelText(name, { exact: true });
const click = (name) => fireEvent.click(button(name));
const dialogButton = (title, name) => within(screen.getByRole('dialog', { name: title })).getByRole('button', { name });
const field = (name, value) => fireEvent.change(input(name), { target: { value } });
const data = () => guest.read().workspace;
const task = (id, fields = {}) => createTask({ id, title: id, ...fields });
const list = (id, name = id) => ({ id, name, groupId: '', sort: 'manual' });
async function start() {
  render(<Root />);
  await screen.findByRole('heading', { name: 'Today' });
}
beforeEach(() => {
  server.workspace = emptyWorkspace();
  createRunner.mockImplementation(async ({ onChange, onExpired }) => {
    expire = onExpired;
    function wake() {
      onChange({ data: server.workspace, ready: true, status: { kind: 'synced' } });
    }
    return {
      wake,
      enqueue: vi.fn(async (intent, before, after) => {
        expect(before).toEqual(server.workspace);
        server.workspace = after;
        wake();
        return intent;
      }),
    };
  });
  window.history.replaceState(null, '', '/');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => Response.json({ account: null, providers: [] })),
  );
});
afterEach(() => {
  cleanup();
  localStorage.clear();
  sessionStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

export { Root, server, expire, guest, user, button, input, click, dialogButton, field, data, task, list, start };
