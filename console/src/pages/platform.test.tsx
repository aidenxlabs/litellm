import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { request, runtime } from '../api/request';
import { clearBrowserCookies, connectGateway, seed } from '../test/gateway';
import { FakeModel, wireModel } from '../test/fakeModel';
import { openAllPages, renderApp, signIn, strictI18n } from '../test/harness';
import {
  SOME_ID,
  chooseFor,
  definePageCases,
  entryOf,
  newTeam,
  openAs,
  say,
  sectionOf,
  settled,
  teamButton,
  teamListed,
} from '../test/pages';
import { panelsOf } from './kit/types';
import { specs } from './registry';

let model: FakeModel;

beforeEach(async () => {
  await strictI18n();
  model = new FakeModel();
  await model.start();
});

afterEach(async () => {
  cleanup();
  vi.unstubAllGlobals();
  clearBrowserCookies();
  await model.stop();
});

const SPEC_PAGES = ['agents', 'memory', 'skills', 'workflows', 'search-tools', 'model-hub-table', 'ui-theme'] as const;

/** `stub` answers some management routes in their own shape before the page reads them. */
async function openPlayground(
  stub?: (path: string) => Response | undefined,
  who: 'member' | 'org_admin' = 'member',
) {
  const gateway = connectGateway();
  wireModel(model, gateway);
  if (stub !== undefined) {
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => stub(new URL(String(input)).pathname) ?? live(input, init);
  }
  // The playground mints a key for a team of the caller: these two are in one, the administrator is in none.
  await signIn(gateway[who]);
  renderApp('/playground');
  await screen.findByRole('heading', { level: 1, name: say('nav.playground') });
  return userEvent.setup();
}

describe('platform', () => {
  for (const id of SPEC_PAGES) describe(id, () => definePageCases(id));

  it('pages_platform::the_spend_of_an_agent_asks_for_the_agent', async () => {
    await openAs('admin', 'agents');
    const section = await sectionOf('agents', 'agent_spend');
    expect(within(section).getByRole('combobox', { name: say('objects.agent') })).toHaveValue('');
  });

  it('pages_platform::an_agent_is_published_and_withdrawn_at_the_version_that_is_there', async () => {
    let agent = '';
    await openAs('admin', 'agents', async () => {
      const name = `published-${crypto.randomUUID()}`;
      const card = { name, description: 'answers', url: 'https://agent.example.com', version: '1.0.0', skills: [], capabilities: {} };
      const body = { name, card, backend_kind: 'a2a', backend_url: card.url, price: { cost_per_query: '0' } };
      agent = (await request<{ id: string }>('POST', '/admin/v1/agents', { body, idempotencyKey: crypto.randomUUID() })).data.id;
    });
    const section = await sectionOf('agents', 'make_public');
    fireEvent.change(within(section).getByLabelText(say('objects.agent')), { target: { value: agent } });
    // The gateway takes no document with it, so none is asked for.
    expect(within(section).queryByLabelText(say('fields.body'))).toBeNull();
    for (const visibility of ['public', 'private']) {
      await userEvent.selectOptions(within(section).getByLabelText(say('fields.visibility')), visibility);
      await userEvent.click(within(section).getByRole('button', { name: say('actions.set_visibility') }));
      await waitFor(async () =>
        expect((await request<{ visibility: string }>('GET', `/admin/v1/agents/${agent}`)).data.visibility).toBe(visibility),
      );
      expect(within(section).queryByRole('alert')).toBeNull();
    }
    const stop = await sectionOf('agents', 'kill_switch');
    expect(within(stop).queryByLabelText(say('fields.body'))).toBeNull();
  });

  it('pages_platform::who_may_change_a_search_tool_may_test_it', async () => {
    await openAs('admin', 'search-tools');
    const section = await sectionOf('search-tools', 'connection_test');
    expect(await within(section).findByRole('button', { name: say('actions.test') })).toBeEnabled();
  });

  it('pages_platform::playground_uses_a_short_lived_key_and_never_the_session_cookie', async () => {
    const user = await openPlayground();
    const group = await screen.findByRole('group', { name: say('pages.playground.left') });
    await waitFor(() => expect(within(group).getByLabelText(say('fields.model'))).toHaveValue('model-a'));
    model.says.push('pong');
    await user.type(within(group).getByLabelText(say('fields.message')), 'ping');
    await user.click(within(group).getByRole('button', { name: say('actions.send') }));
    await within(group).findByText(/pong/);
    for (const call of model.seen) {
      expect(call.cookie).toBeUndefined();
      expect(call.authorization).toMatch(/^Bearer \S+/);
    }
  });

  for (const fn of entryOf('playground').functions) {
    it(`playground::${fn}`, async () => {
      await openPlayground();
      await sectionOf('playground', fn);
    });
  }

  it('playground::allowed', async () => {
    await openPlayground();
    for (const fn of entryOf('playground').functions) await sectionOf('playground', fn);
  });

  it('playground::denied', async () => {
    connectGateway();
    renderApp('/playground');
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
  });

  it('playground::axe_has_no_serious_or_critical_violations', async () => {
    await openPlayground();
    const { default: axe } = await import('axe-core');
    await sectionOf('playground', entryOf('playground').functions[0] ?? '');
    const result = await axe.run(document.body, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  for (const flagged of [
    { id: 'telemetry', fn: 'not_applicable_notice' },
  ]) {
    it(`${flagged.id}::${flagged.fn}`, async () => {
      const gateway = connectGateway();
      await signIn(gateway.admin);
      const asked: string[] = [];
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        asked.push(new URL(String(input)).pathname);
        return live(input, init);
      };
      renderApp(entryOf(flagged.id).path);
      const section = await sectionOf(flagged.id, flagged.fn);
      await within(section).findByText(say(`pages.${flagged.id}.notice`));
      // A fixed notice: only the shell's own reads (the public config and the caller) go out.
      expect(asked.filter((path) => path !== '/ui/v1/config' && path !== '/admin/v1/me')).toEqual([]);
    });

    it(`${flagged.id}::allowed`, async () => {
      await openAs('admin', flagged.id);
      await screen.findByRole('heading', { level: 1, name: say(`nav.${flagged.id}`) });
    });

    it(`${flagged.id}::denied`, async () => {
      connectGateway();
      renderApp(entryOf(flagged.id).path);
      await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
    });
  }

  it('telemetry::axe_has_no_serious_or_critical_violations', async () => {
    const { view } = await openAs('admin', 'telemetry');
    await sectionOf('telemetry', 'not_applicable_notice');
    const { default: axe } = await import('axe-core');
    const result = await axe.run(view.container, { rules: { 'color-contrast': { enabled: false } } });
    expect(result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
  });

  it('pages_platform::playground_decisions_and_compliance_reach_the_data_plane_with_the_playground_key', async () => {
    const user = await openPlayground();
    const section = await sectionOf('playground', 'chat_compare_agent_builder_compliance_systemone');
    const select = await within(section).findByLabelText(say('fields.endpoint'));
    expect([...(select as HTMLSelectElement).options].map((option) => option.value)).toEqual([
      '/v1/decisions',
      '/v1/systemone',
      '/compliance/eu-ai-act',
      '/compliance/gdpr',
    ]);
    await user.selectOptions(select, '/compliance/gdpr');
    const field = within(section).getByLabelText(say('fields.body'));
    // A body that is no JSON is not sent; once it is put right, nothing is said of it any more.
    await user.clear(field);
    await user.type(field, '{{"request_id" "req-1"}{Enter}');
    fireEvent.submit(field);
    expect(within(section).getByRole('alert')).toHaveTextContent('Line 1, column 15: a colon is missing after "request_id".');
    expect(model.seen.filter((entry) => entry.url === '/compliance/gdpr')).toEqual([]);
    await user.clear(field);
    await user.type(field, '{{"request_id": "req-1"}');
    expect(within(section).queryByRole('alert')).toBeNull();
    model.says.push('gdpr report');
    const runner = select.closest('form');
    if (runner === null) throw new Error('the endpoint select is outside its form');
    await user.click(within(runner).getByRole('button', { name: say('actions.send') }));
    expect(await within(runner).findByText(/gdpr report/)).toHaveAttribute('data-kind', 'text');
    const sent = model.seen.filter((entry) => entry.url === '/compliance/gdpr');
    expect(sent.map((entry) => [entry.method, entry.body])).toEqual([['POST', { request_id: 'req-1' }]]);
    for (const entry of sent) {
      expect(entry.authorization).toMatch(/^Bearer \S+/);
      expect(entry.cookie).toBeUndefined();
    }
  });

  it('pages_platform::playground_agent_builder_saves_a_definition_the_gateway_judges_and_chats_with_it', async () => {
    const user = await openPlayground(undefined, 'org_admin');
    const own = await request<{ name: string }>('GET', `/admin/v1/teams/${seed().org_admin.team_id}`);
    const { id: owner_team_id, name: team } = await newTeam(seed().org_admin.org_id);
    // Every save is recorded with the gateway's status; once `stored` is set, the save is answered
    // with it instead (the stand-in data plane serves no model group the gateway could pin).
    const saves: { body: Record<string, unknown>; status: number }[] = [];
    let stored: object | undefined;
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      if (new URL(String(input)).pathname !== '/admin/v1/agents' || init?.method !== 'POST') return live(input, init);
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      const resp =
        stored === undefined
          ? await live(input, init)
          : new Response(JSON.stringify(stored), { status: 201, headers: { 'content-type': 'application/json' } });
      saves.push({ body, status: resp.status });
      return resp;
    };
    const section = await sectionOf('playground', 'chat_compare_agent_builder_compliance_systemone');
    // The agent belongs to the team that is chosen, which need not be the first the caller is in.
    await user.click(await teamButton(own.data.name));
    await user.click(await teamListed(team));
    await teamButton(team);
    const builder = await within(section).findByRole('group', { name: say('pages.playground.agent_builder') });
    await waitFor(() => expect(within(builder).getByLabelText(say('fields.model'))).toHaveValue('model-a'));
    await user.type(within(builder).getByLabelText(say('fields.name')), 'helper');
    await user.type(within(builder).getByLabelText(say('fields.system_prompt')), 'You answer briefly.');
    const saveForm = within(builder).getByRole('form', { name: say('actions.save') });

    // The real gateway pins no group it does not serve to the caller: the save fails closed and the
    // builder shows the gateway's refusal.
    await user.click(within(saveForm).getByRole('button', { name: say('actions.save') }));
    await within(builder).findByText(/^invalid_reference: /);
    expect(saves).toHaveLength(1);
    expect(saves[0]?.status).toBe(422);
    expect(saves[0]?.body).toEqual({
      name: 'helper',
      card: { name: 'helper', description: 'helper' },
      backend_kind: 'model_group',
      definition: {
        model_group: 'model-a',
        system_prompt: 'You answer briefly.',
        mcp_tools: [],
        owner_team_id,
        owner_user_id: seed().org_admin.user_id,
      },
    });
    expect(within(builder).queryByRole('form', { name: say('actions.send') })).not.toBeInTheDocument();

    // Once stored, the builder chats with it as `a2a/<name>` through the data plane, with the
    // playground key and never the session cookie, sending no tools and no system prompt of its own.
    stored = { id: '01JAGENTDEFINITION0000000000', name: 'helper' };
    await user.click(within(saveForm).getByRole('button', { name: say('actions.save') }));
    await within(builder).findByText(/a2a\/helper/);
    model.replies.push({ content: 'agent pong' });
    const chatForm = within(builder).getByRole('form', { name: say('actions.send') });
    await user.type(within(chatForm).getByLabelText(say('fields.message')), 'ping agent');
    await user.click(within(chatForm).getByRole('button', { name: say('actions.send') }));
    await within(builder).findByText('agent pong');
    const sent = model.completions().filter((entry) => entry.body?.model === 'a2a/helper');
    expect(sent).toHaveLength(1);
    expect(sent[0]?.body?.messages).toEqual([{ role: 'user', content: 'ping agent' }]);
    expect(sent[0]?.body?.tools).toBeUndefined();
    expect(sent[0]?.body?.stream).toBe(false);
    expect(sent[0]?.authorization).toMatch(/^Bearer \S+/);
    expect(sent[0]?.cookie).toBeUndefined();
  });

  it('pages_platform::a_field_of_a_model_says_when_there_is_none', async () => {
    model.models = [];
    await openPlayground();
    const builder = await screen.findByRole('group', { name: say('pages.playground.agent_builder') });
    const section = await sectionOf('playground', 'endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime');
    const realtime = await within(section).findByRole('group', { name: say('pages.playground.realtime') });
    for (const place of [builder, realtime]) {
      expect(within(place).getByText(say('pages.chat.no_models'))).toBeInTheDocument();
      expect(within(place).queryByLabelText(say('fields.model'))).toBeNull();
    }
  });

  it('pages_platform::playground_realtime_carries_the_key_as_a_subprotocol_and_never_in_the_url', async () => {
    const opened: { url: string; protocols: string[] }[] = [];
    const Live = globalThis.WebSocket;
    vi.stubGlobal(
      'WebSocket',
      class extends Live {
        constructor(url: string | URL, protocols?: string | string[]) {
          opened.push({ url: String(url), protocols: protocols === undefined ? [] : [protocols].flat() });
          super(url, protocols);
        }
      },
    );
    const user = await openPlayground();
    const section = await sectionOf('playground', 'endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime');
    const group = await within(section).findByRole('group', { name: say('pages.playground.realtime') });
    await waitFor(() => expect(within(group).getByLabelText(say('fields.model'))).toHaveValue('model-a'));
    expect(within(group).getByText(say('pages.playground.realtime_idle'))).toBeInTheDocument();
    await user.click(within(group).getByRole('button', { name: say('actions.connect') }));
    await waitFor(() => expect(opened).toHaveLength(1));
    const [socket] = opened;
    const url = new URL(socket?.url ?? '');
    expect(url.protocol).toBe('ws:');
    expect(url.host).toBe(new URL(model.url).host);
    expect(url.pathname).toBe('/v1/realtime');
    expect([...url.searchParams.keys()]).toEqual(['model']);
    expect(url.searchParams.get('model')).toBe('model-a');
    // The key the model list was read with is the one the subprotocol token carries.
    const bearer = model.seen.find((entry) => entry.url === '/v1/models')?.authorization?.replace(/^Bearer /, '');
    expect(bearer).toMatch(/\S{8,}/);
    expect(socket?.protocols).toEqual(['realtime', `openai-insecure-api-key.${bearer}`]);
    expect(socket?.url).not.toContain(bearer ?? '');
    // The stand-in data plane speaks no WebSocket: the session ends, and nothing can be sent.
    await within(group).findByText(say('pages.playground.realtime_closed'));
    const sendEvent = within(group).getByRole('form', { name: say('pages.playground.realtime_send') });
    expect(within(sendEvent).getByRole('button', { name: say('actions.send') })).toBeDisabled();
    fireEvent.change(within(sendEvent).getByLabelText(say('fields.body')), { target: { value: '{' } });
    fireEvent.submit(sendEvent);
    expect(within(sendEvent).getByRole('alert')).toHaveTextContent('Line 1, column 2: the { on line 1 is never closed.');
    expect(document.body.textContent).not.toContain(bearer ?? '');
  });

  it('pages_platform::each_part_of_what_a_conversation_can_use_has_its_title', async () => {
    // The administrator of the gateway is in no organization: it has no servers, which is no refusal.
    await openAs('admin', 'playground');
    const attach = await sectionOf('playground', 'attach_mcp_vector_guardrail_policy');
    await settled(attach);
    expect(within(attach).getAllByRole('heading', { level: 3 }).map((title) => title.textContent)).toEqual([
      'Test a pipeline of policies',
      'Test a guardrail',
      'MCP servers',
      'Vector stores',
      'Search a vector store',
    ]);
    expect(within(attach).queryAllByRole('alert')).toEqual([]);
    within(attach).getByText(say('connect.none'));
  });

  it('pages_platform::playground_attaches_visible_mcp_servers_and_reads_vector_stores_from_the_live_route', async () => {
    const asked: string[] = [];
    const user = await openPlayground((path) => {
      asked.push(path);
      if (path !== '/admin/v1/me/mcp-servers') return undefined;
      const items = ['docs', 'billing'].map((name) => ({ server_id: `id-${name}`, name, transport: 'http', credential: null, missing_variables: [] }));
      return new Response(JSON.stringify({ items }), { status: 200, headers: { 'content-type': 'application/json' } });
    }, 'org_admin');
    const attach = await sectionOf('playground', 'attach_mcp_vector_guardrail_policy');
    await settled(attach);
    // The vector stores are read from the live management route.
    expect(asked).toContain('/admin/v1/vector-stores');
    within(within(attach).getByRole('region', { name: say('blocks.vector-stores') })).getByRole('table');
    expect(within(attach).queryAllByRole('alert')).toEqual([]);
    await user.click(await within(attach).findByLabelText('docs'));
    // The checked server narrows the tools of both conversations.
    model.tools = [{ name: 'docs-search', description: 'search the docs', inputSchema: { type: 'object' } }];
    model.replies.push({ content: 'answered with tools offered' });
    const chats = await sectionOf('playground', 'chat_compare_agent_builder_compliance_systemone');
    const left = await within(chats).findByRole('group', { name: say('pages.playground.left') });
    await waitFor(() => expect(within(left).getByLabelText(say('fields.model'))).toHaveValue('model-a'));
    await user.type(within(left).getByLabelText(say('fields.message')), 'look it up');
    await user.click(within(left).getByRole('button', { name: say('actions.send') }));
    await within(left).findByText(/answered with tools offered/);
    const listed = model.seen.filter((entry) => entry.url.startsWith('/mcp-rest/tools/list'));
    expect(listed.map((entry) => entry.mcpServers)).toEqual(['docs']);
  });

  it('pages_platform::agent_identity_providers_read_the_served_identity_routes', () => {
    const paths = panelsOf(specs['agents']?.['identity_providers']).map((panel) => (panel.kind === 'report' ? panel.path : panel.kind));
    expect(paths).toEqual(['/admin/v1/agents/identity-providers', '/admin/v1/agents/{id}/identity']);
  });

  it('pages_platform::workflows_runs_are_read_from_the_management_route_not_marked_unavailable', async () => {
    await openAs('admin', 'workflows');
    const section = await sectionOf('workflows', 'runs_list_detail_events_messages');
    await settled(section);
    expect(within(section).queryAllByRole('table').length).toBeGreaterThan(0);
    // The run whose events and messages are read is chosen once, for both.
    expect(within(section).getAllByRole('combobox', { name: say('objects.workflow_run') })).toHaveLength(1);
    const before = within(section).getAllByRole('table').length;
    await chooseFor(section, { 'objects.workflow_run': SOME_ID });
    await settled(section);
    expect(within(section).queryAllByRole('table').length + within(section).queryAllByRole('alert').length).toBe(before + 2);
  });

  it('pages_platform::guardrails_monitor_compliance_check_is_read_from_the_management_route', async () => {
    await openAs('admin', 'guardrails-monitor');
    const section = await sectionOf('guardrails-monitor', 'compliance_checks');
    // One of the regulations the gateway knows, and the id of a request, which it has no list of.
    const regulation = within(section).getByRole('combobox', { name: say('fields.regulation') });
    expect(within(regulation).getAllByRole('option').map((option) => option.textContent)).toEqual([say('kit.chooseOne'), 'EU AI Act', 'GDPR']);
    expect(within(section).getByRole('button', { name: say('actions.load') })).toBeInTheDocument();
  });

  it('pages_platform::telemetry_and_moyai_nav_hidden_unless_flags_are_on', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/home');
    const nav = await openAllPages();
    expect(within(nav).queryAllByRole('link').length).toBeGreaterThan(0);
    expect(within(nav).queryByRole('link', { name: say('nav.telemetry') })).toBeNull();
    expect(within(nav).queryByRole('link', { name: say('nav.moyai') })).toBeNull();
    cleanup();
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const resp = await live(input, init);
      if (String(input).endsWith('/ui/v1/config') && resp.ok) {
        const config = (await resp.json()) as { features: object };
        return new Response(JSON.stringify({ ...config, features: { telemetry: true, moyai: true } }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return resp;
    };
    renderApp('/home');
    const flagged = await openAllPages();
    expect(await within(flagged).findByRole('link', { name: say('nav.telemetry') })).toBeVisible();
    expect(within(flagged).getByRole('link', { name: say('nav.moyai') })).toBeVisible();
  });

  it('pages_platform::ui_theme_upload_rejects_svg_and_oversize_with_the_server_error_shown', async () => {
    await openAs('admin', 'ui-theme');
    const section = await sectionOf('ui-theme', 'theme_color_logo_favicon');
    const user = userEvent.setup({ applyAccept: false });
    const input = await within(section).findByLabelText(say('uploads.logo'));
    // The settings document of the section may itself have failed to read: only an alert that an
    // upload adds counts.
    await settled(section);
    const before = within(section).queryAllByRole('alert').length;
    const svg = new File(['<svg xmlns="http://www.w3.org/2000/svg"></svg>'], 'logo.svg', { type: 'image/svg+xml' });
    await user.upload(input, svg);
    await waitFor(() => expect(within(section).queryAllByRole('alert').length).toBeGreaterThan(before));
    expect(within(section).queryByText(say('kit.uploaded'))).toBeNull();
    const big = new File([new Uint8Array(600 * 1024)], 'big.png', { type: 'image/png' });
    await user.upload(input, big);
    await waitFor(() => expect(within(section).queryAllByRole('alert').length).toBeGreaterThan(before));
    expect(within(section).queryByText(say('kit.uploaded'))).toBeNull();
  });
});
