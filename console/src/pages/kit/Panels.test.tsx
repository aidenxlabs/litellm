import { cleanup, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { renderApp, strictI18n } from '../../test/harness';
import { id, names } from '../specs/helpers';
import { bodyOf } from './write';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const AGENT = '01ARZ3NDEKTSV4RRFFQ69G5FA3';

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

const live = runtime.fetch;

let caller: Me;
let asked: { method: string; path: string; search: URLSearchParams; body: unknown }[];

beforeEach(async () => {
  await strictI18n();
  asked = [];
  caller = {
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
      'projects:read',
      'end_users:read',
      'agents:read',
      'tags:read',
      'integrations:read',
      'integrations:write',
      'credentials:read',
      'models:read',
    ],
  };
  runtime.fetch = async (input, init) => {
    const url = new URL(String(input), 'http://gateway.test');
    const method = (init?.method ?? 'GET').toUpperCase();
    const body = typeof init?.body === 'string' && init.body !== '' ? (JSON.parse(init.body) as unknown) : undefined;
    asked.push({ method, path: url.pathname, search: url.searchParams, body });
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
    if (url.pathname === '/admin/v1/organizations') return json({ items: [{ id: ORG, name: 'acme' }], next_cursor: null });
    if (url.pathname === '/admin/v1/teams') return json({ items: [{ id: TEAM, name: 'support', org_id: ORG, blocked: false, version: 1 }], next_cursor: null });
    if (url.pathname === '/admin/v1/agents') return json({ items: [{ id: AGENT, name: 'helper' }], next_cursor: null });
    if (url.pathname === '/admin/v1/integration-kinds') {
      return json({ data: [{ id: 'webhook', schema: { properties: {} } }] });
    }
    if (url.pathname === '/admin/v1/credentials') return json({ items: [], next_cursor: null });
    if (url.pathname === '/admin/v1/spend') return json({ items: [], next_cursor: null });
    if (url.pathname.startsWith('/admin/v1/analytics/')) return json({ items: [], series: [] });
    return json({ items: [], next_cursor: null });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

describe('kit forms, gates and spend filters', () => {
  it('sends empty arrays for cleared list fields on PUT writes', () => {
    const built = bodyOf(
      {
        method: 'PUT',
        path: '/admin/v1/access-groups/{id}/members',
        fields: [id, names('model_group_ids'), names('mcp_server_ids')],
      },
      { id: ORG },
    );
    expect(built).toEqual({ model_group_ids: [], mcp_server_ids: [] });
  });

  it('closes a form that was opened above a list whose rows have details', async () => {
    caller.permissions = [...(caller.permissions ?? []), 'teams:write'];
    const user = userEvent.setup();
    renderApp('/teams');
    const create = await screen.findByRole('button', { name: 'Create' });

    await user.click(create);
    await user.click(within(screen.getByRole('group', { name: 'Create' })).getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('group', { name: 'Create' })).toBeNull();
    expect(create).toHaveFocus();

    await user.click(create);
    expect(screen.getByRole('group', { name: 'Create' })).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('group', { name: 'Create' })).toBeNull();
  });

  /** The form of a new member of the team `support`. */
  async function openMemberForm(user: ReturnType<typeof userEvent.setup>) {
    renderApp('/teams?section=members_incl_bulk');
    await user.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
    await user.click(await screen.findByRole('option', { name: /support/ }));
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    return { form, member: form.getByLabelText('User'), role: form.getByLabelText('Role'), send: form.getByRole('button', { name: 'Create' }) };
  }
  const added = () =>
    asked.filter((call) => call.method === 'POST' && call.path === `/admin/v1/teams/${TEAM}/members`).map((call) => call.body);
  const made = () => asked.filter((call) => call.method === 'POST' && call.path === '/admin/v1/users').map((call) => call.body);
  const NEW_USER = '01ARZ3NDEKTSV4RRFFQ69G5FB1';

  /** Keeps `users` as the gateway does: they are found by a part of their email or name, and a new one is \`NEW_USER\`.
   * The first \`refusals\` times somebody is added to a team it is refused. */
  function keepUsers(users: { id: string; email: string; display_name?: string }[], refusals = 0) {
    caller.permissions = [...(caller.permissions ?? []), 'users:write', 'memberships:read', 'memberships:write'];
    const prev = runtime.fetch;
    let left = refusals;
    runtime.fetch = async (input, init) => {
      const reply = await prev(input, init);
      const { method, path, search, body } = asked.at(-1) ?? { method: '', path: '', search: new URLSearchParams(), body: undefined };
      if (method === 'POST' && path.endsWith('/members') && left > 0) {
        left -= 1;
        return json({ error: { code: 'invalid_request', message: 'not now', details: null } }, 400);
      }
      if (path !== '/admin/v1/users') return reply;
      if (method === 'POST') {
        users.push({ id: NEW_USER, email: (body as { email: string }).email });
        return json({ id: NEW_USER }, 201);
      }
      const q = (search.get('q') ?? '').toLowerCase();
      const items = users.filter(({ email, display_name = '' }) => `${email}\n${display_name}`.toLowerCase().includes(q));
      return json({ items, next_cursor: null });
    };
  }

  it('sends no name where a form asks for the id of an object, and says what to do', async () => {
    const USER = '01ARZ3NDEKTSV4RRFFQ69G5FA7';
    caller.permissions = [...(caller.permissions ?? []), 'memberships:read', 'memberships:write'];
    const user = userEvent.setup();
    const { form, member, role, send } = await openMemberForm(user);
    await user.selectOptions(role, 'team_admin');
    // An email is no id either for who may not make users.
    for (const typed of ['team', 'new@example.test']) {
      await user.clear(member);
      await user.type(member, typed);
      await user.click(send);
      expect(member).toHaveAttribute('aria-invalid', 'true');
      expect(form.getByRole('alert')).toHaveTextContent('User is not valid. Choose one from the list, or paste a whole ID.');
    }
    expect(form.queryByText(/enter an email/)).toBeNull();
    expect([...added(), ...made()]).toEqual([]);

    await user.clear(member);
    await user.type(member, USER);
    await user.click(send);
    await waitFor(() => expect(added()).toEqual([{ user_id: USER, role: 'team_admin' }]));
  });

  it('adds who is no user yet by their email', async () => {
    keepUsers([]);
    const user = userEvent.setup();
    const { form, member, role, send } = await openMemberForm(user);
    expect(member).toHaveAccessibleDescription(
      'Choose a user, or enter an email. If nobody has it yet, a new user is created first.',
    );
    await user.selectOptions(role, 'member');
    await user.type(member, 'new');
    expect(await form.findByText('Nothing matches. An ID can be pasted here.')).toBeInTheDocument();
    await user.type(member, '@example.test');
    expect(await form.findByText('No user has this email yet. A new user will be created.')).toBeInTheDocument();
    expect(made()).toEqual([]);
    await user.click(send);
    await waitFor(() => expect(added()).toEqual([{ user_id: NEW_USER, role: 'member' }]));
    expect(made()).toEqual([{ email: 'new@example.test' }]);
    await waitFor(() => expect(member).toHaveValue(''));
  });

  it('adds the user who has the email already, whatever they are called', async () => {
    const ANN = '01ARZ3NDEKTSV4RRFFQ69G5FB2';
    keepUsers([
      { id: '01ARZ3NDEKTSV4RRFFQ69G5FB3', email: 'joann@example.test' },
      { id: ANN, email: 'ann@example.test', display_name: 'Ann Lee' },
    ]);
    const user = userEvent.setup();
    const { member, role, send } = await openMemberForm(user);
    await user.selectOptions(role, 'member');
    await user.type(member, 'Ann@Example.test');
    await user.click(send);
    await waitFor(() => expect(added()).toEqual([{ user_id: ANN, role: 'member' }]));
    expect(made()).toEqual([]);
  });

  it('makes one user when the team takes them only at the second try', async () => {
    keepUsers([], 1);
    const user = userEvent.setup();
    const { form, member, role, send } = await openMemberForm(user);
    await user.selectOptions(role, 'member');
    await user.type(member, 'new@example.test');
    await user.click(send);
    expect(await form.findByRole('alert')).toHaveTextContent('not now');
    // They are a user by now, and the one who is chosen.
    await waitFor(() => expect(member).toHaveValue('new@example.test'));
    await user.click(send);
    await waitFor(() => expect(added()).toHaveLength(2));
    expect(added()[1]).toEqual({ user_id: NEW_USER, role: 'member' });
    expect(made()).toHaveLength(1);
  });

  it('offers no team of the gateway itself where somebody is to be added to one', async () => {
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const reply = await prev(input, init);
      if (new URL(String(input), 'http://gateway.test').pathname !== '/admin/v1/teams') return reply;
      const team = { org_id: ORG, blocked: false, deleted: false, version: 1 };
      return json({
        items: [
          { ...team, id: TEAM, name: 'support', is_system: false },
          { ...team, id: '01ARZ3NDEKTSV4RRFFQ69G5FB4', name: 'platform-system', is_system: true },
        ],
        next_cursor: null,
      });
    };
    caller.permissions = [...(caller.permissions ?? []), 'memberships:read', 'invitations:read', 'invitations:write'];
    const user = userEvent.setup();
    const listed = async () => (await screen.findAllByRole('option', { name: /^(support|platform-system) / })).map((option) => option.firstChild?.textContent);
    const choose = async (address: string) => {
      renderApp(address);
      await user.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
    };
    await choose('/teams?section=members_incl_bulk');
    expect(await listed()).toEqual(['support']);
    cleanup();
    await choose('/users?section=invite_and_resend');
    await user.click(await screen.findByRole('option', { name: /acme/ }));
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    await user.click(screen.getByRole('combobox', { name: /^Team/ }));
    expect(await listed()).toEqual(['support']);
    cleanup();
    // What is only read of a team is there for each of them.
    await choose('/teams?section=member_permissions_read_only');
    expect(await listed()).toEqual(['support', 'platform-system']);
  });

  it('saves no name where the edit of a row asks for the id of an object', async () => {
    const DEPLOYMENT = '01ARZ3NDEKTSV4RRFFQ69G5FA8';
    const held = { id: DEPLOYMENT, provider: 'openai', upstream_model: 'gpt-5', credential_id: null, version: 3 };
    caller.permissions = [...(caller.permissions ?? []), 'models:write'];
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      const reply = await prev(input, init);
      if (url.pathname === '/admin/v1/deployments') return json({ items: [held], next_cursor: null });
      return url.pathname === `/admin/v1/deployments/${DEPLOYMENT}` ? json(held) : reply;
    };
    const user = userEvent.setup();
    renderApp('/models-and-endpoints?section=group_and_deployment_crud_enable_disable');
    await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));

    const form = await screen.findByRole('form', { name: 'Save changes' });
    const credential = within(form).getByLabelText('Credential (optional)');
    await user.type(credential, 'my key');
    await user.click(within(form).getByRole('button', { name: 'Save changes' }));
    expect(credential).toHaveAttribute('aria-invalid', 'true');
    expect(asked.filter((call) => call.method === 'PATCH')).toEqual([]);
  });

  it('offers only spend group_by dimensions supported by the chosen scope and drops stale ones from the address', async () => {
    const user = userEvent.setup();
    renderApp('/usage?section=entity_views_team_org_tag_customer_agent&group_by=user');
    const chooser = await screen.findByRole('form', { name: 'Choose what to show' });

    await user.selectOptions(within(chooser).getByLabelText('Scope type'), 'org');
    const orgInput = within(chooser).getByRole('combobox', { name: 'Organization' });
    await user.click(orgInput);
    await user.click(await screen.findByRole('option', { name: /acme/ }));

    await waitFor(() =>
      expect(asked.some((call) => call.path === '/admin/v1/spend' && call.search.get('scope_type') === 'org')).toBe(true),
    );
    const orgCall = asked.find((call) => call.path === '/admin/v1/spend' && call.search.get('scope_type') === 'org');
    expect(orgCall?.search.get('group_by')).toBeNull();

    const spendBlock = chooser.closest('section') as HTMLElement;
    const bar = () => within(spendBlock).getByRole('search', { name: 'Filter' });
    await user.click(within(bar()).getByRole('button', { name: /^Group by/ }));
    expect(screen.getAllByRole('menuitemradio').map((item) => item.textContent)).toEqual(['Resource', 'Provider']);

    await user.selectOptions(within(chooser).getByLabelText('Scope type'), 'team');
    const teamInput = within(chooser).getByRole('combobox', { name: 'Team' });
    await user.click(teamInput);
    await user.click(await screen.findByRole('option', { name: /support/ }));

    await waitFor(() =>
      expect(asked.some((call) => call.path === '/admin/v1/spend' && call.search.get('scope_type') === 'team')).toBe(true),
    );
    await user.click(within(bar()).getByRole('button', { name: /^Group by/ }));
    expect(screen.getAllByRole('menuitemradio').map((item) => item.textContent)).toEqual(['Resource', 'Provider', 'User']);

    await user.selectOptions(within(chooser).getByLabelText('Scope type'), 'agent');
    const agentInput = within(chooser).getByRole('combobox', { name: 'Agent' });
    await user.click(agentInput);
    await user.click(await screen.findByRole('option', { name: /helper/ }));

    await waitFor(() =>
      expect(asked.some((call) => call.path === '/admin/v1/spend' && call.search.get('scope_type') === 'agent')).toBe(true),
    );
    expect(within(bar()).queryByRole('button', { name: /^Group by/ })).toBeNull();
  });

  it('starts organization-scoped ParamGates on a single-organization administrator own organization', async () => {
    caller = {
      caller: 'session',
      user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA8',
      grants: [{ role: 'org_admin', scope: { type: 'org', id: ORG } }],
      orgs: [ORG],
      teams: [TEAM],
      navigation: { nav_visibility: [], page_access: [] },
      permissions: ['organizations:read', 'teams:read'],
    };
    renderApp('/organizations?section=teams_under_org');
    await screen.findByText('support', {}, { timeout: 500 });
    expect(asked.some((call) => call.path === '/admin/v1/teams' && call.search.get('org_id') === ORG)).toBe(true);
  });

  it('shows a Load button in ParamGate when the caller cannot list the object kind and accepts me for user spend', async () => {
    caller = {
      caller: 'session',
      user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA7',
      grants: [{ role: 'member', scope: { type: 'team', id: TEAM } }],
      orgs: [ORG],
      teams: [TEAM],
      navigation: { nav_visibility: [], page_access: [] },
      permissions: ['spend:read'],
    };
    const user = userEvent.setup();
    renderApp('/usage?section=entity_views_team_org_tag_customer_agent');
    const chooser = await screen.findByRole('form', { name: 'Choose what to show' });

    await user.selectOptions(within(chooser).getByLabelText('Scope type'), 'user');
    const load = within(chooser).getByRole('button', { name: 'Load' });
    const input = within(chooser).getByLabelText('User');
    await user.type(input, 'me');
    await user.tab();
    expect(input).toHaveValue('me');
    await user.click(load);

    await waitFor(() =>
      expect(
        asked.some(
          (call) =>
            call.path === '/admin/v1/spend' &&
            call.search.get('scope_type') === 'user' &&
            call.search.get('scope_id') === 'me',
        ),
      ).toBe(true),
    );
  });

  it('flags half-typed object names in TransformRequest, SpendExport and IntegrationForm instead of sending them as IDs', async () => {
    const user = userEvent.setup();

    renderApp('/transform-request');
    const previewForm = await screen.findByRole('form', { name: 'Preview' });
    const teamField = within(previewForm).getByLabelText('Team');
    await user.type(teamField, 'partial-team');
    await user.click(within(previewForm).getByRole('button', { name: 'Preview' }));
    expect(teamField).toHaveAttribute('aria-invalid', 'true');
    expect(within(previewForm).getByRole('alert')).toHaveTextContent('Team is not valid.');
    expect(asked.some((call) => call.path === '/admin/v1/me/playground-keys')).toBe(false);
    cleanup();

    asked = [];
    renderApp('/usage?section=export_with_progress');
    const exportForm = await screen.findByRole('form', { name: 'Export' });
    const orgField = within(exportForm).getByLabelText('Organization');
    await user.type(orgField, 'partial-org');
    await user.click(within(exportForm).getByRole('button', { name: 'Export' }));
    expect(orgField).toHaveAttribute('aria-invalid', 'true');
    expect(within(exportForm).getByRole('alert')).toHaveTextContent('Organization is not valid.');
    expect(asked.some((call) => call.path === '/admin/v1/spend/exports')).toBe(false);
    cleanup();

    asked = [];
    renderApp('/logging-and-alerts');
    const createForm = await screen.findByRole('form', { name: 'Create' });
    await user.selectOptions(within(createForm).getByLabelText('Kind'), 'webhook');
    await user.type(within(createForm).getByLabelText('Name'), 'my-hook');
    await user.selectOptions(within(createForm).getByLabelText('Scope type'), 'team');
    const scopeTeamField = within(createForm).getByLabelText('Team');
    await user.type(scopeTeamField, 'partial-team');
    await user.click(within(createForm).getByRole('button', { name: 'Create' }));
    expect(scopeTeamField).toHaveAttribute('aria-invalid', 'true');
    expect(within(createForm).getByRole('alert')).toHaveTextContent('Team is not valid.');
    expect(asked.some((call) => call.path === '/admin/v1/integrations' && call.method === 'POST')).toBe(false);
  });

  it('names the row detail drawer after the opening cell when rows have neither name nor id', async () => {
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      if (url.pathname === '/admin/v1/budget-balances') {
        return json({
          items: [
            {
              scope_type: 'user',
              scope_id: caller.user_id,
              resource_kind: null,
              resource_id: null,
              period: 'month',
              hard_limit: '100.00',
              soft_limit: null,
              settled: '12.50',
              reserved: '0',
            },
          ],
          next_cursor: null,
        });
      }
      return prev(input, init);
    };
    const user = userEvent.setup();
    renderApp('/chat/usage?section=budget_remaining');

    const rowButton = await screen.findByRole('button', { name: 'Details User' });
    await user.click(rowButton);

    expect(await screen.findByRole('heading', { name: 'Details: User' })).toBeInTheDocument();
  });

  it('renders MCP OpenAPI spec tools and MCP server tools as tables instead of raw JSON', async () => {
    const SPEC = '01ARZ3NDEKTSV4RRFFQ69G5FA4';
    const SERVER = '01ARZ3NDEKTSV4RRFFQ69G5FA5';
    caller.permissions = [
      ...(caller.permissions ?? []),
      'mcp_servers:read',
      'mcp_openapi_specs:read',
    ];
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      if (url.pathname === '/admin/v1/mcp-openapi-specs') {
        return json({ items: [{ id: SPEC, name: 'github-spec', owner_org: ORG, version: 1 }] });
      }
      if (url.pathname === `/admin/v1/mcp-openapi-specs/${SPEC}/tools`) {
        return json({ tools: [{ name: 'search_issues', description: 'Search GitHub issues', input_schema: { type: 'object' } }] });
      }
      if (url.pathname === '/admin/v1/mcp-servers') {
        return json({ items: [{ id: SERVER, name: 'github-mcp', transport: 'http', approval_status: 'active', version: 1 }], next_cursor: null });
      }
      if (url.pathname === `/admin/v1/mcp-servers/${SERVER}/tools`) {
        return json({ ok: true, error_class: null, tools: [{ name: 'create_pr', description: 'Create PR', input_schema: { type: 'object' } }] });
      }
      return prev(input, init);
    };
    const user = userEvent.setup();

    renderApp('/mcp-servers?section=server_crud_import_discover_openapi');
    const specToolsHeading = await screen.findByRole('heading', { name: 'Tools of one specification' });
    const specBlock = specToolsHeading.closest('section') as HTMLElement;
    await user.click(within(specBlock).getByRole('combobox', { name: 'OpenAPI spec' }));
    await user.click(await screen.findByRole('option', { name: /github-spec/ }));
    const specTable = await within(specBlock).findByRole('table');
    expect(within(specTable).getByText('search_issues')).toBeInTheDocument();
    cleanup();

    renderApp('/mcp-servers?section=tool_test_list_call');
    const serverSection = await screen.findByRole('region', { name: 'Server tools' });
    await user.click(within(serverSection).getByRole('combobox', { name: 'MCP server' }));
    await user.click(await screen.findByRole('option', { name: /github-mcp/ }));
    const serverTable = await within(serverSection).findByRole('table');
    expect(within(serverTable).getByText('create_pr')).toBeInTheDocument();
  });

  it('restarts DeviceFlow with the new flow_handle and pending status when reconnecting a provider', async () => {
    let starts = 0;
    const polledHandles: string[] = [];
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.pathname === '/admin/v1/me/provider-connections' && method === 'GET') {
        return json({
          items: [{ credential_name: 'copilot', provider: 'github_copilot', connected: false, github_login: null, connected_at: null }],
        });
      }
      if (url.pathname === '/admin/v1/me/provider-connections/copilot/start' && method === 'POST') {
        starts += 1;
        return json({
          user_code: `CODE-${String(starts)}`,
          verification_uri: 'https://github.com/login/device',
          expires_in: 900,
          interval: 1,
          flow_handle: `handle-${String(starts)}`,
        });
      }
      if (url.pathname === '/admin/v1/me/provider-connections/copilot/poll' && method === 'POST') {
        const body = JSON.parse(String(init?.body ?? '{}')) as { flow_handle: string };
        polledHandles.push(body.flow_handle);
        return json({ status: body.flow_handle === 'handle-1' ? 'expired' : 'connected' });
      }
      return prev(input, init);
    };

    const user = userEvent.setup();
    renderApp('/chat/credentials');

    await user.click(await screen.findByRole('button', { name: 'Connect copilot' }));
    await screen.findByText('CODE-1');
    await waitFor(
      () => expect(document.querySelector('[data-flow-status]')).toHaveAttribute('data-flow-status', 'expired'),
      { timeout: 2500 },
    );

    await user.click(screen.getByRole('button', { name: 'Connect copilot' }));
    await screen.findByText('CODE-2');
    expect(document.querySelector('[data-flow-status]')).toHaveAttribute('data-flow-status', 'pending');

    await waitFor(() => expect(polledHandles).toContain('handle-2'), { timeout: 2500 });
  });

  it('clears cross-team project selection on team switch in CreateKey and scopes projects to the chosen team', async () => {
    const TEAM_B = '01ARZ3NDEKTSV4RRFFQ69G5FB2';
    const PROJ_A = '01ARZ3NDEKTSV4RRFFQ69G5FC1';
    const PROJ_B = '01ARZ3NDEKTSV4RRFFQ69G5FC2';
    caller.permissions = [...(caller.permissions ?? []), 'keys:write', 'limits:read'];
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      if (url.pathname === '/admin/v1/teams') {
        return json({
          items: [
            { id: TEAM, name: 'support', org_id: ORG },
            { id: TEAM_B, name: 'platform-eng', org_id: ORG },
          ],
          next_cursor: null,
        });
      }
      if (url.pathname === `/admin/v1/teams/${TEAM}`) return json({ id: TEAM, name: 'support', org_id: ORG });
      if (url.pathname === `/admin/v1/teams/${TEAM_B}`) return json({ id: TEAM_B, name: 'platform-eng', org_id: ORG });
      if (url.pathname === '/admin/v1/projects') {
        return json({
          items: [
            { id: PROJ_A, name: 'support-bot', team_id: TEAM, org_id: ORG },
            { id: PROJ_B, name: 'infra-runner', team_id: TEAM_B, org_id: ORG },
          ],
          next_cursor: null,
        });
      }
      return prev(input, init);
    };

    const user = userEvent.setup();
    renderApp('/api-keys?new=1');

    const form = await screen.findByRole('form', { name: 'Create API key' });
    const teamInput = within(form).getByRole('combobox', { name: 'Team' });
    await user.click(teamInput);
    await user.click(await screen.findByRole('option', { name: /support/ }));

    await user.click(within(form).getByText('Tags and policies'));
    const projectInput = within(form).getByRole('combobox', { name: 'Project' });
    await user.click(projectInput);

    await waitFor(() => expect(screen.queryByRole('option', { name: /support-bot/ })).not.toBeNull());
    expect(screen.queryByRole('option', { name: /infra-runner/ })).toBeNull();
    await user.click(screen.getByRole('option', { name: /support-bot/ }));
    expect(projectInput).toHaveValue('support-bot');

    await user.clear(teamInput);
    await user.click(teamInput);
    await user.click(await screen.findByRole('option', { name: /platform-eng/ }));

    expect(projectInput).toHaveValue('');
  });

  it('refuses whitespace-only draft_id in McpDraftOAuth without sending an empty-segment request', async () => {
    caller.permissions = [...(caller.permissions ?? []), 'mcp_servers:read', 'mcp_servers:write'];
    const user = userEvent.setup();
    renderApp('/mcp-servers?section=server_crud_import_discover_openapi');

    const authForm = await screen.findByRole('form', { name: 'Authorize' });
    await user.type(within(authForm).getByLabelText('Draft id'), '   ');
    await user.click(within(authForm).getByRole('button', { name: 'Authorize' }));

    expect(asked.some((call) => call.path.includes('/mcp-server-drafts/'))).toBe(false);
  });

  it('localizes dynamic table headers, status badges, detail keys, permissions, and setting select options in zh-CN', async () => {
    const { resetLocaleLoaders, switchLanguage } = await import('../../i18n');
    resetLocaleLoaders();
    window.localStorage.clear();
    await switchLanguage('zh-CN');

    const KEY = '01ARZ3NDEKTSV4RRFFQ69G5FC9';
    let siteDefault = 'en';
    caller.permissions = [...(caller.permissions ?? []), 'identity_providers:read', 'ui_settings:read', 'ui_settings:write'];
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      const reply = await prev(input, init);
      if (url.pathname === '/ui/v1/config' && reply.ok) {
        const cfg = (await reply.json()) as Record<string, unknown>;
        return json({ ...cfg, default_language: siteDefault });
      }
      if (url.pathname === '/admin/v1/keys') {
        return json({
          items: [{ id: KEY, name: 'prod-key', prefix: 'abcd1234', state: 'active', team_id: TEAM, expires_at: null, version: 1 }],
          next_cursor: null,
        });
      }
      if (url.pathname === `/admin/v1/keys/${KEY}`) {
        return json({
          id: KEY,
          name: 'prod-key',
          state: 'active',
          team_id: TEAM,
          permissions: ['teams:read', 'teams:write'],
          version: 1,
        });
      }
      if (url.pathname === '/admin/v1/ui-settings') {
        if ((init?.method ?? 'GET') === 'PUT') {
          const parsed = JSON.parse(String(init?.body ?? '{}')) as { default_language?: string };
          siteDefault = parsed.default_language ?? siteDefault;
        }
        return json({
          value: { theme: 'dark', nav_visibility: [], page_access: [], banner: null, default_language: siteDefault },
          version: 1,
        });
      }
      return reply;
    };

    const user = userEvent.setup();
    renderApp('/api-keys');
    const table = await screen.findByRole('table');
    const headers = within(table).getAllByRole('columnheader').map((th) => th.textContent);
    expect(headers).toContain('名称');
    expect(headers).toContain('团队');
    expect(within(table).getByText('正常')).toBeVisible();

    await user.click(within(table).getByRole('button', { name: /prod-key/ }));
    const drawer = await screen.findByRole('group', { name: /prod-key/ });
    expect(within(drawer).getByText('所属团队')).toBeVisible();
    expect(within(drawer).getByText('读取、写入')).toBeVisible();
    cleanup();

    renderApp('/ui-theme');
    const themeSelect = await screen.findByLabelText('配色方案');
    expect(within(themeSelect).getByRole('option', { name: '深色' })).toHaveValue('dark');
    cleanup();

    window.localStorage.clear();
    siteDefault = 'zh-CN';
    await switchLanguage('zh-CN', { persist: false });
    renderApp('/admin-panel?section=default_language');
    const langSelect = await screen.findByRole('combobox', { name: '默认语言' });
    const optionLabels = within(langSelect).getAllByRole('option').map((opt) => opt.textContent);
    expect(optionLabels).toEqual(['跟随浏览器', 'English', '简体中文']);
    await user.selectOptions(langSelect, 'en');
    await user.click(screen.getByRole('button', { name: '保存更改' }));
    await waitFor(() => expect(document.documentElement.lang).toBe('en'));
  });

  it('offers the gateway providers as a combobox on deployment create, edit and draft connection test', async () => {
    const GROUP = '01ARZ3NDEKTSV4RRFFQ69G5FB2';
    const DEPLOYMENT = '01ARZ3NDEKTSV4RRFFQ69G5FB3';
    caller.permissions = [...(caller.permissions ?? []), 'models:write'];
    const baseFetch = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const reply = await baseFetch(input, init);
      const last = asked.at(-1);
      if (last?.path === '/admin/v1/meta/providers') {
        return json({
          providers: [
            { id: 'openai', aliases: [] },
            { id: 'azure_openai', aliases: ['azure'] },
          ],
        });
      }
      if (last?.path === '/admin/v1/model-groups' && last.method === 'GET') {
        return json({ items: [{ id: GROUP, name: 'gpt-4o', kind: 'exact', visibility: 'public', aliases: [], version: 1 }], next_cursor: null });
      }
      if (last?.path === '/admin/v1/deployments' && last.method === 'GET') {
        return json({
          items: [{ id: DEPLOYMENT, model_group_id: GROUP, provider: 'openai', upstream_model: 'gpt-4o', state: 'enabled', weight: 1, version: 1 }],
          next_cursor: null,
        });
      }
      if (last?.path === `/admin/v1/deployments/${DEPLOYMENT}` && last.method === 'GET') {
        return new Response(
          JSON.stringify({ id: DEPLOYMENT, model_group_id: GROUP, provider: 'openai', upstream_model: 'gpt-4o', state: 'enabled', weight: 1, version: 1 }),
          { status: 200, headers: { 'content-type': 'application/json', etag: '"1"' } },
        );
      }
      if (last?.path === '/admin/v1/deployments' && last.method === 'POST') {
        return json({ id: DEPLOYMENT }, 201);
      }
      return reply;
    };

    const user = userEvent.setup();
    renderApp('/models-and-endpoints?section=group_and_deployment_crud_enable_disable');
    const creates = await screen.findAllByRole('button', { name: 'Create' });
    await user.click(creates[1] as HTMLElement);

    const drawer = screen.getByRole('group', { name: 'Create' });
    const form = within(drawer).getByRole('form', { name: 'Create' });
    const providerField = within(form).getByLabelText('Provider');
    expect(providerField).toHaveAttribute('role', 'combobox');
    expect(providerField).toHaveAttribute('placeholder', 'Choose one');

    await user.click(providerField);
    expect(await screen.findByRole('option', { name: /azure_openai/ })).toHaveTextContent('azure_openai azure');
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(screen.getByRole('group', { name: 'Create' })).toBeInTheDocument();

    await user.click(within(form).getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /gpt-4o/ }));
    await user.click(providerField);
    await user.click(await screen.findByRole('option', { name: /azure_openai/ }));
    const endpointField = within(form).getByLabelText('Endpoint');
    await user.clear(endpointField);
    await user.paste('{"kind":"url","base_url":"https://api.example.com"}');
    await user.type(within(form).getByLabelText('Upstream model'), 'gpt-4o');
    await user.click(within(form).getByRole('button', { name: 'Create' }));

    await waitFor(() =>
      expect(asked.find((call) => call.method === 'POST' && call.path === '/admin/v1/deployments')?.body).toMatchObject({
        group_id: GROUP,
        provider: 'azure_openai',
        upstream_model: 'gpt-4o',
      }),
    );

    await user.click(await screen.findByRole('button', { name: new RegExp(`Details.*${DEPLOYMENT}`) }));
    const saveForm = await screen.findByRole('form', { name: 'Save changes' });
    const editProvider = within(saveForm).getByLabelText('Provider');
    expect(editProvider).toHaveAttribute('role', 'combobox');
    expect(editProvider).toHaveValue('openai');
    await user.click(editProvider);
    await waitFor(() =>
      expect(within(saveForm).getAllByRole('option').map((el) => el.firstChild?.textContent)).toEqual(['azure_openai', 'openai']),
    );
    cleanup();

    renderApp('/models-and-endpoints?section=test_connection');
    const providerInputs = await screen.findAllByLabelText('Provider');
    expect(providerInputs[0]).toHaveAttribute('role', 'combobox');
  });

  it('offers the provider combobox on credential allowed_provider and cost-tracking forms, while keeping subscription_accounts provider as plain text', async () => {
    caller.permissions = [
      ...(caller.permissions ?? []),
      'credentials:write',
      'pricing:read',
      'pricing:write',
      'subscription_accounts:read',
      'subscription_accounts:write',
    ];
    const user = userEvent.setup();

    renderApp('/models-and-endpoints?section=credentials_without_payload_readback');
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const allowedProvider = within(screen.getByRole('form', { name: 'Create' })).getByLabelText('Allowed provider');
    expect(allowedProvider).toHaveAttribute('role', 'combobox');
    expect(allowedProvider).toHaveAttribute('placeholder', 'Not set');
    cleanup();

    renderApp('/cost-tracking?section=margin_and_discount');
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    expect(within(screen.getByRole('form', { name: 'Create' })).getByLabelText('Provider')).toHaveAttribute('role', 'combobox');
    cleanup();

    renderApp('/cost-tracking?section=cost_estimator');
    expect(await screen.findByLabelText('Provider')).toHaveAttribute('role', 'combobox');
    cleanup();

    asked = [];
    renderApp('/usage?section=subscription_accounts');
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const subProvider = within(screen.getByRole('form', { name: 'Create' })).getByLabelText('Provider');
    expect(subProvider).not.toHaveAttribute('role', 'combobox');
    await user.click(subProvider);
    expect(asked.some((call) => call.path === '/admin/v1/meta/providers')).toBe(false);
  });
});
