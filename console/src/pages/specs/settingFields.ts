import { pages, publicPageIds } from '../../routes';
import { flatten } from '../kit/settingDraft';
import type { SettingField, SettingPanel } from '../kit/types';

export type DocumentName =
  | 'auth'
  | 'ui'
  | 'request_logging'
  | 'observability'
  | 'websearch'
  | 'logging_policy'
  | 'team_defaults'
  | 'user_defaults'
  | 'semantic_filter'
  | 'hub'
  | 'routing_policy'
  | 'fallbacks'
  | 'routing_defaults'
  | 'cache_policy';

/** A field without the key of its text, which is `settings.<document>.<path>`. */
type Draft = Omit<SettingField, 'text' | 'fields'> & { fields?: readonly Draft[] };

/** One settings document of the gateway: its fields by the section that shows them, named
 * `<page id>.<function>`. Two sections with one and the same list are two places to edit the same
 * settings. */
interface Declared extends Pick<SettingPanel, 'initial' | 'nullable' | 'jsonOnly'> {
  sections: Readonly<Record<string, readonly SettingField[]>>;
}

function named(prefix: string, drafts: readonly Draft[]): SettingField[] {
  return drafts.map(({ fields, ...draft }) => {
    const text = `${prefix}.${draft.path}`;
    return { ...draft, text, ...(fields === undefined ? {} : { fields: named(text, fields) }) };
  });
}

/** The pages a signed-in caller can be kept from: all but the sign-in and the public ones. */
const limitable = pages.map((page) => page.id).filter((id) => id !== 'login' && !publicPageIds.has(id));

const pageChoice = (path: string): Draft => ({ path, type: 'list', options: limitable, optionText: 'nav' });

const loggingPolicy = named('settings.logging_policy', [
  { path: 'content', type: 'select', options: ['none', 'redacted', 'full'] },
  { path: 'redaction', type: 'json' },
  { path: 'max_content_bytes', type: 'number', unit: 'bytes', min: 0, max: 4194304 },
  { path: 'retention_days', type: 'number', unit: 'days', min: 0, max: 3650 },
  { path: 'exclude_fields', type: 'list' },
  { path: 'header_allowlist', type: 'list' },
  { path: 'redact_identity', type: 'bool' },
  { path: 'allow_request_override', type: 'bool' },
  { path: 'allow_request_disable', type: 'bool' },
]);

/** What the routing policy of a model group and the platform defaults have in common, in the words
 * of the former. */
const routing = named('settings.routing_policy', [
  {
    path: 'strategy',
    type: 'select',
    options: [
      'weighted_random',
      'least_busy',
      'lowest_latency',
      'usage_based',
      'usage_based_v2',
      'lowest_cost',
      'lar1',
    ],
  },
  { path: 'retry.base_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'retry.max_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'retry.per_class', type: 'json' },
  { path: 'timeouts.max_retries', type: 'number', min: 0 },
  { path: 'timeouts.timeouts.connect_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'timeouts.timeouts.ttft_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'timeouts.timeouts.idle_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'timeouts.timeouts.total_non_stream_ms', type: 'number', unit: 'ms', min: 0 },
  { path: 'cooldown.cooldown_ms', type: 'number', unit: 'ms', min: 1 },
  { path: 'cooldown.allowed_fails', type: 'number', min: 0, optional: true },
  { path: 'cooldown.allowed_fails_per_class', type: 'json' },
]);

const documents: Readonly<Record<DocumentName, Declared>> = {
  auth: {
    sections: {
      'admin-panel.platform_ip_allowlist_with_lockout_confirmation': named('settings.auth', [
        { path: 'ip_allowlist', type: 'optional_list', optional: true },
        { path: 'login_ip_allowlist', type: 'optional_list', optional: true },
      ]),
      'admin-panel.login_throttle_and_password_policy': named('settings.auth', [
        { path: 'login_throttle.max_failures', type: 'number', min: 1, max: 100 },
        { path: 'login_throttle.window_s', type: 'number', unit: 's', min: 10, max: 86400 },
        { path: 'login_throttle.ban_s', type: 'number', unit: 's', min: 1, max: 86400 },
        { path: 'password_policy.min_len', type: 'number', min: 8, max: 128 },
        { path: 'password_policy.hibp', type: 'bool' },
        { path: 'password_policy.require_lowercase', type: 'bool' },
        { path: 'password_policy.require_uppercase', type: 'bool' },
        { path: 'password_policy.require_numbers', type: 'bool' },
        { path: 'password_policy.require_special_characters', type: 'bool' },
      ]),
      'admin-panel.session_limits': named('settings.auth', [
        { path: 'session.idle_s', type: 'number', unit: 's', min: 300 },
        { path: 'session.absolute_s', type: 'number', unit: 's', max: 2592000 },
      ]),
    },
    jsonOnly: [{ path: 'admin_only_routes', text: 'settings.auth.admin_only_routes.json' }],
  },
  ui: {
    sections: {
      'admin-panel.nav_visibility_and_page_access': named('settings.ui', [
        pageChoice('nav_visibility'),
        pageChoice('page_access'),
      ]),
      'admin-panel.user_banner': named('settings.ui', [
        { path: 'banner', type: 'textarea', maxLength: 500, optional: true },
      ]),
      'admin-panel.default_language': named('settings.ui', [
        { path: 'default_language', type: 'select', options: ['auto', 'en', 'zh-CN'] },
      ]),
      'ui-theme.theme_color_logo_favicon': named('settings.ui', [
        { path: 'theme', type: 'select', options: ['light', 'dark'], optional: true },
      ]),
    },
    initial: { theme: null, nav_visibility: [], page_access: [], banner: null, default_language: 'en' },
  },
  observability: {
    sections: {
      'lens.jump_to_own_otel_backend_via_template': named('settings.observability', [
        { path: 'trace_url_template', type: 'text', optional: true },
      ]),
    },
    initial: { trace_url_template: null },
  },
  request_logging: {
    sections: {
      'admin-panel.body_mode_retention_redaction': named('settings.request_logging', [
        { path: 'body_mode', type: 'select', options: ['none', 'errors_only', 'all'] },
        { path: 'body_retention_days', type: 'number', unit: 'days', min: 1 },
        { path: 'max_body_bytes', type: 'number', unit: 'bytes', min: 1, max: 1048576 },
        { path: 'success_sample_rate', type: 'number', min: 0, max: 1 },
        { path: 'store_client_ip', type: 'bool' },
        { path: 'store_upstream_request', type: 'bool' },
        { path: 'redaction.extra_patterns', type: 'list' },
        { path: 'redaction.use_guardrail_mask', type: 'bool' },
      ]),
    },
    initial: {
      body_mode: 'none',
      body_retention_days: 7,
      max_body_bytes: 65536,
      redaction: { extra_patterns: [], use_guardrail_mask: false },
      store_upstream_request: false,
      success_sample_rate: 1,
      store_client_ip: true,
    },
  },
  websearch: {
    sections: {
      'admin-panel.settings_read_write': named('settings.websearch', [
        { path: 'enabled', type: 'bool' },
        { path: 'enabled_providers', type: 'optional_list', optional: true },
        { path: 'search_tool_name', type: 'text', maxLength: 128, optional: true },
        { path: 'max_agentic_loops', type: 'number', min: 1, max: 10, optional: true },
      ]),
    },
    initial: { enabled: false },
  },
  logging_policy: {
    sections: {
      'admin-panel.org_and_team_overrides_only_tighten': loggingPolicy,
      'teams.team_callbacks': loggingPolicy,
    },
    nullable: true,
    initial: {
      content: 'none',
      redaction: [{ type: 'secrets' }],
      max_content_bytes: 65536,
      retention_days: 7,
      exclude_fields: [],
      redact_identity: false,
      header_allowlist: ['user-agent', 'x-litellm-*'],
      allow_request_override: false,
      allow_request_disable: false,
    },
  },
  team_defaults: {
    sections: {
      'teams.default_team_settings': named('settings.team_defaults', [
        { path: 'allowed_models', type: 'list' },
        {
          path: 'limit_policy',
          type: 'group',
          optional: true,
          initial: {},
          fields: [
            {
              path: 'budget',
              type: 'group',
              optional: true,
              initial: { period: 'month' },
              fields: [
                { path: 'hard_limit', type: 'decimal', optional: true },
                { path: 'soft_limit', type: 'decimal', optional: true },
                { path: 'period', type: 'select', options: ['day', 'week', 'month', 'total'] },
              ],
            },
            {
              path: 'rate',
              type: 'group',
              optional: true,
              initial: {},
              fields: [
                { path: 'rpm', type: 'number', min: 0, max: 10000000000, optional: true },
                { path: 'tpm', type: 'number', min: 0, max: 10000000000, optional: true },
                { path: 'tpd', type: 'number', min: 0, max: 10000000000, optional: true },
                { path: 'enqueued_tokens', type: 'number', min: 0, max: 10000000000, optional: true },
                { path: 'max_concurrency', type: 'number', min: 0, max: 1000000, optional: true },
                { path: 'tpm_basis', type: 'select', options: ['input', 'output', 'total'], optional: true },
                { path: 'enforce', type: 'select', options: ['always', 'on_upstream_pressure'], optional: true },
                { path: 'count_cache_read', type: 'bool', optional: true },
              ],
            },
            { path: 'resource_budgets', type: 'json', optional: true },
            { path: 'resource_rates', type: 'json', optional: true },
          ],
        },
      ]),
    },
    initial: { limit_policy: null, allowed_models: [] },
  },
  user_defaults: {
    sections: {
      'internal-users.default_user_settings': named('settings.user_defaults', [
        { path: 'platform_role', type: 'select', options: ['platform_viewer'], optional: true },
      ]),
    },
    initial: { platform_role: null },
  },
  semantic_filter: {
    sections: {
      'mcp-servers.semantic_filter_and_tool_search_settings': named('settings.semantic_filter', [
        { path: 'enabled', type: 'bool' },
        { path: 'embedding_model_group', type: 'text', optional: true },
        { path: 'top_k', type: 'number', min: 1 },
        { path: 'similarity_threshold', type: 'number', min: 0, max: 1 },
        { path: 'min_tools', type: 'number', min: 1 },
      ]),
    },
    initial: { enabled: false, embedding_model_group: null, top_k: 10, similarity_threshold: 0.3, min_tools: 20 },
  },
  hub: {
    sections: {
      'model-hub-table.visibility_toggles_for_groups_agents_servers': named('settings.hub', [
        { path: 'public_catalog', type: 'bool' },
      ]),
      'model-hub-table.useful_links_and_intro': named('settings.hub', [
        { path: 'introduction', type: 'textarea', optional: true },
        { path: 'useful_links', type: 'list' },
      ]),
    },
    initial: { public_catalog: false, introduction: null, useful_links: [] },
  },
  routing_policy: {
    sections: {
      'models-and-endpoints.per_group_routing_policy_and_fallbacks': [
        ...routing,
        ...named('settings.routing_policy', [
          { path: 'probe_interval_s', type: 'number', unit: 's', min: 30, optional: true },
          { path: 'allow_lossy_fallback', type: 'bool' },
          { path: 'mid_stream_continuation', type: 'bool' },
          { path: 'agentic_cli_drop_params', type: 'bool' },
          { path: 'continuity_unavailable', type: 'select', options: ['strip', 'fail'] },
          {
            path: 'flags',
            type: 'list',
            options: ['request_fallbacks', 'client_keepalive', 'client_drop_params', 'smart_routing_hints'],
          },
          {
            path: 'affinity',
            type: 'group',
            optional: true,
            initial: { mode: 'key' },
            fields: [
              { path: 'mode', type: 'select', options: ['key', 'session', 'prompt_prefix'] },
              { path: 'ttl_s', type: 'number', unit: 's', min: 1, optional: true },
              { path: 'prefix_messages', type: 'number', min: 1, optional: true },
            ],
          },
          {
            path: 'fastest_response',
            type: 'group',
            optional: true,
            initial: { max_parallel: 2 },
            fields: [
              { path: 'max_parallel', type: 'number', min: 2, max: 5 },
              { path: 'hedge_delay_ms', type: 'number', unit: 'ms', min: 0, max: 600000, required: true },
            ],
          },
          { path: 'strategy_args', type: 'json' },
        ]),
      ],
    },
    jsonOnly: [{ path: 'fallbacks', text: 'settings.routing_policy.fallbacks.json' }],
  },
  fallbacks: {
    sections: {
      'models-and-endpoints.per_group_routing_policy_and_fallbacks': named('settings.fallbacks', [
        { path: 'general', type: 'list' },
        { path: 'context_window', type: 'list' },
        { path: 'content_policy', type: 'list' },
        { path: 'budget', type: 'list' },
      ]),
    },
  },
  routing_defaults: {
    sections: {
      'router-settings.global_defaults': [
        ...routing,
        ...named('settings.routing_defaults', [
          { path: 'fallbacks.generic', type: 'list' },
          { path: 'fallbacks.context_window', type: 'list' },
          { path: 'fallbacks.content_policy', type: 'list' },
          { path: 'fallbacks.budget', type: 'list' },
        ]),
      ],
    },
    initial: {
      strategy: 'weighted_random',
      retry: {
        per_class: { rate_limited: 2, auth: 2, timeout: 2, server: 2, overloaded: 2, connection: 2 },
        base_ms: 500,
        max_ms: 8000,
      },
      fallbacks: { generic: [], context_window: [], content_policy: [], budget: [] },
      cooldown: { cooldown_ms: 5000, allowed_fails: null, allowed_fails_per_class: {} },
      timeouts: {
        timeouts: { connect_ms: 5000, ttft_ms: 600000, idle_ms: 600000, total_non_stream_ms: 600000 },
        max_retries: 2,
      },
    },
  },
  cache_policy: {
    sections: {
      'caching.per_group_ttl_and_switch': named('settings.cache_policy', [
        { path: 'enabled', type: 'bool' },
        { path: 'ttl_s', type: 'number', unit: 's', min: 1 },
        {
          path: 'semantic',
          type: 'group',
          optional: true,
          initial: {},
          fields: [
            { path: 'threshold_milli', type: 'number', min: 1, max: 1000, required: true },
            { path: 'embedding_group', type: 'text', required: true },
          ],
        },
        { path: 'auto_cache_control', type: 'bool' },
        { path: 'system_messages_first', type: 'bool' },
        { path: 'cache_control_injection_points', type: 'json' },
      ]),
    },
  },
};

/** The declaration of one section of a settings document, spread into its `setting(path, { … })`.
 * `section` is `<page id>.<function>`. */
export function settingFields(
  document: DocumentName,
  section: string,
): Pick<SettingPanel, 'fields' | 'covered' | 'others' | 'initial' | 'nullable' | 'jsonOnly'> {
  const { sections, ...rest } = documents[document];
  const fields = sections[section];
  if (fields === undefined) throw new Error(`${document} has no section ${section}`);
  return {
    ...rest,
    fields,
    // A group is covered by the fields in it: one the gateway adds to it is found.
    covered: [
      ...Object.values(sections).flatMap((held) =>
        flatten(held).flatMap(({ path, field }) => (field.type === 'group' ? [] : [path])),
      ),
      ...(rest.jsonOnly ?? []).map(({ path }) => path),
    ],
    others: Object.entries(sections).flatMap(([name, held]) => (held === fields ? [] : [`pages.${name}`])),
  };
}
