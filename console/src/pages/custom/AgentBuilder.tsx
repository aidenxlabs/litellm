import { useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import type { Covers } from '../../components/jsonCheck';
import { Text } from '../../components/Text';
import { Failure, Notice, absentText } from '../kit/Failure';
import { JsonView, OnlyInJson, ViewSwitch, foundIn, useFormOrJson } from '../kit/FormOrJson';
import { isDoc } from '../kit/settingDraft';
import type { Submit } from '../kit/types';
import { useLoad } from '../kit/useLoad';
import { contradicts, foundAt, keptBeside, keptPaths, spacedIn, takeBody, withKept } from '../kit/write';
import type { Body, Misfit } from '../kit/write';
import { NO_SERVERS } from '../specs/top';
import { ModelField } from './playgroundState';
import type { Playground as Session } from './playgroundState';

/** One server of `GET /admin/v1/me/mcp-servers`: the ones the caller may see. */
interface VisibleServer {
  server_id: string;
  name: string;
}

/** The agent `POST /admin/v1/agents` stored (only what the builder shows). */
interface StoredAgent {
  id: string;
  name: string;
}

/** What the form holds: each value as it stands in its control. */
export interface AgentDraft {
  name: string;
  group: string;
  prompt: string;
  /** The ids of the MCP servers that are checked. */
  servers: readonly string[];
}

/** Whose agent it is. */
export interface Owner {
  team: string;
  user: string | undefined;
}

/** What the form has to choose from: names of model groups, and ids of MCP servers. */
export interface Offered {
  groups: readonly string[];
  servers: readonly string[];
}

/** The form, with what was written as JSON that none of its controls holds. */
interface Entry {
  draft: AgentDraft;
  kept: Body;
}

/** The request. What answers for the agent is always a model group. */
const CREATE: Submit = {
  method: 'POST',
  path: '/admin/v1/agents',
  body: { backend_kind: 'model_group' },
  fields: [{ name: 'name' }],
};
/** What the form takes apart of the request. */
const PARTS = ['card', 'definition'];

/** The members of the request that are secrets: the form has no control for them. */
export const AGENT_SECRETS = ['kill_switch', 'static_headers'];
const covers: Covers = (path) => AGENT_SECRETS.includes(path);

const SHOWN_CHARS = 20_000;
/** The model prefix that addresses a stored agent on a chat request (design 8.23.7.1). */
const AGENT_PREFIX = 'a2a/';

/** The text of the first choice of a chat completion, or the raw reply when it has none. */
function answerOf(raw: string): string {
  try {
    const parsed = JSON.parse(raw) as { choices?: { message?: { content?: unknown } }[] };
    const content = parsed.choices?.[0]?.message?.content;
    if (typeof content === 'string') return content;
  } catch {
    // Not JSON: shown as it came.
  }
  return raw;
}

/** What the card of an agent says: its name. */
const cardOf = (name: string): Body => ({ name, description: name });

const ownerOf = ({ team, user }: Owner): Body => ({ owner_team_id: team, owner_user_id: user });

/** The request that the form makes so far: what is not filled in is not in it. */
export function agentBody({ name, group, prompt, servers }: AgentDraft, owner: Owner): Body {
  const trimmed = name.trim();
  return {
    ...(trimmed === '' ? {} : { name: trimmed, card: cardOf(trimmed) }),
    ...CREATE.body,
    definition: {
      ...(group === '' ? {} : { model_group: group }),
      ...(prompt.trim() === '' ? {} : { system_prompt: prompt }),
      mcp_tools: servers.map((server_id) => ({ server_id, auto_execute: true })),
      ...ownerOf(owner),
    },
  };
}

/** The form with this `draft`: what that says of the request is no longer `kept`. */
const entered = (draft: AgentDraft, kept: Body, owner: Owner): Entry => ({ draft, kept: keptBeside(agentBody(draft, owner), kept) });

/** Why the form cannot show `tool`: each that is checked is a server it offers, and runs what is asked of it. */
function toolMisfit(tool: unknown, servers: readonly string[]): Misfit | undefined {
  if (!isDoc(tool)) return { path: '', expected: 'object' };
  if (!servers.some((id) => id === tool['server_id'])) return { path: 'server_id', expected: 'offered' };
  if (tool['auto_execute'] !== true) return { path: 'auto_execute', expected: 'fixed' };
  const extra = Object.keys(tool).find((name) => name !== 'server_id' && name !== 'auto_execute');
  return extra === undefined ? undefined : { path: extra, expected: 'absent' };
}

/** The request `doc` as the form has it, or the first member it cannot show. */
export function takeAgent(doc: Body, owner: Owner, offered: Offered): Entry | Misfit {
  const found = takeBody(CREATE, doc);
  if ('path' in found) return found;
  const wrong = spacedIn(found.values);
  if (wrong !== undefined) return wrong;
  const { name = '' } = found.values;
  const card = doc['card'] ?? {};
  if (!isDoc(card)) return { path: 'card', expected: 'object' };
  const renamed = contradicts(cardOf(name), card);
  if (renamed !== undefined) return { path: `card.${renamed}`, expected: 'fixed' };
  const definition = doc['definition'] ?? {};
  if (!isDoc(definition)) return { path: 'definition', expected: 'object' };
  const fields = [{ name: 'model_group' }, { name: 'system_prompt' }];
  const held = takeBody({ method: 'POST', path: '', fields }, definition, { settled: ownerOf(owner) });
  if ('path' in held) return foundAt('definition', held);
  const { model_group: group = '', system_prompt: prompt = '' } = held.values;
  if (group !== '' && !offered.groups.includes(group)) return { path: 'definition.model_group', expected: 'offered' };
  // The form names the group, and the gateway takes a name or an id, never both.
  if ((definition['model_group_id'] ?? null) !== null) return { path: 'definition.model_group_id', expected: 'absent' };
  const tools: unknown = definition['mcp_tools'] ?? [];
  if (!Array.isArray(tools)) return { path: 'definition.mcp_tools', expected: 'array' };
  for (const [at, tool] of tools.entries()) {
    const misfit = toolMisfit(tool, offered.servers);
    if (misfit !== undefined) return foundAt(`definition.mcp_tools.${String(at)}`, misfit);
  }
  const servers = (tools as readonly { server_id: string }[]).map(({ server_id }) => server_id);
  return entered({ name, group, prompt, servers }, { ...found.kept, definition: held.kept }, owner);
}

/** The playground agent builder (design 8.23.7.1): saves a stored agent definition of the caller
 * (its own, in the team the page works for) through `POST /admin/v1/agents` — a model group the caller may call, a
 * system prompt and MCP servers the caller may see — and chats with it as `a2a/<name>` with the
 * playground key. The gateway pins the group, judges the group and servers against the caller's
 * scope on every call and bills the caller's key; the builder decides none of that. */
export function AgentBuilder({ pg }: { pg: Session }) {
  const { t } = useTranslation();
  const { me } = useMe();
  const documentId = useId();
  const nameId = useId();
  const promptId = useId();
  const serversId = useId();
  const messageId = useId();
  const groups = pg.models.filter((model) => !model.startsWith(AGENT_PREFIX));
  const owner: Owner = { team: pg.team, user: me?.user_id ?? undefined };
  const start: AgentDraft = { name: '', group: groups[0] ?? '', prompt: '', servers: [] };
  const [entry, setEntry] = useState<Entry>({ draft: start, kept: {} });
  const { draft, kept } = entry;
  /** The form with `part` put into it. */
  const withPart = (part: Partial<AgentDraft>) => (held: Entry) => entered({ ...held.draft, ...part }, held.kept, owner);
  if (groups.length === 0 ? draft.group !== '' : !groups.includes(draft.group)) {
    setEntry(withPart({ group: start.group }));
  }
  const [forTeam, setForTeam] = useState(pg.team);
  if (forTeam !== pg.team) {
    setForTeam(pg.team);
    setEntry(withPart({ servers: [] }));
  }
  /** What is written as JSON; undefined while it is what the form makes. */
  const [text, setText] = useState<string | undefined>(undefined);
  const [saved, setSaved] = useState<StoredAgent | undefined>(undefined);
  const [message, setMessage] = useState('');
  const [reply, setReply] = useState<string | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  /** How often something was changed in each view, and how many requests of each are on their way. Two clicks can come
   * before the first is drawn. */
  const changes = useRef({ form: 0, json: 0 });
  const sending = useRef({ form: 0, json: 0 });
  /** Those that are on their way, as they are drawn. */
  const [drawn, setDrawn] = useState({ form: 0, json: 0 });
  const { state: servers, reload } = useLoad(
    async (signal) =>
      (
        await request<{ items: VisibleServer[] }>(
          'GET',
          `/admin/v1/me/mcp-servers?team_id=${encodeURIComponent(pg.team)}`,
          { signal },
        )
      ).data.items,
    `agent-builder-mcp-servers:${pg.team}`,
  );

  const read = (doc: Body) =>
    takeAgent(doc, owner, { groups, servers: servers.status === 'ready' ? servers.data.map(({ server_id }) => server_id) : [] });
  const views = useFormOrJson({
    document: withKept(agentBody(draft, owner), kept),
    text,
    onText: (next) => {
      if (next !== undefined) changes.current.json += 1;
      setText(next);
    },
    // None of its controls can hold a mistake.
    leaveForm: () => true,
    judge: (doc) => foundIn(t, doc, read),
    refuse: (doc) => foundIn(t, doc),
    // Nothing was found wrong with it.
    take: (doc) => setEntry(read(doc as Body) as Entry),
    // What was said of one view is over once the other is on show.
    onShow: () => setFailure(undefined),
  });
  const asJson = views.view === 'json';
  /** Whether nothing more is sent for now: what is written as JSON is sent once, with nothing else on its way. */
  const waits = (on: typeof drawn) => on.json > 0 || (asJson && on.form > 0);
  /** Whether the form lacks what the gateway cannot do without. */
  const lacking = !asJson && (draft.name.trim() === '' || draft.group === '');

  function change(next: (held: Entry) => Entry) {
    changes.current.form += 1;
    setEntry(next);
  }
  const put = (part: Partial<AgentDraft>) => change(withPart(part));

  /** Counts a request of this view that goes on its way (1) or is back (-1). */
  function count(by: 1 | -1) {
    sending.current[views.view] += by;
    setDrawn({ ...sending.current });
  }

  async function save(event: FormEvent) {
    event.preventDefault();
    if (lacking || waits(sending.current)) return;
    const doc = views.read()?.doc;
    // Why it cannot be sent is said by its view.
    if (!isDoc(doc)) return;
    setFailure(undefined);
    setSaved(undefined);
    setReply(undefined);
    const before = { ...changes.current };
    count(1);
    try {
      const stored = await request<StoredAgent>('POST', CREATE.path, { body: doc, idempotencyKey: crypto.randomUUID() });
      setSaved(stored.data);
      views.cover();
      // What is saved in the form stays there to be changed, and what the reader wrote meanwhile is the next one.
      if (!asJson || changes.current.json !== before.json || changes.current.form !== before.form) return;
      setEntry({ draft: start, kept: {} });
      setText(undefined);
    } catch (error) {
      setFailure(error);
    } finally {
      count(-1);
    }
  }

  async function chat(event: FormEvent) {
    event.preventDefault();
    if (saved === undefined || message.trim() === '') return;
    setFailure(undefined);
    setReply(undefined);
    try {
      const resp = await pg.call('/v1/chat/completions', {
        model: `${AGENT_PREFIX}${saved.name}`,
        messages: [{ role: 'user', content: message }],
        stream: false,
      });
      setReply(answerOf(await resp.text()).slice(0, SHOWN_CHARS));
    } catch (error) {
      setFailure(error);
    }
  }

  const toggle = (id: string, on: boolean) =>
    change((held) => {
      const { servers } = held.draft;
      return withPart({ servers: on ? [...servers, id] : servers.filter((existing) => existing !== id) })(held);
    });
  const absentServers = servers.status === 'error' ? absentText(servers.error, NO_SERVERS) : undefined;

  return (
    <div role="group" aria-label={t('pages.playground.agent_builder')}>
      <form onSubmit={(event) => void save(event)} aria-label={t('actions.save')}>
        <header className="form-head">
          <ViewSwitch of={views} waiting={servers.status === 'loading'} />
        </header>
        {asJson ? (
          <JsonView of={views} id={documentId} label={t('fields.body')} covers={covers} />
        ) : (
          <>
            <label htmlFor={nameId}>{t('fields.name')}</label>
            <input id={nameId} value={draft.name} required onChange={(event) => put({ name: event.target.value })} />
            <ModelField models={groups} value={draft.group} onChange={(group) => put({ group })} />
            <label htmlFor={promptId}>{t('fields.system_prompt')}</label>
            <textarea id={promptId} value={draft.prompt} onChange={(event) => put({ prompt: event.target.value })} />
          </>
        )}
        {servers.status === 'loading' ? <p role="status">{t('shell.loading')}</p> : null}
        {servers.status === 'error' ? (
          absentServers === undefined ? (
            <Failure error={servers.error} onRetry={reload} />
          ) : (
            <p>{t(absentServers)}</p>
          )
        ) : null}
        {!asJson && servers.status === 'ready' && servers.data.length > 0 ? (
          <fieldset aria-labelledby={serversId}>
            <legend id={serversId}>{t('pages.chat.mcp_servers')}</legend>
            {servers.data.map((server) => (
              <label key={server.server_id}>
                <input
                  type="checkbox"
                  checked={draft.servers.includes(server.server_id)}
                  onChange={(event) => toggle(server.server_id, event.target.checked)}
                />{' '}
                <Text>{server.name}</Text>
              </label>
            ))}
          </fieldset>
        ) : null}
        {asJson ? null : (
          <OnlyInJson entries={keptPaths(CREATE, kept, PARTS).map((path) => ({ path }))} onOpen={() => views.show('json')} />
        )}
        <button type="submit" disabled={lacking || waits(drawn)}>
          {t('actions.save')}
        </button>
      </form>
      {saved === undefined ? null : (
        <form onSubmit={(event) => void chat(event)} aria-label={t('actions.send')}>
          <Notice level="ok" role="status">
            {t('pages.playground.agent_saved', { model: `${AGENT_PREFIX}${saved.name}` })}
          </Notice>
          <label htmlFor={messageId}>{t('fields.message')}</label>
          <input id={messageId} value={message} onChange={(event) => setMessage(event.target.value)} />
          <button type="submit" disabled={message.trim() === ''}>
            {t('actions.send')}
          </button>
        </form>
      )}
      {failure === undefined ? null : <Failure error={failure} />}
      {reply === undefined ? null : (
        <pre>
          <Text>{reply}</Text>
        </pre>
      )}
    </div>
  );
}
