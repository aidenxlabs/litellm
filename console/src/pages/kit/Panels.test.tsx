import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { renderApp, strictI18n } from '../../test/harness';
import { id, several } from '../specs/helpers';
import { AddressInput } from './Panels';
import type { Provider } from './ProviderPicker';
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

  /** The table of the report of the tags, whose reply holds `items`, cell by cell. */
  async function tagsReport(items: readonly unknown[]): Promise<string[][]> {
    const gateway = runtime.fetch;
    runtime.fetch = async (input, init) =>
      new URL(String(input), 'http://gateway.test').pathname === '/admin/v1/analytics/tags' ? json({ items }) : gateway(input, init);
    renderApp('/usage?section=entity_views_team_org_tag_customer_agent');
    const table = await screen.findByRole('table', { name: /analytics\/tags/ });
    return within(table)
      .getAllByRole('row')
      .map((row) => [...row.querySelectorAll('th, td')].map((cell) => cell.textContent.trim()));
  }

  it('shows every column a report has, however many there are', async () => {
    const names = ['alpha', 'bravo', 'charlie', 'delta', 'echo', 'foxtrot', 'golf', 'hotel', 'india', 'juliett'];
    const [head, first] = await tagsReport([Object.fromEntries(names.map((name, at) => [name, `v${String(at)}`]))]);
    expect(head).toEqual(names.map((name) => name.charAt(0).toUpperCase() + name.slice(1)));
    expect(first).toEqual(names.map((_, at) => `v${String(at)}`));
  });

  it('shows the fields of an object as columns where every row of a report has the same', async () => {
    const row = (name: string, currency: string, label: string) => ({ label, account: { name, currency }, plan: { name: 'pro' } });
    expect(await tagsReport([row('north', 'EUR', 'a'), row('north', 'USD', 'b')])).toEqual([
      ['Label', 'Account name', 'Currency', 'Plan name'],
      ['a', 'north', 'EUR', 'pro'],
      ['b', 'north', 'USD', 'pro'],
    ]);
  });

  it('shows any other object and every list of a report as they are', async () => {
    const lists = { tools: ['a', 'b', 'c', 'd', 'e', 'f'], spans: [{ start: '2026-12-01' }] };
    const [head, ...rows] = await tagsReport([
      { label: 'x', parts: { north: 1 }, kept: { '2026-12-01': 2 }, none: {}, ...lists },
      { label: 'y', parts: { south: 1 }, kept: { '2026-12-01': 3 }, none: {}, tools: [], spans: [] },
    ]);
    expect(head).toEqual(['Label', 'Parts', 'Kept', 'Tools', 'Spans']);
    expect(rows[0]).toEqual(['x', '{"north":1}', '{"2026-12-01":2}', '["a","b","c","d","e","f"]', '[{"start":"2026-12-01"}]']);
    expect(rows[1]?.slice(0, 3)).toEqual(['y', '{"south":1}', '{"2026-12-01":3}']);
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
const providerOf = (id: string, display_name: string, rest: object = {}): Provider => ({
  id,
  display_name,
  base_url: null,
  aliases: [],
  credentials: [offer('api_key')],
  deployment_fields: [],
  caller_credential: 'deployment',
  regions: [],
  retirement: null,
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
function answer(path: string, reply: () => Response | Promise<Response>) {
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
    await choose(user, form, /^Azure OpenAI/);
    const address = form.getByRole('textbox', { name: 'Address' });
    expect(address).toHaveValue('');
    expect(address).toBeRequired();
    // What its address looks like is all that is said: each provider has a text of its own for it.
    expect(address).toHaveAccessibleDescription(/^Format: https:\/\/<resource>\.openai\.azure\.com/);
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

  describe('that is an official one', () => {
    const OFFICIAL = [
      ...PROVIDERS,
      providerOf('azure_ai', 'Azure AI Foundry', {
        regions: [{ id: 'resource', name: 'Foundry resource', base_url: 'https://{resource}.services.ai.azure.com' }],
      }),
      providerOf('bedrock_mantle', 'Amazon Bedrock Mantle', {
        regions: [
          { id: 'v1', name: 'Most models', base_url: 'https://bedrock-mantle.{region}.api.aws/v1' },
          { id: 'openai-v1', name: 'OpenAI models', base_url: 'https://bedrock-mantle.{region}.api.aws/openai/v1' },
        ],
      }),
      providerOf('soniox', 'Soniox', {
        // The gateway writes a slash after an address without a path.
        base_url: 'https://api.soniox.com/',
        regions: [
          { id: 'us', name: 'United States', base_url: 'https://api.soniox.com' },
          { id: 'eu', name: 'European Union', base_url: 'https://api.eu.soniox.com' },
        ],
      }),
    ];
    const FOUNDRY = 'https://{resource}.services.ai.azure.com';

    beforeEach(() => answer('/admin/v1/meta/providers', () => json({ providers: OFFICIAL })));

    const official = (form: Form) => form.getByRole('combobox', { name: 'Official address' });
    const address = (form: Form) => form.getByRole('textbox', { name: 'Address' });

    it('is chosen from a list, and told by what the address is', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await choose(user, form, /^OpenAI/);
      expect(form.queryByRole('combobox', { name: 'Official address' })).toBeNull();

      await choose(user, form, /^Soniox/);
      expect(within(official(form)).getAllByRole('option').map((option) => option.textContent)).toEqual([
        'United States · us',
        'European Union · eu',
        'Custom address',
      ]);
      expect(address(form)).toHaveValue('https://api.soniox.com/');
      expect(official(form)).toHaveDisplayValue('United States · us');

      await user.selectOptions(official(form), 'European Union · eu');
      expect(address(form)).toHaveValue('https://api.eu.soniox.com');
      await user.clear(address(form));
      await user.type(address(form), 'https://proxy.example');
      expect(official(form)).toHaveDisplayValue('Custom address');
      await user.clear(address(form));
      await user.type(address(form), 'https://API.soniox.com');
      expect(official(form)).toHaveDisplayValue('United States · us');

      await user.selectOptions(official(form), 'Custom address');
      expect(address(form)).toHaveValue('');
      expect(official(form)).toHaveDisplayValue('Custom address');

      await user.selectOptions(form.getByLabelText('Address type'), 'Kubernetes service');
      expect(form.queryByRole('combobox', { name: 'Official address' })).toBeNull();
    });

    it('is asked for the part that differs between customers, and again after another is chosen', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await choose(user, form, /^Amazon Bedrock Mantle/);
      expect(official(form)).toHaveDisplayValue('Custom address');
      expect(form.queryByRole('textbox', { name: 'Region in the address' })).toBeNull();

      await user.selectOptions(official(form), 'Most models · v1');
      const region = form.getByRole('textbox', { name: 'Region in the address' });
      expect(region).toBeRequired();
      expect(region).toHaveValue('');
      expect(region).toHaveAttribute('aria-invalid', 'false');
      expect(address(form)).toHaveValue('https://bedrock-mantle.{region}.api.aws/v1');
      await user.type(region, 'us-east-1');
      expect(address(form)).toHaveValue('https://bedrock-mantle.us-east-1.api.aws/v1');

      await user.selectOptions(official(form), 'OpenAI models · openai-v1');
      expect(form.getByRole('textbox', { name: 'Region in the address' })).toHaveValue('');
      expect(address(form)).toHaveValue('https://bedrock-mantle.{region}.api.aws/openai/v1');

      // Written by hand it is the same.
      await user.clear(address(form));
      await user.type(address(form), 'https://bedrock-mantle.eu-west-1.api.aws/v1');
      expect(official(form)).toHaveDisplayValue('Most models · v1');
      expect(form.getByRole('textbox', { name: 'Region in the address' })).toHaveValue('eu-west-1');
    });

    it('is not made of a whole host that was pasted for one part', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await choose(user, form, /^Azure AI Foundry/);
      await fillRest(user, form);
      await user.selectOptions(official(form), 'Foundry resource · resource');
      const resource = form.getByRole('textbox', { name: 'Resource name' });
      await user.click(resource);
      await user.paste('contoso.services.ai.azure.com');
      expect(resource).toHaveValue('contoso.services.ai.azure.com');
      expect(resource).toHaveAttribute('aria-invalid', 'true');
      expect(resource).toHaveAccessibleDescription(/^Enter only this part/);
      expect(form.getByRole('alert')).toHaveTextContent('Resource name is not valid.');
      expect(address(form)).toHaveValue(FOUNDRY);
      await user.click(form.getByRole('button', { name: 'Create' }));
      expect(sentTo('POST', DEPLOYMENTS)).toEqual([]);
      expect(form.getAllByRole('alert')).toHaveLength(1);

      await user.clear(resource);
      await user.type(resource, 'contoso');
      expect(form.queryByRole('alert')).toBeNull();
      await user.click(form.getByRole('button', { name: 'Create' }));
      await waitFor(() =>
        expect(sentTo('POST', DEPLOYMENTS)).toEqual([
          { group_id: GROUP, provider: 'azure_ai', endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com' }, upstream_model: 'gpt-5' },
        ]),
      );
    });

    /** Sends the form past the check of the browser, which stops at a required field that is empty. */
    const send = (name: string) => fireEvent.submit(screen.getByRole('form', { name }));

    async function expectMissing(form: Form) {
      await waitFor(() => expect(form.getByRole('textbox', { name: 'Resource name' })).toHaveAttribute('aria-invalid', 'true'));
      expect(form.getAllByRole('alert').map((alert) => alert.textContent)).toEqual(['Resource name is not valid.']);
      expect(address(form)).toHaveAttribute('aria-invalid', 'false');
    }

    it('is not sent with a part that is missing: not of a new deployment', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await choose(user, form, /^Azure AI Foundry/);
      await fillRest(user, form);
      await user.selectOptions(official(form), 'Foundry resource · resource');
      send('Create');
      await expectMissing(form);
      expect(sentTo('POST', DEPLOYMENTS)).toEqual([]);
    });

    it('is not sent with a part that is missing: not of a test before it is saved', async () => {
      const user = userEvent.setup();
      renderApp('/models-and-endpoints?section=test_connection');
      const form = within(await screen.findByRole('form', { name: 'Test a draft' }));
      await choose(user, form, /^Azure AI Foundry/);
      await user.selectOptions(official(form), 'Foundry resource · resource');
      send('Test a draft');
      await expectMissing(form);
      expect(sentTo('POST', `${DEPLOYMENTS}:test-connection`)).toEqual([]);
      await user.type(form.getByRole('textbox', { name: 'Resource name' }), 'contoso');
      send('Test a draft');
      await waitFor(() =>
        expect(sentTo('POST', `${DEPLOYMENTS}:test-connection`)).toEqual([
          { provider: 'azure_ai', endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com' } },
        ]),
      );
    });

    it('is not sent with a part that is missing: not of a deployment that is there, which shows its own', async () => {
      const stored = { ...held, provider: 'azure_ai', endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com/' } };
      answer(DEPLOYMENTS, () => json({ items: [stored], next_cursor: null }));
      answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => {
        const reply = json(stored);
        reply.headers.set('etag', '"3"');
        return reply;
      });
      const user = userEvent.setup();
      const form = await openRow(user);
      await waitFor(() => expect(official(form)).toHaveDisplayValue('Foundry resource · resource'));
      expect(form.getByRole('textbox', { name: 'Resource name' })).toHaveValue('contoso');
      await user.clear(form.getByRole('textbox', { name: 'Resource name' }));
      send('Save changes');
      await expectMissing(form);
      expect(saved()).toEqual([]);
      await user.type(form.getByRole('textbox', { name: 'Resource name' }), 'fabrikam');
      await user.click(form.getByRole('button', { name: 'Save changes' }));
      await waitFor(() => expect(saved()).toEqual([{ endpoint: { kind: 'url', base_url: 'https://fabrikam.services.ai.azure.com' } }]));
    });
  });
});

describe('the address of a deployment and its credential', () => {
  const DEPLOYMENTS = '/admin/v1/deployments';
  const CREDENTIALS = '/admin/v1/credentials';
  const GROUP = '01ARZ3NDEKTSV4RRFFQ69G5FC1';
  const DEPLOYMENT = '01ARZ3NDEKTSV4RRFFQ69G5FC2';
  const PAGE = '/models-and-endpoints?section=group_and_deployment_crud_enable_disable';
  const param = (name: string, need: string) => ({ name, input: 'text', options: [], need });
  const LISTED = [
    ...PROVIDERS,
    providerOf('azure_ai', 'Azure AI Foundry', {
      aliases: ['foundry_alias'],
      credentials: [offer('azure_api_key'), offer('azure_client_secret')],
      regions: [{ id: 'resource', name: 'Foundry resource', base_url: 'https://{resource}.services.ai.azure.com' }],
    }),
    providerOf('bedrock', 'Amazon Bedrock', {
      credentials: [offer('aws')],
      deployment_fields: [param('region', 'conditional')],
      regions: [{ id: 'regional', name: 'Regional', base_url: 'https://bedrock-runtime.{region}.amazonaws.com' }],
    }),
    providerOf('vertex_ai', 'Google Vertex AI', {
      credentials: [offer('gcp_service_account')],
      deployment_fields: [param('project', 'required'), param('location', 'required')],
      regions: [
        { id: 'global', name: 'Global', base_url: 'https://aiplatform.googleapis.com' },
        { id: 'us', name: 'United States', base_url: 'https://aiplatform.us.rep.googleapis.com' },
        { id: 'eu', name: 'European Union', base_url: 'https://aiplatform.eu.rep.googleapis.com' },
        { id: 'regional', name: 'Any other', base_url: 'https://{location}-aiplatform.googleapis.com' },
      ],
    }),
  ];
  const bedrock = (region: string) => `https://bedrock-runtime.${region}.amazonaws.com`;

  // The gateway writes a slash after an address without a path.
  const credential = (at: number, name: string, allowed_provider: string | null, base_url: string | null) => ({
    id: `01ARZ3NDEKTSV4RRFFQ69G5FD${at}`,
    name,
    kind: 'azure_api_key',
    allowed_provider,
    base_url,
    version: 1,
  });
  const CONTOSO = credential(1, 'contoso', 'azure_ai', 'https://contoso.services.ai.azure.com/');
  const FABRIKAM = credential(2, 'fabrikam', 'foundry_alias', 'https://fabrikam.services.ai.azure.com/');
  const BARE = credential(3, 'bare', 'azure_ai', null);
  const EAST = { ...credential(4, 'east', 'bedrock', `${bedrock('us-east-1')}/`), kind: 'aws' };
  const LOOSE = { ...credential(5, 'loose', null, null), kind: 'api_key' };
  const PROXY = { ...credential(6, 'proxy', 'openai', 'https://proxy.example/v1'), kind: 'api_key' };
  const ALL = [CONTOSO, FABRIKAM, BARE, EAST, LOOSE, PROXY];

  /** What the gateway holds of the deployment that is there. */
  let stored: Record<string, unknown>;

  beforeEach(() => {
    stored = {
      id: DEPLOYMENT,
      model_group_id: GROUP,
      provider: 'azure_ai',
      upstream_model: 'gpt-5',
      endpoint: { kind: 'url', base_url: FABRIKAM.base_url },
      credential_id: FABRIKAM.id,
      state: 'enabled',
      weight: 1,
      tags: [],
      version: 3,
    };
    caller.permissions = [...(caller.permissions ?? []), 'models:write'];
    answer('/admin/v1/meta/providers', () => json({ providers: LISTED }));
    answer('/admin/v1/model-groups', () => json({ items: [{ id: GROUP, name: 'chat', kind: 'exact', version: 1 }], next_cursor: null }));
    answer(CREDENTIALS, () => json({ items: ALL, next_cursor: null }));
    for (const one of ALL) answer(`${CREDENTIALS}/${one.id}`, () => json(one));
    answer(DEPLOYMENTS, () => json({ items: [stored], next_cursor: null }));
    answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => {
      const reply = json(stored);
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
  async function openRow(user: User) {
    renderApp(PAGE);
    await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    await form.findByRole('combobox', { name: 'Official address' });
    return form;
  }

  async function provide(user: User, form: Form, name: RegExp) {
    const field = await form.findByRole('combobox', { name: 'Provider' });
    await user.clear(field);
    await user.click(field);
    await user.click(await screen.findByRole('option', { name }));
  }
  const credentialOf = (form: Form) => form.getByRole('combobox', { name: 'Credential (optional)' });
  async function choose(user: User, form: Form, { name }: { name: string }) {
    await user.click(credentialOf(form));
    await user.click(await screen.findByRole('option', { name: new RegExp(`^${name}`) }));
  }
  async function fillRest(user: User, form: Form) {
    await user.click(form.getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /^chat/ }));
    await user.type(form.getByLabelText('Upstream model'), 'gpt-5');
  }
  const address = (form: Form) => form.getByRole('textbox', { name: 'Address' });
  const region = (form: Form) => form.getByRole('textbox', { name: 'Provider region' });
  const official = (form: Form) => form.getByRole('combobox', { name: 'Official address' });
  const says = (form: Form, text: string | RegExp) => waitFor(() => expect(form.getByRole('status')).toHaveTextContent(text));
  const read = ({ id: of }: { id: string }) => sentTo('GET', `${CREDENTIALS}/${of}`).length;
  const created = () => sentTo('POST', DEPLOYMENTS);
  const saved = () => sentTo('PATCH', `${DEPLOYMENTS}/${DEPLOYMENT}`);
  const accept = (form: Form) => form.getByRole('button', { name: 'Use the address of the credential' });
  async function retype(user: User, box: HTMLElement, text: string) {
    await user.clear(box);
    if (text !== '') await user.type(box, text);
  }

  /** Answers for `of` once it is told to. */
  function hold({ id: of }: { id: string }) {
    const waiting: ((reply: Response) => void)[] = [];
    answer(`${CREDENTIALS}/${of}`, () => new Promise<Response>((resolve) => waiting.push(resolve)));
    return (reply: Response) => waiting.splice(0).forEach((resolve) => resolve(reply));
  }

  it('comes with the credential, and says so', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    expect(form.queryByRole('status')).toBeNull();
    await choose(user, form, CONTOSO);
    await says(form, 'From the credential contoso.');
    expect(address(form)).toHaveValue('https://contoso.services.ai.azure.com/');
    expect(form.getByRole('textbox', { name: 'Resource name' })).toHaveValue('contoso');
    expect(form.queryByRole('button', { name: /address of the credential/ })).toBeNull();
    expect(read(CONTOSO)).toBe(1);

    await fillRest(user, form);
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() =>
      expect(created()).toEqual([
        {
          group_id: GROUP,
          provider: 'azure_ai',
          endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com/' },
          upstream_model: 'gpt-5',
          credential_id: CONTOSO.id,
        },
      ]),
    );
  });

  it('comes with a credential that was chosen before the provider, and that has another name of it', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, FABRIKAM);
    expect(address(form)).toHaveValue('');
    await provide(user, form, /^Azure AI Foundry/);
    await says(form, 'From the credential fabrikam.');
    expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
  });

  it('comes with the provider that is chosen again, where it was typed before the providers were read', async () => {
    const waiting: ((reply: Response) => void)[] = [];
    answer('/admin/v1/meta/providers', () => new Promise<Response>((resolve) => waiting.push(resolve)));
    const user = userEvent.setup();
    const form = await openForm(user);
    await user.type(await form.findByRole('combobox', { name: 'Provider' }), 'anthropic');
    waiting.splice(0).forEach((resolve) => resolve(json({ providers: LISTED })));
    const option = await screen.findByRole('option', { name: /^Anthropic/ });
    expect(address(form)).toHaveValue('');
    await user.click(option);
    await waitFor(() => expect(address(form)).toHaveValue('https://api.anthropic.com'));
  });

  it.each<[string, (user: User) => Promise<Form>]>([
    [
      'a new one',
      async (user) => {
        const form = await openForm(user);
        await choose(user, form, FABRIKAM);
        return form;
      },
    ],
    [
      'one that is there',
      async (user) => {
        const form = await openRow(user);
        await user.clear(form.getByRole('combobox', { name: 'Provider' }));
        return form;
      },
    ],
  ])('is not said to be unread while the provider of %s is typed', async (_, open) => {
    const user = userEvent.setup();
    const form = await open(user);
    await waitFor(() => expect(read(FABRIKAM)).toBe(1));
    await waitFor(() => expect(form.queryByText(/^Reading the address/)).toBeNull());
    for (const letter of 'azu') {
      await user.type(form.getByRole('combobox', { name: 'Provider' }), letter);
      expect(form.queryByText(/could not be read/)).toBeNull();
    }
    await user.click(await screen.findByRole('option', { name: /^Azure AI Foundry/ }));
    await waitFor(() => expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/'));
    expect(form.queryByText(/could not be read/)).toBeNull();
    expect(read(FABRIKAM)).toBe(1);
  });

  it('goes with the next credential, and is the one of the provider again without one', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    await choose(user, form, CONTOSO);
    await says(form, 'contoso');
    await choose(user, form, FABRIKAM);
    await says(form, 'From the credential fabrikam.');
    expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
    await choose(user, form, BARE);
    await waitFor(() => expect(address(form)).toHaveValue(''));
    expect(form.queryByRole('status')).toBeNull();

    // A provider that everybody calls at one address has that one again.
    await provide(user, form, /^OpenAI/);
    await choose(user, form, PROXY);
    await says(form, 'From the credential proxy.');
    await choose(user, form, LOOSE);
    await waitFor(() => expect(address(form)).toHaveValue('https://api.openai.com/v1'));
    await choose(user, form, PROXY);
    await says(form, 'From the credential proxy.');
    await user.clear(credentialOf(form));
    expect(address(form)).toHaveValue('https://api.openai.com/v1');
    await choose(user, form, PROXY);
    await says(form, 'From the credential proxy.');
    await provide(user, form, /^Anthropic/);
    await waitFor(() => expect(form.queryByRole('status')).toBeNull());
    expect(address(form)).toHaveValue('https://api.anthropic.com');
  });

  it('is left as it was written, and changed where the reader says so', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    await user.type(address(form), 'https://fabrikam.services.ai.azure.com');
    await choose(user, form, CONTOSO);
    await says(form, 'The address of the credential contoso is https://contoso.services.ai.azure.com/, not the one here.');
    expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com');
    // The same one again changes nothing.
    await choose(user, form, CONTOSO);
    expect(read(CONTOSO)).toBe(1);
    // What the button takes is said with it.
    expect(accept(form)).toHaveAccessibleDescription(/^The address of the credential contoso is https:\/\/contoso/);
    await user.click(accept(form));
    expect(address(form)).toHaveValue('https://contoso.services.ai.azure.com/');
    expect(form.getByRole('status')).toHaveTextContent('From the credential contoso.');
    // The button is gone, and what it did has the focus.
    expect(form.queryByRole('button', { name: 'Use the address of the credential' })).toBeNull();
    expect(form.getByRole('status')).toHaveFocus();
  });

  it('is the one of the credential that was chosen last, whichever answer comes first', async () => {
    const reply = hold(CONTOSO);
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    await choose(user, form, CONTOSO);
    await says(form, 'Reading the address of the credential');
    await choose(user, form, FABRIKAM);
    await says(form, 'From the credential fabrikam.');
    reply(json(CONTOSO));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
    expect(form.getByRole('status')).toHaveTextContent('From the credential fabrikam.');
  });

  it('is not sent before the one of the credential is there', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    await choose(user, form, FABRIKAM);
    await says(form, 'fabrikam');
    await fillRest(user, form);
    const reply = hold(CONTOSO);
    await choose(user, form, CONTOSO);
    await says(form, 'Reading the address of the credential');
    const create = form.getByRole<HTMLButtonElement>('button', { name: 'Create' });
    expect(create).toBeDisabled();
    // What the address is the moment the form can be sent again.
    const sendable: string[] = [];
    const place = form.getByRole<HTMLInputElement>('textbox', { name: 'Address' });
    const watch = new MutationObserver(() => {
      if (!create.disabled) sendable.push(place.value);
    });
    watch.observe(create, { attributes: true, attributeFilter: ['disabled'] });
    reply(json(CONTOSO));
    await waitFor(() => expect(create).toBeEnabled());
    watch.disconnect();
    expect(sendable).toEqual(['https://contoso.services.ai.azure.com/']);
  });

  it.each([
    ['refused', () => json({ error: { code: 'forbidden', message: 'forbidden' } }, 403)],
    ['not there', () => json({ error: { code: 'not_found', message: 'not found' } }, 404)],
    ['lost on the way', () => Promise.reject(new TypeError('network down'))],
  ])('stays, and that is said, where the credential is %s', async (_, reply) => {
    answer(`${CREDENTIALS}/${CONTOSO.id}`, reply);
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    await choose(user, form, FABRIKAM);
    await says(form, 'From the credential fabrikam.');
    await choose(user, form, CONTOSO);
    await says(form, 'The address of this credential could not be read: check that the address here goes with it.');
    expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
    expect(form.getByRole('button', { name: 'Create' })).toBeEnabled();
    // The next one is read as if nothing had happened.
    await choose(user, form, BARE);
    await waitFor(() => expect(address(form)).toHaveValue(''));
  });

  it('is not looked for beside a service of the cluster, and is once the address is a URL again', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^OpenAI/);
    await user.selectOptions(form.getByLabelText('Address type'), 'Kubernetes service');
    await user.type(form.getByLabelText('Service host'), 'vllm.svc');
    await choose(user, form, PROXY);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(form.getByLabelText('Service host')).toHaveValue('vllm.svc');
    expect(form.queryByRole('status')).toBeNull();
    expect(read(PROXY)).toBe(0);
    await user.selectOptions(form.getByLabelText('Address type'), 'URL');
    await says(form, 'From the credential proxy.');
    expect(address(form)).toHaveValue('https://proxy.example/v1');

    // And with one that had been filled in, whether it can be read or not.
    await user.selectOptions(form.getByLabelText('Address type'), 'Kubernetes service');
    expect(form.queryByRole('status')).toBeNull();
    const reply = hold(PROXY);
    await user.selectOptions(form.getByLabelText('Address type'), 'URL');
    await says(form, 'Reading the address of the credential');
    expect(address(form)).toHaveValue('https://api.openai.com/v1');
    expect(form.getByRole('button', { name: 'Create' })).toBeDisabled();
    reply(json({ error: { code: 'internal', message: 'no', details: null } }, 500));
    await says(form, 'The address of this credential could not be read: check that the address here goes with it.');
    expect(address(form)).toHaveValue('https://api.openai.com/v1');
    await user.selectOptions(form.getByLabelText('Address type'), 'Kubernetes service');
    await user.selectOptions(form.getByLabelText('Address type'), 'URL');
    await says(form, 'Reading the address of the credential');
    reply(json(PROXY));
    await says(form, 'From the credential proxy.');
    await fillRest(user, form);
    await user.click(form.getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(created()).toMatchObject([{ endpoint: { kind: 'url', base_url: 'https://proxy.example/v1' }, credential_id: PROXY.id }]));
  });

  it('is empty in the next form, whenever the credential of the last one is read', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await provide(user, form, /^Azure AI Foundry/);
    const reply = hold(CONTOSO);
    await choose(user, form, CONTOSO);
    await says(form, 'Reading the address of the credential');
    await user.click(screen.getByRole('button', { name: 'Close' }));
    await user.click(screen.getAllByRole('button', { name: 'Create' }).at(-1) as HTMLElement);
    const next = within(screen.getByRole('form', { name: 'Create' }));
    reply(json(CONTOSO));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(address(next)).toHaveValue('');
    expect(next.queryByRole('status')).toBeNull();

    // A form that was sent is empty too, and reads nothing.
    await provide(user, next, /^Azure AI Foundry/);
    await choose(user, next, FABRIKAM);
    await says(next, 'From the credential fabrikam.');
    await fillRest(user, next);
    await user.click(next.getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(created()).toHaveLength(1));
    await waitFor(() => expect(address(next)).toHaveValue(''));
    expect(next.queryByText('From the credential fabrikam.')).toBeNull();
    expect(read(FABRIKAM)).toBe(1);
  });

  describe('that is there', () => {
    it('is shown as it is, and its credential is not read', async () => {
      const user = userEvent.setup();
      const form = await openRow(user);
      await user.type(form.getByLabelText('Weight'), '2');
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
      expect(form.queryByRole('status')).toBeNull();
      expect(read(FABRIKAM)).toBe(0);
    });

    it('stays with another credential until the reader takes that one, and then is its own', async () => {
      const user = userEvent.setup();
      const form = await openRow(user);
      await choose(user, form, CONTOSO);
      await says(form, 'The address of the credential contoso is https://contoso.services.ai.azure.com/, not the one here.');
      expect(address(form)).toHaveValue('https://fabrikam.services.ai.azure.com/');
      await user.click(accept(form));
      stored = { ...stored, endpoint: { kind: 'url', base_url: CONTOSO.base_url }, credential_id: CONTOSO.id };
      await user.click(form.getByRole('button', { name: 'Save changes' }));
      await waitFor(() =>
        expect(saved()).toEqual([
          { endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com/' }, credential_id: CONTOSO.id },
        ]),
      );
      await waitFor(() => expect(form.queryByText('From the credential contoso.')).toBeNull());
      await waitFor(() => expect(form.getByRole('button', { name: 'Save changes' })).toBeEnabled());
      await choose(user, form, FABRIKAM);
      await waitFor(() => expect(accept(form)).toBeInTheDocument());
      expect(address(form)).toHaveValue('https://contoso.services.ai.azure.com/');
    });

    it('goes with another provider, and then with the credential that is there', async () => {
      stored = { ...stored, provider: 'openai', endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' }, credential_id: CONTOSO.id };
      const user = userEvent.setup();
      renderApp(PAGE);
      await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
      const form = within(await screen.findByRole('form', { name: 'Save changes' }));
      expect(read(CONTOSO)).toBe(0);
      await provide(user, form, /^Azure AI Foundry/);
      await says(form, 'From the credential contoso.');
      expect(address(form)).toHaveValue('https://contoso.services.ai.azure.com/');
    });

    it('is the one it has now after the latest version is loaded, whenever the credential is read', async () => {
      const user = userEvent.setup();
      const form = await openRow(user);
      answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => {
        const reply = json(stored);
        reply.headers.set('etag', '"4"');
        return reply;
      });
      const before = runtime.fetch;
      runtime.fetch = async (input, init) =>
        init?.method === 'PATCH' ? json({ error: { code: 'version_conflict', message: 'changed' } }, 412) : before(input, init);
      await user.type(form.getByLabelText('Weight'), '2');
      await user.click(form.getByRole('button', { name: 'Save changes' }));
      const reply = hold(CONTOSO);
      const latest = await form.findByRole('button', { name: 'Load the latest version' });
      await choose(user, form, CONTOSO);
      await says(form, 'Reading the address of the credential');
      stored = { ...stored, endpoint: { kind: 'url', base_url: 'https://other.services.ai.azure.com/' }, version: 4 };
      await user.click(latest);
      await waitFor(() => expect(address(form)).toHaveValue('https://other.services.ai.azure.com/'));
      reply(json(CONTOSO));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(address(form)).toHaveValue('https://other.services.ai.azure.com/');
      expect(form.queryByRole('status')).toBeNull();
    });

    const openStored = async (user: User) => {
      renderApp(PAGE);
      await user.click(await screen.findByRole('button', { name: `Details ${DEPLOYMENT}` }));
      return within(await screen.findByRole('form', { name: 'Save changes' }));
    };
    const save = (form: Form) => form.getByRole('button', { name: 'Save changes' });

    it('is the one of the credential after a service of the cluster', async () => {
      stored = { ...stored, provider: 'openai', endpoint: { kind: 'k8s_service', service_host: 'vllm.svc' }, credential_id: PROXY.id };
      const user = userEvent.setup();
      const form = await openStored(user);
      await user.selectOptions(await form.findByLabelText('Address type'), 'URL');
      await says(form, 'From the credential proxy.');
      expect(address(form)).toHaveValue('https://proxy.example/v1');
    });

    it('is not said to differ from the one of a credential that the latest version no longer has', async () => {
      const user = userEvent.setup();
      const form = await openRow(user);
      answer(`${DEPLOYMENTS}/${DEPLOYMENT}`, () => {
        const reply = json(stored);
        reply.headers.set('etag', '"4"');
        return reply;
      });
      const before = runtime.fetch;
      runtime.fetch = async (input, init) =>
        init?.method === 'PATCH' ? json({ error: { code: 'version_conflict', message: 'changed' } }, 412) : before(input, init);
      await provide(user, form, /^OpenAI/);
      await waitFor(() => expect(read(FABRIKAM)).toBe(1));
      await waitFor(() => expect(save(form)).toBeEnabled());
      await user.click(save(form));
      const latest = await form.findByRole('button', { name: 'Load the latest version' });
      stored = { ...stored, endpoint: { kind: 'url', base_url: CONTOSO.base_url }, credential_id: CONTOSO.id, version: 4 };
      await user.click(latest);
      await waitFor(() => expect(address(form)).toHaveValue(CONTOSO.base_url));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(form.queryByText(/fabrikam/)).toBeNull();
      expect(form.queryByRole('button', { name: 'Use the address of the credential' })).toBeNull();
      expect(form.queryByRole('status')).toBeNull();
    });

    it('is said to be unchecked with another credential when the providers cannot be read', async () => {
      answer('/admin/v1/meta/providers', () => json({ error: { code: 'internal', message: 'no', details: null } }, 500));
      const user = userEvent.setup();
      const form = await openStored(user);
      await choose(user, form, CONTOSO);
      await waitFor(() => expect(read(CONTOSO)).toBe(1));
      await says(form, 'The address of this credential could not be read: check that the address here goes with it.');
      expect(address(form)).toHaveValue(FABRIKAM.base_url);
      await user.click(save(form));
      await waitFor(() => expect(saved()).toEqual([{ credential_id: CONTOSO.id }]));
    });

    it('is not saved with another credential before the providers are read', async () => {
      const waiting: ((reply: Response) => void)[] = [];
      answer('/admin/v1/meta/providers', () => new Promise<Response>((resolve) => waiting.push(resolve)));
      const user = userEvent.setup();
      const form = await openStored(user);
      await choose(user, form, CONTOSO);
      await waitFor(() => expect(read(CONTOSO)).toBe(1));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(form.getByRole('status')).toHaveTextContent('Reading the address of the credential');
      expect(save(form)).toBeDisabled();
      waiting.splice(0).forEach((resolve) => resolve(json({ providers: LISTED })));
      await says(form, 'The address of the credential contoso is https://contoso.services.ai.azure.com/, not the one here.');
      expect(save(form)).toBeEnabled();
    });

    it('is its own once it is saved, also where something else was typed meanwhile', async () => {
      const user = userEvent.setup();
      const form = await openRow(user);
      await choose(user, form, CONTOSO);
      await says(form, 'contoso');
      await user.click(accept(form));
      const replies: (() => void)[] = [];
      const before = runtime.fetch;
      runtime.fetch = async (input, init) => {
        if (init?.method === 'PATCH') await new Promise<void>((resolve) => replies.push(resolve));
        return before(input, init);
      };
      stored = { ...stored, endpoint: { kind: 'url', base_url: CONTOSO.base_url }, credential_id: CONTOSO.id };
      await user.click(save(form));
      await waitFor(() => expect(replies).toHaveLength(1));
      await user.type(form.getByLabelText('Weight'), '2');
      replies.forEach((resolve) => resolve());
      await waitFor(() => expect(save(form)).toBeEnabled());
      expect(form.getByLabelText('Weight')).toHaveValue(12);
      expect(form.queryByText('From the credential contoso.')).toBeNull();
      await choose(user, form, FABRIKAM);
      await waitFor(() => expect(accept(form)).toBeInTheDocument());
      expect(address(form)).toHaveValue(CONTOSO.base_url);
    });
  });

  describe('with a region', () => {
    it('says what a region can be where it is none', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Amazon Bedrock/);
      await user.type(region(form), 'us east');
      expect(address(form)).toHaveValue('https://bedrock-runtime.{region}.amazonaws.com');
      expect(address(form)).toHaveAccessibleDescription(/^Enter only this part of the address: letters, digits/);
      await user.clear(region(form));
      expect(address(form)).toHaveAccessibleDescription(/^Fill in Provider region: it is a part of the address\./);
    });

    it('follows the region, which is asked for once, until another address is written', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Amazon Bedrock/);
      await user.type(region(form), 'eu-west-1');
      expect(address(form)).toHaveValue(bedrock('eu-west-1'));
      expect(official(form)).toHaveDisplayValue('Regional · regional');
      expect(form.queryByRole('textbox', { name: 'Region in the address' })).toBeNull();
      await retype(user, region(form), 'us-east-1');
      expect(address(form)).toHaveValue(bedrock('us-east-1'));

      const own = 'https://vpce-1.bedrock-runtime.us-east-1.vpce.amazonaws.com';
      await retype(user, address(form), own);
      await retype(user, region(form), 'eu-west-1');
      expect(address(form)).toHaveValue(own);

      await fillRest(user, form);
      await user.click(form.getByRole('button', { name: 'Create' }));
      await waitFor(() =>
        expect(created()).toMatchObject([{ endpoint: { kind: 'url', base_url: own }, params: { provider: { region: 'eu-west-1' } } }]),
      );
    });

    it('fills in the region with the address of the credential', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Amazon Bedrock/);
      await choose(user, form, EAST);
      await says(form, 'From the credential east.');
      expect(address(form)).toHaveValue(`${bedrock('us-east-1')}/`);
      expect(region(form)).toHaveValue('us-east-1');
    });

    it('is of the region that is there, and the one of the credential is offered', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Amazon Bedrock/);
      await user.type(region(form), 'eu-west-1');
      await choose(user, form, EAST);
      await says(form, `The address of the credential east is ${bedrock('us-east-1')}/, not the one here.`);
      expect(address(form)).toHaveValue(bedrock('eu-west-1'));
      expect(region(form)).toHaveValue('eu-west-1');
      await user.click(accept(form));
      expect(address(form)).toHaveValue(`${bedrock('us-east-1')}/`);
      expect(region(form)).toHaveValue('us-east-1');
    });

    it('is not sent while the region is missing, and says which field that is', async () => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Amazon Bedrock/);
      await fillRest(user, form);
      await user.selectOptions(official(form), 'Regional · regional');
      expect(address(form)).toHaveValue('https://bedrock-runtime.{region}.amazonaws.com');
      expect(address(form)).toHaveAccessibleDescription(/^Fill in Provider region: it is a part of the address\./);
      fireEvent.submit(screen.getByRole('form', { name: 'Create' }));
      await waitFor(() => expect(address(form)).toHaveAttribute('aria-invalid', 'true'));
      expect(created()).toEqual([]);
      await user.type(region(form), 'eu-west-1');
      expect(address(form)).toHaveValue(bedrock('eu-west-1'));
      expect(address(form)).toHaveAttribute('aria-invalid', 'false');
      expect(address(form)).not.toHaveAccessibleDescription(/Fill in/);
    });

    it('is not saved while the region is missing', async () => {
      stored = {
        ...stored,
        provider: 'bedrock',
        endpoint: { kind: 'url', base_url: `${bedrock('us-east-1')}/` },
        params: { provider: { region: 'us-east-1' } },
        credential_id: null,
      };
      const user = userEvent.setup();
      const form = await openRow(user);
      await retype(user, region(form), 'eu-west-1');
      expect(address(form)).toHaveValue(bedrock('eu-west-1'));
      await user.clear(region(form));
      expect(address(form)).toHaveValue('https://bedrock-runtime.{region}.amazonaws.com');
      fireEvent.submit(screen.getByRole('form', { name: 'Save changes' }));
      await waitFor(() => expect(address(form)).toHaveAttribute('aria-invalid', 'true'));
      expect(saved()).toEqual([]);
      await user.type(region(form), 'eu-west-1');
      await user.click(form.getByRole('button', { name: 'Save changes' }));
      await waitFor(() =>
        expect(saved()).toEqual([{ endpoint: { kind: 'url', base_url: bedrock('eu-west-1') }, params: { provider: { region: 'eu-west-1' } } }]),
      );
    });

    it('is asked for in the address where the form has no other field for it', async () => {
      const user = userEvent.setup();
      renderApp('/models-and-endpoints?section=test_connection');
      const form = within(await screen.findByRole('form', { name: 'Test a draft' }));
      await provide(user, form, /^Amazon Bedrock/);
      await user.selectOptions(official(form), 'Regional · regional');
      fireEvent.submit(screen.getByRole('form', { name: 'Test a draft' }));
      const part = form.getByRole('textbox', { name: 'Region in the address' });
      await waitFor(() => expect(part).toHaveAttribute('aria-invalid', 'true'));
      expect(sentTo('POST', `${DEPLOYMENTS}:test-connection`)).toEqual([]);
      await user.type(part, 'eu-west-1');
      expect(address(form)).toHaveValue(bedrock('eu-west-1'));
    });

    it.each([
      ['global', 'https://aiplatform.googleapis.com', 'Global · global'],
      ['eu', 'https://aiplatform.eu.rep.googleapis.com', 'European Union · eu'],
      ['us', 'https://aiplatform.us.rep.googleapis.com', 'United States · us'],
      ['us-central1', 'https://us-central1-aiplatform.googleapis.com', 'Any other · regional'],
    ])('is a host that Vertex has at %s', async (location, host, name) => {
      const user = userEvent.setup();
      const form = await openForm(user);
      await provide(user, form, /^Google Vertex AI/);
      await user.type(form.getByRole('textbox', { name: 'Location' }), location);
      expect(address(form)).toHaveValue(host);
      expect(official(form)).toHaveDisplayValue(name);
      expect(form.getAllByRole('textbox', { name: 'Location' })).toHaveLength(1);
    });
  });
});

describe('the address of what a provider is called with', () => {
  const FOUNDRY_PROJECT = providerOf('azure_ai_agents', 'Azure AI Foundry agents', {
    regions: [{ id: 'project', name: 'Foundry project', base_url: 'https://{resource}.services.ai.azure.com/api/projects/{project}' }],
  });

  function Harness({ start = '', provider = FOUNDRY_PROJECT, ...rest }: { start?: string; provider?: Provider | undefined } & Partial<
    Pick<Parameters<typeof AddressInput>[0], 'required' | 'invalid' | 'note' | 'asked'>
  >) {
    const [value, setValue] = useState(start);
    return <AddressInput provider={provider} value={value} onChange={setValue} {...{ required: false, invalid: false, ...rest }} />;
  }
  const address = () => screen.getByRole('textbox', { name: 'Address' });
  const official = () => screen.getByRole('combobox', { name: 'Official address' });

  it('is filled in part by part, in any order', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    expect(address()).not.toBeRequired();
    await user.selectOptions(official(), 'Foundry project · project');
    await user.type(screen.getByRole('textbox', { name: 'Project' }), 'chat');
    expect(address()).toHaveValue('https://{resource}.services.ai.azure.com/api/projects/chat');
    await user.type(screen.getByRole('textbox', { name: 'Resource name' }), 'contoso');
    expect(address()).toHaveValue('https://contoso.services.ai.azure.com/api/projects/chat');
    // What cannot be a part stands where it was typed, and the address goes back to its name.
    await user.type(screen.getByRole('textbox', { name: 'Project' }), '/v1');
    expect(screen.getByRole('textbox', { name: 'Project' })).toHaveValue('chat/v1');
    expect(address()).toHaveValue('https://contoso.services.ai.azure.com/api/projects/{project}');
    expect(screen.getByRole('alert')).toHaveTextContent('Project is not valid.');
  });

  it('is not asked for a part that the form has a field of its own for', async () => {
    const user = userEvent.setup();
    render(<Harness start="https://contoso.services.ai.azure.com/api/projects/chat" asked={['project']} />);
    expect(official()).toHaveDisplayValue('Foundry project · project');
    expect(screen.queryByRole('textbox', { name: 'Project' })).toBeNull();
    const resource = screen.getByRole('textbox', { name: 'Resource name' });
    await user.clear(resource);
    await user.type(resource, 'fabrikam');
    expect(address()).toHaveValue('https://fabrikam.services.ai.azure.com/api/projects/chat');
  });

  it('is marked itself when it is refused with all of its parts in it, or with one that is asked for elsewhere', () => {
    render(<Harness start="https://proxy.example" invalid />);
    expect(address()).toHaveAttribute('aria-invalid', 'true');
    expect(screen.getByRole('alert')).toHaveTextContent('Address is not valid.');
    cleanup();
    render(<Harness start="https://contoso.services.ai.azure.com/api/projects/{project}" asked={['project']} invalid />);
    expect(address()).toHaveAttribute('aria-invalid', 'true');
    expect(screen.getAllByRole('alert')).toHaveLength(1);
  });

  it('is described by what the form says of it and by what the provider has for an address', () => {
    render(<Harness note="From the credential main." />);
    expect(address()).toHaveAccessibleDescription(/^From the credential main\. .*2027-03-31/);
    cleanup();
    render(<Harness provider={providerOf('made_up', 'Made up')} />);
    expect(address()).not.toHaveAttribute('aria-describedby');
    expect(screen.queryByRole('combobox')).toBeNull();
    cleanup();
    render(<Harness provider={providerOf('made_up', 'Made up')} note="Of the form." />);
    expect(address()).toHaveAccessibleDescription('Of the form.');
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
    providerOf('azure_ai', 'Azure AI Foundry', {
      credentials: [offer('azure_api_key'), offer('azure_client_secret')],
      regions: [{ id: 'resource', name: 'Microsoft Foundry resource', base_url: 'https://{resource}.services.ai.azure.com' }],
    }),
    providerOf('openai', 'OpenAI', { base_url: 'https://api.openai.com/v1' }),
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
    kindOf('azure_api_key', [field('api_key', { secret: true })]),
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
        'Azure API key',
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

  const CARRIED = /A new deployment is filled in with it\. Search tools do not read it: set it in the tool's api_base\./;
  const address = (form: Form) => form.queryByRole('textbox', { name: 'Address' });
  const theAddress = (form: Form) => form.getByRole('textbox', { name: 'Address' });
  const keyOf = (form: Form) => form.getByLabelText('API key', { selector: 'input[type=password]' });
  const official = async (user: User, form: Form) => user.selectOptions(form.getByLabelText('Official address'), 'resource');

  it('has an address only beside a provider that takes a credential', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    expect(address(form)).toBeNull();
    await choose(user, form, /^Petals/);
    expect(address(form)).toBeNull();
    await choose(user, form, /^ChatGPT/);
    expect(address(form)).toBeNull();
    await choose(user, form, /^Microsoft 365/);
    expect(address(form)).toBeNull();
    await choose(user, form, /^Anthropic/);
    expect(address(form)).not.toBeNull();
    expect(address(form)).not.toBeRequired();
  });

  it('says what stands in for an address that is left empty, and who reads it', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^OpenAI/);
    expect(theAddress(form)).toHaveValue('');
    expect(theAddress(form)).toHaveAccessibleDescription(/^Left empty, https:\/\/api\.openai\.com\/v1 is used\./);
    expect(theAddress(form)).toHaveAccessibleDescription(CARRIED);
    await choose(user, form, /^Azure AI Foundry/);
    expect(theAddress(form)).toHaveAccessibleDescription(/^It is recommended to enter it\./);
    expect(theAddress(form)).toHaveAccessibleDescription(CARRIED);
    expect(theAddress(form)).toHaveAccessibleDescription(/Format: https:\/\/<resource>\.services\.ai\.azure\.com/);
  });

  it('loses its address with its provider, but not with its way of authentication', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Amazon Bedrock/);
    await way(user, form, 'AWS');
    await user.type(theAddress(form), 'https://bedrock.test');
    await way(user, form, 'API key');
    expect(theAddress(form)).toHaveValue('https://bedrock.test');
    await choose(user, form, /^Anthropic/);
    expect(theAddress(form)).toHaveValue('');
  });

  it('is made with the official address its parts make', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Azure AI Foundry/);
    await way(user, form, 'Azure API key');
    await official(user, form);
    await user.type(form.getByLabelText('Resource name'), 'contoso');
    expect(theAddress(form)).toHaveValue('https://contoso.services.ai.azure.com');
    await user.type(keyOf(form), 'k-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() =>
      expect(made()).toEqual([
        { allowed_provider: 'azure_ai', base_url: 'https://contoso.services.ai.azure.com', kind: 'azure_api_key', payload: { api_key: 'k-1' }, name: 'main' },
      ]),
    );
  });

  it('is made without an address where none is entered', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Azure AI Foundry/);
    await way(user, form, 'Azure API key');
    await user.type(keyOf(form), 'k-1');
    await call(user, form);
    await send(user, form);
    await waitFor(() => expect(made()).toHaveLength(1));
    expect(made()[0]).not.toHaveProperty('base_url');
  });

  it('is not made while a part of its address is missing or cannot be one', async () => {
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Azure AI Foundry/);
    await way(user, form, 'Azure API key');
    await user.type(keyOf(form), 'k-1');
    await call(user, form);
    await official(user, form);
    const part = form.getByLabelText('Resource name');
    expect(part).toBeRequired();
    await send(user, form);
    expect(made()).toEqual([]);
    await user.type(part, 'a/b');
    expect(part).toHaveAttribute('aria-invalid', 'true');
    expect(part).toHaveAccessibleDescription(/this part/i);
    await send(user, form);
    expect(made()).toEqual([]);
    // A placeholder that is written by hand is no part of an official address.
    await user.selectOptions(form.getByLabelText('Official address'), '');
    await user.type(theAddress(form), 'https://{{host}.example.test');
    await send(user, form);
    expect(made()).toEqual([]);
    expect(theAddress(form)).toHaveAttribute('aria-invalid', 'true');
  });

  it('shows why the gateway refuses its address', async () => {
    const reason = 'an organization must not target an internal address or localhost';
    const before = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const reply = await before(input, init);
      return new URL(String(input), 'http://gateway.test').pathname === CREDENTIALS && init?.method === 'POST'
        ? json({ error: { code: 'validation_failed', message: 'the request is not valid', details: { fields: [{ path: 'base_url', reason }] } } }, 422)
        : reply;
    };
    const user = userEvent.setup();
    const form = await openForm(user);
    await choose(user, form, /^Anthropic/);
    await user.type(theAddress(form), 'http://10.0.0.1');
    await way(user, form, 'API key');
    await user.type(keyOf(form), 'k-1');
    await call(user, form);
    await send(user, form);
    expect(await form.findByRole('alert')).toHaveTextContent(`validation_failed: the request is not validbase_url ${reason}`);
  });

  describe('that is there', () => {
    const STORED = 'https://contoso.services.ai.azure.com/';
    const item = (rest: object) => ({ id: CREDENTIAL, name: 'foundry', kind: 'azure_api_key', allowed_provider: 'azure_ai', base_url: STORED, version: 4, ...rest });
    let versions: (string | null)[];

    function holds(rest: object = {}) {
      versions = [];
      const before = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const reply = await before(input, init);
        const { pathname } = new URL(String(input), 'http://gateway.test');
        if (init?.method === 'PATCH') versions.push(new Headers(init.headers).get('if-match'));
        if (init?.method !== undefined && init.method !== 'GET') return reply;
        if (pathname === CREDENTIALS) return json({ items: [item(rest)], next_cursor: null });
        if (pathname !== `${CREDENTIALS}/${CREDENTIAL}`) return reply;
        const one = json(item(rest));
        one.headers.set('etag', '"4"');
        return one;
      };
    }

    async function openRow(user: User) {
      renderApp(PAGE);
      await user.click(await screen.findByRole('button', { name: new RegExp(`Details.*${CREDENTIAL}`) }));
      await screen.findByRole('form', { name: 'Rename' });
    }
    async function openAddress(user: User) {
      await openRow(user);
      const form = within(screen.getByRole('form', { name: 'Change address' }));
      await form.findByLabelText('Official address');
      return form;
    }
    const save = async (user: User, form: Awaited<ReturnType<typeof openAddress>>) =>
      user.click(form.getByRole('button', { name: 'Change address' }));
    const patched = () => sentTo('PATCH', `${CREDENTIALS}/${CREDENTIAL}`);

    it('shows its address in the list', async () => {
      holds();
      renderApp(PAGE);
      expect(await screen.findByRole('columnheader', { name: 'Address' })).toBeInTheDocument();
      expect(screen.getByRole('cell', { name: STORED })).toBeInTheDocument();
    });

    it('starts the change of its address with what it holds', async () => {
      holds();
      const user = userEvent.setup();
      const form = await openAddress(user);
      expect(form.getByRole('textbox', { name: 'Address' })).toHaveValue(STORED);
      expect(form.getByLabelText('Official address')).toHaveValue('resource');
      expect(form.getByLabelText('Resource name')).toHaveValue('contoso');
      expect(form.getByText('Only deployments made from now on are affected; existing ones do not change.')).toBeInTheDocument();
      await save(user, form);
      expect(await form.findByText('Nothing to save')).toBeInTheDocument();
      expect(patched()).toEqual([]);
    });

    it('sends the new address alone, at the version that was read', async () => {
      holds();
      const user = userEvent.setup();
      const form = await openAddress(user);
      const part = form.getByLabelText('Resource name');
      await user.clear(part);
      await save(user, form);
      expect(patched()).toEqual([]);
      await user.type(part, 'fabrikam');
      await save(user, form);
      await waitFor(() => expect(patched()).toEqual([{ base_url: 'https://fabrikam.services.ai.azure.com' }]));
      expect(versions).toEqual(['"4"']);
    });

    it('takes its address away with null', async () => {
      holds();
      const user = userEvent.setup();
      const form = await openAddress(user);
      await user.clear(form.getByRole('textbox', { name: 'Address' }));
      await save(user, form);
      await waitFor(() => expect(patched()).toEqual([{ base_url: null }]));
    });

    it('is known by another name of its provider too', async () => {
      answer('/admin/v1/meta/providers', () => json({ providers: OFFERS.map((one) => (one.id === 'azure_ai' ? { ...one, aliases: ['foundry_alias'] } : one)) }));
      holds({ allowed_provider: 'foundry_alias' });
      const user = userEvent.setup();
      const form = await openAddress(user);
      expect(form.getByLabelText('Resource name')).toHaveValue('contoso');
    });

    it('has no address to change without a provider', async () => {
      holds({ allowed_provider: null, base_url: null });
      const user = userEvent.setup();
      await openRow(user);
      expect(screen.queryByRole('form', { name: 'Change address' })).toBeNull();
    });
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
