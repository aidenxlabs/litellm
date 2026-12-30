import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { useMe } from '../../auth/AuthProvider';
import { JsonEditor, JsonInline, JsonText } from '../../components/Json';
import { Text } from '../../components/Text';
import { Block, PageTitle } from '../../shell/Layout';
import { Failure } from '../kit/Failure';
import { PanelView } from '../kit/Panels';
import { Sections } from '../kit/SpecPage';
import { blockTitle, isThere } from '../kit/types';
import type { Panel } from '../kit/types';
import { form, body, id, list, num, text } from '../specs/helpers';
import { AgentBuilder } from './AgentBuilder';
import { McpAttach, ServerButton } from './Chat';
import { ChatPane, ModelField, Session, usePlayground } from './playgroundState';
import type { Playground as Held } from './playgroundState';

const ENDPOINTS = [
  '/v1/chat/completions',
  '/v1/responses',
  '/v1/messages',
  '/v1/embeddings',
  '/v1/images/generations',
  '/v1/audio/speech',
] as const;

/** The SystemOne and decisions endpoints (design 8.23.3) and the stateless compliance checks
 * (8.23.22): data-plane routes any key may call, so the playground key reaches them. */
const MODES = ['/v1/decisions', '/v1/systemone', '/compliance/eu-ai-act', '/compliance/gdpr'] as const;

/** The policies and guardrails tried on a text, without a conversation. */
const TESTS: readonly Panel[] = [
  form('test', { method: 'POST', path: '/admin/v1/policies/test-pipeline', needs: 'policies:test', fields: [body] }),
  form('test', { method: 'POST', path: '/admin/v1/guardrails/test', needs: 'guardrails:write', fields: [body] }),
];

/** The vector stores, and what a search of one of them finds. */
const STORES: readonly Panel[] = [
  list('/admin/v1/vector-stores', {
    readers: 'vector_stores:read',
    detail: { path: '/admin/v1/vector-stores/{id}' },
    columns: ['id', 'name', 'state', 'org_id', 'team_id', 'bytes', 'expires_at'],
  }),
  form('search', {
    method: 'POST',
    path: '/admin/v1/vector-stores/{id}/search',
    needs: 'vector_stores:write',
    fields: [id, text('query', true), num('max_num_results')],
  }),
];

const SHOWN_CHARS = 20_000;
/** How many realtime events the log keeps, newest last. */
const KEPT_EVENTS = 50;

/** One request to a data-plane endpoint with a JSON body the reader writes; the reply is shown as
 * text, cut at a fixed length. */
function EndpointRunner({
  pg,
  endpoints,
  lead = false,
}: {
  pg: Held;
  endpoints: readonly string[];
  lead?: boolean;
}) {
  const { t } = useTranslation();
  const selectId = useId();
  const bodyId = useId();
  const [path, setPath] = useState<string>(endpoints[0] ?? '');
  const [text, setText] = useState('{}');
  const [reply, setReply] = useState<string | undefined>(undefined);
  const [binary, setBinary] = useState<string | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [invalid, setInvalid] = useState(false);
  const [busy, setBusy] = useState(false);

  async function run(event: FormEvent) {
    event.preventDefault();
    setFailure(undefined);
    setReply(undefined);
    setBinary(undefined);
    setInvalid(false);
    let parsed: unknown;
    try {
      parsed = JSON.parse(text) as unknown;
    } catch {
      setInvalid(true);
      return;
    }
    setBusy(true);
    try {
      const resp = await pg.call(path, parsed);
      const type = (resp.headers.get('content-type') ?? '').split(';')[0]?.trim().toLowerCase() ?? '';
      const isText =
        type === '' ||
        type.startsWith('text/') ||
        type.includes('json') ||
        type.includes('xml') ||
        type.includes('yaml');
      if (!isText) {
        const bytes = (await resp.arrayBuffer()).byteLength;
        setBinary(t('pages.playground.endpoint_binary', { type, bytes }));
      } else {
        const raw = await resp.text();
        setReply(raw.slice(0, SHOWN_CHARS));
      }
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={(event) => void run(event)} aria-label={t('actions.send')}>
      <label htmlFor={selectId}>{t('fields.endpoint')}</label>
      <select id={selectId} value={path} onChange={(event) => setPath(event.target.value)}>
        {endpoints.map((endpoint) => (
          <option key={endpoint} value={endpoint}>
            {endpoint}
          </option>
        ))}
      </select>
      <label htmlFor={bodyId}>{t('fields.body')}</label>
      <JsonEditor
        id={bodyId}
        value={text}
        onChange={(typed) => {
          setInvalid(false);
          setText(typed);
        }}
        wrong={invalid ? t('kit.invalidJson') : undefined}
      />
      <button type="submit" className={lead ? 'primary' : undefined} disabled={busy}>
        {t('actions.send')}
      </button>
      {failure === undefined ? null : <Failure error={failure} />}
      {binary === undefined ? null : <p role="status">{binary}</p>}
      {reply === undefined ? null : <JsonText text={reply} />}
    </form>
  );
}

type SocketState = 'idle' | 'connecting' | 'open' | 'closed';

/** A realtime session over `/v1/realtime`: connect with a model, send JSON events, read the events
 * the gateway relays back (each cut at a fixed length). The socket closes with the page. */
function RealtimeRunner({ pg }: { pg: Held }) {
  const { t } = useTranslation();
  const eventId = useId();
  const [model, setModel] = useState(pg.models[0] ?? '');
  if (pg.models.length === 0 ? model !== '' : !pg.models.includes(model)) {
    setModel(pg.models[0] ?? '');
  }
  const [socketState, setSocketState] = useState<SocketState>('idle');
  const [events, setEvents] = useState<{ id: number; text: string }[]>([]);
  const [draft, setDraft] = useState('{"type": "session.update", "session": {}}');
  const [invalid, setInvalid] = useState(false);
  const [failure, setFailure] = useState<unknown>(undefined);
  const socket = useRef<WebSocket | undefined>(undefined);
  const next = useRef(0);

  useEffect(() => () => socket.current?.close(), []);

  async function connect() {
    setFailure(undefined);
    setEvents([]);
    socket.current?.close();
    setSocketState('connecting');
    try {
      const opened = await pg.realtime(model);
      socket.current = opened;
      opened.onopen = () => setSocketState('open');
      opened.onclose = () => setSocketState('closed');
      opened.onerror = () => setSocketState('closed');
      opened.onmessage = (message: MessageEvent) => {
        const shown = typeof message.data === 'string' ? message.data.slice(0, SHOWN_CHARS) : t('pages.playground.realtime_binary');
        setEvents((held) => [...held, { id: next.current++, text: shown }].slice(-KEPT_EVENTS));
      };
    } catch (error) {
      setSocketState('closed');
      setFailure(error);
    }
  }

  function send(event: FormEvent) {
    event.preventDefault();
    setInvalid(false);
    try {
      JSON.parse(draft);
    } catch {
      setInvalid(true);
      return;
    }
    socket.current?.send(draft);
  }

  return (
    <div role="group" aria-label={t('pages.playground.realtime')}>
      <ModelField models={pg.models} value={model} onChange={setModel} />
      <div className="session">
        <button type="button" disabled={model === '' || socketState === 'connecting'} onClick={() => void connect()}>
          {t('actions.connect')}
        </button>
        <button type="button" disabled={socketState !== 'open'} onClick={() => socket.current?.close()}>
          {t('actions.disconnect')}
        </button>
        <p role="status">{t(`pages.playground.realtime_${socketState}`)}</p>
      </div>
      <form onSubmit={send} aria-label={t('pages.playground.realtime_send')}>
        <label htmlFor={eventId}>{t('fields.body')}</label>
        <JsonEditor
          id={eventId}
          value={draft}
          onChange={(typed) => {
            setInvalid(false);
            setDraft(typed);
          }}
          wrong={invalid ? t('kit.invalidJson') : undefined}
        />
        <button type="submit" disabled={socketState !== 'open'}>
          {t('actions.send')}
        </button>
      </form>
      {failure === undefined ? null : <Failure error={failure} />}
      <ol aria-label={t('pages.playground.realtime_events')}>
        {events.map((item) => (
          <li key={item.id}>
            <JsonInline text={item.text} />
          </li>
        ))}
      </ol>
    </div>
  );
}

/** Calls the data plane as the caller, with the short-lived key: chat (alone and side by side),
 * decisions, SystemOne and the compliance checks, every HTTP endpoint family, a realtime session,
 * the MCP servers the caller may see attached to both conversations, the vector stores and their
 * retrieval test, and the policy and guardrail tests. */
export function Playground() {
  const { t } = useTranslation();
  const held = usePlayground();
  const [forTeam, setForTeam] = useState(held.team.id);
  const [attached, setAttached] = useState<string[]>([]);
  if (forTeam !== held.team.id) {
    setForTeam(held.team.id);
    setAttached([]);
  }
  const caller = useMe();
  /** What `panel` is, with its title, for whoever it is there for. */
  const titled = (panel: Panel): ReactNode => {
    const title = blockTitle(panel);
    return title === undefined || !isThere(panel, caller) ? null : (
      <Block key={title} title={t(title)}>
        <PanelView panel={panel} lead={false} />
      </Block>
    );
  };
  const withSession = (render: (pg: Held) => ReactNode): ReactNode => (
    <Session held={held}>
      {(pg, team) => (
        <>
          <div className="team-bar">{team}</div>
          {render(pg)}
        </>
      )}
    </Session>
  );
  const items: { key: string; body: ReactNode }[] = [
    {
      key: 'chat_compare_agent_builder_compliance_systemone',
      body: withSession((pg) => (
        <>
          <div className="compare">
            {(['left', 'right'] as const).map((side) => (
              <Block key={side} title={t(`pages.playground.${side}`)}>
                <ChatPane
                  pg={pg}
                  label={t(`pages.playground.${side}`)}
                  lead={side === 'left'}
                  mcpServers={attached}
                  tools={<ServerButton attached={attached} onChange={setAttached} teamId={pg.team} />}
                />
              </Block>
            ))}
          </div>
          <Block title={t('pages.playground.decisions')}>
            <EndpointRunner pg={pg} endpoints={MODES} />
          </Block>
          <Block title={t('pages.playground.agent_builder')}>
            <AgentBuilder pg={pg} />
          </Block>
        </>
      )),
    },
    {
      key: 'endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime',
      body: withSession((pg) => (
        <>
          <Block title={t('pages.playground.endpoint')}>
            <EndpointRunner pg={pg} endpoints={ENDPOINTS} lead />
          </Block>
          <Block title={t('pages.playground.realtime')}>
            <RealtimeRunner pg={pg} />
          </Block>
        </>
      )),
    },
    {
      key: 'attach_mcp_vector_guardrail_policy',
      body: (
        <>
          {TESTS.map(titled)}
          <Block title={t('pages.chat.mcp_attach')}>
            <McpAttach attached={attached} onChange={setAttached} teamId={held.team.id} />
          </Block>
          {STORES.map(titled)}
        </>
      ),
    },
  ];
  return (
    <>
      <PageTitle id="playground" />
      <Sections
        pageId="playground"
        items={items.map((item) => ({ ...item, title: t(`pages.playground.${item.key}`) }))}
      />
    </>
  );
}
