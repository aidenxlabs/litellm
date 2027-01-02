import type { PageSpec } from '../kit/types';
import { KEY_SCOPES, VISIBILITY, body, choice, form, id, list, num, remove, report, row, setting, several, text, time, upload } from './helpers';
import { spend } from './usage';
import { settingFields } from './settingFields';

const AGENTS = '/admin/v1/agents';
const SEARCH = '/admin/v1/search-tools';
const MEMORIES = '/admin/v1/memories';
const SKILLS = '/admin/v1/skills';
const PLUGINS = '/admin/v1/claude-code-plugins';

const RUNS = '/admin/v1/workflows/runs';

/** Platform feature pages: agents, memory, skills, workflows, search tools, hub, branding. The
 * telemetry, moyai and playground pages are components of their own (see `registry`). */
export const platformSpecs: Readonly<Record<string, PageSpec>> = {
  agents: {
    registry_crud: list(AGENTS, {
      detail: { path: `${AGENTS}/{id}` },
      create: { method: 'POST', path: AGENTS, needs: 'agents:write', fields: [body] },
      rowActions: [remove(`${AGENTS}/{id}`, 'agents:write')],
    }),
    agent_card_discovery: form('discover', { method: 'POST', path: `${AGENTS}/discover`, needs: 'agents:write', fields: [body] }),
    identity_providers: [
      report(`${AGENTS}/identity-providers`, { readers: 'organization', perOrganization: true, filters: ['org_id'] }),
      report(`${AGENTS}/{id}/identity`),
    ],
    kill_switch: form('kill_switch', {
      method: 'POST',
      path: `${AGENTS}/{id}/kill-switch`,
      needs: 'agents:write',
      fields: [id],
    }),
    make_public: form('set_visibility', {
      method: 'PUT',
      path: `${AGENTS}/{id}/visibility`,
      etagFrom: `${AGENTS}/{id}`,
      needs: 'agents:make_public',
      fields: [id, choice('visibility', VISIBILITY, true)],
    }),
    agent_keys: [
      list('/admin/v1/keys?agent_id={id}', {
        detail: { path: '/admin/v1/keys/{id}' },
        columns: ['name', 'state', 'team_id', 'key', 'agent_id', 'expires_at', 'id', 'version'],
        shows: 'key',
        secondary: ['key'],
      }),
      form('create_agent_key', {
        method: 'POST',
        path: `${AGENTS}/{id}/keys`,
        needs: 'agents:write',
        secret: 'secret',
        fields: [id, text('name', true), text('team_id', true), several('scopes', KEY_SCOPES, true), text('project_id'), time('expires_at'), { name: 'owner', type: 'json' }],
      }),
    ],
    agent_spend: spend('/admin/v1/spend?scope_type=agent&scope_id={scope_id}', []),
  },
  memory: {
    list_edit_delete_by_user_and_team: [
      list(MEMORIES, {
        detail: { path: `${MEMORIES}/{id}` },
        columns: ['key', 'org_id', 'user_id', 'team_id', 'id', 'version'],
        filters: ['org_id', 'user_id', 'team_id'],
        rowActions: [remove(`${MEMORIES}/{id}`, 'memories:write')],
        rowForms: [
          {
            action: 'save',
            submit: { method: 'PUT', path: `${MEMORIES}/{id}`, needs: 'memories:write', fields: [body] },
            version: 'version',
          },
        ],
      }),
    ],
  },
  skills: {
    plugin_marketplace_register_toggle_delete: list(PLUGINS, {
      detail: { path: `${PLUGINS}/{id}` },
      columns: ['name', 'owner_org_id', 'plugin_version', 'enabled', 'id', 'version'],
      secondary: ['plugin_version'],
      create: { method: 'POST', path: PLUGINS, needs: 'claude_code_plugins:write', fields: [body] },
      rowActions: [
        row('enable', 'POST', `${PLUGINS}/{id}/enable`, { ifMatchFrom: 'version', needs: 'claude_code_plugins:write' }),
        row('disable', 'POST', `${PLUGINS}/{id}/disable`, { ifMatchFrom: 'version', needs: 'claude_code_plugins:write' }),
        remove(`${PLUGINS}/{id}`, 'claude_code_plugins:write'),
      ],
    }),
    hosted_skills: [
      list(SKILLS, {
        detail: { path: `${SKILLS}/{id}` },
        columns: ['name', 'owner_org_id', 'visibility', 'id', 'version'],
        secondary: ['visibility'],
        rowActions: [remove(`${SKILLS}/{id}`, 'skills:write')],
        rowForms: [
          {
            action: 'set_visibility',
            submit: {
              method: 'PUT',
              path: `${SKILLS}/{id}/visibility`,
              needs: 'skills:write',
              fields: [choice('visibility', VISIBILITY, true)],
            },
          },
        ],
      }),
    ],
  },
  workflows: {
    runs_list_detail_events_messages: [
      list(RUNS, {
        idField: 'run_id',
        filters: ['workflow_type', { name: 'status', options: ['pending', 'running', 'paused', 'completed', 'failed'] }],
        columns: ['run_id', 'workflow_type', 'status', 'created_by', 'team_id', 'created_at', 'updated_at'],
        secondary: ['workflow_type', 'created_at'],
        detail: { path: `${RUNS}/{run_id}` },
      }),
      list(`${RUNS}/{id}/events`, {
        idField: 'event_id',
        columns: ['sequence_number', 'event_type', 'step_name', 'created_at'],
      }),
      list(`${RUNS}/{id}/messages`, {
        idField: 'message_id',
        columns: ['sequence_number', 'role', 'content', 'created_at'],
      }),
    ],
  },
  'search-tools': {
    crud: list(SEARCH, {
      detail: { path: `${SEARCH}/{id}` },
      create: { method: 'POST', path: SEARCH, needs: 'search_tools:write', fields: [body] },
      rowActions: [remove(`${SEARCH}/{id}`, 'search_tools:write')],
    }),
    providers_list: list(`${SEARCH}/providers`),
    connection_test: form('test', {
      method: 'POST',
      path: `${SEARCH}/{id}/test-connection`,
      needs: 'search_tools:write',
      fields: [id],
    }),
  },
  'model-hub-table': {
    visibility_toggles_for_groups_agents_servers: [
      setting('/admin/v1/hub-settings', {
        readers: 'platform',
        value: 'value',
        needs: 'settings:write',
        ...settingFields('hub', 'model-hub-table.visibility_toggles_for_groups_agents_servers'),
      }),
      list('/admin/v1/model-groups', {
        detail: { path: '/admin/v1/model-groups/{id}' },
        columns: ['name', 'kind', 'visibility', 'owner_org_id', 'id', 'version'],
        secondary: ['kind', 'visibility'],
        rowForms: [
          {
            action: 'set_visibility',
            submit: {
              method: 'PUT',
              path: '/admin/v1/model-groups/{id}/visibility',
              needs: 'models:write',
              fields: [choice('visibility', VISIBILITY, true)],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    useful_links_and_intro: setting('/admin/v1/hub-settings', {
      readers: 'platform',
      value: 'value',
      needs: 'settings:write',
      ...settingFields('hub', 'model-hub-table.useful_links_and_intro'),
    }),
    claude_code_plugin_toggle: list(PLUGINS, {
      detail: { path: `${PLUGINS}/{id}` },
      columns: ['name', 'enabled', 'id', 'version'],
      rowActions: [
        row('enable', 'POST', `${PLUGINS}/{id}/enable`, { ifMatchFrom: 'version', needs: 'claude_code_plugins:write' }),
        row('disable', 'POST', `${PLUGINS}/{id}/disable`, { ifMatchFrom: 'version', needs: 'claude_code_plugins:write' }),
      ],
    }),
  },
  'ui-theme': {
    theme_color_logo_favicon: [
      setting('/admin/v1/ui-settings', {
        value: 'value',
        needs: 'ui_settings:write',
        ...settingFields('ui', 'ui-theme.theme_color_logo_favicon'),
      }),
      upload('/admin/v1/ui-settings/logo', { needs: 'ui_settings:write' }),
      upload('/admin/v1/ui-settings/favicon', { needs: 'ui_settings:write' }),
    ],
  },
};
