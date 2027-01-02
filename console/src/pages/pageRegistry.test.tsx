import { readdirSync, readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import type { Me } from '../api/client';
import { request } from '../api/request';
import { callerOf } from '../auth/AuthProvider';
import { LOCALES } from '../i18n';
import en from '../i18n/locales/en.json';
import { AGENT_SECRETS } from './custom/AgentBuilder';
import { builtPageIds, offeredSections, specs } from './registry';
import { filterName } from './kit/listAddress';
import { listPathOf, objectKindOf } from './kit/ObjectPicker';
import type { ObjectKind } from './kit/ObjectPicker';
import { coversOf } from './kit/Panels';
import { flatten, writeAt } from './kit/settingDraft';
import { blockTitle, isOffered, panelsOf } from './kit/types';
import type { Field, FieldType, Filter, ListPanel, RowForm, Submit } from './kit/types';
import { presetFits, presetsOf } from './kit/window';
import { bodyFields, bodyOf, fixedIn, hasTwoViews, pathParams, prefill, rowBody, rowDocument, takeBody, takeRow, writtenBody } from './kit/write';
import type { Body, Misfit } from './kit/write';
import { adminPanelGroups } from './specs/adminPanel';
import { navGroups, pages, publicPageIds, sectionsOf } from '../routes';
import { connectGateway } from '../test/gateway';
import { signIn, strictI18n, strictI18nFor } from '../test/harness';
import { settingPanels } from '../test/pages';
import { placeOf } from '../test/places';

const messages = en as Record<string, string>;

interface Schema {
  $ref?: string;
  type?: string | readonly string[];
  format?: string;
  enum?: readonly unknown[];
  items?: Schema;
  properties?: Readonly<Record<string, Schema>>;
  additionalProperties?: Schema | boolean;
  required?: readonly string[];
  allOf?: readonly Schema[];
  oneOf?: readonly Schema[];
  anyOf?: readonly Schema[];
}
interface Content {
  content?: Readonly<Record<string, { schema?: Schema }>>;
}
interface Described {
  paths: Readonly<Record<string, Readonly<Record<string, { requestBody?: Content; responses?: Readonly<Record<string, Content>> }>>>>;
  components: { schemas: Readonly<Record<string, Schema>> };
}

/** What the gateway says of its management API. */
const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as Described;
const unnamed = (path: string) => path.split('?')[0]?.replace(/\{\w+\}/g, '{}') ?? '';
const routes = new Map(Object.entries(api.paths).map(([path, operations]) => [unnamed(path), operations]));
/** Whether the parts of `path` are those of `route`, which has any where it has `{}`. */
const isAt = (route: string, path: string): boolean => {
  const [parts, others] = [path.split('/'), route.split('/')];
  return others.length === parts.length && others.every((part, at) => part === '{}' || part === parts[at]);
};
/** What the gateway does at `path`, which may name one of what a route has at a `{name}`. */
const operationOf = (method: string, path: string) =>
  (routes.get(unnamed(path)) ?? [...routes].find(([route]) => isAt(route, unnamed(path)))?.[1])?.[method.toLowerCase()];

/** What `schema` comes to where it refers to another one, is put together from several or can also be null. */
function resolved(schema: Schema | undefined): Schema | undefined {
  if (schema?.$ref !== undefined) return resolved(api.components.schemas[schema.$ref.split('/').at(-1) ?? '']);
  if (schema?.allOf !== undefined) {
    const parts = schema.allOf.map(resolved);
    const properties = Object.assign({}, ...parts.map((part) => part?.properties)) as NonNullable<Schema['properties']>;
    return { type: 'object', properties, required: parts.flatMap((part) => part?.required ?? []) };
  }
  const other = [...(schema?.oneOf ?? []), ...(schema?.anyOf ?? [])].filter(({ type }) => type !== 'null');
  return other.length === 1 ? resolved(other[0]) : schema;
}
const jsonOf = (of: Content | undefined): Schema | undefined => resolved(of?.content?.['application/json']?.schema);

/** Every field a form of a page asks for, with what the gateway says of the member of the body it is. */
function askedFields(): { at: string; field: Field; schema: Schema | undefined }[] {
  const found: { at: string; field: Field; schema: Schema | undefined }[] = [];
  const walk = (value: unknown, at: string, write: { method?: string; path?: string }) => {
    if (typeof value !== 'object' || value === null) return;
    const { method = write.method, path = write.path, fields } = value as { method?: string; path?: string; fields?: unknown };
    if (Array.isArray(fields) && method !== undefined && path !== undefined) {
      const body = jsonOf(operationOf(method, path)?.requestBody);
      for (const field of fields as readonly Field[]) {
        found.push({ at: `${at} ${method} ${path} ${field.name}`, field, schema: resolved(body?.properties?.[field.name]) });
      }
    }
    for (const inner of Object.values(value)) walk(inner, at, { ...(method === undefined ? {} : { method }), ...(path === undefined ? {} : { path }) });
  };
  for (const [page, spec] of Object.entries(specs)) {
    for (const [fn, entry] of Object.entries(spec)) walk(entry, `${page}.${fn}`, {});
  }
  return found;
}

// What is known of the forms: the cases on writing a request as JSON compare the pages with it.

/** The forms that are one JSON box: that is their request already, so there is no form to change to. One that is given
 * fields can be written as both, and comes off this list. */
const ONE_BOX: readonly string[] = [
  'admin-panel.group_to_role_mapping POST /admin/v1/identity-providers/{idp_id}/role-mappings',
  'admin-panel.idp_crud_and_test POST /admin/v1/identity-providers',
  'admin-panel.org_email_domains POST /admin/v1/org-email-domains',
  'admin-panel.scim_tokens_shown_once POST /admin/v1/identity-providers/{idp_id}/scim-tokens',
  'agents.agent_card_discovery POST /admin/v1/agents/discover',
  'agents.registry_crud POST /admin/v1/agents',
  'guardrails.blocked_words_validate POST /admin/v1/content-filter-lists/validate',
  'guardrails.instance_crud POST /admin/v1/guardrails',
  'guardrails.test_apply POST /admin/v1/guardrails/test',
  'logging-and-alerts.alert_settings_thresholds_dedup_silence POST /admin/v1/alert-silences',
  'logging-and-alerts.alert_type_routes POST /admin/v1/alert-routes',
  'logging-and-alerts.ms_teams POST /admin/v1/alert-channels',
  'memory.list_edit_delete_by_user_and_team PUT /admin/v1/memories/{id}',
  'policies.attachments_and_impact_estimate POST /admin/v1/policy-attachments',
  'policies.attachments_and_impact_estimate POST /admin/v1/policy-attachments/estimate-impact',
  'policies.policy_versions_draft_publish_archive POST /admin/v1/policies',
  'policies.policy_versions_draft_publish_archive PUT /admin/v1/policies/{id}/status',
  'policies.resolve_and_pipeline_test POST /admin/v1/policies/resolve',
  'policies.resolve_and_pipeline_test POST /admin/v1/policies/test-pipeline',
  'policies.templates_enrich_suggest_test POST /admin/v1/policy-templates/enrich',
  'policies.templates_enrich_suggest_test POST /admin/v1/policy-templates/suggest',
  'policies.templates_enrich_suggest_test POST /admin/v1/policy-templates/test',
  'prompts.crud_versions_environments POST /admin/v1/prompts',
  'prompts.dotprompt_convert POST /admin/v1/prompts/convert-dotprompt',
  'search-tools.crud POST /admin/v1/search-tools',
  'skills.plugin_marketplace_register_toggle_delete POST /admin/v1/claude-code-plugins',
];

/** The forms whose PUT need not have every member. What it does not write is lost, or stays, as the gateway has it. */
const REPLACING: readonly string[] = [
  'access-groups.crud PUT /admin/v1/access-groups/{id}/members',
  'mcp-servers.server_crud_import_discover_openapi PUT /admin/v1/mcp-servers/{id}',
  'models-and-endpoints.access_group_assignment PUT /admin/v1/access-groups/{id}/members',
];

/** The sources that make something with a request of their own and offer no JSON for it, and why. */
const NO_JSON: Readonly<Record<string, string>> = {
  'api/client.ts': 'the key of the playground, which the page makes by itself: there is no form',
  'aria/operations.ts': 'what the assistant may do: it is asked for in words and confirmed on a card',
  'pages/custom/playgroundState.tsx': 'makes the caller a member of the team that is chosen: there is no form',
  'pages/kit/write.ts': 'makes a user out of an email, which is a step of sending another form',
  'pages/widgets/SpendExport.tsx': 'an export of what was spent, which is no resource',
  'shell/Login.tsx': 'the first administrator, which is a way to sign in',
};

/** How many forms there are at least that can be written as JSON: of something new or on their own, and in the details of
 * a row; and how many of all of them have a secret in their request. A walk that finds fewer has lost some. */
const AT_LEAST = { written: 59, inRows: 33, withSecrets: 12 };
const FEWER = 'fewer forms than AT_LEAST: the walk misses some, or pages gave them up and it is to be lowered';

/** The members that openapi/admin.json calls an object and says in words are a text, or a list of them. */
const TEXTS: readonly string[] = ['POST /admin/v1/vector-stores/{id}/search query'];

/** One kind of credential, as the gateway tells what a payload of it holds (`AWS_FIELDS` of `credential.rs`). Of a kind
 * that it says nothing of, all is covered, and a secret that is forgotten would not be missed. */
const KIND = {
  kind: 'aws',
  creatable: true,
  gateway_only: false,
  general: true,
  needs_origins: false,
  fields: [
    { name: 'secret_access_key', input: 'text', need: 'own_identity', secret: true, options: [], only_with: null },
    { name: 'role_arn', input: 'text', need: 'optional', secret: false, options: [], only_with: null },
  ],
} as const;

/** A form that a page declares. `at` says which: its page and function, and what it sends where. */
interface Declared {
  at: string;
  submit: Submit;
  /** Of one in the details of a row: how it is filled in, and the list that the row is in. */
  row?: { form: RowForm; list: ListPanel };
}

/** Every form of the pages, wherever in their declarations it stands. An action that only has a button is told by its
 * `key`, and a setting by its `kind`. */
function declaredForms(): readonly Declared[] {
  const found: Declared[] = [];
  const walk = (value: unknown, at: string, list?: ListPanel, form?: RowForm): void => {
    if (typeof value !== 'object' || value === null) return;
    const held = value as { kind?: string; key?: string; method?: string; path?: string; submit?: Submit };
    if (held.method !== undefined && held.path !== undefined && held.kind === undefined && held.key === undefined) {
      const row = list === undefined || form === undefined ? {} : { row: { form, list } };
      found.push({ at: `${at} ${held.method} ${held.path}`, submit: value as Submit, ...row });
      return;
    }
    const around = held.kind === 'list' ? (value as ListPanel) : list;
    const own = held.kind === undefined && held.submit !== undefined ? (value as RowForm) : undefined;
    for (const inner of Object.values(value)) walk(inner, at, around, own);
  };
  for (const [page, spec] of Object.entries(specs)) {
    for (const [fn, entry] of Object.entries(spec)) walk(entry, `${page}.${fn}`);
  }
  return found;
}

/** Those of them that can be written as JSON too. */
const formsWithJson = (): readonly Declared[] => declaredForms().filter(({ submit }) => hasTwoViews(submit));

/** The members of the body that `method` takes at `path`. */
function bodyAt(method: string, path: string): Schema & Required<Pick<Schema, 'properties'>> {
  const body = jsonOf(operationOf(method, path)?.requestBody);
  if (body?.properties === undefined) throw new Error(`openapi/admin.json does not say what ${method} ${path} takes`);
  return { ...body, properties: body.properties };
}

/** The members of the body of `submit` that it need not have. */
function optionalIn({ method, path }: Submit): readonly string[] {
  const { properties, required = [] } = bodyAt(method, path);
  return Object.keys(properties).filter((name) => !required.includes(name));
}

/** The paths in what `schema` describes of all that is a secret: with `x` for a name that the caller chooses, and 0
 * for an entry of a list. */
function secretsIn(schema: Schema | undefined, path = ''): readonly string[] {
  const of = resolved(schema);
  const at = (name: string) => (path === '' ? name : `${path}.${name}`);
  if (of?.format === 'password') return [of.type].flat().includes('object') ? [path, at('x')] : [path];
  return [
    ...Object.entries(of?.properties ?? {}).flatMap(([name, member]) => secretsIn(member, at(name))),
    ...(typeof of?.additionalProperties === 'object' ? secretsIn(of.additionalProperties, at('x')) : []),
    ...(of?.items === undefined ? [] : secretsIn(of.items, at('0'))),
    ...[...(of?.oneOf ?? []), ...(of?.anyOf ?? [])].flatMap((one) => secretsIn(one, path)),
  ];
}

/** Something of the type that `schema` describes, with everything in it. Another `n` makes another one. */
function valueOf(schema: Schema | undefined, n: number): unknown {
  const of = resolved(schema);
  const one = of?.oneOf?.[0] ?? of?.anyOf?.[0];
  if (one !== undefined) return valueOf(one, n);
  if (of?.enum !== undefined) return of.enum[n % of.enum.length];
  switch ([of?.type].flat().find((type) => type !== 'null')) {
    case 'string':
      return of?.format === 'date-time' ? `2026-01-0${String(n)}T03:04:05Z` : `text ${String(n)}`;
    case 'integer':
      return n;
    case 'number':
      return n + 0.5;
    case 'boolean':
      return n % 2 === 1;
    case 'array':
      return [valueOf(of?.items, n)];
    default: {
      const members = Object.entries(of?.properties ?? {}).map(([name, member]) => [name, valueOf(member, n)]);
      const more = typeof of?.additionalProperties === 'object' ? valueOf(of.additionalProperties, n) : n;
      return Object.fromEntries(members.length === 0 ? [[`name ${String(n)}`, more]] : members) as Body;
    }
  }
}

/** The request of `submit` with everything in it that the gateway takes, but for what the row decides. A day, an instant
 * and a name with a prefix are texts to the gateway, and to the form only those that are one. */
function wholeBody(submit: Submit, n: number): Body {
  const { properties } = bodyAt(submit.method, submit.path);
  const members = Object.entries(properties).filter(([name]) => submit.rowFields?.includes(name) !== true);
  const made = members.map(([name, schema]) => {
    const type = bodyFields(submit).find((field) => field.name === name)?.type;
    if (type === 'day') return [name, `2026-01-0${String(n)}`];
    if (type === 'time') return [name, `2026-01-0${String(n)}T03:04:05Z`];
    if (TEXTS.includes(`${submit.method} ${submit.path} ${name}`)) return [name, `text ${String(n)}`];
    const value = valueOf(schema, n);
    return [name, submit.prefix?.field === name ? `${submit.prefix.value}${String(value)}` : value];
  });
  return { ...(Object.fromEntries(made) as Body), ...submit.body };
}

/** A row of `list` that has `form`, as it is read for its details, or as the list has it when it has no read of its own.
 * Where the gateway does not say what is in one, it is what was written to it with the form. */
function rowOf(list: ListPanel, { submit, when }: RowForm, n: number): unknown {
  const reply = jsonOf(operationOf('GET', list.detail?.path ?? list.path)?.responses?.['200']);
  if (reply === undefined) throw new Error(`openapi/admin.json does not say what GET ${list.detail?.path ?? list.path} answers`);
  const { items, data } = reply.properties ?? {};
  const row = list.detail === undefined ? resolved(resolved(items ?? data)?.items) : reply;
  const read = row?.properties === undefined ? wholeBody(submit, n) : valueOf(row, n);
  return when?.row?.present === false ? writeAt(read, when.row.field, null) : read;
}

describe('page registry', () => {
  it('every registered page is built by the console', () => {
    const unbuilt = pages.map((page) => page.id).filter((id) => !builtPageIds.includes(id));
    expect(unbuilt).toEqual([]);
  });

  it('every page has a navigation label and unique path', () => {
    for (const page of pages) expect(messages[`nav.${page.id}`], page.id).toBeDefined();
    const paths = pages.map((page) => page.path);
    expect(new Set(paths).size).toBe(paths.length);
  });

  it('every function of a spec page has a heading and at least one panel', () => {
    for (const page of pages) {
      const spec = specs[page.id];
      if (spec === undefined) continue;
      expect(Object.keys(spec).sort(), page.id).toEqual([...page.functions].sort());
      for (const fn of page.functions) {
        expect(messages[`pages.${page.id}.${fn}`], `${page.id}.${fn}`).toBeDefined();
        const entry = spec[fn];
        expect(entry, `${page.id}.${fn}`).toBeDefined();
        if (entry !== undefined) expect(panelsOf(entry).length, `${page.id}.${fn}`).toBeGreaterThan(0);
      }
    }
  });

  it('every section a page has is one the search can open', () => {
    for (const page of pages) {
      const opened = page.functions.filter((fn) => placeOf(page, fn).kind === 'section');
      expect(sectionsOf(page), page.id).toEqual(opened);
      for (const fn of opened) expect(messages[`pages.${page.id}.${fn}`], `${page.id}.${fn}`).toBeDefined();
    }
  });

  it('the admin panel groups hold each of its functions exactly once', () => {
    const functions = pages.find((page) => page.id === 'admin-panel')?.functions ?? [];
    expect(functions).toHaveLength(16);
    expect(adminPanelGroups.flatMap((group) => group.keys).sort()).toEqual([...functions].sort());
    for (const group of adminPanelGroups) expect(messages[group.title], group.title).toBeDefined();
  });

  it('every list whose route has a single read declares it', () => {
    const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as { paths: Record<string, { get?: unknown }> };
    const unnamed = (path: string) => path.replace(/\{\w+\}/g, '{}');
    const reads = new Set(Object.entries(api.paths).flatMap(([path, { get }]) => (get === undefined ? [] : [unnamed(path)])));
    const without: string[] = [];
    for (const [page, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) {
        for (const panel of panelsOf(entry)) {
          if (panel.kind !== 'list') continue;
          const [route = '', query = ''] = panel.path.split('?');
          const single = `${unnamed(route)}/{}`;
          if (!reads.has(single)) continue;
          // The gateway answers 404 to the single read of what is deleted, and of a team the caller
          // is not in yet.
          if (/state=deleted|joinable=true/.test(query)) {
            expect(panel.detail, `${page}.${fn}`).toBeUndefined();
            without.push(`${page}.${fn}`);
          } else expect(panel.detail?.path, `${page}.${fn}`).toBe(`${route}/{${panel.idField ?? 'id'}}`);
        }
      }
    }
    expect(without.sort()).toEqual([
      'logs.deleted_keys',
      'logs.deleted_teams',
      'teams.deleted_teams_view',
      'teams.joinable_teams',
    ]);
  });

  it('every field, filter and path value of a panel has a label', () => {
    const missing = new Set<string>();
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const held = value as { kind?: unknown; path?: unknown; filters?: unknown; more?: unknown; search?: unknown; fields?: unknown };
      // The fields of a setting are named by their place in its document: the next case has them.
      if (held.kind === 'setting') return;
      const filters = Array.isArray(held.filters) ? (held.filters as Filter[]) : [];
      const more = Array.isArray(held.more) ? (held.more as { key: string; filters: string[] }[]) : [];
      const names = [
        ...(typeof held.path === 'string' ? pathParams(held.path) : []),
        ...filters.map(filterName),
        ...(Array.isArray(held.fields) ? (held.fields as { name: string; label?: string }[]).map((field) => field.label ?? field.name) : []),
      ];
      for (const name of names) if (messages[`fields.${name}`] === undefined) missing.add(`${at}: ${name}`);
      const texts = [
        ...filters.flatMap((filter) =>
          typeof filter === 'string' ? [] : filter.options.map((option) => `options.${filter.name}.${option}`),
        ),
        ...(typeof held.search === 'string' ? [`search.${held.search}`] : []),
        ...more.map(({ key }) => `filterGroups.${key}`),
      ];
      for (const text of texts) if (messages[text] === undefined) missing.add(`${at}: ${text}`);
      // What is asked for together is a filter of the list, and in one group.
      const grouped = more.flatMap((group) => group.filters);
      expect(filters.map(filterName)).toEqual(expect.arrayContaining(grouped));
      expect(new Set(grouped).size).toBe(grouped.length);
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    expect([...missing]).toEqual([]);
  });

  /** What the gateway accepts and nothing else, by page and function: fields, filters and path values.
   * A name that occurs more than once in a function has one entry for each set of values. */
  const SCOPES = 'key project team membership org end_user tag model_group agent_session mcp_server shadow_eval_job';
  const SPEND_SCOPES = 'user team org key project end_user agent tag membership';
  const ROUTER_KINDS = 'semantic complexity adaptive quality';
  const PLATFORM_ROLES = 'platform_admin platform_viewer billing_admin';
  const MCP_SERVER = {
    transport: ['http sse stdio openapi'],
    visibility: ['granted all_keys'],
    network_exposure: ['public internal_only'],
  };
  const FIXED: Record<string, Record<string, string[]>> = {
    'chat-usage.my_usage': { group_by: ['resource provider'], granularity: ['day month'] },
    'api-keys.list_filter_search': { state: ['active expired rotating blocked revoked'] },
    'api-keys.period_spend': { scope_type: [SCOPES] },
    'api-keys.reset_spend_via_adjustment': { scope_type: [SCOPES], period: ['day week month total'] },
    'access-groups.grant_to_org_team_key': { grantee_kind: ['org team project'], resource_kind: ['model_group access_group mcp_server mcp_toolset search_tool claude_code_plugin prompt skill agent sandbox_profile'] },
    'access-groups.group_budget': { scope_type: [SCOPES] },
    'organizations.members_add_remove_role': { role: ['org_admin'] },
    'teams.members_incl_bulk': { role: ['team_admin member viewer'] },
    'teams.member_budget_adjustment': { scope_type: [SCOPES], period: ['day week month total'] },
    // Grouped by its path: a second `group_by` would make the gateway read neither.
    'teams.spend_by_member': { granularity: ['day month'] },
    'users.crud': {
      role: ['platform_admin platform_viewer org_admin team_admin project_admin member viewer billing_admin'],
      platform_role: [PLATFORM_ROLES],
    },
    'users.invite_and_resend': { role: ['org_admin team_admin member viewer'] },
    'logging-and-alerts.alert_settings_thresholds_dedup_silence': { name: ['outage slow hanging budget_alerts'] },
    'logging-and-alerts.email_event_settings': { event: ['user_invited key_created budget_alerts key_rotated'] },
    'guardrails-monitor.compliance_checks': { regulation: ['eu-ai-act gdpr'] },
    'guardrails.cel_rule_test': {
      mode: ['pre_call post_call during_call logging_only pre_mcp_call during_mcp_call post_mcp_call realtime_input_transcription'],
    },
    'mcp-servers.server_crud_import_discover_openapi': MCP_SERVER,
    'mcp-servers.submissions_and_toolsets': MCP_SERVER,
    'agents.make_public': { visibility: ['public private'] },
    // The spend of an agent has one grouping.
    'agents.agent_spend': { granularity: ['day month'] },
    'skills.hosted_skills': { visibility: ['public private'] },
    'workflows.runs_list_detail_events_messages': { status: ['pending running paused completed failed'] },
    'model-hub-table.visibility_toggles_for_groups_agents_servers': { visibility: ['public private'] },
    'models-and-endpoints.group_and_deployment_crud_enable_disable': {
      kind: ['exact wildcard'],
      visibility: ['public private'],
    },
    'models-and-endpoints.health_manual_latest_history': { source: ['probe manual circuit'] },
    'models-and-endpoints.catalog_source_and_reload': { doc_kind: ['price_catalog beta_headers'] },
    'models-and-endpoints.smart_router_config_test_validate': { kind: [ROUTER_KINDS] },
    'models-and-endpoints.passthrough_endpoints': { auth: ['required none'] },
    'models-and-endpoints.per_model_spend': { scope_type: [SPEND_SCOPES] },
    'cost-tracking.catalog_versions_activate_rollback': { doc_kind: ['price_catalog beta_headers'] },
    'usage.cost_models_keys_users_mcp_endpoints_errors_tabs': {
      scope_type: [SPEND_SCOPES],
      group_by: ['resource provider user tag', 'route_family status'],
      granularity: ['day month'],
    },
    'usage.entity_views_team_org_tag_customer_agent': {
      scope_type: [SPEND_SCOPES],
      group_by: ['resource provider user tag'],
      granularity: ['day month'],
    },
    'usage.subscription_accounts': { provider: ['chatgpt'] },
    'model-insights.daily_weekly_share_and_change': { granularity: ['day week'] },
    'logs.request_logs_filter_detail_session_body_permission': {
      outcome: [
        'success client_cancelled rejected_auth rejected_forbidden rejected_invalid rejected_rate_limit rejected_budget ' +
          'upstream_error gateway_error unavailable blocked_by_guardrail aborted_by_plugin',
      ],
    },
    'guardrails.instance_crud': { target_kind: ['guardrail integration'] },
    'cost-optimization.shadow_eval': { direction: ['forward reverse'] },
    'tool-policies.registry_and_default_policy': { policy: ['allow deny require_approval'] },
    'tool-policies.per_key_team_overrides': { policy: ['allow deny require_approval'] },
  };

  it('every fixed value of the gateway is a choice', () => {
    const offered: Record<string, Record<string, string[]>> = {};
    const typed = new Set<string>();
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const held = value as { kind?: unknown; path?: unknown; params?: Record<string, readonly string[]>; filters?: unknown; fields?: unknown };
      if (held.kind === 'setting') return;
      const add = (name: string, options: readonly string[] | undefined) => {
        if (options === undefined) {
          if (FIXED[at]?.[name] !== undefined) typed.add(`${at}: ${name}`);
          return;
        }
        const sets = ((offered[at] ??= {})[name] ??= []);
        if (!sets.includes(options.join(' '))) sets.push(options.join(' '));
        for (const option of options) expect(messages[`options.${name}.${option}`], `${at}: ${name} ${option}`).toBeDefined();
      };
      for (const name of typeof held.path === 'string' && held.kind !== undefined ? pathParams(held.path) : []) add(name, held.params?.[name]);
      for (const filter of Array.isArray(held.filters) ? (held.filters as Filter[]) : []) {
        add(filterName(filter), typeof filter === 'string' ? undefined : filter.options);
      }
      for (const field of Array.isArray(held.fields) ? (held.fields as Field[]) : []) {
        if ((field.type ?? 'text') === 'text' || field.type === 'choice') add(field.name, field.type === 'choice' ? (field.options ?? []) : undefined);
      }
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    // None of them is left to be typed, anywhere in the function.
    expect([...typed]).toEqual([]);
    expect(offered).toEqual(FIXED);
  });

  it('every setting panel declares fields, their labels and their hints', () => {
    const panels = settingPanels();
    expect(panels).toHaveLength(22);
    for (const { section, panel } of panels) {
      expect(panel.fields.length, section).toBeGreaterThan(0);
      for (const { field } of flatten(panel.fields)) {
        for (const key of [field.text, `${field.text}.hint`]) expect(messages[key], `${section}: ${key}`).toBeDefined();
        const named = field.type === 'select' || field.optionText !== undefined;
        if (named) expect(field.options?.length, `${section}: ${field.path}`).toBeGreaterThan(0);
        if (field.optionText === 'nav') for (const id of field.options ?? []) expect(messages[`nav.${id}`], id).toBeDefined();
      }
      for (const key of [...panel.others, ...(panel.jsonOnly ?? []).map((held) => held.text)]) {
        expect(messages[key], `${section}: ${key}`).toBeDefined();
      }
    }
  });

  it('every id a page asks for that the gateway lists is chosen by its name', () => {
    const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as { paths: Record<string, { get?: unknown }> };
    const lists = new Set(Object.entries(api.paths).flatMap(([path, { get }]) => (get === undefined ? [] : [path])));
    // What the gateway has no list of to choose from: a trace, a session and a request of the logs.
    const unlisted = new Set(['trace_id', 'session_id', 'request_id', 'tool']);
    const typed = new Set<string>();
    const kinds = new Set<ObjectKind>();
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) {
        for (const panel of panelsOf(entry)) {
          const asked =
            panel.kind === 'list'
              ? [panel, ...(panel.create === undefined ? [] : [panel.create]), ...(panel.listForms ?? []).map(({ submit }) => submit)]
              : panel.kind === 'form'
                ? [panel.submit]
                : panel.kind === 'report' || panel.kind === 'setting'
                  ? [panel]
                  : [];
          for (const { path, ...held } of asked) {
            const fields = 'fields' in held ? ((held.fields ?? []) as readonly Field[]) : [];
            const choices = fields.filter((field) => field.type === 'choice').map((field) => [field.name, field.options]);
            const options = { ...('params' in held ? held.params : {}), ...Object.fromEntries(choices) } as Record<string, unknown>;
            for (const name of pathParams(path)) {
              // What a scope is of depends on the type that is chosen beside it.
              if (name in options || unlisted.has(name) || (name === 'scope_id' && 'scope_type' in options)) continue;
              const kind = objectKindOf(name, path);
              if (kind === undefined) typed.add(`${id}.${fn}: ${path} ${name}`);
              else kinds.add(kind);
            }
          }
        }
      }
    }
    expect([...typed]).toEqual([]);
    for (const kind of kinds) {
      expect(lists.has(listPathOf(kind)), kind).toBe(true);
      for (const key of [`objects.${kind}`, `pickers.${kind}`]) expect(messages[key], key).toBeDefined();
    }
  });

  it('what a scope is of follows its type', () => {
    const path = '/admin/v1/spend?scope_type={scope_type}&scope_id={scope_id}';
    expect(objectKindOf('scope_id', path, { scope_type: 'team' })).toBe('team');
    expect(objectKindOf('scope_id', path, { scope_type: 'agent' })).toBe('agent');
    // A membership is in no list, and before a type is chosen there is nothing to list.
    expect(objectKindOf('scope_id', path, { scope_type: 'membership' })).toBeUndefined();
    expect(objectKindOf('scope_id', path)).toBeUndefined();
    expect(objectKindOf('scope_id', '/admin/v1/spend?scope_type=agent&scope_id={scope_id}')).toBe('agent');
    // So does who is granted something.
    expect(objectKindOf('grantee_id', '', { grantee_kind: 'project' })).toBe('project');
  });

  it('no form or filter leaves the id of what the gateway lists to be typed', () => {
    // Ids the gateway has no list of, or that are not of its own making.
    const unlisted = new Set(['id', 'scope_id', 'grantee_id', 'session_id', 'trace_id', 'file_id', 'account_id', 'actor_id', 'target_id']);
    const typed = new Set<string>();
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const held = value as { kind?: unknown; fields?: unknown; filters?: unknown };
      if (held.kind === 'setting') return;
      const fields = (Array.isArray(held.fields) ? (held.fields as Field[]) : []).filter((field) => (field.type ?? 'text') === 'text');
      const filters = (Array.isArray(held.filters) ? (held.filters as Filter[]) : []).filter((filter) => typeof filter === 'string');
      for (const name of [...fields.map((field) => field.name), ...filters]) {
        if (/(_id|_org)$/.test(name) && !unlisted.has(name) && objectKindOf(name) === undefined) typed.add(`${at}: ${name}`);
      }
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    expect([...typed]).toEqual([]);
  });

  it('no form leaves a provider, an address or a payload to be typed as text or JSON', () => {
    const own: Record<string, readonly FieldType[]> = {
      provider: ['provider', 'choice'],
      allowed_provider: ['provider', 'choice'],
      endpoint: ['endpoint'],
      payload: ['payload'],
    };
    const wrong: string[] = [];
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const { fields } = value as { fields?: unknown };
      for (const { name, type = 'text' } of Array.isArray(fields) ? (fields as Field[]) : []) {
        if (own[name]?.includes(type) === false) wrong.push(`${at}: ${name} (${type})`);
      }
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    expect(wrong).toEqual([]);
  });

  it('every list of texts says what its entries are', () => {
    const texts = ({ type, items }: Schema) => [type].flat().includes('array') && [items?.type].flat().includes('string');
    const asked = askedFields();
    expect(asked.filter(({ schema }) => schema !== undefined && texts(schema)).length).toBeGreaterThan(20);
    const wrong = asked.filter(({ field, schema }) =>
      field.type === 'list' ? field.source === undefined : schema !== undefined && texts(schema),
    );
    expect(wrong.map(({ at }) => at)).toEqual([]);
  });

  it('every limit policy is filled in as one', () => {
    const asked = askedFields().filter(
      ({ at, field }) => field.name === 'limit_policy' || (field.name === 'policy' && /\/(limit-policy|limit-policy-templates|tags)\b/.test(at)),
    );
    expect(asked).toHaveLength(7);
    expect(asked.filter(({ field }) => field.type !== 'limits').map(({ at }) => at)).toEqual([]);
  });

  it('every day and every instant has a control for one', () => {
    const named = /(_at|_from|_to|_start)$|^(at|until)$/;
    const wrong = askedFields().filter(({ field }) => named.test(field.name) && field.type !== 'day' && field.type !== 'time');
    expect(wrong.map(({ at }) => at)).toEqual([]);
  });

  it('every model that is asked for is offered', () => {
    const models = ['default_target', 'baseline_model', 'judge_model', 'ocr_model', 'upstream_model', 'model'];
    const asked = askedFields().filter(({ at, field }) => models.includes(field.name) || at.endsWith('/admin/v1/price-overrides key'));
    expect(asked).toHaveLength(11);
    expect(asked.filter(({ field }) => field.type !== 'model' && (field.type !== 'name' || field.source === undefined)).map(({ at }) => at)).toEqual([]);
  });

  it('what a caller is not offered of the pages it may open', async () => {
    const gateway = connectGateway();
    const missingFor = (me: Me) => {
      const caller = callerOf(me);
      return pages
        .filter((page) => page.id !== 'login' && !publicPageIds.has(page.id) && page.requires.every(caller.can))
        .flatMap((page) => {
          const spec = specs[page.id];
          const there = page.functions.filter((fn) => spec === undefined || isOffered(panelsOf(spec[fn]), caller));
          expect(there, `${page.id} is not empty`).not.toEqual([]);
          const sections = offeredSections(page, caller);
          return sectionsOf(page).filter((fn) => !sections.includes(fn)).map((fn) => `${page.id}.${fn}`);
        });
    };
    const missing: Record<string, string[]> = {};
    for (const who of ['admin', 'org_admin', 'member'] as const) {
      await signIn(gateway[who]);
      missing[who] = missingFor((await request<Me>('GET', '/admin/v1/me')).data);
    }
    // A role of the whole gateway that reads what was spent, and no settings.
    missing['billing_admin'] = missingFor({
      caller: 'session',
      user_id: null,
      grants: [{ role: 'billing_admin', scope: { type: 'platform' } }],
      orgs: [],
      teams: [],
      permissions: ['billing:read', 'billing:resolve', 'billing:adjust', 'spend:read', 'analytics:read', 'request_logs:read'],
    });
    expect(missing).toEqual({
      admin: [],
      billing_admin: ['usage.subscription_accounts', 'logs.audit_logs', 'lens.jump_to_own_otel_backend_via_template'],
      member: [
        'usage.user_agent_analytics',
        'usage.subscription_accounts',
        'logs.audit_logs',
        'lens.jump_to_own_otel_backend_via_template',
        'prompts.dotprompt_convert',
        'agents.make_public',
        'search-tools.connection_test',
      ],
      org_admin: [
        'teams.default_team_settings',
        'users.default_user_settings',
        'models-and-endpoints.catalog_source_and_reload',
        'router-settings.global_defaults',
        'cost-tracking.margin_and_discount',
        'cost-tracking.catalog_versions_activate_rollback',
        'caching.flush_namespace',
        'caching.redis_status',
        'lens.jump_to_own_otel_backend_via_template',
        'mcp-servers.semantic_filter_and_tool_search_settings',
        'mcp-servers.make_public',
        'agents.make_public',
        'model-hub-table.useful_links_and_intro',
      ],
    });
  });

  it('every permission a page asks for is one the gateway gives', async () => {
    const asked = new Map<string, Set<string>>();
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const { needs, readers } = value as { needs?: unknown; readers?: unknown };
      for (const name of [needs, readers].flat()) {
        if (typeof name === 'string' && !['platform', 'organization'].includes(name)) asked.set(name, (asked.get(name) ?? new Set()).add(at));
      }
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    const gateway = connectGateway();
    const given = new Set<string>();
    for (const who of ['admin', 'org_admin', 'member'] as const) {
      await signIn(gateway[who]);
      for (const name of (await request<Me>('GET', '/admin/v1/me')).data.permissions ?? []) given.add(name);
    }
    const never = [...asked].filter(([needs]) => !given.has(needs));
    expect(never.map(([needs, at]) => `${needs}: ${[...at].join(', ')}`)).toEqual([]);
  });

  it('every section that can write the sign-in allowlist asks before it locks the caller out', () => {
    const auth = settingPanels().filter(({ panel }) => panel.path === '/admin/v1/platform-settings/auth');
    expect(auth.map(({ panel }) => panel.confirmLockout)).toEqual([true, true, true]);
  });

  it('each of several blocks of a section has a title of its own', () => {
    const sections = Object.entries(specs).flatMap(([id, spec]) =>
      Object.entries(spec).map(([fn, entry]) => ({
        at: `${id}.${fn}`,
        titles: panelsOf(entry).flatMap((panel) => blockTitle(panel) ?? []),
      })),
    );
    const several = sections.filter(({ titles }) => titles.length > 1);
    expect(several.length).toBeGreaterThan(0);
    expect(several.flatMap(({ titles }) => titles.filter((key) => messages[key] === undefined || key.includes(':')))).toEqual([]);
    expect(several.filter(({ titles }) => new Set(titles.map((key) => messages[key])).size < titles.length).map(({ at }) => at)).toEqual([]);
  });

  it('a text that stands alone in its section names the section it sends one to', () => {
    const alone = Object.values(specs).flatMap((spec) =>
      Object.values(spec).flatMap((entry) => {
        const [first, ...others] = panelsOf(entry);
        return first?.kind === 'note' && others.length === 0 ? [first.text] : [];
      }),
    );
    expect(alone).not.toEqual([]);
    // Only what is shown is above or below: the other sections of the page are not.
    expect(alone.filter((key) => /\b(above|below)\b/.test(messages[key] ?? ''))).toEqual([]);
    expect(messages['projects.model_quota_note']).toContain(messages['pages.projects.crud']);
    expect(messages['projects.model_quota_note']).toContain(messages['actions.set_limit_policy']);
    expect(messages['pages.chat-integrations.setup_text']).toContain(
      messages['pages.chat-integrations.one_click_key_with_integration_prefix'],
    );
  });

  it('the workspace is drawn otherwise than each of its pages', () => {
    const workspace = navGroups.find(({ id }) => id === 'workspace');
    expect(Object.values(workspace?.pages ?? {})).not.toContain(workspace?.icon);
  });

  it('no list of requests offers a range the gateway refuses', () => {
    // More than a week is read only of what one of these narrows (`check_window` of the gateway).
    const narrowing = /[?&](org_id|team_id|key_id|user_id|session_id|trace_id|request_id_prefix|tool)=/;
    const offered = Object.entries(specs).flatMap(([id, spec]) =>
      Object.entries(spec).flatMap(([fn, entry]) =>
        panelsOf(entry).flatMap((panel) => {
          if (panel.kind !== 'list' || !panel.path.startsWith('/admin/v1/request-logs')) return [];
          const { window } = panel;
          if (window === undefined || window.fixed === true) return [];
          const month = presetsOf(window).some((preset) => preset === 'month' && presetFits(window, preset, {}));
          return [{ at: `${id}.${fn}`, month, narrowed: narrowing.test(panel.path) }];
        }),
      ),
    );
    expect(offered.length).toBeGreaterThan(0);
    expect(offered.filter(({ month, narrowed }) => month !== narrowed)).toEqual([]);
  });

  it('a page that opens without a session requires no permission', () => {
    for (const page of pages.filter((p) => publicPageIds.has(p.id))) {
      expect(page.requires, page.id).toEqual([]);
    }
  });

  it('a page that requires a permission is never public', () => {
    for (const page of pages.filter((p) => p.requires.length > 0)) expect(publicPageIds.has(page.id), page.id).toBe(false);
  });

  it('every write form can be written as JSON', () => {
    const inRows = formsWithJson().filter(({ row }) => row !== undefined).length;
    expect(formsWithJson().length - inRows, FEWER).toBeGreaterThanOrEqual(AT_LEAST.written);
    expect(inRows, FEWER).toBeGreaterThanOrEqual(AT_LEAST.inRows);
    const without = declaredForms().filter(({ submit }) => bodyFields(submit).length > 0 && !hasTwoViews(submit));
    expect(
      without.map(({ at }) => at).sort(),
      'a form of one `body` box cannot be filled in: give it a field for each member of its request, and take one that has them off ONE_BOX',
    ).toEqual([...ONE_BOX].sort());
  });

  it('whatever else makes something offers JSON too', () => {
    const making = [...routes].flatMap(([path, { post }]) => (post?.responses?.['201'] === undefined ? [] : [path]));
    expect(making.length).toBeGreaterThan(0);
    /** The paths a source names, with `{}` for each part that it fills in and what a constant of its own stands for. */
    const pathsIn = (source: string) => {
      const constant = (whole: string, name: string) => new RegExp(`const ${name} = '([^']*)'`).exec(source)?.[1] ?? whole;
      const filled = source.replace(/\$\{(\w+)\}/g, constant).replace(/\$\{[^}]*\}/g, '{}');
      return [...filled.matchAll(/\/admin\/v1\/[^\s'"`?,;)]*/g)].map(([path]) => path);
    };
    const sources = readdirSync('src', { recursive: true, encoding: 'utf8' }).filter(
      (file) => /\.tsx?$/.test(file) && !/\.test\.tsx?$/.test(file) && !file.startsWith('test/') && !file.startsWith('pages/specs/'),
    );
    const makers = sources.flatMap((file) => {
      const source = readFileSync(`src/${file}`, 'utf8');
      const made = /(['"`])POST\1/.test(source) ? pathsIn(source).filter((path) => making.some((route) => isAt(route, path) || isAt(path, route))) : [];
      return made.length === 0 ? [] : [{ file, made, asJson: /import \{[^}]*\buseFormOrJson\b[^}]*\} from '[^']*\/FormOrJson'/.test(source) }];
    });
    expect(makers.filter(({ asJson }) => asJson).map(({ file }) => file)).not.toEqual([]);
    const unexplained = makers.filter(({ file, asJson }) => !asJson && !Object.hasOwn(NO_JSON, file));
    expect(
      unexplained.map(({ file, made }) => `src/${file} makes ${made.join(', ')}`),
      'write its request as JSON too, with `useFormOrJson` of kit/FormOrJson.tsx, or say in NO_JSON why there is no need',
    ).toEqual([]);
    const needless = Object.keys(NO_JSON).filter((file) => !makers.some((maker) => maker.file === file && !maker.asJson));
    expect(needless, 'these make nothing, or offer JSON for it: take them off NO_JSON').toEqual([]);
  });

  it('every secret of a request is covered in its JSON', () => {
    const kinds = { status: 'ready', data: [KIND] } as const;
    const shown: string[] = [];
    const unknown: string[] = [];
    let withSecrets = 0;
    for (const { at, submit } of formsWithJson()) {
      const covers = coversOf(submit, kinds, KIND.kind);
      const secrets = secretsIn(bodyAt(submit.method, submit.path));
      const held = bodyFields(submit).filter(({ type }) => type === 'payload').map(({ name }) => name);
      const inPayload = held.flatMap((name) => KIND.fields.filter(({ secret }) => secret).map((field) => `${name}.${field.name}`));
      if (secrets.length > 0) withSecrets += 1;
      shown.push(...[...secrets, ...inPayload].filter((path) => covers?.(path, false) !== true).map((path) => `${at}: ${path}`));
      // Were it not known what a payload holds, all of it would be covered, and none of its secrets missed here.
      for (const name of held) expect(covers?.(`${name}.role_arn`, false), `${at}: ${name}.role_arn is no secret, and is covered`).toBe(false);
      unknown.push(...(submit.secrets ?? []).filter((path) => !secrets.includes(path) && !secrets.includes(`${path}.x`)).map((path) => `${at}: ${path}`));
    }
    expect(withSecrets, FEWER).toBeGreaterThanOrEqual(AT_LEAST.withSecrets);
    expect(shown, 'the gateway calls these secrets: give each a field that covers what is in it, or name it in the `secrets` of the form').toEqual([]);
    expect(unknown, 'the gateway has no such secret: take it out of the `secrets` of the form').toEqual([]);

    const ofAgent = new Set(secretsIn(bodyAt('POST', '/admin/v1/agents')).map((path) => path.replace(/\.x$/, '')));
    expect([...AGENT_SECRETS].sort(), 'AGENT_SECRETS of custom/AgentBuilder.tsx are the secrets of POST /admin/v1/agents').toEqual([...ofAgent].sort());
    // Nothing is covered in the JSON of a destination, of a key and of settings, as nothing in there is a secret.
    const plain = [
      { at: 'kit/IntegrationForm.tsx', method: 'POST', path: '/admin/v1/integrations' },
      { at: 'custom/CreateKey.tsx', method: 'POST', path: '/admin/v1/keys' },
      ...settingPanels().map(({ section, panel }) => ({ at: `kit/SettingForm.tsx, ${section}`, method: panel.method ?? 'PUT', path: panel.path })),
    ];
    expect(plain.length).toBeGreaterThan(2);
    const bare = plain.flatMap(({ at, method, path }) => {
      const body = jsonOf(operationOf(method, path)?.requestBody);
      expect(body, `${at} ${method} ${path}`).toBeDefined();
      return secretsIn(body).map((secret) => `${at} ${method} ${path}: ${secret}`);
    });
    expect(bare, 'the gateway calls these secrets: give the `JsonView` of the form `covers` for them').toEqual([]);
  });

  it('a form that replaces is filled in first and says what it keeps', () => {
    // A form of one box says nothing of what is in it. It comes under this once it has fields, when it is off ONE_BOX.
    const replacing = formsWithJson().filter(({ submit }) => submit.method === 'PUT' && optionalIn(submit).length > 0);
    const wrong = replacing.flatMap(({ at, submit, row }) => {
      const members = optionalIn(submit).join(', ');
      if (row === undefined) return [`${at}: starts blank, and so takes away what is there of ${members}: make it one of the \`rowForms\``];
      return row.form.keeps === undefined ? [`${at}: say in \`keeps\` which stay when they are not written, if any: ${members}`] : [];
    });
    expect(wrong).toEqual([]);
    expect(
      replacing.map(({ at }) => at).sort(),
      'see in the gateway what becomes of each member that a new one does not write, and name it in REPLACING',
    ).toEqual([...REPLACING].sort());

    const keeping = declaredForms().flatMap(({ at, submit, row }) => (row?.form.keeps === undefined ? [] : [{ at, submit, keeps: row.form.keeps }]));
    const misplaced = keeping.flatMap(({ at, submit, keeps }) => {
      if (submit.method !== 'PUT') return [`${at}: only a PUT has \`keeps\`, any other write keeps all that it does not write`];
      const members = optionalIn(submit);
      return keeps.filter((name) => !members.includes(name)).map((name) => `${at}: \`keeps\` has ${name}, which is no member that can be left out`);
    });
    expect(misplaced).toEqual([]);
  });

  it('every form shows again what it made of itself', () => {
    const misfit = (at: string, { path, expected }: Misfit) => `${at}: its form cannot hold ${path}, which would have to be: ${expected}`;
    const forms = formsWithJson();
    expect(forms).not.toEqual([]);
    for (const { at, submit, row } of forms) {
      const fields = bodyFields(submit).map(({ name }) => name);
      const whole = wholeBody(submit, 2);
      expect(fields.filter((name) => !Object.hasOwn(whole, name)), `${at}: fields that the gateway has no member for`).toEqual([]);
      /** What has no field, and so goes along as it is. */
      const loose = Object.keys(whole).filter((name) => !fields.includes(name) && !Object.hasOwn(submit.body ?? {}, name));
      if (row === undefined) {
        const blank = bodyOf(submit, {}, { partial: true }) ?? {};
        for (const [doc, kept] of [[blank, []], [wholeBody(submit, 1), loose], [whole, loose]] as const) {
          const taken = takeBody(submit, doc);
          if ('path' in taken) expect.unreachable(misfit(at, taken));
          expect(Object.keys(taken.kept), `${at}: what no field of the form holds`).toEqual(kept);
          expect(bodyOf(submit, taken.values, { partial: true, kept: taken.kept }) ?? {}, at).toEqual(doc);
        }
        continue;
      }
      const { form, list } = row;
      const read = rowOf(list, form, 1);
      const before = prefill(form, read);
      const asRead = rowDocument(form, read, { before, values: before, replaced: new Set(), kept: {} });
      for (const [doc, kept] of [[asRead, []], [{ ...whole, ...fixedIn(form, read) }, loose]] as const) {
        const taken = takeRow(form, read, doc);
        if ('path' in taken) expect.unreachable(misfit(at, taken));
        expect(Object.keys(taken.kept), `${at}: what no field of the form holds`).toEqual(kept);
        expect(rowDocument(form, read, { before, ...taken }), at).toEqual(doc);
        // A secret that has to be there is not in what is read: such a form is not sent as it is.
        if (doc === asRead && bodyFields(submit).some((field) => field.required === true && !Object.hasOwn(doc, field.name))) continue;
        const { body } = rowBody(form, before, taken.values, taken.replaced, { kept: writtenBody(form, read, taken.kept) ?? {} });
        expect(body, `${at}: what is sent from the form and from its JSON`).toEqual(writtenBody(form, read, doc));
      }
    }
  });

  it('every required property of a typed admin write form is required or fixed', () => {
    interface ApiDoc {
      paths: Record<string, Record<string, { requestBody?: { content?: { 'application/json'?: { schema?: { $ref?: string } } } } }>>;
      components: { schemas: Record<string, { required?: string[] }> };
    }
    const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as ApiDoc;
    const unnamed = (path: string) => path.replace(/\{\w+\}/g, '{}');
    const byShape = new Map(Object.entries(api.paths).map(([path, ops]) => [unnamed(path), ops]));
    const missing: string[] = [];

    const check = (at: string, submit: Submit | undefined) => {
      if (submit === undefined) return;
      const fields = submit.fields ?? [];
      if (fields.some((field) => field.name === 'body' && field.type === 'json')) return;
      const route = submit.path.split('?')[0] ?? '';
      const op = byShape.get(unnamed(route))?.[submit.method.toLowerCase()];
      const ref = op?.requestBody?.content?.['application/json']?.schema?.$ref;
      if (ref === undefined) return;
      const schemaName = ref.replace(/^#\/components\/schemas\//, '');
      const required = api.components.schemas[schemaName]?.required ?? [];
      const inPath = new Set(pathParams(submit.path));
      for (const prop of required) {
        const supplied =
          prop in (submit.body ?? {}) ||
          (submit.rowFields ?? []).includes(prop) ||
          inPath.has(prop) ||
          fields.some((field) => field.name === prop && (field.required === true || field.type === 'bool'));
        if (!supplied) missing.push(`${at} (${submit.method} ${route}): ${prop}`);
      }
    };

    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) {
        const at = `${id}.${fn}`;
        for (const panel of panelsOf(entry)) {
          if (panel.kind === 'form') check(at, panel.submit);
          if (panel.kind === 'list') {
            check(at, panel.create);
            for (const form of panel.listForms ?? []) check(at, form.submit);
          }
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it('every write to an admin route with a required If-Match header declares a version source', () => {
    interface ApiParam {
      name: string;
      in: string;
      required?: boolean;
    }
    interface ApiDoc {
      paths: Record<string, Record<string, { parameters?: ApiParam[] }>>;
    }
    const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as ApiDoc;
    const unnamed = (path: string) => path.replace(/\{\w+\}/g, '{}');
    const byShape = new Map(Object.entries(api.paths).map(([path, ops]) => [unnamed(path), ops]));
    const missing: string[] = [];

    const checkWrite = (at: string, method: string, fullPath: string, hasVersion: boolean) => {
      const route = fullPath.split('?')[0] ?? '';
      const op = byShape.get(unnamed(route))?.[method.toLowerCase()];
      const requiresIfMatch = op?.parameters?.some(
        (param) => param.in === 'header' && param.name.toLowerCase() === 'if-match' && param.required === true,
      );
      if (requiresIfMatch === true && !hasVersion) {
        missing.push(`${at} (${method} ${route})`);
      }
    };

    const walkPanel = (at: string, panel: ReturnType<typeof panelsOf>[number]) => {
      if (panel.kind === 'form') {
        checkWrite(at, panel.submit.method, panel.submit.path, panel.submit.etagFrom !== undefined || panel.submit.ifMatchFrom !== undefined);
      } else if (panel.kind === 'list') {
        if (panel.create !== undefined) {
          checkWrite(`${at}.create`, panel.create.method, panel.create.path, panel.create.etagFrom !== undefined || panel.create.ifMatchFrom !== undefined);
        }
        for (const lf of panel.listForms ?? []) {
          checkWrite(`${at}.${lf.action}`, lf.submit.method, lf.submit.path, lf.submit.etagFrom !== undefined || lf.submit.ifMatchFrom !== undefined);
        }
        for (const ra of panel.rowActions ?? []) {
          checkWrite(`${at}.${ra.key}`, ra.method, ra.path, ra.etagFrom !== undefined || ra.ifMatchFrom !== undefined);
        }
        for (const rf of panel.rowForms ?? []) {
          checkWrite(`${at}.${rf.action}`, rf.submit.method, rf.submit.path, rf.version !== undefined);
        }
        for (const tab of panel.tabs ?? []) {
          for (const rf of tab.forms ?? []) {
            checkWrite(`${at}.${tab.key}.${rf.action}`, rf.submit.method, rf.submit.path, rf.version !== undefined);
          }
          for (const child of tab.panels ?? []) walkPanel(`${at}.${tab.key}`, child);
        }
      }
    };

    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) {
        for (const panel of panelsOf(entry)) walkPanel(`${id}.${fn}`, panel);
      }
    }
    expect(missing).toEqual([]);
  });

  it('every locale bundle matches en.json keys, placeholders, and strict i18n lookup without external URLs', async () => {
    const placeholdersOf = (text: string): string[] =>
      [...new Set([...text.matchAll(/\{\{\s*([^}\s]+)\s*\}\}/g)].map((m) => m[1] ?? ''))].sort();
    const enKeys = Object.keys(messages).sort();
    const requiredDynamicKeys = [
      'states.active',
      'states.disabled',
      'states.expired',
      'states.expires_soon',
      'states.revoked',
      'columns.id',
      'columns.name',
      'columns.state',
      'columns.status',
      'columns.team',
      'columns.team_id',
      'resources.teams',
      'resources.api_keys',
      'permission_actions.read',
      'permission_actions.write',
    ];
    for (const key of requiredDynamicKeys) {
      expect(messages[key], `en.json missing ${key}`).toBeDefined();
    }

    for (const { code } of LOCALES) {
      if (code === 'en') continue;
      const raw = readFileSync(`src/i18n/locales/${code}.json`, 'utf8');
      const bundle = JSON.parse(raw) as Record<string, unknown>;
      const bundleKeys = Object.keys(bundle).sort();
      const missingKeys = enKeys.filter((k) => !(k in bundle));
      const extraKeys = bundleKeys.filter((k) => !(k in messages));
      expect(missingKeys, `${code}.json missing keys`).toEqual([]);
      expect(extraKeys, `${code}.json extra keys`).toEqual([]);

      const placeholderMismatches: string[] = [];
      const emptyValues: string[] = [];
      const urlViolations: string[] = [];
      for (const key of enKeys) {
        const val = bundle[key];
        if (typeof val !== 'string' || val.trim() === '') {
          emptyValues.push(key);
          continue;
        }
        const expectedVars = placeholdersOf(messages[key] ?? '');
        const actualVars = placeholdersOf(val);
        if (expectedVars.join(',') !== actualVars.join(',')) {
          placeholderMismatches.push(`${key}: expected [${expectedVars.join(',')}], got [${actualVars.join(',')}]`);
        }
        for (const match of val.matchAll(/https?:\/\/[^\s"')]+/g)) {
          if (!(messages[key] ?? '').includes(match[0])) {
            urlViolations.push(`${key}: ${match[0]}`);
          }
        }
      }
      expect(emptyValues, `${code}.json empty values`).toEqual([]);
      expect(placeholderMismatches, `${code}.json placeholder mismatches`).toEqual([]);
      expect(urlViolations, `${code}.json unexpected external URLs`).toEqual([]);

      await strictI18nFor(code);
      const i18next = (await import('i18next')).default;
      expect(i18next.language).toBe(code);
      expect(i18next.t('happened.key_other')).toBe(bundle['happened.key_other']);
    }
    await strictI18n();
  });
});
