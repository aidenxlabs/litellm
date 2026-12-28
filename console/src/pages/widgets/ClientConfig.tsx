import { useTranslation } from 'react-i18next';

import { getUiConfig } from '../../api/client';
import { request } from '../../api/request';
import { JsonText } from '../../components/Json';
import { Copy } from '../../components/Text';
import { Failure } from '../kit/Failure';
import { useLoad } from '../kit/useLoad';

/** What stands where the caller's own key goes. The console never fetches or shows a key here. */
export const KEY_PLACEHOLDER = '<YOUR_LITELLM_KEY>';

/** The generic MCP client configuration of the servers named: each server's endpoint is the
 * server-scoped data-plane path `/{server}/mcp` and its credential a Bearer placeholder. */
export function clientConfig(dataPlaneBase: string, names: readonly string[]): string {
  const base = dataPlaneBase.replace(/\/+$/, '');
  const servers = Object.fromEntries(
    names.map((name) => [
      name,
      { url: `${base}/${encodeURIComponent(name)}/mcp`, headers: { Authorization: `Bearer ${KEY_PLACEHOLDER}` } },
    ]),
  );
  return JSON.stringify({ mcpServers: servers }, null, 2);
}

export function ClientConfig() {
  const { t } = useTranslation();
  const { state, reload } = useLoad(async (signal) => {
    const base = (await getUiConfig()).data.data_plane_base_url;
    const listed = await request<{ items: { name: string }[] }>('GET', '/admin/v1/me/mcp-servers', { signal });
    return clientConfig(
      base,
      listed.data.items.map((server) => server.name),
    );
  }, 'client-config');

  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
  const text = state.data;
  return (
    <div>
      <p>{t('widgets.client_config_hint')}</p>
      <JsonText label={t('widgets.client_config')} text={text} />
      <Copy text={text} label={t('actions.copy')} />
    </div>
  );
}
