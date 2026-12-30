import type { Absent, PageSpec } from '../kit/types';
import { KEY_SCOPES, form, list, note, report, row, secretJson, several, text, widget } from './helpers';
import { newKey, revokeKey } from './tenancy';
import { logs, spend } from './usage';

const KEYS = '/admin/v1/keys';
const REQUEST_LOGS = '/admin/v1/request-logs';
const ME_SERVERS = '/admin/v1/me/mcp-servers';
/** Who is in no organization is refused the list of the MCP servers they may use. */
export const NO_SERVERS: Absent = { status: 403, text: 'connect.none' };

const PUBLIC_HUB = '/public/model_hub';

/** A hub that is switched off answers 404. */
const off = (text: string): Absent => ({ status: 404, text });
const MODELS_OFF = off('hub.off');

/** The public catalog, read without a session while the hub settings switch it on (a catalog that is
 * off says so). The cards and the table read the
 * same route: the gateway has one catalog, not one per view. The cards also show the public
 * agents, MCP servers and skills, each hub behind its own switch. */
const modelHub: PageSpec = {
  public_catalog_cards: [
    list(PUBLIC_HUB, { absent: MODELS_OFF, items: 'items', idField: 'model_group', columns: ['model_group', 'providers', 'health'], secondary: ['health'] }),
    list('/public/agent_hub', { absent: off('hub.agents_off'), items: 'items', idField: 'name', columns: ['name', 'description', 'url', 'version'], secondary: ['description'] }),
    list('/public/mcp_hub', { absent: off('hub.servers_off'), items: 'items', idField: 'name', columns: ['name', 'description', 'url'], secondary: ['description'] }),
    list('/public/skill_hub', { absent: off('hub.skills_off'), items: 'plugins', idField: 'name', columns: ['name', 'version', 'description'], secondary: ['description'] }),
  ],
  table_view: list(PUBLIC_HUB, { absent: MODELS_OFF, items: 'items', idField: 'model_group', columns: ['model_group', 'providers', 'health'], secondary: ['health'] }),
  works_without_login_when_enabled: report(`${PUBLIC_HUB}/info`, { absent: MODELS_OFF }),
};

/** The top-level pages whose functions are lists and forms over management routes. The pages with
 * an interface of their own (login, onboarding, chat, models, change-password, moyai) are
 * components, see `registry`. */
export const topSpecs: Readonly<Record<string, PageSpec>> = {
  'chat-api-keys': {
    list: list(`${KEYS}?owner=me`, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'key', 'team_id', 'last_used_at', 'spend_this_month', 'expires_at', 'status'],
    }),
    create: newKey,
    revoke: list(`${KEYS}?owner=me`, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'state', 'id'],
      rowActions: [revokeKey],
    }),
  },
  'chat-usage': {
    // Spend is counted by the team it was made for: who is in none has none.
    my_usage: {
      ...spend('/admin/v1/spend?scope_type=user&scope_id=me', ['resource', 'provider']),
      absent: { status: 404, text: 'usage.no_team' },
    },
    // An account has no name of its own: what it is of comes first, then what is used of it.
    budget_remaining: list('/admin/v1/budget-balances?scope=me', {
      columns: ['scope_type', 'scope_id', 'resource_id', 'period', 'hard_limit', 'soft_limit', 'settled', 'reserved'],
      secondary: ['period', 'settled'],
    }),
  },
  'chat-integrations': {
    setup_instructions: note('pages.chat-integrations.setup_text'),
    one_click_key_with_integration_prefix: form('create', {
      method: 'POST',
      path: KEYS,
      needs: 'keys:write',
      secret: 'secret',
      prefix: { field: 'name', value: 'integration-' },
      fields: [
        { name: 'name', required: true },
        { name: 'team_id', required: true },
        several('scopes', KEY_SCOPES, true),
      ],
    }),
  },
  'chat-logs': {
    my_request_logs: logs(`${REQUEST_LOGS}?user_id=me`),
  },
  // One component: the connection table starts the device flow, polls it and disconnects.
  'chat-credentials': {
    list_connections: widget('provider_connections'),
  },
  connect: {
    pick_server: list(ME_SERVERS, {
      absent: NO_SERVERS,
      idField: 'server_id',
      columns: ['name', 'transport', 'credential', 'missing_variables', 'server_id'],
      secondary: ['transport', 'credential'],
    }),
    per_server_oauth_or_byok: [
      list(ME_SERVERS, {
        absent: NO_SERVERS,
        idField: 'server_id',
        columns: ['name', 'credential', 'server_id'],
        secondary: ['credential'],
        rowActions: [
          row('remove_key', 'DELETE', `${ME_SERVERS}/{server_id}/credential`, {
            confirm: true,
            needs: 'mcp:manage_own_credential',
          }),
          row('disconnect_oauth', 'DELETE', `${ME_SERVERS}/{server_id}/oauth-credential`, {
            confirm: true,
            needs: 'mcp:manage_own_credential',
          }),
          row('clear_variables', 'DELETE', `${ME_SERVERS}/{server_id}/variables`, {
            confirm: true,
            needs: 'mcp:manage_own_credential',
          }),
        ],
        rowForms: [
          {
            action: 'store_key',
            submit: {
              method: 'PUT',
              path: `${ME_SERVERS}/{server_id}/credential`,
              needs: 'mcp:manage_own_credential',
              fields: [{ name: 'key', label: 'mcp_key', type: 'password', required: true }],
            },
          },
          {
            action: 'store_variables',
            submit: {
              method: 'PUT',
              path: `${ME_SERVERS}/{server_id}/variables`,
              needs: 'mcp:manage_own_credential',
              fields: [secretJson('values', true)],
            },
          },
        ],
      }),
    ],
    client_config: widget('client_config'),
  },
  model_hub: modelHub,
  model_hub_table: modelHub,
};
