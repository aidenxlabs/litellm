import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import type { Me } from '../api/client';
import { request } from '../api/request';
import { callerOf } from '../auth/AuthProvider';
import { LOCALES } from '../i18n';
import en from '../i18n/locales/en.json';
import { builtPageIds, offeredSections, specs } from './registry';
import { filterName } from './kit/listAddress';
import { listPathOf, objectKindOf } from './kit/ObjectPicker';
import type { ObjectKind } from './kit/ObjectPicker';
import { flatten } from './kit/settingDraft';
import { blockTitle, isOffered, panelsOf } from './kit/types';
import type { Field, FieldType, Filter, Submit } from './kit/types';
import { presetFits, presetsOf } from './kit/window';
import { pathParams } from './kit/write';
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
  items?: Schema;
  properties?: Readonly<Record<string, Schema>>;
  oneOf?: readonly Schema[];
  anyOf?: readonly Schema[];
}
interface Described {
  paths: Readonly<Record<string, Readonly<Record<string, { requestBody?: { content: Readonly<Record<string, { schema?: Schema }>> } }>>>>;
  components: { schemas: Readonly<Record<string, Schema>> };
}

/** Every field a form of a page asks for, with what the gateway says of the member of the body it is. */
function askedFields(): { at: string; field: Field; schema: Schema | undefined }[] {
  const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as Described;
  const unnamed = (path: string) => path.split('?')[0]?.replace(/\{\w+\}/g, '{}') ?? '';
  const routes = new Map(Object.entries(api.paths).map(([path, operations]) => [unnamed(path), operations]));
  const resolved = (schema: Schema | undefined): Schema | undefined => {
    if (schema?.$ref !== undefined) return resolved(api.components.schemas[schema.$ref.split('/').at(-1) ?? '']);
    const other = [...(schema?.oneOf ?? []), ...(schema?.anyOf ?? [])].filter(({ type }) => type !== 'null');
    return other.length === 1 ? resolved(other[0]) : schema;
  };
  const found: { at: string; field: Field; schema: Schema | undefined }[] = [];
  const walk = (value: unknown, at: string, write: { method?: string; path?: string }) => {
    if (typeof value !== 'object' || value === null) return;
    const { method = write.method, path = write.path, fields } = value as { method?: string; path?: string; fields?: unknown };
    if (Array.isArray(fields) && method !== undefined && path !== undefined) {
      const body = resolved(routes.get(unnamed(path))?.[method.toLowerCase()]?.requestBody?.content['application/json']?.schema);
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
  const CREDENTIAL_KINDS =
    'api_key aws gcp_service_account azure_client_secret azure_api_key oauth_device oauth_client_credentials ibm_iam ' +
    'oci_api_key gdch_service_account workload_identity integration_secret tls_client databricks_oauth identity_secret ' +
    'saml_sp_keypair oauth_private_key webhook_url';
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
    // The spend of an agent has one grouping.
    'agents.agent_spend': { granularity: ['day month'] },
    'skills.hosted_skills': { visibility: ['public private'] },
    'workflows.runs_list_detail_events_messages': { status: ['pending running paused completed failed'] },
    'model-hub-table.visibility_toggles_for_groups_agents_servers': { visibility: ['public private'] },
    'models-and-endpoints.group_and_deployment_crud_enable_disable': {
      kind: ['exact wildcard'],
      visibility: ['public private'],
    },
    'models-and-endpoints.credentials_without_payload_readback': { kind: [CREDENTIAL_KINDS] },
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
