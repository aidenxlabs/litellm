import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { AuthProvider } from '../../auth/AuthProvider';
import { renderApp, strictI18n } from '../../test/harness';
import { AgentBuilder } from './AgentBuilder';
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
