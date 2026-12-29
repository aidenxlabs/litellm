import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { getUiConfig, listModels } from '../../api/client';
import type { Me } from '../../api/client';
import { ApiError, toApiError } from '../../api/errors';
import { request, runtime } from '../../api/request';
import { KeyHolder } from '../../aria/Aria';
import { useAuth, useMe } from '../../auth/AuthProvider';
import { Icon } from '../../components/Icon';
import { Text } from '../../components/Text';
import { Failure, Notice } from '../kit/Failure';
import { useHanging } from '../kit/ListBar';
import { ObjectPicker, WHOLE_ID } from '../kit/ObjectPicker';
import type { KnownObject } from '../kit/ObjectPicker';
import { useLoad } from '../kit/useLoad';
import type { Load } from '../kit/useLoad';
import { readAll } from './SpendOverview';
import { mayOwn } from './createKeyBody';

/** What the inference pages talk to: the model ids the caller may call and a way to call the data
 * plane with the caller's short-lived playground key. The key lives in a closure of this hook, in
 * memory; it is in no storage, no cookie, no URL, and the call never carries the session cookie. */
export interface Playground {
  /** The team whose key it is. */
  team: string;
  models: string[];
  call: (path: string, body: unknown, signal?: AbortSignal) => Promise<Response>;
  /** The tools of the MCP servers named, through `GET /mcp-rest/tools/list`; `x-mcp-servers`
   * only narrows what the key may reach. */
  mcpTools: (servers: readonly string[], signal?: AbortSignal) => Promise<McpTool[]>;
  /** One tool call through `POST /mcp-rest/tools/call`, narrowed to the servers named. */
  mcpCall: (
    servers: readonly string[],
    name: string,
    args: Record<string, unknown>,
    signal?: AbortSignal,
  ) => Promise<McpToolResult>;
  /** A realtime session with `model` over `/v1/realtime`. A browser WebSocket cannot set headers,
   * so the key travels as the `openai-insecure-api-key.` subprotocol token the gateway reads (and
   * never forwards upstream); it is in no URL. */
  realtime: (model: string) => Promise<WebSocket>;
}

/** The subprotocol token prefix that carries the key of a WebSocket upgrade. */
const KEY_SUBPROTOCOL = 'openai-insecure-api-key.';

/** The WebSocket URL of a data-plane path: the data plane base (or this origin when it is empty)
 * with `ws:` or `wss:` for `http:` or `https:`. */
export function socketUrl(base: string, path: string, query: Readonly<Record<string, string>>): string {
  const url = new URL(`${base}${path}`, window.location.href);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  for (const [name, value] of Object.entries(query)) url.searchParams.set(name, value);
  return url.toString();
}

export interface McpTool {
  name: string;
  description?: string;
  inputSchema?: unknown;
}

/** The MCP `CallToolResult` of a tool. */
export interface McpToolResult {
  content: { type: string; text?: string }[];
  isError?: boolean;
}

/** How many times one message may go back to the model with tool results before it is stopped. */
const MAX_TOOL_ROUNDS = 8;
const MAX_TOOL_PAGES = 20;

interface ToolCall {
  id: string;
  function: { name: string; arguments: string };
}

type WireMessage = { role: string; content: unknown; tool_calls?: ToolCall[]; tool_call_id?: string };

/** What a tool returned, as the text the model and the transcript get: its text blocks, and the
 * JSON of any other block. */
export function toolText(result: McpToolResult): string {
  return result.content
    .map((block) => (block.type === 'text' && block.text !== undefined ? block.text : JSON.stringify(block)))
    .join('\n');
}

/** Where this browser keeps the teams the caller chose, the last one first. Only a convenience: it is shared
 * with nobody. */
const CHOSEN = 'litellm.console.team.';

function readChosen(user: string): KnownObject[] {
  try {
    const held = JSON.parse(window.localStorage.getItem(CHOSEN + user) ?? '[]') as Partial<Record<keyof KnownObject, unknown>>[];
    return held.flatMap(({ id, name }) => (typeof id === 'string' && typeof name === 'string' ? [{ id, name }] : []));
  } catch {
    // No storage, or something else under this name: no team was chosen.
    return [];
  }
}

const teamsOf = (grants: Me['grants']): string[] => [
  ...new Set(grants.flatMap(({ scope }) => (scope.type === 'team' ? [scope.id] : []))),
];

/** The team an inference page works for: its models are called, and it pays for them. */
export interface Team {
  /** None until one is chosen. */
  id: string | undefined;
  /** The team itself, first, and the others the caller is in or can join. */
  known: Load<readonly KnownObject[]>;
  /** Whether the caller chooses from every team the gateway lists, and can be put into one of them. */
  adds: boolean;
  /** Whether what is chosen can make the caller a member. */
  joins: boolean;
  /** Whether it was chosen on this page. */
  chosen: boolean;
  /** Whether another one is being changed to: one at a time, because the caller may be put into it. */
  busy: boolean;
  reload: () => void;
  change: (id: string) => Promise<void>;
}

/** The team that was chosen last, as long as the caller may still use it, or else the first the caller is in.
 * The gateway wants the owner of a key to be a member of its team or of the organization of that: a caller
 * who is neither becomes one when the team is chosen. */
function useTeam(): Team {
  const { me, can } = useMe();
  const { refresh } = useAuth();
  const user = me?.user_id ?? '';
  const grants = me?.grants ?? [];
  const holds = (scope: Me['grants'][number]['scope']['type']) => grants.some((grant) => grant.scope.type === scope);
  const own = teamsOf(grants);
  const [picked, setPicked] = useState(() => readChosen(user));
  const [chosen, setChosen] = useState(false);
  const [busy, setBusy] = useState(false);
  const last = picked[0]?.id;
  const id = last !== undefined && (own.includes(last) || holds('org')) ? last : own[0];
  const adds = can('teams:read') && can('memberships:write');
  const { state: known, reload } = useLoad<readonly KnownObject[]>(
    async (signal) => {
      // A member may not read its own team: that goes by the name it was chosen by, or by its id.
      const nameOf = async (team: string) => {
        const kept = picked.find((one) => one.id === team)?.name ?? team;
        if (!can('teams:read')) return kept;
        return request<KnownObject>('GET', `/admin/v1/teams/${team}`, { signal }).then(({ data }) => data.name, () => kept);
      };
      const held = [...new Set(id === undefined ? own : [id, ...own])];
      const named = await Promise.all(held.map(async (team) => ({ id: team, name: await nameOf(team) })));
      if (adds) return named;
      const joinable = await readAll<KnownObject>('/admin/v1/teams', { joinable: 'true' }, signal);
      return [...named, ...joinable.filter((team) => !held.includes(team.id))];
    },
    JSON.stringify([id, own, adds]),
  );
  const listed = known.status === 'ready' ? known.data : [];

  /** Makes the caller a member of `team`. That it is one by now is as good. */
  async function join(team: string) {
    const refused = await request('POST', `/admin/v1/teams/${team}/${adds ? 'members' : 'join'}`, {
      ...(adds ? { body: { user_id: me?.user_id, role: 'member' } } : {}),
      idempotencyKey: crypto.randomUUID(),
    }).then(
      () => undefined,
      (error: unknown) => error,
    );
    if (refused !== undefined && !(refused instanceof ApiError && refused.status === 409)) throw refused;
    const now = teamsOf((await refresh()).grants);
    if (refused !== undefined && !now.includes(team)) throw refused;
  }

  async function changeTo(next: string) {
    let name = listed.find((team) => team.id === next)?.name;
    if (!own.includes(next)) {
      let usable = false;
      if (adds) {
        const { data } = await request<KnownObject & { org_id: string }>('GET', `/admin/v1/teams/${next}`);
        name = data.name;
        usable = mayOwn(grants, next, data.org_id, '');
      }
      if (!usable) await join(next);
    }
    // The names of the others the caller is in are kept too: it may not be able to read them.
    const teams = [{ id: next, name: name ?? next }, ...picked.filter((team) => team.id !== next && own.includes(team.id))];
    setPicked(teams);
    setChosen(true);
    try {
      window.localStorage.setItem(CHOSEN + user, JSON.stringify(teams));
    } catch {
      // Storage can be unavailable (private window) or full; the choice then lasts for this page only.
    }
  }

  async function change(next: string) {
    if (busy || next === id) return;
    setBusy(true);
    try {
      await changeTo(next);
    } finally {
      setBusy(false);
    }
  }

  const joins = adds ? holds('platform') : listed.some((team) => !own.includes(team.id));
  return { id, known, adds, joins, chosen, busy, reload, change };
}

export function usePlayground() {
  const team = useTeam();
  const holder = useRef<KeyHolder | undefined>(undefined);
  const { state, reload } = useLoad<Playground | undefined>(async (signal) => {
    if (team.id === undefined) return undefined;
    if (holder.current?.team !== team.id) holder.current = new KeyHolder(team.id);
    const keys = holder.current;
    // Every step reads the signal: a page left while it loads sends no further session request.
    const base = (await getUiConfig(signal)).data.data_plane_base_url;
    const listed = await keys.call((key) => listModels(base, key, signal), signal);
    const send = (
      method: string,
      path: string,
      body: unknown,
      extra: Record<string, string>,
      abort?: AbortSignal,
    ) =>
      keys.call(async (secret) => {
        const headers: Record<string, string> = {
          authorization: `Bearer ${secret}`,
          accept: 'application/json, text/event-stream',
          ...extra,
        };
        const init: RequestInit = { method, headers, credentials: 'omit' };
        if (body !== undefined) {
          headers['content-type'] = 'application/json';
          init.body = JSON.stringify(body);
        }
        if (abort !== undefined) init.signal = abort;
        const resp = await runtime.fetch(`${base}${path}`, init);
        if (!resp.ok) throw await toApiError(resp);
        return resp;
      });
    const narrow = (servers: readonly string[]) => ({ 'x-mcp-servers': servers.join(',') });
    return {
      team: keys.team,
      models: listed.data.data.map((model) => model.id),
      call: (path, body, abort) => send('POST', path, body, {}, abort),
      mcpTools: async (servers, abort) => {
        const tools: McpTool[] = [];
        let cursor: string | undefined;
        for (let page = 0; page < MAX_TOOL_PAGES; page++) {
          const query = cursor === undefined ? '' : `?cursor=${encodeURIComponent(cursor)}`;
          const resp = await send('GET', `/mcp-rest/tools/list${query}`, undefined, narrow(servers), abort);
          const listing = (await resp.json()) as { tools: McpTool[]; nextCursor?: string };
          tools.push(...listing.tools);
          cursor = listing.nextCursor;
          if (cursor === undefined) return tools;
        }
        throw new Error('the tool list has more pages than the console reads');
      },
      mcpCall: async (servers, name, args, abort) => {
        const resp = await send('POST', '/mcp-rest/tools/call', { name, arguments: args }, narrow(servers), abort);
        return (await resp.json()) as McpToolResult;
      },
      realtime: async (model) => {
        const secret = await keys.current();
        return new WebSocket(socketUrl(base, '/v1/realtime', { model }), ['realtime', `${KEY_SUBPROTOCOL}${secret}`]);
      },
    };
  }, team.id ?? '');
  return { team, state, reload };
}

/** Why a team cannot be used. A refusal is about the team, not about the page. */
function TeamFailure({ error, onRetry }: { error: unknown; onRetry?: () => void }) {
  const { t } = useTranslation();
  if (error instanceof ApiError && error.status === 403) {
    return (
      <Notice level="neutral" role="alert">
        {t('team.refused')}
      </Notice>
    );
  }
  return <Failure error={error} {...(onRetry === undefined ? {} : { onRetry })} />;
}

/** The field a team is chosen in, by its name, and what comes of that. */
function TeamField({ team, onDone }: { team: Team; onDone?: () => void }) {
  const { t } = useTranslation();
  const id = useId();
  const [value, setValue] = useState('');
  const [wrong, setWrong] = useState(false);
  const [failure, setFailure] = useState<unknown>(undefined);
  const said = [team.joins ? `${id}-joins` : '', wrong ? `${id}-wrong` : ''].filter((one) => one !== '').join(' ');

  async function choose(next: string) {
    if (team.busy) return;
    setFailure(undefined);
    if (!WHOLE_ID.test(next)) return setWrong(true);
    try {
      await team.change(next.toUpperCase());
      onDone?.();
    } catch (error) {
      setFailure(error);
    }
  }

  return (
    <div className="team-field">
      {team.joins ? (
        <p id={`${id}-joins`} className="hint">
          {t('team.joins')}
        </p>
      ) : null}
      <label htmlFor={id}>{t('fields.team_id')}</label>
      <ObjectPicker
        id={id}
        kind="team"
        value={value}
        onChange={(next) => {
          if (team.busy) return;
          setValue(next);
          setWrong(false);
        }}
        onChoose={(next) => void choose(next)}
        known={{ items: team.known.status === 'ready' ? team.known.data : [], only: !team.adds }}
        members
        required={false}
        invalid={wrong}
        describedBy={said === '' ? undefined : said}
      />
      {wrong ? (
        <p id={`${id}-wrong`} role="alert">
          {t('kit.wholeId')}
        </p>
      ) : null}
      {team.busy ? <p role="status">{t('shell.loading')}</p> : null}
      {failure === undefined ? null : <TeamFailure error={failure} />}
    </div>
  );
}

/** What hangs at the button of the team. It can stand in the form of a message, so it is no form of its own,
 * and Enter in it sends nothing. */
function TeamPanel({ id, team, onDone }: { id: string; team: Team; onDone: () => void }) {
  const { t } = useTranslation();
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => panel.current?.querySelector('input')?.focus(), []);
  return (
    <div
      ref={panel}
      id={id}
      className="filter-form"
      role="group"
      aria-label={t('team.choose')}
      onKeyDown={(event) => {
        if (event.key === 'Enter') event.preventDefault();
      }}
    >
      <TeamField team={team} onDone={onDone} />
    </div>
  );
}

/** Which team it is, on a button that opens the others; nothing for a caller who has no other. */
function TeamSwitch({ team }: { team: Team }) {
  const { t } = useTranslation();
  const id = useId();
  // What came of a choice is said in it, so it stays until that is known.
  const { open, setOpen, close, button, around } = useHanging(team.busy);
  const known = team.known.status === 'ready' ? team.known.data : [];
  const shown = known.length > (team.adds ? 0 : 1);
  useEffect(() => {
    // What it was chosen from is gone, and the focus with it.
    if (shown && team.chosen && document.activeElement === document.body) button.current?.focus();
  }, [shown, team.chosen, button]);
  if (!shown) return null;
  return (
    <div className="filter" {...around}>
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => {
          if (!open || !team.busy) setOpen(!open);
        }}
      >
        <span>
          <Text>{t('team.current', { name: known[0]?.name })}</Text>
        </span>
        <Icon name="chevron" />
      </button>
      {open ? <TeamPanel id={id} team={team} onDone={close} /> : null}
    </div>
  );
}

/** What stands in for a page that works for a team, until there is one. */
function ChooseTeam({ team }: { team: Team }) {
  const { t } = useTranslation();
  const { me } = useMe();
  const title = useId();
  if (!team.adds) {
    if (team.known.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
    if (team.known.status === 'error') return <Failure error={team.known.error} onRetry={team.reload} />;
    if (team.known.data.length === 0) {
      return (
        <Notice level="neutral" role="alert">
          <p>{t('team.none')}</p>
          <p>{t('team.ask')}</p>
          <p>
            {t('team.your_id')} <code>{me?.user_id}</code>
          </p>
        </Notice>
      );
    }
  }
  return (
    <section className="choose-team" aria-labelledby={title}>
      <h2 id={title}>{t('team.choose')}</h2>
      <p>{t('team.why')}</p>
      <TeamField team={team} />
    </section>
  );
}

/** What an inference page shows: the choice of a team, the wait for its models, why they do not come, or the
 * page itself, which is given the button that changes the team. */
export function Session({
  held: { team, state, reload },
  children,
}: {
  held: ReturnType<typeof usePlayground>;
  children: (pg: Playground, choice: ReactNode) => ReactNode;
}) {
  const { t } = useTranslation();
  if (team.id === undefined) return <ChooseTeam team={team} />;
  const choice = <TeamSwitch team={team} />;
  if (state.status === 'error') {
    return (
      <>
        <div className="team-bar">{choice}</div>
        <TeamFailure error={state.error} onRetry={reload} />
      </>
    );
  }
  if (state.status === 'loading' || state.data === undefined) return <p role="status">{t('shell.loading')}</p>;
  return children(state.data, choice);
}

interface Turn {
  id: number;
  role: 'user' | 'assistant' | 'tool';
  text: string;
}

/** The text deltas of an OpenAI-style event stream, as they arrive. */
export async function* streamDeltas(resp: Response): AsyncGenerator<string> {
  if (resp.body === null) return;
  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let pending = '';
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    pending += decoder.decode(value, { stream: true });
    const lines = pending.split('\n');
    pending = lines.pop() ?? '';
    for (const line of lines) {
      if (!line.startsWith('data:')) continue;
      const data = line.slice(5).trim();
      if (data === '' || data === '[DONE]') continue;
      const parsed = JSON.parse(data) as { choices?: { delta?: { content?: unknown } }[] };
      const piece = parsed.choices?.[0]?.delta?.content;
      if (typeof piece === 'string') yield piece;
    }
  }
}

function dataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error ?? new Error('unreadable file'));
    reader.readAsDataURL(file);
  });
}

async function runTool(pg: Playground, servers: readonly string[], call: ToolCall): Promise<string> {
  let args: unknown;
  try {
    args = JSON.parse(call.function.arguments === '' ? '{}' : call.function.arguments);
  } catch {
    return 'the tool arguments are not valid JSON';
  }
  if (typeof args !== 'object' || args === null || Array.isArray(args)) {
    return 'the tool arguments are not a JSON object';
  }
  try {
    return toolText(await pg.mcpCall(servers, call.function.name, args as Record<string, unknown>));
  } catch (error) {
    return error instanceof ApiError ? `${error.code}: ${error.message}` : 'the tool call failed';
  }
}

/** One message answered with the tools of the attached servers: the model's tool calls go to the
 * gateway's tool route and their results go back to the model, until it answers in text. */
async function answerWithTools(
  pg: Playground,
  model: string,
  servers: readonly string[],
  tools: readonly McpTool[],
  messages: WireMessage[],
  onTool: (name: string, text: string) => void,
): Promise<string> {
  const specs = tools.map((tool) => ({
    type: 'function',
    function: { name: tool.name, description: tool.description, parameters: tool.inputSchema ?? { type: 'object' } },
  }));
  for (let round = 0; round < MAX_TOOL_ROUNDS; round++) {
    const resp = await pg.call('/v1/chat/completions', { model, messages, tools: specs, stream: false });
    const body = (await resp.json()) as {
      choices?: { message?: { content?: unknown; tool_calls?: ToolCall[] } }[];
    };
    const message = body.choices?.[0]?.message;
    const calls = message?.tool_calls ?? [];
    if (calls.length === 0) return typeof message?.content === 'string' ? message.content : '';
    messages.push({ role: 'assistant', content: message?.content ?? null, tool_calls: calls });
    for (const call of calls) {
      const text = await runTool(pg, servers, call);
      onTool(call.function.name, text);
      messages.push({ role: 'tool', tool_call_id: call.id, content: text });
    }
  }
  throw new Error('the model kept asking for tools');
}

/** The field of the model a request goes to. Where the team has none, that is said in its place. */
export function ModelField({
  models,
  value,
  onChange,
}: {
  models: readonly string[];
  value: string;
  onChange: (model: string) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  if (models.length === 0) return <p>{t('pages.chat.no_models')}</p>;
  return (
    <>
      <label htmlFor={id}>{t('fields.model')}</label>
      <select id={id} value={value} onChange={(event) => onChange(event.target.value)}>
        {models.map((model) => (
          <option key={model} value={model}>
            {model}
          </option>
        ))}
      </select>
    </>
  );
}

/** One conversation: the turns so far and, under them, the form with the model, an optional image and
 * the message; the answer is streamed. With MCP servers attached it is not: it comes after the tool
 * calls. */
export function ChatPane({
  pg,
  label,
  lead,
  mcpServers = [],
  team,
  tools: controls,
  note,
}: {
  pg: Playground;
  label: string;
  /** Whether its button is the solid one of the page. */
  lead: boolean;
  mcpServers?: readonly string[];
  /** The button that changes the team, before the model: which models there are goes by the team. */
  team?: ReactNode;
  /** Controls of the page itself, beside the model. */
  tools?: ReactNode;
  /** A line below the form. */
  note?: string;
}) {
  const { t } = useTranslation();
  const inputId = useId();
  const message = useRef<HTMLTextAreaElement>(null);
  const file = useRef<HTMLInputElement>(null);
  const attach = useRef<HTMLButtonElement>(null);
  const [model, setModel] = useState(pg.models[0] ?? '');
  if (pg.models.length === 0 ? model !== '' : !pg.models.includes(model)) {
    setModel(pg.models[0] ?? '');
  }
  const [turns, setTurns] = useState<Turn[]>([]);
  const [input, setInput] = useState('');
  const [image, setImage] = useState<File | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [busy, setBusy] = useState(false);
  const next = useRef(0);
  const ready = input.trim() !== '' && model !== '' && !busy;
  const start = pg.models.length === 0 ? 'no_models' : 'empty';

  async function send(event: FormEvent) {
    event.preventDefault();
    if (!ready) return;
    setFailure(undefined);
    setBusy(true);
    // Its button goes off with what is sent; the next message is typed where this one was.
    message.current?.focus();
    const asked = input;
    const attached = image === undefined ? undefined : await dataUrl(image);
    const mine: Turn = { id: next.current++, role: 'user', text: asked };
    const answer: Turn = { id: next.current++, role: 'assistant', text: '' };
    let shown = [...turns, mine];
    const history = shown.filter((turn) => turn.role !== 'tool');
    setTurns([...shown, answer]);
    setInput('');
    setImage(undefined);
    const content =
      attached === undefined
        ? asked
        : [
            { type: 'text', text: asked },
            { type: 'image_url', image_url: { url: attached } },
          ];
    const messages: WireMessage[] = history.map((turn) =>
      turn.id === mine.id ? { role: turn.role, content } : { role: turn.role, content: turn.text },
    );
    try {
      const tools = mcpServers.length === 0 ? [] : await pg.mcpTools(mcpServers);
      if (tools.length > 0) {
        const said = await answerWithTools(pg, model, mcpServers, tools, messages, (name, text) => {
          shown = [...shown, { id: next.current++, role: 'tool', text: `${name}: ${text}` }];
          setTurns([...shown, answer]);
        });
        setTurns([...shown, { ...answer, text: said }]);
        return;
      }
      const resp = await pg.call('/v1/chat/completions', { model, messages, stream: true });
      let said = '';
      for await (const piece of streamDeltas(resp)) {
        said += piece;
        setTurns([...shown, { ...answer, text: said }]);
      }
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div role="group" aria-label={label} className="chat">
      <div className="transcript" role="group" aria-label={t('pages.chat.transcript')} tabIndex={0}>
        {turns.length === 0 ? (
          <div className="transcript-start">
            <p>{t(`pages.chat.${start}`)}</p>
            <p>{t(`pages.chat.${start}_hint`)}</p>
          </div>
        ) : (
          <ol aria-label={t('pages.chat.transcript')}>
            {turns.map((turn) => (
              <li key={turn.id} className={turn.role}>
                <strong>{t(`pages.chat.${turn.role}`)} </strong>
                <Text>{turn.text}</Text>
              </li>
            ))}
          </ol>
        )}
      </div>
      {failure === undefined ? null : <Failure error={failure} />}
      <form className="composer" onSubmit={(event) => void send(event)} aria-label={t('actions.send')}>
        <label htmlFor={inputId}>{t('fields.message')}</label>
        <textarea ref={message} id={inputId} value={input} onChange={(event) => setInput(event.target.value)} />
        {image === undefined ? null : (
          <p className="chosen">
            <Text>{image.name}</Text>
            <button
              type="button"
              className="icon-button"
              aria-label={`${t('actions.remove')} ${image.name}`}
              onClick={() => {
                setImage(undefined);
                attach.current?.focus();
              }}
            >
              <Icon name="close" />
            </button>
          </p>
        )}
        <div className="composer-tools">
          {team}
          {pg.models.length === 0 ? null : (
            <div className="composer-model">
              <ModelField models={pg.models} value={model} onChange={setModel} />
            </div>
          )}
          {controls}
          <button ref={attach} type="button" onClick={() => file.current?.click()}>
            {t('fields.attachment')}
          </button>
          <input
            ref={file}
            type="file"
            accept="image/*"
            hidden
            aria-label={t('fields.attachment')}
            onChange={(event) => {
              setImage(event.target.files?.[0]);
              // Emptied, so that choosing the same file again is a change.
              event.target.value = '';
            }}
          />
          <button type="submit" className={lead ? 'primary' : undefined} disabled={!ready}>
            {t('actions.send')}
          </button>
        </div>
      </form>
      {note === undefined ? null : <p className="hint">{note}</p>}
    </div>
  );
}
