import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { AuthProvider } from '../../auth/AuthProvider';
import { renderApp, strictI18n } from '../../test/harness';
import { AgentBuilder, agentBody, takeAgent } from './AgentBuilder';
import type { AgentDraft } from './AgentBuilder';
import { ChatPane } from './playgroundState';
import type { Playground as Held } from './playgroundState';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM_A = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const TEAM_B = '01ARZ3NDEKTSV4RRFFQ69G5FA3';

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

const live = runtime.fetch;

let caller: Me;
let modelsByKey: Record<string, string[]>;
let savedBodies: { path: string; body: unknown }[];

function makePlayground(models: string[], onCall = vi.fn()): Held {
  return {
    team: TEAM_A,
    models,
    call: onCall,
    mcpTools: async () => [],
    mcpCall: async () => ({ content: [] }),
    realtime: async () => {
      throw new Error('unused');
    },
  };
}

beforeEach(async () => {
  await strictI18n();
  window.localStorage.clear();
  savedBodies = [];
  modelsByKey = {
    'sk-team-a': ['alpha-model'],
    'sk-team-b': ['beta-model'],
  };
  caller = {
    caller: 'session',
    user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA9',
    grants: [
      { role: 'member', scope: { type: 'team', id: TEAM_A } },
      { role: 'member', scope: { type: 'team', id: TEAM_B } },
    ],
    orgs: [ORG],
    teams: [TEAM_A, TEAM_B],
    navigation: { nav_visibility: [], page_access: [] },
    permissions: ['teams:read', 'agents:write'],
  };
  runtime.fetch = async (input, init) => {
    const url = new URL(String(input), 'http://gateway.test');
    const method = (init?.method ?? 'GET').toUpperCase();
    const auth = new Headers(init?.headers).get('authorization') ?? '';
    const body = typeof init?.body === 'string' && init.body !== '' ? (JSON.parse(init.body) as unknown) : undefined;
    if (method !== 'GET') savedBodies.push({ path: url.pathname, body });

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
    if (url.pathname === `/admin/v1/teams/${TEAM_A}`) return json({ id: TEAM_A, name: 'team-alpha', org_id: ORG });
    if (url.pathname === `/admin/v1/teams/${TEAM_B}`) return json({ id: TEAM_B, name: 'team-beta', org_id: ORG });
    if (url.pathname === '/admin/v1/teams') {
      return json({
        items: url.searchParams.get('joinable') === 'true'
          ? []
          : [
              { id: TEAM_A, name: 'team-alpha' },
              { id: TEAM_B, name: 'team-beta' },
            ],
        next_cursor: null,
      });
    }
    if (url.pathname === '/admin/v1/me/playground-keys' && method === 'POST') {
      const teamId = (body as { team_id?: string } | undefined)?.team_id;
      const secret = teamId === TEAM_B ? 'sk-team-b' : 'sk-team-a';
      return json({ id: 'k1', secret, expires_at: '2099-01-01T00:00:00Z' }, 201);
    }
    if (url.pathname === '/v1/models') {
      const key = auth.replace(/^Bearer\s+/i, '');
      const ids = modelsByKey[key] ?? [];
      return json({ data: ids.map((id) => ({ id })) });
    }
    if (url.pathname === '/admin/v1/me/mcp-servers') {
      return json({
        items: [{ server_id: 'srv-1', name: 'github-mcp', transport: 'http', auth: 'none', credential: null, missing_variables: [] }],
      });
    }
    if (url.pathname === '/admin/v1/agents' && method === 'POST') {
      return json({ id: 'ag-1', name: (body as { name?: string })?.name ?? 'agent' }, 201);
    }
    if (url.pathname === '/v1/audio/speech' && method === 'POST') {
      return new Response(new Uint8Array([0xff, 0xfb, 0x90, 0x64]), {
        status: 200,
        headers: { 'content-type': 'audio/mpeg' },
      });
    }
    return json({ items: [], next_cursor: null });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

describe('playground and model selection state', () => {
  it('syncs ChatPane selected model when models populate from empty or replace a removed model', async () => {
    const user = userEvent.setup();
    const call = vi.fn(
      async (_path: string, _body: unknown) =>
        new Response('data: {"choices":[{"delta":{"content":"hi"}}]}\n\ndata: [DONE]\n\n', {
          status: 200,
          headers: { 'content-type': 'text/event-stream' },
        }),
    );

    const { rerender } = render(<ChatPane pg={makePlayground([], call)} label="Chat" lead />);
    await user.type(screen.getByLabelText('Message'), 'hello');
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();

    rerender(<ChatPane pg={makePlayground(['first-model'], call)} label="Chat" lead />);
    expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled();

    rerender(<ChatPane pg={makePlayground(['second-model'], call)} label="Chat" lead />);
    await user.click(screen.getByRole('button', { name: 'Send' }));

    await waitFor(() => expect(call).toHaveBeenCalledTimes(1));
    expect(call.mock.calls[0]?.[1]).toMatchObject({ model: 'second-model' });
  });

  it('updates AgentBuilder selected model when models populate or replace a removed model', async () => {
    const user = userEvent.setup();
    const wrap = (models: string[]) => (
      <MemoryRouter>
        <AuthProvider>
          <AgentBuilder pg={makePlayground(models)} />
        </AuthProvider>
      </MemoryRouter>
    );
    const { rerender } = render(wrap(['alpha-model']));
    expect(await screen.findByLabelText('Model')).toHaveValue('alpha-model');

    rerender(wrap(['beta-model']));
    await user.type(screen.getByLabelText('Name'), 'helper');
    await user.click(screen.getByRole('button', { name: 'Save changes' }));

    await waitFor(() => expect(savedBodies.some((entry) => entry.path === '/admin/v1/agents')).toBe(true));
    const agentCreate = savedBodies.find((entry) => entry.path === '/admin/v1/agents')?.body as {
      definition?: { model_group?: string };
    };
    expect(agentCreate.definition?.model_group).toBe('beta-model');
  });

  it('exposes MCP server attachment directly on Playground conversations and syncs both panes', async () => {
    const user = userEvent.setup();
    renderApp('/playground');

    const left = await screen.findByRole('group', { name: 'Left conversation' });
    const right = await screen.findByRole('group', { name: 'Right conversation' });

    const mcpButton = within(left).getByRole('button', { name: 'MCP servers' });
    await user.click(mcpButton);
    const checkbox = await within(left).findByRole('checkbox', { name: 'github-mcp' });
    await user.click(checkbox);

    expect(within(left).getByRole('button', { name: 'MCP servers (1)' })).toBeInTheDocument();
    expect(within(right).getByRole('button', { name: 'MCP servers (1)' })).toBeInTheDocument();
  });

  it('summarizes binary audio replies in EndpointRunner and gives section 2 a single primary Send button', async () => {
    const user = userEvent.setup();
    renderApp('/playground?section=endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime');

    const block = await screen.findByRole('region', { name: 'Send a request' });
    const sendButton = within(block).getByRole('button', { name: 'Send' });
    expect(sendButton).toHaveClass('primary');

    await user.selectOptions(within(block).getByLabelText('Endpoint'), '/v1/audio/speech');
    await user.click(sendButton);

    const status = await within(block).findByText(/audio\/mpeg.*4 bytes/);
    expect(status).toBeInTheDocument();
    expect(block.textContent).not.toContain('\ufffd');
  });

  it('handles 403 NO_SERVERS in AgentBuilder without an error alert and trims whitespace agent names', async () => {
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      if (url.pathname === '/admin/v1/me/mcp-servers') {
        return json({ error: { code: 'forbidden', message: 'not in an organization' } }, 403);
      }
      return prev(input, init);
    };

    const user = userEvent.setup();
    render(
      <MemoryRouter>
        <AuthProvider>
          <AgentBuilder pg={makePlayground(['alpha-model'])} />
        </AuthProvider>
      </MemoryRouter>,
    );

    expect(await screen.findByText(/account is in no organization/i)).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();

    const nameInput = screen.getByLabelText('Name');
    const saveButton = screen.getByRole('button', { name: 'Save changes' });
    await user.type(nameInput, '   ');
    expect(saveButton).toBeDisabled();

    await user.clear(nameInput);
    await user.type(nameInput, '  trimmed-agent  ');
    await user.click(saveButton);

    await waitFor(() => expect(savedBodies.some((entry) => entry.path === '/admin/v1/agents')).toBe(true));
    const created = savedBodies.find((entry) => entry.path === '/admin/v1/agents')?.body as {
      name?: string;
      card?: { name?: string; description?: string };
    };
    expect(created.name).toBe('trimmed-agent');
    expect(created.card).toEqual({ name: 'trimmed-agent', description: 'trimmed-agent' });
  });

  it('scopes MCP servers to the active team in Chat and AgentBuilder and clears attachments when switching teams', async () => {
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input), 'http://gateway.test');
      if (url.pathname === '/admin/v1/me/mcp-servers') {
        const teamId = url.searchParams.get('team_id');
        if (teamId === TEAM_A) {
          return json({
            items: [{ server_id: 'srv-a', name: 'alpha-mcp', transport: 'http', auth: 'none', credential: null, missing_variables: [] }],
          });
        }
        if (teamId === TEAM_B) {
          return json({
            items: [{ server_id: 'srv-b', name: 'beta-mcp', transport: 'http', auth: 'none', credential: null, missing_variables: [] }],
          });
        }
        return json({
          items: [
            { server_id: 'srv-a', name: 'alpha-mcp', transport: 'http', auth: 'none', credential: null, missing_variables: [] },
            { server_id: 'srv-b', name: 'beta-mcp', transport: 'http', auth: 'none', credential: null, missing_variables: [] },
          ],
        });
      }
      return prev(input, init);
    };

    const user = userEvent.setup();
    renderApp('/chat');

    const mcpButton = await screen.findByRole('button', { name: 'MCP servers' });
    await user.click(mcpButton);

    const alphaCheckbox = await screen.findByRole('checkbox', { name: 'alpha-mcp' });
    expect(screen.queryByRole('checkbox', { name: 'beta-mcp' })).toBeNull();
    await user.click(alphaCheckbox);
    expect(screen.getByRole('button', { name: 'MCP servers (1)' })).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Team:\s*team-alpha/i }));
    await user.click(await screen.findByRole('option', { name: /team-beta/i }));

    const nextMcpButton = await screen.findByRole('button', { name: 'MCP servers' });
    await user.click(nextMcpButton);
    expect(await screen.findByRole('checkbox', { name: 'beta-mcp' })).toBeInTheDocument();
    expect(screen.queryByRole('checkbox', { name: 'alpha-mcp' })).toBeNull();
  });
});

const USER = '01ARZ3NDEKTSV4RRFFQ69G5FA9';
const OWNER = { team: TEAM_A, user: USER };
const HELPER = {
  name: 'helper',
  card: { name: 'helper', description: 'helper' },
  backend_kind: 'model_group',
  definition: { model_group: 'alpha-model', mcp_tools: [], owner_team_id: TEAM_A, owner_user_id: USER },
};

describe('the request of an agent', () => {
  const OFFERED = { groups: ['alpha-model', 'beta-model'], servers: ['srv-1', 'srv-2'] };
  const BLANK: AgentDraft = { name: '', group: '', prompt: '', servers: [] };

  it('comes out of the form as it went in', () => {
    const doc = {
      ...HELPER,
      definition: {
        ...HELPER.definition,
        model_group: 'beta-model',
        system_prompt: ' Be brief.\n',
        mcp_tools: [
          { server_id: 'srv-2', auto_execute: true },
          { server_id: 'srv-1', auto_execute: true },
        ],
      },
    };
    const taken = takeAgent(doc, OWNER, OFFERED);
    expect(taken).toEqual({ draft: { name: 'helper', group: 'beta-model', prompt: ' Be brief.\n', servers: ['srv-2', 'srv-1'] }, kept: {} });
    expect(agentBody((taken as { draft: AgentDraft }).draft, OWNER)).toEqual(doc);
  });

  it('has what is filled in, and says nothing of what is not', () => {
    expect(agentBody(BLANK, { team: TEAM_A, user: undefined })).toEqual({
      backend_kind: 'model_group',
      definition: { mcp_tools: [], owner_team_id: TEAM_A },
    });
    expect(agentBody({ ...BLANK, name: ' helper ', group: 'alpha-model', prompt: ' ' }, OWNER)).toEqual(HELPER);
  });

  it('has what is settled again when that was left out', () => {
    for (const doc of [{ name: 'helper' }, { name: 'helper', card: null, definition: null }, { name: 'helper', card: {}, definition: { mcp_tools: null } }]) {
      const taken = takeAgent(doc, OWNER, OFFERED);
      expect(taken).toMatchObject({ draft: { ...BLANK, name: 'helper' } });
      expect(agentBody((taken as { draft: AgentDraft }).draft, OWNER)).toEqual(agentBody({ ...BLANK, name: 'helper' }, OWNER));
    }
  });

  it('keeps what no control of the form would send again', () => {
    const doc = {
      ...HELPER,
      kill_switch: 'sk-kill',
      card: { ...HELPER.card, icon: 'robot' },
      definition: { ...HELPER.definition, system_prompt: ' ', x: 1 },
    };
    expect(takeAgent(doc, OWNER, OFFERED)).toEqual({
      draft: { ...BLANK, name: 'helper', group: 'alpha-model' },
      kept: { kill_switch: 'sk-kill', card: { icon: 'robot' }, definition: { system_prompt: ' ', x: 1 } },
    });
    expect(takeAgent({ name: ' ', card: { name: '', description: '' } }, OWNER, OFFERED)).toEqual({
      draft: BLANK,
      kept: { name: ' ', card: { name: '', description: '' } },
    });
  });

  const tools = (...mcp_tools: unknown[]) => ({ definition: { mcp_tools } });
  it.each<[doc: Record<string, unknown>, path: string, expected: string]>([
    [{ name: 5 }, 'name', 'text'],
    [{ name: 'helper ' }, 'name', 'trimmed'],
    [{ ...HELPER, name: 'other' }, 'card.name', 'fixed'],
    [{ name: 'helper', card: { description: 'Helps.' } }, 'card.description', 'fixed'],
    [{ card: { name: 'helper' } }, 'card.name', 'fixed'],
    [{ card: 'helper' }, 'card', 'object'],
    [{ backend_kind: 'http' }, 'backend_kind', 'fixed'],
    [{ definition: [] }, 'definition', 'object'],
    [{ definition: { owner_team_id: TEAM_B } }, 'definition.owner_team_id', 'fixed'],
    [{ definition: { owner_user_id: ORG } }, 'definition.owner_user_id', 'fixed'],
    [{ definition: { system_prompt: 5 } }, 'definition.system_prompt', 'text'],
    [{ definition: { model_group: 'gamma-model' } }, 'definition.model_group', 'offered'],
    [{ definition: { model_group_id: ORG } }, 'definition.model_group_id', 'absent'],
    [{ definition: { ...HELPER.definition, model_group_id: ORG } }, 'definition.model_group_id', 'absent'],
    [{ definition: { mcp_tools: {} } }, 'definition.mcp_tools', 'array'],
    [tools('srv-1'), 'definition.mcp_tools.0', 'object'],
    [tools({ server_id: 'srv-1', auto_execute: true }, { server_id: 'srv-3', auto_execute: true }), 'definition.mcp_tools.1.server_id', 'offered'],
    [tools({ server_id: 'srv-1', auto_execute: false }), 'definition.mcp_tools.0.auto_execute', 'fixed'],
    // Left out it is false.
    [tools({ server_id: 'srv-1' }), 'definition.mcp_tools.0.auto_execute', 'fixed'],
    [tools({ server_id: 'srv-1', auto_execute: true, allowed_tools: ['a'] }), 'definition.mcp_tools.0.allowed_tools', 'absent'],
  ])('%j cannot be shown for what is at %s', (doc, path, expected) => {
    expect(takeAgent(doc, OWNER, OFFERED)).toEqual({ path, expected });
  });
});

describe('an agent as a form and as JSON', () => {
  type Form = ReturnType<typeof within>;

  const build = (pg: Partial<Held> = {}) => (
    <MemoryRouter>
      <AuthProvider>
        <AgentBuilder pg={{ ...makePlayground(['alpha-model', 'beta-model']), ...pg }} />
      </AuthProvider>
    </MemoryRouter>
  );
  async function open(pg?: Partial<Held>) {
    const { rerender } = render(build(pg));
    const form: Form = within(await screen.findByRole('form', { name: 'Save changes' }));
    await waitFor(() => expect(form.queryByRole('status')).toBeNull());
    return { form, change: (next: Partial<Held>) => rerender(build(next)) };
  }
  /** Has `answered` say what comes back from `path`, and whatever else it does before that. */
  function answer(path: string, answered: () => Response | Promise<Response>) {
    const prev = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const rest = await prev(input, init);
      return new URL(String(input), 'http://gateway.test').pathname === path ? answered() : rest;
    };
  }
  /** Holds back what comes from `path`, until what it returns is called. */
  function holdBack(path: string) {
    let release: (answered: Response) => void = () => undefined;
    const answered = new Promise<Response>((done) => (release = done));
    answer(path, () => answered);
    return (response: Response) => act(async () => release(response));
  }
  const AGENTS = '/admin/v1/agents';
  const SERVERS = '/admin/v1/me/mcp-servers';
  const view = (form: Form, name: 'Form' | 'JSON') => form.getByRole('button', { name });
  const see = (form: Form, name: 'Form' | 'JSON') => userEvent.click(view(form, name));
  const isOn = (form: Form, name: 'Form' | 'JSON') => expect(view(form, name)).toHaveAttribute('aria-pressed', 'true');
  const editor = (form: Form) => form.getByLabelText('Request (JSON)') as HTMLTextAreaElement;
  const write = (form: Form, value: unknown) =>
    fireEvent.change(editor(form), { target: { value: typeof value === 'string' ? value : JSON.stringify(value) } });
  const written = (form: Form) => JSON.parse(editor(form).value) as unknown;
  async function put(form: Form, value: unknown) {
    await see(form, 'JSON');
    write(form, value);
    await see(form, 'Form');
  }
  const button = (form: Form) => form.getByRole('button', { name: 'Save changes' });
  const save = (form: Form) => userEvent.click(button(form));
  /** Saves it whatever its button says: one that is drawn as disabled is not all that holds it back. */
  const saveAtOnce = () => fireEvent.submit(screen.getByRole('form', { name: 'Save changes' }));
  /** Saves it twice before anything is drawn again: the second time its button still says that it can be. */
  const saveTwice = () =>
    act(() => {
      saveAtOnce();
      expect(screen.getByRole('button', { name: 'Save changes' })).toBeEnabled();
      saveAtOnce();
    });
  const fill = (form: Form, name: string, value: string) => fireEvent.change(form.getByLabelText(name), { target: { value } });
  const listed = () => [...document.querySelectorAll('.json-only li')].map((item) => item.textContent);
  const covered = () => [...document.querySelectorAll('[data-covered]')].map((part) => part.textContent);
  const sent = () => savedBodies.filter(({ path }) => path === AGENTS).map(({ body }) => body);
  const START = { ...HELPER, name: undefined, card: undefined };

  it('is saved as ever while it was never JSON', async () => {
    const { form } = await open();
    expect(button(form)).toBeDisabled();
    fill(form, 'Name', ' helper ');
    expect(button(form)).toBeEnabled();
    await userEvent.selectOptions(form.getByLabelText('Model'), 'beta-model');
    fill(form, 'System prompt', ' Be brief. ');
    await userEvent.click(form.getByRole('checkbox', { name: 'github-mcp' }));
    await save(form);
    const card = '"card":{"name":"helper","description":"helper"}';
    const tools = '"mcp_tools":[{"server_id":"srv-1","auto_execute":true}]';
    const definition = `"definition":{"model_group":"beta-model","system_prompt":" Be brief. ",${tools},"owner_team_id":"${TEAM_A}","owner_user_id":"${USER}"}`;
    await waitFor(() => expect(sent().map((body) => JSON.stringify(body))).toEqual([`{"name":"helper",${card},"backend_kind":"model_group",${definition}}`]));
    expect(await screen.findByText('Saved. Chat with it as a2a/helper.')).toBeInTheDocument();

    // It is all there still, to be changed and saved again.
    expect(form.getByLabelText('Name')).toHaveValue(' helper ');
    expect(form.getByLabelText('Model')).toHaveValue('beta-model');
    expect(form.getByLabelText('System prompt')).toHaveValue(' Be brief. ');
    expect(form.getByRole('checkbox', { name: 'github-mcp' })).toBeChecked();
    expect(button(form)).toHaveFocus();

    // Its button stays as it is meanwhile, and each time is one request.
    const release = holdBack(AGENTS);
    await userEvent.dblClick(button(form));
    expect(button(form)).toBeEnabled();
    expect(sent()).toHaveLength(3);
    await release(json({ id: 'ag-1', name: 'helper' }, 201));
  });

  it('json_view::an_agent_goes_between_form_and_json_whole', async () => {
    const { form } = await open();
    await see(form, 'JSON');
    expect(form.queryByLabelText('Name')).toBeNull();
    expect(form.queryByRole('checkbox')).toBeNull();
    expect(written(form)).toEqual(JSON.parse(JSON.stringify(START)));
    const doc = {
      ...HELPER,
      kill_switch: 'sk-kill',
      labels: null,
      card: { ...HELPER.card, icon: 'robot' },
      definition: { ...HELPER.definition, model_group: 'beta-model', system_prompt: ' ', mcp_tools: [{ server_id: 'srv-1', auto_execute: true }], x: 1 },
    };
    write(form, doc);
    await see(form, 'Form');
    isOn(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('helper');
    expect(form.getByLabelText('Model')).toHaveValue('beta-model');
    expect(form.getByRole('checkbox', { name: 'github-mcp' })).toBeChecked();
    expect(listed()).toEqual(['card.icon', 'definition.system_prompt', 'definition.x', 'kill_switch']);

    // What is filled in is what counts from then on.
    fill(form, 'System prompt', 'Be brief.');
    fill(form, 'Name', 'other');
    expect(listed()).toEqual(['card.icon', 'definition.x', 'kill_switch']);
    fill(form, 'System prompt', '');
    expect(listed()).toEqual(['card.icon', 'definition.x', 'kill_switch']);
    fill(form, 'System prompt', 'Be brief.');
    const whole = { ...doc, name: 'other', card: { name: 'other', description: 'other', icon: 'robot' }, definition: { ...doc.definition, system_prompt: 'Be brief.' } };
    await userEvent.click(form.getByRole('button', { name: 'Edit as JSON' }));
    expect(written(form)).toEqual(whole);
    await see(form, 'Form');
    await save(form);
    await waitFor(() => expect(sent()).toEqual([whole]));
    // As ever, nothing of it is gone.
    await screen.findByText('Saved. Chat with it as a2a/other.');
    expect(listed()).toEqual(['card.icon', 'definition.x', 'kill_switch']);
    expect(form.getByLabelText('Name')).toHaveValue('other');
  });

  it('json_view::what_the_form_cannot_show_of_an_agent_stays_as_json', async () => {
    const { form } = await open();
    await see(form, 'JSON');
    async function stays(value: unknown, said: string) {
      write(form, value);
      await see(form, 'Form');
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toHaveTextContent(said);
      expect(editor(form)).toHaveValue(JSON.stringify(value));
    }
    await stays({ ...HELPER, name: 'other' }, 'Line 1, column 32: The form cannot show card.name: it must be the value set for it, which cannot be changed.');
    await stays({ ...HELPER, definition: { model_group: 'gamma-model' } }, 'The form cannot show definition.model_group: it must be one of those this form offers.');
    await stays({ ...HELPER, definition: { mcp_tools: 5 } }, 'The form cannot show definition.mcp_tools: it must be a list.');
    const doc = { ...HELPER, name: 'other', definition: { model_group: 'gamma-model', mcp_tools: [{ server_id: 'srv-1', auto_execute: false }, { server_id: 'srv-9' }] } };
    await stays(doc, 'The form cannot show card.name: it must be the value set for it, which cannot be changed.');
    // It can be sent all the same.
    await save(form);
    await waitFor(() => expect(sent()).toEqual([doc]));
  });

  it('json_view::an_agent_that_names_its_model_group_by_id_stays_as_json', async () => {
    const { form } = await open();
    const { model_group: _, ...definition } = HELPER.definition;
    const pinned = { ...HELPER, definition: { ...definition, model_group_id: ORG } };
    await put(form, pinned);
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show definition.model_group_id: it must be left out.');
    expect(editor(form)).toHaveValue(JSON.stringify(pinned));
    await save(form);
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    expect(sent()).toEqual([pinned]);

    // None is no id: the form names the group as ever.
    write(form, { ...HELPER, definition: { ...definition, model_group_id: null } });
    await see(form, 'Form');
    isOn(form, 'Form');
    expect(form.getByLabelText('Model')).toHaveValue('alpha-model');
    expect(listed()).toEqual([]);
    await save(form);
    await waitFor(() => expect(sent()).toEqual([pinned, { ...HELPER, definition: { ...HELPER.definition, model_group_id: null } }]));
  });

  it('json_view::the_secrets_of_an_agent_are_covered', async () => {
    const { form } = await open();
    await see(form, 'JSON');
    write(form, { ...HELPER, kill_switch: 'sk-kill', static_headers: { 'x-key': 'sk-static' } });
    expect(covered()).toEqual(['"sk-kill"', '"sk-static"']);
    await userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
    expect(covered()).toEqual([]);
    await save(form);
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    write(form, { kill_switch: 'sk-next' });
    expect(covered()).toEqual(['"sk-next"']);
  });

  it('json_view::the_secrets_of_an_agent_are_covered_again_whatever_is_done_while_it_is_saved', async () => {
    const { form } = await open();
    const secret = { ...HELPER, kill_switch: 'sk-kill' };
    const reveal = () => userEvent.click(form.getByRole('button', { name: 'Show secrets' }));
    await see(form, 'JSON');
    write(form, secret);
    await reveal();
    let release = holdBack(AGENTS);
    await save(form);
    write(form, { kill_switch: 'sk-next' });
    expect(covered()).toEqual([]);
    await release(json({ id: 'ag-1', name: 'helper' }, 201));
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    expect(covered()).toEqual(['"sk-next"']);
    expect(written(form)).toEqual({ kill_switch: 'sk-next' });

    // Also when it was the form that was saved.
    await put(form, secret);
    release = holdBack(AGENTS);
    await save(form);
    await see(form, 'JSON');
    await reveal();
    expect(covered()).toEqual([]);
    await release(json({ id: 'ag-2', name: 'helper-2' }, 201));
    await screen.findByText('Saved. Chat with it as a2a/helper-2.');
    expect(covered()).toEqual(['"sk-kill"']);
    expect(written(form)).toEqual(secret);
  });

  it('json_view::an_agent_written_as_json_is_saved_once_and_chatted_with_by_the_name_it_got', async () => {
    const call = vi.fn(async (_path: string, _body: unknown) => json({ choices: [{ message: { content: 'hello' } }] }));
    const { form } = await open({ call });
    await see(form, 'JSON');
    // There is no name yet; that is for the gateway to judge.
    expect(button(form)).toBeEnabled();
    write(form, HELPER);
    const release = holdBack(AGENTS);
    await userEvent.dblClick(button(form));
    expect(button(form)).toBeDisabled();
    saveAtOnce();
    await see(form, 'Form');
    expect(button(form)).toBeDisabled();
    saveAtOnce();
    await see(form, 'JSON');
    expect(sent()).toEqual([HELPER]);
    await release(json({ id: 'ag-1', name: 'helper-2' }, 201));
    expect(await screen.findByText('Saved. Chat with it as a2a/helper-2.')).toBeInTheDocument();
    expect(button(form)).toBeEnabled();
    // The next one is written where this one was.
    isOn(form, 'JSON');
    expect(written(form)).toEqual(JSON.parse(JSON.stringify(START)));
    await see(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('');
    expect(button(form)).toBeDisabled();

    const chat = within(screen.getByRole('form', { name: 'Send' }));
    await userEvent.type(chat.getByLabelText('Message'), 'hi');
    await userEvent.click(chat.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(call).toHaveBeenCalledWith('/v1/chat/completions', expect.objectContaining({ model: 'a2a/helper-2' })));
  });

  it('json_view::an_agent_starts_anew_with_nothing_of_the_last_one', async () => {
    const { form } = await open();
    await put(form, { ...HELPER, definition: { ...HELPER.definition, model_group: 'beta-model', system_prompt: 'Be brief.', mcp_tools: [{ server_id: 'srv-1', auto_execute: true }], x: 1 } });
    await see(form, 'JSON');
    // As the form has it, nothing written anew.
    await save(form);
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    await see(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('');
    expect(form.getByLabelText('Model')).toHaveValue('alpha-model');
    expect(form.getByLabelText('System prompt')).toHaveValue('');
    expect(form.getByRole('checkbox', { name: 'github-mcp' })).not.toBeChecked();
    expect(listed()).toEqual([]);
  });

  it.each(['[]', 'null', '"a"', '', '{"name": helper}'])('json_view::nothing_is_sent_of_an_agent_that_is_no_object %j', async (text) => {
    const { form } = await open();
    await see(form, 'JSON');
    write(form, text);
    for (const next of [() => save(form), () => see(form, 'Form')]) {
      await next();
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toBeInTheDocument();
      if (['[]', 'null', '"a"'].includes(text)) expect(form.getByRole('alert')).toHaveTextContent('The document must be a JSON object.');
      expect(editor(form)).toHaveValue(text);
    }
    expect(sent()).toEqual([]);
  });

  it('json_view::an_agent_saved_twice_before_that_is_drawn_is_saved_once', async () => {
    const { form } = await open();
    await see(form, 'JSON');
    write(form, HELPER);
    const release = holdBack(AGENTS);
    saveTwice();
    expect(button(form)).toBeDisabled();
    await release(json({ id: 'ag-1', name: 'helper' }, 201));
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    expect(sent()).toEqual([HELPER]);
  });

  it('json_view::json_is_not_saved_while_the_form_is_on_its_way', async () => {
    const { form } = await open();
    await put(form, HELPER);
    const release = holdBack(AGENTS);
    await save(form);
    expect(button(form)).toBeEnabled();
    await see(form, 'JSON');
    expect(button(form)).toBeDisabled();
    saveAtOnce();
    expect(sent()).toEqual([HELPER]);
    await release(json({ id: 'ag-1', name: 'helper' }, 201));
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    expect(button(form)).toBeEnabled();
    // What is saved in the form stays there.
    expect(written(form)).toEqual(HELPER);
  });

  it('json_view::what_is_refused_of_an_agent_is_said_in_both_views', async () => {
    const { form } = await open();
    const refused = () => json({ error: { code: 'invalid_field', message: 'the value is not valid', field: 'definition.model_group' } }, 422);
    await see(form, 'JSON');
    write(form, HELPER);
    let release = holdBack(AGENTS);
    await save(form);
    // The view can be changed while it is on its way.
    await see(form, 'Form');
    await release(refused());
    expect(screen.getByRole('alert')).toHaveTextContent('definition.model_group');
    expect(form.getByLabelText('Name')).toHaveValue('helper');

    release = holdBack(AGENTS);
    await save(form);
    await see(form, 'JSON');
    await release(refused());
    expect(screen.getByRole('alert')).toHaveTextContent('definition.model_group');
    expect(written(form)).toEqual(HELPER);
    // It was said of the view that is left.
    await see(form, 'Form');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('json_view::what_is_written_while_an_agent_is_on_its_way_stays', async () => {
    const { form } = await open();
    await see(form, 'JSON');
    write(form, HELPER);
    let release = holdBack(AGENTS);
    await save(form);
    write(form, { name: 'next' });
    await release(json({ id: 'ag-1', name: 'helper' }, 201));
    await screen.findByText('Saved. Chat with it as a2a/helper.');
    expect(written(form)).toEqual({ name: 'next' });

    release = holdBack(AGENTS);
    await save(form);
    await see(form, 'Form');
    fill(form, 'Name', 'third');
    await release(json({ id: 'ag-2', name: 'next' }, 201));
    expect(form.getByLabelText('Name')).toHaveValue('third');

    // Only shown as a form meanwhile, it was sent and is gone.
    await see(form, 'JSON');
    write(form, HELPER);
    release = holdBack(AGENTS);
    await save(form);
    await see(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('helper');
    await release(json({ id: 'ag-3', name: 'helper' }, 201));
    expect(form.getByLabelText('Name')).toHaveValue('');
  });

  it('json_view::json_goes_into_the_form_of_an_agent_once_its_servers_are_read', async () => {
    const release = holdBack(SERVERS);
    render(build());
    const form = within(await screen.findByRole('form', { name: 'Save changes' }));
    await see(form, 'JSON');
    // What it waits for is said there too.
    expect(form.getByRole('status')).toHaveTextContent('Loading');
    expect(view(form, 'Form')).toBeDisabled();
    write(form, { definition: { mcp_tools: [{ server_id: 'srv-1', auto_execute: true }] } });
    await release(json({ items: [{ server_id: 'srv-1', name: 'github-mcp' }] }));
    await waitFor(() => expect(view(form, 'Form')).toBeEnabled());
    await see(form, 'Form');
    expect(form.getByRole('checkbox', { name: 'github-mcp' })).toBeChecked();
  });

  it.each([
    [403, 'forbidden', /account is in no organization/],
    [500, 'internal', /no servers/],
  ])('json_view::an_agent_keeps_its_servers_as_json_when_none_are_offered %i', async (status, code, said) => {
    answer(SERVERS, () => json({ error: { code, message: 'no servers' } }, status));
    const { form } = await open();
    await put(form, { ...HELPER, definition: { mcp_tools: [{ server_id: 'srv-1', auto_execute: true }] } });
    isOn(form, 'JSON');
    expect(form.getByText(said)).toBeInTheDocument();
    expect(editor(form)).toHaveAccessibleDescription(/definition\.mcp_tools\.0\.server_id: it must be one of those this form offers/);
    for (const definition of [{}, { mcp_tools: [] }]) {
      await put(form, { ...HELPER, definition });
      isOn(form, 'Form');
      expect(form.getByLabelText('Name')).toHaveValue('helper');
    }
  });

  // This is the builder alone, given another team. On its page all of it starts anew then, with nothing of what was written.
  it('json_view::the_builder_alone_keeps_what_is_written_when_it_is_given_another_team', async () => {
    const { form, change } = await open();
    const github = { name: 'github-mcp' };
    await userEvent.click(form.getByRole('checkbox', github));
    change({ team: TEAM_B });
    expect(await form.findByRole('checkbox', github)).not.toBeChecked();
    await see(form, 'JSON');
    expect(written(form)).toMatchObject({ definition: { owner_team_id: TEAM_B, mcp_tools: [] } });

    const doc = { ...HELPER, definition: { ...HELPER.definition, owner_team_id: TEAM_B } };
    write(form, doc);
    change({ team: TEAM_A });
    await waitFor(() => expect(view(form, 'Form')).toBeEnabled());
    expect(written(form)).toEqual(doc);
    await see(form, 'Form');
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show definition.owner_team_id: it must be the value set for it, which cannot be changed.');
  });
});
