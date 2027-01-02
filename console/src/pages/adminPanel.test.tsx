import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useNavigate } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { runtime } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { renderApp, strictI18n } from '../test/harness';
import { SOME_ID, chooseFor, definePageCases, entryOf, offeredIn, openAs, openCreate, plantSecrets, rowAction, say, sectionOf, settled, watchReplies } from '../test/pages';
import { signIn } from '../test/harness';
import { adminPanelGroups } from './specs/adminPanel';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

describe('admin-panel', () => {
  definePageCases('admin-panel');

  it('pages_admin_panel::secret_values_never_render_in_any_tab', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const planted = await plantSecrets(gateway);
    const replies = watchReplies();
    renderApp('/admin-panel');
    for (const fn of entryOf('admin-panel').functions) await settled(await sectionOf('admin-panel', fn));
    // The tabs read real data (IdP list, e-mail domains, settings documents), and none of it, nor
    // any secret the gateway holds, is on the page.
    const read = (role: string) => screen.queryAllByRole(role, { hidden: true }).length;
    expect(read('table') + read('alert')).toBeGreaterThan(0);
    const text = document.body.textContent ?? '';
    for (const value of [...planted, ...replies.secrets()]) expect(text).not.toContain(value);
  });

  it('pages_admin_panel::scim_token_plaintext_is_shown_once_and_not_after_reload', async () => {
    // The gateway's one-time issue of the plaintext is covered against the real use cases by
    // http_identity::admin_scim; here the page's handling of such a reply is checked with that one
    // POST answered in the gateway's own shape.
    const token = 'scim-9f1c2b7e4a5d41c8a0b3';
    const provider = SOME_ID;
    const tokens = `/admin/v1/identity-providers/${provider}/scim-tokens`;
    const issue = async () => {
      await openAs('admin', 'admin-panel');
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const path = new URL(String(input)).pathname;
        const json = (body: unknown, status = 200) =>
          new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
        if (path === tokens && init?.method === 'POST') {
          return json({ id: 'tok-1', token, prefix: 'scim-9f1c', expires_at: '2027-01-01T00:00:00Z' }, 201);
        }
        if (path === tokens) return json({ items: [{ id: 'tok-1', prefix: 'scim-9f1c', revoked_at: null }] });
        return live(input, init);
      };
      return sectionOf('admin-panel', 'scim_tokens_shown_once');
    };
    const section = await issue();
    const user = userEvent.setup();
    await chooseFor(section, { 'fields.idp_id': provider });
    const panel = await openCreate(section);
    await user.type(within(panel).getByLabelText(say('fields.body')), '{{}');
    await user.click(within(panel).getByRole('button', { name: say('actions.create') }));
    const notice = await within(section).findByRole('status', { name: say('kit.secretTitle') });
    expect(within(notice).getByText(token)).toBeInTheDocument();
    await user.click(within(notice).getByRole('button', { name: say('kit.secretDone') }));
    expect(document.body.textContent).not.toContain(token);
    cleanup();
    const again = await issue();
    await chooseFor(again, { 'fields.idp_id': provider });
    await within(again).findByText('scim-9f1c');
    expect(document.body.textContent).not.toContain(token);
  });

  it('pages_admin_panel::sections_open_by_address_keep_drafts_and_read_once', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const reads: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      reads.push(new URL(String(input)).pathname);
      return live(input, init);
    };
    const readsOf = (path: string) => reads.filter((read) => read === path).length;
    const heading = (fn: string) =>
      screen.findByRole('heading', { level: 2, name: say(`pages.admin-panel.${fn}`) });
    const Back = () => {
      const navigate = useNavigate();
      return <button onClick={() => void navigate(-1)}>go back</button>;
    };
    renderApp('/admin-panel?section=session_limits&kept=1', <Back />);
    await settled((await heading('session_limits')).closest('section') as HTMLElement);
    expect(screen.getAllByRole('heading', { level: 2 })).toHaveLength(1);
    const directory = screen.getByRole('navigation', { name: say('kit.sections') });
    expect(within(directory).getByRole('link', { current: true })).toHaveTextContent(
      say('pages.admin-panel.session_limits'),
    );
    expect(readsOf('/admin/v1/platform-settings/auth')).toBe(1);
    // A section nobody opened has read nothing.
    expect(readsOf('/admin/v1/ui-settings')).toBe(0);
    expect(readsOf('/admin/v1/identity-providers')).toBe(0);

    const mapping = await sectionOf('admin-panel', 'group_to_role_mapping');
    expect(await heading('group_to_role_mapping')).toHaveFocus();
    // What else the address said was of the section that was left.
    expect(screen.getByTestId('location')).toHaveTextContent(/\?section=group_to_role_mapping$/);
    const user = userEvent.setup();
    await user.type(within(mapping).getByLabelText(say('fields.idp_id')), 'half-typed');
    await settled(await sectionOf('admin-panel', 'user_banner'));
    expect(readsOf('/admin/v1/ui-settings')).toBe(1);
    await user.click(screen.getByRole('button', { name: 'go back' }));
    await heading('group_to_role_mapping');
    expect(within(mapping).getByLabelText(say('fields.idp_id'))).toHaveValue('half-typed');
    await user.click(screen.getByRole('button', { name: 'go back' }));
    await heading('session_limits');
    // What was opened before is still there: nothing was read a second time.
    expect(readsOf('/admin/v1/platform-settings/auth')).toBe(1);
    expect(readsOf('/admin/v1/ui-settings')).toBe(1);

    cleanup();
    renderApp('/admin-panel?section=nope');
    await heading('idp_crud_and_test');
    expect(screen.getAllByRole('heading', { level: 2 })).toHaveLength(1);
  });

  it('pages_admin_panel::every_section_says_what_it_is_for', async () => {
    await openAs('admin', 'admin-panel');
    const said: string[][] = [];
    for (const fn of adminPanelGroups.flatMap((group) => group.keys)) {
      const section = await sectionOf('admin-panel', fn);
      const heading = within(section).getByRole('heading', { level: 2 });
      said.push([heading.textContent, heading.nextElementSibling?.textContent ?? '']);
    }
    expect(said).toEqual([
      ['Identity providers', 'The single sign-on and token providers the gateway trusts.'],
      ['Group-to-role mappings', "The role that members of a provider's group get here."],
      ['Organization email domains', 'Email domains that organizations claim, and whether each is verified and approved.'],
      ['SCIM tokens', 'Tokens an identity provider uses to manage users here. Each is shown once.'],
      ['SCIM guard', 'Stops an identity provider that removes many users at once, until someone approves it.'],
      ['IP allowlist', 'Which addresses may call the gateway and sign in to the console.'],
      ['Sign-in throttling and password policy', 'When repeated failed sign-ins are blocked, and what a password must contain.'],
      ['Session limits', 'How long a console session lasts.'],
      ['Request logging and retention', 'What the gateway keeps about each request, and for how long.'],
      ['Organization and team logging policies', 'Stricter logging rules for one organization or team.'],
      ['Navigation and page access', 'Which pages the menu lists, and which pages people can open.'],
      ['User banner', 'A message shown to everyone who uses the console.'],
      ['Default language', 'The language the console starts in.'],
      ['Console plugins', 'Pages of your own services, shown inside the console.'],
      ['Secret backends', 'Whether the gateway can reach the places it reads secrets from.'],
      ['Web search interception', 'Lets the gateway run the web search a model asks for.'],
    ]);
  });

  it('pages_admin_panel::an_organization_administrator_has_the_sections_of_its_organization_alone', async () => {
    const asked: URL[] = [];
    const refused: string[] = [];
    const { me } = await openAs('org_admin', 'admin-panel', () => {
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const reply = await live(input, init);
        asked.push(new URL(String(input)));
        if (!reply.ok) refused.push(`${reply.status} ${String(input)}`);
        return reply;
      };
      return Promise.resolve();
    });
    const own = [
      'idp_crud_and_test',
      'group_to_role_mapping',
      'org_email_domains',
      'scim_tokens_shown_once',
      'scim_guard_approve_reset',
      'org_and_team_overrides_only_tighten',
    ];
    const directory = await screen.findByRole('navigation', { name: say('kit.sections') });
    const names = within(directory).getAllByRole('link').map((link) => link.textContent);
    expect(names).toEqual(own.map((fn) => say(`pages.admin-panel.${fn}`)));
    for (const fn of own) await settled(await sectionOf('admin-panel', fn));
    expect(refused).toEqual([]);
    // The domains are those of an organization: the gateway tells nobody else of all of them.
    const domains = asked.filter(({ pathname }) => pathname === '/admin/v1/org-email-domains');
    expect(domains.map(({ searchParams }) => searchParams.get('org_id'))).toEqual([me.orgs[0]]);
  });

  it('pages_admin_panel::whoever_may_write_identity_providers_is_offered_to_create_one', async () => {
    await openAs('admin', 'admin-panel');
    const section = await sectionOf('admin-panel', 'idp_crud_and_test');
    await settled(section);
    expect(offeredIn(section, 'create')).toHaveLength(1);
    expect(within(section).queryByText(/Not available/)).toBeNull();
    // No section of the directory carries a mark.
    const column = await screen.findByRole('navigation', { name: say('shell.navGroup.settings') });
    const directory = await within(column).findByRole('navigation', { name: say('kit.sections') });
    expect(within(directory).queryAllByRole('img')).toEqual([]);
  });

  it('pages_admin_panel::a_write_that_would_lock_the_caller_out_is_sent_again_only_after_confirmation', async () => {
    // The gateway answers `lockout_warning` with the caller address and the allowlist; the page
    // shows both and repeats the write with `X-Confirm-Lockout: true` only on confirmation.
    await openAs('admin', 'admin-panel');
    const sent: { confirm: string | null }[] = [];
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const path = new URL(String(input)).pathname;
      if (path === '/admin/v1/platform-settings/auth' && init?.method === 'PATCH') {
        const confirm = new Headers(init.headers).get('x-confirm-lockout');
        sent.push({ confirm });
        if (confirm !== 'true') {
          return new Response(
            JSON.stringify({ error: { code: 'lockout_warning', message: 'lock out', details: { client_ip: '203.0.113.9', allowlist: ['198.51.100.0/24'] } } }),
            { status: 409, headers: { 'content-type': 'application/json' } },
          );
        }
        return new Response(JSON.stringify({ version: 2 }), { status: 200, headers: { 'content-type': 'application/json' } });
      }
      return live(input, init);
    };
    const section = await sectionOf('admin-panel', 'platform_ip_allowlist_with_lockout_confirmation');
    await settled(section);
    const user = userEvent.setup();
    await user.click(within(section).getByRole('button', { name: say('actions.save') }));
    await within(section).findByText('198.51.100.0/24');
    expect(sent).toEqual([{ confirm: null }]);
    await user.click(within(section).getByRole('button', { name: say('actions.confirm_lockout') }));
    await waitFor(() => expect(sent).toEqual([{ confirm: null }, { confirm: 'true' }]));
  });

  it('admin-panel::plugin_list_and_enable_sends_the_row_version_as_if_match_and_only_the_flag', async () => {
    await openAs('admin', 'admin-panel');
    const sent: { method: string; ifMatch: string | null; body: unknown }[] = [];
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const path = new URL(String(input)).pathname;
      const json = (body: unknown) =>
        new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
      if (path === '/admin/v1/ui-plugins' && (init?.method ?? 'GET') === 'GET') {
        return json({
          items: [{ id: 'pl-1', name: 'one', display_name: null, url: 'https://plugin.example.test/app', enabled: true, version: 3 }],
          next_cursor: null,
        });
      }
      if (path === '/admin/v1/ui-plugins/pl-1' && init?.method === 'PATCH') {
        sent.push({
          method: 'PATCH',
          ifMatch: new Headers(init.headers).get('if-match'),
          body: JSON.parse(String(init.body)),
        });
        return json({ id: 'pl-1', enabled: false, version: 4 });
      }
      return live(input, init);
    };
    cleanup();
    renderApp('/admin-panel');
    const section = await sectionOf('admin-panel', 'plugin_list_and_enable');
    const user = userEvent.setup();
    await user.click(await rowAction(section, 'disable', 'pl-1'));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({ method: 'PATCH', ifMatch: '"3"', body: { enabled: false } });
  });

  it('admin-panel::plugin_frame_is_sandboxed_and_the_claim_goes_only_to_the_plugin_origin', async () => {
    const claim = 'claim-sealed-0123456789abcdef';
    const asked: string[] = [];
    await openAs('admin', 'admin-panel');
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input));
      const json = (body: unknown) =>
        new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
      if (url.pathname === '/api/plugins') {
        return json([{ name: 'one', display_name: 'Plugin One', url: 'https://plugin.example.test/app' }]);
      }
      if (url.pathname === '/api/plugins/auth-token') {
        asked.push(url.searchParams.get('plugin_name') ?? '');
        return json({ session_claim: claim });
      }
      return live(input, init);
    };
    cleanup();
    renderApp('/admin-panel');
    const section = await sectionOf('admin-panel', 'plugin_list_and_enable');
    const user = userEvent.setup();
    await user.selectOptions(await within(section).findByLabelText(say('fields.plugin')), 'one');
    const frame = await within(section).findByTitle('Plugin One');
    expect(frame.getAttribute('sandbox')).toBe('allow-scripts allow-same-origin allow-forms allow-popups');
    expect(frame.getAttribute('allow')).toBe('clipboard-write');
    expect(frame.getAttribute('src')).toBe('https://plugin.example.test/app/');
    await waitFor(() => expect(asked).toEqual(['one']));
    const posted: [unknown, string][] = [];
    Object.defineProperty(frame, 'contentWindow', {
      configurable: true,
      value: { postMessage: (message: unknown, origin: string) => posted.push([message, origin]) },
    });
    fireEvent.load(frame);
    expect(posted).toEqual([[{ type: 'litellm-auth', session_claim: claim }, 'https://plugin.example.test']]);
    // The claim is in no URL, no storage and nowhere on the page.
    expect(frame.getAttribute('src')).not.toContain(claim);
    expect(window.location.href).not.toContain(claim);
    const stored = [window.localStorage, window.sessionStorage].flatMap((storage) =>
      Object.keys(storage).map((key) => `${key}=${storage.getItem(key) ?? ''}`),
    );
    expect(stored.join('\n')).not.toContain(claim);
    expect(document.body.textContent).not.toContain(claim);
  });
});
