import { cleanup, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { request, runtime } from '../api/request';
import { issuePlaygroundKey } from '../api/client';
import type { Me } from '../api/client';
import { ApiError } from '../api/errors';
import { getFullUiConfig } from './custom/uiConfig';
import type { FullUiConfig } from './custom/uiConfig';
import { browser, rememberPending } from './kit/oauthPending';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import type { Seed } from '../test/gateway';
import { FakeModel, wireModel } from '../test/fakeModel';
import { renderApp, signIn, strictI18n } from '../test/harness';
import {
  createKey,
  dataCalls,
  definePageCases,
  entryOf,
  headings,
  holds,
  newTeam,
  openAs,
  openRow,
  say,
  sectionOf,
  settled,
  stubRows,
  teamButton,
  teamListed,
  watchReplies,
  watchWrites,
} from '../test/pages';

let model: FakeModel;
const leave = browser.go;

beforeEach(async () => {
  await strictI18n();
  model = new FakeModel();
  await model.start();
  window.localStorage.clear();
  window.sessionStorage.clear();
});

afterEach(async () => {
  cleanup();
  clearBrowserCookies();
  browser.go = leave;
  await model.stop();
});

async function openChat(who: 'member' | 'org_admin' = 'member') {
  const gateway = connectGateway();
  wireModel(model, gateway);
  await signIn(gateway[who]);
  renderApp('/chat');
  await screen.findByRole('heading', { level: 1, name: say('nav.chat') });
  await waitFor(() => expect(screen.getByLabelText(say('fields.model'))).toHaveValue('model-a'));
  return { gateway, user: userEvent.setup() };
}

/** The seeded gateway has no MCP server, so the list of the servers the caller may see is answered
 * in the route's own shape; every other call is the live one. */
function stubVisibleServers(names: string[]) {
  stubRows(
    '/admin/v1/me/mcp-servers',
    names.map((name) => ({
      server_id: `id-${name}`,
      name,
      transport: 'http',
      auth: 'none',
      credential: null,
      missing_variables: [],
    })),
    'server_id',
  );
}

/** What the sign-in page shows depends on the gateway's public config: `patch` is laid over the live
 * answer, since the seeded gateway has its administrator and no provider. */
function withSignInConfig(patch: Partial<Pick<FullUiConfig, 'login' | 'bootstrap'>>) {
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const resp = await live(input, init);
    if (new URL(String(input)).pathname !== '/ui/v1/config') return resp;
    const config = (await resp.json()) as FullUiConfig;
    return new Response(JSON.stringify({ ...config, ...patch }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  };
}

/** The sign-in page once it has read the public config: the wizard is shown while there is no
 * administrator, so its heading says the config arrived. */
async function openSignIn(patch: Partial<Pick<FullUiConfig, 'login'>>) {
  connectGateway();
  // A page an earlier case left may still be reading the config, and whoever asks meanwhile gets that answer.
  await getFullUiConfig();
  withSignInConfig({ ...patch, bootstrap: { initialized: false } });
  const view = renderApp('/login');
  await sectionOf('login', 'bootstrap_wizard');
  return view;
}

const heading = (fn: string) => ({ level: 2, name: say(`pages.login.${fn}`) });

/** Whether whoever is in the organization can join the team. */
async function setJoinable(team: string, joinable: boolean) {
  const { etag } = await request('GET', `/admin/v1/teams/${team}`);
  await request('PATCH', `/admin/v1/teams/${team}`, { body: { joinable }, ...(etag === undefined ? {} : { ifMatch: etag }) });
}

const addTo = (team: string, user_id: string | null, role: string) =>
  request('POST', `/admin/v1/teams/${team}/members`, { body: { user_id, role }, idempotencyKey: crypto.randomUUID() });

/** Takes the user out of the team again, as the administrator: other tests count on who is in which. */
async function takeOut(gateway: Seed, team: string, user: string | null) {
  await signIn(gateway.admin);
  const { data } = await request<{ items: { id: string; user_id: string }[] }>('GET', `/admin/v1/teams/${team}/members?limit=200`);
  for (const row of data.items.filter(({ user_id }) => user_id === user)) {
    await request('DELETE', `/admin/v1/teams/${team}/members/${row.id}`);
  }
}

const whoAmI = async () => (await request<Me>('GET', '/admin/v1/me')).data;
const nameOfTeam = async (id: string) => (await request<{ name: string }>('GET', `/admin/v1/teams/${id}`)).data.name;

/** Chooses a team of the gateway itself, which refuses everybody: it is not listed, but its id can be pasted. */
async function pasteSystemTeam(user: ReturnType<typeof userEvent.setup>) {
  const { data } = await request<{ items: { id: string; is_system: boolean }[] }>('GET', '/admin/v1/teams?q=platform-system');
  const [team] = data.items;
  expect(team?.is_system).toBe(true);
  await user.click(teamField());
  await user.paste(team?.id ?? '');
}

/** Holds the calls to what starts with `path` back until they are let go, or answers them itself. */
function holdBack(method: string, path: string, answer?: () => Response) {
  const live = runtime.fetch;
  let go = () => {};
  const gate = new Promise<void>((done) => {
    go = done;
  });
  runtime.fetch = async (input, init) => {
    const { pathname, search } = new URL(String(input));
    if ((init?.method ?? 'GET') !== method || !`${pathname}${search}`.startsWith(path)) return live(input, init);
    if (answer !== undefined) return answer();
    await gate;
    return live(input, init);
  };
  return {
    go: () => go(),
    stop: () => {
      runtime.fetch = live;
    },
  };
}

const teamField = () => screen.getByRole('combobox', { name: say('fields.team_id') });
const teamsListed = () =>
  within(screen.getByRole('listbox'))
    .queryAllByRole('option')
    .map((option) => option.firstChild?.textContent);
/** The models of the page itself: the assistant beside it names its choice of a model the same. */
const modelsCome = () =>
  waitFor(() =>
    expect(within(screen.getByRole('main')).getByLabelText(say('fields.model'))).toHaveValue('model-a'),
  );

/** Another team has been chosen: its button takes the focus once it is drawn. */
const changedTo = async (name: string) => {
  const button = await teamButton(name);
  await waitFor(() => expect(button).toHaveFocus());
};

/** The form at the foot of the conversation. */
const composer = () => screen.getByRole('form', { name: say('actions.send') });
const attachButton = () => within(composer()).getByRole('button', { name: say('fields.attachment') });
const serversButton = (chosen = 0) => {
  const name = chosen === 0 ? say('pages.chat.mcp_attach') : say('pages.chat.mcp_chosen').replace('{{n}}', String(chosen));
  return within(composer()).getByRole('button', { name });
};
const turnsShown = () =>
  within(screen.getByRole('list', { name: say('pages.chat.transcript') }))
    .getAllByRole('listitem')
    .map((turn) => turn.textContent);
const PNG = () => new File([new Uint8Array([137, 80, 78, 71])], 'pixel.png', { type: 'image/png' });

async function ask(user: ReturnType<typeof userEvent.setup>, text: string) {
  await user.type(screen.getByLabelText(say('fields.message')), text);
  await user.click(screen.getByRole('button', { name: say('actions.send') }));
}

/** Switches the public catalog on or off as the administrator, through the hub settings. */
async function setCatalog(on: boolean) {
  await openAs('admin', 'model_hub');
  const held = await request('GET', '/admin/v1/hub-settings').catch(() => undefined);
  await request('PUT', '/admin/v1/hub-settings', {
    body: { public_catalog: on, introduction: 'console catalog intro', useful_links: [] },
    ...(held?.etag === undefined ? {} : { ifMatch: held.etag }),
  });
  cleanup();
}

describe('top', () => {
  // The keys are the caller's own: the administrator, a member of no team, has none.
  describe('chat-api-keys', () => definePageCases('chat-api-keys', 'member'));
  for (const id of ['chat-usage', 'chat-integrations', 'chat-logs', 'chat-credentials']) {
    describe(id, () => definePageCases(id));
  }
  // The credentials are a user's own inside an organization: a user without one has none to show.
  describe('connect', () => definePageCases('connect', 'member'));
  for (const id of ['model_hub', 'model_hub_table']) {
    describe(id, () => definePageCases(id, 'public'));
  }

  it('pages_top::a_caller_without_a_team_chooses_one_on_every_inference_page', async () => {
    // The seeded platform administrator is a member of no team.
    await signIn(connectGateway().admin);
    for (const id of ['chat', 'chat-models', 'playground']) {
      renderApp(entryOf(id).path);
      expect(await screen.findByRole('heading', { level: 2, name: say('team.choose') })).toBeInTheDocument();
      await waitFor(() => expect(teamsListed()).toContain('console-team'));
      // The gateway's own teams take no members.
      expect(teamsListed().filter((name) => name?.endsWith('-system'))).toEqual([]);
      expect(screen.queryByRole('alert')).toBeNull();
      cleanup();
    }
    // What needs no key needs no team.
    renderApp('/playground?section=attach_mcp_vector_guardrail_policy');
    const attach = await sectionOf('playground', 'attach_mcp_vector_guardrail_policy');
    expect((await within(attach).findAllByRole('form')).length).toBeGreaterThan(1);
    expect(within(attach).queryByRole('heading', { name: say('team.choose') })).toBeNull();
  });

  it('pages_top::my_keys_show_no_owner', async () => {
    const name = `mine-${crypto.randomUUID()}`;
    await openAs('member', 'chat-api-keys', async ({ member }) => {
      await createKey(member.team_id, name);
    });
    const section = await sectionOf('chat-api-keys', 'list');
    await within(section).findByText(name);
    expect(headings(section)).toEqual(
      ['Name', 'Key', 'Team', 'Last used', 'Spend this month', 'Expires', 'Status', say('kit.actions')],
    );
    expect((await within(section).findAllByText('$0.00')).length).toBeGreaterThan(0);
  });

  it('pages_top::a_member_makes_a_key_for_themselves', async () => {
    const { gateway, me } = await openAs('member', 'chat-api-keys');
    expect(me.teams).toEqual([gateway.member.team_id]);
    await userEvent.click(await screen.findByRole('link', { name: say('actions.create_key') }));
    expect(screen.getByTestId('location').textContent).toBe('/chat/api-keys?new=1');
    const form = await screen.findByRole('form', { name: say('create_key.title') });
    // The one team there is needs no choosing, and the key is nobody else's.
    expect(within(form).getByLabelText(say('fields.team_id'))).toHaveValue(gateway.member.team_id);
    expect(within(form).queryByRole('radio')).toBeNull();
    const name = `own-${crypto.randomUUID()}`;
    await userEvent.type(within(form).getByLabelText(say('fields.name')), name);
    // The names of the models are typed by whoever may not read the list of them.
    expect(holds(me)('models:read')).toBe(false);
    await userEvent.selectOptions(within(form).getByLabelText(say('create_key.models')), say('create_key.models.choose'));
    await userEvent.type(within(form).getByLabelText(say('create_key.models.names')), 'one-model{enter}another');
    const sent = watchWrites();
    await userEvent.click(within(form).getByRole('button', { name: say('actions.create') }));
    const notice = await screen.findByRole('status', { name: say('kit.secretTitle') });
    expect(sent.map(({ body }) => body)).toEqual([
      expect.objectContaining({ name, team_id: gateway.member.team_id, allowed_models: ['one-model', 'another'] }),
    ]);
    expect(sent[0]?.body).not.toHaveProperty('owner');
    await userEvent.click(within(notice).getByRole('button', { name: say('kit.secretDone') }));
    await waitFor(() => expect(screen.getByTestId('location').textContent).toMatch(/^\/chat\/api-keys\?open=/));
  });

  it('chat_usage::a_budget_says_whose_it_is_and_what_is_used_of_it', async () => {
    // In the order the gateway writes the fields.
    const budget = {
      ...{ adjustments: '0', hard_limit: '50', period: 'monthly', period_start: '2026-12-01', reserved: '0' },
      ...{ resource_id: null, resource_kind: null, scope_id: 'team-of-the-row', scope_type: 'team', settled: '12.5' },
      soft_limit: null,
    };
    await openAs('admin', 'chat-usage', () => {
      stubRows('/admin/v1/budget-balances', [budget]);
      return Promise.resolve();
    });
    const section = await sectionOf('chat-usage', 'budget_remaining');
    const row = (await within(section).findByText('team-of-the-row')).closest('tr') as HTMLElement;
    expect(within(row).getByRole('button', { name: `${say('actions.details')} ${say('options.scope_type.team')}` })).toBeVisible();
    for (const shown of ['monthly', '50', '12.5']) expect(within(row).getByText(shown)).toBeVisible();
  });

  it('pages_top::public_catalog_answers_without_a_session_only_while_the_hub_setting_is_on', async () => {
    const refusal = async (path: string): Promise<number | undefined> => {
      const error: unknown = await request('GET', path).then(
        () => undefined,
        (caught: unknown) => caught,
      );
      return error instanceof ApiError ? error.status : undefined;
    };
    await setCatalog(true);
    // Nobody is signed in: the catalog and its info answer anyway, with the lists the route names.
    await openAs('anonymous', 'model_hub');
    const catalog = await request<{ items: unknown[] }>('GET', '/public/model_hub');
    expect(Array.isArray(catalog.data.items)).toBe(true);
    const info = await request<{ introduction: string | null; useful_links: string[] }>('GET', '/public/model_hub/info');
    expect(info.data.introduction).toBe('console catalog intro');
    const section = await sectionOf('model_hub', 'works_without_login_when_enabled');
    await waitFor(() => expect(within(section).queryAllByText(say('shell.loading'))).toEqual([]));
    cleanup();
    // Off, the same routes answer as if they did not exist, and nothing of the catalog leaks.
    await setCatalog(false);
    await openAs('anonymous', 'model_hub');
    expect(await refusal('/public/model_hub')).toBe(404);
    expect(await refusal('/public/model_hub/info')).toBe(404);
    // A catalog that is off is no fault of the page.
    for (const fn of ['public_catalog_cards', 'table_view', 'works_without_login_when_enabled']) {
      const off = await sectionOf('model_hub', fn);
      await settled(off);
      expect(within(off).getAllByText(say('hub.off')).length).toBeGreaterThan(0);
      expect(within(off).queryByRole('alert')).toBeNull();
    }
  });

  it('pages_top::catalog_cards_read_the_model_agent_mcp_and_skill_hubs_and_no_management_route', async () => {
    await setCatalog(true);
    const hubs = ['/public/model_hub', '/public/agent_hub', '/public/mcp_hub', '/public/skill_hub'];
    const answered = new Map<string, number>();
    const urls: string[] = [];
    connectGateway();
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const resp = await live(input, init);
      urls.push(String(input));
      answered.set(new URL(String(input)).pathname, resp.status);
      return resp;
    };
    renderApp(entryOf('model_hub').path);
    const section = await sectionOf('model_hub', 'public_catalog_cards');
    await settled(section);
    // Each hub is read without a session; one its own switch turns off answers 404 and is said to be
    // off, one that answers shows its rows.
    for (const hub of hubs) {
      expect(answered.has(hub)).toBe(true);
      if (answered.get(hub) === 200) expect(within(section).getByRole('table', { name: hub })).toBeInTheDocument();
    }
    expect(answered.get('/public/model_hub')).toBe(200);
    expect(dataCalls(urls)).toEqual([]);
    cleanup();
    await setCatalog(false);
  });

  // The `dashboard` page of the old console is the root of its `(dashboard)` route group: it sends
  // a caller without a session to sign in, coming back to the root, and a signed-in caller on.
  it('pages_top::dashboard_root_sends_an_anonymous_caller_to_sign_in_and_a_signed_in_caller_to_its_landing_page', async () => {
    connectGateway();
    renderApp('/');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login\?return_to=%2F$/));
    cleanup();
    // The administrator holds analytics:read and lands on home; a member does not and lands on chat.
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/home$/));
    cleanup();
    await signIn(connectGateway().member);
    renderApp('/');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/chat$/));
  });

  it('login::allowed', async () => {
    // A gateway with a provider and no administrator yet shows every section of the page.
    await openSignIn({ login: { local: true, providers: [{ id: 'corp', name: 'Corp', kind: 'oidc' }] } });
    await screen.findByRole('heading', { level: 1, name: say('login.title') });
    // The refusals are not a section: they are said at the field (`login::login_error_codes`).
    const sections = entryOf('login').functions.filter((fn) => fn !== 'login_error_codes');
    for (const fn of sections) await sectionOf('login', fn);
  });

  it('login::local_login', async () => {
    const gateway = connectGateway();
    renderApp('/login');
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText(say('login.email')), gateway.member.email);
    await user.type(screen.getByLabelText(say('login.password')), gateway.member.password);
    await user.click(screen.getByRole('button', { name: say('login.submit') }));
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent('/chat'));
  });

  it('login::sso_redirect', async () => {
    await openSignIn({
      login: {
        local: true,
        providers: [
          { id: 'corp', name: 'Corp', kind: 'oidc' },
          { id: 'a/b', name: 'Partner', kind: 'saml' },
        ],
      },
    });
    const links = within(await sectionOf('login', 'sso_redirect')).getAllByRole('link');
    expect(links.map((link) => [link.textContent, link.getAttribute('href')])).toEqual([
      ['Corp', '/auth/v1/oidc/corp/login'],
      ['Partner', '/auth/v1/saml/a%2Fb/login'],
    ]);
    cleanup();
    // Without a provider there is nothing to choose, and the page does not mention it.
    await openSignIn({ login: { local: true, providers: [] } });
    expect(screen.queryByRole('heading', heading('sso_redirect'))).toBeNull();
  });

  it('login::bootstrap_wizard', async () => {
    await openSignIn({});
    const section = await sectionOf('login', 'bootstrap_wizard');
    expect(within(section).getByLabelText(say('fields.master_key'))).toHaveAttribute('type', 'password');
    cleanup();
    // The seeded gateway has its administrator: the page offers no wizard. The provider's link says
    // that the config, which reports the administrator, was read.
    connectGateway();
    withSignInConfig({ login: { local: true, providers: [{ id: 'corp', name: 'Corp', kind: 'oidc' }] } });
    renderApp('/login');
    await sectionOf('login', 'sso_redirect');
    expect(screen.queryByRole('heading', heading('bootstrap_wizard'))).toBeNull();
    expect(screen.queryByLabelText(say('fields.master_key'))).toBeNull();
  });

  it('login::login_error_codes', async () => {
    const gateway = connectGateway();
    renderApp('/login');
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText(say('login.email')), gateway.member.email);
    // The words for a refusal appear with a refusal, not before.
    expect(screen.queryByText(say('login.failed'))).toBeNull();
    await user.type(screen.getByLabelText(say('login.password')), 'not-the-password');
    await user.click(screen.getByRole('button', { name: say('login.submit') }));
    const field = await screen.findByLabelText(say('login.password'));
    await waitFor(() => expect(field).toHaveAccessibleDescription(say('login.failed')));
  });

  it('login::denied', async () => {
    connectGateway();
    const refused = await request('GET', '/admin/v1/me').catch((error: unknown) => error);
    expect((refused as ApiError).status).toBe(401);
  });

  it('login::axe_has_no_serious_or_critical_violations', async () => {
    const { container } = await openSignIn({
      login: { local: true, providers: [{ id: 'corp', name: 'Corp', kind: 'oidc' }] },
    });
    const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('onboarding::allowed', async () => {
    connectGateway();
    renderApp('/onboarding');
    await screen.findByRole('heading', { level: 1, name: say('nav.onboarding') });
    for (const fn of entryOf('onboarding').functions) await sectionOf('onboarding', fn);
    await screen.findByText(say('pages.onboarding.no_link'));
  });

  it('onboarding::get_token_and_set_password', async () => {
    connectGateway();
    renderApp('/onboarding?invite_link=not-an-invitation');
    const section = await sectionOf('onboarding', 'get_token_and_set_password');
    // A link the gateway does not know is refused by the gateway, and no password form appears.
    await within(section).findByRole('alert');
    expect(within(section).queryByLabelText(say('fields.new_password'))).toBeNull();
  });

  it('onboarding::existing_account_accept', async () => {
    connectGateway();
    renderApp('/onboarding');
    const section = await sectionOf('onboarding', 'existing_account_accept');
    // The invitation link is a secret: a masked field, and the form is there without a session.
    const link = within(section).getByLabelText(say('fields.invitation_link'));
    expect(link).toHaveAttribute('type', 'password');
  });

  it('pages_top::accepting_an_invitation_without_a_session_is_refused_and_the_link_stays_out_of_the_page', async () => {
    connectGateway();
    renderApp('/onboarding');
    const section = await sectionOf('onboarding', 'existing_account_accept');
    const link = 'https://example.invalid/onboarding?invite_link=never-shown-0123456789';
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say('fields.invitation_link')), link);
    await user.click(within(section).getByRole('button', { name: say('actions.accept_invitation') }));
    // The gateway proves the address by the session cookie: no session, refused.
    await within(section).findByRole('alert');
    expect(document.body.textContent).not.toContain(link);
  });

  it('onboarding::sso_link_for_enforced_org', async () => {
    connectGateway();
    renderApp('/onboarding');
    const section = await sectionOf('onboarding', 'sso_link_for_enforced_org');
    await within(section).findByText(say('pages.onboarding.no_sso'));
  });

  it('onboarding::denied', async () => {
    connectGateway();
    const refused = await request('POST', '/onboarding/claim_token', {
      body: { invitation_link: 'x', password: 'x' },
    }).catch((error: unknown) => error);
    expect((refused as ApiError).status).toBeGreaterThanOrEqual(400);
  });

  it('onboarding::axe_has_no_serious_or_critical_violations', async () => {
    connectGateway();
    const { container } = renderApp('/onboarding?invite_link=x');
    await screen.findByRole('heading', { level: 1, name: say('nav.onboarding') });
    const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('pages_top::onboarding_uses_the_p6_routes_not_a_second_set', async () => {
    connectGateway();
    const seen: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      seen.push(new URL(String(input)).pathname);
      return live(input, init);
    };
    renderApp('/onboarding?invite_link=x');
    await sectionOf('onboarding', 'get_token_and_set_password');
    await waitFor(() => expect(seen).toContain('/onboarding/get_token'));
    for (const path of seen) {
      expect(path.startsWith('/onboarding/') || path === '/ui/v1/config' || path === '/admin/v1/me').toBe(true);
    }
  });

  it('chat::allowed', async () => {
    await openChat();
    for (const fn of entryOf('chat').functions) await sectionOf('chat', fn);
  });

  it('chat::model_select', async () => {
    await openChat();
    const select = screen.getByLabelText(say('fields.model'));
    expect(within(select).getAllByRole('option').map((option) => option.textContent)).toEqual(['model-a', 'model-b']);
  });

  it('chat::multi_turn_stream', async () => {
    const { user } = await openChat();
    model.says.push('first answer', 'second answer');
    await ask(user, 'hello');
    await screen.findByText(/first answer/);
    await ask(user, 'and again');
    await screen.findByText(/second answer/);
    const second = model.completions()[1]?.body;
    expect(second?.stream).toBe(true);
    expect(second?.messages?.map((message) => message.role)).toEqual(['user', 'assistant', 'user']);
  });

  it('pages_top::provider_connection_replies_carry_no_token_and_the_device_flow_handle_is_never_rendered', async () => {
    // The seeded gateway has no per-user provider credential, so the list, the start and the polls
    // are answered in the gateway's own shapes; the page's handling of the flow handle is checked.
    const handle = 'sealed-flow-handle-0123456789abcdef';
    const route = '/admin/v1/me/provider-connections';
    const gateway = connectGateway();
    await signIn(gateway.member);
    const polls: unknown[] = [];
    const live = runtime.fetch;
    let connected = false;
    runtime.fetch = async (input, init) => {
      const path = new URL(String(input)).pathname;
      const json = (body: unknown) =>
        new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
      if (path === route) {
        return json({
          items: [
            {
              credential_name: 'copilot',
              provider: 'github_copilot',
              connected,
              github_login: connected ? 'octo' : null,
              connected_at: null,
            },
          ],
        });
      }
      if (path === `${route}/copilot/start`) {
        return json({
          user_code: 'ABCD-1234',
          verification_uri: 'https://github.com/login/device',
          expires_in: 900,
          interval: 1,
          flow_handle: handle,
        });
      }
      if (path === `${route}/copilot/poll`) {
        polls.push(JSON.parse(String(init?.body)));
        connected = true;
        return json({ status: 'connected' });
      }
      return live(input, init);
    };
    renderApp('/chat/credentials');
    const section = await sectionOf('chat-credentials', 'list_connections');
    const user = userEvent.setup();
    await user.click(await within(section).findByRole('button', { name: `${say('actions.connect')} copilot` }));
    await within(section).findByText('ABCD-1234');
    expect(document.body.textContent).not.toContain(handle);
    await within(section).findByText('octo', undefined, { timeout: 4000 });
    expect(polls).toEqual([{ flow_handle: handle }]);
    expect(document.body.textContent).not.toContain(handle);
  });

  it('pages_top::provider_connections_list_reads_without_a_secret_in_the_reply', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    const replies = watchReplies();
    renderApp('/chat/credentials');
    const section = await sectionOf('chat-credentials', 'list_connections');
    await within(section).findByRole('table');
    expect(replies.secrets()).toEqual([]);
  });

  it('pages_top::mcp_keys_and_variables_are_typed_into_masked_fields_and_never_shown', async () => {
    await openAs('member', 'connect', () => {
      stubVisibleServers(['no-such-server']);
      return Promise.resolve();
    });
    const section = await sectionOf('connect', 'per_server_oauth_or_byok');
    const panel = await openRow(section, 'id-no-such-server');
    const typed = 'mcp-key-never-shown-0123456789';
    const input = await within(panel).findByLabelText(say('fields.mcp_key'));
    expect(input).toHaveAttribute('type', 'password');
    expect(within(panel).getByLabelText(say('fields.values'))).toHaveAttribute('type', 'password');
    const user = userEvent.setup();
    await user.type(input, typed);
    await user.click(within(panel).getByRole('button', { name: say('actions.store_key') }));
    await within(panel).findByRole('alert');
    expect(document.body.textContent).not.toContain(typed);
  });

  it('pages_top::who_can_have_no_mcp_servers_is_told_so_once_for_each_section', async () => {
    // The administrator is no member of an organization: the gateway answers 403.
    await openAs('admin', 'connect');
    for (const fn of entryOf('connect').functions) {
      const section = await sectionOf('connect', fn);
      await settled(section);
      expect(within(section).getAllByText(say('connect.none')), fn).toHaveLength(1);
      expect(within(section).queryByRole('alert'), fn).toBeNull();
    }
  });

  it('pages_top::whoever_is_in_no_team_has_no_usage_of_their_own', async () => {
    await openAs('admin', 'chat-usage');
    const section = await sectionOf('chat-usage', 'my_usage');
    expect(await within(section).findByText(say('usage.no_team'))).toBeVisible();
    expect(within(section).queryByRole('alert')).toBeNull();
  });

  it('connect::client_config_is_built_from_the_server_list_with_a_key_placeholder_and_never_a_secret', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    stubVisibleServers(['docs', 'my server']);
    const asked: string[] = [];
    const stubbed = runtime.fetch;
    runtime.fetch = async (input, init) => {
      asked.push(new URL(String(input)).pathname);
      return stubbed(input, init);
    };
    renderApp('/connect');
    const section = await sectionOf('connect', 'client_config');
    // The widget's group and its snippet share one label; the snippet is the `pre` that appears once loaded.
    const shown = await waitFor(() => {
      const snippet = within(section).getByLabelText(say('widgets.client_config'), { selector: 'pre' });
      return snippet;
    });
    const config = JSON.parse(shown.textContent ?? '') as {
      mcpServers: Record<string, { url: string; headers: { Authorization: string } }>;
    };
    expect(Object.keys(config.mcpServers)).toEqual(['docs', 'my server']);
    expect(shown.querySelectorAll('[data-kind="name"]').length).toBeGreaterThan(0);
    const base = (await request<{ data_plane_base_url: string }>('GET', '/ui/v1/config')).data.data_plane_base_url;
    expect(config.mcpServers['docs']?.url).toBe(`${base}/docs/mcp`);
    expect(config.mcpServers['my server']?.url).toBe(`${base}/my%20server/mcp`);
    for (const server of Object.values(config.mcpServers)) {
      expect(server.headers.Authorization).toBe('Bearer <YOUR_LITELLM_KEY>');
    }
    // No key is minted or read to fill the snippet, and nothing but the placeholder follows Bearer.
    expect(asked.filter((path) => path.includes('playground-keys') || path.endsWith('/keys'))).toEqual([]);
    expect(document.body.textContent).not.toMatch(/Bearer (?!<YOUR_LITELLM_KEY>)\S/);
    expect(document.body.textContent).not.toMatch(/\bsk-[A-Za-z0-9]/);
    const user = userEvent.setup();
    await user.click(within(section).getByRole('button', { name: say('actions.copy') }));
    expect(await navigator.clipboard.readText()).toBe(shown.textContent);
    expect(within(section).getByText(say('widgets.client_config_copied'))).toBeVisible();
    // Over plain HTTP a browser has no clipboard: that nothing was copied is said.
    const none = vi.spyOn(navigator, 'clipboard', 'get').mockReturnValue(undefined as unknown as Clipboard);
    await user.click(within(section).getByRole('button', { name: say('actions.copy') }));
    expect(await within(section).findByText(say('widgets.client_config_copy_refused'))).toBeVisible();
    none.mockRestore();
  });

  it('chat::mcp_attach_says_when_no_server_is_visible', async () => {
    const { user } = await openChat();
    await user.click(serversButton());
    await within(composer()).findByText(say('pages.chat.mcp_none'));
    expect(within(composer()).queryByRole('checkbox')).toBeNull();
  });

  // The declared case of the function: the tools of the checked servers are offered and their
  // results go back to the model.
  it('chat::mcp_attach', async () => {
    const { user } = await openChat();
    stubVisibleServers(['docs', 'billing']);
    model.tools = [{ name: 'docs-search', description: 'search the docs', inputSchema: { type: 'object' } }];
    model.replies.push(
      { tool_calls: [{ id: 'call-1', type: 'function', function: { name: 'docs-search', arguments: '{"q":"rust"}' } }] },
      { content: 'found rust docs' },
    );
    cleanup();
    renderApp('/chat');
    await waitFor(() => expect(screen.getByLabelText(say('fields.model'))).toHaveValue('model-a'));
    await user.click(serversButton());
    const boxes = await within(composer()).findAllByRole('checkbox');
    expect(boxes.map((box) => (box as HTMLInputElement).checked)).toEqual([false, false]);
    await user.click(within(composer()).getByLabelText('docs'));
    await ask(user, 'look it up');
    await screen.findByText(/found rust docs/);
    const listed = model.seen.filter((entry) => entry.url.startsWith('/mcp-rest/tools/list'));
    expect(listed.map((entry) => entry.mcpServers)).toEqual(['docs']);
    const called = model.seen.filter((entry) => entry.url === '/mcp-rest/tools/call');
    expect(called.map((entry) => [entry.mcpServers, entry.body?.name, entry.body?.arguments])).toEqual([
      ['docs', 'docs-search', { q: 'rust' }],
    ]);
    const [first, second] = model.completions();
    expect(first?.body?.stream).toBe(false);
    expect(first?.body?.tools?.map((tool) => tool.function.name)).toEqual(['docs-search']);
    const sent = second?.body?.messages ?? [];
    const back = sent[sent.length - 1];
    expect([back?.role, back?.tool_call_id, back?.content]).toEqual(['tool', 'call-1', 'result of docs-search']);
    await screen.findByText(/docs-search: result of docs-search/);
    // The tool routes take the playground key as a Bearer and no session cookie.
    for (const entry of [...listed, ...called]) {
      expect(entry.authorization).toMatch(/^Bearer \S+/);
      expect(entry.cookie).toBeUndefined();
    }
  });

  it('chat::mcp_attach_sends_nothing_to_the_tool_routes_while_no_server_is_checked', async () => {
    const { user } = await openChat();
    model.says.push('plain answer');
    await ask(user, 'hello');
    await screen.findByText(/plain answer/);
    expect(model.seen.filter((entry) => entry.url.startsWith('/mcp-rest'))).toEqual([]);
    expect(model.completions()[0]?.body?.stream).toBe(true);
    expect(model.completions()[0]?.body?.tools).toBeUndefined();
  });

  it('chat::attachments', async () => {
    const { user } = await openChat();
    await user.upload(within(composer()).getByLabelText(say('fields.attachment')), PNG());
    await ask(user, 'what is this');
    await waitFor(() => expect(model.completions()).toHaveLength(1));
    const content = model.completions()[0]?.body?.messages?.[0]?.content as { type: string }[];
    expect(content.map((part) => part.type)).toEqual(['text', 'image_url']);
  });

  it('chat::the_composer_holds_the_model_servers_attachment_and_send', async () => {
    await openChat();
    const main = within(screen.getByRole('main'));
    expect(main.queryByRole('navigation', { name: say('kit.sections') })).toBeNull();
    expect(main.queryAllByRole('heading', { level: 2 })).toEqual([]);
    expect(composer()).toContainElement(main.getByRole('combobox', { name: say('fields.model') }));
    expect(composer()).toContainElement(main.getByRole('textbox', { name: say('fields.message') }));
    expect(composer()).toContainElement(serversButton());
    expect(composer()).toContainElement(attachButton());
    expect(composer()).toContainElement(main.getByRole('button', { name: say('actions.send') }));
    // The word about the key is a line under it.
    const note = main.getByText(say('pages.chat.key_note'));
    expect(composer().compareDocumentPosition(note)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  });

  it('chat::an_empty_conversation_says_how_it_starts', async () => {
    const { user } = await openChat();
    const main = within(screen.getByRole('main'));
    expect(main.getByText(say('pages.chat.empty'))).toBeInTheDocument();
    expect(main.getByText(say('pages.chat.empty_hint'))).toBeInTheDocument();
    await ask(user, 'hello');
    await waitFor(() => expect(turnsShown()).toHaveLength(2));
    expect(main.queryByText(say('pages.chat.empty'))).toBeNull();
  });

  it('chat::send_waits_for_a_message', async () => {
    const { user } = await openChat();
    const send = within(composer()).getByRole('button', { name: say('actions.send') });
    const message = within(composer()).getByLabelText(say('fields.message'));
    expect(send).toBeDisabled();
    await user.type(message, '   ');
    expect(send).toBeDisabled();
    await user.type(message, 'hello');
    expect(send).toBeEnabled();
    await user.click(send);
    // The button is off again until there is something to send: the next message can be typed at once.
    expect(message).toHaveFocus();
    await waitFor(() => expect(turnsShown()).toHaveLength(2));
    expect(send).toBeDisabled();
  });

  it('chat::a_team_without_a_model_is_told_so', async () => {
    const gateway = connectGateway();
    model.models = [];
    wireModel(model, gateway);
    await signIn(gateway.member);
    renderApp('/chat');
    const main = within(await screen.findByRole('main'));
    expect(await main.findByText(say('pages.chat.no_models'))).toBeInTheDocument();
    expect(main.getByText(say('pages.chat.no_models_hint'))).toBeInTheDocument();
    expect(main.queryByText(say('pages.chat.empty'))).toBeNull();
    // No empty box to choose from, and nothing is sent.
    expect(within(composer()).queryByLabelText(say('fields.model'))).toBeNull();
    await userEvent.type(within(composer()).getByLabelText(say('fields.message')), 'hello');
    expect(within(composer()).getByRole('button', { name: say('actions.send') })).toBeDisabled();
  });

  it('chat::the_server_button_counts_what_is_attached', async () => {
    const { user } = await openChat();
    stubVisibleServers(['docs', 'billing']);
    expect(serversButton()).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('checkbox')).toBeNull();
    await user.click(serversButton());
    await user.click(await within(composer()).findByLabelText('docs'));
    await user.click(within(composer()).getByLabelText('billing'));
    expect(serversButton(2)).toHaveTextContent('2');
    expect(serversButton(2)).toHaveAttribute('aria-expanded', 'true');
    // Put away and opened again, the list says the same.
    await user.click(serversButton(2));
    expect(screen.queryByRole('checkbox')).toBeNull();
    await user.click(serversButton(2));
    expect(await within(composer()).findByLabelText('docs')).toBeChecked();
    await user.click(within(composer()).getByLabelText('docs'));
    expect(serversButton(1)).toBeInTheDocument();
  });

  it('chat::a_chosen_image_shows_its_name_and_can_be_removed', async () => {
    const { user } = await openChat();
    const choose = () => user.upload(within(composer()).getByLabelText(say('fields.attachment')), PNG());
    await choose();
    expect(within(composer()).getByText('pixel.png')).toBeInTheDocument();
    await user.click(within(composer()).getByRole('button', { name: `${say('actions.remove')} pixel.png` }));
    expect(screen.queryByText('pixel.png')).toBeNull();
    expect(attachButton()).toHaveFocus();
    // The same file can be chosen again.
    await choose();
    await user.click(within(composer()).getByRole('button', { name: `${say('actions.remove')} pixel.png` }));
    await ask(user, 'only words');
    await waitFor(() => expect(model.completions()).toHaveLength(1));
    expect(model.completions()[0]?.body?.messages?.[0]?.content).toBe('only words');
  });

  it('chat::a_tool_call_is_a_line_of_the_conversation_and_so_is_its_failure', async () => {
    const { user } = await openChat();
    stubVisibleServers(['docs']);
    const call = (id: string, args: string) => ({
      id,
      type: 'function' as const,
      function: { name: 'docs-search', arguments: args },
    });
    model.tools = [{ name: 'docs-search', description: 'search the docs', inputSchema: { type: 'object' } }];
    model.replies.push({ tool_calls: [call('call-1', '{"q":"rust"}'), call('call-2', '{"q":')] }, { content: 'found it' });
    await user.click(serversButton());
    await user.click(await within(composer()).findByLabelText('docs'));
    await ask(user, 'look it up');
    await screen.findByText('found it');
    expect(turnsShown()).toEqual([
      `${say('pages.chat.user')} look it up`,
      `${say('pages.chat.tool')} docs-search: result of docs-search`,
      `${say('pages.chat.tool')} docs-search: the tool arguments are not valid JSON`,
      `${say('pages.chat.assistant')} found it`,
    ]);
  });

  it('chat::playground_key_in_memory_only', async () => {
    const { user } = await openChat();
    await ask(user, 'hi');
    await waitFor(() => expect(model.completions()).toHaveLength(1));
    const bearer = model.completions()[0]?.authorization ?? '';
    expect(bearer).toMatch(/^Bearer \S+/);
    const secret = bearer.slice('Bearer '.length);
    const stored = [window.localStorage, window.sessionStorage].flatMap((storage) =>
      Object.keys(storage).map((key) => `${key}=${storage.getItem(key) ?? ''}`),
    );
    expect(stored.join('\n')).not.toContain(secret);
    expect(document.cookie).not.toContain(secret);
  });

  it('pages_top::playground_key_is_never_written_to_browser_storage', async () => {
    const { user } = await openChat();
    await ask(user, 'hi');
    await waitFor(() => expect(model.completions()).toHaveLength(1));
    const secret = (model.completions()[0]?.authorization ?? '').slice('Bearer '.length);
    expect(typeof indexedDB === 'undefined' || (await indexedDB.databases()).length === 0).toBe(true);
    expect(JSON.stringify({ ...window.localStorage, ...window.sessionStorage })).not.toContain(secret);
  });

  it('pages_top::chat_never_uses_the_session_cookie_for_inference', async () => {
    const { user } = await openChat();
    await ask(user, 'hi');
    await waitFor(() => expect(model.completions()).toHaveLength(1));
    for (const call of model.seen) {
      expect(call.cookie).toBeUndefined();
      expect(call.authorization).toMatch(/^Bearer /);
    }
  });

  it('chat::an_administrator_in_no_team_chooses_one_and_becomes_a_member_of_it', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    const { user_id, grants } = await whoAmI();
    expect(grants.map(({ scope }) => scope.type)).toEqual(['platform']);
    try {
      renderApp('/chat');
      const user = userEvent.setup();
      expect(await screen.findByRole('heading', { level: 2, name: say('team.choose') })).toBeInTheDocument();
      expect(teamField()).toHaveAccessibleDescription(say('team.joins'));
      expect(screen.queryByRole('form', { name: say('actions.send') })).toBeNull();
      const writes = watchWrites();
      await user.click(await teamListed(name));
      await modelsCome();
      expect(writes.map(({ path, body }) => [path, body])).toEqual([
        [`/admin/v1/teams/${id}/members`, { user_id, role: 'member' }],
        ['/admin/v1/me/playground-keys', { team_id: id }],
      ]);
      expect((await whoAmI()).grants).toContainEqual({ role: 'member', scope: { type: 'team', id } });
      // What was chosen from is gone: the button that opens it again has the focus.
      await changedTo(name);
      const members = await request<{ items: { id: string; user_id: string }[] }>('GET', `/admin/v1/teams/${id}/members?limit=200`);
      const [from, to] = [-1, 1].map((hours) => new Date(Date.now() + hours * 3_600_000).toISOString());
      const logged = await request<{ items: object[] }>('GET', `/admin/v1/audit-logs?from=${from ?? ''}&to=${to ?? ''}&limit=200`);
      expect(logged.data.items).toContainEqual(
        expect.objectContaining({ action: 'membership.add', actor_id: user_id, target_id: members.data.items[0]?.id }),
      );
    } finally {
      cleanup();
      await takeOut(gateway, id, user_id);
    }
  });

  it('chat::a_refused_team_says_why_and_another_can_be_chosen', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    const { user_id } = await whoAmI();
    try {
      renderApp('/chat');
      const user = userEvent.setup();
      await teamListed(name);
      const writes = watchWrites();
      const held = holdBack('POST', '/admin/v1/teams/');
      await pasteSystemTeam(user);
      expect(await screen.findByText(say('shell.loading'))).toBeInTheDocument();
      // One at a time: what is chosen meanwhile is not another team to be put into.
      await user.click(teamField());
      await user.click(await teamListed(name));
      held.go();
      expect(await screen.findByRole('alert')).toHaveTextContent('a system team has no members');
      await waitFor(() => expect(teamField()).toHaveValue('platform-system'));
      expect(writes.map(({ path }) => path)).toEqual([expect.stringMatching(/^\/admin\/v1\/teams\/[^/]+\/members$/)]);
      // Somebody else puts the caller into the other one while the page is open.
      await addTo(id, user_id, 'member');
      await user.click(teamField());
      await user.click(await teamListed(name));
      await modelsCome();
      expect(screen.queryByRole('alert')).toBeNull();
    } finally {
      cleanup();
      await takeOut(gateway, id, user_id);
    }
  });

  it('chat::a_member_joins_a_team_that_is_open_to_them', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    await setJoinable(id, true);
    const own = gateway.member.team_id;
    try {
      await signIn(gateway.member);
      // Which teams are open cannot be read: the conversation is there, without a way to another team.
      const none = holdBack('GET', '/admin/v1/teams?joinable=true', () => new Response('{}', { status: 500 }));
      renderApp('/chat');
      await modelsCome();
      expect(screen.queryByRole('button', { name: /^Team: / })).toBeNull();
      cleanup();
      none.stop();
      renderApp('/chat');
      await modelsCome();
      const user = userEvent.setup();
      // A member may not read the name of its own team.
      await user.click(await teamButton(own));
      expect(teamField()).toHaveFocus();
      expect(teamsListed()).toEqual(expect.arrayContaining([own, name]));
      expect(screen.getByText(say('team.joins'))).toBeInTheDocument();
      const writes = watchWrites();
      await user.click(await teamListed(name));
      await changedTo(name);
      expect(writes.map(({ path }) => path)).toEqual([`/admin/v1/teams/${id}/join`, '/admin/v1/me/playground-keys']);
      expect((await whoAmI()).grants).toContainEqual({ role: 'member', scope: { type: 'team', id } });
      // The name it was chosen by is what it is called from then on, back in the other team and on the next visit.
      await user.click(await teamButton(name));
      await user.click(await teamListed(own));
      await user.click(await teamButton(own));
      expect(teamsListed()).toEqual([own, name]);
      cleanup();
      renderApp('/chat');
      await user.click(await teamButton(own));
      await user.click(await teamListed(name));
      expect(await teamButton(name)).toBeInTheDocument();
    } finally {
      cleanup();
      await takeOut(gateway, id, gateway.member.user_id);
      await setJoinable(id, false);
    }
  });

  it('chat::an_organization_administrator_uses_a_team_without_joining_it', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    await signIn(gateway.org_admin);
    const before = (await whoAmI()).grants;
    const own = await nameOfTeam(gateway.org_admin.team_id);
    renderApp('/chat');
    await modelsCome();
    const user = userEvent.setup();
    const writes = watchWrites();
    await user.click(await teamButton(own));
    expect(screen.queryByText(say('team.joins'))).toBeNull();
    await user.type(teamField(), name);
    await user.click(await teamListed(name));
    await teamButton(name);
    await modelsCome();
    expect(writes.map(({ path, body }) => [path, body])).toEqual([['/admin/v1/me/playground-keys', { team_id: id }]]);
    expect((await whoAmI()).grants).toEqual(before);
  });

  it('chat::another_team_starts_another_conversation', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    const own = await nameOfTeam(gateway.org_admin.team_id);
    await signIn(gateway.org_admin);
    stubVisibleServers(['docs']);
    renderApp('/chat');
    await modelsCome();
    const user = userEvent.setup();
    model.says.push('first answer');
    await ask(user, 'first question');
    await screen.findByText('first answer');
    await user.click(serversButton());
    await user.click(await within(composer()).findByLabelText('docs'));
    await user.type(screen.getByLabelText(say('fields.message')), 'half a mess');

    // Enter in the field is about the team: the message is not sent by it.
    await user.click(await teamButton(own));
    await user.keyboard('{Enter}');
    await user.type(teamField(), 'zzz{Enter}');
    expect(await screen.findByText(say('kit.wholeId'))).toBeInTheDocument();
    expect(model.completions()).toHaveLength(1);
    // Escape puts it away, and the message is as it was.
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(await teamButton(own)).toHaveFocus();
    // So does the team that is in use already.
    await user.click(await teamButton(own));
    await user.click(await teamListed(own));
    await waitFor(() => expect(screen.queryByRole('listbox')).toBeNull());
    expect(await teamButton(own)).toHaveFocus();
    expect(screen.getByLabelText(say('fields.message'))).toHaveValue('half a mess');
    expect(screen.getByText('first answer')).toBeInTheDocument();

    await user.click(await teamButton(own));
    await user.type(teamField(), name);
    await user.click(await teamListed(name));
    await changedTo(name);
    expect(screen.queryByText('first answer')).toBeNull();
    expect(screen.getByLabelText(say('fields.message'))).toHaveValue('');
    expect(serversButton()).toBeInTheDocument();
    model.says.push('second answer');
    await ask(user, 'second question');
    await screen.findByText('second answer');
    const [first, second] = model.completions();
    expect(second?.body?.messages).toEqual([{ role: 'user', content: 'second question' }]);
    expect(second?.authorization).not.toBe(first?.authorization);

    // The next visit goes on with it. The browser keeps which team it is, and no key.
    cleanup();
    renderApp('/chat');
    await teamButton(name);
    const kept = window.localStorage.getItem(`litellm.console.team.${gateway.org_admin.user_id}`);
    expect(JSON.parse(kept ?? 'null')).toEqual([{ id, name }]);
    for (const call of model.completions()) {
      expect(JSON.stringify({ ...window.localStorage })).not.toContain((call.authorization ?? '').slice('Bearer '.length));
    }
  });

  it('chat::a_caller_with_two_teams_changes_between_them', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    const own = gateway.member.team_id;
    await addTo(id, gateway.member.user_id, 'team_admin');
    try {
      await signIn(gateway.member);
      const writes = watchWrites();
      renderApp('/chat');
      await modelsCome();
      const user = userEvent.setup();
      // The gateway lists the team it administers only.
      await user.click(await teamButton(own));
      await waitFor(() => expect(teamsListed()).toEqual([own, name]));
      expect(screen.queryByText(say('team.joins'))).toBeNull();
      await user.click(await teamListed(name));
      await user.click(await teamButton(name));
      await user.click(await teamListed(own));
      await user.click(await teamButton(own));
      await user.click(await teamListed(name));
      await teamButton(name);
      await modelsCome();
      expect(writes.map(({ path, body }) => [path, body])).toEqual(
        [own, id, own, id].map((team_id) => ['/admin/v1/me/playground-keys', { team_id }]),
      );
    } finally {
      cleanup();
      await takeOut(gateway, id, gateway.member.user_id);
    }
    // Out of the team that was used last, the caller is back in its own.
    await signIn(gateway.member);
    const writes = watchWrites();
    renderApp('/chat');
    await modelsCome();
    expect(writes.map(({ body }) => body)).toEqual([{ team_id: own }]);
  });

  it('chat::the_choice_stays_open_until_the_caller_is_in_the_team', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const base = await newTeam(gateway.org_admin.org_id);
    const first = await newTeam(gateway.org_admin.org_id);
    const second = await newTeam(gateway.org_admin.org_id);
    const { user_id } = await whoAmI();
    const teamsOfAdmin = async () => (await whoAmI()).grants.flatMap(({ scope }) => (scope.type === 'team' ? [scope.id] : []));
    await addTo(base.id, user_id, 'member');
    try {
      renderApp('/chat');
      await modelsCome();
      const user = userEvent.setup();
      // A team that refuses the caller says why, although they turned away meanwhile.
      const refused = holdBack('POST', '/admin/v1/teams/');
      await user.click(await teamButton(base.name));
      await pasteSystemTeam(user);
      await screen.findByText(say('shell.loading'));
      await user.keyboard('{Escape}');
      await user.click(screen.getByLabelText(say('fields.message')));
      await user.click(await teamButton(base.name));
      expect(teamField()).toBeInTheDocument();
      refused.go();
      expect(await screen.findByRole('alert')).toHaveTextContent('a system team has no members');
      refused.stop();
      await user.keyboard('{Escape}');
      cleanup();

      // The sections of the playground work for one team: another cannot be chosen in the next one meanwhile.
      renderApp('/playground');
      const held = holdBack('POST', '/admin/v1/teams/');
      const writes = watchWrites();
      await user.click(await teamButton(base.name));
      await user.click(await teamListed(first.name));
      await screen.findByText(say('shell.loading'));
      await user.click(
        screen.getByRole('link', { name: say('pages.playground.endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime') }),
      );
      await user.click(await teamButton(base.name));
      await user.click(await teamListed(second.name));
      held.go();
      await teamButton(first.name);
      expect(writes.map(({ path }) => path).filter((path) => path.endsWith('/members'))).toEqual([`/admin/v1/teams/${first.id}/members`]);
      expect((await teamsOfAdmin()).sort()).toEqual([base.id, first.id].sort());
    } finally {
      cleanup();
      for (const { id } of [base, first, second]) await takeOut(gateway, id, user_id);
    }
  });

  it('chat::a_key_that_was_replaced_meanwhile_is_made_anew', async () => {
    const gateway = connectGateway();
    await signIn(gateway.org_admin);
    const { team_id } = gateway.org_admin;
    const own = await nameOfTeam(team_id);
    // Another window gets a key for the same team before this one was used: the gateway revokes this one.
    const live = runtime.fetch;
    const answers: number[] = [];
    runtime.fetch = async (input, init) => {
      // The data plane has the origin of the console, which is the gateway.
      const url = new URL(String(input), gateway.base_url);
      if (url.pathname !== '/v1/models') return live(url, init);
      if (answers.length === 0) await issuePlaygroundKey(team_id);
      const answer = await live(url, init);
      answers.push(answer.status);
      return answer;
    };
    renderApp('/chat');
    expect(await teamButton(own)).toBeInTheDocument();
    expect(composer()).toBeInTheDocument();
    expect(answers).toEqual([401, 200]);
    expect(screen.getByTestId('location')).toHaveTextContent(/^\/chat$/);
  });

  it('chat::the_assistant_and_the_conversation_of_one_team_both_go_on', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.admin);
    const { id, name } = await newTeam(gateway.org_admin.org_id);
    const { user_id } = await whoAmI();
    // The model in the place of the data plane takes the newest key only, as the gateway does.
    const live = runtime.fetch;
    let newest = '';
    let refused = 0;
    runtime.fetch = async (input, init) => {
      if (String(input).startsWith(model.url) && new Headers(init?.headers).get('authorization') !== `Bearer ${newest}`) {
        refused += 1;
        return new Response('{}', { status: 401 });
      }
      const answer = await live(input, init);
      if (new URL(String(input)).pathname === '/admin/v1/me/playground-keys') {
        newest = ((await answer.clone().json()) as { secret: string }).secret;
      }
      return answer;
    };
    try {
      renderApp('/chat');
      const user = userEvent.setup();
      await teamListed(name);
      await user.keyboard('{Control>}j{/Control}');
      const assistant = within(await screen.findByRole('complementary', { name: say('aria.title') }));
      expect(assistant.getByText(say('aria.noTeam'))).toBeInTheDocument();
      await user.click(await teamListed(name));
      await modelsCome();
      await waitFor(() => expect(assistant.getByLabelText(say('aria.model'))).toHaveValue('model-a'));
      const chat = async (answer: string) => {
        model.says.push(answer);
        await user.type(within(composer()).getByLabelText(say('fields.message')), 'a question');
        await user.click(within(composer()).getByRole('button', { name: say('actions.send') }));
        await screen.findByText(answer);
      };
      const assist = async (content: string) => {
        model.replies.push({ content });
        await user.type(assistant.getByLabelText(say('aria.input')), 'a request');
        await user.click(assistant.getByRole('button', { name: say('aria.send') }));
        await assistant.findByText(content);
      };
      await chat('chat one');
      await assist('assistant one');
      await chat('chat two');
      await assist('assistant two');
      expect(refused).toBeGreaterThan(2);
      expect(screen.getByText('chat one')).toBeInTheDocument();
      expect(assistant.queryByText(say('aria.unreachable'))).toBeNull();
      expect(screen.getByTestId('location')).toHaveTextContent(/^\/chat$/);
    } finally {
      cleanup();
      await takeOut(gateway, id, user_id);
    }
  });

  it('chat::a_caller_no_team_is_open_to_is_told_whom_to_ask', async () => {
    const gateway = connectGateway();
    await signIn(gateway.bare);
    const { user_id } = await whoAmI();
    renderApp('/chat');
    const notice = (await screen.findByText(say('team.none'))).closest<HTMLElement>('.notice');
    expect(notice).toHaveAttribute('data-level', 'neutral');
    expect(notice).toHaveTextContent(say('team.ask'));
    expect(notice).toHaveTextContent(user_id ?? 'no user');
    expect(screen.queryByRole('combobox', { name: say('fields.team_id') })).toBeNull();
    expect(screen.queryByRole('form', { name: say('actions.send') })).toBeNull();
  });

  it('chat::denied', async () => {
    connectGateway();
    renderApp('/chat');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('chat::axe_has_no_serious_or_critical_violations', async () => {
    await openChat();
    const result = await axe.run(document.body, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('chat-models::models_with_price_and_context', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.member);
    renderApp('/chat/models');
    await screen.findByText('model-a');
    screen.getByText('model-b');
    expect(screen.queryByText(/price|context window/)).toBeNull();
  });

  it('chat-models::allowed', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.member);
    renderApp('/chat/models');
    await sectionOf('chat-models', 'models_with_price_and_context');
  });

  it('chat-models::denied', async () => {
    connectGateway();
    renderApp('/chat/models');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('chat-models::axe_has_no_serious_or_critical_violations', async () => {
    const gateway = connectGateway();
    wireModel(model, gateway);
    await signIn(gateway.member);
    const { container } = renderApp('/chat/models');
    await screen.findByText('model-a');
    const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('moyai::not_applicable_notice', async () => {
    const gateway = connectGateway();
    await signIn(gateway.member);
    const asked: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      asked.push(new URL(String(input)).pathname);
      return live(input, init);
    };
    renderApp(entryOf('moyai').path);
    const section = await sectionOf('moyai', 'not_applicable_notice');
    await within(section).findByText(say('pages.moyai.notice'));
    // A fixed notice: only the shell's own reads (the public config and the caller) go out.
    expect(asked.filter((path) => path !== '/ui/v1/config' && path !== '/admin/v1/me')).toEqual([]);
  });

  it('moyai::allowed', async () => {
    await openAs('member', 'moyai');
    await screen.findByRole('heading', { level: 1, name: say('nav.moyai') });
  });

  it('moyai::denied', async () => {
    connectGateway();
    renderApp('/moyai');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('moyai::axe_has_no_serious_or_critical_violations', async () => {
    const { view } = await openAs('member', 'moyai');
    await sectionOf('moyai', 'not_applicable_notice');
    const result = await axe.run(view.container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('change-password::allowed', async () => {
    await openAs('member', 'change-password');
    await sectionOf('change-password', 'change_password');
  });

  it('change-password::denied', async () => {
    connectGateway();
    renderApp('/change-password');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('change-password::axe_has_no_serious_or_critical_violations', async () => {
    const { view } = await openAs('member', 'change-password');
    await sectionOf('change-password', 'change_password');
    const result = await axe.run(view.container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('change-password::wrong_current_password_is_refused_by_the_server', async () => {
    const { gateway } = await openAs('member', 'change-password');
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText(say('fields.current_password')), 'not-my-password');
    await user.type(screen.getByLabelText(say('fields.new_password')), 'a-new-password-for-the-test-1');
    await user.type(screen.getByLabelText(say('fields.confirm_password')), 'a-new-password-for-the-test-1');
    await user.click(screen.getByRole('button', { name: say('actions.change_password') }));
    await screen.findByRole('alert');
    expect(screen.queryByText(say('pages.change-password.changed'))).toBeNull();
    // The old password still signs in.
    await request('POST', '/auth/v1/logout');
    await signIn(gateway.member);
  });

  it('change-password::two_different_new_passwords_send_nothing', async () => {
    await openAs('member', 'change-password');
    const posts: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      if (init?.method === 'POST') posts.push(String(input));
      return live(input, init);
    };
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText(say('fields.current_password')), 'x');
    await user.type(screen.getByLabelText(say('fields.new_password')), 'one-password');
    await user.type(screen.getByLabelText(say('fields.confirm_password')), 'another-password');
    await user.click(screen.getByRole('button', { name: say('actions.change_password') }));
    await screen.findByText(say('pages.change-password.mismatch'));
    expect(posts.filter((url) => url.endsWith('/me/password'))).toEqual([]);
  });

  it('change-password::change_password', async () => {
    // The last case of this file: the password is changed through the page and changed back, so
    // nothing signs in with a different one afterwards.
    const { gateway } = await openAs('org_admin', 'change-password');
    const next = 'a-different-console-test-password-2';
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText(say('fields.current_password')), gateway.org_admin.password);
    await user.type(screen.getByLabelText(say('fields.new_password')), next);
    await user.type(screen.getByLabelText(say('fields.confirm_password')), next);
    await user.click(screen.getByRole('button', { name: say('actions.change_password') }));
    await screen.findByText(say('pages.change-password.changed'));
    await signIn({ email: gateway.org_admin.email, password: next });
    await request('POST', '/admin/v1/me/password', {
      body: { current_password: next, new_password: gateway.org_admin.password },
    });
  });
});

/** Records where the page would send the browser instead of leaving the test document. */
function recordLeaving(): string[] {
  const went: string[] = [];
  browser.go = (url) => went.push(url);
  return went;
}

/** Every value this origin keeps in browser storage, to look for a code or a token in. */
function storedValues(): string[] {
  const values: string[] = [];
  for (const store of [window.sessionStorage, window.localStorage]) {
    for (let at = 0; at < store.length; at++) values.push(store.getItem(store.key(at) ?? '') ?? '');
  }
  return values;
}

const CALLBACK = entryOf('mcp').path;

async function openCallback(query: string) {
  const gateway = connectGateway();
  renderApp(`${CALLBACK}?${query}`);
  await screen.findByRole('heading', { level: 1, name: say('nav.mcp') });
  return gateway;
}

describe('mcp oauth callback', () => {
  it('mcp::allowed', async () => {
    await openCallback('');
    for (const fn of entryOf('mcp').functions) await sectionOf('mcp', fn);
    expect(screen.queryByText(say('shell.forbidden'))).toBeNull();
  });

  // The page opens without a session: a code must never ride a sign-in redirect. Without a started
  // authorization it refuses and forwards nothing.
  it('mcp::denied', async () => {
    const went = recordLeaving();
    await openCallback('code=code-anon&state=state-anon');
    expect(screen.getByTestId('location')).not.toHaveTextContent(/^\/login/);
    const relay = await sectionOf('mcp', 'state_checked_relay_to_gateway_callback');
    await within(relay).findByText(say('pages.mcp.refused_no_pending'));
    expect(went).toEqual([]);
  });

  it('mcp::axe_has_no_serious_or_critical_violations', async () => {
    rememberPending('state-axe', '/mcp-servers');
    recordLeaving();
    connectGateway();
    const { container } = renderApp(`${CALLBACK}?error=access_denied&state=state-axe`);
    await screen.findByText(say('pages.mcp.provider_error'));
    const result = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  // Success: the state equals the stored one, the code goes to the gateway's callback and nowhere
  // else, and neither the address, the page nor storage keeps it.
  it('mcp::state_checked_relay_to_gateway_callback', async () => {
    rememberPending('state-ok', '/mcp-servers');
    const went = recordLeaving();
    const gateway = await openCallback('code=code-secret-1&state=state-ok&iss=https%3A%2F%2Fidp.example');
    const relay = await sectionOf('mcp', 'state_checked_relay_to_gateway_callback');
    await within(relay).findByText(say('pages.mcp.forwarded'));
    expect(went).toEqual([`${gateway.base_url}/callback?code=code-secret-1&state=state-ok&iss=https%3A%2F%2Fidp.example`]);
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(new RegExp(`^${CALLBACK}$`)));
    expect(document.body.textContent).not.toContain('code-secret-1');
    expect(storedValues().join('|')).not.toContain('code-secret-1');
    expect(storedValues().join('|')).not.toContain('state-ok');
  });

  it('pages_top::mcp_callback_without_a_state_forwards_no_code', async () => {
    rememberPending('state-ok', '/mcp-servers');
    const went = recordLeaving();
    await openCallback('code=code-secret-2');
    const relay = await sectionOf('mcp', 'state_checked_relay_to_gateway_callback');
    await within(relay).findByText(say('pages.mcp.refused_missing_state'));
    expect(went).toEqual([]);
    // The stored state is used up: it is gone whatever the outcome.
    expect(storedValues()).toEqual([]);
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(new RegExp(`^${CALLBACK}$`)));
  });

  it('pages_top::mcp_callback_with_another_state_forwards_no_code', async () => {
    rememberPending('state-ok', '/mcp-servers');
    const went = recordLeaving();
    await openCallback('code=code-secret-3&state=state-forged');
    const relay = await sectionOf('mcp', 'state_checked_relay_to_gateway_callback');
    await within(relay).findByText(say('pages.mcp.refused_state_mismatch'));
    expect(went).toEqual([]);
    expect(storedValues()).toEqual([]);
    cleanup();
    // The right state afterwards is refused as well: a stored state is checked once.
    await openCallback('code=code-secret-3&state=state-ok');
    await within(await sectionOf('mcp', 'state_checked_relay_to_gateway_callback')).findByText(
      say('pages.mcp.refused_no_pending'),
    );
    expect(went).toEqual([]);
  });

  // The provider's own refusal is shown as text and nothing is forwarded.
  it('mcp::provider_error_shown', async () => {
    rememberPending('state-ok', '/mcp-servers');
    const went = recordLeaving();
    await openCallback('error=access_denied&error_description=%3Cb%3Eno%20consent%3C%2Fb%3E&state=state-ok');
    const shown = await sectionOf('mcp', 'provider_error_shown');
    const alert = await within(shown).findByRole('alert');
    expect(alert).toHaveTextContent('access_denied');
    expect(alert).toHaveTextContent('<b>no consent</b>');
    expect(alert.querySelector('b')).toBeNull();
    expect(within(await sectionOf('mcp', 'state_checked_relay_to_gateway_callback')).getByText(say('pages.mcp.nothing_forwarded'))).toBeInTheDocument();
    expect(went).toEqual([]);
    expect(storedValues()).toEqual([]);
  });

  // Neither a `return_to` in the redirect nor a stored one off this console is followed: the code
  // goes only to the gateway's callback, and the way back is a path of this console.
  it('mcp::same_origin_return_only', async () => {
    for (const hostile of ['https://evil.example/x', '//evil.example/x', '/\\evil.example']) {
      rememberPending('state-ok', hostile);
      const went = recordLeaving();
      const gateway = await openCallback('code=code-4&state=state-ok&return_to=https%3A%2F%2Fevil.example%2Fy');
      await screen.findByText(say('pages.mcp.forwarded'));
      expect(went).toEqual([`${gateway.base_url}/callback?code=code-4&state=state-ok`]);
      const back = within(await sectionOf('mcp', 'same_origin_return_only')).getByRole('link', { name: say('pages.mcp.back') });
      expect(back).toHaveAttribute('href', '/mcp-servers');
      cleanup();
    }
    rememberPending('state-ok', '/teams?tab=members');
    recordLeaving();
    await openCallback('code=code-5&state=state-ok');
    const back = within(await sectionOf('mcp', 'same_origin_return_only')).getByRole('link', { name: say('pages.mcp.back') });
    expect(back).toHaveAttribute('href', '/teams?tab=members');
  });

  // The console starts a draft's authorization: it keeps the state of the URL the gateway issued,
  // and the callback forwards the code that comes back with that state. A URL it will not follow
  // (not https, or without a state) starts nothing.
  it('pages_top::draft_authorization_keeps_the_gateway_state_that_the_callback_then_checks', async () => {
    const replies = [
      'http://idp.example/authorize?state=plain-http',
      'https://idp.example/authorize?client_id=c',
      'https://idp.example/authorize?client_id=c&state=state-from-gateway&redirect_uri=x',
    ];
    const asked: unknown[] = [];
    await openAs('admin', 'mcp-servers');
    cleanup();
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const path = new URL(String(input)).pathname;
      if (path === '/admin/v1/mcp-server-drafts/draft-1/oauth/authorize' && init?.method === 'POST') {
        asked.push(JSON.parse(String(init.body)) as unknown);
        return new Response(JSON.stringify({ authorization_url: replies[asked.length - 1] }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return live(input, init);
    };
    const went = recordLeaving();
    renderApp(entryOf('mcp-servers').path);
    const group = await screen.findByRole('group', { name: say('widgets.mcp_draft_oauth') });
    const user = userEvent.setup();
    await user.type(within(group).getByLabelText(say('fields.draft_id')), 'draft-1');
    await user.type(within(group).getByLabelText(say('fields.scopes')), 'read, write');
    const authorize = within(group).getByRole('button', { name: say('actions.authorize') });
    const kept = storedValues();
    // Not https, then no state: refused, nothing kept, the browser stays.
    for (let refusal = 1; refusal <= 2; refusal++) {
      await user.click(authorize);
      await waitFor(() => expect(asked).toHaveLength(refusal));
      await within(group).findByText(say('widgets.mcp_draft_oauth_unusable_url'));
      expect(storedValues()).toEqual(kept);
      expect(went).toEqual([]);
    }
    await user.click(authorize);
    await waitFor(() => expect(went).toEqual([replies[2]]));
    expect(asked[2]).toEqual({ return_to: '/mcp-servers', scopes: ['read', 'write'] });
    cleanup();
    // The provider comes back with the state the widget kept: the code is forwarded.
    const gateway = await openCallback('code=code-6&state=state-from-gateway');
    await screen.findByText(say('pages.mcp.forwarded'));
    expect(went[1]).toBe(`${gateway.base_url}/callback?code=code-6&state=state-from-gateway`);
    expect(storedValues()).toEqual(kept);
  });
});
