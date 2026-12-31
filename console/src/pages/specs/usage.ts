import type { ListPanel, PageSpec, WindowSpec } from '../kit/types';
import { ONE_MODEL, ROUTERS, choice, day, form, id, list, named, note, num, remove, report, row, setting, several, text, widget } from './helpers';
import { settingFields } from './settingFields';

/** Contracts below mirror feature/p10-reqlogs (request-logs, sessions, analytics), feature/p10-spend
 * (spend, spend exports) and feature/p10-tenancy (audit-logs, deleted keys and teams); the generated
 * `schema.d.ts` has these routes only after those branches merge. */

const REQUEST_LOGS = '/admin/v1/request-logs';
const SUBSCRIPTION_ACCOUNTS = '/admin/v1/subscription-accounts';
const SHADOW_EVALS = '/admin/v1/shadow-evals';

/** Analytics days, `to` included; the leak reports reach back at most 31 days. */
export const DAYS: WindowSpec = { days: 7, maxDays: 366, inclusive: true };
const MONTH: WindowSpec = { days: 7, maxDays: 31, inclusive: true };
/** Spend rollups: whole days, of which the gateway leaves `to` out. */
const SPEND: WindowSpec = { days: 30, maxDays: 366 };
/** Request logs: instants, at most 31 days (a window over 7 days needs a narrowing filter). */
const INSTANTS: WindowSpec = { days: 1, maxDays: 31, timestamps: true };

/** The use of subscription accounts: both days count, and the gateway has names of its own for them. */
const SUBSCRIBED: WindowSpec = {
  days: 30,
  maxDays: 3660,
  inclusive: true,
  names: { from: 'start_date', to: 'end_date' },
};

const TOOL_POLICIES = ['allow', 'deny', 'require_approval'];

/** How a request can end (`request_logs.outcome`). */
const OUTCOMES = [
  'success',
  'client_cancelled',
  'rejected_auth',
  'rejected_forbidden',
  'rejected_invalid',
  'rejected_rate_limit',
  'rejected_budget',
  'upstream_error',
  'gateway_error',
  'unavailable',
  'blocked_by_guardrail',
  'aborted_by_plugin',
];

/** What else a request is known by, for who chooses to see it. */
const LOG_EXTRA = ['request_id', 'outcome', 'provider', 'route_family', 'session_id', 'trace_id', 'sample_weight', 'sampled'];

const LOG_FILTERS = [
  'org_id',
  'team_id',
  'key_id',
  'user_id',
  'model_group_id',
  'provider',
  'route_family',
  { name: 'outcome', options: OUTCOMES },
  'http_status',
  'session_id',
  'tag',
  'guardrail_id',
  'tool',
  'min_duration_ms',
  'request_id_prefix',
  'trace_id',
];

/** The filters of requests that are not asked for every day. */
const LOG_MORE = [
  { key: 'sender', filters: ['org_id', 'user_id'] },
  { key: 'answer', filters: ['provider', 'route_family', 'http_status', 'min_duration_ms'] },
  { key: 'trace', filters: ['session_id', 'request_id_prefix', 'trace_id'] },
  { key: 'used', filters: ['tag', 'guardrail_id', 'tool'] },
];

const DETAIL = {
  path: `${REQUEST_LOGS}/{request_id}`,
  body: { path: `${REQUEST_LOGS}/{request_id}/body`, needs: 'request_logs:read_body' },
};

const SAMPLED = { field: 'sampled', text: 'logs.sampled_notice' };

/** How a list of requests shows them. */
const REQUESTS: Omit<ListPanel, 'kind' | 'path'> = {
  idField: 'request_id',
  shows: 'request',
  columns: ['result', 'time', 'what_happened', 'key', 'model', 'status', 'took', ...LOG_EXTRA],
  opens: 'what_happened',
  extra: LOG_EXTRA,
  secondary: ['key'],
  detail: DETAIL,
  flag: SAMPLED,
};

/** The gateway reads more than a week of requests only of one organization, team and so on. */
const NARROWED = {
  ...INSTANTS,
  narrowBeyond: {
    days: 7,
    filters: ['org_id', 'team_id', 'key_id', 'user_id', 'session_id', 'trace_id', 'request_id_prefix', 'tool'],
  },
};

const LOG_SHORTCUTS = [
  { key: 'key_refused', filters: { outcome: 'rejected_auth' } },
  { key: 'too_many', filters: { outcome: 'rejected_rate_limit' } },
  { key: 'provider_error', filters: { outcome: 'upstream_error' } },
  { key: 'blocked', filters: { outcome: 'blocked_by_guardrail' } },
  { key: 'slow', filters: { min_duration_ms: '10000' } },
];

/** The request logs of one session: the route takes no window, a session is read whole. */
const sessionLogs = (): ListPanel => list('/admin/v1/sessions/{session_id}/request-logs', REQUESTS);

/** Request logs of one narrowing, with each row's detail and, for who may read bodies, its body. */
export const logs = (path: string, rest: Omit<ListPanel, 'kind' | 'path'> = {}): ListPanel =>
  list(path, { ...REQUESTS, window: INSTANTS, ...rest });

/** Whose spend the gateway adds up. */
export const SPEND_SCOPES = ['user', 'team', 'org', 'key', 'project', 'end_user', 'agent', 'tag', 'membership'];

/** Which `group_by` dimensions `SpendAdmin` accepts for scopes that differ from `[resource, provider]`. */
const SPEND_GROUPS: Readonly<Record<string, readonly string[]>> = {
  team: ['resource', 'provider', 'user'],
  tag: ['resource', 'provider', 'tag'],
  agent: [],
};

/** Spend rollups. `groups` are the groupings the gateway has for the scope of `path`; none where there
 * is one only, or where `path` names it: the gateway reads no parameter that is there twice. */
export const spend = (
  path = '/admin/v1/spend?scope_type={scope_type}&scope_id={scope_id}',
  groups: readonly string[] = ['resource', 'provider', 'user', 'tag'],
): ListPanel =>
  list(path, {
    params: { scope_type: SPEND_SCOPES },
    idField: 'resource_id',
    filters: [
      ...(groups.length === 0
        ? []
        : [
            {
              name: 'group_by',
              options: groups,
              ...(path.includes('{scope_type}')
                ? {
                    optionsFor: ({ scope_type = '' }: Readonly<Record<string, string>>) =>
                      SPEND_GROUPS[scope_type] ?? ['resource', 'provider'],
                  }
                : {}),
            },
          ]),
      { name: 'granularity', options: ['day', 'month'] },
    ],
    columns: [
      'period_start',
      'resource_kind',
      'resource_id',
      'provider',
      'user_id',
      'cost',
      'metered_only_cost',
      'requests',
      'input_tokens',
      'output_tokens',
      'cache_read_tokens',
      'cache_write_tokens',
    ],
    window: SPEND,
  });

/** Usage, log and analytics pages. */
export const usageSpecs: Readonly<Record<string, PageSpec>> = {
  home: {
    overview_cards: report('/admin/v1/analytics/overview', { window: { ...DAYS, fixed: true } }),
    recent_requests: list(`${REQUEST_LOGS}?limit=10`, {
      detail: { path: `${REQUEST_LOGS}/{request_id}` },
      idField: 'request_id',
      columns: ['request_id', 'started_at', 'outcome', 'http_status', 'requested_model', 'provider', 'duration_ms'],
      secondary: ['started_at', 'outcome', 'requested_model'],
      window: { days: 6, maxDays: 31, timestamps: true, fixed: true },
    }),
    bundled_release_notes_without_network: widget('release_notes'),
  },
  usage: {
    cost_models_keys_users_mcp_endpoints_errors_tabs: [
      widget('spend_overview', 'spend:read'),
      spend(),
      report('/admin/v1/analytics/requests', {
        readers: 'analytics:read',
        filters: [{ name: 'group_by', options: ['route_family', 'status'] }],
        window: DAYS,
      }),
      report('/admin/v1/analytics/errors', { readers: 'analytics:read', window: DAYS }),
      report('/admin/v1/analytics/tools', { readers: 'analytics:read', window: DAYS }),
    ],
    entity_views_team_org_tag_customer_agent: [
      spend(),
      report('/admin/v1/analytics/tags', { readers: 'analytics:read', window: DAYS }),
      note('usage.agent_spend_note'),
    ],
    user_agent_analytics: report('/admin/v1/analytics/user-agents', { readers: 'analytics:read', window: DAYS }),
    subscription_accounts: [
      report(`${SUBSCRIPTION_ACCOUNTS}/usage`, { readers: 'subscription_accounts:read', window: SUBSCRIBED }),
      list(SUBSCRIPTION_ACCOUNTS, {
        readers: 'subscription_accounts:read',
        detail: { path: `${SUBSCRIPTION_ACCOUNTS}/{id}` },
        columns: ['name', 'provider', 'account_id', 'label', 'monthly_fee', 'currency', 'billing_period_start', 'org_id', 'id', 'version'],
        secondary: ['provider', 'account_id'],
        create: {
          method: 'POST',
          path: SUBSCRIPTION_ACCOUNTS,
          needs: 'subscription_accounts:write',
          fields: [
            text('name', true),
            // The gateway has seats of no other provider.
            choice('provider', ['chatgpt'], true),
            text('account_id', true),
            text('label'),
            text('monthly_fee', true),
            text('currency'),
            day('billing_period_start', true),
            text('org_id'),
          ],
        },
        rowActions: [
          row('delete', 'DELETE', `${SUBSCRIPTION_ACCOUNTS}/{id}`, {
            confirm: true,
            etagFrom: `${SUBSCRIPTION_ACCOUNTS}/{id}`,
            needs: 'subscription_accounts:write',
          }),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${SUBSCRIPTION_ACCOUNTS}/{id}`,
              needs: 'subscription_accounts:write',
              fields: [
                text('name'),
                text('label'),
                text('monthly_fee'),
                text('currency'),
                day('billing_period_start'),
              ],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    export_with_progress: widget('spend_export', 'spend:read'),
  },
  'model-insights': {
    daily_weekly_share_and_change: report('/admin/v1/analytics/model-insights', {
      filters: [{ name: 'granularity', options: ['day', 'week'] }],
      window: { days: 30, maxDays: 366, inclusive: true },
    }),
  },
  logs: {
    request_logs_filter_detail_session_body_permission: [
      note('logs.cost_display_note'),
      logs(REQUEST_LOGS, { filters: LOG_FILTERS, more: LOG_MORE, shortcuts: LOG_SHORTCUTS, window: NARROWED }),
      sessionLogs(),
    ],
    audit_logs: list('/admin/v1/audit-logs', {
      readers: 'audit:read',
      detail: { path: '/admin/v1/audit-logs/{id}' },
      filters: ['org_id', 'actor_id', 'target_kind', 'target_id', 'action'],
      columns: ['at', 'action', 'target_kind', 'target_id', 'actor_kind', 'actor_id', 'org_id', 'id'],
      opens: 'action',
      window: { days: 7, maxDays: 31, timestamps: true },
    }),
    deleted_keys: list('/admin/v1/keys?state=deleted', { columns: ['name', 'state', 'team_id', 'key', 'expires_at', 'id'], shows: 'key', secondary: ['key'] }),
    deleted_teams: list('/admin/v1/teams?state=deleted'),
    sampled_data_notice: note('logs.sampled_notice'),
  },
  'cost-optimization': {
    usage_tab: report('/admin/v1/analytics/model-insights', { window: { days: 30, maxDays: 366, inclusive: true } }),
    prompt_caching_leaks: [
      report('/admin/v1/analytics/prompt-caching', { window: MONTH }),
      report('/admin/v1/analytics/prompt-caching/leaky-keys', { window: MONTH }),
    ],
    prompt_compression: list('/admin/v1/plugins', {
      detail: { path: '/admin/v1/plugins/{id}' },
      columns: ['id', 'kind', 'enabled', 'position', 'owner_org', 'credential_id', 'version'],
      secondary: ['kind'],
      create: {
        method: 'POST',
        path: '/admin/v1/plugins',
        needs: 'plugins:write',
        fields: [
          { name: 'kind', required: true },
          { name: 'position', type: 'number', required: true },
          { name: 'params', type: 'json' },
          { name: 'credential_id' },
          { name: 'owner_org' },
        ],
      },
      rowActions: [
        {
          key: 'delete',
          method: 'DELETE',
          path: '/admin/v1/plugins/{id}',
          confirm: true,
          etagFrom: '/admin/v1/plugins/{id}',
          needs: 'plugins:write',
        },
      ],
    }),
    router_benchmarks: report('/admin/v1/router-profiles/{id}/benchmarks', {
      filters: ['start_date', 'end_date', 'api_key_id', 'user_id'],
    }),
    // No `needs`: the gateway decides who may start or stop a job and refuses everyone else.
    shadow_eval: list(SHADOW_EVALS, {
      detail: { path: `${SHADOW_EVALS}/{id}` },
      columns: ['id', 'direction', 'router_group_ids', 'models', 'judge_model', 'shadow_percentage', 'active', 'created_at', 'org_id'],
      secondary: ['direction', 'created_at'],
      create: {
        method: 'POST',
        path: SHADOW_EVALS,
        fields: [
          several('router_names', ROUTERS, true),
          text('shadow_percentage', true),
          choice('direction', ['forward', 'reverse']),
          text('org_id'),
          several('key_ids', { ids: 'key' }),
          several('team_ids', { ids: 'team' }),
          several('user_ids', { ids: 'user' }),
          named('baseline_model', ONE_MODEL),
          named('judge_model', ONE_MODEL),
          num('duration_days'),
          text('max_budget'),
          several('models', { names: 'model_group' }),
        ],
      },
      rowActions: [row('stop', 'POST', `${SHADOW_EVALS}/{id}/stop`, { confirm: true })],
    }),
  },
  'guardrails-monitor': {
    overview: report('/admin/v1/analytics/guardrails', { window: DAYS }),
    detail_and_distribution: report('/admin/v1/analytics/guardrails/{id}', { window: DAYS }),
    // One guardrail does not narrow the read enough for more than a week.
    log_drilldown: logs(`${REQUEST_LOGS}?guardrail_id={guardrail_id}`, { window: { ...INSTANTS, maxDays: NARROWED.narrowBeyond.days } }),
    // Frontend only, kept in this browser (user ruling 2026-12-04).
    evaluation_settings: widget('evaluation_settings'),
    compliance_checks: report('/admin/v1/compliance/{regulation}?request_id={request_id}', {
      params: { regulation: ['eu-ai-act', 'gdpr'] },
    }),
  },
  'tool-policies': {
    registry_and_default_policy: [
      list('/admin/v1/tools', {
        detail: { path: '/admin/v1/tools/{id}' },
        filters: ['name'],
        columns: ['name', 'kind', 'owner_org', 'policy', 'id', 'server_id'],
        secondary: ['kind', 'policy'],
        // The first policy of a tool is set without a version; a policy is replaced at the version read.
        rowForms: [
          {
            action: 'set_policy',
            submit: {
              method: 'PUT',
              path: '/admin/v1/tools/{id}/policy',
              needs: 'tools:write',
              fields: [choice('policy', TOOL_POLICIES, true)],
            },
            when: { row: { field: 'policy', present: false } },
          },
          {
            action: 'replace_policy',
            submit: {
              method: 'PUT',
              path: '/admin/v1/tools/{id}/policy',
              needs: 'tools:write',
              fields: [choice('policy', TOOL_POLICIES, true)],
            },
            version: 'policy.version',
            from: { policy: 'policy.policy' },
            when: { row: { field: 'policy', present: true } },
          },
        ],
      }),
      report('/admin/v1/tools/policy-options'),
    ],
    per_key_team_overrides: list('/admin/v1/tools/{tool_id}/overrides', {
      columns: ['id', 'target', 'policy', 'version'],
      secondary: ['target', 'policy'],
      create: {
        method: 'POST',
        path: '/admin/v1/tools/{tool_id}/overrides',
        needs: 'tools:write',
        fields: [{ name: 'key_id' }, { name: 'team_id' }, choice('policy', TOOL_POLICIES, true)],
      },
      rowActions: [remove('/admin/v1/tools/{tool_id}/overrides/{id}', 'tools:write')],
    }),
    detail_logs_and_spend: [
      report('/admin/v1/analytics/tools', { readers: 'analytics:read', window: DAYS }),
      logs(`${REQUEST_LOGS}?tool={tool}`),
    ],
  },
  lens: {
    basic_trace_browser_by_trace_id_and_session: [
      logs(`${REQUEST_LOGS}?trace_id={trace_id}`),
      sessionLogs(),
    ],
    jump_to_own_otel_backend_via_template: [
      widget('trace_link', ['platform', 'settings:read']),
      setting('/admin/v1/settings/observability', {
        readers: ['platform', 'settings:read'],
        value: 'value',
        needs: 'settings:write',
        ...settingFields('observability', 'lens.jump_to_own_otel_backend_via_template'),
      }),
    ],
  },
};
