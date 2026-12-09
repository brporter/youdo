// @vitest-environment jsdom
import { expect, test, vi } from 'vitest';
import { screen } from '@testing-library/react';
import * as ReactDOM from 'react-dom/client';

test('the browser entry mounts the application on the root element', async () => {
  document.body.innerHTML = '<div id="root"></div>';
  const mount = vi.spyOn(ReactDOM.default, 'createRoot');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => Response.json({ account: null, providers: [] })),
  );
  try {
    await import('../src/entry');
    expect(await screen.findByRole('heading', { name: 'Today' })).toBeTruthy();
  } finally {
    mount.mock.results[0]?.value.unmount();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
