// @vitest-environment jsdom
import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { SignInMethods } from '../src/SignInMethods';
import { AccountDeletion } from '../src/AccountDeletion';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test('Google can delete, connect, cancel and review a merge before committing', async () => {
  const session = { account: { id: '8', provider: 'google' }, providers: ['google','apple','microsoft'] };
  const refresh = vi.fn();
  const fetch = vi.fn();
  vi.stubGlobal('fetch', fetch);
  const click = async name => fireEvent.click(await screen.findByRole('button', { name }));
  const answer = data => fetch.mockResolvedValueOnce(Response.json(data));
  render(<><SignInMethods session={session} synced refresh={refresh} /><AccountDeletion session={session} /></>);
  await click('Delete account');
  await screen.findByText('Confirm identity and delete');
  fetch.mockResolvedValueOnce(new Response(null, { status: 409 }));
  await click('Manage sign-in methods');
  await screen.findByText(/Couldn’t verify/);
  answer({ methods: ['google','apple'], suggested: true });
  await click('Manage sign-in methods');
  answer({ id: 'bad' });
  await click('Remove Apple');
  await screen.findByText(/Couldn’t verify/);
  const id = 'w'.repeat(43);
  answer({ id });
  await click('Remove Apple');
  await click('Cancel change');
  answer({ id });
  await click('Connect Microsoft');
  expect((await screen.findByRole('link')).getAttribute('href')).toBe('/auth/link/' + id);
  const workspace = { lists: 1, tasks: 2, shares: 1 };
  answer({ version: 'snapshot', methods: ['google','apple'], target: 'microsoft', workspaces: [workspace, workspace] });
  await click('Review change');
  expect(refresh).not.toHaveBeenCalled();
  answer({});
  await click('Merge accounts');
  await screen.findByText('Sign-in methods updated.');
  expect(JSON.parse(fetch.mock.lastCall[1].body)).toEqual({ id, version: 'snapshot' });
  expect(refresh).toHaveBeenCalledOnce();
});
