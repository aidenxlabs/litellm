import { useId, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { Text } from '../../components/Text';
import { PageTitle } from '../../shell/Layout';
import { Failure, absentText } from '../kit/Failure';
import { useLoad } from '../kit/useLoad';
import { NO_SERVERS } from '../specs/top';
import { ChatPane, Session, usePlayground } from './playgroundState';
import type { Playground } from './playgroundState';

/** One server of `GET /admin/v1/me/mcp-servers`: the ones the caller may see. */
interface VisibleServer {
  server_id: string;
  name: string;
}

function mcpServersPath(teamId?: string): string {
  return teamId === undefined
    ? '/admin/v1/me/mcp-servers'
    : `/admin/v1/me/mcp-servers?team_id=${encodeURIComponent(teamId)}`;
}

/** The MCP servers the caller may see, to attach to the conversation: the tools of the ones
 * checked are offered to the model, and the gateway's own authorization decides what they reach. */
export function McpAttach({
  attached,
  onChange,
  teamId,
}: {
  attached: readonly string[];
  onChange: (names: string[]) => void;
  teamId?: string | undefined;
}) {
  const { t } = useTranslation();
  const groupId = useId();
  const { state, reload } = useLoad(
    async (signal) =>
      (await request<{ items: VisibleServer[] }>('GET', mcpServersPath(teamId), { signal })).data.items,
    `me-mcp-servers:${teamId ?? ''}`,
  );
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') {
    const absent = absentText(state.error, NO_SERVERS);
    return absent === undefined ? <Failure error={state.error} onRetry={reload} /> : <p>{t(absent)}</p>;
  }
  const servers = state.data;
  if (servers.length === 0) return <p>{t('pages.chat.mcp_none')}</p>;
  const toggle = (name: string, on: boolean) =>
    onChange(on ? [...attached, name] : attached.filter((existing) => existing !== name));
  return (
    <fieldset aria-labelledby={groupId}>
      <legend id={groupId}>{t('pages.chat.mcp_servers')}</legend>
      {servers.map((server) => (
        <label key={server.server_id}>
          <input
            type="checkbox"
            checked={attached.includes(server.name)}
            onChange={(event) => toggle(server.name, event.target.checked)}
          />{' '}
          <Text>{server.name}</Text>
        </label>
      ))}
    </fieldset>
  );
}

/** The button of the composer that says how many MCP servers are attached and opens their list. */
export function ServerButton({
  attached,
  onChange,
  teamId,
}: {
  attached: readonly string[];
  onChange: (names: string[]) => void;
  teamId?: string | undefined;
}) {
  const { t } = useTranslation();
  const listId = useId();
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        onClick={() => setOpen(!open)}
      >
        {attached.length === 0 ? t('pages.chat.mcp_attach') : t('pages.chat.mcp_chosen', { n: attached.length })}
      </button>
      {open ? (
        <div id={listId} className="composer-servers">
          <McpAttach attached={attached} onChange={onChange} teamId={teamId} />
        </div>
      ) : null}
    </>
  );
}

/** The conversation with the models of one team. */
function Conversation({ pg, team }: { pg: Playground; team: ReactNode }) {
  const { t } = useTranslation();
  const [forTeam, setForTeam] = useState(pg.team);
  const [attached, setAttached] = useState<string[]>([]);
  if (forTeam !== pg.team) {
    setForTeam(pg.team);
    setAttached([]);
  }
  return (
    <ChatPane
      pg={pg}
      label={t('nav.chat')}
      lead
      mcpServers={attached}
      team={team}
      tools={<ServerButton attached={attached} onChange={setAttached} teamId={pg.team} />}
      note={t('pages.chat.key_note')}
    />
  );
}

/** Chat with a model the caller may call, through the data plane, with a short-lived key held
 * in memory only. */
export function Chat() {
  const held = usePlayground();
  return (
    <>
      <PageTitle id="chat" />
      <Session held={held}>{(pg, team) => <Conversation pg={pg} team={team} />}</Session>
    </>
  );
}
