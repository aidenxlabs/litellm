import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { renderApp, strictI18n } from '../../test/harness';
import { id, several } from '../specs/helpers';
import { bodyOf, documentOf, fieldsIn, prefill, rowBody } from './write';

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

/** What a form holds of a list. */
const held = (...entries: string[]) => JSON.stringify(entries);

describe('the entries of a list', () => {
  const texts = several('texts', 'long');
  const ODD = ['a, b', 'two\nlines', ' "quoted" '];

  it('go out one by one as they are, whatever is in them', () => {
    for (const method of ['POST', 'PUT'] as const) {
      expect(bodyOf({ method, path: '/x', fields: [texts] }, { texts: held(...ODD) }), method).toEqual({ texts: ODD });
    }
  });

  it('that are none are left out of what is new, and are what a PUT writes', () => {
    expect(bodyOf({ method: 'POST', path: '/x', fields: [texts] }, {})).toEqual({});
    expect(bodyOf({ method: 'PUT', path: '/x', fields: [texts] }, {})).toEqual({ texts: [] });
    expect(() => bodyOf({ method: 'POST', path: '/x', fields: [several('texts', 'long', true)] }, {})).toThrow('invalid field: texts');
  });

  it('are read from a row, and go back in a PATCH only when they were changed', () => {
    const form = { action: 'edit', submit: { method: 'PATCH', path: '/x', fields: [texts] } } as const;
    const before = prefill(form, { texts: ODD });
    expect(before).toEqual({ texts: held(...ODD) });
    expect(prefill(form, { texts: [] })).toEqual({ texts: '' });
    expect(rowBody(form, before, before, new Set())).toEqual({ body: undefined, kept: [] });
    expect(rowBody(form, before, { texts: held('a, b') }, new Set())).toEqual({ body: { texts: ['a, b'] }, kept: [] });
    expect(rowBody(form, before, { texts: '' }, new Set())).toEqual({ body: { texts: [] }, kept: [] });
  });

  it('are part of a document that is one value of a form', () => {
    const made = documentOf([texts], { texts: held(...ODD) });
    expect(JSON.parse(made)).toEqual({ texts: ODD });
    expect(fieldsIn([texts], made)).toEqual({ texts: held(...ODD) });
    expect(documentOf([texts], { texts: '' })).toBe('');
  });
});

describe('kit forms, gates and spend filters', () => {
  it('sends empty arrays for cleared list fields on PUT writes', () => {
    const built = bodyOf(
      {
        method: 'PUT',
        path: '/admin/v1/access-groups/{id}/members',
        fields: [id, several('model_group_ids', { ids: 'model_group' }), several('mcp_server_ids', { ids: 'mcp_server' })],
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
    const endpoint = { kind: 'url', base_url: 'https://api.openai.com/v1' };
    const held = { id: DEPLOYMENT, provider: 'openai', endpoint, upstream_model: 'gpt-5', credential_id: null, version: 3 };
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
            { id: 'openai', display_name: 'OpenAI', base_url: 'https://api.openai.com/v1', aliases: [] },
            { id: 'azure_openai', display_name: 'Azure OpenAI', base_url: null, aliases: ['azure'] },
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
    expect(await screen.findByRole('option', { name: /azure_openai/ })).toHaveTextContent('Azure OpenAI azure_openai, azure');
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(screen.getByRole('group', { name: 'Create' })).toBeInTheDocument();

    await user.click(within(form).getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /gpt-4o/ }));
    await user.click(providerField);
    await user.click(await screen.findByRole('option', { name: /azure_openai/ }));
    await user.type(within(form).getByLabelText('Address'), 'https://api.example.com');
    await user.type(within(form).getByLabelText('Upstream model'), 'gpt-4o');
    await user.click(within(form).getByRole('button', { name: 'Create' }));

    await waitFor(() =>
      expect(asked.find((call) => call.method === 'POST' && call.path === '/admin/v1/deployments')?.body).toMatchObject({
        group_id: GROUP,
        provider: 'azure_openai',
        endpoint: { kind: 'url', base_url: 'https://api.example.com' },
        upstream_model: 'gpt-4o',
      }),
    );

    await user.click(await screen.findByRole('button', { name: new RegExp(`Details.*${DEPLOYMENT}`) }));
    const saveForm = await screen.findByRole('form', { name: 'Save changes' });
    const editProvider = within(saveForm).getByLabelText('Provider');
    expect(editProvider).toHaveAttribute('role', 'combobox');
    await waitFor(() => expect(editProvider).toHaveValue('OpenAI'));
    await user.click(editProvider);
    await waitFor(() =>
      expect(within(within(saveForm).getByRole('listbox')).getAllByRole('option').map((el) => el.firstChild?.textContent)).toEqual(['Azure OpenAI', 'OpenAI']),
    );
    cleanup();

    renderApp('/models-and-endpoints?section=test_connection');
    const providerInputs = await screen.findAllByLabelText('Provider');
    expect(providerInputs[0]).toHaveAttribute('role', 'combobox');
  });

  it('offers the provider combobox on credential allowed_provider and cost-tracking forms, but not for a subscription account, which only one provider has', async () => {
    caller.permissions = [
      ...(caller.permissions ?? []),
      'credentials:write',
      'pricing:read',
      'pricing:write',
      'subscription_accounts:read',
      'subscription_accounts:write',
    ];
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: [] }));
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

/** What the gateway lists of its providers. */
const PROVIDERS = [
  { id: 'anthropic', display_name: 'Anthropic', base_url: 'https://api.anthropic.com', aliases: [] },
  { id: 'azure', display_name: 'Azure OpenAI', base_url: null, aliases: ['azure_text'] },
  { id: 'openai', display_name: 'OpenAI', base_url: 'https://api.openai.com/v1', aliases: ['aiohttp_openai'] },
  { id: 'openai_like', display_name: 'Any compatible server', base_url: null, aliases: [] },
];

/** Answers `path` with what `reply` makes, and everything else as before. */
function answer(path: string, reply: () => Response) {
  const prev = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const rest = await prev(input, init);
    return new URL(String(input), 'http://gateway.test').pathname === path ? reply() : rest;
  };
}

const sentTo = (method: string, path: string) =>
  asked.filter((call) => call.method === method && call.path === path).map((call) => call.body);

describe('a field that names a provider', () => {
  const ADJUSTMENTS = '/admin/v1/cost-adjustments';
  const FROM = `${new Date('2026-12-29T00:00').toISOString().slice(0, 19)}Z`;

  async function openForm(user: ReturnType<typeof userEvent.setup>) {
    caller.permissions = [...(caller.permissions ?? []), 'pricing:read', 'pricing:write'];
    renderApp('/cost-tracking?section=margin_and_discount');
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    fireEvent.change(form.getByLabelText('Effective from'), { target: { value: '2026-12-29T00:00' } });
    return { form, send: form.getByRole('button', { name: 'Create' }) };
  }
  const offered = () =>
    within(screen.getByRole('listbox', { name: 'Providers' })).queryAllByRole('option').map((option) => option.textContent);

  it('offers every provider of the gateway by its name', async () => {
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    const user = userEvent.setup();
    const { form, send } = await openForm(user);
    await user.click(await form.findByRole('combobox', { name: 'Provider' }));
    expect(offered()).toEqual(['Anthropic anthropic', 'Any compatible server openai_like', 'Azure OpenAI azure, azure_text', 'OpenAI openai, aiohttp_openai']);

    await user.click(screen.getByRole('option', { name: /^Azure OpenAI/ }));
    expect(form.getByLabelText('Provider')).toHaveValue('Azure OpenAI');
    await user.click(send);
    await waitFor(() => expect(sentTo('POST', ADJUSTMENTS)).toEqual([{ provider: 'azure', effective_from: FROM }]));
  });

  it('is searched by the name, the ID and any other name of a provider', async () => {
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    const user = userEvent.setup();
    const { form } = await openForm(user);
    const field = await form.findByRole('combobox', { name: 'Provider' });
    for (const [typed, found] of [
      ['anthro', ['Anthropic anthropic']],
      ['openai_l', ['Any compatible server openai_like']],
      ['aiohttp', ['OpenAI openai, aiohttp_openai']],
    ] as const) {
      await user.clear(field);
      await user.type(field, typed);
      expect(offered(), typed).toEqual(found);
    }
  });

  it('takes nothing for chosen while it is typed, and what was meant when the reader goes on', async () => {
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    const user = userEvent.setup();
    const { form, send } = await openForm(user);
    const field = await form.findByRole('combobox', { name: 'Provider' });
    await user.type(field, 'openai');
    // The ID of one provider is the start of another's.
    expect(field).toHaveValue('openai');
    await user.type(field, '_like');
    expect(field).toHaveValue('openai_like');
    await user.tab();
    expect(field).toHaveValue('Any compatible server');

    await user.clear(field);
    await user.type(field, 'azure_text');
    await user.tab();
    expect(field).toHaveValue('Azure OpenAI');
    await user.click(send);
    await waitFor(() => expect(sentTo('POST', ADJUSTMENTS)).toEqual([{ provider: 'azure', effective_from: FROM }]));
  });

  it('shows all of them again when what is chosen is changed', async () => {
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    const user = userEvent.setup();
    const { form } = await openForm(user);
    const field = await form.findByRole('combobox', { name: 'Provider' });
    await user.click(field);
    await user.click(screen.getByRole('option', { name: /^Anthropic/ }));
    await user.click(field);
    expect(offered()).toHaveLength(PROVIDERS.length);
  });

  it('sends no provider the gateway does not have', async () => {
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    const user = userEvent.setup();
    const { form, send } = await openForm(user);
    await user.type(await form.findByRole('combobox', { name: 'Provider' }), 'opnai');
    await user.click(send);
    expect(await form.findByRole('alert')).toHaveTextContent('Provider is not valid. Choose one from the list.');
    expect(sentTo('POST', ADJUSTMENTS)).toEqual([]);
  });

  it('is typed when the providers cannot be read', async () => {
    answer('/admin/v1/meta/providers', () => json({ error: { code: 'internal', message: 'no', details: null } }, 500));
    const user = userEvent.setup();
    const { form, send } = await openForm(user);
    await waitFor(() => expect(asked.some((call) => call.path === '/admin/v1/meta/providers')).toBe(true));
    await user.type(form.getByRole('textbox', { name: 'Provider' }), 'openai');
    await user.click(send);
    await waitFor(() => expect(sentTo('POST', ADJUSTMENTS)).toEqual([{ provider: 'openai', effective_from: FROM }]));
  });
});

describe('a field that names a model', () => {
  const PROFILES = '/admin/v1/router-profiles';
  const PROFILE = '01ARZ3NDEKTSV4RRFFQ69G5FE1';
  const MODELS = '/admin/v1/meta/models';
  const CATALOG: Readonly<Record<string, readonly string[]>> = {
    '': ['anthropic/claude-opus-5-6', 'gpt-5', 'openai/gpt-5-mini'],
    openai: ['gpt-5', 'gpt-5-mini'],
    anthropic: ['claude-opus-5-6'],
  };
  const GROUPS = [
    { id: '01ARZ3NDEKTSV4RRFFQ69G5FE2', name: 'chat', kind: 'exact', version: 1 },
    { id: '01ARZ3NDEKTSV4RRFFQ69G5FE3', name: 'openai/*', kind: 'wildcard', version: 1 },
    { id: '01ARZ3NDEKTSV4RRFFQ69G5FE4', name: 'by-task', kind: 'smart_router', version: 1 },
  ];
  const profile = { id: PROFILE, name: 'cheap', kind: 'quality', config: {}, default_target: 'chat', tags: [], version: 2 };

  beforeEach(() => {
    caller.permissions = [...(caller.permissions ?? []), 'models:write', 'pricing:read', 'pricing:write', 'router_profiles:read', 'router_profiles:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    answer('/admin/v1/model-groups', () => json({ items: GROUPS, next_cursor: null }));
    answer(MODELS, () => {
      const models = CATALOG[asked.at(-1)?.search.get('provider') ?? ''];
      return models === undefined ? json({ error: { code: 'validation_failed', message: 'no', details: null } }, 422) : json({ models });
    });
    answer(PROFILES, () => json({ items: [profile], next_cursor: null }));
    answer(`${PROFILES}/${PROFILE}`, () => {
      const reply = json(profile);
      reply.headers.set('etag', '"2"');
      return reply;
    });
  });

  const offered = () => {
    const list = screen.queryByRole('listbox');
    return list === null ? undefined : within(list).queryAllByRole('option').map((option) => option.textContent);
  };
  const readFor = () => asked.filter(({ path }) => path === MODELS).map(({ search }) => search.get('provider'));

  it('offers a router the groups that are one model, and takes another name too', async () => {
    const user = userEvent.setup();
    renderApp('/models-and-endpoints?section=smart_router_config_test_validate');
    const test = within(await screen.findByRole('form', { name: 'Test routing' }));
    await user.click(test.getByLabelText('Model'));
    await waitFor(() => expect(offered()).toEqual(['by-task']));
    await user.keyboard('{Escape}');

    const validate = within(screen.getByRole('form', { name: 'Validate' }));
    await user.click(validate.getByLabelText('Default target model group'));
    await waitFor(() => expect(offered()).toEqual(['chat']));
    await user.type(validate.getByLabelText('Default target model group'), 'not-made-yet');
    await user.tab();
    expect(validate.getByLabelText('Default target model group')).toHaveValue('not-made-yet');
  });

  it('is taken away from a router by saving it empty', async () => {
    const user = userEvent.setup();
    renderApp(`/models-and-endpoints?section=smart_router_config_test_validate&open=${PROFILE}`);
    const save = within(await screen.findByRole('form', { name: 'Save changes' }));
    await user.clear(save.getByLabelText('Default target model group'));
    await user.click(save.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(sentTo('PATCH', `${PROFILES}/${PROFILE}`)).toEqual([{ default_target: null }]));
    expect(screen.queryByText('Kept as it was: an empty field does not clear it.')).toBeNull();
  });

  it('offers the models of the provider that is chosen', async () => {
    const user = userEvent.setup();
    renderApp('/models-and-endpoints?section=group_and_deployment_crud_enable_disable');
    await user.click((await screen.findAllByRole('button', { name: 'Create' })).at(-1) as HTMLElement);
    const form = within(screen.getByRole('form', { name: 'Create' }));
    const model = form.getByLabelText('Upstream model');
    expect(model).not.toHaveAttribute('role');
    expect(model).toHaveAccessibleDescription('Choose a provider to see its models.');
    await user.click(model);
    expect(readFor()).toEqual([]);

    const choose = async (name: RegExp) => {
      const provider = await form.findByRole('combobox', { name: 'Provider' });
      await user.click(provider);
      await user.click(await screen.findByRole('option', { name }));
    };
    await choose(/^OpenAI/);
    await user.click(model);
    await waitFor(() => expect(offered()).toEqual(['gpt-5', 'gpt-5-mini']));
    await user.click(screen.getByRole('option', { name: 'gpt-5-mini' }));
    expect(model).toHaveValue('gpt-5-mini');
    await choose(/^Anthropic/);
    expect(model).toHaveValue('gpt-5-mini');
    await user.clear(model);
    await waitFor(() => expect(offered()).toEqual(['claude-opus-5-6']));
    expect(readFor()).toEqual(['openai', 'anthropic']);
  });

  it('offers every model of the catalog where no provider needs to be chosen', async () => {
    const user = userEvent.setup();
    renderApp('/cost-tracking?section=cost_estimator');
    const form = within(await screen.findByRole('form', { name: 'Estimate cost' }));
    await user.click(form.getByLabelText('Model'));
    await waitFor(() => expect(offered()).toEqual(CATALOG['']));
    await user.keyboard('{Escape}');
    await user.click(form.getByLabelText('Provider'));
    await user.click(await screen.findByRole('option', { name: /^OpenAI/ }));
    await user.click(form.getByLabelText('Model'));
    await waitFor(() => expect(offered()).toEqual(['gpt-5', 'gpt-5-mini']));
  });

  it('is typed when the models cannot be read', async () => {
    answer(MODELS, () => json({ error: { code: 'internal', message: 'boom', details: null } }, 500));
    const user = userEvent.setup();
    renderApp('/cost-tracking?section=cost_estimator');
    const model = within(await screen.findByRole('form', { name: 'Estimate cost' })).getByLabelText('Model');
    await user.click(model);
    await waitFor(() => expect(model).not.toHaveAttribute('role'));
    await user.type(model, 'gpt-5');
    expect(model).toHaveValue('gpt-5');
  });
});

describe('a limit policy that is asked for', () => {
  const PROJECTS = '/admin/v1/projects';
  const PROJECT = '01ARZ3NDEKTSV4RRFFQ69G5FE6';

  it('replaces the one there is, is not sent empty, and is taken away by saying so', async () => {
    const project = { id: PROJECT, name: 'search', version: 3 };
    caller.permissions = [...(caller.permissions ?? []), 'projects:read', 'projects:write', 'limits:write'];
    answer(PROJECTS, () => json({ items: [project], next_cursor: null }));
    answer(`${PROJECTS}/${PROJECT}`, () => {
      const reply = json(project);
      reply.headers.set('etag', '"3"');
      return reply;
    });
    const user = userEvent.setup();
    renderApp(`/projects?open=${PROJECT}`);
    const form = within(await screen.findByRole('form', { name: 'Replace limit policy' }));
    const save = form.getByRole('button', { name: 'Replace limit policy' });
    const sent = () => sentTo('PUT', `${PROJECTS}/${PROJECT}/limit-policy`);
    await user.click(save);
    expect(await form.findByRole('alert')).toHaveTextContent('Set at least one limit.');
    expect(sent()).toEqual([]);

    await user.type(form.getByLabelText('Budget'), '100');
    expect(form.queryByRole('alert')).toBeNull();
    await user.type(form.getByLabelText('Requests a minute'), '60');
    await user.click(save);
    await waitFor(() => expect(sent()).toEqual([{ policy: { budget: { hard_limit: '100', period: 'month' }, rate: { rpm: 60 } } }]));
    await waitFor(() => expect(save).toBeEnabled());
    await user.click(form.getByLabelText('Remove every limit'));
    await user.click(save);
    await waitFor(() => expect(sent().at(-1)).toEqual({ policy: null }));
  });

  it('is sent with the edit of a template only when it was changed', async () => {
    const TEMPLATES = '/admin/v1/limit-policy-templates';
    const TEMPLATE = '01ARZ3NDEKTSV4RRFFQ69G5FE7';
    // As the gateway writes a policy: every member is there, and what is not limited is null.
    const rate = { rpm: 60, tpm: null, tpm_basis: 'total', max_concurrency: null, tpd: null, enforce: 'always', count_cache_read: false };
    const policy = { budget: null, rate, resource_budgets: [], resource_rates: [] };
    const template = { id: TEMPLATE, name: 'standard', owner_org_id: null, policy, version: 1 };
    caller.permissions = [...(caller.permissions ?? []), 'limits:read', 'limits:write'];
    answer(TEMPLATES, () => json({ items: [template], next_cursor: null }));
    answer(`${TEMPLATES}/${TEMPLATE}`, () => {
      const reply = json(template);
      reply.headers.set('etag', '"1"');
      return reply;
    });
    const user = userEvent.setup();
    renderApp(`/budgets?open=${TEMPLATE}`);
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    const save = form.getByRole('button', { name: 'Save changes' });
    const sent = () => sentTo('PATCH', `${TEMPLATES}/${TEMPLATE}`);
    expect(form.getByLabelText('Requests a minute')).toHaveValue(60);
    await user.click(save);
    await form.findByText('Nothing to save');
    expect(sent()).toEqual([]);
    const name = form.getByLabelText('Name');
    await user.clear(name);
    await user.type(name, 'renamed');
    await user.click(save);
    await waitFor(() => expect(sent()).toEqual([{ name: 'renamed' }]));
  });
});

describe('an instant that is asked for', () => {
  const ADJUSTMENTS = '/admin/v1/cost-adjustments';
  const ADJUSTMENT = '01ARZ3NDEKTSV4RRFFQ69G5FE5';

  it('is left as it is, changed, and taken away', async () => {
    const adjustment = {
      id: ADJUSTMENT,
      margin: '0.1',
      effective_from: '2026-12-01T00:00:00.123456Z',
      effective_to: '2027-01-01T00:00:00Z',
      version: 4,
    };
    caller.permissions = [...(caller.permissions ?? []), 'pricing:read', 'pricing:write'];
    answer(ADJUSTMENTS, () => json({ items: [adjustment], next_cursor: null }));
    answer(`${ADJUSTMENTS}/${ADJUSTMENT}`, () => {
      const reply = json(adjustment);
      reply.headers.set('etag', '"4"');
      return reply;
    });
    const user = userEvent.setup();
    renderApp(`/cost-tracking?section=margin_and_discount&open=${ADJUSTMENT}`);
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    const save = form.getByRole('button', { name: 'Save changes' });
    await user.click(save);
    expect(await form.findByText('Nothing to save')).toBeInTheDocument();

    fireEvent.change(form.getByLabelText('Effective to'), { target: { value: '2027-02-01T10:00' } });
    await user.click(save);
    const moved = `${new Date('2027-02-01T10:00').toISOString().slice(0, 19)}Z`;
    await waitFor(() => expect(sentTo('PATCH', `${ADJUSTMENTS}/${ADJUSTMENT}`)).toEqual([{ effective_to: moved }]));
    await waitFor(() => expect(save).toBeEnabled());
    fireEvent.change(form.getByLabelText('Effective to'), { target: { value: '' } });
    await user.click(save);
    await waitFor(() => expect(sentTo('PATCH', `${ADJUSTMENTS}/${ADJUSTMENT}`).at(-1)).toEqual({ effective_to: null }));
  });
});

describe('the address of a deployment', () => {
  const DEPLOYMENTS = '/admin/v1/deployments';
  const GROUP = '01ARZ3NDEKTSV4RRFFQ69G5FC1';
  const DEPLOYMENT = '01ARZ3NDEKTSV4RRFFQ69G5FC2';
  const PAGE = '/models-and-endpoints?section=group_and_deployment_crud_enable_disable';
  const held = {
    id: DEPLOYMENT,
    model_group_id: GROUP,
    provider: 'anthropic',
    upstream_model: 'claude-opus-5-6',
    // As the gateway writes the address it was given.
    endpoint: { kind: 'url', base_url: 'https://api.anthropic.com/' },
    state: 'enabled',
    tags: [],
    version: 3,
  };

  beforeEach(() => {
    caller.permissions = [...(caller.permissions ?? []), 'models:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    answer('/admin/v1/model-groups', () => json({ items: [{ id: GROUP, name: 'chat', kind: 'exact', version: 1 }], next_cursor: null }));
    answer(DEPLOYMENTS, () => json({ items: [held], next_cursor: null }));
    answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => {
      const reply = json(held);
      reply.headers.set('etag', '"3"');
      return reply;
    });
  });

  type User = ReturnType<typeof userEvent.setup>;

  async function openForm(user: User) {
    renderApp(PAGE);
    const buttons = await screen.findAllByRole('button', { name: 'Create' });
    await user.click(buttons.at(-1) as HTMLElement);
    return within(screen.getByRole('form', { name: 'Create' }));
  }
  type Form = Awaited<ReturnType<typeof openForm>>;

  async function choose(user: User, form: Form, name: RegExp) {
    const field = await form.findByRole('combobox', { name: 'Provider' });
    await user.clear(field);
    await user.click(field);
    await user.click(await screen.findByRole('option', { name }));
  }

  async function fillRest(user: User, form: Form) {
    await user.click(form.getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /^chat/ }));
    await user.type(form.getByLabelText('Upstream model'), 'gpt-5');
  }

  it('comes with the provider until the reader writes another', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Anthropic/);
    const address = form.getByRole('textbox', { name: 'Address' });
    expect(address).toHaveValue('https://api.anthropic.com');
    await choose(user, form, /^OpenAI/);
    expect(address).toHaveValue('https://api.openai.com/v1');

    await user.clear(address);
    await user.type(address, 'https://proxy.example/v1');
    await choose(user, form, /^Anthropic/);
    expect(address).toHaveValue('https://proxy.example/v1');

    await fillRest(user, form);
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() =>
      expect(sentTo('POST', DEPLOYMENTS)).toEqual([
        { group_id: GROUP, provider: 'anthropic', endpoint: { kind: 'url', base_url: 'https://proxy.example/v1' }, upstream_model: 'gpt-5' },
      ]),
    );
  });

  it('is asked for where a provider has none that everybody calls', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^OpenAI/);
    expect(form.queryByText(/has no address/)).toBeNull();
    await choose(user, form, /^Azure OpenAI/);
    const address = form.getByRole('textbox', { name: 'Address' });
    expect(address).toHaveValue('');
    expect(address).toBeRequired();
    expect(address).toHaveAccessibleDescription('Azure OpenAI has no address that everybody calls: enter your own.');
  });

  it('can be a Kubernetes service, of which only what is filled in is sent', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Any compatible server/);
    await user.selectOptions(form.getByLabelText('Address type'), 'Kubernetes service');
    expect(form.queryByRole('textbox', { name: 'Address' })).toBeNull();
    await user.selectOptions(form.getByLabelText('Protocol'), 'HTTP');
    await user.type(form.getByLabelText('Service host'), 'vllm.models.svc.cluster.local');
    await user.type(form.getByLabelText('Port'), '8000');
    await user.type(form.getByLabelText('Allowed networks'), '10.0.0.0/8{Enter}10.1.0.0/16');
    expect(form.getByLabelText('Path prefix')).not.toBeRequired();
    // Another provider takes nothing of it away.
    await choose(user, form, /^OpenAI/);
    await fillRest(user, form);
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() =>
      expect(sentTo('POST', DEPLOYMENTS)).toEqual([
        {
          group_id: GROUP,
          provider: 'openai',
          endpoint: {
            kind: 'k8s_service',
            scheme: 'http',
            service_host: 'vllm.models.svc.cluster.local',
            port: 8000,
            allowed_cidrs: ['10.0.0.0/8', '10.1.0.0/16'],
          },
          upstream_model: 'gpt-5',
        },
      ]),
    );
  });

  it('is only a URL for the administrator of an organization, whose deployments cannot name a service', async () => {
    caller.grants = [{ role: 'org_admin', scope: { type: 'org', id: ORG } }];
    const user = userEvent.setup();
    const form = await openForm(user);
    expect(await form.findByRole('textbox', { name: 'Address' })).toBeInTheDocument();
    expect(form.queryByLabelText('Address type')).toBeNull();
  });

  async function openRow(user: User) {
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
    return within(await screen.findByRole('form', { name: 'Save changes' }));
  }
  const saved = () => sentTo('PATCH', `${DEPLOYMENTS}/${DEPLOYMENT}`);

  it('can be changed later', async () => {
    const user = userEvent.setup();
    const form = await openRow(user);
    const address = form.getByRole('textbox', { name: 'Address' });
    expect(address).toHaveValue('https://api.anthropic.com/');
    await user.clear(address);
    await user.type(address, 'https://proxy.example');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(saved()).toEqual([{ endpoint: { kind: 'url', base_url: 'https://proxy.example' } }]));
  });

  it('goes along when the provider is changed later, and is asked for where the new one has none', async () => {
    const user = userEvent.setup();
    const form = await openRow(user);
    await choose(user, form, /^Azure OpenAI/);
    expect(form.getByRole('textbox', { name: 'Address' })).toHaveValue('');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(saved()).toEqual([]);
    await choose(user, form, /^OpenAI/);
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(saved()).toEqual([{ provider: 'openai', endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' } }]));
  });
});

describe('the payload of a credential', () => {
  const CREDENTIALS = '/admin/v1/credentials';
  const CREDENTIAL = '01ARZ3NDEKTSV4RRFFQ69G5FD1';
  const PAGE = '/models-and-endpoints?section=credentials_without_payload_readback';
  const field = (name: string, rest: object = {}) => ({ name, input: 'text', required: true, secret: false, options: [], only_with: null, ...rest });
  const KINDS = [
    { kind: 'api_key', needs_origins: false, fields: [field('api_key', { secret: true })] },
    { kind: 'gcp_service_account', needs_origins: false, fields: [field('service_account_json', { input: 'long', required: false, secret: true })] },
    {
      kind: 'azure_client_secret',
      needs_origins: false,
      fields: [
        field('tenant_id'),
        field('client_id'),
        field('client_secret', { secret: true }),
        field('cloud', { input: 'choice', required: false, options: ['public', 'us_government', 'china'] }),
      ],
    },
    {
      kind: 'workload_identity',
      needs_origins: false,
      fields: [
        field('provider', { input: 'choice', options: ['anthropic', 'openai'] }),
        field('organization_id', { only_with: { field: 'provider', option: 'anthropic' } }),
        field('identity_provider_id', { only_with: { field: 'provider', option: 'openai' } }),
        field('key_id'),
      ],
    },
    { kind: 'integration_secret', needs_origins: true, fields: [field('values', { input: 'pairs', secret: true })] },
    { kind: 'oauth_device', needs_origins: false, fields: [field('client_id'), field('token_endpoint'), field('scopes', { input: 'list' })] },
  ];

  beforeEach(() => {
    caller.permissions = [...(caller.permissions ?? []), 'credentials:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: PROVIDERS }));
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS }));
  });

  type User = ReturnType<typeof userEvent.setup>;

  async function openForm(user: User, kind?: string) {
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    await user.type(form.getByLabelText('Name'), 'main');
    if (kind !== undefined) await user.selectOptions(form.getByLabelText('Kind'), kind);
    return form;
  }
  const send = async (user: User, form: Awaited<ReturnType<typeof openForm>>) => user.click(form.getByRole('button', { name: 'Create' }));
  const payloads = () => sentTo('POST', CREDENTIALS).map((body) => (body as { payload: unknown }).payload);

  it('has the fields of the kind that is chosen, and hides what is secret', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    expect(form.getByText('Choose a kind first.')).toBeInTheDocument();
    await user.selectOptions(form.getByLabelText('Kind'), 'azure_client_secret');
    await user.type(await form.findByLabelText('Tenant ID'), 't-1');
    await user.type(form.getByLabelText('Client ID'), 'c-1');
    const secret = form.getByLabelText('Client secret');
    expect(secret).toHaveAttribute('type', 'password');
    expect(secret).toBeRequired();
    expect(form.getByLabelText('Cloud')).not.toBeRequired();
    await user.type(secret, 'shh');
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ tenant_id: 't-1', client_id: 'c-1', client_secret: 'shh' }]));
  });

  it('keeps the lines of a secret that has several', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'gcp_service_account');
    const file = '{\n  "type": "service_account"\n}\n';
    const box = await form.findByLabelText('Service account file (JSON)');
    expect(box).toHaveClass('masked');
    await user.click(box);
    await user.paste(file);
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ service_account_json: file }]));
  });

  it('can be empty where the gateway then goes by the identity of its host', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'gcp_service_account');
    const host = await form.findByRole('checkbox', { name: /identity of the host/ });
    // Nothing filled in is no choice of that identity.
    await send(user, form);
    expect(await form.findByRole('alert')).toHaveTextContent('Payload (never shown again) is not valid.');
    expect(payloads()).toEqual([]);
    await user.click(host);
    expect(form.queryByLabelText('Service account file (JSON)')).toBeNull();
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{}]));
  });

  it('takes the entries of a list one by one', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'oauth_device');
    await user.type(await form.findByLabelText('Client ID'), 'c-1');
    await user.type(form.getByLabelText('Token endpoint (URL)'), 'https://auth.test/token');
    const scopes = form.getByLabelText('Scopes');
    expect(scopes).toBeRequired();
    await user.type(scopes, 'openid profile{Enter}');
    await user.type(scopes, 'offline_access');
    await send(user, form);
    await waitFor(() =>
      expect(payloads()).toEqual([
        { client_id: 'c-1', token_endpoint: 'https://auth.test/token', scopes: ['openid profile', 'offline_access'] },
      ]),
    );
  });

  it('forgets what was filled in for another kind', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'api_key');
    await user.type(await form.findByLabelText('API key'), 'sk-1');
    await user.selectOptions(form.getByLabelText('Kind'), 'azure_client_secret');
    await user.selectOptions(form.getByLabelText('Kind'), 'api_key');
    expect(form.getByLabelText('API key')).toHaveValue('');
    await send(user, form);
    expect(payloads()).toEqual([]);
  });

  it('asks for what goes with a choice, and sends nothing of another', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'workload_identity');
    const provider = await form.findByLabelText('Identity for');
    expect(form.queryByLabelText('Organization ID at the provider')).toBeNull();
    await user.selectOptions(provider, 'anthropic');
    await user.type(form.getByLabelText('Organization ID at the provider'), 'org-1');
    expect(form.queryByLabelText('Identity provider ID')).toBeNull();
    await user.selectOptions(provider, 'openai');
    expect(form.queryByLabelText('Organization ID at the provider')).toBeNull();
    await user.type(form.getByLabelText('Identity provider ID'), 'idp-1');
    // It is no key of the gateway, for all that it is called so.
    const key = form.getByRole('textbox', { name: 'Key ID' });
    await user.type(key, 'k-1');
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ provider: 'openai', identity_provider_id: 'idp-1', key_id: 'k-1' }]));
  });

  it('offers no identity of the host to the administrator of an organization', async () => {
    caller.grants = [{ role: 'org_admin', scope: { type: 'org', id: ORG } }];
    const user = userEvent.setup();
    const form = await openForm(user, 'gcp_service_account');
    expect(await form.findByLabelText('Service account file (JSON)')).toBeInTheDocument();
    expect(form.queryByRole('checkbox', { name: /identity of the host/ })).toBeNull();
  });

  it('takes several secrets by their names, and says that they need an origin', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'integration_secret');
    await user.type(await form.findByLabelText('Secret name'), 'api_key');
    await user.type(form.getByLabelText('Secret value'), 'one');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    const second = within(form.getByRole('group', { name: 'Secret 2' }));
    await user.type(second.getByLabelText('Secret name'), 'app_key');
    await user.type(second.getByLabelText('Secret value'), 'two');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    await user.click(within(form.getByRole('group', { name: 'Secret 3' })).getByRole('button', { name: 'Remove' }));
    expect(form.getByText(/Allowed origins/, { selector: 'p' })).toBeInTheDocument();
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ values: { api_key: 'one', app_key: 'two' } }]));
  });

  it('takes no two secrets by one name', async () => {
    const user = userEvent.setup();
    const form = await openForm(user, 'integration_secret');
    await user.type(await form.findByLabelText('Secret name'), 'api_key');
    await user.type(form.getByLabelText('Secret value'), 'one');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    const second = within(form.getByRole('group', { name: 'Secret 2' }));
    await user.type(second.getByLabelText('Secret name'), 'api_key');
    await user.type(second.getByLabelText('Secret value'), 'two');
    expect(second.getByLabelText('Secret name')).toHaveAttribute('aria-invalid', 'true');
    await send(user, form);
    expect(payloads()).toEqual([]);
    await user.type(second.getByLabelText('Secret name'), '_2');
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ values: { api_key: 'one', api_key_2: 'two' } }]));
  });

  it('is replaced by the fields of its kind', async () => {
    const held = { id: CREDENTIAL, name: 'azure', kind: 'azure_client_secret', allowed_origins: [], version: 2 };
    answer(CREDENTIALS, () => json({ items: [held], next_cursor: null }));
    answer(`${CREDENTIALS}/${CREDENTIAL}`, () => json(held));
    const user = userEvent.setup();
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details azure ${CREDENTIAL}` }));
    const form = within(await screen.findByRole('form', { name: 'Replace payload' }));
    await user.type(await form.findByLabelText('Tenant ID'), 't-2');
    await user.type(form.getByLabelText('Client ID'), 'c-2');
    await user.type(form.getByLabelText('Client secret'), 'shh');
    await user.selectOptions(form.getByLabelText('Cloud'), 'china');
    await user.click(form.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() =>
      expect(sentTo('PATCH', `${CREDENTIALS}/${CREDENTIAL}`)).toEqual([
        { payload: { tenant_id: 't-2', client_id: 'c-2', client_secret: 'shh', cloud: 'china' } },
      ]),
    );
    expect(form.getByLabelText('Client secret')).toHaveValue('');
  });

  it('is written as JSON, unseen, when the kinds cannot be read', async () => {
    answer('/admin/v1/meta/credential-kinds', () => json({ error: { code: 'internal', message: 'no', details: null } }, 500));
    const user = userEvent.setup();
    const form = await openForm(user, 'api_key');
    const box = await form.findByLabelText('Payload (never shown again)');
    expect(box).toHaveClass('masked');
    await user.click(box);
    await user.paste('{"api_key":');
    await send(user, form);
    expect(await form.findByRole('alert')).toHaveTextContent('Payload (never shown again) is not valid.');
    await user.click(box);
    await user.paste('"sk-1"}');
    await send(user, form);
    await waitFor(() => expect(payloads()).toEqual([{ api_key: 'sk-1' }]));
  });
});
