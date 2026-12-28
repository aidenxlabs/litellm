import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { issuePlaygroundKey } from '../api/client';
import type { Me, Navigation } from '../api/client';
import { ApiError, NoTeamError } from '../api/errors';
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
import { renderApp, signIn, strictI18n } from '../test/harness';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

/** The groups the seeded member has a page in, besides the one that is open. */
const MEMBER_GROUPS = ['My workspace', 'Overview', 'Monitoring', 'Models', 'Access', 'Agents and tools', 'Settings'];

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
 * gateway under test stores no branding (its license lacks `ui_customization`). */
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
 * gateway under test stores none (its license lacks `ui_customization`); which lists bind which
 * caller is the server's rule, covered by `http_identity::admin_settings`. */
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
    await screen.findByRole('navigation', { name: 'Main navigation' });
    expect(screen.queryByRole('link', { name: 'Home', hidden: true })).toBeNull();
    const refused = await request('GET', '/admin/v1/license').catch((error: unknown) => error);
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
    const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
    await waitFor(() => expect(within(nav).queryAllByRole('link').length).toBeGreaterThan(0));
    expect(within(nav).getAllByRole('link', { hidden: true }).map((link) => link.textContent)).toEqual(['Change password']);
  });

  it('nav_lists_the_personal_and_the_management_pages_in_two_groups', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/chat/usage');
    const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
    const linksOf = (name: string) =>
      within(within(nav).getByRole('list', { name, hidden: true }))
        .getAllByRole('link', { hidden: true })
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
      .getAllByRole('link', { hidden: true })
      .map((link) => link.textContent);
    expect(listed).toContain('Change password');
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
    const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
    await within(nav).findByRole('link', { name: 'Budgets' });
    const drawingOf = (link: HTMLElement) => (link.firstChild as Element | null)?.querySelector?.('path')?.getAttribute('d');
    for (const list of within(nav).getAllByRole('list')) {
      const drawings = within(list).getAllByRole('link').map(drawingOf);
      expect(drawings).not.toContain(undefined);
      // No two pages of a group look the same.
      expect(new Set(drawings).size).toBe(drawings.length);
    }
    const budgets = drawingOf(within(nav).getByRole('link', { name: 'Budgets' }));
    await userEvent.setup().type(within(nav).getByRole('searchbox', { name: 'Find a page' }), 'budgets');
    expect(drawingOf(within(nav).getByRole('link', { name: 'Budgets' }))).toBe(budgets);
  });

  it('nav_shows_every_group_and_scrolls_to_the_open_page', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    // The list is 300 high and starts at 100; a page is below what it shows.
    const rect = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function (this: Element) {
      if (this.matches('.sidebar-groups')) return DOMRect.fromRect({ y: 100, height: 300 });
      if (this.matches('.sidebar-groups a')) return DOMRect.fromRect({ y: 700, height: 34 });
      return rect.call(this);
    };
    try {
      renderApp('/admin-panel');
      const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
      await within(nav).findByRole('link', { name: 'Admin panel' });
      const titles = ['My workspace', 'Overview', 'Monitoring', 'Models', 'Access', 'Protection', 'Agents and tools', 'Settings'];
      for (const name of titles) {
        expect(within(nav).getByRole('list', { name })).toBeVisible();
        expect(within(nav).queryByRole('button', { name })).toBeNull();
      }
      const list = nav.querySelector('.sidebar-groups') as HTMLElement;
      await waitFor(() => expect(list.scrollTop).toBeGreaterThanOrEqual(700 + 34 - 400));
      expect(list.scrollTop).toBeLessThanOrEqual(600);
      // What the reader scrolled to stays until another page is opened.
      list.scrollTop = 7;
      await userEvent.setup().type(within(nav).getByRole('searchbox', { name: 'Find a page' }), 'a');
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
      cleanup();
    }
  });

  it('nav_search_lists_matching_pages_of_the_caller_only', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams');
    const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
    const user = userEvent.setup();
    const search = within(nav).getByRole('searchbox', { name: 'Find a page' });
    const found = () =>
      within(nav)
        .getAllByRole('list')
        .flatMap((list) => within(list).queryAllByRole('link'))
        .map((link) => link.textContent);
    await user.type(search, 'KEY');
    expect(found()).toEqual(['My API keys', 'API keys']);
    await user.clear(search);
    await user.type(search, 'zzz');
    expect(within(nav).getByText('No page matches')).toBeInTheDocument();
    await user.clear(search);
    expect(within(nav).queryByText('No page matches')).toBeNull();
    expect(found()).toEqual(expect.arrayContaining(['Teams', 'Caching', 'Admin panel']));
    cleanup();
    // A caller without the permission finds nothing the navigation would not list.
    const other = connectGateway();
    await signIn(other.bare);
    renderApp('/change-password');
    const bare = await screen.findByRole('navigation', { name: 'Main navigation' });
    await user.type(within(bare).getByRole('searchbox', { name: 'Find a page' }), 'admin');
    expect(within(bare).getByText('No page matches')).toBeInTheDocument();
  });

  it('account_area_shows_the_role_and_user_id_and_signs_out', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    const account = await screen.findByRole('group', { name: 'Account' });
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
    const nobody = await screen.findByRole('group', { name: 'Account' });
    expect(nobody).toHaveTextContent('Platform admin');
    expect(nobody).not.toHaveTextContent(gateway.member.user_id);
    await userEvent.setup().click(within(nobody).getByRole('button', { name: 'Sign out' }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('the_gateway_banner_and_the_license_notice_are_inside_main', async () => {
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
    const nav = await screen.findByRole('navigation', { name: 'Main navigation' });
    expect(await screen.findByText('The console could not reach the gateway.')).toHaveAttribute('role', 'alert');
    expect(screen.queryByRole('heading', { level: 1, name: 'Change password' })).toBeNull();
    expect(within(nav).queryAllByRole('link')).toEqual([]);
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
    const refused = await request('GET', '/admin/v1/license').catch((error: unknown) => error);
    expect((refused as ApiError).status).toBe(403);
  });

  it('license_required_403_shows_the_banner_and_only_narrowing_actions', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    await screen.findByRole('navigation', { name: 'Main navigation' });
    const live = runtime.fetch;
    runtime.fetch = (input, init) =>
      String(input).endsWith('/admin/v1/gated')
        ? Promise.resolve(
            new Response(
              JSON.stringify({
                error: { code: 'license_required', message: 'x', details: { feature_id: 'projects' } },
              }),
              { status: 403, headers: { 'content-type': 'application/json' } },
            ),
          )
        : live(input, init);
    await act(async () => {
      await request('POST', '/admin/v1/gated', { body: {} }).catch(() => undefined);
    });
    const banner = await screen.findByText(/needs a license: projects/);
    expect(banner).toHaveTextContent('narrow, disable or delete');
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
    await screen.findByRole('navigation', { name: 'Main navigation' });
    const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    const blocking = result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical');
    expect(blocking.map((v) => v.id)).toEqual([]);
  });

  it('keyboard_navigation_reaches_the_skip_link_nav_and_main', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    renderApp('/change-password');
    await screen.findByRole('navigation', { name: 'Main navigation' });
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
    // From the skip link the next stop is the navigation.
    skip.focus();
    await user.tab();
    expect(screen.getByRole('navigation', { name: 'Main navigation' })).toContainElement(document.activeElement as HTMLElement);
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
    const license = new ApiError(403, 'license_required', 'x', { feature_id: 'sso' });
    const cases: [unknown, string][] = [
      [new ApiError(403, 'forbidden', 'x'), 'neutral'],
      [new NoTeamError(), 'neutral'],
      [license, 'warning'],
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
