import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { issuePlaygroundKey } from '../api/client';
import type { Me, Navigation } from '../api/client';
import { ApiError } from '../api/errors';
import { ifMatchOf } from '../api/etag';
import { dataPlaneRequest, request, runtime } from '../api/request';
import { safeReturnTo } from '../auth/session';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { DataTable } from '../components/DataTable';
import { RowMenu } from '../components/RowMenu';
import { SidePanel } from '../components/SidePanel';
import { Text } from '../components/Text';
import { initI18n } from '../i18n';
import { applyBrand } from '../pages/custom/uiConfig';
import type { FullUiConfig } from '../pages/custom/uiConfig';
import { Failure } from '../pages/kit/Failure';
import { accountPages, navGroups, pages, unlistedPages } from '../routes';
import { legacyPageRedirect } from '../routes/legacy';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { openAllPages, openMenu, renderApp, signIn, strictI18n } from '../test/harness';
import { createKey } from '../test/pages';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
  window.localStorage.clear();
});

const shellShown = () => screen.findByRole('button', { name: 'Open the menu' });

/** What the button of the account shows, opened. */
async function openAccount(): Promise<HTMLElement> {
  await userEvent.click(await screen.findByRole('button', { name: /^Account: / }));
  return screen.getByRole('group', { name: 'Account' });
}

/** The words of the rows of `list`, without what stands beside them. */
const rowsOf = (list: HTMLElement) => [...list.children].map((item) => item.querySelector('[data-row]')?.textContent);

/** The groups the seeded member has a page in, besides the one that is open. */
const MEMBER_GROUPS = ['My workspace', 'Overview', 'Monitoring', 'Models', 'Access', 'Agents and tools', 'Settings'];

/** The name of the search in the bar. */
const SEARCH = 'Search pages, settings, teams and keys';

function headersOf(init: RequestInit | undefined): Headers {
  return new Headers(init?.headers);
}

/** Wraps the live fetch so a test can read what the API layer put on each request. */
function spyOnFetch() {
  const calls: { url: string; init: RequestInit | undefined }[] = [];
  const live = runtime.fetch;
  runtime.fetch = (input, init) => {
    calls.push({ url: String(input), init });
    return live(input, init);
  };
  return calls;
}

/** Makes `GET /ui/v1/config` answer what the live gateway answers with `patch` laid over it: the
 * gateway under test stores no branding. */
function withUiConfig(patch: Partial<Pick<FullUiConfig, 'brand'>>) {
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const resp = await live(input, init);
    if (String(input).endsWith('/ui/v1/config') && resp.ok) {
      const config = (await resp.json()) as FullUiConfig;
      return new Response(JSON.stringify({ ...config, ...patch }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    return resp;
  };
}

/** Makes `GET /admin/v1/me` answer the live caller with `navigation` in place of its own lists: the
 * gateway under test stores none; which lists bind which caller is the server's rule, covered by `http_identity::admin_settings`. */
function withNavigation(navigation: Navigation | null) {
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const resp = await live(input, init);
    if (String(input).endsWith('/admin/v1/me') && resp.ok) {
      const me = (await resp.json()) as Me;
      return new Response(JSON.stringify({ ...me, navigation }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    return resp;
  };
}

describe('shell', () => {
  it('nav_hides_items_without_permission_but_the_server_still_returns_403', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    await openMenu();
    expect(screen.queryByRole('link', { name: 'Home' })).toBeNull();
    await userEvent.click(screen.getByRole('button', { name: 'View all pages' }));
    expect(screen.queryByRole('link', { name: 'Home' })).toBeNull();
    const refused = await request('GET', '/admin/v1/job-runs').catch((error: unknown) => error);
    expect(refused).toBeInstanceOf(ApiError);
    expect((refused as ApiError).status).toBe(403);
  });

  it('brand_logo_and_banner_from_the_ui_config_render_as_an_image_url_and_as_text', async () => {
    const gateway = connectGateway();
    const hostile = '<img src=x onerror=alert(1)>';
    withUiConfig({ brand: { theme: 'dark', banner: hostile, logo_url: '/ui/v1/logo', favicon_url: null } });
    await signIn(gateway.member);
    renderApp('/change-password');
    const logo = await screen.findByRole('img', { name: 'Logo' });
    expect(logo).toHaveAttribute('src', '/ui/v1/logo');
    const banner = await screen.findByRole('note');
    expect(banner).toHaveTextContent(hostile);
    expect(banner.querySelector('img')).toBeNull();
  });

  it('brand_theme_and_favicon_apply_to_the_document_and_clear_when_unset', () => {
    const root = document.documentElement;
    const icon = () => document.head.querySelector('link[rel="icon"]');
    applyBrand({ theme: 'dark', banner: null, logo_url: null, favicon_url: '/ui/v1/favicon' });
    expect(root.dataset['theme']).toBe('dark');
    expect(root.style.colorScheme).toBe('dark');
    expect(icon()).toHaveAttribute('href', '/ui/v1/favicon');
    applyBrand({ theme: 'light', banner: null, logo_url: null, favicon_url: null });
    expect(root.dataset['theme']).toBe('light');
    expect(root.style.colorScheme).toBe('light');
    expect(icon()).toBeNull();
    applyBrand({ theme: null, banner: null, logo_url: null, favicon_url: null });
    expect(root.dataset['theme']).toBeUndefined();
    expect(root.style.colorScheme).toBe('');
  });

  it('nav_visibility_lists_only_the_named_pages_to_a_caller_without_ui_settings_write', async () => {
    const gateway = connectGateway();
    withNavigation({ nav_visibility: ['change-password'], page_access: [] });
    await signIn(gateway.member);
    renderApp('/change-password');
    const account = await openAccount();
    expect(within(account).getAllByRole('link').map((link) => link.textContent)).toEqual(['Change password']);
    const nav = await openMenu();
    expect(within(nav).queryAllByRole('list')).toEqual([]);
    expect(within(nav).queryByRole('button', { name: 'View all pages' })).toBeNull();
    expect(screen.queryByRole('link', { name: 'API reference' })).toBeNull();
  });

  it('nav_lists_the_personal_and_the_management_pages_in_two_groups', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/chat/usage');
    const nav = await openMenu();
    expect(within(nav).getByRole('button', { name: 'View all pages' })).toHaveAttribute('aria-expanded', 'true');
    const linksOf = (name: string) =>
      within(within(nav).getByRole('list', { name }))
        .getAllByRole('link')
        .map((link) => link.textContent);
    await waitFor(() =>
      expect(linksOf('My workspace')).toEqual([
        'Chat',
        'My API keys',
        'My usage',
        'My models',
        'My integrations',
        'My logs',
        'My credentials',
        'Connect',
      ]),
    );
    // The member holds something in each of these groups, and a group without a page is not there.
    const titles = within(nav)
      .getAllByRole('list')
      .map((list) => document.getElementById(list.getAttribute('aria-labelledby') ?? '')?.textContent);
    expect(titles).toEqual(MEMBER_GROUPS);
    // The sign-in page, the pages that open without a session and the flagged ones are not listed.
    const listed = within(nav)
      .getAllByRole('link')
      .map((link) => link.textContent);
    expect(listed).toContain('API reference');
    for (const name of ['Sign in', 'Onboarding', 'MCP authorization', 'Model hub table', 'Moyai', 'Telemetry']) {
      expect(listed).not.toContain(name);
    }
    // Only the page that is open is marked, not the one whose path it continues.
    expect(
      within(nav)
        .getAllByRole('link')
        .filter((link) => link.getAttribute('aria-current') === 'page')
        .map((link) => link.textContent),
    ).toEqual(['My usage']);
  });

  it('nav_groups_hold_every_listed_page_exactly_once', () => {
    const placed = [...navGroups.flatMap((group) => Object.keys(group.pages)), ...accountPages, ...unlistedPages];
    expect(placed.sort()).toEqual(pages.map((page) => page.id).sort());
  });

  it('nav_pages_have_a_drawing_each_before_their_name', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const drawingOf = (link: HTMLElement) => (link.firstChild as Element | null)?.querySelector?.('path')?.getAttribute('d');
    const column = await screen.findByRole('navigation', { name: 'Access' });
    const beside = within(column).getAllByRole('link').map(drawingOf);
    const nav = await openAllPages();
    // The column beside the page draws its pages as the menu does.
    expect(within(within(nav).getByRole('list', { name: 'Access' })).getAllByRole('link').map(drawingOf)).toEqual(beside);
    for (const list of within(nav).getAllByRole('list')) {
      const drawings = within(list).getAllByRole('link').map(drawingOf);
      expect(drawings).not.toContain(undefined);
      // No two pages of a group look the same.
      expect(new Set(drawings).size).toBe(drawings.length);
    }
    const budgets = drawingOf(within(nav).getByRole('link', { name: 'Budgets' }));
    await userEvent.keyboard('{Escape}');
    await userEvent.type(screen.getByRole('combobox', { name: SEARCH }), 'budgets');
    expect(drawingOf(screen.getByRole('option', { name: /^Budgets/ }))).toBe(budgets);
  });

  it('nav_shows_every_group_and_scrolls_to_the_open_page', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    // The list is 300 high and starts at 100; a page is below what it shows.
    const rect = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function (this: Element) {
      if (this.matches('.menu-rows')) return DOMRect.fromRect({ y: 100, height: 300 });
      if (this.matches('.menu-rows [data-row]')) return DOMRect.fromRect({ y: 700, height: 34 });
      return rect.call(this);
    };
    try {
      renderApp('/admin-panel');
      const nav = await openMenu();
      const list = nav.querySelector('.menu-rows') as HTMLElement;
      await waitFor(() => expect(list.scrollTop).toBeGreaterThanOrEqual(700 + 34 - 400));
      expect(list.scrollTop).toBeLessThanOrEqual(600);
      await userEvent.click(within(nav).getByRole('button', { name: 'View all pages' }));
      const titles = ['My workspace', 'Overview', 'Monitoring', 'Models', 'Access', 'Protection', 'Agents and tools', 'Settings'];
      for (const name of titles) expect(within(nav).getByRole('button', { name })).toBeVisible();
      expect([...nav.querySelectorAll('[data-current]')].map((row) => row.textContent)).toEqual(['Settings']);
      await waitFor(() => expect(list.scrollTop).toBeGreaterThanOrEqual(700 + 34 - 400));
      expect(list.scrollTop).toBeLessThanOrEqual(600);
      // What the reader scrolled to stays, whatever they look at.
      list.scrollTop = 7;
      await userEvent.hover(within(nav).getByRole('button', { name: 'Settings' }));
      expect(within(nav).getByRole('link', { name: 'Admin panel' })).toHaveAttribute('aria-current', 'page');
      expect(list.scrollTop).toBe(7);
    } finally {
      Element.prototype.getBoundingClientRect = rect;
    }
  });

  it('page_title_follows_the_name_of_its_group', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    for (const [path, name, group] of [
      ['/teams', 'Teams', 'Access'],
      ['/chat', 'Chat', 'My workspace'],
      ['/playground', 'Playground', 'Models'],
      ['/change-password', 'Change password', undefined],
    ] as const) {
      renderApp(path);
      // The title is the page's name alone; the group stands before it.
      const title = await screen.findByRole('heading', { level: 1, name });
      expect(title.previousElementSibling?.textContent, path).toBe(group);
      // It is a line of its own above the title, no step of a path before it.
      expect(title.parentElement?.querySelector('p svg'), path).toBeNull();
      expect(screen.queryByRole('navigation', { name: group ?? /./ }) === null, path).toBe(group === undefined);
      cleanup();
    }
  });

  it('the_group_column_lists_the_pages_of_the_open_page', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const column = await screen.findByRole('navigation', { name: 'Access' });
    const named = () => within(column).getAllByRole('link').map((link) => link.textContent);
    expect(named()).toEqual(['API keys', 'Teams', 'Users', 'Organizations', 'Projects', 'Access groups', 'Budgets', 'Tags']);
    expect(within(column).getByRole('link', { current: 'page' })).toHaveTextContent('Teams');
    // It comes before the page, and goes along with it.
    expect(column.compareDocumentPosition(screen.getByRole('main'))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    await userEvent.click(within(column).getByRole('link', { name: 'Budgets' }));
    await screen.findByRole('heading', { level: 1, name: 'Budgets' });
    expect(within(column).getByRole('link', { current: 'page' })).toHaveTextContent('Budgets');

    // Only what the caller may open is in it.
    cleanup();
    await signIn(gateway.member);
    renderApp('/api-keys');
    const own = await screen.findByRole('navigation', { name: 'Access' });
    expect(within(own).queryByRole('link', { name: 'Organizations' })).toBeNull();

    // A page of no group has none.
    cleanup();
    renderApp('/change-password');
    await screen.findByRole('heading', { level: 1, name: 'Change password' });
    expect(screen.queryAllByRole('navigation')).toEqual([]);
  });

  it('nav_search_lists_matching_pages_of_the_caller_only', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const search = await screen.findByRole('combobox', { name: SEARCH });
    const user = userEvent.setup();
    const found = () =>
      within(screen.getByRole('group', { name: 'Pages' }))
        .getAllByRole('option')
        .map((option) => option.textContent);
    expect(screen.queryByRole('listbox')).toBeNull();
    await user.type(search, 'KEY');
    expect(found()).toEqual(['My API keysMy workspace', 'API keysAccess']);
    await user.clear(search);
    await user.type(search, 'zzz');
    expect(await screen.findByText('Nothing matches')).toBeInTheDocument();
    // Escape empties the field and closes the list.
    await user.keyboard('{Escape}');
    expect(search).toHaveValue('');
    expect(screen.queryByText('Nothing matches')).toBeNull();
    // The arrow keys choose and Enter opens; the list does not stay.
    await user.type(search, 'key');
    await user.keyboard('{ArrowDown}');
    expect(search).toHaveAttribute('aria-activedescendant', screen.getByRole('option', { name: /^API keys/ }).id);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/api-keys$/));
    expect(search).toHaveValue('');
    expect(screen.queryByRole('listbox')).toBeNull();
    await user.type(search, 'budgets');
    await user.click(screen.getByRole('option', { name: /^Budgets/ }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/budgets$/));
    cleanup();
    // A caller without the permission finds nothing the navigation would not list.
    const other = connectGateway();
    await signIn(other.bare);
    renderApp('/change-password');
    await user.type(await screen.findByRole('combobox', { name: SEARCH }), 'admin');
    expect(await screen.findByText('Nothing matches')).toBeInTheDocument();
  });

  /** A team and a key of the seeded organization, whose names begin with a word nothing else has. */
  async function findable({ org_id, team_id, user_id }: ReturnType<typeof connectGateway>['org_admin']) {
    const word = `w${crypto.randomUUID().slice(0, 8)}`;
    const { data: team } = await request<{ id: string }>('POST', '/admin/v1/teams', { body: { org_id, name: `${word}-team` } });
    return { word, team: team.id, key: await createKey(team_id, `${word}-key`, user_id) };
  }

  /** What the search asked the gateway for among `calls`. */
  const askedIn = (calls: readonly { url: string }[]) =>
    calls.map(({ url }) => new URL(url)).filter(({ searchParams }) => searchParams.has('q')).map(({ pathname, search }) => pathname + search);

  it('search_finds_settings_teams_and_keys', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const { word, team, key } = await findable(gateway.org_admin);
    renderApp('/change-password');
    const search = await screen.findByRole('combobox', { name: SEARCH });
    const user = userEvent.setup();
    const optionsOf = async (name: string) => within(await screen.findByRole('group', { name })).getAllByRole('option');

    await user.type(search, 'retention');
    const [setting, ...others] = await optionsOf('Settings');
    expect(others).toEqual([]);
    expect(setting).toHaveTextContent('Request logging and retentionAdmin panel');
    await user.click(setting as HTMLElement);
    await waitFor(() =>
      expect(screen.getByTestId('location')).toHaveTextContent(/^\/admin-panel\?section=body_mode_retention_redaction$/),
    );

    await user.type(search, word);
    const [found, ...more] = await optionsOf('Teams');
    expect(more).toEqual([]);
    expect(found).toHaveTextContent(`${word}-team`);
    expect(screen.queryByRole('group', { name: 'Pages' })).toBeNull();
    await user.click(found as HTMLElement);
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(`/teams?open=${team}`));
    await screen.findByRole('heading', { level: 2, name: `Details: ${word}-team` });

    // A key is found by less than its whole name; how is said beside the heading.
    await user.type(search, word);
    const keys = await screen.findByRole('group', { name: 'API keys' });
    expect(keys).toHaveTextContent('By the start of the name or of the key');
    expect(within(keys).getByRole('option')).toHaveTextContent(new RegExp(`^${word}-keysk-.{8}…$`));
    await user.keyboard('{ArrowUp}{Enter}');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(`/api-keys?open=${key}`));
    expect(search).toHaveValue('');
  });

  it('search_finds_no_section_the_gateway_refuses_the_caller', async () => {
    const gateway = connectGateway();
    for (const [who, found] of [['admin', 1], ['org_admin', 0]] as const) {
      await signIn(gateway[who]);
      const { unmount } = renderApp('/change-password');
      await userEvent.type(await screen.findByRole('combobox', { name: SEARCH }), 'default routing');
      await waitFor(() => expect(screen.queryByText('Loading')).toBeNull());
      expect(screen.queryAllByRole('option', { name: /^Default routing settings/ }), who).toHaveLength(found);
      unmount();
    }
  });

  it('search_asks_only_for_what_may_be_read', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    const user = userEvent.setup();
    const search = await screen.findByRole('combobox', { name: SEARCH });
    const calls = spyOnFetch();
    // It waits for the reader to stop, and asks for a few.
    await user.type(search, 'memb');
    await waitFor(() => expect(askedIn(calls)).toEqual(['/admin/v1/keys?q=memb&limit=5']));
    await waitFor(() => expect(screen.queryByText('Loading')).toBeNull());
    expect(screen.queryByRole('group', { name: 'Teams' })).toBeNull();
    // One character is too little to ask for.
    await user.clear(search);
    await user.type(search, 'm');
    await new Promise((later) => setTimeout(later, 400));
    expect(askedIn(calls)).toHaveLength(1);

    cleanup();
    await signIn(gateway.bare);
    renderApp('/change-password');
    await user.type(await screen.findByRole('combobox', { name: SEARCH }), 'memb');
    await new Promise((later) => setTimeout(later, 400));
    expect(askedIn(calls)).toHaveLength(1);
  });

  it('search_shows_the_rest_when_a_part_fails', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const { word } = await findable(gateway.org_admin);
    const live = runtime.fetch;
    runtime.fetch = (input, init) =>
      String(input).includes('/admin/v1/teams?')
        ? Promise.resolve(Response.json({ error: { code: 'internal', message: 'broken' } }, { status: 500 }))
        : live(input, init);
    renderApp('/change-password');
    await userEvent.type(await screen.findByRole('combobox', { name: SEARCH }), word);
    expect(within(await screen.findByRole('group', { name: 'API keys' })).getByRole('option')).toHaveTextContent(`${word}-key`);
    expect(await screen.findByText('Teams could not be searched')).toBeInTheDocument();
    expect(screen.queryByText('Nothing matches')).toBeNull();
  });

  it('search_keeps_the_entry_the_reader_is_at', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const { word } = await findable(gateway.org_admin);
    const live = runtime.fetch;
    let answer = () => {};
    const asked = new Promise<void>((resolve) => (answer = resolve));
    runtime.fetch = (input, init) =>
      String(input).includes('/admin/v1/teams?') ? asked.then(() => live(input, init)) : live(input, init);
    renderApp('/change-password');
    const search = await screen.findByRole('combobox', { name: SEARCH });
    await userEvent.type(search, word);
    const key = await screen.findByRole('option', { name: new RegExp(`^${word}-key`) });
    await userEvent.keyboard('{ArrowDown}');
    expect(key).toHaveAttribute('aria-selected', 'true');
    // The key that ends what an input method composes opens nothing.
    for (const composing of [{ isComposing: true }, { keyCode: 229 }]) fireEvent.keyDown(search, { key: 'Enter', ...composing });
    expect(search).toHaveValue(word);
    // The teams come late, and stand before the keys.
    answer();
    const team = await screen.findByRole('option', { name: new RegExp(`^${word}-team`) });
    expect(team).toHaveAttribute('aria-selected', 'false');
    expect(search).toHaveAttribute('aria-activedescendant', screen.getByRole('option', { selected: true }).id);
    expect(screen.getByRole('option', { selected: true })).toHaveTextContent(`${word}-key`);
  });

  it('search_sends_the_start_of_a_pasted_key_only', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/change-password');
    const search = await screen.findByRole('combobox', { name: SEARCH });
    const calls = spyOnFetch();
    const rest = 'x'.repeat(32);
    await userEvent.click(search);
    await userEvent.paste(`sk-1a2b3c4d-${rest}`);
    expect(search).toHaveValue('sk-1a2b3c4d');
    await waitFor(() => expect(askedIn(calls)).toContain('/admin/v1/keys?q=1a2b3c4d&limit=5'));
    await screen.findByText('Nothing matches');
    expect(calls.map(({ url }) => url).join()).not.toContain('xxx');
    // What begins like a key and has nothing of one yet asks for no key.
    await userEvent.clear(search);
    await userEvent.type(search, 'sk-');
    await waitFor(() => expect(askedIn(calls)).toContain('/admin/v1/teams?q=sk-&limit=5'));
    expect(askedIn(calls).filter((url) => url.startsWith('/admin/v1/keys'))).toHaveLength(1);
  });

  it('slash_opens_the_search_but_not_while_typing', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/change-password');
    const search = await screen.findByRole('combobox', { name: SEARCH });
    expect(screen.getByRole('search')).toHaveTextContent('/');
    await userEvent.keyboard('/');
    expect(search).toHaveFocus();
    expect(search).toHaveValue('');
    // There, and in any other field, it is a character like the others.
    await userEvent.keyboard('/');
    expect(search).toHaveValue('/');
    const [password] = screen.getAllByLabelText(/password/i, { selector: 'input' });
    await userEvent.type(password as HTMLElement, 'a/b');
    expect(password).toHaveValue('a/b');
    expect(password).toHaveFocus();
    // The menu is over the bar: nothing leaves it.
    const menu = await openMenu();
    await userEvent.keyboard('/');
    expect(menu.closest('[role="dialog"]') ?? menu).toContainElement(document.activeElement as HTMLElement);
  });

  it('account_area_shows_the_role_and_user_id_and_signs_out', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    const account = await openAccount();
    expect(account).toHaveTextContent('Member');
    expect(account).toHaveTextContent(gateway.member.user_id);
    cleanup();
    // The master key is nobody's: the role alone is shown.
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const resp = await live(input, init);
      if (!String(input).endsWith('/admin/v1/me') || !resp.ok) return resp;
      const me = (await resp.json()) as Me;
      const grants: Me['grants'] = [{ role: 'platform_admin', scope: { type: 'platform' } }];
      return new Response(JSON.stringify({ ...me, caller: 'master_key', user_id: null, grants }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    };
    renderApp('/change-password');
    const nobody = await openAccount();
    expect(nobody).toHaveTextContent('Platform admin');
    expect(nobody).not.toHaveTextContent(gateway.member.user_id);
    await userEvent.setup().click(within(nobody).getByRole('button', { name: 'Sign out' }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('the_account_menu_names_the_role_and_signs_out', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const button = await screen.findByRole('button', { name: 'Account: Platform admin' });
    expect(button).toHaveTextContent(/^P$/);
    expect(button).toHaveAttribute('aria-expanded', 'false');
    const user = userEvent.setup();
    const account = () => screen.queryByRole('group', { name: 'Account' });
    await user.click(button);
    expect(button).toHaveAttribute('aria-expanded', 'true');
    expect(account()).toHaveTextContent('Platform admin');
    await user.keyboard('{Escape}');
    expect(account()).toBeNull();
    expect(button).toHaveFocus();
    // What is pressed elsewhere closes it, and so does a page that is opened from it.
    await user.click(button);
    await user.click(screen.getByRole('main'));
    expect(account()).toBeNull();
    await user.click(button);
    await user.click(screen.getByRole('link', { name: 'Change password' }));
    await screen.findByRole('heading', { level: 1, name: 'Change password' });
    expect(account()).toBeNull();
    await user.click(button);
    await user.click(screen.getByRole('button', { name: 'Sign out' }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('the_menu_keeps_the_focus_and_gives_it_back', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const opener = await shellShown();
    const user = userEvent.setup();
    await user.click(opener);
    const menu = screen.getByRole('dialog', { name: 'Menu' });
    const close = within(menu).getByRole('button', { name: 'Close the menu' });
    expect(close).toHaveFocus();
    // Neither end of it leads out.
    await user.tab({ shift: true });
    expect(within(menu).getByRole('link', { name: 'Create API key' })).toHaveFocus();
    await user.tab();
    expect(close).toHaveFocus();
    // Escape closes the pages of a group, then the menu.
    await user.click(within(menu).getByRole('button', { name: 'View all pages' }));
    const access = within(menu).getByRole('button', { name: 'Access' });
    const pagesOf = () => within(menu).queryByRole('list', { name: 'Access' });
    expect(access).toHaveAttribute('aria-expanded', 'false');
    act(() => access.focus());
    expect(access).toHaveAttribute('aria-expanded', 'true');
    act(() => within(pagesOf() as HTMLElement).getByRole('link', { name: 'Budgets' }).focus());
    await user.keyboard('{Escape}');
    expect(pagesOf()).toBeNull();
    expect(access).toHaveFocus();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(opener).toHaveFocus();
    // So do the ground beside it and a page that is opened from it.
    await user.click(opener);
    await user.click(document.querySelector('.menu > .scrim') as HTMLElement);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(opener).toHaveFocus();
    await user.click(opener);
    await user.click(screen.getByRole('link', { name: 'Usage' }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/usage$/));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('arrows_move_through_the_menu', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const nav = await openMenu();
    const user = userEvent.setup();
    await user.click(within(nav).getByRole('button', { name: 'View all pages' }));
    within(nav).getByRole('button', { name: 'Close the menu' }).focus();
    const at = () => document.activeElement?.textContent;
    const press = async (keys: string) => {
      await user.keyboard(keys);
      return at();
    };
    expect(await press('{ArrowDown}')).toBe('Home');
    expect(await press('{ArrowUp}')).toBe('Home');
    expect(await press('{ArrowDown}')).toBe('My workspace');
    expect(await press('{ArrowDown}')).toBe('Recently visited');
    expect(await press('{ArrowUp}')).toBe('My workspace');
    expect(await press('{ArrowRight}')).toBe('Chat');
    expect(await press('{ArrowDown}')).toBe('My API keys');
    expect(await press('{ArrowRight}')).toBe('My API keys');
    expect(await press('{ArrowLeft}')).toBe('My workspace');
    // A group whose pages were closed opens them again.
    await user.keyboard('{Escape}');
    expect(within(nav).queryByRole('list', { name: 'My workspace' })).toBeNull();
    expect(await press('{ArrowRight}')).toBe('Chat');
    await user.keyboard('{ArrowLeft}{ArrowDown}');
    // A row without pages of its own closes those of the last one.
    expect(await press('{ArrowDown}')).toBe('API keys');
    expect(within(nav).queryByRole('list', { name: 'Recently visited' })).toBeNull();
    // The pointer does what the focus does.
    await user.hover(within(nav).getByRole('button', { name: 'Protection' }));
    expect(within(nav).getByRole('list', { name: 'Protection' })).toBeInTheDocument();
    await user.hover(within(nav).getByRole('link', { name: 'Usage' }));
    expect(within(nav).queryByRole('list', { name: 'Protection' })).toBeNull();
  });

  it('a_favourite_is_kept_for_its_reader', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const user = userEvent.setup();
    const listOf = (name: string) => rowsOf(screen.getByRole('list', { name }));
    await openMenu();
    await user.click(screen.getByRole('button', { name: 'View all pages' }));
    expect(listOf('Favourites')).toEqual(['API keys', 'Usage', 'Models', 'Monitoring']);
    expect(listOf('All groups')).toEqual(['Overview', 'Access', 'Protection', 'Agents and tools', 'Settings']);
    const star = (name: string) => screen.getByRole('button', { name: `Favourite: ${name}` });
    expect(star('Models')).toHaveAttribute('aria-pressed', 'true');
    expect(star('Access')).toHaveAttribute('aria-pressed', 'false');
    // The star that was pressed keeps the focus where its group goes.
    await user.click(star('Access'));
    expect(star('Access')).toHaveFocus();
    expect(star('Access')).toHaveAttribute('aria-pressed', 'true');
    await user.click(star('Models'));
    expect(listOf('Favourites')).toEqual(['API keys', 'Usage', 'Monitoring', 'Access']);
    expect(listOf('All groups')).toEqual(['Overview', 'Models', 'Protection', 'Agents and tools', 'Settings']);
    // A page has a star where its group lists it.
    await user.hover(within(screen.getByRole('list', { name: 'Favourites' })).getByRole('button', { name: 'Access' }));
    await user.click(star('Budgets'));
    await user.keyboard('{Escape}{Escape}');
    cleanup();

    renderApp('/teams');
    await openMenu();
    await user.click(screen.getByRole('button', { name: 'View all pages' }));
    expect(listOf('Favourites')).toEqual(['API keys', 'Usage', 'Monitoring', 'Access', 'Budgets']);
    // The pencil offers to order them and to take them away.
    expect(screen.queryByRole('button', { name: 'Remove Usage' })).toBeNull();
    const pencil = screen.getByRole('button', { name: 'Edit the favourites' });
    await user.click(pencil);
    expect(pencil).toHaveAttribute('aria-pressed', 'true');
    await user.click(screen.getByRole('button', { name: 'Move Budgets up' }));
    await user.click(screen.getByRole('button', { name: 'Move API keys down' }));
    await user.click(screen.getByRole('button', { name: 'Remove Monitoring' }));
    expect(screen.getByRole('dialog')).toContainElement(document.activeElement as HTMLElement);
    expect(listOf('Favourites')).toEqual(['Usage', 'API keys', 'Budgets', 'Access']);
    expect(listOf('All groups')).toContain('Monitoring');
    // The first one has nowhere further up to go, and says so.
    expect(screen.getByRole('button', { name: 'Move Usage up' })).toHaveAttribute('aria-disabled', 'true');
    await user.click(pencil);
    expect(screen.queryByRole('button', { name: 'Remove Usage' })).toBeNull();
    cleanup();

    // Whoever signs in next has their own.
    await signIn(gateway.org_admin);
    renderApp('/teams');
    await openMenu();
    await user.click(screen.getByRole('button', { name: 'View all pages' }));
    expect(listOf('Favourites')).toEqual(['API keys', 'Usage', 'Models', 'Monitoring']);
  });

  it('recent_pages_list_the_last_four', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    for (const [path, title] of [
      ['/teams', 'Teams'],
      ['/budgets', 'Budgets'],
      ['/logs', 'Logs'],
      ['/change-password', 'Change password'],
      ['/usage', 'Usage'],
      ['/admin-panel?section=body_mode_retention_redaction', 'Admin panel'],
    ] as const) {
      renderApp(path);
      await screen.findByRole('heading', { level: 1, name: title });
      cleanup();
    }
    renderApp('/budgets');
    const nav = await openMenu();
    await userEvent.click(within(nav).getByRole('button', { name: 'View all pages' }));
    await userEvent.hover(within(nav).getByRole('button', { name: 'Recently visited' }));
    const links = within(within(nav).getByRole('list', { name: 'Recently visited' })).getAllByRole('link');
    expect(links.map((link) => [...link.children].map((part) => part.textContent))).toEqual([
      ['Budgets', 'Access'],
      ['Request logging and retention', 'Admin panel'],
      ['Usage', 'Overview'],
      ['Logs', 'Monitoring'],
    ]);
    expect(links[1]).toHaveAttribute('href', '/admin-panel?section=body_mode_retention_redaction');
  });

  it('the_menu_offers_a_key_only_to_who_may_make_one', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    expect(within(await openMenu()).getByRole('link', { name: 'Create API key' })).toHaveAttribute('href', '/api-keys?new=1');
    cleanup();
    await signIn(gateway.bare);
    expect((await request<Me>('GET', '/admin/v1/me')).data.permissions ?? []).not.toContain('keys:write');
    renderApp('/change-password');
    expect(within(await openMenu()).queryByRole('link', { name: 'Create API key' })).toBeNull();
  });

  it('the_gateway_banner_is_inside_main', async () => {
    const gateway = connectGateway();
    withUiConfig({ brand: { theme: null, banner: 'Maintenance at noon', logo_url: null, favicon_url: null } });
    await signIn(gateway.member);
    renderApp('/change-password');
    const main = await screen.findByRole('main');
    expect(await within(main).findByRole('note')).toHaveTextContent('Maintenance at noon');
  });

  it('page_lists_come_with_the_signed_in_caller_and_never_with_the_public_ui_config', async () => {
    const gateway = connectGateway();
    const anonymous = (await request<Record<string, unknown>>('GET', '/ui/v1/config')).data;
    expect(anonymous).not.toHaveProperty('navigation');
    expect(JSON.stringify(anonymous)).not.toContain('page_access');
    await signIn(gateway.member);
    const me = (await request<Me>('GET', '/admin/v1/me')).data;
    expect(me.navigation).toEqual({ nav_visibility: [], page_access: [] });
  });

  it('unreadable_page_lists_open_no_page_and_list_nothing', async () => {
    const gateway = connectGateway();
    withNavigation(null);
    await signIn(gateway.member);
    renderApp('/change-password');
    expect(await screen.findByText('The console could not reach the gateway.')).toHaveAttribute('role', 'alert');
    expect(screen.queryByRole('heading', { level: 1, name: 'Change password' })).toBeNull();
    expect(within(await openMenu()).queryAllByRole('link')).toEqual([]);
  });

  it('landing_goes_to_the_first_page_page_access_opens_when_the_preferred_one_is_closed', async () => {
    const gateway = connectGateway();
    withNavigation({ nav_visibility: [], page_access: ['change-password'] });
    await signIn(gateway.member);
    renderApp('/');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/change-password$/));
    await screen.findByRole('heading', { level: 1, name: 'Change password' });
  });

  it('landing_shows_the_closed_notice_only_when_page_access_opens_no_page_the_caller_may_use', async () => {
    const gateway = connectGateway();
    withNavigation({ nav_visibility: [], page_access: ['users'] });
    await signIn(gateway.member);
    renderApp('/');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/chat$/));
    expect(await screen.findByText('An administrator has closed this page of the console to you.')).toHaveAttribute(
      'role',
      'alert',
    );
  });

  it('page_access_closes_unlisted_pages_in_the_console_but_the_server_still_decides_each_call', async () => {
    const gateway = connectGateway();
    withNavigation({ nav_visibility: [], page_access: ['change-password'] });
    await signIn(gateway.member);
    renderApp('/playground');
    expect(await screen.findByText('An administrator has closed this page of the console to you.')).toHaveAttribute(
      'role',
      'alert',
    );
    cleanup();
    renderApp('/change-password');
    await screen.findByRole('heading', { level: 1, name: 'Change password' });
    expect(screen.queryByText('An administrator has closed this page of the console to you.')).toBeNull();
    // Closing a page is display only: the server authorizes each call on the caller's permission.
    const { data: minted } = await issuePlaygroundKey(gateway.member.team_id);
    expect(minted.secret).toMatch(/\S+/);
    const refused = await request('GET', '/admin/v1/job-runs').catch((error: unknown) => error);
    expect((refused as ApiError).status).toBe(403);
  });

  it('tenant_text_renders_as_text_not_markup', () => {
    const hostile = '<img src=x onerror=alert(1)>';
    const rows = [{ id: '1', name: hostile }];
    const { container } = render(
      <DataTable
        caption="Teams"
        columns={[{ key: 'name', header: 'Name', render: (row) => <Text>{row.name}</Text> }]}
        rows={rows}
        rowKey={(row) => row.id}
        empty="none"
      />,
    );
    expect(container.querySelector('img')).toBeNull();
    expect(container).toHaveTextContent(hostile);
  });

  it('csrf_header_is_sent_on_unsafe_requests_and_never_on_get', async () => {
    const gateway = connectGateway();
    const calls = spyOnFetch();
    await signIn(gateway.member);
    calls.length = 0;
    await request('GET', '/admin/v1/me');
    await issuePlaygroundKey(gateway.member.team_id);
    const get = calls.find((call) => call.init?.method === 'GET');
    const post = calls.find((call) => call.url.endsWith('/me/playground-keys'));
    expect(headersOf(get?.init).has('x-csrf-token')).toBe(false);
    expect(headersOf(post?.init).get('x-csrf-token')).toMatch(/\S+/);
  });

  it('data_plane_calls_omit_credentials_and_use_bearer', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    const { data: minted } = await issuePlaygroundKey(gateway.member.team_id);
    const calls = spyOnFetch();
    await dataPlaneRequest('GET', `${gateway.base_url}/v1/models`, minted.secret);
    const call = calls[0];
    expect(call?.init?.credentials).toBe('omit');
    expect(headersOf(call?.init).get('authorization')).toBe(`Bearer ${minted.secret}`);
    expect(headersOf(call?.init).has('cookie')).toBe(false);
    expect(headersOf(call?.init).has('x-csrf-token')).toBe(false);
  });

  it('unauthorized_redirects_to_login_with_a_same_origin_return_to', async () => {
    connectGateway();
    renderApp('/api-keys?tab=mine');
    await waitFor(() =>
      expect(screen.getByTestId('location')).toHaveTextContent(
        '/login?return_to=%2Fapi-keys%3Ftab%3Dmine',
      ),
    );
  });

  it('off_origin_return_to_is_ignored', async () => {
    const origin = 'http://localhost:3000';
    for (const hostile of ['https://evil.example/x', '//evil.example/x', '/\\evil.example', 'javascript:alert(1)']) {
      expect(safeReturnTo(hostile, origin)).toBeUndefined();
    }
    expect(safeReturnTo('/teams?x=1#a', origin)).toBe('/teams?x=1#a');
    const gateway = connectGateway();
    renderApp('/login?return_to=%2F%2Fevil.example%2Fx');
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText('Email'), gateway.member.email);
    await user.type(screen.getByLabelText('Password'), gateway.member.password);
    await user.click(screen.getByRole('button', { name: 'Sign in' }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent('/chat'));
  });

  it('if_match_comes_from_the_last_etag_and_a_conflict_prompts_a_reload', async () => {
    expect(ifMatchOf(7)).toBe('"7"');
    expect(ifMatchOf('"7"')).toBe('"7"');
    expect(() => ifMatchOf('*')).toThrow();
    runtime.fetch = () =>
      Promise.resolve(
        new Response(JSON.stringify({ error: { code: 'version_conflict', message: 'x' } }), {
          status: 409,
        }),
      );
    const error = await request('PUT', '/admin/v1/x', { ifMatch: ifMatchOf(3), body: {} }).catch(
      (e: unknown) => e as ApiError,
    );
    expect((error as ApiError).code).toBe('version_conflict');
    expect(await initI18n('en', true)).toBeDefined();
  });

  it('rate_limited_shows_retry_after_and_does_not_retry_unsafe_requests', async () => {
    const fetchSpy = vi.fn(() =>
      Promise.resolve(
        new Response(JSON.stringify({ error: { code: 'rate_limited', message: 'slow' } }), {
          status: 429,
          headers: { 'retry-after': '7' },
        }),
      ),
    );
    runtime.fetch = fetchSpy as unknown as typeof fetch;
    const error = (await request('POST', '/admin/v1/x', { body: {} }).catch(
      (e: unknown) => e,
    )) as ApiError;
    expect(error.retryAfterSeconds).toBe(7);
    expect(fetchSpy).toHaveBeenCalledTimes(1);
  });

  it('axe_has_no_serious_or_critical_violations_on_the_shell', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    const { container } = renderApp('/change-password');
    await shellShown();
    const blocking = async () => {
      const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
      return result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id);
    };
    expect(await blocking()).toEqual([]);
    // With what the bar opens: the account, what the search finds, the menu with every page and by groups.
    await openAccount();
    expect(await blocking()).toEqual([]);
    await userEvent.type(screen.getByRole('combobox', { name: SEARCH }), 'my');
    expect(await blocking()).toEqual([]);
    const nav = await openMenu();
    expect(await blocking()).toEqual([]);
    await userEvent.click(within(nav).getByRole('button', { name: 'View all pages' }));
    await userEvent.click(within(nav).getByRole('button', { name: 'Access' }));
    expect(await blocking()).toEqual([]);
  });

  it('keyboard_navigation_reaches_the_skip_link_nav_and_main', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    await shellShown();
    const user = userEvent.setup();
    await user.tab();
    const skip = screen.getByRole('link', { name: 'Skip to main content' });
    expect(skip).toHaveFocus();
    await user.keyboard('{Enter}');
    expect(screen.getByRole('main')).toHaveFocus();
    // Shift+Tab leaves main for the control before it in the page, not into a trap.
    await user.tab({ shift: true });
    expect(screen.getByRole('main')).not.toContainElement(document.activeElement as HTMLElement);
    expect(document.activeElement).not.toBe(document.body);
    // From the skip link the next stop is the button of the menu.
    skip.focus();
    await user.tab();
    expect(await shellShown()).toHaveFocus();
  });

  it('focus_returns_to_the_trigger_when_a_dialog_closes', async () => {
    function Host() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Open
          </button>
          <ConfirmDialog
            open={open}
            title="Sure"
            message="Really"
            confirmLabel="Yes"
            cancelLabel="No"
            onConfirm={() => setOpen(false)}
            onCancel={() => setOpen(false)}
          />
        </>
      );
    }
    render(<Host />);
    const trigger = screen.getByRole('button', { name: 'Open' });
    trigger.focus();
    fireEvent.click(trigger);
    expect(await screen.findByRole('button', { name: 'No' })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  /** A row with a menu, whose Remove asks first, and a panel beside it. */
  function Row({ hold = false, picked }: { hold?: boolean; picked?: (key: string) => void }) {
    const [opener, setOpener] = useState<HTMLElement | null>(null);
    const [asking, setAsking] = useState(false);
    return (
      <>
        <button type="button" onClick={(event) => setOpener(event.currentTarget)}>
          Details
        </button>
        {opener === null ? null : (
          <SidePanel title="Row 7" opener={opener} hold={hold} onClose={() => setOpener(null)}>
            <RowMenu
              label="Actions 7"
              items={[
                { key: 'rotate', label: 'Rotate', name: 'Rotate 7', onSelect: () => picked?.('rotate') },
                { key: 'block', label: 'Block', name: 'Block 7', onSelect: () => picked?.('block') },
                { key: 'remove', label: 'Remove', name: 'Remove 7', danger: true, onSelect: () => setAsking(true) },
              ]}
            />
            <ConfirmDialog
              open={asking}
              title="Sure"
              message="Really"
              confirmLabel="Yes"
              cancelLabel="No"
              onConfirm={() => setAsking(false)}
              onCancel={() => setAsking(false)}
            />
          </SidePanel>
        )}
      </>
    );
  }

  it('side_panel_takes_the_focus_and_gives_it_back', async () => {
    const user = userEvent.setup();
    render(<Row />);
    const opener = screen.getByRole('button', { name: 'Details' });
    for (const close of [
      () => user.keyboard('{Escape}'),
      () => user.click(within(screen.getByRole('group', { name: 'Row 7' })).getByRole('button', { name: 'Close' })),
    ]) {
      await user.click(opener);
      const panel = screen.getByRole('group', { name: 'Row 7' });
      expect(within(panel).getByRole('heading', { level: 2, name: 'Row 7' })).toHaveFocus();
      // Not modal: what is beside it can still be used.
      expect(panel).not.toHaveAttribute('aria-modal');
      await close();
      expect(screen.queryByRole('group', { name: 'Row 7' })).toBeNull();
      expect(opener).toHaveFocus();
    }
  });

  it('row_menu_moves_with_the_arrow_keys_and_closes_with_escape', async () => {
    const user = userEvent.setup();
    const picked: string[] = [];
    render(<Row picked={(key) => picked.push(key)} />);
    await user.click(screen.getByRole('button', { name: 'Details' }));
    const button = screen.getByRole('button', { name: 'Actions 7' });
    expect(button).toHaveAttribute('aria-expanded', 'false');
    button.focus();
    await user.keyboard('{Enter}');
    expect(button).toHaveAttribute('aria-expanded', 'true');
    const item = (name: string) => screen.getByRole('menuitem', { name });
    expect(item('Rotate 7')).toHaveFocus();
    for (const [key, name] of [
      ['{ArrowDown}', 'Block 7'],
      ['{End}', 'Remove 7'],
      ['{ArrowDown}', 'Rotate 7'],
      ['{ArrowUp}', 'Remove 7'],
      ['{Home}', 'Rotate 7'],
    ] as const) {
      await user.keyboard(key);
      expect(item(name)).toHaveFocus();
    }
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('menu')).toBeNull();
    expect(button).toHaveFocus();
    await user.keyboard('{Enter}{ArrowDown}{Enter}');
    expect(picked).toEqual(['block']);
    expect(screen.queryByRole('menu')).toBeNull();
    expect(button).toHaveFocus();
    // A click anywhere else closes it, and nothing is picked.
    await user.click(button);
    await user.click(screen.getByRole('heading', { name: 'Row 7' }));
    expect(screen.queryByRole('menu')).toBeNull();
    expect(picked).toEqual(['block']);
    // Without anything to offer there is no menu.
    cleanup();
    render(<RowMenu label="Actions 8" items={[]} />);
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('a_row_menu_stays_until_its_button_is_scrolled_away', async () => {
    const user = userEvent.setup();
    render(<Row />);
    await user.click(screen.getByRole('button', { name: 'Details' }));
    const button = screen.getByRole('button', { name: 'Actions 7' });
    let top = 300;
    button.getBoundingClientRect = () => new DOMRect(500, top, 40, 40);
    await user.click(button);
    // A row that had to be scrolled to before the click: the browser tells of it only afterwards.
    fireEvent.scroll(document.body);
    expect(screen.getByRole('menu')).toBeInTheDocument();
    top = 260;
    fireEvent.scroll(document.body);
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('escape_closes_only_the_topmost_of_a_dialog_a_menu_and_the_panel', async () => {
    const user = userEvent.setup();
    render(<Row />);
    const panel = () => screen.queryByRole('group', { name: 'Row 7' });
    await user.click(screen.getByRole('button', { name: 'Details' }));
    await user.click(screen.getByRole('button', { name: 'Actions 7' }));
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('menu')).toBeNull();
    expect(panel()).not.toBeNull();

    await user.click(screen.getByRole('button', { name: 'Actions 7' }));
    await user.click(screen.getByRole('menuitem', { name: 'Remove 7' }));
    // The words of the dialog take no focus: Escape is still meant for the dialog.
    await user.click(screen.getByText('Really'));
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(panel()).not.toBeNull();
    await user.keyboard('{Escape}');
    expect(panel()).toBeNull();
  });

  it('side_panel_that_holds_a_secret_ignores_escape_and_says_why', async () => {
    const user = userEvent.setup();
    const view = render(<Row hold />);
    await user.click(screen.getByRole('button', { name: 'Details' }));
    const panel = screen.getByRole('group', { name: 'Row 7' });
    expect(within(panel).queryByRole('alert')).toBeNull();
    await user.keyboard('{Escape}');
    expect(within(panel).getByRole('alert')).toHaveTextContent('Copy the secret first');
    await user.click(within(panel).getByRole('button', { name: 'Close' }));
    expect(panel).toBeInTheDocument();
    view.rerender(<Row />);
    expect(within(panel).queryByRole('alert')).toBeNull();
    await user.keyboard('{Escape}');
    expect(panel).not.toBeInTheDocument();
  });

  it('missing_i18n_key_fails_the_test', async () => {
    const i18n = await initI18n('en', true);
    expect(() => i18n.t('no.such.key')).toThrow('missing i18n key');
  });

  it('refusals_show_at_the_level_of_what_went_wrong', () => {
    const cases: [unknown, string][] = [
      [new ApiError(403, 'forbidden', 'x'), 'neutral'],
      [new ApiError(409, 'conflict', 'x'), 'warning'],
      [new ApiError(412, 'version_mismatch', 'x'), 'warning'],
      [new ApiError(429, 'rate_limited', 'x', null, 3), 'warning'],
      [new ApiError(500, 'internal', 'x'), 'error'],
      [new ApiError(422, 'invalid', 'x'), 'error'],
      [new Error('x'), 'error'],
    ];
    for (const [error, level] of cases) {
      render(<Failure error={error} />);
      const said = screen.getByRole('alert');
      expect(said, String(error)).toHaveAttribute('data-level', level);
      expect(said.textContent, String(error)).not.toBe('');
      cleanup();
    }
  });

  it('refusals_name_their_fields_in_whatever_form_the_gateway_lists_them', () => {
    const missing = new ApiError(422, 'missing_required_fields', 'fields are missing', { fields: ['url', 'alias'] });
    render(<Failure error={missing} />);
    expect(screen.getAllByRole('listitem').map((item) => item.textContent)).toEqual(['url', 'alias']);
    cleanup();
    const twice = [
      { path: 'rpm', reason: 'too low' },
      { path: 'rpm', reason: 'not a multiple of ten' },
    ];
    render(<Failure error={new ApiError(422, 'invalid', 'x', { fields: [...twice, { path: 3 }, null] })} />);
    expect(screen.getAllByRole('listitem').map((item) => item.textContent)).toEqual([
      'rpm too low',
      'rpm not a multiple of ten',
    ]);
  });

  it('legacy_bookmarks_redirect', async () => {
    expect(legacyPageRedirect(new URLSearchParams('page=models&x=1'))).toBe('/models-and-endpoints?x=1');
    expect(legacyPageRedirect(new URLSearchParams('page=nope'))).toBeUndefined();
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/?page=api_ref');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent('/api-reference'));
  });
});
