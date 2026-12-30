import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider, createMemoryRouter, useLocation } from 'react-router-dom';

import { App } from '../App';
import { login } from '../api/client';
import type { Credentials } from './gateway';
import { AuthProvider } from '../auth/AuthProvider';
import { initI18n } from '../i18n';

export async function strictI18n(): Promise<void> {
  await initI18n('en', true);
}

export async function strictI18nFor(language: string): Promise<void> {
  await initI18n(language, true);
}

export async function signIn(who: Credentials): Promise<void> {
  await login(who.email, who.password);
}

/** The menu of the signed-in console, opened. */
export async function openMenu(): Promise<HTMLElement> {
  await userEvent.click(await screen.findByRole('button', { name: 'Open the menu' }));
  return screen.findByRole('navigation', { name: 'Main navigation' });
}

/** The menu with the pages of every group in it. */
export async function openAllPages(): Promise<HTMLElement> {
  const menu = await openMenu();
  const toggle = within(menu).queryByRole('button', { name: 'View all pages' });
  if (toggle?.getAttribute('aria-expanded') === 'false') {
    await userEvent.click(toggle);
  }
  return menu;
}

function Where() {
  const location = useLocation();
  return <span data-testid="location">{`${location.pathname}${location.search}`}</span>;
}

/** The whole console at `path`, with its providers and a probe that shows where the router is. */
export function renderApp(path: string, extra?: ReactElement) {
  const element = (
    <AuthProvider>
      <App />
      <Where />
      {extra}
    </AuthProvider>
  );
  return render(<RouterProvider router={createMemoryRouter([{ path: '*', element }], { initialEntries: [path] })} />);
}
