import type { PageSpec } from '../kit/types';
import type { Field } from '../kit/types';
import { ONE_MODEL, body, choice, form, id, integrationForm, json, list, named, note, num, remove, report, row, secretJson, setting, several, text, widget } from './helpers';
import { settingFields } from './settingFields';

const INTEGRATIONS = '/admin/v1/integrations';
const GUARDRAILS = '/admin/v1/guardrails';
const CONSENTS = '/admin/v1/plugin-consents';
const POLICIES = '/admin/v1/policies';
const MCP = '/admin/v1/mcp-servers';
const OPENAPI_SPECS = '/admin/v1/mcp-openapi-specs';
const TOOLSETS = '/admin/v1/mcp-toolsets';

/** When a guardrail runs (`guardrails::Mode`). */
const GUARDRAIL_MODES = [
  'pre_call',
  'post_call',
  'during_call',
  'logging_only',
  'pre_mcp_call',
  'during_mcp_call',
  'post_mcp_call',
  'realtime_input_transcription',
];

/** What a plugin can be sent of a call (`DataCategory`). */
const DATA_CATEGORIES = ['content', 'images', 'tools', 'identity', 'headers'];

/** What looks for something to alert about and has settings of its own (`detector_valid` of the gateway). */
const DETECTORS = ['outage', 'slow', 'hanging', 'budget_alerts'];

/** What defines an MCP server: its auth and static headers may hold credentials, so they are typed
 * into masked fields and sent once. */
const SERVER_FIELDS: readonly Field[] = [
  text('name', true),
  text('owner_org'),
  text('alias'),
  text('short_prefix'),
  choice('transport', ['http', 'sse', 'stdio', 'openapi'], true),
  text('url'),
  text('protocol_version'),
  text('stdio_spec_id'),
  text('openapi_spec_id'),
  secretJson('auth', true),
  secretJson('static_headers'),
  several('forward_headers', 'free'),
  choice('visibility', ['granted', 'all_keys']),
  choice('network_exposure', ['public', 'internal_only']),
  // Every server states its default per-call price; "0" is a free server (ruling 108).
  text('default_cost_per_query', true),
];

/** The fields of a server that is stored: its `auth` holds no secret, so it is shown. */
const STORED_SERVER_FIELDS: readonly Field[] = SERVER_FIELDS.map((field) =>
  field.name === 'auth' ? json('auth', true) : field,
);

/** Integration, guardrail, policy, prompt, MCP and vector store pages. Request bodies whose shape
 * the gateway owns (provider kinds, policy documents) are one JSON field: the page never names a
 * field the gateway did not declare. */
export const integrationSpecs: Readonly<Record<string, PageSpec>> = {
  'logging-and-alerts': {
    callback_instances_crud_and_test: [
      integrationForm('integrations:write'),
      list(INTEGRATIONS, {
        detail: { path: `${INTEGRATIONS}/{id}` },
        rowActions: [
          row('test', 'POST', `${INTEGRATIONS}/{id}/test`, { needs: 'integrations:write' }),
          row('pause', 'POST', `${INTEGRATIONS}/{id}/pause`, { needs: 'integrations:write' }),
          row('resume', 'POST', `${INTEGRATIONS}/{id}/resume`, { needs: 'integrations:write' }),
          remove(`${INTEGRATIONS}/{id}`, 'integrations:write'),
        ],
      }),
    ],
    finops_exports: list('/admin/v1/exports', {
      idField: 'integration_id',
      rowActions: [row('run', 'POST', '/admin/v1/exports/{integration_id}/run', { needs: 'integrations:write' })],
    }),
    alert_type_routes: list('/admin/v1/alert-routes', {
      create: { method: 'POST', path: '/admin/v1/alert-routes', needs: 'alerts:write', fields: [body] },
      rowActions: [remove('/admin/v1/alert-routes/{id}', 'alerts:write')],
    }),
    alert_settings_thresholds_dedup_silence: [
      // The list holds the settings that were stored: the first one of a detector is made here.
      list('/admin/v1/alert-detectors', {
        idField: 'detector',
        scopeField: 'org_id',
        create: {
          method: 'PATCH',
          path: '/admin/v1/alert-detectors/{name}',
          needs: 'alerts:write',
          fields: [{ ...choice('name', DETECTORS, true), label: 'detector' }, json('settings', true), text('org_id')],
        },
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: '/admin/v1/alert-detectors/{name}',
              needs: 'alerts:write',
              fields: [json('settings', true)],
              // The settings of the organization of the row, or the gateway's own.
              rowFields: ['org_id'],
            },
          },
        ],
      }),
      list('/admin/v1/alert-silences', {
        create: { method: 'POST', path: '/admin/v1/alert-silences', needs: 'alerts:write', fields: [body] },
        rowActions: [remove('/admin/v1/alert-silences/{id}', 'alerts:write')],
      }),
    ],
    email_event_settings: [
      list('/admin/v1/email-event-settings', {
        idField: 'event',
        columns: ['event', 'enabled', 'template'],
        filters: ['org_id'],
        perOrganization: true,
      }),
      form('save', {
        method: 'PATCH',
        path: '/admin/v1/email-event-settings',
        needs: 'alerts:write',
        fields: [
          choice('event', ['user_invited', 'key_created', 'budget_alerts', 'key_rotated'], true),
          { name: 'enabled', type: 'bool' },
          text('template'),
          text('org_id'),
        ],
      }),
      form('reset', {
        method: 'POST',
        path: '/admin/v1/email-event-settings/reset',
        needs: 'alerts:write',
        fields: [text('org_id')],
      }),
    ],
    ms_teams: list('/admin/v1/alert-channels', {
      detail: { path: '/admin/v1/alert-channels/{id}' },
      create: { method: 'POST', path: '/admin/v1/alert-channels', needs: 'alerts:write', fields: [body] },
      rowActions: [remove('/admin/v1/alert-channels/{id}', 'alerts:write')],
    }),
    service_connectivity_test: form('test', {
      method: 'POST',
      path: '/admin/v1/alert-channels/{id}/test',
      needs: 'alerts:write',
      fields: [id],
    }),
  },
  guardrails: {
    instance_crud: [
      list(GUARDRAILS, {
        detail: { path: `${GUARDRAILS}/{id}` },
        create: { method: 'POST', path: GUARDRAILS, needs: 'guardrails:write', fields: [body] },
        rowActions: [remove(`${GUARDRAILS}/{id}`, 'guardrails:write')],
      }),
      note('guardrails.consent_note'),
      list(CONSENTS, {
        readers: 'integrations:read',
        idField: 'target_id',
        scopeField: 'org_id',
        columns: ['org_id', 'target_kind', 'target_id', 'data_categories', 'consented_at', 'consented_by'],
        create: {
          method: 'PUT',
          path: CONSENTS,
          needs: 'integrations:write',
          fields: [
            text('org_id', true),
            choice('target_kind', ['guardrail', 'integration'], true),
            text('target_id', true),
            several('data_categories', { options: DATA_CATEGORIES }, true),
          ],
        },
        rowActions: [remove(`${CONSENTS}/{org_id}/{target_kind}/{target_id}`, 'integrations:write')],
      }),
    ],
    provider_param_schema: list('/admin/v1/guardrail-drivers', {
      idField: 'name',
      columns: ['name', 'registered', 'default_api_base', 'data_categories'],
    }),
    test_apply: form('test', { method: 'POST', path: `${GUARDRAILS}/test`, needs: 'guardrails:write', fields: [body] }),
    cel_rule_test: form('test', {
      method: 'POST',
      path: `${GUARDRAILS}/test`,
      needs: 'guardrails:write',
      fields: [json('draft', true), choice('mode', GUARDRAIL_MODES, true), several('texts', 'long', true)],
    }),
    blocked_words_validate: [
      list('/admin/v1/content-filter-lists', { detail: { path: '/admin/v1/content-filter-lists/{id}' } }),
      form('validate', {
        method: 'POST',
        path: '/admin/v1/content-filter-lists/validate',
        needs: 'guardrails:write',
        fields: [body],
      }),
    ],
    submissions_approve_reject: list(GUARDRAILS, {
      detail: { path: `${GUARDRAILS}/{id}` },
      rowActions: [
        row('approve', 'POST', `${GUARDRAILS}/{id}/approve`, { needs: 'guardrails:review' }),
        row('reject', 'POST', `${GUARDRAILS}/{id}/reject`, { confirm: true, needs: 'guardrails:review' }),
      ],
    }),
    realtime_test: form('test', {
      method: 'POST',
      path: `${GUARDRAILS}/test`,
      needs: 'guardrails:write',
      body: { mode: 'realtime_input_transcription' },
      fields: [json('draft', true), several('texts', 'long', true)],
    }),
  },
  policies: {
    policy_versions_draft_publish_archive: [
      list(POLICIES, {
        detail: { path: `${POLICIES}/{id}` },
        create: { method: 'POST', path: POLICIES, needs: 'policies:write', fields: [body] },
        rowActions: [remove(`${POLICIES}/{id}`, 'policies:write')],
        rowForms: [
          {
            action: 'set_status',
            submit: {
              method: 'PUT',
              path: `${POLICIES}/{id}/status`,
              needs: 'policies:write',
              fields: [body],
            },
            version: 'version',
          },
        ],
      }),
      list(`${POLICIES}/{policy_id}/versions`),
    ],
    attachments_and_impact_estimate: [
      list('/admin/v1/policy-attachments', {
        detail: { path: '/admin/v1/policy-attachments/{id}' },
        create: { method: 'POST', path: '/admin/v1/policy-attachments', needs: 'policy_attachments:write', fields: [body] },
        rowActions: [remove('/admin/v1/policy-attachments/{id}', 'policy_attachments:write')],
      }),
      form('estimate', {
        method: 'POST',
        path: '/admin/v1/policy-attachments/estimate-impact',
        needs: 'policy_attachments:read',
        fields: [body],
      }),
    ],
    resolve_and_pipeline_test: [
      form('resolve', { method: 'POST', path: `${POLICIES}/resolve`, needs: 'policies:read', fields: [body] }),
      form('test', { method: 'POST', path: `${POLICIES}/test-pipeline`, needs: 'policies:test', fields: [body] }),
    ],
    templates_enrich_suggest_test: [
      list('/admin/v1/policy-templates', {
        detail: { path: '/admin/v1/policy-templates/{id}' },
        columns: ['title', 'description', 'complexity', 'guardrails', 'id'],
        secondary: ['complexity'],
      }),
      form('enrich', { method: 'POST', path: '/admin/v1/policy-templates/enrich', needs: 'policies:read', fields: [body] }),
      form('suggest', { method: 'POST', path: '/admin/v1/policy-templates/suggest', needs: 'policies:read', fields: [body] }),
      form('test', { method: 'POST', path: '/admin/v1/policy-templates/test', needs: 'policies:test', fields: [body] }),
    ],
  },
  prompts: {
    crud_versions_environments: [
      list('/admin/v1/prompts', {
        detail: { path: '/admin/v1/prompts/{id}' },
        create: { method: 'POST', path: '/admin/v1/prompts', needs: 'prompts:write', fields: [body] },
        rowActions: [remove('/admin/v1/prompts/{id}', 'prompts:write')],
      }),
      list('/admin/v1/prompts/{prompt_id}/versions'),
    ],
    dotprompt_convert: form('convert', {
      method: 'POST',
      path: '/admin/v1/prompts/convert-dotprompt',
      needs: 'prompts:write',
      fields: [body],
    }),
    external_source_sync_status: list('/admin/v1/prompts/sync-status', {
      items: 'sources',
      idField: 'prompt_id',
      columns: ['name', 'source_kind', 'outcome', 'last_run_at', 'refs', 'failed_refs', 'error_summary', 'last_success_at'],
      secondary: ['outcome', 'last_run_at'],
    }),
  },
  'mcp-servers': {
    server_crud_import_discover_openapi: [
      list(MCP, {
        detail: { path: `${MCP}/{id}` },
        columns: ['name', 'transport', 'url', 'visibility', 'network_exposure', 'approval_status', 'default_cost_per_query', 'price_unstated', 'owner_org', 'id', 'version'],
        secondary: ['transport', 'approval_status'],
        filters: ['org_id'],
        create: { method: 'POST', path: MCP, needs: 'mcp_servers:write', fields: SERVER_FIELDS },
        rowActions: [remove(`${MCP}/{id}`, 'mcp_servers:write')],
        // The read of a server has no `ETag`, and neither has that of a toolset: the version is a field.
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PUT',
              path: `${MCP}/{id}`,
              needs: 'mcp_servers:write',
              fields: STORED_SERVER_FIELDS,
            },
            version: 'version',
            fixed: ['name', 'owner_org', 'transport', 'stdio_spec_id', 'openapi_spec_id'],
            keeps: ['default_cost_per_query', 'credential_id', 'variables_credential_id', 'oauth_client', 'settings'],
            confirmClear: { field: 'static_headers', held: 'static_header_names' },
          },
        ],
      }),
      form('import', { method: 'POST', path: `${MCP}:import`, needs: 'mcp_servers:write', fields: [secretJson('servers', true)] }),
      list(OPENAPI_SPECS, {
        detail: { path: `${OPENAPI_SPECS}/{id}` },
        columns: ['name', 'owner_org', 'source_url', 'content_sha256', 'fetched_at', 'id', 'version'],
        secondary: ['fetched_at'],
        filters: ['org_id'],
        create: {
          method: 'POST',
          path: OPENAPI_SPECS,
          needs: 'mcp_openapi_specs:write',
          fields: [text('name', true), text('owner_org'), text('url'), { name: 'content', type: 'json' }],
        },
        rowActions: [
          row('refresh', 'POST', `${OPENAPI_SPECS}/{id}/refresh`, {
            ifMatchFrom: 'version',
            needs: 'mcp_openapi_specs:write',
          }),
        ],
      }),
      list(`${OPENAPI_SPECS}/{spec_id}/tools`, {
        items: 'tools',
        idField: 'name',
        columns: ['name', 'description', 'input_schema'],
        secondary: ['description'],
      }),
      list('/admin/v1/mcp-catalog/discover', {
        columns: ['title', 'description', 'category', 'transport', 'auth', 'homepage', 'id'],
        filters: ['query', 'category'],
        secondary: ['category'],
      }),
      // The upstream authorization of a draft: its state is kept for the callback page to check.
      widget('mcp_draft_oauth'),
    ],
    health_status: list(`${MCP}/{server_id}/health`),
    submissions_and_toolsets: [
      form('submit', { method: 'POST', path: '/admin/v1/mcp-server-submissions', needs: 'mcp:submit', fields: SERVER_FIELDS }),
      list(MCP, {
        detail: { path: `${MCP}/{id}` },
        columns: ['name', 'owner_org', 'approval_status', 'id', 'version'],
        secondary: ['approval_status'],
        rowActions: [
          row('approve', 'POST', '/admin/v1/mcp-server-submissions/{id}/approve', { needs: 'mcp:review_submission' }),
          row('reject', 'POST', '/admin/v1/mcp-server-submissions/{id}/reject', {
            confirm: true,
            needs: 'mcp:review_submission',
          }),
        ],
      }),
      list(TOOLSETS, {
        detail: { path: `${TOOLSETS}/{id}` },
        filters: ['org_id'],
        create: {
          method: 'POST',
          path: TOOLSETS,
          needs: 'mcp_toolsets:write',
          fields: [text('name', true), text('owner_org'), json('tools')],
        },
        rowActions: [remove(`${TOOLSETS}/{id}`, 'mcp_toolsets:write')],
        rowForms: [
          {
            action: 'replace_toolset',
            submit: {
              method: 'PUT',
              path: `${TOOLSETS}/{id}`,
              needs: 'mcp_toolsets:write',
              fields: [json('tools', true)],
            },
            version: 'version',
          },
        ],
      }),
    ],
    sessions_list_terminate: list('/admin/v1/mcp-sessions?org_id={org_id}', {
      idField: 'session_id_prefix',
      columns: ['session_id_prefix', 'client_name', 'client_version', 'user_id', 'team_id', 'client_ip', 'idle_seconds', 'in_flight'],
      secondary: ['client_name'],
      rowActions: [
        row('terminate', 'DELETE', '/admin/v1/mcp-sessions?org_id={org_id}&session_id_prefix={session_id_prefix}', {
          confirm: true,
          needs: 'mcp:terminate_session',
        }),
      ],
    }),
    user_credentials_and_variables: list(`${MCP}/{server_id}/user-credentials`, {
      idField: 'user_id',
      columns: ['user_id', 'org_id', 'kind', 'expires_at', 'scopes', 'updated_at'],
      secondary: ['kind', 'expires_at'],
      rowActions: [
        row('revoke', 'DELETE', `${MCP}/{server_id}/user-credentials/{user_id}`, {
          confirm: true,
          needs: 'mcp:revoke_user_credential',
        }),
      ],
    }),
    semantic_filter_and_tool_search_settings: setting('/admin/v1/mcp-settings/semantic-filter', {
      readers: 'platform',
      value: 'settings',
      version: 'version',
      needs: 'mcp_settings:write',
      ...settingFields('semantic_filter', 'mcp-servers.semantic_filter_and_tool_search_settings'),
    }),
    // The tools a saved server lists, and the test of a server before it is saved. Calling a
    // tool is a data plane request with a key (`/mcp-rest/tools/call`), not a management route.
    tool_test_list_call: [
      report(`${MCP}/{server_id}/tools`),
      form('test_list_tools', {
        method: 'POST',
        path: `${MCP}:test-list-tools`,
        needs: 'mcp_servers:write',
        fields: [text('server_id', true)],
        secrets: ['server.static_headers'],
      }),
    ],
    gateway_egress_ip: report('/admin/v1/system/egress-ips'),
    make_public: form('make_public', {
      method: 'PATCH',
      path: `${MCP}/{id}`,
      etagFrom: `${MCP}/{id}`,
      needs: 'mcp:make_public',
      fields: [id, { name: 'public_listing', type: 'bool' }],
    }),
  },
  'vector-stores': {
    // Managed stores only: registering an external index and editing a store have no route (design 8.11.7).
    register_create_edit_delete: list('/admin/v1/vector-stores', {
      detail: { path: '/admin/v1/vector-stores/{id}' },
      columns: ['name', 'state', 'org_id', 'team_id', 'owner_user_id', 'owner_service_account_id', 'bytes', 'created_at', 'expires_at', 'id'],
      secondary: ['created_at'],
      rowActions: [remove('/admin/v1/vector-stores/{id}', 'vector_stores:write')],
    }),
    rag_ingest: form('ingest', {
      method: 'POST',
      path: '/admin/v1/vector-stores/{id}/ingest',
      needs: 'vector_stores:write',
      fields: [id, json('file'), text('file_url'), text('file_id'), named('ocr_model', ONE_MODEL), json('chunking_strategy')],
    }),
    retrieval_test: form('search', {
      method: 'POST',
      path: '/admin/v1/vector-stores/{id}/search',
      needs: 'vector_stores:write',
      fields: [id, text('query', true), num('max_num_results')],
    }),
    credentials_selector: list('/admin/v1/credentials', {
      detail: { path: '/admin/v1/credentials/{id}' },
      columns: ['name', 'kind', 'owner_org_id', 'allowed_provider', 'id'],
      secondary: ['kind'],
    }),
  },
};
