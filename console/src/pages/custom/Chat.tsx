import { useId, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router-dom';

import { firstTeam } from '../../aria/Aria';
import { NoTeamError } from '../../api/errors';
import { request } from '../../api/request';
import { useAuth, useMe } from '../../auth/AuthProvider';
import { Text } from '../../components/Text';
import { PageTitle } from '../../shell/Layout';
import { Failure, Notice } from '../kit/Failure';
import { useLoad } from '../kit/useLoad';
import { ChatPane, usePlayground } from './playgroundState';

/** One server of `GET /admin/v1/me/mcp-servers`: the ones the caller may see. */
interface VisibleServer {
  server_id: string;
  name: string;
}

/** The MCP servers the caller may see, to attach to the conversation: the tools of the ones
 * checked are offered to the model, and the gateway's own authorization decides what they reach. */
export function McpAttach({ attached, onChange }: { attached: readonly string[]; onChange: (names: string[]) => void }) {
  const { t } = useTranslation();
  const groupId = useId();
  const { state, reload } = useLoad(
    async (signal) =>
      (await request<{ items: VisibleServer[] }>('GET', '/admin/v1/me/mcp-servers', { signal })).data.items,
    'me-mcp-servers',
  );
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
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
function ServerButton({ attached, onChange }: { attached: readonly string[]; onChange: (names: string[]) => void }) {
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
          <McpAttach attached={attached} onChange={onChange} />
        </div>
      ) : null}
    </>
  );
}

/** What stands in for the conversation of a caller in no team: the way into one that the caller's
 * permissions leave open, and a button that looks again. */
function NoTeam() {
  const { t } = useTranslation();
  const { me, can } = useMe();
  const { refresh } = useAuth();
  const [busy, setBusy] = useState(false);
  const [still, setStill] = useState(false);
  const [failure, setFailure] = useState<unknown>(undefined);
  const reads = can('teams:read');
  const adds = reads && can('memberships:write');

  async function check() {
    setBusy(true);
    setStill(false);
    setFailure(undefined);
    try {
      // In a team by now, the caller gets the conversation instead of this.
      setStill(firstTeam((await refresh()).grants) === undefined);
    } catch (error) {
      setFailure(error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <Notice level="neutral" role="alert">
        <p>{t('shell.noTeam')}</p>
        {adds ? (
          <ol>
            <li>{t('pages.chat.join_step_find')}</li>
            <li>{t('pages.chat.join_step_add')}</li>
            <li>{t('pages.chat.join_step_back')}</li>
          </ol>
        ) : (
          <p>{t(reads ? 'pages.chat.join_self' : 'pages.chat.ask_to_join')}</p>
        )}
        <p>
          {t('pages.chat.your_id')} <code>{me?.user_id}</code>
        </p>
        <div className="panel-actions">
          {adds ? (
            <Link className="button primary" to="/teams?section=members_incl_bulk">
              {t('pages.chat.open_teams')}
            </Link>
          ) : reads ? (
            <Link className="button primary" to="/teams?section=joinable_teams">
              {t('pages.chat.see_joinable')}
            </Link>
          ) : null}
          <button type="button" disabled={busy} onClick={() => void check()}>
            {t('pages.chat.check_again')}
          </button>
        </div>
        {still ? <p>{t('pages.chat.still_no_team')}</p> : null}
      </Notice>
      {failure === undefined ? null : <Failure error={failure} />}
    </>
  );
}

/** Chat with a model the caller may call, through the data plane, with a short-lived key held
 * in memory only. */
export function Chat() {
  const { t } = useTranslation();
  const { state, reload } = usePlayground();
  const [attached, setAttached] = useState<string[]>([]);
  let pane: ReactNode;
  if (state.status === 'loading') pane = <p role="status">{t('shell.loading')}</p>;
  else if (state.status === 'error') {
    pane = state.error instanceof NoTeamError ? <NoTeam /> : <Failure error={state.error} onRetry={reload} />;
  } else {
    pane = (
      <>
        <ChatPane
          pg={state.data}
          label={t('nav.chat')}
          lead
          mcpServers={attached}
          tools={<ServerButton attached={attached} onChange={setAttached} />}
        />
        <p className="hint">{t('pages.chat.key_note')}</p>
      </>
    );
  }
  return (
    <>
      <PageTitle id="chat" />
      {pane}
    </>
  );
}
