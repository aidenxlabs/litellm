import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import type { ComponentProps } from 'react';
import { RouterProvider, createMemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { AuthProvider, useAuth } from '../../auth/AuthProvider';
import { renderApp, strictI18n } from '../../test/harness';
import { endpoint, id, payload, several, text } from '../specs/helpers';
import { firstMistake } from './FormOrJson';
import { FieldInput, WriteForm } from './Panels';
import type { Field, Submit } from './types';
import { bodyOf, documentOf, fieldsIn, prefill, rowBody } from './write';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const AGENT = '01ARZ3NDEKTSV4RRFFQ69G5FA3';

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

const live = runtime.fetch;

let caller: Me;
let asked: { method: string; path: string; search: URLSearchParams; body: unknown; ifMatch: string | null; key: string | null }[];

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
    const headers = new Headers(init?.headers);
    asked.push({ method, path: url.pathname, search: url.searchParams, body, ifMatch: headers.get('if-match'), key: headers.get('idempotency-key') });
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
            providerOf('openai', 'OpenAI', { base_url: 'https://api.openai.com/v1' }),
            providerOf('azure_openai', 'Azure OpenAI', { aliases: ['azure'] }),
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
    const allowedProvider = within(screen.getByRole('form', { name: 'Create' })).getByLabelText('Provider');
    expect(allowedProvider).toHaveAttribute('role', 'combobox');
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

const offer = (kind: string, rest: object = {}) => ({ kind, access_token: false, choices: {}, ...rest });
/** A provider as the gateway describes it: one that takes a key and has no parameters, but for the `rest`. */
const providerOf = (id: string, display_name: string, rest: object = {}) => ({
  id,
  display_name,
  base_url: null,
  aliases: [],
  credentials: [offer('api_key')],
  deployment_fields: [],
  caller_credential: 'deployment',
  ...rest,
});

/** What the gateway lists of its providers. */
const PROVIDERS = [
  providerOf('anthropic', 'Anthropic', { base_url: 'https://api.anthropic.com' }),
  providerOf('azure', 'Azure OpenAI', { aliases: ['azure_text'] }),
  providerOf('openai', 'OpenAI', { base_url: 'https://api.openai.com/v1', aliases: ['aiohttp_openai'] }),
  providerOf('openai_like', 'Any compatible server'),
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

/** The providers in `data` as a form has them once they are read. */
const listed = (data: readonly object[]) => ({ status: 'ready', data }) as ComponentProps<typeof FieldInput>['providers'];

/** The control of `field` in a form that has `start` in it. `put` is what the reader wrote as JSON meanwhile, there and
 * `beside` it: the control is not on show then, and comes back with that. */
async function renderControl(
  field: Field,
  start: string,
  rest: Omit<ComponentProps<typeof FieldInput>, 'field' | 'value' | 'onChange' | 'invalid' | 'host' | 'onHost'> = {},
) {
  let now = start;
  let set: (value: string) => void = () => undefined;
  let show: (on: boolean) => void = () => undefined;
  let { beside = {} } = rest;
  function Held() {
    const { status } = useAuth();
    const [value, setValue] = useState(start);
    const [host, setHost] = useState(false);
    const [shown, setShown] = useState(true);
    [now, set, show] = [value, setValue, setShown];
    if (status !== 'authenticated') return null;
    return (
      <form aria-label="One">
        {shown ? <FieldInput field={field} value={value} onChange={setValue} invalid={false} host={host} onHost={setHost} {...rest} beside={beside} /> : null}
      </form>
    );
  }
  const element = (
    <AuthProvider>
      <Held />
    </AuthProvider>
  );
  render(<RouterProvider router={createMemoryRouter([{ path: '*', element }])} />);
  const form = await screen.findByRole<HTMLFormElement>('form', { name: 'One' });
  return {
    form,
    held: () => (now === '' ? '' : (JSON.parse(now) as unknown)),
    put: (value: string, others: typeof beside = beside) => {
      act(() => show(false));
      act(() => {
        beside = others;
        set(value);
        show(true);
      });
    },
  };
}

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
  // As the gateway writes a service that was given no more than it has to be: with everything that it is by default.
  const service = {
    kind: 'k8s_service',
    scheme: 'http',
    service_host: 'vllm.models.svc',
    port: 8000,
    path_prefix: '',
    selection: 'round_robin',
    refresh_secs: 5,
    idle_evict_secs: 300,
    dns_timeout_ms: 2000,
    allowed_cidrs: ['10.0.0.0/8'],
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

  it('an_address_keeps_what_it_has_no_control_for', async () => {
    const user = userEvent.setup();
    const ofOpenAi = { providers: listed(PROVIDERS), beside: { provider: 'openai' } };
    const { form, held: address, put } = await renderControl(
      endpoint,
      '{"kind":"url","base_url":"https://own.test","port":8000,"x":1}',
      ofOpenAi,
    );
    const one = within(form);
    const kind = (name: string) => user.selectOptions(one.getByLabelText('Address type'), name);
    await user.type(one.getByRole('textbox', { name: 'Address' }), '/v1');
    expect(address()).toEqual({ kind: 'url', base_url: 'https://own.test/v1', port: 8000, x: 1 });
    await user.clear(one.getByRole('textbox', { name: 'Address' }));
    expect(address()).toEqual({ kind: 'url', port: 8000, x: 1 });

    // What goes with a service goes into its fields once it is one.
    await kind('Kubernetes service');
    expect(address()).toEqual({ kind: 'k8s_service', port: 8000, x: 1 });
    expect(one.getByLabelText('Port')).toHaveValue(8000);
    await user.type(one.getByLabelText('Service host'), 'vllm');
    await user.clear(one.getByLabelText('Port'));
    expect(address()).toEqual({ kind: 'k8s_service', service_host: 'vllm', x: 1 });
    await kind('URL');
    expect(address()).toEqual({ kind: 'url', base_url: 'https://api.openai.com/v1', x: 1 });

    // So does an address that was written beside a service.
    put('{"kind":"k8s_service","service_host":"vllm","base_url":"https://own.test","x":1}');
    await kind('URL');
    expect(address()).toEqual({ kind: 'url', base_url: 'https://own.test', x: 1 });

    put('{"kind":"url","base_url":"https://api.openai.com/v1"}');
    await kind('Kubernetes service');
    expect(address()).toEqual({ kind: 'k8s_service' });
    await kind('URL');
    expect(address()).toEqual({ kind: 'url', base_url: 'https://api.openai.com/v1' });
  });

  it('another_type_of_address_takes_nothing_of_the_one_before_along', async () => {
    const user = userEvent.setup();
    // The gateway refuses an address with a member of the other type, also one that is blank.
    answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => json({ ...held, endpoint: service }));
    const form = await openRow(user);
    await user.selectOptions(form.getByLabelText('Address type'), 'URL');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(saved()).toEqual([{ endpoint: { kind: 'url', base_url: 'https://api.anthropic.com' } }]));
    cleanup();

    const ofOpenAi = { providers: listed(PROVIDERS), beside: { provider: 'openai' } };
    const { form: one, held: address, put } = await renderControl(endpoint, JSON.stringify(held.endpoint), ofOpenAi);
    const kind = (name: string) => user.selectOptions(within(one).getByLabelText('Address type'), name);
    await kind('Kubernetes service');
    expect(address()).toEqual({ kind: 'k8s_service' });
    for (const base_url of [null, '', ' ']) {
      put(JSON.stringify({ kind: 'url', base_url, x: 1 }));
      await kind('Kubernetes service');
      expect(address()).toEqual({ kind: 'k8s_service', x: 1 });
    }
    // What is blank stays while its control does.
    put(JSON.stringify(service));
    await user.type(within(one).getByLabelText('Service host'), '.local');
    expect(address()).toEqual({ ...service, service_host: 'vllm.models.svc.local' });
    await kind('URL');
    expect(address()).toEqual({ kind: 'url', base_url: 'https://api.openai.com/v1' });
  });

  it('another_provider_takes_its_address_along_and_nothing_else', async () => {
    const user = userEvent.setup();
    /** What is saved of a deployment at `address` once it is one of OpenAI. */
    async function moved(address: object) {
      answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => json({ ...held, endpoint: address }));
      const form = await openRow(user);
      await choose(user, form, /^OpenAI/);
      const before = saved().length;
      await user.click(form.getByRole('button', { name: 'Save changes' }));
      await waitFor(() => expect(saved()).toHaveLength(before + 1));
      cleanup();
      return saved().at(-1);
    }
    expect(await moved({ kind: 'url', base_url: 'https://api.anthropic.com/', x: 1 })).toEqual({
      provider: 'openai',
      endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1', x: 1 },
    });
    // An address that is not filled in is none that the reader wrote.
    expect(await moved({ kind: 'url', x: 1 })).toEqual({
      provider: 'openai',
      endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1', x: 1 },
    });
    // A service stays one, whatever is written beside it.
    expect(await moved({ ...service, base_url: 'https://api.anthropic.com/' })).toEqual({ provider: 'openai' });
  });
});

describe('a credential', () => {
  const CREDENTIALS = '/admin/v1/credentials';
  const CREDENTIAL = '01ARZ3NDEKTSV4RRFFQ69G5FD1';
  const PAGE = '/models-and-endpoints?section=credentials_without_payload_readback';
  const SCOPES = ['GIGACHAT_API_PERS', 'GIGACHAT_API_B2B', 'GIGACHAT_API_CORP'];
  const OFFERS = [
    providerOf('anthropic', 'Anthropic', {
      credentials: [offer('api_key'), offer('workload_identity', { choices: { provider: ['anthropic'] } })],
    }),
    providerOf('bedrock', 'Amazon Bedrock', { credentials: [offer('aws'), offer('api_key', { access_token: true })] }),
    providerOf('chatgpt', 'ChatGPT', { credentials: [offer('oauth_device')], caller_credential: 'personal_connection' }),
    providerOf('gigachat', 'GigaChat', {
      credentials: [offer('oauth_client_credentials', { choices: { scope: SCOPES } }), offer('api_key', { access_token: true })],
    }),
    providerOf('microsoft_365_copilot', 'Microsoft 365 Copilot', { credentials: [], caller_credential: 'delegated_oauth' }),
    providerOf('petals', 'Petals', { credentials: [] }),
    providerOf('vertex_ai', 'Google Vertex AI', { credentials: [offer('gcp_service_account')] }),
    providerOf('watsonx', 'IBM watsonx.ai', { credentials: [offer('ibm_iam'), offer('api_key', { access_token: true })] }),
  ];
  const field = (name: string, rest: object = {}) => ({ name, input: 'text', need: 'required', secret: false, options: [], only_with: null, ...rest });
  const kindOf = (kind: string, fields: object[], rest: object = {}) => ({
    kind,
    creatable: true,
    gateway_only: false,
    general: false,
    needs_origins: false,
    fields,
    ...rest,
  });
  const KINDS = [
    kindOf('api_key', [field('api_key', { secret: true })], { general: true }),
    kindOf(
      'aws',
      [
        field('access_key_id', { need: 'own_identity' }),
        field('secret_access_key', { need: 'own_identity', secret: true }),
        field('session_token', { need: 'optional', secret: true }),
        field('role_arn', { need: 'optional' }),
        field('external_id', { need: 'optional' }),
      ],
      { general: true },
    ),
    kindOf('gcp_service_account', [field('service_account_json', { input: 'long', need: 'own_identity', secret: true })]),
    kindOf('azure_client_secret', [
      field('tenant_id'),
      field('client_id'),
      field('client_secret', { secret: true }),
      field('cloud', { input: 'choice', need: 'optional', options: ['public', 'us_government', 'china'] }),
    ]),
    kindOf('oauth_device', [field('client_id'), field('token_endpoint'), field('scopes', { input: 'list' })], { creatable: false }),
    kindOf(
      'oauth_client_credentials',
      [field('token_endpoint'), field('client_id'), field('client_secret', { secret: true }), field('scope', { need: 'optional' })],
      { general: true },
    ),
    kindOf('ibm_iam', [field('api_key', { secret: true })]),
    kindOf(
      'workload_identity',
      [
        field('provider', { input: 'choice', options: ['anthropic', 'openai'] }),
        field('organization_id', { only_with: { field: 'provider', option: 'anthropic' } }),
        field('identity_provider_id', { only_with: { field: 'provider', option: 'openai' } }),
        field('key_id'),
      ],
      { gateway_only: true },
    ),
    kindOf('integration_secret', [field('values', { input: 'pairs', secret: true })], { general: true, needs_origins: true }),
    kindOf('webhook_url', [field('url', { secret: true })], { general: true, needs_origins: true }),
  ];

  beforeEach(() => {
    caller.permissions = [...(caller.permissions ?? []), 'credentials:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: OFFERS }));
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS }));
  });

  type User = ReturnType<typeof userEvent.setup>;

  async function openForm(user: User) {
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    await form.findByRole('group', { name: 'Authentication' });
    return form;
  }
  type Form = Awaited<ReturnType<typeof openForm>>;

  async function choose(user: User, form: Form, name: RegExp) {
    const box = form.getByRole('combobox', { name: 'Provider' });
    await user.clear(box);
    await user.click(box);
    await user.click(await screen.findByRole('option', { name }));
  }
  const ways = (form: Form) => form.queryAllByRole('radio').map((radio) => (radio as HTMLInputElement).labels?.[0]?.textContent);
  const way = async (user: User, form: Form, name: string) => user.click(await form.findByRole('radio', { name }));
  const call = async (user: User, form: Form) => user.type(form.getByLabelText('Name'), 'main');
  const send = async (user: User, form: Form) => user.click(form.getByRole('button', { name: 'Create' }));
  const made = () => sentTo('POST', CREDENTIALS);
  const SERVICE_ACCOUNT = 'Service account file (JSON)';
  const HOST = /identity of the host/;

  it('is asked for as its provider takes it', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^IBM watsonx.ai/);
    expect(form.getByText('This credential works with IBM watsonx.ai only.')).toBeInTheDocument();
    expect(ways(form)).toEqual(['IBM IAM', 'API key']);

    // The key of the console is no token that is sent as it is.
    await way(user, form, 'API key');
    expect(form.getByLabelText('API key', { selector: 'input[type=password]' })).toHaveAccessibleDescription(/^Enter an access token/);
    await way(user, form, 'IBM IAM');
    const key = form.getByLabelText('API key', { selector: 'input[type=password]' });
    expect(key).not.toHaveAccessibleDescription();
    expect(key).toBeRequired();
    await user.type(key, 'ibm-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ allowed_provider: 'watsonx', kind: 'ibm_iam', payload: { api_key: 'ibm-1' }, name: 'main' }]));
  });

  it('has nothing to choose where its provider takes one kind', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Google Vertex AI/);
    expect(form.queryByRole('group', { name: 'Authentication' })).toBeNull();
    const file = '{\n  "type": "service_account"\n}\n';
    const box = form.getByLabelText(SERVICE_ACCOUNT);
    expect(box).toHaveClass('masked');
    await call(user, form);
    // It is asked for until the host is to stand for it.
    await send(user, form);
    expect(box).toBeRequired();
    expect(made()).toEqual([]);
    await user.click(box);
    await user.paste(file);
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        { allowed_provider: 'vertex_ai', kind: 'gcp_service_account', payload: { service_account_json: file }, name: 'main' },
      ]),
    );
  });

  it('is one for something else where it names no provider', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    expect(form.getByRole('combobox', { name: 'Provider' })).toHaveAttribute('placeholder', 'Something else (a search tool, MCP, an alert)');
    expect(ways(form)).toEqual(['API key', 'AWS', 'OAuth client credentials', 'Integration secret', 'Webhook URL']);
    expect(form.getByText('Choose the authentication first.')).toBeInTheDocument();
    await call(user, form);
    await send(user, form);
    expect(made()).toEqual([]);
    await way(user, form, 'API key');
    await user.type(form.getByLabelText('API key', { selector: 'input[type=password]' }), 'tvly-1');
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ kind: 'api_key', payload: { api_key: 'tvly-1' }, name: 'main' }]));
  });

  it('is not made where a provider takes none, and says why', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    for (const [name, why] of [
      [/^Petals/, 'Petals needs no credential.'],
      [/^ChatGPT/, 'Each user connects their own ChatGPT account. The connection is not set up here.'],
      [/^Microsoft 365/, 'Microsoft 365 Copilot is called with the authorization of whoever calls it, so no credential is kept.'],
    ] as const) {
      await choose(user, form, name);
      expect(form.getByText(why)).toBeInTheDocument();
      expect(form.queryByRole('button', { name: 'Create' })).toBeNull();
      expect(form.queryByLabelText('Name')).toBeNull();
      expect(ways(form)).toEqual([]);
    }
    await choose(user, form, /^Anthropic/);
    expect(form.getByRole('button', { name: 'Create' })).toBeEnabled();
  });

  it('is asked nothing that its provider settles', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Anthropic/);
    await way(user, form, 'Workload identity');
    expect(form.queryByLabelText('Identity for')).toBeNull();
    expect(form.queryByLabelText('Identity provider ID')).toBeNull();
    await user.type(form.getByLabelText('Organization ID at the provider'), 'org-1');
    // It is no key of the gateway, for all that it is called so.
    await user.type(form.getByRole('textbox', { name: 'Key ID' }), 'k-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        {
          allowed_provider: 'anthropic',
          kind: 'workload_identity',
          payload: { provider: 'anthropic', organization_id: 'org-1', key_id: 'k-1' },
          name: 'main',
        },
      ]),
    );
  });

  it('chooses out of what its provider takes for a field', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^GigaChat/);
    await way(user, form, 'OAuth client credentials');
    await user.type(form.getByLabelText('Token endpoint (URL)'), 'https://auth.giga.test/oauth');
    await user.type(form.getByLabelText('Client ID'), 'c-1');
    await user.type(form.getByLabelText('Client secret'), 'shh');
    const scope = form.getByLabelText('Scope');
    expect(within(scope).getAllByRole('option').map((option) => (option as HTMLOptionElement).value)).toEqual(['', ...SCOPES]);
    await user.selectOptions(scope, 'GIGACHAT_API_B2B');
    await call(user, form);
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        {
          allowed_provider: 'gigachat',
          kind: 'oauth_client_credentials',
          payload: { token_endpoint: 'https://auth.giga.test/oauth', client_id: 'c-1', client_secret: 'shh', scope: 'GIGACHAT_API_B2B' },
          name: 'main',
        },
      ]),
    );
  });

  it('can be the identity of the host, with what goes along with that', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await way(user, form, 'AWS');
    expect(form.getByLabelText('Access key ID')).toBeRequired();
    await user.click(form.getByRole('checkbox', { name: HOST }));
    expect(form.queryByLabelText('Access key ID')).toBeNull();
    expect(form.queryByLabelText('Secret access key')).toBeNull();
    await call(user, form);
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ kind: 'aws', payload: {}, name: 'main' }]));

    // The form starts anew, and so does what stands for the keys.
    await way(user, form, 'AWS');
    expect(form.getByRole('checkbox', { name: HOST })).not.toBeChecked();
    await user.click(form.getByRole('checkbox', { name: HOST }));
    await user.type(form.getByLabelText('Role to assume (ARN)'), 'arn:aws:iam::1:role/r');
    expect(form.getByRole('checkbox', { name: HOST })).toBeChecked();
    await call(user, form);
    await send(user, form);
    await waitFor(() => expect(made().at(-1)).toEqual({ kind: 'aws', payload: { role_arn: 'arn:aws:iam::1:role/r' }, name: 'main' }));
  });

  it('is asked for as an organization can have it, where one owns it', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    const owner = form.getByLabelText('Owning organization');
    const own = async () => {
      await user.click(owner);
      await user.paste(ORG);
    };
    await choose(user, form, /^Anthropic/);
    await way(user, form, 'Workload identity');
    await user.type(form.getByRole('textbox', { name: 'Key ID' }), 'k-1');
    await own();
    // One way is left, and nothing of the other.
    expect(ways(form)).toEqual([]);
    expect(form.getByLabelText('API key')).toHaveValue('');

    await choose(user, form, /^Amazon Bedrock/);
    await way(user, form, 'AWS');
    expect(form.queryByRole('checkbox', { name: HOST })).toBeNull();
    expect(form.getByLabelText('Access key ID')).toBeRequired();
    await user.clear(owner);
    await user.click(form.getByRole('checkbox', { name: HOST }));
    await own();
    expect(form.queryByRole('checkbox', { name: HOST })).toBeNull();
    expect(form.getByRole('radio', { name: 'AWS' })).toBeChecked();
    await call(user, form);
    await send(user, form);
    expect(made()).toEqual([]);
    await user.type(form.getByLabelText('Access key ID'), 'AKIA');
    await user.type(form.getByLabelText('Secret access key'), 'shh');
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        {
          allowed_provider: 'bedrock',
          owner_org_id: ORG,
          kind: 'aws',
          payload: { access_key_id: 'AKIA', secret_access_key: 'shh' },
          name: 'main',
        },
      ]),
    );
  });

  it('holds nothing of a way that an organization cannot have', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Anthropic/);
    await way(user, form, 'Workload identity');
    await user.type(form.getByRole('textbox', { name: 'Key ID' }), 'k-1');
    await user.click(form.getByLabelText('Owning organization'));
    await user.paste(ORG);
    await user.type(form.getByLabelText('API key'), 'sk-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        { allowed_provider: 'anthropic', owner_org_id: ORG, kind: 'api_key', payload: { api_key: 'sk-1' }, name: 'main' },
      ]),
    );
  });

  it('is one of their organization for its administrator', async () => {
    caller.grants = [{ role: 'org_admin', scope: { type: 'org', id: ORG } }];
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Google Vertex AI/);
    expect(form.getByLabelText(SERVICE_ACCOUNT)).toBeRequired();
    expect(form.queryByRole('checkbox', { name: HOST })).toBeNull();
  });

  it('keeps no secret for another provider or kind', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    const key = () => form.getByLabelText('API key', { selector: 'input[type=password]' });
    await choose(user, form, /^Anthropic/);
    await way(user, form, 'API key');
    await user.type(key(), 'sk-ant-1');
    // The kind is one of the other provider too: it stays, without what was filled in.
    await choose(user, form, /^IBM watsonx.ai/);
    expect(form.getByRole('radio', { name: 'API key' })).toBeChecked();
    expect(key()).toHaveValue('');
    await user.type(key(), 'ibm-1');
    await way(user, form, 'IBM IAM');
    expect(key()).toHaveValue('');
    await call(user, form);
    await send(user, form);
    expect(made()).toEqual([]);
    // A kind that the next one does not take goes.
    await choose(user, form, /^Anthropic/);
    expect(form.getByRole('radio', { name: 'API key' })).not.toBeChecked();
  });

  it('keeps what was filled in where that is still what it is', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    const again = async (name: RegExp) => {
      await user.click(form.getByRole('combobox', { name: 'Provider' }));
      await user.click(await screen.findByRole('option', { name }));
    };
    // The provider that is chosen already is no other.
    await choose(user, form, /^Google Vertex AI/);
    await user.click(form.getByLabelText(SERVICE_ACCOUNT));
    await user.paste('{"type":"service_account"}');
    await again(/^Google Vertex AI/);
    expect(form.getByLabelText(SERVICE_ACCOUNT)).toHaveValue('{"type":"service_account"}');

    // The only kind an organization can have stays when there are more to choose from.
    const owner = form.getByLabelText('Owning organization');
    await choose(user, form, /^Anthropic/);
    await user.click(owner);
    await user.paste(ORG);
    await user.type(form.getByLabelText('API key'), 'sk-ant-1');
    await user.clear(owner);
    expect(form.getByRole('radio', { name: 'API key' })).toBeChecked();
    expect(form.getByLabelText('API key', { selector: 'input[type=password]' })).toHaveValue('sk-ant-1');

    // A role goes with the keys of an organization, but what was to be the identity of the host does not.
    const role = () => form.getByLabelText('Role to assume (ARN)');
    await choose(user, form, /^Amazon Bedrock/);
    await way(user, form, 'AWS');
    await user.type(role(), 'arn:1');
    await user.click(owner);
    await user.paste(ORG);
    expect(role()).toHaveValue('arn:1');
    await user.clear(owner);
    await user.click(form.getByRole('checkbox', { name: HOST }));
    expect(role()).toHaveValue('arn:1');
    await user.click(owner);
    await user.paste(ORG);
    await waitFor(() => expect(role()).toHaveValue(''));
    await user.clear(owner);
    expect(form.getByRole('checkbox', { name: HOST })).not.toBeChecked();
  });

  it('is of no provider that is still being typed', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await call(user, form);
    await user.type(form.getByRole('combobox', { name: 'Provider' }), 'wat');
    expect(ways(form)).toEqual([]);
    expect(form.getByText('Choose a provider from the list, or leave it empty.')).toBeInTheDocument();
    await send(user, form);
    expect(await form.findByRole('alert')).toHaveTextContent('Provider is not valid.');
    expect(made()).toEqual([]);
  });

  it('names an address where it is only sent to those it names', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    const origins = () => form.getByLabelText('Addresses it may be sent to');
    await way(user, form, 'API key');
    expect(origins()).not.toBeRequired();
    await way(user, form, 'Integration secret');
    await user.type(form.getByLabelText('Secret name'), 'api_key');
    await user.type(form.getByLabelText('Secret value'), 'one');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    const second = within(form.getByRole('group', { name: 'Secret 2' }));
    await user.type(second.getByLabelText('Secret name'), 'app_key');
    await user.type(second.getByLabelText('Secret value'), 'two');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    await user.click(within(form.getByRole('group', { name: 'Secret 3' })).getByRole('button', { name: 'Remove' }));
    await call(user, form);
    expect(origins()).toBeRequired();
    expect(form.getByText(/Enter at least one/)).toBeInTheDocument();
    await send(user, form);
    expect(made()).toEqual([]);
    await user.type(origins(), 'https://hooks.test{Enter}');
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        { kind: 'integration_secret', payload: { values: { api_key: 'one', app_key: 'two' } }, name: 'main', allowed_origins: ['https://hooks.test'] },
      ]),
    );
  });

  it('takes no two secrets by one name', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await way(user, form, 'Integration secret');
    await user.type(form.getByLabelText('Secret name'), 'api_key');
    await user.type(form.getByLabelText('Secret value'), 'one');
    await user.click(form.getByRole('button', { name: 'Add another' }));
    const second = within(form.getByRole('group', { name: 'Secret 2' }));
    await user.type(second.getByLabelText('Secret name'), 'api_key');
    await user.type(second.getByLabelText('Secret value'), 'two');
    await call(user, form);
    await user.type(form.getByLabelText('Addresses it may be sent to'), 'https://hooks.test{Enter}');
    expect(second.getByLabelText('Secret name')).toHaveAttribute('aria-invalid', 'true');
    await send(user, form);
    expect(made()).toEqual([]);
    await user.type(second.getByLabelText('Secret name'), '_2');
    await send(user, form);
    await waitFor(() => expect(made()).toMatchObject([{ payload: { values: { api_key: 'one', api_key_2: 'two' } } }]));
  });

  const refused = () => json({ error: { code: 'internal', message: 'no', details: null } }, 500);

  it('can be of any kind when the providers cannot be read', async () => {
    answer('/admin/v1/meta/providers', refused);
    const user = userEvent.setup();
    const form = await openForm(user);
    await waitFor(() =>
      expect(ways(form)).toEqual([
        'API key',
        'AWS',
        'Google Cloud service account',
        'Azure client secret',
        'OAuth client credentials',
        'IBM IAM',
        'Workload identity',
        'Integration secret',
        'Webhook URL',
      ]),
    );
    await user.type(form.getByRole('textbox', { name: 'Provider' }), 'watsonx');
    await way(user, form, 'IBM IAM');
    await user.type(form.getByLabelText('API key', { selector: 'input[type=password]' }), 'ibm-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ allowed_provider: 'watsonx', kind: 'ibm_iam', payload: { api_key: 'ibm-1' }, name: 'main' }]));
  });

  it('is written as JSON, unseen, when the kinds cannot be read', async () => {
    answer('/admin/v1/meta/credential-kinds', refused);
    const user = userEvent.setup();
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    await call(user, form);
    await user.type(await form.findByRole('textbox', { name: 'Authentication' }), 'api_key');
    const box = form.getByLabelText('Payload (never shown again)');
    expect(box).toHaveClass('masked');
    await user.click(box);
    await user.paste('{"api_key":');
    await send(user, form);
    expect(await form.findByRole('alert')).toHaveTextContent('Payload (never shown again) is not valid.');
    await user.click(box);
    await user.paste('"sk-1"}');
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ kind: 'api_key', payload: { api_key: 'sk-1' }, name: 'main' }]));
  });

  /** The form that replaces what `held` holds. */
  async function openRow(user: User, held: object) {
    const doc = { id: CREDENTIAL, name: 'held', allowed_origins: [], allowed_provider: null, owner_org_id: null, version: 2, ...held };
    answer(CREDENTIALS, () => json({ items: [doc], next_cursor: null }));
    answer(`${CREDENTIALS}/${CREDENTIAL}`, () => json(doc));
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details held ${CREDENTIAL}` }));
    return within(await screen.findByRole('form', { name: 'Replace payload' }));
  }
  const replaced = () => sentTo('PATCH', `${CREDENTIALS}/${CREDENTIAL}`);

  it('is replaced by the fields of its kind', async () => {
    const user = userEvent.setup();
    const form = await openRow(user, { kind: 'azure_client_secret' });
    await user.type(await form.findByLabelText('Tenant ID'), 't-2');
    await user.type(form.getByLabelText('Client ID'), 'c-2');
    await user.type(form.getByLabelText('Client secret'), 'shh');
    await user.selectOptions(form.getByLabelText('Cloud'), 'china');
    await user.click(form.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() => expect(replaced()).toEqual([{ payload: { tenant_id: 't-2', client_id: 'c-2', client_secret: 'shh', cloud: 'china' } }]));
    expect(form.getByLabelText('Client secret')).toHaveValue('');
  });

  it('is replaced where no more of its kind are made', async () => {
    const user = userEvent.setup();
    const form = await openRow(user, { kind: 'oauth_device' });
    await user.type(await form.findByLabelText('Client ID'), 'c-1');
    await user.type(form.getByLabelText('Token endpoint (URL)'), 'https://auth.test/token');
    const scopes = form.getByLabelText('Scopes');
    expect(scopes).toBeRequired();
    await user.type(scopes, 'openid profile{Enter}');
    await user.type(scopes, 'offline_access');
    await user.click(form.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() =>
      expect(replaced()).toEqual([
        { payload: { client_id: 'c-1', token_endpoint: 'https://auth.test/token', scopes: ['openid profile', 'offline_access'] } },
      ]),
    );
  });

  it('is replaced as its provider and its organization have it', async () => {
    const user = userEvent.setup();
    const form = await openRow(user, { kind: 'aws', allowed_provider: 'bedrock', owner_org_id: ORG });
    expect(await form.findByLabelText('Access key ID')).toBeRequired();
    expect(form.queryByRole('checkbox', { name: HOST })).toBeNull();
    cleanup();
    const settled = await openRow(user, { kind: 'workload_identity', allowed_provider: 'anthropic' });
    await user.type(await settled.findByLabelText('Organization ID at the provider'), 'org-1');
    expect(settled.queryByLabelText('Identity for')).toBeNull();
    await user.type(settled.getByRole('textbox', { name: 'Key ID' }), 'k-1');
    await user.click(settled.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() => expect(replaced()).toEqual([{ payload: { provider: 'anthropic', organization_id: 'org-1', key_id: 'k-1' } }]));
  });

  it('is asked for what goes with a choice, and sends nothing of another', async () => {
    const user = userEvent.setup();
    const form = await openRow(user, { kind: 'workload_identity' });
    const identity = await form.findByLabelText('Identity for');
    expect(form.queryByLabelText('Organization ID at the provider')).toBeNull();
    await user.selectOptions(identity, 'anthropic');
    await user.type(form.getByLabelText('Organization ID at the provider'), 'org-1');
    expect(form.queryByLabelText('Identity provider ID')).toBeNull();
    await user.selectOptions(identity, 'openai');
    expect(form.queryByLabelText('Organization ID at the provider')).toBeNull();
    await user.type(form.getByLabelText('Identity provider ID'), 'idp-1');
    await user.type(form.getByRole('textbox', { name: 'Key ID' }), 'k-1');
    await user.click(form.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() => expect(replaced()).toEqual([{ payload: { provider: 'openai', identity_provider_id: 'idp-1', key_id: 'k-1' } }]));
  });

  /** The control of what a credential of `kind` holds, in a form that has `start` in it. */
  async function renderPayload(kind: string, start: string, beside: Record<string, string> = {}) {
    const kinds = { status: 'ready', data: KINDS } as unknown as ComponentProps<typeof FieldInput>['kinds'];
    const shown = await renderControl(payload, start, { providers: listed(OFFERS), kinds, beside: { ...beside, kind } });
    return { ...shown, one: within(shown.form) };
  }

  it('the_identity_of_the_host_is_told_from_the_document', async () => {
    const user = userEvent.setup();
    const { one, form, held, put } = await renderPayload('aws', '');
    const host = () => one.getByRole('checkbox', { name: HOST });
    const role = () => one.getByLabelText('Role to assume (ARN)');
    expect(host()).not.toBeChecked();
    put('{}');
    expect(host()).toBeChecked();
    expect(one.queryByLabelText('Access key ID')).toBeNull();
    expect(form.checkValidity()).toBe(true);

    // What goes with either says nothing of it.
    put('{"role_arn":"arn:1"}');
    expect(host()).toBeChecked();
    expect(role()).toHaveValue('arn:1');
    await user.clear(role());
    expect(held()).toEqual({});
    expect(host()).toBeChecked();

    // Neither key is one of the host; the ID of one is no secret, but goes with it.
    for (const key of ['access_key_id', 'session_token']) {
      put('{"role_arn":"arn:1"}');
      expect(host()).toBeChecked();
      put(`{"role_arn":"arn:1","${key}":"k-1"}`);
      expect(host()).not.toBeChecked();
      expect(held()).toEqual({ role_arn: 'arn:1', [key]: 'k-1' });
      put('{"role_arn":"arn:1"}');
      expect(host()).not.toBeChecked();
      expect(one.getByLabelText('Access key ID')).toBeRequired();
      put('{}');
    }

    // Nothing at all is no identity.
    put('');
    expect(host()).not.toBeChecked();
    put('{"role_arn":"arn:1"}');
    expect(host()).not.toBeChecked();
    // A key that is null is none, as the gateway has it.
    put('{}');
    put('{"access_key_id":null,"role_arn":"arn:1"}');
    expect(host()).toBeChecked();
    expect(held()).toEqual({ access_key_id: null, role_arn: 'arn:1' });
    // Given to an organization as JSON, it is what was written: only the form itself empties it.
    put('{"role_arn":"arn:1"}', { kind: 'aws', owner_org_id: ORG });
    expect(one.queryByRole('checkbox', { name: HOST })).toBeNull();
    expect(role()).toHaveValue('arn:1');
    expect(held()).toEqual({ role_arn: 'arn:1' });
  });

  it('another_kind_keeps_nothing_of_a_payload', async () => {
    const user = userEvent.setup();
    const submit: Submit = {
      method: 'POST',
      path: CREDENTIALS,
      fields: [text('owner_org_id'), { name: 'kind', label: 'credential_kind', type: 'credential_kind', required: true }, payload],
    };
    const start = { kind: 'aws', payload: '{"role_arn":"arn:1","x":1}' };
    const element = (
      <AuthProvider>
        <WriteForm actionKey="create" submit={submit} given={start} onDone={() => undefined} />
      </AuthProvider>
    );
    render(<RouterProvider router={createMemoryRouter([{ path: '*', element }])} />);
    const form = within(screen.getByRole('form', { name: 'Create' }));
    const role = async () => form.findByLabelText('Role to assume (ARN)');
    await user.type(await role(), '2');
    await way(user, form, 'API key');
    await user.type(form.getByLabelText('API key', { selector: 'input[type=password]' }), 'sk-1');
    await send(user, form);
    await waitFor(() => expect(made()).toEqual([{ kind: 'api_key', payload: { api_key: 'sk-1' } }]));

    // The form starts anew with what it was given. The identity of the host is of no organization, nor is what went with it.
    await user.click(form.getByRole('checkbox', { name: HOST }));
    await user.click(form.getByLabelText('Owning organization'));
    await user.paste(ORG);
    expect(await role()).toHaveValue('');
    await user.type(form.getByLabelText('Access key ID'), 'AKIA');
    await user.type(form.getByLabelText('Secret access key'), 'shh');
    await send(user, form);
    await waitFor(() =>
      expect(made().at(-1)).toEqual({ owner_org_id: ORG, kind: 'aws', payload: { access_key_id: 'AKIA', secret_access_key: 'shh' } }),
    );
  });

  it('a_payload_is_replaced_by_the_identity_of_the_host', async () => {
    const user = userEvent.setup();
    const form = await openRow(user, { kind: 'aws' });
    const host = await form.findByRole('checkbox', { name: HOST });
    await user.click(host);
    expect(host).toBeChecked();
    await user.type(form.getByLabelText('Role to assume (ARN)'), 'arn:1');
    expect(host).toBeChecked();
    await user.click(form.getByRole('button', { name: 'Replace payload' }));
    await waitFor(() => expect(replaced()).toEqual([{ payload: { role_arn: 'arn:1' } }]));
    // What was sent is not read back: the next one is asked for from the start.
    await waitFor(() => expect(host).not.toBeChecked());
  });

  it('a_payload_is_what_was_written_where_it_cannot_be_the_host', async () => {
    const user = userEvent.setup();
    const { one, held, put } = await renderPayload('aws', '{}', { owner_org_id: ORG });
    expect(one.queryByRole('checkbox', { name: HOST })).toBeNull();
    expect(held()).toEqual({});
    put('{"role_arn":"arn:1"}');
    expect(one.getByLabelText('Role to assume (ARN)')).toHaveValue('arn:1');
    await user.type(one.getByLabelText('Access key ID'), 'AKIA');
    expect(held()).toEqual({ role_arn: 'arn:1', access_key_id: 'AKIA' });
  });

  it('a_payload_keeps_what_it_has_no_control_for', async () => {
    const user = userEvent.setup();
    const { one, held, put } = await renderPayload('aws', '{"access_key_id":"AKIA","secret_access_key":"shh","x":1}');
    const host = () => one.getByRole('checkbox', { name: HOST });
    await user.type(one.getByLabelText('Role to assume (ARN)'), 'arn:1');
    expect(held()).toEqual({ access_key_id: 'AKIA', secret_access_key: 'shh', role_arn: 'arn:1', x: 1 });
    // The identity of the host takes the place of the keys, and of nothing else.
    await user.click(host());
    expect(held()).toEqual({ role_arn: 'arn:1', x: 1 });
    expect(host()).toBeChecked();
    await user.clear(one.getByLabelText('Role to assume (ARN)'));
    expect(held()).toEqual({ x: 1 });
    expect(host()).toBeChecked();
    await user.click(host());
    expect(held()).toEqual({ x: 1 });
    expect(host()).not.toBeChecked();
    // A key that says nothing has no field to be seen in either.
    put('{"access_key_id":"","x":1}');
    await user.click(host());
    expect(held()).toEqual({ x: 1 });
    cleanup();

    const other = await renderPayload('workload_identity', '{"provider":"openai","organization_id":"org-1","key_id":"k-1"}');
    expect(other.one.queryByLabelText('Organization ID at the provider')).toBeNull();
    await user.type(other.one.getByLabelText('Identity provider ID'), 'idp-1');
    expect(other.held()).toEqual({ provider: 'openai', identity_provider_id: 'idp-1', key_id: 'k-1', organization_id: 'org-1' });
    await user.selectOptions(other.one.getByLabelText('Identity for'), 'anthropic');
    expect(other.one.getByLabelText('Organization ID at the provider')).toHaveValue('org-1');
    expect(other.held()).toEqual({ provider: 'anthropic', organization_id: 'org-1', key_id: 'k-1' });
  });

  it('another_option_takes_nothing_of_the_one_before_along', async () => {
    const user = userEvent.setup();
    const blank = '{"provider":"anthropic","organization_id":"","identity_provider_id":"","key_id":"k-1"}';
    const { one, held } = await renderPayload('workload_identity', blank);
    await user.type(one.getByRole('textbox', { name: 'Key ID' }), '2');
    expect(held()).toEqual({ provider: 'anthropic', organization_id: '', identity_provider_id: '', key_id: 'k-12' });
    // The gateway refuses what goes with another option, also where it is blank.
    await user.selectOptions(one.getByLabelText('Identity for'), 'openai');
    expect(held()).toEqual({ provider: 'openai', identity_provider_id: '', key_id: 'k-12' });
    await user.selectOptions(one.getByLabelText('Identity for'), 'anthropic');
    expect(held()).toEqual({ provider: 'anthropic', key_id: 'k-12' });
  });

  it('a_pair_that_is_half_filled_in_is_a_mistake', async () => {
    const user = userEvent.setup();
    const { one, form, held } = await renderPayload('integration_secret', '');
    const at = (n: number) => within(one.getByRole('group', { name: `Secret ${String(n)}` }));
    const name = (n: number) => at(n).getByLabelText<HTMLInputElement>('Secret name');
    const value = (n: number) => at(n).getByLabelText<HTMLInputElement>('Secret value');
    const wrong = () => [...form.querySelectorAll('input')].map((input) => input.validity.customError);
    // Two blank cells are only empty, though they are asked for.
    expect(wrong()).toEqual([false, false]);
    expect(form.checkValidity()).toBe(false);
    expect(firstMistake(form)).toBeUndefined();

    await user.type(name(1), 'api_key');
    expect(wrong()).toEqual([false, true]);
    expect(firstMistake(form)).toBe(value(1));
    expect(value(1).validationMessage).toBe('Fill in the name and the value, or clear both.');
    await user.clear(name(1));
    await user.type(value(1), 'one');
    expect(wrong()).toEqual([true, false]);
    expect(firstMistake(form)).toBe(name(1));
    // A name of spaces is none.
    await user.type(name(1), ' ');
    expect(firstMistake(form)).toBe(name(1));
    expect(held()).toEqual('');
    await user.clear(name(1));
    await user.type(name(1), 'api_key');
    expect(wrong()).toEqual([false, false]);
    expect(form.checkValidity()).toBe(true);

    // Another pair that is still blank takes nothing away from the one that is whole.
    await user.click(one.getByRole('button', { name: 'Add another' }));
    expect(firstMistake(form)).toBeUndefined();
    expect(form.checkValidity()).toBe(false);
    expect(held()).toEqual({ values: { api_key: 'one' } });

    await user.type(value(2), 'two');
    await user.type(name(2), 'api_key');
    expect(wrong()).toEqual([false, false, true, false]);
    expect(firstMistake(form)).toBe(name(2));
    expect(name(2).validationMessage).toBe('Another secret has this name.');
    expect(held()).toEqual('');
    // The mistake goes with the pair it is of.
    await user.click(at(1).getByRole('button', { name: 'Remove' }));
    expect(wrong()).toEqual([false, false]);
    expect(held()).toEqual({ values: { api_key: 'two' } });
  });

  it('pairs_come_back_as_they_were_written', async () => {
    const user = userEvent.setup();
    const { one, held, put } = await renderPayload('integration_secret', '{"values":{"a":"x=1, y=2"},"x":1}');
    const second = () => within(one.getByRole('group', { name: 'Secret 2' }));
    expect(one.getByLabelText('Secret value')).toHaveValue('x=1, y=2');
    await user.click(one.getByRole('button', { name: 'Add another' }));
    await user.type(second().getByLabelText('Secret name'), 'b=c,d');
    await user.type(second().getByLabelText('Secret value'), ' "q" ');
    const whole = { values: { a: 'x=1, y=2', 'b=c,d': ' "q" ' }, x: 1 };
    expect(held()).toEqual(whole);
    put(JSON.stringify(whole));
    expect(second().getByLabelText('Secret name')).toHaveValue('b=c,d');
    expect(second().getByLabelText('Secret value')).toHaveValue(' "q" ');
    expect(held()).toEqual(whole);
  });
});

describe('what a deployment tells its provider', () => {
  const DEPLOYMENTS = '/admin/v1/deployments';
  const GROUP = '01ARZ3NDEKTSV4RRFFQ69G5FC1';
  const DEPLOYMENT = '01ARZ3NDEKTSV4RRFFQ69G5FC2';
  const PAGE = '/models-and-endpoints?section=group_and_deployment_crud_enable_disable';
  const param = (name: string, need: string, rest: object = {}) => ({ name, input: 'text', options: [], need, ...rest });
  const SERVED = [
    providerOf('azure', 'Azure OpenAI', { deployment_fields: [param('api_version', 'optional')] }),
    providerOf('oci', 'Oracle Cloud', {
      deployment_fields: [param('compartment_id', 'required'), param('serving_mode', 'optional', { input: 'choice', options: ['ON_DEMAND', 'DEDICATED'] })],
    }),
    providerOf('petals', 'Petals'),
    providerOf('vertex_ai', 'Google Vertex AI', {
      aliases: ['vertex'],
      deployment_fields: [param('project', 'required'), param('location', 'required'), param('gcs_bucket', 'feature'), param('publisher', 'optional')],
    }),
    providerOf('watsonx', 'IBM watsonx.ai', {
      deployment_fields: [param('project_id', 'conditional'), param('space_id', 'conditional'), param('api_version', 'optional')],
    }),
  ];
  const PARAMS = {
    provider: { default_max_tokens: '64', gcs_bucket: 'files', location: 'us-central1', project: 'p-1' },
    unsupported_params: 'drop',
  };
  let held: Record<string, unknown>;

  beforeEach(() => {
    held = {
      id: DEPLOYMENT,
      model_group_id: GROUP,
      provider: 'vertex_ai',
      upstream_model: 'gemini-2.5-flash',
      endpoint: { kind: 'url', base_url: 'https://aiplatform.test/' },
      state: 'enabled',
      weight: 1,
      tags: [],
      params: PARAMS,
      version: 3,
    };
    caller.permissions = [...(caller.permissions ?? []), 'models:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: SERVED }));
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
  async function openRow(user: User) {
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    await form.findByRole('combobox', { name: 'Provider' });
    return form;
  }
  type Form = Awaited<ReturnType<typeof openForm>>;

  async function choose(user: User, form: Form, name: RegExp) {
    const box = await form.findByRole('combobox', { name: 'Provider' });
    await user.clear(box);
    await user.click(box);
    await user.click(await screen.findByRole('option', { name }));
  }
  const save = async (user: User, form: Form) => user.click(form.getByRole('button', { name: 'Save changes' }));
  const saved = () => sentTo('PATCH', `${DEPLOYMENTS}/${DEPLOYMENT}`);
  async function retype(user: User, box: HTMLElement, text: string) {
    await user.clear(box);
    await user.type(box, text);
  }

  it('is asked for by the parameters of that provider', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    expect(form.queryByRole('group', { name: / settings$/ })).toBeNull();
    await choose(user, form, /^Google Vertex AI/);
    const block = within(form.getByRole('group', { name: 'Google Vertex AI settings' }));
    expect(block.getByLabelText('Project')).toBeRequired();
    expect(block.getByLabelText('Location')).toBeRequired();
    // What few set is folded away, with what it is for.
    expect(block.getByText('More settings (2)').closest('details')).not.toHaveAttribute('open');
    expect(block.getByLabelText('Cloud Storage bucket')).toHaveAccessibleDescription('Needed for files, batches and fine-tuning.');
    expect(block.getByLabelText('Cloud Storage bucket')).not.toBeRequired();

    await user.click(form.getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /^chat/ }));
    await user.type(form.getByRole('textbox', { name: 'Address' }), 'https://aiplatform.test');
    await user.type(form.getByLabelText('Upstream model'), 'gemini');
    await user.type(block.getByLabelText('Project'), 'my project');
    await user.click(form.getByRole('button', { name: 'Create' }));
    expect(sentTo('POST', DEPLOYMENTS)).toEqual([]);
    await user.type(block.getByLabelText('Location'), 'eu');
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() =>
      expect(sentTo('POST', DEPLOYMENTS)).toEqual([
        {
          group_id: GROUP,
          provider: 'vertex_ai',
          endpoint: { kind: 'url', base_url: 'https://aiplatform.test' },
          upstream_model: 'gemini',
          params: { provider: { project: 'my project', location: 'eu' } },
        },
      ]),
    );
  });

  it('is sent of the provider that was chosen last alone', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Google Vertex AI/);
    await user.type(form.getByLabelText('Project'), 'p-1');
    await choose(user, form, /^Oracle Cloud/);
    await user.type(form.getByLabelText('Compartment OCID'), 'ocid1');
    await user.selectOptions(form.getByLabelText('Serving mode'), 'DEDICATED');
    await user.click(form.getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /^chat/ }));
    await user.type(form.getByRole('textbox', { name: 'Address' }), 'https://oci.test');
    await user.type(form.getByLabelText('Upstream model'), 'llama');
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() =>
      expect(sentTo('POST', DEPLOYMENTS)).toMatchObject([{ provider: 'oci', params: { provider: { compartment_id: 'ocid1', serving_mode: 'DEDICATED' } } }]),
    );
    expect(sentTo('POST', DEPLOYMENTS)[0]).not.toHaveProperty('params.provider.project');
  });

  it('says when a parameter is needed that not every deployment has to have', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^IBM watsonx.ai/);
    const project = form.getByLabelText('Project ID');
    expect(project).not.toBeRequired();
    expect(project).toHaveAccessibleDescription(/^Enter this or the deployment space ID/);
    await choose(user, form, /^Petals/);
    expect(form.queryByRole('group', { name: / settings$/ })).toBeNull();
  });

  it('is changed without a loss of what else the deployment holds', async () => {
    const user = userEvent.setup();
    const form = await openRow(user);
    expect(form.getByLabelText('Location')).toHaveValue('us-central1');
    expect(form.getByText('Also set, and kept when you save: default_max_tokens')).toBeInTheDocument();
    await save(user, form);
    expect(await form.findByText('Nothing to save')).toBeInTheDocument();
    await retype(user, form.getByLabelText('Location'), 'eu');
    await save(user, form);
    await waitFor(() => expect(saved()).toEqual([{ params: { ...PARAMS, provider: { ...PARAMS.provider, location: 'eu' } } }]));
  });

  it('is left out when it is emptied', async () => {
    held = { ...held, provider: 'azure', params: { provider: { api_version: '2026-01-01' }, unsupported_params: 'drop' } };
    const user = userEvent.setup();
    const form = await openRow(user);
    await user.clear(form.getByLabelText('API version'));
    await save(user, form);
    await waitFor(() => expect(saved()).toEqual([{ params: { provider: {}, unsupported_params: 'drop' } }]));
  });

  it('is asked for of an older deployment only when that is what changes', async () => {
    held = { ...held, params: { provider: { location: 'eu' } } };
    const user = userEvent.setup();
    const form = await openRow(user);
    expect(form.getByLabelText('Project')).not.toBeRequired();
    await retype(user, form.getByLabelText('Weight'), '5');
    await save(user, form);
    await waitFor(() => expect(saved()).toEqual([{ weight: 5 }]));
    await retype(user, form.getByLabelText('Location'), 'us');
    expect(form.getByLabelText('Project')).toBeRequired();
    await save(user, form);
    expect(saved()).toHaveLength(1);
  });

  it('is all there after another provider was looked at', async () => {
    const user = userEvent.setup();
    const form = await openRow(user);
    await choose(user, form, /^Oracle Cloud/);
    await user.type(form.getByLabelText('Compartment OCID'), 'ocid1');
    await choose(user, form, /^Google Vertex AI/);
    expect(form.getByLabelText('Project')).toHaveValue('p-1');
    await retype(user, form.getByLabelText('Weight'), '5');
    await save(user, form);
    await waitFor(() => expect(saved()).toHaveLength(1));
    // What was tried of the other provider is not sent either.
    expect((saved()[0] as { params?: unknown }).params ?? PARAMS).toEqual(PARAMS);
  });

  it('goes with its provider, as is said before', async () => {
    // It names its provider by another of its names.
    held = { ...held, provider: 'vertex' };
    const user = userEvent.setup();
    const form = await openRow(user);
    expect(form.getByLabelText('Project')).toHaveValue('p-1');
    await choose(user, form, /^Azure OpenAI/);
    expect(form.getByText('Removed when you save, as this provider does not use them: gcs_bucket, location, project')).toBeInTheDocument();
    expect(form.getByText('Also set, and kept when you save: default_max_tokens')).toBeInTheDocument();
    await save(user, form);
    await waitFor(() =>
      expect(saved()).toEqual([{ provider: 'azure', params: { provider: { default_max_tokens: '64' }, unsupported_params: 'drop' } }]),
    );
    await waitFor(() => expect(form.queryByText(/^Removed when you save/)).toBeNull());
  });

  it('is not touched when the providers cannot be read', async () => {
    answer('/admin/v1/meta/providers', () => json({ error: { code: 'internal', message: 'no', details: null } }, 500));
    const user = userEvent.setup();
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    expect(form.queryByRole('group', { name: / settings$/ })).toBeNull();
    await retype(user, form.getByLabelText('Weight'), '5');
    await save(user, form);
    await waitFor(() => expect(saved()).toEqual([{ weight: 5 }]));
  });
});

describe('a page with a switch of its own body', () => {
  const see = (name: 'Form' | 'JSON') => userEvent.click(screen.getByRole('button', { name }));
  const editor = () => screen.getByLabelText<HTMLTextAreaElement>('Document (JSON)');
  const write = (value: string) => fireEvent.change(editor(), { target: { value } });
  const listed = () => screen.getAllByRole('listitem').filter((item) => item.closest('.json-only') !== null).map((item) => item.textContent);

  describe('of settings', () => {
    const AUTH = '/admin/v1/platform-settings/auth';

    /** The section of the sessions, of a document that holds what other sections have, or none. */
    async function openSessions(settings: object = { session: { idle_s: 900, absolute_s: 43200 } }, may = ['auth_settings:write']) {
      caller.permissions = [...(caller.permissions ?? []), 'identity_providers:read', 'auth_settings:read', ...may];
      answer(AUTH, () => json({ settings, version: 3 }));
      renderApp('/admin-panel?section=session_limits');
      const form = await screen.findByRole('form', { name: 'Save changes' });
      return { idle: () => within(form).getByLabelText('Idle timeout'), save: () => userEvent.click(within(form).getByRole('button', { name: 'Save changes' })) };
    }

    it('lists what no section has a control for, and says what else the document holds', async () => {
      const settings = { session: { idle_s: 900, absolute_s: 43200 }, admin_only_routes: ['/x'], x_future: 1 };
      await openSessions(settings);
      expect(listed()).toEqual(['admin_only_routesRoutes only administrators may call.', 'x_future']);
      await userEvent.click(screen.getByRole('button', { name: 'Edit as JSON' }));
      expect(JSON.parse(editor().value)).toEqual(settings);
      expect(screen.getByRole('button', { name: 'JSON' })).toHaveFocus();
      expect(editor()).toHaveAccessibleDescription(
        'This document also holds the settings of: IP allowlist, Sign-in throttling and password policy.',
      );
    });

    it('is as it was typed when nothing was written as JSON, and holds what was', async () => {
      const { idle, save } = await openSessions();
      fireEvent.change(idle(), { target: { value: '01200' } });
      await see('JSON');
      expect(JSON.parse(editor().value)).toEqual({ session: { idle_s: 1200, absolute_s: 43200 } });
      await see('Form');
      expect(idle()).toHaveValue('01200');
      await see('JSON');
      write('{"session": {"idle_s": 1500, "absolute_s": 43200}}');
      await see('Form');
      expect(idle()).toHaveValue('1500');
      await save();
      await waitFor(() => expect(sentTo('PATCH', AUTH)).toEqual([{ session: { idle_s: 1500 } }]));
    });

    it('is not left for JSON, nor sent, with a mistake in it', async () => {
      const { idle, save } = await openSessions();
      fireEvent.change(idle(), { target: { value: '1x' } });
      await see('JSON');
      expect(idle()).toHaveValue('1x');
      expect(idle()).toHaveFocus();
      expect(idle()).toHaveAttribute('aria-invalid', 'true');
      fireEvent.change(idle(), { target: { value: '1200' } });
      await see('JSON');
      write('{');
      await save();
      expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 2: the { on line 1 is never closed.');
      expect(editor()).toHaveValue('{');
      expect(sentTo('PATCH', AUTH)).toEqual([]);
      write('{"session": {"idle_s": "5", "absolute_s": 43200}}');
      await see('Form');
      expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 24: The form cannot show session.idle_s: it must be a number.');
      // Whether it is a setting is for the gateway to say.
      await save();
      await waitFor(() => expect(sentTo('PATCH', AUTH)).toEqual([{ session: { idle_s: '5' } }]));
      await screen.findByText('Saved');
      write('{');
      await see('Form');
      expect(screen.getByRole('alert')).toBeInTheDocument();
      await userEvent.click(screen.getByRole('button', { name: 'Discard' }));
      expect(screen.queryByRole('alert')).toBeNull();
      expect(JSON.parse(editor().value)).toEqual({ session: { idle_s: 900, absolute_s: 43200 } });
    });

    const visible = (name: string) => screen.getByRole('button', { name });
    const open = (section: RegExp) => userEvent.click(screen.getByRole('link', { name: section }));

    it('keeps what the form cannot show on top of what its neighbour saved', async () => {
      const throttled = (max_failures: number) => ({ login_throttle: { max_failures } });
      await openSessions({ session: { idle_s: 900, absolute_s: 43200 }, ...throttled(5) });
      await see('JSON');
      write(JSON.stringify({ session: { idle_s: '5', absolute_s: 43200 }, ...throttled(5) }));

      await open(/^Sign-in throttling/);
      fireEvent.change(await screen.findByLabelText('Failed sign-ins before a block'), { target: { value: '11' } });
      answer(AUTH, () => json({ settings: { session: { idle_s: 900, absolute_s: 43200 }, ...throttled(11) }, version: 4 }));
      await userEvent.click(visible('Save changes'));
      await screen.findByText('Saved');
      expect(sentTo('PATCH', AUTH)).toEqual([throttled(11)]);

      await open(/^Session limits/);
      const mine = { session: { idle_s: '5', absolute_s: 43200 }, ...throttled(11) };
      expect(editor()).toHaveValue(JSON.stringify(mine, null, 2));
      expect(visible('Discard')).toBeEnabled();
      const wrong = 'Line 3, column 15: The form cannot show session.idle_s: it must be a number.';
      await screen.findByText(wrong);
      await see('Form');
      expect(visible('JSON')).toHaveAttribute('aria-pressed', 'true');
      expect(screen.getByRole('alert')).toHaveTextContent(wrong);
      expect(editor()).toHaveValue(JSON.stringify(mine, null, 2));
      // Nor does it fit once it was changed and is again what it was.
      write('{');
      write(JSON.stringify(mine, null, 2));
      await see('Form');
      expect(screen.getByRole('alert')).toHaveTextContent(wrong);

      write(JSON.stringify({ ...mine, session: { idle_s: 1500, absolute_s: 43200 } }));
      await see('Form');
      expect(screen.getByLabelText('Idle timeout')).toHaveValue('1500');
      await userEvent.click(visible('Save changes'));
      await waitFor(() => expect(sentTo('PATCH', AUTH)).toEqual([throttled(11), { session: { idle_s: 1500 } }]));
      expect(asked.filter(({ method }) => method === 'PATCH').map(({ ifMatch }) => ifMatch)).toEqual(['"3"', '"4"']);
    });

    it('is saved when the gateway takes what the form cannot show', async () => {
      const { save } = await openSessions();
      await see('JSON');
      const taken = { session: { idle_s: '5', absolute_s: 43200 } };
      write(JSON.stringify(taken));
      expect(visible('Discard')).toBeEnabled();
      answer(AUTH, () => json({ settings: taken, version: 4 }));
      await save();
      await screen.findByText('Saved');
      expect(sentTo('PATCH', AUTH)).toEqual([{ session: { idle_s: '5' } }]);
      expect(visible('Discard')).toBeDisabled();
      expect(screen.queryByText('Unsaved changes')).toBeNull();
      expect(editor()).toHaveValue(JSON.stringify(taken, null, 2));
      await see('Form');
      expect(visible('JSON')).toHaveAttribute('aria-pressed', 'true');
      expect(screen.getByRole('alert')).toHaveTextContent('The form cannot show session.idle_s: it must be a number.');
    });

    it('stays a form when it was one, whatever the gateway has in it', async () => {
      const held = (idle_s: number) => ({ session: { idle_s, absolute_s: 'long' } });
      const { idle, save } = await openSessions(held(900));
      fireEvent.change(idle(), { target: { value: '1200' } });
      answer(AUTH, () => json({ settings: held(1200), version: 4 }));
      await save();
      await screen.findByText('Saved');
      expect(visible('Discard')).toBeDisabled();
      fireEvent.change(idle(), { target: { value: '1300' } });
      expect(visible('Discard')).toBeEnabled();
      await save();
      await waitFor(() => expect(sentTo('PATCH', AUTH)).toEqual([{ session: { idle_s: 1200 } }, { session: { idle_s: 1300 } }]));
    });

    it('is only read by whoever may not write it', async () => {
      await openSessions({ session: { idle_s: 900 }, x_future: 1 }, []);
      expect(await screen.findByLabelText('Idle timeout')).toBeDisabled();
      await userEvent.click(screen.getByRole('button', { name: 'Edit as JSON' }));
      expect(editor()).toHaveAttribute('readonly');
      expect(screen.queryByRole('button', { name: 'Format' })).toBeNull();
      expect(screen.queryByRole('button', { name: 'Save changes' })).toBeNull();
    });

    it('can be sent as null where there may be none', async () => {
      const POLICY = `/admin/v1/teams/${TEAM}/logging-policy`;
      caller.permissions = [...(caller.permissions ?? []), 'settings:read', 'settings:write'];
      answer(POLICY, () => json({ policy: { content: 'none' }, version: 2 }));
      renderApp('/teams?section=team_callbacks');
      await userEvent.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
      await userEvent.click(await screen.findByRole('option', { name: /support/ }));
      const form = await screen.findByRole('form', { name: 'Save changes' });
      await see('JSON');
      write('null');
      await userEvent.click(within(form).getByRole('button', { name: 'Save changes' }));
      await waitFor(() => expect(sentTo('PUT', POLICY)).toEqual([null]));
      write('[]');
      await see('Form');
      expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 1: The document must be a JSON object.');
      write('null');
      await see('Form');
      expect(screen.getByRole('checkbox', { name: 'Set a policy for this organization or team' })).not.toBeChecked();
    });
  });

  describe('of a new key', () => {
    const KEYS = '/admin/v1/keys';
    const KEY = { name: 'ci', team_id: TEAM, scopes: ['inference'] };

    async function openKey(path = '/api-keys') {
      caller.permissions = [...(caller.permissions ?? []), 'keys:write'];
      // Whoever is in the team can be the owner of a key of it.
      caller.grants = [...caller.grants, { role: 'member', scope: { type: 'team', id: TEAM } }];
      renderApp(`${path}?new=1`);
      const form = within(await screen.findByRole('form', { name: 'Create API key' }));
      return { form, create: () => userEvent.click(form.getByRole('button', { name: 'Create' })) };
    }
    const sent = () => sentTo('POST', KEYS);
    /** Whether the tab can be closed without a question. */
    const mayLeave = () => window.dispatchEvent(new Event('beforeunload', { cancelable: true }));

    it('lists what only its JSON says, each by itself, and leads back to it', async () => {
      const { form, create } = await openKey();
      await see('JSON');
      write(JSON.stringify({ ...KEY, allowed_cidrs: ['10.0.0.0/8'], limit_policy: { rate: { rpm: 5, enforce: 'always' } } }));
      // What it will be is told while it is written.
      expect(screen.getByRole('complementary')).toHaveTextContent('No end date');
      await see('Form');
      expect(form.getByLabelText('Name')).toHaveValue('ci');
      expect(listed()).toEqual(['allowed_cidrs', 'limit_policy.rate.enforce']);
      await userEvent.click(form.getByRole('button', { name: 'Edit as JSON' }));
      expect(screen.getByRole('button', { name: 'JSON' })).toHaveFocus();
      expect(JSON.parse(editor().value)).toMatchObject({ allowed_cidrs: ['10.0.0.0/8'] });
      await see('Form');
      await create();
      await waitFor(() =>
        expect(sent()).toEqual([{ ...KEY, allowed_cidrs: ['10.0.0.0/8'], limit_policy: { rate: { rpm: 5, enforce: 'always' } } }]),
      );
    });

    it('lists an owner where nobody is asked for one', async () => {
      await openKey('/chat/api-keys');
      await see('JSON');
      write(JSON.stringify({ ...KEY, owner: { user_id: AGENT } }));
      await see('Form');
      expect(listed()).toEqual(['owner']);
    });

    it('is as it was typed when nothing was written as JSON', async () => {
      const { form } = await openKey();
      expect(mayLeave()).toBe(true);
      const limit = form.getByLabelText('Requests a minute');
      fireEvent.change(limit, { target: { value: '1.5' } });
      // The JSON could not say what is wrong.
      await see('JSON');
      expect(form.getByText('Enter a whole number.')).toBeInTheDocument();
      expect(limit).toHaveFocus();
      fireEvent.change(limit, { target: { value: '060' } });
      await see('JSON');
      expect(JSON.parse(editor().value)).toMatchObject({ limit_policy: { rate: { rpm: 60 } } });
      await see('Form');
      expect(form.getByLabelText('Requests a minute')).toHaveValue('060');
    });

    it('is something to lose once something else is written', async () => {
      await openKey();
      await see('JSON');
      expect(mayLeave()).toBe(true);
      const { value } = editor();
      write(`${value} `);
      expect(mayLeave()).toBe(false);
      write(value);
      expect(mayLeave()).toBe(true);
    });

    it('sends what its form cannot show, and nothing that is no object', async () => {
      const { create } = await openKey();
      await see('JSON');
      for (const [text, said] of [
        ['{', 'Line 1, column 2: the { on line 1 is never closed.'],
        ['[]', 'Line 1, column 1: The document must be a JSON object.'],
        ['null', 'Line 1, column 1: The document must be a JSON object.'],
      ] as const) {
        write(text);
        await create();
        expect(screen.getByRole('alert'), text).toHaveTextContent(said);
        expect(editor(), text).toHaveValue(text);
      }
      expect(sent()).toEqual([]);
      write(JSON.stringify({ ...KEY, expires_at: 'soon' }));
      await see('Form');
      expect(screen.getByRole('alert')).toHaveTextContent('The form cannot show expires_at: it must be a time like 2027-03-28T00:00:00Z.');
      await create();
      await waitFor(() => expect(sent()).toEqual([{ ...KEY, expires_at: 'soon' }]));
    });

    it('says why it was refused until the other view is asked for', async () => {
      const { form, create } = await openKey();
      answer(KEYS, () => json({ error: { code: 'invalid_request', message: 'taken', details: { fields: [{ path: 'name', reason: 'It is taken.' }] } } }, 422));
      const refused = () => screen.queryAllByText(/It is taken/).length;
      await see('JSON');
      write(JSON.stringify(KEY));
      await see('Form');
      await see('JSON');
      await create();
      await waitFor(() => expect(refused()).toBe(1));
      expect(JSON.parse(editor().value)).toEqual(KEY);
      await see('Form');
      expect(refused()).toBe(0);
      await create();
      await waitFor(() => expect(refused()).toBe(1));
      expect(form.getByLabelText('Name')).toHaveFocus();
      await see('JSON');
      expect(refused()).toBe(0);
    });
  });
});

describe('a form of something new that is JSON too', () => {
  const DEPLOYMENTS = '/admin/v1/deployments';
  const CREDENTIALS = '/admin/v1/credentials';
  const MODELS = '/models-and-endpoints?section=group_and_deployment_crud_enable_disable';
  const CREDENTIAL = '/models-and-endpoints?section=credentials_without_payload_readback';
  const GROUP = '01ARZ3NDEKTSV4RRFFQ69G5FC1';
  const param = (name: string, need: string) => ({ name, input: 'text', options: [], need });
  const SERVED = [
    providerOf('anthropic', 'Anthropic', {
      credentials: [offer('api_key'), offer('workload_identity', { choices: { provider: ['anthropic'] } })],
    }),
    providerOf('bedrock', 'Amazon Bedrock', { credentials: [offer('aws')], deployment_fields: [param('region', 'optional')] }),
    providerOf('openai', 'OpenAI', { base_url: 'https://api.openai.com/v1', deployment_fields: [param('project', 'optional')] }),
    providerOf('petals', 'Petals', { credentials: [] }),
    providerOf('vertex_ai', 'Google Vertex AI', { deployment_fields: [param('location', 'required')] }),
  ];
  const member = (name: string, rest: object = {}) => ({ name, input: 'text', need: 'required', secret: false, options: [], only_with: null, ...rest });
  const kindOf = (kind: string, fields: object[], rest: object = {}) => ({
    kind,
    creatable: true,
    gateway_only: false,
    general: false,
    needs_origins: false,
    fields,
    ...rest,
  });
  const KINDS = [
    kindOf('api_key', [member('api_key', { secret: true })], { general: true }),
    kindOf(
      'aws',
      [
        member('access_key_id', { need: 'own_identity' }),
        member('secret_access_key', { need: 'own_identity', secret: true }),
        member('role_arn', { need: 'optional' }),
      ],
      { general: true },
    ),
    kindOf('workload_identity', [
      member('provider', { input: 'choice', options: ['anthropic', 'openai'] }),
      member('organization_id', { only_with: { field: 'provider', option: 'anthropic' } }),
      member('key_id'),
    ]),
    kindOf('integration_secret', [member('values', { input: 'pairs', secret: true })], { general: true, needs_origins: true }),
  ];
  const refused = () => json({ error: { code: 'internal', message: 'no', details: null } }, 500);

  beforeEach(() => {
    caller.permissions = [
      ...(caller.permissions ?? []),
      'models:write',
      'credentials:write',
      'agents:write',
      'guardrails:write',
      'keys:write',
      'mcp_servers:read',
      'mcp_servers:write',
      'passthrough:read',
      'passthrough:write',
      'vector_stores:read',
      'vector_stores:write',
      'guardrails:read',
      'identity_providers:read',
      'alerts:read',
      'alerts:write',
      'prompts:read',
      'prompts:write',
      'system:read',
      'system:write',
      'invitations:read',
      'invitations:write',
      'users:write',
      'memberships:read',
      'memberships:write',
    ];
    answer('/admin/v1/meta/providers', () => json({ providers: SERVED }));
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS }));
    answer('/admin/v1/model-groups', () => json({ items: [{ id: GROUP, name: 'chat', kind: 'exact', version: 1 }], next_cursor: null }));
  });

  /** Holds back the answers to what is sent to `path` until `release` says what they are. */
  function holdBack(path: string) {
    const live = runtime.fetch;
    let release: (reply: Response) => void = () => undefined;
    const reply = new Promise<Response>((done) => (release = done));
    runtime.fetch = async (input, init) => {
      const rest = await live(input, init);
      return init?.method === 'POST' && String(input).endsWith(path) ? reply : rest;
    };
    return (answered: Response) => act(async () => release(answered));
  }

  type Form = Awaited<ReturnType<typeof opened>>;

  const opened = async (name: string) => within(await screen.findByRole('form', { name }));
  /** The form that the last button called `name` opens on the page at `address`. */
  async function open(address: string, name = 'Create') {
    renderApp(address);
    await userEvent.click((await screen.findAllByRole('button', { name })).at(-1) as HTMLElement);
    return opened(name);
  }
  const view = (form: Form, name: 'Form' | 'JSON') => form.getByRole('button', { name });
  const see = (form: Form, name: 'Form' | 'JSON') => userEvent.click(view(form, name));
  const isOn = (form: Form, name: 'Form' | 'JSON') => expect(view(form, name)).toHaveAttribute('aria-pressed', 'true');
  const editor = (form: Form) => form.getByLabelText<HTMLTextAreaElement>('Request (JSON)');
  const write = (form: Form, value: unknown) =>
    fireEvent.change(editor(form), { target: { value: typeof value === 'string' ? value : JSON.stringify(value, null, 2) } });
  const written = (form: Form) => JSON.parse(editor(form).value) as unknown;
  /** Puts `value` into the form as JSON. */
  async function put(form: Form, value: unknown) {
    await see(form, 'JSON');
    write(form, value);
    await see(form, 'Form');
  }
  const send = (form: Form, name = 'Create') => userEvent.click(form.getByRole('button', { name }));
  /** What the form says that only JSON has. */
  const listed = () => [...document.querySelectorAll('.json-only li')].map((item) => item.textContent);
  const covered = () => [...document.querySelectorAll('[data-covered]')].map((part) => part.textContent);

  async function choose(form: Form, name: RegExp) {
    const box = await form.findByRole('combobox', { name: 'Provider' });
    await userEvent.clear(box);
    await userEvent.click(box);
    await userEvent.click(await screen.findByRole('option', { name }));
  }

  const OPENAI = { group_id: GROUP, provider: 'openai', endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' }, upstream_model: 'gpt-5' };

  it('json_view::a_new_entry_goes_between_form_and_json_whole', async () => {
    const form = await open(MODELS);
    // It is a form until something else is asked for.
    isOn(form, 'Form');
    await choose(form, /^OpenAI/);
    await userEvent.click(form.getByLabelText('Model group'));
    await userEvent.click(await screen.findByRole('option', { name: /^chat/ }));
    await userEvent.type(form.getByLabelText('Upstream model'), 'gpt-5');

    await see(form, 'JSON');
    isOn(form, 'JSON');
    expect(form.queryByLabelText('Upstream model')).toBeNull();
    expect(written(form)).toEqual(OPENAI);
    expect(editor(form).value).toContain('\n  "provider": "openai"');
    write(form, { ...OPENAI, enabled: false, tags: [] });

    await see(form, 'Form');
    expect(form.getByLabelText('Upstream model')).toHaveValue('gpt-5');
    expect(form.getByRole('textbox', { name: 'Address' })).toHaveValue('https://api.openai.com/v1');
    // The form has no control for one, and says nothing of the other while it is blank.
    expect(listed()).toEqual(['enabled', 'tags']);
    // What else is changed takes nothing of it away, and what is filled in is what counts from then on.
    await userEvent.type(form.getByLabelText('Upstream model'), '-mini');
    await userEvent.type(form.getByLabelText('Tags'), 'eu{Enter}');
    expect(listed()).toEqual(['enabled']);

    const whole = { ...OPENAI, upstream_model: 'gpt-5-mini', enabled: false, tags: ['eu'] };
    await see(form, 'JSON');
    expect(written(form)).toEqual(whole);
    await see(form, 'Form');
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([whole]));
    // The next one is asked for from the start.
    await waitFor(() => expect(form.getByLabelText('Upstream model')).toHaveValue(''));
    expect(listed()).toEqual([]);
  });

  it('json_view::json_is_sent_as_it_is_written', async () => {
    const form = await open(MODELS);
    await see(form, 'JSON');
    expect(written(form)).toEqual({});
    const doc = { provider: 'open', ptu_count: '2', params: null, tags: [] };
    write(form, doc);
    await send(form);
    // What has to be there and whether an id is one is for the gateway to say.
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([doc]));
    expect(asked.find(({ method, path }) => method === 'POST' && path === DEPLOYMENTS)?.key).toMatch(/^[0-9a-f-]{36}$/);
  });

  it.each([
    ['[]', /^Line 1, column 1: .*must be a JSON object\.$/],
    ['null', /^Line 1, column 1: .*must be a JSON object\.$/],
    ['"a"', /^Line 1, column 1: .*must be a JSON object\.$/],
    ['', 'This is not valid JSON.'],
    ['{"provider": openai}', /^Line 1, column 14: /],
  ])('json_view::nothing_is_sent_of_what_is_no_object %j', async (text, said) => {
    const form = await open(MODELS);
    await see(form, 'JSON');
    write(form, text);
    await send(form);
    expect(form.getByRole('alert')).toHaveTextContent(said);
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent(said);
    expect(editor(form)).toHaveValue(text);
    expect(sentTo('POST', DEPLOYMENTS)).toEqual([]);
  });

  it('json_view::what_the_path_needs_stays_above_the_editor', async () => {
    const STORE = '01ARZ3NDEKTSV4RRFFQ69G5FE1';
    renderApp('/vector-stores?section=retrieval_test');
    let form = await opened('Search');
    await see(form, 'JSON');
    write(form, { query: 'a' });
    const store = form.getByRole('combobox', { name: 'Vector store' });
    expect(store.compareDocumentPosition(editor(form)) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(form.queryByLabelText('Search text')).toBeNull();
    // It is asked for, and has to be whole, as in the form.
    expect(store).toBeRequired();
    await userEvent.type(store, 'help');
    await send(form, 'Search');
    await waitFor(() => expect(store).toHaveAttribute('aria-invalid', 'true'));
    expect(asked.filter(({ method }) => method === 'POST')).toEqual([]);
    await userEvent.clear(store);
    await userEvent.type(store, STORE);
    expect(written(form)).toEqual({ query: 'a' });
    await send(form, 'Search');
    await waitFor(() => expect(sentTo('POST', `/admin/v1/vector-stores/${STORE}/search`)).toEqual([{ query: 'a' }]));
    cleanup();

    // What was chosen above the form is not asked for again, and is not in its JSON.
    renderApp('/agents?section=agent_keys');
    await userEvent.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
    await userEvent.click(await screen.findByRole('option', { name: /helper/ }));
    form = await opened('Create agent key');
    await see(form, 'JSON');
    expect(form.queryByLabelText('Agent')).toBeNull();
    expect(written(form)).toEqual({});
    const doc = { name: 'ci', team_id: TEAM, scopes: ['inference'] };
    write(form, doc);
    await send(form, 'Create agent key');
    await waitFor(() => expect(sentTo('POST', `/admin/v1/agents/${AGENT}/keys`)).toEqual([doc]));
  });

  it('json_view::what_the_row_decides_is_said_and_cannot_be_rewritten', async () => {
    const INVITATIONS = '/admin/v1/invitations';
    renderApp('/users?section=invite_and_resend');
    await userEvent.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
    await userEvent.click(await screen.findByRole('option', { name: /acme/ }));
    await userEvent.click(await screen.findByRole('button', { name: 'Create' }));
    const form = within(screen.getByRole('form', { name: 'Create' }));
    await userEvent.type(form.getByLabelText('Email'), 'a@example.test');
    await see(form, 'JSON');
    expect(written(form)).toEqual({ email: 'a@example.test' });
    expect(editor(form)).toHaveAccessibleDescription('Added when it is sent: org_id');

    const doc = { email: 'a@example.test', role: 'member', org_id: TEAM };
    write(form, doc);
    for (const go of [() => send(form), () => see(form, 'Form')]) {
      await go();
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toHaveTextContent('Line 4, column 13: The form cannot show org_id: it must be the value set for it, which cannot be changed.');
    }
    expect(sentTo('POST', INVITATIONS)).toEqual([]);

    write(form, { ...doc, org_id: ORG });
    await see(form, 'Form');
    expect(listed()).toEqual([]);
    expect(form.getByLabelText('Role')).toHaveValue('member');
    await see(form, 'JSON');
    write(form, { ...doc, org_id: ORG });
    await send(form);
    await waitFor(() => expect(sentTo('POST', INVITATIONS)).toEqual([{ ...doc, org_id: ORG }]));
  });

  it('json_view::a_half_filled_control_keeps_the_form', async () => {
    const form = await open('/models-and-endpoints?section=passthrough_endpoints');
    /** Asks for the JSON, which the mistake in `box` is in the way of. */
    async function stays(box: HTMLElement) {
      await see(form, 'JSON');
      isOn(form, 'Form');
      await waitFor(() => expect(box).toHaveFocus());
    }
    // What is only blank is no mistake, whether it has to be there or not.
    expect(form.getByLabelText('Path')).toBeRequired();
    await see(form, 'JSON');
    expect(written(form)).toEqual({});
    await see(form, 'Form');

    const size = form.getByLabelText<HTMLInputElement>('Body limit bytes');
    // The browser says so of a number that is none: jsdom takes such a text away instead.
    Object.defineProperty(size, 'validity', { configurable: true, value: { badInput: true } });
    await stays(size);
    Object.defineProperty(size, 'validity', { configurable: true, value: { badInput: false } });

    const parser = form.getByLabelText('Usage parser (JSON)');
    fireEvent.change(parser, { target: { value: '{"a":' } });
    await stays(parser);
    expect(form.getByRole('alert')).toHaveTextContent('Line 1, column 6: the { on line 1 is never closed.');
    fireEvent.change(parser, { target: { value: '{"a":1}' } });
    await see(form, 'JSON');
    expect(written(form)).toEqual({ usage_parser: { a: 1 } });
    cleanup();

    const evaluation = await open('/cost-optimization?section=shadow_eval');
    const teams = evaluation.getByLabelText('Teams');
    await userEvent.type(teams, 'supp');
    await see(evaluation, 'JSON');
    isOn(evaluation, 'Form');
    expect(teams).toHaveFocus();
    await userEvent.clear(teams);
    await see(evaluation, 'JSON');
    isOn(evaluation, 'JSON');
    cleanup();

    const other = await open(CREDENTIAL);
    await userEvent.click(await other.findByRole('radio', { name: 'Integration secret' }));
    const name = other.getByLabelText('Secret name');
    await userEvent.type(name, 'token');
    await see(other, 'JSON');
    isOn(other, 'Form');
    expect(other.getByLabelText('Secret value')).toHaveFocus();
    await userEvent.type(other.getByLabelText('Secret value'), 'shh');
    await see(other, 'JSON');
    expect(written(other)).toEqual({ kind: 'integration_secret', payload: { values: { token: 'shh' } } });
  });

  it('json_view::parameters_follow_the_provider_only_when_it_is_changed', async () => {
    const form = await open(MODELS);
    const params = { provider: { region: 'eu', project: 'p-1' }, max_call_seconds: 60 };
    await put(form, { group_id: GROUP, upstream_model: 'm', endpoint: { kind: 'url', base_url: 'https://own.test' }, params });
    // Without a provider nobody knows what its parameters are.
    expect(listed()).toEqual(['params']);
    expect(form.queryByRole('group', { name: / settings$/ })).toBeNull();

    await choose(form, /^Amazon Bedrock/);
    expect(form.getByRole('group', { name: 'Amazon Bedrock settings' })).toBeInTheDocument();
    expect(form.getByDisplayValue('eu')).toBeInTheDocument();
    expect(listed()).toEqual(['params.max_call_seconds']);

    // The reader chose another: what that has no use for is not sent, and everything else is.
    await choose(form, /^OpenAI/);
    expect(form.getByDisplayValue('p-1')).toBeInTheDocument();
    expect(listed()).toEqual(['params.max_call_seconds']);
    const doc = {
      group_id: GROUP,
      provider: 'openai',
      upstream_model: 'm',
      endpoint: { kind: 'url', base_url: 'https://own.test' },
      params: { provider: { project: 'p-1' }, max_call_seconds: 60 },
    };
    await see(form, 'JSON');
    expect(written(form)).toEqual(doc);
    await see(form, 'Form');
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([doc]));
  });

  it('json_view::parameters_that_were_written_stay_until_another_provider_is_chosen', async () => {
    const form = await open(MODELS);
    const params = { provider: { custom: '1' }, max_call_seconds: 60 };
    const doc = { ...OPENAI, params };
    await put(form, doc);
    expect(form.getByText(/^Also set, and kept/)).toHaveTextContent('custom');
    await userEvent.type(form.getByLabelText('Upstream model'), '2');
    await see(form, 'JSON');
    expect(written(form)).toEqual({ ...doc, upstream_model: 'gpt-52' });
    await see(form, 'Form');
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([{ ...doc, upstream_model: 'gpt-52' }]));

    await waitFor(() => expect(form.getByLabelText('Upstream model')).toHaveValue(''));
    await put(form, doc);
    await choose(form, /^Amazon Bedrock/);
    expect(form.getByText(/^Removed when you save/)).toHaveTextContent('custom');
    await userEvent.type(form.getByRole('textbox', { name: 'Address' }), 'https://aws.test');
    await send(form);
    await waitFor(() =>
      expect(sentTo('POST', DEPLOYMENTS).at(-1)).toEqual({
        ...OPENAI,
        provider: 'bedrock',
        endpoint: { kind: 'url', base_url: 'https://aws.test' },
        params: { provider: {}, max_call_seconds: 60 },
      }),
    );
  });

  it('json_view::a_form_that_was_never_json_asks_and_sends_what_it_did', async () => {
    const form = await open(MODELS);
    await choose(form, /^OpenAI/);
    await userEvent.type(form.getByLabelText('Project'), 'p-1');
    await choose(form, /^Google Vertex AI/);
    expect(form.getByLabelText('Location')).toBeRequired();
    expect(form.getByText(/^Removed when you save/)).toHaveTextContent('project');
    await userEvent.type(form.getByLabelText('Location'), 'eu');
    await userEvent.click(form.getByLabelText('Model group'));
    await userEvent.click(await screen.findByRole('option', { name: /^chat/ }));
    await userEvent.type(form.getByLabelText('Upstream model'), 'gemini');
    await userEvent.type(form.getByRole('textbox', { name: 'Address' }), 'https://g.test');
    const doc = {
      group_id: GROUP,
      provider: 'vertex_ai',
      endpoint: { kind: 'url', base_url: 'https://g.test' },
      upstream_model: 'gemini',
      params: { provider: { location: 'eu' } },
    };
    // To look at the JSON changes nothing of it either: what is asked for still is, and what does not go along does not.
    await see(form, 'JSON');
    expect(written(form)).toEqual(doc);
    await see(form, 'Form');
    expect(form.getByLabelText('Location')).toBeRequired();
    expect(form.getByText(/^Removed when you save/)).toHaveTextContent('project');
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([doc]));
  });

  it('json_view::what_is_filled_in_of_what_is_folded_away_is_seen', async () => {
    const form = await open(MODELS);
    const more = () => form.getByRole('group', { name: 'OpenAI settings' }).querySelector('details');
    await choose(form, /^OpenAI/);
    expect(more()).not.toHaveAttribute('open');
    await userEvent.type(form.getByLabelText('Project'), 'p-1');
    expect(more()).not.toHaveAttribute('open');
    await see(form, 'JSON');
    await see(form, 'Form');
    expect(more()).toHaveAttribute('open');
    expect(form.getByLabelText('Project')).toHaveValue('p-1');

    // A blank one is sent as it is written, and its control does not say so.
    const doc = { ...OPENAI, params: { provider: { project: '' } } };
    await put(form, doc);
    expect(listed()).toEqual(['params.provider.project']);
    await userEvent.type(form.getByLabelText('Project'), 'p-2');
    expect(listed()).toEqual([]);
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([{ ...OPENAI, params: { provider: { project: 'p-2' } } }]));

    // The next one starts anew.
    await waitFor(() => expect(form.getByLabelText('Upstream model')).toHaveValue(''));
    await choose(form, /^OpenAI/);
    expect(more()).not.toHaveAttribute('open');

    // What was kept until there is a provider is seen as well, until the reader folds it away.
    await put(form, { params: { provider: { project: 'p-3' } } });
    await choose(form, /^OpenAI/);
    expect(more()).toHaveAttribute('open');
    more()?.removeAttribute('open');
    await userEvent.type(form.getByLabelText('Project'), '4');
    expect(form.getByLabelText('Project')).toHaveValue('p-34');
    expect(more()).not.toHaveAttribute('open');
  });

  it('json_view::parameters_are_names_and_texts_whatever_the_provider', async () => {
    const form = await open(MODELS);
    await see(form, 'JSON');
    for (const [params, said] of [
      [{ provider: { project: 5 }, max_call_seconds: 60 }, 'The form cannot show params.provider.project: it must be a text.'],
      [{ provider: 'p-1' }, 'The form cannot show params.provider: it must be an object.'],
      [5, 'The form cannot show params: it must be an object.'],
    ] as const) {
      for (const provider of [{}, { provider: 'nobody' }]) {
        write(form, { ...provider, upstream_model: 'm', params });
        await see(form, 'Form');
        isOn(form, 'JSON');
        expect(form.getByRole('alert')).toHaveTextContent(said);
      }
    }
    // What has no control stays while the reader fills in another.
    write(form, { upstream_model: 'm', params: { provider: { custom: '1' }, max_call_seconds: 60 } });
    await see(form, 'Form');
    expect(listed()).toEqual(['params']);
    await choose(form, /^OpenAI/);
    await userEvent.type(form.getByLabelText('Project'), 'p');
    expect(listed()).toEqual(['params.max_call_seconds']);
    // The provider has no use for this one, and its control says what becomes of it.
    expect(form.getByText(/^Removed when you save/)).toHaveTextContent('custom');
    await see(form, 'JSON');
    expect((written(form) as { params: unknown }).params).toEqual({ provider: { project: 'p' }, max_call_seconds: 60 });
  });

  it('json_view::parameters_of_no_provider_are_listed', async () => {
    const form = await open(MODELS);
    const doc = { ...OPENAI, params: { provider: { project: 'p-1', custom: '1', blank: '' }, max_call_seconds: 60 } };
    await put(form, doc);
    expect(listed()).toEqual(['params.max_call_seconds']);
    await userEvent.clear(form.getByRole('combobox', { name: 'Provider' }));
    expect(listed()).toEqual(['params.provider.project', 'params.provider.custom', 'params.provider.blank', 'params.max_call_seconds']);
    await see(form, 'JSON');
    expect(written(form)).toMatchObject({ params: doc.params });
  });

  it('json_view::a_name_can_be_blank', async () => {
    const form = await open(MODELS);
    const doc = { ...OPENAI, '': 'x' };
    await put(form, doc);
    isOn(form, 'Form');
    expect(listed()).toEqual(['""']);
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([doc]));
  });

  it('json_view::what_comes_with_a_provider_takes_the_place_of_none', async () => {
    const form = await open(MODELS);
    await put(form, { upstream_model: 'm', endpoint: null });
    // A new entry has none either way.
    expect(listed()).toEqual([]);
    await choose(form, /^OpenAI/);
    await see(form, 'JSON');
    const doc = { provider: 'openai', upstream_model: 'm', endpoint: OPENAI.endpoint };
    expect(written(form)).toEqual(doc);
    await see(form, 'Form');
    // This one has no address of its own, and what was written before is over.
    await choose(form, /^Google Vertex AI/);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ provider: 'vertex_ai', upstream_model: 'm' });
  });

  it('json_view::another_provider_keeps_no_payload', async () => {
    const form = await open(CREDENTIAL);
    // This provider takes no credential, so there is no control for what one is.
    await put(form, { allowed_provider: 'petals', name: 'main', payload: { api_key: 'sk-1' } });
    expect(listed()).toEqual(['name', 'payload']);
    // At once, with nothing typed on the way there.
    await userEvent.click(form.getByRole('combobox', { name: 'Provider' }));
    await userEvent.click(await screen.findByRole('option', { name: /^Google Vertex AI/ }));
    expect(listed()).toEqual([]);
    expect(form.getByLabelText('Name')).toHaveValue('main');
    expect(await form.findByLabelText('API key', { selector: 'input[type=password]' })).toHaveValue('');
    await see(form, 'JSON');
    expect(written(form)).toEqual({ allowed_provider: 'vertex_ai', kind: 'api_key', name: 'main' });
  });

  const way = async (form: Form, name: string) => userEvent.click(await form.findByRole('radio', { name }));
  const secret = (form: Form) => form.findByLabelText('API key', { selector: 'input[type=password]' });

  it('json_view::the_first_choice_of_a_kind_or_a_provider_loses_nothing', async () => {
    let form = await open(CREDENTIAL);
    const doc = { allowed_provider: 'anthropic', name: 'main', payload: { api_key: 'sk-1', x: 1 } };
    await put(form, doc);
    expect(listed()).toEqual(['payload.api_key', 'payload.x']);
    await way(form, 'API key');
    expect(await secret(form)).toHaveValue('sk-1');
    expect(listed()).toEqual(['payload.x']);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ ...doc, kind: 'api_key' });
    await see(form, 'Form');
    // Another kind is another credential.
    await way(form, 'Workload identity');
    expect(listed()).toEqual([]);
    await way(form, 'API key');
    expect(await secret(form)).toHaveValue('');

    // What a provider takes only one of is that one.
    await put(form, { allowed_provider: 'anthropic', name: 'main', payload: { provider: 'openai', key_id: 'k-1' } });
    await way(form, 'Workload identity');
    expect(await form.findByLabelText('Key ID')).toHaveValue('k-1');
    expect(listed()).toEqual([]);
    await see(form, 'JSON');
    expect(written(form)).toMatchObject({ payload: { provider: 'anthropic', key_id: 'k-1' } });
    await see(form, 'Form');

    // The provider can be the first to be chosen, and be typed on the way there.
    const { allowed_provider: _, ...none } = doc;
    await put(form, none);
    const provider = form.getByRole('combobox', { name: 'Provider' });
    await userEvent.type(provider, 'google');
    expect(listed()).toEqual(['payload']);
    await userEvent.click(await screen.findByRole('option', { name: /^Google Vertex AI/ }));
    expect(await secret(form)).toHaveValue('sk-1');
    expect(listed()).toEqual(['payload.x']);
    await choose(form, /^Anthropic/);
    expect(listed()).toEqual([]);

    // The identity of the host is a payload that is written too.
    await put(form, { name: 'main', payload: {} });
    await way(form, 'AWS');
    expect(form.getByRole('checkbox', { name: /identity of the host/ })).toBeChecked();
    cleanup();

    form = await open(CREDENTIAL);
    // What a control has no use for does not take the rest along.
    await put(form, { ...doc, payload: { api_key: 5, x: 1 } });
    await way(form, 'API key');
    expect(await secret(form)).toHaveValue('');
    expect(listed()).toEqual(['payload.api_key', 'payload.x']);
    await userEvent.type(await secret(form), 'sk-2');
    expect(listed()).toEqual(['payload.x']);
    await send(form);
    await waitFor(() =>
      expect(sentTo('POST', CREDENTIALS)).toEqual([{ ...doc, kind: 'api_key', payload: { api_key: 'sk-2', x: 1 } }]),
    );
  });

  it('json_view::without_a_list_the_provider_that_was_written_is_one', async () => {
    answer('/admin/v1/meta/providers', refused);
    const form = await open(CREDENTIAL);
    const provider = () => form.getByLabelText('Provider');
    // Nobody knows when what is typed is the whole name of one.
    await put(form, { name: 'main', payload: { x: 1 } });
    await userEvent.type(provider(), 'anthropic');
    expect(listed()).toEqual(['payload.x']);
    await see(form, 'JSON');
    const doc = { allowed_provider: 'anthropic', name: 'main', payload: { x: 1 } };
    expect(written(form)).toEqual(doc);

    await put(form, { ...doc, name: 'other' });
    expect(listed()).toEqual(['payload.x']);
    await userEvent.clear(provider());
    expect(listed()).toEqual([]);
  });

  it('json_view::a_provider_the_gateway_does_not_know_is_one_too', async () => {
    const form = await open(CREDENTIAL);
    await put(form, { allowed_provider: 'nobody', name: 'main', payload: { api_key: 'sk-1', x: 1 } });
    expect(listed()).toEqual(['payload']);
    // What was written for one is not sent to another.
    await choose(form, /^Google Vertex AI/);
    expect(await secret(form)).toHaveValue('');
    expect(listed()).toEqual([]);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ allowed_provider: 'vertex_ai', kind: 'api_key', name: 'main' });
  });

  it('json_view::a_first_provider_empties_what_has_a_control', async () => {
    let form = await open(CREDENTIAL);
    // As it does without JSON: the key was filled in for something else.
    await way(form, 'API key');
    await userEvent.type(await secret(form), 'sk-1');
    await choose(form, /^Google Vertex AI/);
    expect(await secret(form)).toHaveValue('');
    expect(listed()).toEqual([]);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ allowed_provider: 'vertex_ai', kind: 'api_key' });

    await put(form, { kind: 'api_key', name: 'main', payload: { api_key: 'sk-1', x: 1 } });
    expect(await secret(form)).toHaveValue('sk-1');
    expect(listed()).toEqual(['payload.x']);
    await choose(form, /^Google Vertex AI/);
    expect(await secret(form)).toHaveValue('');
    expect(listed()).toEqual(['payload.x']);
    // One that does not have this kind takes another credential.
    await put(form, { kind: 'api_key', name: 'main', payload: { api_key: 'sk-1', x: 1 } });
    await choose(form, /^Amazon Bedrock/);
    expect(await form.findByLabelText('Access key ID')).toHaveValue('');
    expect(listed()).toEqual([]);
    cleanup();

    // A kind that is the only one there is needs no choice.
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS.filter(({ kind }) => kind === 'api_key') }));
    form = await open(CREDENTIAL);
    await userEvent.type(await secret(form), 'sk-1');
    await choose(form, /^Google Vertex AI/);
    expect(await secret(form)).toHaveValue('');
    expect(listed()).toEqual([]);
  });

  it('json_view::spaces_go_along_as_they_are_written', async () => {
    const form = await open(MODELS);
    const doc = { ...OPENAI, upstream_model: ' gpt-5 ', invocation_role: '  ' };
    await put(form, doc);
    expect(form.getByLabelText('Upstream model')).toHaveValue(' gpt-5 ');
    expect(listed()).toEqual(['invocation_role']);
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([doc]));
  });

  it('json_view::the_next_entry_starts_with_new_controls', async () => {
    const path = '/admin/v1/invitations';
    const submit: Submit = {
      method: 'POST',
      path,
      secret: 'token',
      fields: [
        text('name'),
        { name: 'title', label: 'name' },
        several('allowed_origins', 'free'),
        { name: 'expires_at', type: 'time' },
        { name: 'policy', type: 'limits' },
      ],
    };
    const element = (
      <AuthProvider>
        <label>
          Name
          <input />
        </label>
        <WriteForm actionKey="create" submit={submit} onDone={() => undefined} />
      </AuthProvider>
    );
    const reply = () => json({ id: GROUP, token: 'shown-once' });
    let release = holdBack(path);
    render(<RouterProvider router={createMemoryRouter([{ path: '*', element }])} />);
    const form = await opened('Create');
    const name = (at = 0) => form.getAllByLabelText('Name')[at] as HTMLElement;
    const origins = () => form.getByLabelText('Addresses it may be sent to');
    const until = () => form.getByLabelText('Expires at');
    fireEvent.change(until(), { target: { value: '2027-01-02T03:04:05' } });
    expect(until()).toHaveAttribute('step', '1');
    await userEvent.click(form.getByRole('button', { name: 'Edit as JSON' }));
    await userEvent.type(name(), 'a{Enter}');
    // An entry that is typed while the first one is on its way is one of neither.
    fireEvent.change(origins(), { target: { value: 'https://a' } });
    await release(reply());
    expect(await form.findByText('shown-once')).toBeInTheDocument();
    expect(sentTo('POST', path)).toHaveLength(1);
    expect(origins()).toHaveValue('');
    expect(until()).toHaveAttribute('step', '60');
    expect(form.getByRole('button', { name: 'Edit as JSON' })).toBeInTheDocument();
    // The reader goes on where they are.
    expect(name()).toHaveValue('');
    expect(name()).toHaveFocus();

    const outside = screen.getAllByLabelText('Name')[0] as HTMLElement;
    for (const goesOn of [origins, () => name(1), () => outside]) {
      await userEvent.click(form.getByRole('button', { name: 'I have copied it' }));
      release = holdBack(path);
      await userEvent.type(name(), 'b');
      await userEvent.type(origins(), '{Enter}');
      goesOn().focus();
      await release(reply());
      expect(await form.findByText('shown-once')).toBeInTheDocument();
      expect(goesOn()).toHaveFocus();
    }
    cleanup();

    // Where a credential can be of one kind only, that stays as it is, and so does the place of what it holds.
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS.filter(({ kind }) => kind === 'integration_secret') }));
    release = holdBack(CREDENTIALS);
    const credential = await open(CREDENTIAL);
    const secrets = () => credential.getAllByLabelText<HTMLInputElement>(/^Secret (name|value)$/).map(({ value }) => value);
    await userEvent.type(await credential.findByLabelText('Secret name'), 'one');
    await userEvent.type(credential.getByLabelText('Secret value'), 'shh');
    await userEvent.type(credential.getByLabelText('Name'), 'main');
    await userEvent.type(credential.getByLabelText('Addresses it may be sent to'), 'https://a.test{Enter}');
    await send(credential);
    await userEvent.click(credential.getByRole('button', { name: 'Add another' }));
    await userEvent.type(credential.getAllByLabelText('Secret value').at(-1) as HTMLElement, 'half');
    await release(json({ id: GROUP }));
    expect(sentTo('POST', CREDENTIALS)).toHaveLength(1);
    expect(secrets()).toEqual(['', '']);
    cleanup();

    // A control that is gone with the entry leaves the focus to none that is only called like it.
    answer('/admin/v1/meta/credential-kinds', () => json({ kinds: KINDS }));
    const other = await open(CREDENTIAL);
    await way(other, 'API key');
    await userEvent.type(other.getByLabelText('Name'), 'main');
    release = holdBack(CREDENTIALS);
    await userEvent.type(await secret(other), 'sk-1{Enter}');
    await release(json({ id: GROUP }));
    expect(sentTo('POST', CREDENTIALS)).toHaveLength(2);
    expect(other.queryByLabelText('API key', { selector: 'input[type=password]' })).toBeNull();
    expect(other.getByRole('radio', { name: 'API key' })).not.toHaveFocus();
  });

  it('json_view::what_was_said_of_a_field_is_over_in_the_other_view', async () => {
    const form = await open(MODELS);
    const { group_id: _, ...doc } = OPENAI;
    await put(form, doc);
    await userEvent.type(form.getByRole('combobox', { name: 'Model group' }), 'cha');
    await send(form);
    expect(await form.findByRole('alert')).toHaveTextContent('Model group is not valid.');
    expect(sentTo('POST', DEPLOYMENTS)).toEqual([]);
    await see(form, 'JSON');
    await see(form, 'Form');
    expect(form.queryByRole('alert')).toBeNull();
  });

  it('json_view::what_is_inside_of_a_value_is_looked_into', async () => {
    const form = await open(MODELS);
    await see(form, 'JSON');
    /** Asks for the form, which cannot show what is written. */
    async function stays(value: unknown, said: string) {
      write(form, value);
      await see(form, 'Form');
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toHaveTextContent(said);
    }
    const url = { kind: 'url', base_url: 'https://own.test' };
    // The port of a service has a control as soon as the address is one of a service.
    await stays({ endpoint: { ...url, port: 'abc' } }, 'The form cannot show endpoint.port: it must be a number.');
    await stays({ endpoint: { base_url: 'https://own.test' } }, 'The form cannot show endpoint.kind: it must be url or k8s_service.');
    await stays({ endpoint: { kind: 'k8s_service', allowed_cidrs: '10.0.0.0/8' } }, 'The form cannot show endpoint.allowed_cidrs: it must be a list of texts.');
    await stays({ provider: 'openai', params: { provider: { project: 5 } } }, 'The form cannot show params.provider.project: it must be a text.');
    await stays({ provider: 'openai', params: { provider: ['a'] } }, 'The form cannot show params.provider: it must be an object.');
    write(form, { endpoint: { ...url, port: 8080, x: 1 } });
    await see(form, 'Form');
    expect(listed()).toEqual(['endpoint.port', 'endpoint.x']);
    await userEvent.selectOptions(form.getByLabelText('Address type'), 'k8s_service');
    expect(form.getByLabelText('Port')).toHaveValue(8080);
    expect(listed()).toEqual(['endpoint.x']);
  });

  it('json_view::what_a_provider_settles_of_a_credential_cannot_be_rewritten', async () => {
    const form = await open(CREDENTIAL);
    await form.findByRole('group', { name: 'Authentication' });
    const doc = { allowed_provider: 'anthropic', kind: 'workload_identity', name: 'main' };
    await see(form, 'JSON');
    write(form, { ...doc, payload: { provider: 'openai', key_id: 'k-1' } });
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show payload.provider: it must be the value set for it');
    write(form, { ...doc, payload: { key_id: ['k-1'] } });
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show payload.key_id: it must be a text.');

    // Left out, it is there again. It is nothing that only JSON has, and neither is null.
    write(form, { ...doc, payload: { key_id: 'k-1', organization_id: 'org-1', x: 1, y: null } });
    await see(form, 'Form');
    expect(listed()).toEqual(['payload.x']);
    await send(form);
    await waitFor(() =>
      expect(sentTo('POST', CREDENTIALS)).toEqual([
        { ...doc, payload: { provider: 'anthropic', key_id: 'k-1', organization_id: 'org-1', x: 1, y: null } },
      ]),
    );
  });

  it('json_view::a_credential_waits_for_what_its_kinds_are', async () => {
    const live = runtime.fetch;
    let release: () => void = () => undefined;
    const held = new Promise<void>((done) => (release = done));
    runtime.fetch = async (input, init) => {
      if (String(input).includes('/meta/credential-kinds')) await held;
      return live(input, init);
    };
    let form = await open(CREDENTIAL);
    await see(form, 'JSON');
    write(form, { allowed_provider: 'bedrock', kind: 'api_key' });
    expect(view(form, 'Form')).toBeDisabled();
    act(release);
    await waitFor(() => expect(view(form, 'Form')).toBeEnabled());
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show kind: it must be one that its provider and owner can have.');
    // One that is not written is chosen as the form does it.
    write(form, { allowed_provider: 'bedrock', name: 'main', payload: { role_arn: 'arn:1', access_key_id: 'AKIA', secret_access_key: 'shh' } });
    await see(form, 'Form');
    isOn(form, 'Form');
    expect(form.getByLabelText('Role to assume (ARN)')).toHaveValue('arn:1');
    await see(form, 'JSON');
    expect(written(form)).toMatchObject({ allowed_provider: 'bedrock', kind: 'aws' });

    // Nothing is made for a provider that takes no credential, but what is written can be sent all the same.
    write(form, { allowed_provider: 'petals', name: 'main' });
    await see(form, 'Form');
    expect(form.queryByRole('button', { name: 'Create' })).toBeNull();
    await see(form, 'JSON');
    await send(form);
    await waitFor(() => expect(sentTo('POST', CREDENTIALS)).toEqual([{ allowed_provider: 'petals', name: 'main' }]));
    write(form, { allowed_provider: 'petals', kind: 'api_key' });
    await see(form, 'Form');
    isOn(form, 'JSON');
    cleanup();

    runtime.fetch = live;
    answer('/admin/v1/meta/providers', refused);
    answer('/admin/v1/meta/credential-kinds', refused);
    form = await open(CREDENTIAL);
    const doc = { kind: 'new_one', payload: { token: 'shh' }, name: 'main' };
    await put(form, doc);
    isOn(form, 'Form');
    expect(form.getByDisplayValue('new_one')).toBeInTheDocument();
    expect(listed()).toEqual([]);
    await send(form);
    await waitFor(() => expect(sentTo('POST', CREDENTIALS).at(-1)).toEqual(doc));
  });

  it('json_view::the_secrets_of_a_credential_are_covered', async () => {
    let form = await open(CREDENTIAL);
    await form.findByRole('group', { name: 'Authentication' });
    await see(form, 'JSON');
    const doc = { name: 'main', kind: 'aws', payload: { secret_access_key: 'shh', role_arn: 'arn:1', other: 'x' } };
    write(form, doc);
    expect(covered()).toEqual(['"shh"', '"x"']);
    expect(document.querySelector('pre.json')).toHaveTextContent('"role_arn": "arn:1"');
    await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
    expect(covered()).toEqual([]);
    // Shown is what is on show: the next time it is covered again.
    await see(form, 'Form');
    await see(form, 'JSON');
    expect(covered()).toEqual(['"shh"', '"x"']);
    // Of a name that is written twice, the gateway takes one, and both are secrets.
    write(form, '{"kind": "aws", "payload": {"secret_access_key": "one", "secret_access_key": "two"}}');
    expect(covered()).toEqual(['"one"', '"two"']);
    // A key in the place of all that a credential holds is one too, and so is what nobody knows the kind of.
    write(form, { kind: 'aws', payload: 'sk-2' });
    expect(covered()).toEqual(['"sk-2"']);
    for (const [first, second, secrets] of [
      ['"sk-1"', '{"secret_access_key": "two"}', ['"sk-1"', '"two"']],
      ['{"secret_access_key": "one", "role_arn": "arn:1"}', '{"secret_access_key": "two", "role_arn": "arn:2"}', ['"one"', '"two"']],
      ['["sk-1", {"role_arn": "sk-2"}, 3, true, null]', '{"role_arn": "arn:2"}', ['"sk-1"', '"sk-2"', '3', 'true', 'null']],
      ['{"role_arn": "arn:1", "x": 1}', '"sk-2"', ['1', '"sk-2"']],
      ['5', 'null', ['5', 'null']],
    ] as const) {
      write(form, `{"kind": "aws", "payload": ${first}, "payload": ${second}}`);
      expect(covered(), `${first}, ${second}`).toEqual(secrets);
    }
    write(form, { kind: 'new_one', payload: { role_arn: 'arn:1' } });
    expect(covered()).toEqual(['"arn:1"']);
    cleanup();

    answer('/admin/v1/meta/credential-kinds', refused);
    form = await open(CREDENTIAL);
    await see(form, 'JSON');
    write(form, { name: 'main', kind: 'aws', payload: { secret_access_key: 'shh', role_arn: 'arn:1' } });
    expect(covered()).toEqual(['"shh"', '"arn:1"']);
    cleanup();

    // The form has no field for these, and its page says that they are secrets.
    renderApp('/mcp-servers?section=tool_test_list_call');
    form = await opened('Test and list tools');
    await see(form, 'JSON');
    write(form, { server_id: 's-1', server: { url: 'https://a.test', static_headers: { authorization: 'Bearer 1' } } });
    expect(covered()).toEqual(['"Bearer 1"']);
    cleanup();

    form = await open(MODELS);
    await see(form, 'JSON');
    expect(form.queryByRole('button', { name: 'Show secrets' })).toBeNull();
  });

  describe('of a member', () => {
    const ANN = '01ARZ3NDEKTSV4RRFFQ69G5FB2';
    const MEMBERS = `/admin/v1/teams/${TEAM}/members`;

    async function openMember() {
      renderApp('/teams?section=members_incl_bulk');
      await userEvent.click(within(await screen.findByRole('form', { name: 'Choose what to show' })).getByRole('combobox'));
      await userEvent.click(await screen.findByRole('option', { name: /support/ }));
      await userEvent.click(await screen.findByRole('button', { name: 'Create' }));
      return within(screen.getByRole('form', { name: 'Create' }));
    }

    it('json_view::an_email_becomes_the_id_of_its_user', async () => {
      answer('/admin/v1/users', () => json({ items: [{ id: ANN, email: 'ann@example.test' }], next_cursor: null }));
      let refuse = true;
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const reply = await live(input, init);
        return refuse && String(input).endsWith(MEMBERS) && init?.method === 'POST' ? refused() : reply;
      };
      const form = await openMember();
      await see(form, 'JSON');
      expect(editor(form)).toHaveAccessibleDescription(
        'user_id can also be an email. If nobody has it yet, a new user is created first.',
      );
      const text = '{"user_id": "Ann@example.test", "role": "member", "x": "b@example.test"}';
      write(form, text);
      await send(form);
      const sent = { user_id: ANN, role: 'member', x: 'b@example.test' };
      await form.findByRole('alert');
      expect(sentTo('POST', MEMBERS)).toEqual([sent]);
      expect(editor(form)).toHaveValue(text);
      refuse = false;
      await send(form);
      await waitFor(() => expect(sentTo('POST', MEMBERS)).toEqual([sent, sent]));
      expect(sentTo('POST', '/admin/v1/users')).toEqual([]);
    });

    it('json_view::who_is_chosen_meanwhile_stays_chosen', async () => {
      answer('/admin/v1/users', () => json({ items: [], next_cursor: null }));
      const release = holdBack('/admin/v1/users');
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const reply = await live(input, init);
        return String(input).endsWith(MEMBERS) && init?.method === 'POST' ? refused() : reply;
      };
      const form = await openMember();
      const member = form.getByRole('combobox', { name: 'User' });
      await userEvent.selectOptions(form.getByLabelText('Role'), 'member');
      await userEvent.type(member, 'ann@example.test');
      await send(form);
      await waitFor(() => expect(sentTo('POST', '/admin/v1/users')).toEqual([{ email: 'ann@example.test' }]));
      await userEvent.clear(member);
      await userEvent.type(member, 'bob@example.test');
      await release(json({ id: ANN }, 201));
      await form.findByText('internal: no');
      expect(sentTo('POST', MEMBERS)).toEqual([{ user_id: ANN, role: 'member' }]);
      expect(member).toHaveValue('bob@example.test');
    });

    it('json_view::an_email_is_only_for_who_makes_users', async () => {
      caller.permissions = caller.permissions?.filter((one) => one !== 'users:write') ?? [];
      caller.grants = [{ role: 'org_admin', scope: { type: 'org', id: ORG } }];
      const form = await openMember();
      await see(form, 'JSON');
      expect(editor(form)).not.toHaveAccessibleDescription();
      const doc = { user_id: 'ann@example.test', role: 'member' };
      write(form, doc);
      await send(form);
      await waitFor(() => expect(sentTo('POST', MEMBERS)).toEqual([doc]));
    });
  });

  it('json_view::a_refusal_keeps_the_text_and_a_success_starts_again', async () => {
    let reply = () =>
      json({ error: { code: 'validation_failed', message: 'It is refused.', details: { fields: [{ path: 'payload.api_key', reason: 'is too short' }] } } }, 422);
    answer(CREDENTIALS, () => reply());
    const form = await open(CREDENTIAL);
    await form.findByRole('group', { name: 'Authentication' });
    await see(form, 'JSON');
    const text = '{"name":"main", "kind":"api_key", "payload":{"api_key":"k"}}';
    write(form, text);
    await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
    await send(form);
    expect(await form.findByRole('alert')).toHaveTextContent('payload.api_key is too short');
    expect(editor(form)).toHaveValue(text);
    // It is said until the other view is on show.
    await see(form, 'Form');
    expect(form.queryByRole('alert')).toBeNull();
    await see(form, 'JSON');
    write(form, text);
    await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));

    reply = () => json({ id: 'c-1' }, 201);
    await send(form);
    await waitFor(() => expect(written(form)).toEqual({}));
    isOn(form, 'JSON');
    expect(form.getByRole('button', { name: 'Show secrets' })).toHaveAttribute('aria-pressed', 'false');
    expect(sentTo('POST', CREDENTIALS)).toEqual([JSON.parse(text), JSON.parse(text)]);
  });

  it('json_view::the_identity_of_the_host_is_not_left_over', async () => {
    const form = await open(CREDENTIAL);
    await choose(form, /^Amazon Bedrock/);
    const host = () => form.getByRole('checkbox', { name: /identity of the host/ });
    await userEvent.click(host());
    await userEvent.type(form.getByLabelText('Name'), 'one');
    await see(form, 'JSON');
    const doc = { allowed_provider: 'bedrock', kind: 'aws', payload: {}, name: 'one' };
    expect(written(form)).toEqual(doc);
    await send(form);
    await waitFor(() => expect(sentTo('POST', CREDENTIALS)).toEqual([doc]));
    await waitFor(() => expect(written(form)).toEqual({}));
    // Nobody said it of the next one.
    write(form, { ...doc, payload: { role_arn: 'arn:1' } });
    await see(form, 'Form');
    expect(form.getByLabelText('Role to assume (ARN)')).toHaveValue('arn:1');
    expect(host()).not.toBeChecked();
    // Nothing in a payload says it, and a key in it says that it is not.
    await put(form, doc);
    expect(host()).toBeChecked();
    await put(form, { ...doc, payload: { access_key_id: 'AKIA' } });
    expect(host()).not.toBeChecked();
  });

  it('json_view::create_pressed_twice_sends_once', async () => {
    const release = holdBack(DEPLOYMENTS);
    const form = await open(MODELS);
    await see(form, 'JSON');
    write(form, OPENAI);
    const create = form.getByRole('button', { name: 'Create' });
    // Both before the page is drawn again.
    act(() => {
      create.click();
      create.click();
    });
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([OPENAI]));
    await release(refused());
    expect(sentTo('POST', DEPLOYMENTS)).toEqual([OPENAI]);
    // It can be sent again once it is answered.
    await send(form);
    await waitFor(() => expect(sentTo('POST', DEPLOYMENTS)).toEqual([OPENAI, OPENAI]));
  });

  it('json_view::the_view_can_be_changed_while_it_is_sent', async () => {
    const release = holdBack(DEPLOYMENTS);
    const form = await open(MODELS);
    await see(form, 'JSON');
    write(form, { ...OPENAI, enabled: false });
    await send(form);
    await see(form, 'Form');
    isOn(form, 'Form');
    await release(refused());
    expect(await form.findByRole('alert')).toHaveTextContent('internal: no');
    expect(form.getByLabelText('Upstream model')).toHaveValue('gpt-5');
    expect(listed()).toEqual(['enabled']);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ ...OPENAI, enabled: false });
  });

  it('json_view::what_a_form_adds_to_each_request_is_seen', async () => {
    renderApp('/guardrails?section=realtime_test');
    let form = await opened('Test');
    await see(form, 'JSON');
    expect(written(form)).toEqual({ mode: 'realtime_input_transcription' });
    write(form, { mode: 'pre_call', draft: {}, texts: ['a'] });
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show mode: it must be the value set for it');
    // Left out, the form puts it in again.
    write(form, { draft: {}, texts: ['a'] });
    await see(form, 'Form');
    await see(form, 'JSON');
    expect(written(form)).toEqual({ mode: 'realtime_input_transcription', draft: {}, texts: ['a'] });
    cleanup();

    renderApp('/chat/integrations?section=one_click_key_with_integration_prefix');
    form = await opened('Create');
    await see(form, 'JSON');
    expect(written(form)).not.toHaveProperty('name');
    await see(form, 'Form');
    await userEvent.type(form.getByLabelText('Name'), 'slack');
    await see(form, 'JSON');
    expect(written(form)).toMatchObject({ name: 'integration-slack' });
    write(form, { name: 'slack' });
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show name: it must be a text with the prefix');
    write(form, { name: 'integration-teams' });
    await see(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('teams');
  });

  it('json_view::a_form_of_one_document_has_no_switch', async () => {
    for (const [address, name] of [
      ['/admin-panel?section=read_only_status_and_test', 'Test'],
      ['/logging-and-alerts?section=service_connectivity_test', 'Test'],
      ['/prompts?section=dotprompt_convert', 'Convert'],
    ] as const) {
      renderApp(address);
      const form = await opened(name);
      expect(form.queryByRole('group', { name: 'View' })).toBeNull();
      cleanup();
    }
  });

  describe('and the edit of a row', () => {
    const ROW = '01ARZ3NDEKTSV4RRFFQ69G5FR1';
    const TEAMS = '/admin/v1/teams';
    const GROUPS = '/admin/v1/access-groups';
    const MCP = '/admin/v1/mcp-servers';
    const SAVE = 'Save changes';

    beforeEach(() => {
      caller.permissions = [
        ...(caller.permissions ?? []),
        'teams:write',
        'limits:write',
        'access_groups:read',
        'access_groups:write',
        'router_profiles:read',
        'router_profiles:write',
        'tools:read',
        'tools:write',
      ];
    });

    /** A row the gateway keeps in `list`, at version 3 to begin with. What is written to a path below its own changes it
     * as `apply` says, and is refused at any other version. `kept.wait` is what the answer to a write waits for: it says
     * what the row was once it was written, or what `kept.reply` says, whatever becomes of the row meanwhile. */
    function keep(
      list: string,
      doc: Record<string, unknown> = {},
      apply: (held: Record<string, unknown>, body: Record<string, unknown>) => object = (held, body) => ({ ...held, ...body }),
    ) {
      const path = `${list}/${ROW}`;
      const kept = {
        doc: { id: ROW, name: 'main', ...doc } as Record<string, unknown>,
        version: 3,
        wait: Promise.resolve(),
        reply: undefined as (() => Response) | undefined,
        path,
      };
      const rest = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const other = await rest(input, init);
        const { pathname } = new URL(String(input), 'http://gateway.test');
        const now = () => ({ ...kept.doc, version: kept.version });
        const said = () => {
          const reply = json(now());
          reply.headers.set('etag', `"${String(kept.version)}"`);
          return reply;
        };
        if ((init?.method ?? 'GET') === 'GET') {
          return pathname === list ? json({ items: [now()], next_cursor: null }) : pathname === path ? said() : other;
        }
        if (!pathname.startsWith(path) || init?.method === 'POST') return other;
        const at = new Headers(init?.headers).get('if-match');
        if (at !== null && at !== `"${String(kept.version)}"`) {
          return json({ error: { code: 'version_conflict', message: 'no', details: null } }, 412);
        }
        kept.doc = apply(kept.doc, JSON.parse(String(init?.body)) as Record<string, unknown>) as Record<string, unknown>;
        kept.version += 1;
        const answered = kept.reply?.() ?? said();
        await kept.wait;
        return answered;
      };
      return kept;
    }
    /** What somebody else makes of the row meanwhile. */
    function change(kept: ReturnType<typeof keep>, doc: object) {
      kept.doc = { ...kept.doc, ...doc };
      kept.version += 1;
    }
    /** Makes the answers to what is written wait until the function that comes back is called. */
    function holdAnswers(kept: ReturnType<typeof keep>) {
      let letGo: () => void = () => undefined;
      kept.wait = new Promise<void>((done) => (letGo = done));
      return () => act(async () => letGo());
    }

    /** The form called `name` in the details of the row on the page at `address`. */
    async function edit(address: string, name = SAVE) {
      renderApp(address);
      await userEvent.click(await screen.findByRole('button', { name: new RegExp(`^Details .*${ROW}$`) }));
      return opened(name);
    }
    /** What was written to a path of the row, with the version it was written at. */
    const writes = () =>
      asked.filter(({ method, path }) => (method === 'PATCH' || method === 'PUT') && path.includes(ROW)).map(({ body, ifMatch }) => [body, ifMatch]);
    const last = () => writes().at(-1)?.[0];
    const save = async (form: Form, name = SAVE) => {
      await waitFor(() => expect(form.getByRole('button', { name })).toBeEnabled());
      await send(form, name);
    };
    /** Saves, and waits until the row is read again. */
    async function saved(form: Form, name = SAVE) {
      const before = writes().length;
      await save(form, name);
      await waitFor(() => expect(writes()).toHaveLength(before + 1));
      await waitFor(() => expect(form.getByRole('button', { name })).toBeEnabled());
      await form.findByText('Saved');
    }
    const retype = async (box: HTMLElement, value: string) => {
      await userEvent.clear(box);
      if (value !== '') await userEvent.type(box, value);
    };
    const entries = (form: Form, name: string) =>
      [...(form.queryByRole('list', { name: `${name}: added` })?.children ?? [])].map((item) => item.firstChild?.textContent);
    const refusal = (form: Form) => form.getByRole('alert');

    it('row_json::a_patch_sends_only_what_differs', async () => {
      const kept = keep(TEAMS, { allowed_tags: ['eu'], default_tags: [], policies: ['p-1'], allowed_prompts: null });
      const form = await edit('/teams');
      isOn(form, 'Form');
      await retype(form.getByLabelText('Name'), 'typed');
      await see(form, 'JSON');
      // With what is not saved yet, and without what has no value.
      expect(written(form)).toEqual({ name: 'typed', allowed_tags: ['eu'], policies: ['p-1'] });
      expect(editor(form)).toHaveAccessibleDescription('What is not written does not change.');
      write(form, { name: 'other', allowed_tags: ['eu'], default_tags: [], allowed_prompts: null });
      await saved(form);
      expect(writes()).toEqual([[{ name: 'other' }, '"3"']]);
      // It stays where it is, with what is there now.
      isOn(form, 'JSON');
      expect(written(form)).toEqual({ name: 'other', allowed_tags: ['eu'], policies: ['p-1'] });

      await save(form);
      expect(refusal(form)).toHaveTextContent('Nothing to save');
      write(form, { name: 'other', allowed_prompts: null });
      await save(form);
      expect(refusal(form)).toHaveTextContent('Nothing to save');
      expect(writes()).toHaveLength(1);

      // What is written is sent, whether the form has a field for it or not.
      const doc = { name: null, policies: [], allowed_tags: ['eu'], blocked: true };
      write(form, doc);
      await saved(form);
      expect(writes()[1]).toEqual([{ name: null, policies: [], blocked: true }, '"4"']);
      expect(kept.version).toBe(5);

      // It is so from the form too: null where there is nothing is no change.
      await put(form, { name: 'd', allowed_prompts: null });
      expect(listed()).toEqual(['allowed_prompts']);
      await saved(form);
      expect(last()).toEqual({ name: 'd' });
    });

    it('row_json::only_an_object_is_sent', async () => {
      keep(TEAMS);
      const form = await edit('/teams');
      await see(form, 'JSON');
      for (const text of ['[]', 'null', '"a"', '5']) {
        write(form, text);
        await save(form);
        expect(refusal(form)).toHaveTextContent('The document must be a JSON object.');
        await see(form, 'Form');
        isOn(form, 'JSON');
      }
      write(form, '{"name": ');
      await save(form);
      expect(refusal(form)).toBeInTheDocument();
      expect(writes()).toEqual([]);
    });

    it('row_json::the_form_sends_what_was_written_with_what_it_has_fields_for', async () => {
      keep(TEAMS, { allowed_tags: ['eu'], default_tags: ['eu'], policies: ['p-1'], allowed_prompts: ['q'] });
      const form = await edit('/teams');
      await put(form, { name: 'b', allowed_tags: [], policies: null, blocked: true });
      expect(form.getByLabelText('Name')).toHaveValue('b');
      // What a PATCH does not write is as it was.
      expect(entries(form, 'Allowed tags')).toEqual([]);
      expect(entries(form, 'Default tags')).toEqual(['eu']);
      expect(listed()).toEqual(['policies', 'blocked']);
      await retype(form.getByLabelText('Name'), 'c');
      expect(listed()).toEqual(['policies', 'blocked']);
      await saved(form);
      expect(last()).toEqual({ name: 'c', allowed_tags: [], policies: null, blocked: true });
      // It was saved, and is kept no longer.
      expect(listed()).toEqual([]);

      // What is filled in wins over what is kept.
      await put(form, { allowed_prompts: null });
      expect(listed()).toEqual(['allowed_prompts']);
      await userEvent.type(form.getByLabelText('Policies'), 'p-2{Enter}');
      await userEvent.type(form.getByLabelText('Allowed prompts'), 'r{Enter}');
      expect(listed()).toEqual([]);
      await saved(form);
      expect(last()).toEqual({ policies: ['p-2'], allowed_prompts: ['r'] });
    });

    const SERVER = {
      owner_org: null,
      name: 'docs',
      alias: 'd',
      short_prefix: null,
      transport: 'http',
      url: 'https://mcp.test/mcp',
      protocol_version: null,
      stdio_spec_id: null,
      openapi_spec_id: null,
      auth: { kind: 'none' },
      static_header_names: [],
      forward_headers: ['x-a'],
      visibility: 'granted',
      network_exposure: 'public',
      default_cost_per_query: '0.01',
      credential_id: 'c-1',
    };
    const HELD = 'default_cost_per_query, credential_id, variables_credential_id, oauth_client, settings';

    it('row_json::a_put_sends_what_is_written_and_says_what_is_lost', async () => {
      keep(MCP, SERVER);
      let form = await edit('/mcp-servers');
      const EVERY = 'Every field is saved. One that is left blank is removed, or goes back to its default.';
      expect(form.getByText(EVERY)).toBeInTheDocument();
      await see(form, 'JSON');
      // The form says of its fields what the JSON says of its members.
      expect(form.queryByText(EVERY)).toBeNull();
      const { owner_org: _, short_prefix: __, static_header_names: ___, credential_id: ____, ...rest } = SERVER;
      expect(written(form)).toEqual(Object.fromEntries(Object.entries(rest).filter(([, value]) => value !== null)));
      expect(editor(form)).toHaveAccessibleDescription(
        `What is not written is cleared or goes back to its default. Not written, these stay as they are: ${HELD}.`,
      );
      const doc = { name: 'docs', transport: 'http', auth: { kind: 'none' }, credential_id: null };
      write(form, doc);
      await see(form, 'Form');
      // What is not written is lost, unless the gateway keeps it.
      expect(form.getByLabelText('Alias')).toHaveValue('');
      expect(entries(form, 'Forwarded headers')).toEqual([]);
      expect(form.getByLabelText('Default price per call (0 if free)')).toHaveValue('0.01');
      expect(listed()).toEqual(['credential_id']);
      await see(form, 'JSON');
      expect(written(form)).toEqual({ ...doc, forward_headers: [], default_cost_per_query: '0.01' });
      write(form, doc);
      await saved(form);
      expect(writes()).toEqual([[doc, '"3"']]);
      cleanup();

      // Where every member has to be there, nothing can be left out.
      const TOOLS = '/admin/v1/tools';
      keep(TOOLS, { policy: { policy: 'allow', version: 2 } });
      form = await edit('/tool-policies', 'Replace policy');
      await see(form, 'JSON');
      expect(editor(form)).toHaveAccessibleDescription('');
    });

    const [FIRST, SECOND, SERVED_BY] = ['01ARZ3NDEKTSV4RRFFQ69G5FM1', '01ARZ3NDEKTSV4RRFFQ69G5FM2', '01ARZ3NDEKTSV4RRFFQ69G5FS1'];

    it('row_json::what_a_put_keeps_is_shown_as_it_was_read', async () => {
      const kept = keep(GROUPS, { model_group_ids: [FIRST], mcp_server_ids: [SERVED_BY] });
      const form = await edit('/access-groups', 'Set members');
      await see(form, 'JSON');
      expect(written(form)).toEqual({ model_group_ids: [FIRST], mcp_server_ids: [SERVED_BY] });
      // No member is lost: each kind of them is left alone.
      expect(editor(form)).toHaveAccessibleDescription(
        'Not written, these stay as they are: model_group_ids, mcp_server_ids, claude_code_plugin_ids.',
      );
      write(form, { model_group_ids: [SECOND] });
      await saved(form, 'Set members');
      expect(writes()).toEqual([[{ model_group_ids: [SECOND] }, '"3"']]);
      expect(kept.doc).toMatchObject({ model_group_ids: [SECOND], mcp_server_ids: [SERVED_BY] });

      await put(form, { model_group_ids: [FIRST] });
      expect(entries(form, 'MCP servers')).toEqual([SERVED_BY]);
      await saved(form, 'Set members');
      expect(last()).toEqual({ model_group_ids: [FIRST], mcp_server_ids: [SERVED_BY] });
    });

    it('row_json::a_cleared_field_is_said_the_way_it_is_sent', async () => {
      const PROFILES = '/admin/v1/router-profiles';
      keep(PROFILES, { kind: 'latency', config: { a: 1 }, default_target: 'chat', tags: ['eu'] });
      const form = await edit('/models-and-endpoints?section=smart_router_config_test_validate');
      await retype(form.getByLabelText('Name'), '');
      await retype(form.getByLabelText('Default target model group'), '');
      await userEvent.click(form.getByRole('button', { name: 'Remove eu' }));
      await see(form, 'JSON');
      // The form does not clear the name either.
      const cleared = { config: { a: 1 }, default_target: null, tags: [] };
      expect(written(form)).toEqual(cleared);
      // The same when it was in the JSON on the way.
      write(form, { ...cleared, config: { a: 2 } });
      await see(form, 'Form');
      expect(listed()).toEqual([]);
      expect(form.getByLabelText('Name')).toHaveValue('main');
      expect(form.getByLabelText('Default target model group')).toHaveValue('');
      await see(form, 'JSON');
      expect(written(form)).toEqual({ ...cleared, name: 'main', config: { a: 2 } });
      await see(form, 'Form');
      await saved(form);
      expect(last()).toEqual({ config: { a: 2 }, default_target: null, tags: [] });
    });

    it('row_json::what_the_gateway_does_not_return_is_named_and_replaced_when_written', async () => {
      const { policies: _, ...rest } = { policies: 0, allowed_models: ['gpt-5'], allowed_tags: [], default_tags: [], team_id: TEAM, state: 'active' };
      keep('/admin/v1/keys', rest, (held, { policies: __, ...body }) => ({ ...held, ...body }));
      const form = await edit('/api-keys?section=edit_models_tags_limits_object_permissions');
      await see(form, 'JSON');
      expect(written(form)).toEqual({ name: 'main', allowed_models: ['gpt-5'] });
      expect(editor(form)).toHaveAccessibleDescription(
        'What is not written does not change. The gateway does not return these, and they stay as they are unless they are written: policies, allowed_prompts, allowed_search_tools.',
      );
      write(form, { name: 'main', policies: ['p-1'] });
      await see(form, 'Form');
      const group = (name: string) => within(form.getByRole('group', { name }));
      expect(group('Policies').getByRole('radio', { name: 'Replace' })).toBeChecked();
      expect(entries(form, 'Policies')).toEqual(['p-1']);
      expect(group('Allowed prompts').getByRole('radio', { name: 'Keep current' })).toBeChecked();
      await saved(form);
      expect(last()).toEqual({ policies: ['p-1'] });
      // Written once: the next one leaves it alone again.
      expect(group('Policies').getByRole('radio', { name: 'Keep current' })).toBeChecked();
      await see(form, 'JSON');
      expect(written(form)).toEqual({ name: 'main', allowed_models: ['gpt-5'] });

      // What is chosen in the form is in the JSON, and none of it is one too.
      await see(form, 'Form');
      await userEvent.click(group('Policies').getByRole('radio', { name: 'Replace' }));
      await see(form, 'JSON');
      expect(written(form)).toMatchObject({ policies: [] });
      write(form, { policies: null });
      await see(form, 'Form');
      expect(group('Policies').getByRole('radio', { name: 'Replace' })).toBeChecked();
      expect(listed()).toEqual(['policies']);
      // To keep it is to write nothing of it.
      await userEvent.click(group('Policies').getByRole('radio', { name: 'Keep current' }));
      expect(listed()).toEqual([]);
      await save(form);
      await form.findByText('Nothing to save');
      expect(writes()).toHaveLength(1);
    });

    it('row_json::saving_without_the_headers_asks_first', async () => {
      keep(MCP, { ...SERVER, static_header_names: ['X-Key', 'X-Org'] }, (held, { static_headers: _, ...body }) => ({ ...held, ...body }));
      const form = await edit('/mcp-servers');
      const ask = async () => within(await screen.findByRole('dialog'));
      await save(form);
      await userEvent.click((await ask()).getByRole('button', { name: 'Cancel' }));
      await see(form, 'JSON');
      expect(editor(form)).toHaveAccessibleDescription(
        /static_headers: The gateway has X-Key, X-Org and does not return the values\. Not written, they are removed\.$/,
      );
      await save(form);
      const dialog = await ask();
      expect(dialog.getByText(/X-Key, X-Org/)).toBeInTheDocument();
      expect(writes()).toEqual([]);
      const doc = written(form);
      await userEvent.click(dialog.getByRole('button', { name: 'Confirm' }));
      await form.findByText('Saved');
      expect(writes()).toEqual([[doc, '"3"']]);

      // Null takes them away too, from either view.
      await waitFor(() => expect(form.getByRole('button', { name: SAVE })).toBeEnabled());
      write(form, { ...(doc as object), static_headers: null });
      await save(form);
      await userEvent.click((await ask()).getByRole('button', { name: 'Cancel' }));
      await see(form, 'Form');
      expect(listed()).toEqual(['static_headers']);
      await save(form);
      await userEvent.click((await ask()).getByRole('button', { name: 'Cancel' }));

      // There is nothing to ask when they are written.
      await see(form, 'JSON');
      write(form, { ...(doc as object), static_headers: { 'X-Key': 'v-1' } });
      expect(covered()).toEqual(['"v-1"']);
      await saved(form);
      expect(last()).toMatchObject({ static_headers: { 'X-Key': 'v-1' } });
      expect(editor(form).value).not.toContain('v-1');
    });

    /** Reads the row again: its other form is saved at a version that is gone, and loads the latest one. */
    async function reread() {
      const other = await opened('Replace limit policy');
      await see(other, 'JSON');
      write(other, { policy: null });
      await save(other, 'Replace limit policy');
      const reads = () => asked.filter(({ method, path }) => method === 'GET' && path === `${TEAMS}/${ROW}`).length;
      const before = reads();
      await userEvent.click(await other.findByRole('button', { name: 'Load the latest version' }));
      await waitFor(() => expect(reads()).toBe(before + 1));
      await waitFor(() => expect(other.getByRole('button', { name: 'Replace limit policy' })).toBeEnabled());
    }
    const conflicts = (form: Form) => form.findByText(/^This item changed since you opened it/);

    it('row_json::a_reread_keeps_what_was_written', async () => {
      const read = { allowed_tags: ['eu'], default_tags: ['eu'], policies: ['p-1'] };
      let kept = keep(TEAMS, read);
      let form = await edit('/teams');
      await see(form, 'JSON');
      // What was changed goes on top of what is there now, and what was left out stays so.
      write(form, { name: 'main', allowed_tags: ['eu', 'us'], default_tags: ['eu'], blocked: true });
      change(kept, { name: 'theirs' });
      await reread();
      expect(written(form)).toEqual({ name: 'theirs', allowed_tags: ['eu', 'us'], default_tags: ['eu'], blocked: true });
      expect(editor(form).value).toContain('\n  "name": "theirs"');
      await saved(form);
      expect(last()).toEqual({ allowed_tags: ['eu', 'us'], blocked: true });
      expect(writes().at(-1)?.[1]).toBe('"4"');
      cleanup();

      // What says the same already stays as it is laid out, and to leave something out is not to change it.
      kept = keep(TEAMS, read);
      form = await edit('/teams');
      await see(form, 'JSON');
      const own = '{ "name": "mine"\n}';
      write(form, own);
      change(kept, { allowed_tags: ['us'] });
      await reread();
      expect(editor(form).value).toBe(own);
      await saved(form);
      expect(writes().at(-1)).toEqual([{ name: 'mine' }, '"4"']);
      cleanup();

      // Both changed the same: the edit stays at the version it was made at.
      kept = keep(TEAMS, read);
      form = await edit('/teams');
      await see(form, 'JSON');
      write(form, { name: 'mine' });
      let text = editor(form).value;
      change(kept, { name: 'theirs' });
      await reread();
      expect(editor(form).value).toBe(text);
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ name: 'mine' }, '"3"']);
      cleanup();

      // What is not whole is left alone.
      kept = keep(TEAMS, read);
      form = await edit('/teams');
      await see(form, 'JSON');
      text = '{"allowed_tags": ["us"';
      write(form, text);
      change(kept, { name: 'theirs' });
      await reread();
      expect(editor(form).value).toBe(text);
      write(form, `${text}]}`);
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ allowed_tags: ['us'] }, '"3"']);
      cleanup();

      // Nothing was written: the JSON is that of what is there now.
      kept = keep(TEAMS, read);
      form = await edit('/teams');
      await see(form, 'JSON');
      change(kept, { name: 'theirs' });
      await reread();
      expect(written(form)).toEqual({ name: 'theirs', ...read });
    });

    it('row_json::a_reread_keeps_what_went_into_the_form', async () => {
      let kept = keep(TEAMS, { allowed_tags: ['eu'], policies: ['p-1'], blocked: false });
      let form = await edit('/teams');
      await put(form, { name: 'mine', policies: null, blocked: true });
      change(kept, { allowed_tags: ['us'] });
      await reread();
      expect(form.getByLabelText('Name')).toHaveValue('mine');
      expect(entries(form, 'Allowed tags')).toEqual(['us']);
      expect(listed()).toEqual(['policies', 'blocked']);
      await saved(form);
      expect(writes().at(-1)).toEqual([{ name: 'mine', policies: null, blocked: true }, '"4"']);
      cleanup();

      // What is kept can be what somebody else changed too.
      kept = keep(TEAMS, { blocked: false });
      form = await edit('/teams');
      await put(form, { blocked: true });
      change(kept, { blocked: null });
      await reread();
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ blocked: true }, '"3"']);
      cleanup();

      // So can what is typed.
      kept = keep(TEAMS);
      form = await edit('/teams');
      await retype(form.getByLabelText('Name'), 'mine');
      change(kept, { name: 'theirs' });
      await reread();
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ name: 'mine' }, '"3"']);
    });

    it('row_json::what_is_left_out_of_a_put_is_a_change', async () => {
      // What is not written is cleared, but for what the gateway keeps.
      const cleared = { alias: null, url: null, protocol_version: null, forward_headers: [], visibility: 'granted', network_exposure: 'public' };
      const kept = keep(MCP, SERVER, (held, body) => ({ ...held, ...cleared, ...body }));
      const form = await edit('/mcp-servers');
      const doc = { name: 'docs', transport: 'http', auth: { kind: 'none' }, url: 'https://mcp.test/mcp' };
      await see(form, 'JSON');
      write(form, doc);
      let letGo = holdAnswers(kept);
      await save(form);
      write(form, { ...doc, alias: 'e' });
      await letGo();
      await form.findByText('Saved');
      // What is saved that way is no conflict with itself.
      await saved(form);
      expect(writes()[0]).toEqual([doc, '"3"']);
      expect(writes()[1]?.[0]).toMatchObject({ ...doc, alias: 'e' });
      expect(writes()[1]?.[1]).toBe('"4"');

      // Nor is a list that it left out what somebody else changed, who changed something else.
      write(form, doc);
      letGo = holdAnswers(kept);
      await save(form);
      write(form, { ...doc, alias: 'f' });
      change(kept, { default_cost_per_query: '0.02' });
      await letGo();
      await form.findByText('Saved');
      await saved(form);
      expect(writes().at(-1)?.[0]).toMatchObject({ ...doc, alias: 'f' });
      expect(writes().at(-1)?.[1]).toBe('"7"');

      // Somebody else changed what the reader takes away.
      write(form, doc);
      letGo = holdAnswers(kept);
      await save(form);
      const { url: _, ...rest } = doc;
      write(form, rest);
      change(kept, { url: 'https://theirs.test/mcp' });
      await letGo();
      await form.findByText('Saved');
      await save(form);
      await conflicts(form);
      expect(written(form)).toEqual(rest);
      cleanup();

      // What the gateway keeps is not taken away.
      const group = keep(GROUPS, { model_group_ids: [FIRST], mcp_server_ids: [SERVED_BY] });
      const members = await edit('/access-groups', 'Set members');
      await see(members, 'JSON');
      write(members, { model_group_ids: [SECOND] });
      change(group, { mcp_server_ids: [] });
      const other = await opened(SAVE);
      await retype(other.getByLabelText('Name'), 'b');
      await save(other);
      await conflicts(other);
      await userEvent.click(other.getByRole('button', { name: 'Load the latest version' }));
      await waitFor(() => expect(other.getByLabelText('Name')).toHaveValue('main'));
      await saved(members, 'Set members');
      expect(last()).toEqual({ model_group_ids: [SECOND] });
      expect(writes().at(-1)?.[1]).toBe('"4"');
    });

    it('row_json::what_is_changed_while_it_is_saved_is_kept', async () => {
      const kept = keep(TEAMS, { allowed_tags: ['eu'], policies: ['p-1'] });
      const form = await edit('/teams');
      await see(form, 'JSON');
      write(form, { name: 'b', allowed_tags: ['eu'] });
      let letGo = holdAnswers(kept);
      await save(form);
      const typed = JSON.stringify({ name: 'b', allowed_tags: ['eu', 'us'] });
      write(form, typed);
      await letGo();
      await form.findByText('Saved');
      await waitFor(() => expect(form.getByRole('button', { name: SAVE })).toBeEnabled());
      // As what was left out is left out still, it is as it was written.
      expect(written(form)).toEqual({ name: 'b', allowed_tags: ['eu', 'us'] });
      await saved(form);
      expect(writes()).toEqual([
        [{ name: 'b' }, '"3"'],
        [{ allowed_tags: ['eu', 'us'] }, '"4"'],
      ]);

      // While it is not whole it stays too, and is no conflict with what was saved here.
      write(form, { name: 'c' });
      letGo = holdAnswers(kept);
      await save(form);
      write(form, '{"name": "c", "policies": [');
      await letGo();
      await form.findByText('Saved');
      await waitFor(() => expect(form.getByRole('button', { name: SAVE })).toBeEnabled());
      expect(editor(form).value).toBe('{"name": "c", "policies": [');
      write(form, '{"name": "c", "policies": []}');
      await saved(form);
      expect(writes().at(-1)).toEqual([{ policies: [] }, '"6"']);

      // The reader may be in the other view by then.
      write(form, { name: 'd', blocked: true });
      letGo = holdAnswers(kept);
      await save(form);
      await see(form, 'Form');
      expect(form.getByLabelText('Name')).toHaveValue('d');
      await userEvent.type(form.getByLabelText('Policies'), 'p-3{Enter}');
      await letGo();
      await form.findByText('Saved');
      expect(listed()).toEqual([]);
      await saved(form);
      expect(writes().slice(-2)).toEqual([
        [{ name: 'd', blocked: true }, '"7"'],
        [{ policies: ['p-3'] }, '"8"'],
      ]);
    });

    it('row_json::what_is_not_whole_is_saved_at_the_version_it_was_written_at', async () => {
      // The form has no field for what both changed.
      const kept = keep(TEAMS, { priority_class: null });
      const form = await edit('/teams');
      await see(form, 'JSON');
      const text = '{"priority_class": "batch"';
      write(form, text);
      change(kept, { priority_class: 'interactive' });
      await reread();
      expect(editor(form).value).toBe(text);
      write(form, `${text}}`);
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ priority_class: 'batch' }, '"3"']);
      expect(editor(form).value).toBe(`${text}}`);
      expect(kept.doc).toMatchObject({ priority_class: 'interactive' });
    });

    it('row_json::what_was_saved_is_at_the_version_of_the_reply', async () => {
      /** Saves `first` and writes `text`, which lacks its last `}`, before the answer is there. */
      async function goOn(form: Form, kept: ReturnType<typeof keep>, first: object, text: string, name = SAVE, meanwhile = () => undefined as void) {
        write(form, first);
        const letGo = holdAnswers(kept);
        await save(form, name);
        write(form, text);
        meanwhile();
        await letGo();
        await form.findByText('Saved');
        await waitFor(() => expect(form.getByRole('button', { name })).toBeEnabled());
        expect(editor(form).value).toBe(text);
        write(form, `${text}}`);
      }

      // Only the version says that somebody else changed what the gateway does not return.
      const withoutPolicies = (held: object, { policies: _, ...body }: Record<string, unknown>) => ({ ...held, ...body });
      let kept = keep('/admin/v1/keys', { allowed_models: [], team_id: TEAM, state: 'active' }, withoutPolicies);
      let form = await edit('/api-keys?section=edit_models_tags_limits_object_permissions');
      await see(form, 'JSON');
      await goOn(form, kept, { name: 'b' }, '{"name": "b", "policies": ["p-1"]', SAVE, () => change(kept, {}));
      await save(form);
      await conflicts(form);
      expect(writes()).toEqual([
        [{ name: 'b' }, '"3"'],
        [{ policies: ['p-1'] }, '"4"'],
      ]);
      expect(written(form)).toEqual({ name: 'b', policies: ['p-1'] });
      cleanup();

      // So it is where the version is a part of the document.
      kept = keep(MCP, SERVER);
      kept.reply = () => json({ ...kept.doc, version: kept.version });
      form = await edit('/mcp-servers');
      await see(form, 'JSON');
      const doc = written(form) as Record<string, unknown>;
      const text = JSON.stringify({ ...doc, alias: 'e' }).slice(0, -1);
      let before = writes().length;
      await goOn(form, kept, { ...doc, alias: 'd' }, text);
      await saved(form);
      expect(writes().slice(before).map(([, version]) => version)).toEqual(['"3"', '"4"']);
      before = writes().length;
      await goOn(form, kept, { ...doc, alias: 'f' }, text, SAVE, () => change(kept, { url: 'https://theirs.test/mcp' }));
      await save(form);
      await conflicts(form);
      expect(writes().slice(before).map(([, version]) => version)).toEqual(['"5"', '"6"']);
      cleanup();

      // A reply without one leaves it at what was read: nobody knows whether the next one is the own one.
      kept = keep(TEAMS);
      kept.reply = () => json({ name: 'b' });
      form = await edit('/teams');
      await see(form, 'JSON');
      await goOn(form, kept, { name: 'b' }, '{"name": "b", "policies": ["p-1"]');
      await save(form);
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ policies: ['p-1'] }, '"3"']);
      cleanup();
      kept = keep('/admin/v1/tools', { policy: { policy: 'allow', version: 3 } }, (_, { policy }) => ({ id: ROW, name: 'main', policy: { policy, version: 4 } }));
      kept.reply = () => json({ policy: 'deny', version: 4 });
      form = await edit('/tool-policies', 'Replace policy');
      await see(form, 'JSON');
      await goOn(form, kept, { policy: 'deny' }, '{"policy": "require_approval"', 'Replace policy');
      await save(form, 'Replace policy');
      await conflicts(form);
      expect(writes().at(-1)).toEqual([{ policy: 'require_approval' }, '"3"']);
    });

    it('row_json::what_is_replaced_while_it_is_saved_is_so_still', async () => {
      const kept = keep('/admin/v1/keys', { allowed_models: [], team_id: TEAM, state: 'active' }, (held, { name = held['name'] }) => ({ ...held, name }));
      const form = await edit('/api-keys?section=edit_models_tags_limits_object_permissions');
      const group = (name: string) => within(form.getByRole('group', { name }));
      const replace = (name: string) => userEvent.click(group(name).getByRole('radio', { name: 'Replace' }));
      await replace('Policies');
      await replace('Allowed search tools');
      await userEvent.type(form.getByLabelText('Policies'), 'p-1{Enter}');
      const letGo = holdAnswers(kept);
      await save(form);
      await userEvent.type(form.getByLabelText('Policies'), 'p-2{Enter}');
      await replace('Allowed prompts');
      await letGo();
      await form.findByText('Saved');
      expect(entries(form, 'Policies')).toEqual(['p-1', 'p-2']);
      expect(group('Allowed search tools').getByRole('radio', { name: 'Keep current' })).toBeChecked();
      await saved(form);
      expect(writes().map(([body]) => body)).toEqual([
        { policies: ['p-1'], allowed_search_tools: [] },
        { policies: ['p-1', 'p-2'], allowed_prompts: [] },
      ]);
    });

    it('row_json::what_is_kept_while_it_is_saved_is_kept_still', async () => {
      const kept = keep(TEAMS, { policies: ['p-1'], x: 0, y: 0, z: 0 });
      const form = await edit('/teams');
      await put(form, { x: 1, y: 1 });
      const letGo = holdAnswers(kept);
      await save(form);
      await put(form, { x: 2, y: 1, z: null });
      expect(listed()).toEqual(['x', 'y', 'z']);
      await letGo();
      await form.findByText('Saved');
      expect(listed()).toEqual(['x', 'z']);
      await saved(form);
      expect(writes().map(([body]) => body)).toEqual([{ x: 1, y: 1 }, { x: 2, z: null }]);
    });

    it('row_json::limits_are_a_form_again_once_they_are_saved', async () => {
      const kept = keep(TEAMS, {}, (held) => held);
      const form = await edit('/teams', 'Replace limit policy');
      const name = 'Replace limit policy';
      const asText = async () => {
        await userEvent.click(form.getByRole('button', { name: 'Edit as JSON' }));
        return form.getByLabelText<HTMLTextAreaElement>('Limit policy', { selector: 'textarea' });
      };
      const policy = { budget: { hard_limit: '10', period: 'month' } };
      fireEvent.change(await asText(), { target: { value: JSON.stringify(policy) } });
      await saved(form, name);
      expect(last()).toEqual({ policy });
      expect(form.getByLabelText('Budget')).toHaveValue('');

      // Whoever goes on writing meanwhile is not disturbed.
      const box = await asText();
      fireEvent.change(box, { target: { value: JSON.stringify(policy) } });
      const letGo = holdAnswers(kept);
      await save(form, name);
      fireEvent.change(box, { target: { value: '{"rate": {' } });
      await letGo();
      await form.findByText('Saved');
      await waitFor(() => expect(form.getByRole('button', { name })).toBeEnabled());
      expect(box).toBeInTheDocument();
      expect(box).toHaveValue('{"rate": {');
      // The gateway never says what the limits are, so it was not somebody else who changed them.
      fireEvent.change(box, { target: { value: '{"rate": {"rpm": 5}}' } });
      await saved(form, name);
      expect(writes().at(-1)).toEqual([{ policy: { rate: { rpm: 5 } } }, '"5"']);
    });

    it('row_json::what_is_typed_while_it_is_saved_is_not_disturbed', async () => {
      const kept = keep(TEAMS, { policies: ['p-1'] });
      const form = await edit('/teams');
      await retype(form.getByLabelText('Name'), 'b');
      const letGo = holdAnswers(kept);
      await save(form);
      // It is no entry yet, so the form does not hold it.
      const box = form.getByLabelText('Policies');
      await userEvent.type(box, 'p-2');
      await letGo();
      await form.findByText('Saved');
      await waitFor(() => expect(form.getByRole('button', { name: SAVE })).toBeEnabled());
      expect(box).toBeInTheDocument();
      expect(box).toHaveFocus();
      expect(box).toHaveValue('p-2');
    });

    it('row_json::load_latest_drops_the_text', async () => {
      const kept = keep(TEAMS, { policies: ['p-1'] });
      const form = await edit('/teams');
      await put(form, { name: 'mine', policies: null });
      await see(form, 'JSON');
      write(form, { name: 'mine too', blocked: true });
      change(kept, { name: 'theirs' });
      await save(form);
      await conflicts(form);
      // It can still be loaded once the other view is on show.
      await see(form, 'Form');
      await conflicts(form);
      await see(form, 'JSON');
      await userEvent.click(form.getByRole('button', { name: 'Load the latest version' }));
      await waitFor(() => expect(written(form)).toEqual({ name: 'theirs', policies: ['p-1'] }));
      expect(form.queryByText(/^This item changed/)).toBeNull();
      await see(form, 'Form');
      expect(form.getByLabelText('Name')).toHaveValue('theirs');
      expect(listed()).toEqual([]);
      await save(form);
      await form.findByText('Nothing to save');
      expect(writes()).toHaveLength(1);
    });

    it('row_json::a_member_is_called_as_the_request_calls_it', async () => {
      const TOOLS = '/admin/v1/tools';
      keep(TOOLS, { policy: { policy: 'allow', version: 3 } }, (_, { policy }) => ({ id: ROW, name: 'main', policy: { policy, version: 4 } }));
      const form = await edit('/tool-policies', 'Replace policy');
      await see(form, 'JSON');
      expect(written(form)).toEqual({ policy: 'allow' });
      await put(form, { policy: 'deny' });
      expect(form.getByLabelText(/^Policy/)).toHaveValue('deny');
      await see(form, 'JSON');
      write(form, { policy: 'require_approval' });
      await saved(form, 'Replace policy');
      expect(writes()).toEqual([[{ policy: 'require_approval' }, '"3"']]);
      expect(written(form)).toEqual({ policy: 'require_approval' });
    });

    it('row_json::what_never_changes_cannot_be_rewritten', async () => {
      keep(MCP, SERVER);
      let form = await edit('/mcp-servers');
      await see(form, 'JSON');
      const doc = written(form) as Record<string, unknown>;
      expect(doc).toMatchObject({ transport: 'http' });
      const FIXED = 'it must be the value set for it, which cannot be changed';
      for (const [name, value] of [['transport', 'sse'], ['stdio_spec_id', 's-1'], ['owner_org', ORG]] as const) {
        write(form, { ...doc, [name]: value });
        await save(form);
        expect(refusal(form)).toHaveTextContent(`The form cannot show ${name}: ${FIXED}`);
        await see(form, 'Form');
        isOn(form, 'JSON');
      }
      expect(writes()).toEqual([]);
      // The same value is none that changes, and what is left out comes back.
      write(form, { ...doc, owner_org: null, alias: 'e' });
      await see(form, 'Form');
      expect(listed()).toEqual([]);
      const { transport: _, ...without } = doc;
      await put(form, without);
      await saved(form);
      expect(last()).toEqual(doc);
      cleanup();

      const DETECTORS = '/admin/v1/alert-detectors';
      const row = { detector: 'spend', org_id: ORG, settings: { a: 1 } };
      answer(DETECTORS, () => json({ items: [row], next_cursor: null }));
      renderApp('/logging-and-alerts?section=alert_settings_thresholds_dedup_silence');
      await userEvent.click(await screen.findByRole('button', { name: /^Details spend/ }));
      form = await opened(SAVE);
      await see(form, 'JSON');
      expect(written(form)).toEqual({ settings: { a: 1 } });
      expect(editor(form)).toHaveAccessibleDescription('Added when it is sent: org_id What is not written does not change.');
      write(form, { settings: { a: 2 }, org_id: TEAM });
      await save(form);
      expect(refusal(form)).toHaveTextContent(`The form cannot show org_id: ${FIXED}`);
      await see(form, 'Form');
      isOn(form, 'JSON');
      write(form, { settings: { a: 1 }, org_id: ORG });
      await save(form);
      expect(refusal(form)).toHaveTextContent('Nothing to save');
      write(form, { settings: { a: 2 }, org_id: ORG });
      await send(form, SAVE);
      await waitFor(() => expect(sentTo('PATCH', `${DETECTORS}/spend`)).toEqual([{ settings: { a: 2 }, org_id: ORG }]));
    });

    it('row_json::taking_the_limits_away_is_null', async () => {
      keep(TEAMS, {}, (held) => held);
      const form = await edit('/teams', 'Replace limit policy');
      await userEvent.click(form.getByLabelText('Remove every limit'));
      await see(form, 'JSON');
      expect(written(form)).toEqual({ policy: null });
      write(form, '{ "policy": null }');
      await see(form, 'Form');
      expect(form.getByLabelText('Remove every limit')).toBeChecked();
      expect(listed()).toEqual([]);
      await saved(form, 'Replace limit policy');
      expect(writes()).toEqual([[{ policy: null }, '"3"']]);
      // What the gateway does not return is not asked for by its JSON either.
      await see(form, 'JSON');
      expect(written(form)).toEqual({});
    });

    const DEPLOYMENT = {
      provider: 'openai',
      endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' },
      upstream_model: 'gpt-5',
      params: { provider: { project: 'p' }, params_remove: [], webrtc_allowed: false, max_call_seconds: null, tag_routing: { tag_regex: [], allow_fail_open: false } },
      weight: 1,
      tags: [],
    };
    const deployments = () => edit(MODELS);

    it('row_json::parameters_that_were_written_stay_with_their_provider', async () => {
      const kept = keep(DEPLOYMENTS, DEPLOYMENT);
      const form = await deployments();
      const params = (provider: object) => ({ ...DEPLOYMENT.params, provider });
      // This provider takes no zone.
      await put(form, { params: params({ project: 'p', zone: 'z' }) });
      await see(form, 'JSON');
      expect(written(form)).toMatchObject({ params: params({ project: 'p', zone: 'z' }) });
      // They stay when somebody else changes something, and what was there before stays with them.
      await see(form, 'Form');
      await retype(form.getByLabelText('Upstream model'), 'gpt-6');
      expect(form.getByText('Also set, and kept when you save: zone')).toBeInTheDocument();
      await saved(form);
      expect(last()).toEqual({ upstream_model: 'gpt-6', params: params({ project: 'p', zone: 'z' }) });
      expect(kept.doc).toMatchObject({ params: params({ project: 'p', zone: 'z' }) });

      // Another provider takes only its own.
      await put(form, { params: params({ project: 'q', shelf: 's' }) });
      await choose(form, /^Amazon Bedrock/);
      await see(form, 'JSON');
      expect(written(form)).toHaveProperty('provider', 'bedrock');
      expect(written(form)).toHaveProperty('params', params({}));
      cleanup();

      keep(DEPLOYMENTS, DEPLOYMENT);
      const other = await deployments();
      // One that is written with its parameters has them.
      await put(other, { provider: 'bedrock', params: params({ project: 'p', region: 'eu' }) });
      expect(within(other.getByRole('group', { name: 'Amazon Bedrock settings' })).getByLabelText('Provider region')).toHaveValue('eu');
      await saved(other);
      expect(last()).toEqual({ provider: 'bedrock', params: params({ project: 'p', region: 'eu' }) });
      cleanup();

      // One from before its provider asked for a parameter is asked for it once its parameters change.
      keep(DEPLOYMENTS, { ...DEPLOYMENT, provider: 'vertex_ai' });
      const older = await deployments();
      expect(older.getByLabelText('Location')).not.toBeRequired();
      await put(older, { params: params({ shelf: 's' }) });
      expect(older.getByLabelText('Location')).toBeRequired();
    });

    it('row_json::parameters_that_came_later_stay_too', async () => {
      const kept = keep(DEPLOYMENTS, DEPLOYMENT);
      const form = await deployments();
      await put(form, { upstream_model: 'gpt-6' });
      const zoned = { ...DEPLOYMENT.params, provider: { project: 'p', zone: 'z' } };
      change(kept, { params: zoned });
      // What is done to a row reads it again.
      await userEvent.click(screen.getByRole('button', { name: /^Disable/ }));
      await waitFor(() => expect(form.getByText(/zone/)).toBeInTheDocument());
      await saved(form);
      expect(writes()).toEqual([[{ upstream_model: 'gpt-6' }, '"4"']]);
    });

    it('row_json::what_has_no_control_is_named', async () => {
      keep(DEPLOYMENTS, DEPLOYMENT);
      const form = await deployments();
      await form.findByRole('group', { name: 'OpenAI settings' });
      // Nothing is set that only JSON can change.
      expect(listed()).toEqual([]);
      await put(form, { params: { ...DEPLOYMENT.params, max_call_seconds: 60, params_remove: ['seed'] }, weight: 1 });
      expect(listed()).toEqual(['params.params_remove', 'params.max_call_seconds']);
      await saved(form);
      expect(listed()).toEqual(['params.params_remove', 'params.max_call_seconds']);
      // What was set and is taken away is a change.
      await put(form, { params: { ...DEPLOYMENT.params, max_call_seconds: null, params_remove: [] } });
      expect(listed()).toEqual(['params.params_remove', 'params.max_call_seconds']);
    });

    it('row_json::parameters_without_a_known_provider_are_kept', async () => {
      keep(DEPLOYMENTS, DEPLOYMENT);
      const form = await deployments();
      const params = { ...DEPLOYMENT.params, provider: { project: 'q' } };
      await put(form, { provider: 'nobody', params, tags: [] });
      expect(listed()).toEqual(['params']);
      await choose(form, /^OpenAI/);
      expect(form.getByLabelText('Project')).toHaveValue('q');
      expect(listed()).toEqual([]);
      // To write that there is none is not to leave it as it is.
      await put(form, { provider: null, params });
      expect(listed()).toEqual(['provider', 'params']);
      await put(form, { params: { provider: { project: 5 } } });
      isOn(form, 'JSON');
      expect(refusal(form)).toHaveTextContent('The form cannot show params.provider.project: it must be');
    });

    const credentials = async (name: string) => edit(CREDENTIAL, name);

    it('row_json::a_secret_is_covered_and_gone_once_it_is_saved', async () => {
      const withoutPayload = (held: object, { payload: _, ...body }: Record<string, unknown>) => ({ ...held, ...body });
      keep(CREDENTIALS, { kind: 'api_key', allowed_provider: null, owner_org_id: null }, withoutPayload);
      let form = await credentials('Rename');
      await see(form, 'JSON');
      expect(editor(form)).toHaveAccessibleDescription(
        'What is not written does not change. The gateway does not return these, and they stay as they are unless they are written: payload.',
      );
      // The form has no field for it, and neither view shows it.
      write(form, { name: 'main', payload: { api_key: 'sk-1' } });
      expect(covered()).toEqual(['"sk-1"']);
      await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
      expect(covered()).toEqual([]);
      await see(form, 'Form');
      expect(listed()).toEqual(['payload']);
      await see(form, 'JSON');
      expect(covered()).toEqual(['"sk-1"']);
      await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
      await saved(form, 'Rename');
      expect(last()).toEqual({ payload: { api_key: 'sk-1' } });
      expect(written(form)).toEqual({ name: 'main' });
      expect(form.getByRole('button', { name: 'Show secrets' })).toHaveAttribute('aria-pressed', 'false');
      cleanup();

      form = await credentials('Replace payload');
      await form.findByLabelText('API key');
      await see(form, 'JSON');
      expect(written(form)).toEqual({});
      // Written twice, the first one is a secret as well.
      write(form, '{"payload": "sk-1", "payload": {"api_key": "sk-2"}}');
      expect(covered()).toEqual(['"sk-1"', '"sk-2"']);
      await see(form, 'Form');
      expect(await secret(form)).toHaveValue('sk-2');
      await saved(form, 'Replace payload');
      expect(last()).toEqual({ payload: { api_key: 'sk-2' } });
      expect(await secret(form)).toHaveValue('');
    });

    it('row_json::what_a_credential_holds_is_judged_by_its_kind', async () => {
      keep(CREDENTIALS, { kind: 'workload_identity', allowed_provider: 'anthropic', owner_org_id: null });
      const form = await credentials('Replace payload');
      await form.findByLabelText('Key ID');
      await see(form, 'JSON');
      write(form, { payload: { provider: 'openai', key_id: 'k-1' } });
      await see(form, 'Form');
      isOn(form, 'JSON');
      expect(refusal(form)).toHaveTextContent('The form cannot show payload.provider: it must be the value set for it');
      write(form, { payload: { organization_id: 'o-1', key_id: 'k-1', x: 1 } });
      // None of what the gateway names is a secret.
      expect(covered()).toEqual(['1']);
      await see(form, 'Form');
      expect(form.getByLabelText('Key ID')).toHaveValue('k-1');
      expect(listed()).toEqual(['payload.x']);
      // What it can only be comes back.
      await saved(form, 'Replace payload');
      expect(last()).toEqual({ payload: { provider: 'anthropic', organization_id: 'o-1', key_id: 'k-1', x: 1 } });
    });

    it('row_json::the_identity_of_the_host_is_judged_anew', async () => {
      const withoutPayload = (held: object) => held;
      keep(CREDENTIALS, { kind: 'aws', allowed_provider: null, owner_org_id: null }, withoutPayload);
      const form = await credentials('Replace payload');
      const box = () => screen.findByRole('checkbox', { name: /identity of the host/ });
      await userEvent.click(await box());
      await see(form, 'JSON');
      expect(written(form)).toEqual({ payload: {} });
      await saved(form, 'Replace payload');
      // The next one is none until it is said to be.
      write(form, { payload: { role_arn: 'arn' } });
      await see(form, 'Form');
      expect(await box()).not.toBeChecked();
      await put(form, { payload: {} });
      expect(await box()).toBeChecked();
      cleanup();

      // It stays said while the row is read again, and by whoever goes on writing while it is saved.
      const kept = keep(CREDENTIALS, { kind: 'aws', allowed_provider: null, owner_org_id: null }, withoutPayload);
      const next = await credentials('Replace payload');
      await userEvent.click(await box());
      await see(next, 'JSON');
      write(next, { payload: { role_arn: 'arn' } });
      const rename = await opened('Rename');
      await retype(rename.getByLabelText('Name'), 'b');
      await saved(rename, 'Rename');
      await see(next, 'Form');
      expect(await box()).toBeChecked();
      const letGo = holdAnswers(kept);
      await save(next, 'Replace payload');
      await userEvent.type(next.getByLabelText('Role to assume (ARN)'), '-2');
      await letGo();
      await next.findByText('Saved');
      expect(await box()).toBeChecked();
      expect(next.getByLabelText('Role to assume (ARN)')).toHaveValue('arn-2');
    });

    it('row_json::the_form_waits_for_what_it_is_made_of', async () => {
      let letGo: (reply: Response) => void = () => undefined;
      const providers = new Promise<Response>((done) => (letGo = done));
      const rest = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const reply = await rest(input, init);
        return String(input).endsWith('/admin/v1/meta/providers') ? providers : reply;
      };
      keep(DEPLOYMENTS, DEPLOYMENT);
      const form = await deployments();
      await see(form, 'JSON');
      expect(view(form, 'Form')).toBeDisabled();
      await act(async () => letGo(json({ providers: SERVED })));
      await waitFor(() => expect(view(form, 'Form')).toBeEnabled());
    });

    it('row_json::a_form_with_a_mistake_is_not_left', async () => {
      keep('/admin/v1/router-profiles', { config: { a: 1 }, tags: [] });
      const form = await edit('/models-and-endpoints?section=smart_router_config_test_validate');
      const config = form.getByLabelText('Configuration (JSON)');
      fireEvent.change(config, { target: { value: '{"a":' } });
      await see(form, 'JSON');
      isOn(form, 'Form');
      expect(config).toHaveFocus();
      expect(refusal(form)).toBeInTheDocument();
      fireEvent.change(config, { target: { value: '{"a":2}' } });
      await see(form, 'JSON');
      expect(written(form)).toEqual({ name: 'main', config: { a: 2 } });
    });

    it('row_json::what_was_said_of_a_view_is_over_with_it', async () => {
      keep(TEAMS, { policies: ['p-1'] });
      let form = await edit('/teams');
      await retype(form.getByLabelText('Name'), '');
      await save(form);
      await form.findByText('Nothing to save');
      expect(form.getByText('Kept as it was: an empty field does not clear it.')).toBeInTheDocument();
      await see(form, 'JSON');
      expect(form.queryByText('Nothing to save')).toBeNull();
      write(form, { name: 'b' });
      await see(form, 'Form');
      expect(form.getByLabelText('Name')).toHaveValue('b');
      expect(form.queryByText('Kept as it was: an empty field does not clear it.')).toBeNull();
      await saved(form);
      await see(form, 'JSON');
      expect(form.queryByText('Saved')).toBeNull();
      write(form, { name: 'b2' });
      await saved(form);
      write(form, { name: 'c' });
      expect(form.queryByText('Saved')).toBeNull();
      await see(form, 'Form');

      const rest = runtime.fetch;
      runtime.fetch = async (input, init) =>
        init?.method === 'PATCH' ? json({ error: { code: 'invalid_request', message: 'no such name', details: null } }, 400) : rest(input, init);
      await save(form);
      expect(await form.findByText(/no such name/)).toBeInTheDocument();
      await see(form, 'JSON');
      expect(form.queryByText(/no such name/)).toBeNull();
      cleanup();

      keep(DEPLOYMENTS, DEPLOYMENT);
      form = await deployments();
      await retype(form.getByRole('combobox', { name: 'Provider' }), 'openr');
      await save(form);
      expect(form.getByText(/^Provider is not valid/)).toBeInTheDocument();
      await put(form, { provider: 'bedrock' });
      expect(form.queryByText(/^Provider is not valid/)).toBeNull();
    });

    it('row_json::a_form_of_one_document_has_no_switch', async () => {
      const MEMORIES = '/admin/v1/memories';
      caller.permissions = [...(caller.permissions ?? []), 'memories:read', 'memories:write'];
      keep(MEMORIES, { user_id: 'u' });
      const form = await edit('/memory');
      expect(form.queryByRole('group', { name: 'View' })).toBeNull();
    });
  });
});
