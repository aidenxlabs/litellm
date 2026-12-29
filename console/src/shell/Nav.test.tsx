import { cleanup, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../api/client';
import { runtime } from '../api/request';
import { openAllPages, openMenu, renderApp, strictI18n } from '../test/harness';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

const live = runtime.fetch;

beforeEach(async () => {
  await strictI18n();
  window.localStorage.clear();
  const caller: Me = {
    caller: 'session',
    user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA9',
    grants: [{ role: 'platform_admin', scope: { type: 'platform' } }],
    orgs: [ORG],
    teams: [TEAM],
    navigation: { nav_visibility: [], page_access: [] },
    permissions: [
      'spend:read',
      'analytics:read',
      'organizations:read',
      'teams:read',
      'users:read',
      'keys:read',
      'keys:write',
      'budgets:read',
      'policies:read',
      'agents:read',
      'models:read',
      'ui_settings:read',
    ],
  };
  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    if (url.pathname === '/admin/v1/me') return json(caller);
    if (url.pathname === '/ui/v1/config') {
      return json({
        brand: { theme: null, banner: null, logo_url: null, favicon_url: null },
        features: {},
        login: { local: true },
        bootstrap: { initialized: true },
        public_catalog: false,
        data_plane_base_url: 'http://gateway.test',
        default_language: 'en',
      });
    }
    return json({ items: [], next_cursor: null });
  };
});

afterEach(() => {
  runtime.fetch = live;
  cleanup();
});

describe('Nav sidebar default and category hierarchy', () => {
  it('opens in View all pages mode by default and toggles to grouped view when clicked', async () => {
    renderApp('/teams');
    const nav = await openMenu();

    const toggle = within(nav).getByRole('button', { name: 'View all pages' });
    expect(toggle).toHaveAttribute('aria-expanded', 'true');

    // Every permitted category lists its pages immediately without hovering or clicking a group.
    const accessList = within(nav).getByRole('list', { name: 'Access' });
    expect(within(accessList).getByRole('link', { name: 'Teams' })).toHaveAttribute('aria-current', 'page');
    expect(within(accessList).getByRole('link', { name: 'Users' })).toBeVisible();
    expect(within(accessList).getByRole('link', { name: 'Organizations' })).toBeVisible();
    expect(within(within(nav).getByRole('list', { name: 'Overview' })).getByRole('link', { name: 'Usage' })).toBeVisible();
    expect(within(nav).queryByRole('list', { name: 'All groups' })).toBeNull();

    // openAllPages keeps all pages open instead of collapsing them.
    await userEvent.click(within(nav).getByRole('button', { name: 'Close the menu' }));
    const reopened = await openAllPages();
    expect(within(reopened).getByRole('button', { name: 'View all pages' })).toHaveAttribute('aria-expanded', 'true');
    expect(within(reopened).getByRole('list', { name: 'Access' })).toBeVisible();

    // Clicking View all pages collapses back to the Favourites / All groups view.
    await userEvent.click(within(reopened).getByRole('button', { name: 'View all pages' }));
    expect(within(reopened).getByRole('button', { name: 'View all pages' })).toHaveAttribute('aria-expanded', 'false');
    expect(within(reopened).getByRole('list', { name: 'All groups' })).toBeVisible();
  });

  it('styles major category headings larger and bolder than child page links', () => {
    const css = readFileSync(resolve(import.meta.dirname, '../styles.css'), 'utf8');
    const style = document.createElement('style');
    style.textContent = css;
    document.head.appendChild(style);
    try {
      renderApp('/teams');
      const host = document.createElement('nav');
      host.className = 'menu';
      host.innerHTML = `
        <div class="menu-rows">
          <div>
            <p id="menu-access" class="menu-title">Access</p>
            <ul aria-labelledby="menu-access">
              <li><a href="/teams" data-row="">Teams</a></li>
              <li><a href="/users" data-row="" aria-current="page">Users</a></li>
            </ul>
          </div>
          <ul>
            <li><button type="button" data-row="group-access">Access</button></li>
          </ul>
        </div>
      `;
      document.body.appendChild(host);
      const titleStyle = getComputedStyle(host.querySelector('.menu-title') as HTMLElement);
      const pageStyle = getComputedStyle(host.querySelector('a[href="/teams"]') as HTMLElement);
      const activeStyle = getComputedStyle(host.querySelector('a[aria-current="page"]') as HTMLElement);
      const groupBtnStyle = getComputedStyle(host.querySelector('button[data-row="group-access"]') as HTMLElement);
      expect(titleStyle.fontSize).toBe('16px');
      expect(titleStyle.fontWeight).toBe('700');
      expect(pageStyle.fontWeight).toBe('400');
      expect(activeStyle.fontWeight).toBe('600');
      expect(groupBtnStyle.fontSize).toBe('16px');
      expect(groupBtnStyle.fontWeight).toBe('600');
      host.remove();
    } finally {
      style.remove();
    }
  });
});
