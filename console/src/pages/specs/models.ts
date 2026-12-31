import type { Field, Panel, PageSpec, When } from '../kit/types';
import { ONE_MODEL, ROUTERS, VISIBILITY, choice, endpoint, form, id, json, list, named, num, payload, provider, remove, report, row, setting, several, text, time, widget } from './helpers';
import { settingFields } from './settingFields';
import { SPEND_SCOPES } from './usage';

const GROUPS = '/admin/v1/model-groups';
const DEPLOYMENTS = '/admin/v1/deployments';
const CREDENTIALS = '/admin/v1/credentials';
const CATALOG = '/admin/v1/catalog-versions';
const PASSTHROUGH = '/admin/v1/passthrough-endpoints';
const ROUTER_PROFILES = '/admin/v1/router-profiles';
const ADJUSTMENTS = '/admin/v1/cost-adjustments';
const OVERRIDES = '/admin/v1/price-overrides';
const KEYS = '/admin/v1/keys';

/** The address a credential keeps for its provider. */
const credentialAddress: Field = { name: 'base_url', label: 'address', type: 'address' };

/** What a deployment tells its provider. */
const providerParams: Field = { name: 'params', type: 'provider_params' };
const ROUTER_KINDS = ['semantic', 'complexity', 'adaptive', 'quality'];
const PASSTHROUGH_AUTH = ['required', 'none'];
const METHODS = ['GET', 'POST', 'PUT', 'DELETE', 'PATCH', 'HEAD', 'OPTIONS'];

// A price in the list says nothing of whose it is: the organization the list was read for does. Under
// one, the rows are its own; without one, they are the gateway's.
const OF_THE_GATEWAY: When = { filter: { name: 'org_id', present: false } };
const OF_AN_ORGANIZATION: When = { filter: { name: 'org_id', present: true } };

/** Contracts below mirror the route handlers of feature/p10-models (model groups, deployments,
 * credentials, routing, pricing, catalog, passthrough), feature/p10-ops (health, cache) and
 * feature/p10-spend (spend), and feature/p10-reqlogs (analytics); the generated `schema.d.ts` has
 * these routes only after those branches merge. */

/** Versions of the price catalog: read by both pages, switched on cost tracking only. */
const catalogList = (switching: boolean): Panel =>
  list(CATALOG, {
    readers: 'catalog:read',
    detail: { path: `${CATALOG}/{id}` },
    filters: [{ name: 'doc_kind', options: ['price_catalog', 'beta_headers'] }],
    columns: ['id', 'doc_kind', 'is_active', 'source', 'source_url', 'entry_count', 'created_at', 'activated_at'],
    secondary: ['doc_kind', 'created_at'],
    ...(switching
      ? {
          rowActions: [
            { ...row('activate', 'POST', `${CATALOG}/{id}/activate`, { needs: 'catalog:write' }), rowFields: ['doc_kind'] },
            {
              ...row('rollback', 'POST', `${CATALOG}/{id}/rollback`, { confirm: true, needs: 'catalog:write' }),
              rowFields: ['doc_kind'],
            },
          ],
        }
      : {}),
  });

const refreshCatalog = form('refresh', { method: 'POST', path: '/admin/v1/catalog-versions:refresh', needs: 'catalog:write' });

/** Models, routing and pricing pages. */
export const modelSpecs: Readonly<Record<string, PageSpec>> = {
  'models-and-endpoints': {
    group_and_deployment_crud_enable_disable: [
      list(GROUPS, {
        detail: { path: `${GROUPS}/{id}` },
        columns: ['name', 'kind', 'visibility', 'owner_org_id', 'aliases', 'id', 'version'],
        secondary: ['kind', 'visibility'],
        create: {
          method: 'POST',
          path: GROUPS,
          needs: 'models:write',
          fields: [text('name', true), text('owner_org_id'), several('aliases', 'free'), choice('kind', ['exact', 'wildcard']), choice('visibility', VISIBILITY)],
        },
        rowActions: [remove(`${GROUPS}/{id}`, 'models:write')],
        rowForms: [
          {
            action: 'set_aliases',
            submit: {
              method: 'PUT',
              path: `${GROUPS}/{id}/aliases`,
              needs: 'models:write',
              fields: [several('aliases', 'free')],
            },
            version: 'etag',
          },
        ],
      }),
      list(DEPLOYMENTS, {
        detail: { path: `${DEPLOYMENTS}/{id}` },
        filters: ['group_id'],
        columns: ['id', 'model_group_id', 'provider', 'upstream_model', 'state', 'weight', 'region', 'credential_id', 'version'],
        secondary: ['provider', 'upstream_model'],
        create: {
          method: 'POST',
          path: DEPLOYMENTS,
          needs: 'models:write',
          fields: [
            text('group_id', true),
            provider('provider', true),
            endpoint,
            { name: 'upstream_model', type: 'model', ofProvider: true, required: true },
            providerParams,
            text('credential_id'),
            num('weight'),
            text('region'),
            several('tags', 'free'),
            num('rpm'),
            num('tpm'),
          ],
        },
        rowActions: [
          row('enable', 'POST', `${DEPLOYMENTS}/{id}/enable`, { etagFrom: `${DEPLOYMENTS}/{id}`, needs: 'models:write' }),
          row('disable', 'POST', `${DEPLOYMENTS}/{id}/disable`, { etagFrom: `${DEPLOYMENTS}/{id}`, needs: 'models:write' }),
          row('delete', 'DELETE', `${DEPLOYMENTS}/{id}`, { confirm: true, etagFrom: `${DEPLOYMENTS}/{id}`, needs: 'models:write' }),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${DEPLOYMENTS}/{id}`,
              needs: 'models:write',
              fields: [
                provider('provider'),
                endpoint,
                { name: 'upstream_model', type: 'model', ofProvider: true },
                providerParams,
                text('credential_id'),
                num('weight'),
                text('region'),
                several('tags', 'free'),
                num('rpm'),
                num('tpm'),
              ],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    credentials_without_payload_readback: [
      list(CREDENTIALS, {
        detail: { path: `${CREDENTIALS}/{id}` },
        columns: ['name', 'kind', 'owner_org_id', 'allowed_provider', 'base_url', 'allowed_origins', 'id', 'version'],
        secondary: ['kind'],
        create: {
          method: 'POST',
          path: CREDENTIALS,
          needs: 'credentials:write',
          fields: [
            { ...provider('allowed_provider'), label: 'provider', unset: 'kit.otherUses' },
            credentialAddress,
            text('owner_org_id'),
            { name: 'kind', label: 'credential_kind', type: 'credential_kind', required: true },
            payload,
            text('name', true),
            several('allowed_origins', 'free'),
          ],
        },
        rowActions: [remove(`${CREDENTIALS}/{id}`, 'credentials:write')],
        rowForms: [
          {
            action: 'rename',
            submit: {
              method: 'PATCH',
              path: `${CREDENTIALS}/{id}`,
              needs: 'credentials:write',
              fields: [text('name', true)],
            },
            version: 'etag',
          },
          {
            action: 'replace_payload',
            submit: {
              method: 'PATCH',
              path: `${CREDENTIALS}/{id}`,
              needs: 'credentials:write',
              fields: [payload],
            },
            version: 'etag',
          },
          {
            action: 'set_address',
            submit: {
              method: 'PATCH',
              path: `${CREDENTIALS}/{id}`,
              needs: 'credentials:write',
              fields: [{ ...credentialAddress, clears: true }],
            },
            version: 'etag',
            notice: 'kit.addressForNew',
            // The gateway keeps no address for a credential that names no provider.
            when: { row: { field: 'allowed_provider', present: true } },
          },
        ],
      }),
      list(`${CREDENTIALS}/{id}/usage`, { idField: 'deployment_id' }),
    ],
    health_manual_latest_history: [
      list('/admin/v1/health/latest', {
        idField: 'deployment_id',
        columns: ['deployment_id', 'model_group_id', 'status', 'latency_ms', 'breaker', 'source', 'checked_at', 'error_class'],
        secondary: ['checked_at'],
        rowActions: [row('check', 'POST', '/admin/v1/deployments/{deployment_id}/health-checks', { needs: 'health:run' })],
      }),
      list(`${DEPLOYMENTS}/{id}/health-checks`, {
        idField: 'check_id',
        filters: [{ name: 'source', options: ['probe', 'manual', 'circuit'] }],
        columns: ['check_id', 'checked_at', 'source', 'status', 'latency_ms', 'error_class', 'error_message'],
        secondary: ['checked_at'],
      }),
    ],
    test_connection: [
      form('test', { method: 'POST', path: `${DEPLOYMENTS}/{id}/test-connection`, needs: 'models:write', fields: [id] }),
      form('test_draft', {
        method: 'POST',
        path: '/admin/v1/deployments:test-connection',
        needs: 'models:write',
        fields: [
          provider('provider', true),
          endpoint,
          { name: 'credential_secret', type: 'password' },
          text('owner_org_id'),
        ],
      }),
    ],
    catalog_source_and_reload: [catalogList(false), refreshCatalog],
    per_group_routing_policy_and_fallbacks: [
      setting(`${GROUPS}/{id}/routing-policy`, {
        value: 'routing_policy',
        version: 'version',
        needs: 'routing:write',
        ...settingFields('routing_policy', 'models-and-endpoints.per_group_routing_policy_and_fallbacks'),
      }),
      setting(`${GROUPS}/{id}/fallbacks`, {
        version: 'version',
        omit: ['version'],
        needs: 'routing:write',
        ...settingFields('fallbacks', 'models-and-endpoints.per_group_routing_policy_and_fallbacks'),
      }),
    ],
    smart_router_config_test_validate: [
      list(ROUTER_PROFILES, {
        detail: { path: `${ROUTER_PROFILES}/{id}` },
        columns: ['name', 'kind', 'default_target', 'tags', 'org_id', 'id', 'version'],
        secondary: ['kind', 'default_target'],
        create: {
          method: 'POST',
          path: ROUTER_PROFILES,
          needs: 'router_profiles:write',
          fields: [text('name', true), choice('kind', ROUTER_KINDS, true), json('config', true), named('default_target', ONE_MODEL), several('tags', 'free'), text('org_id')],
        },
        rowActions: [
          row('delete', 'DELETE', `${ROUTER_PROFILES}/{id}`, {
            confirm: true,
            etagFrom: `${ROUTER_PROFILES}/{id}`,
            needs: 'router_profiles:write',
          }),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${ROUTER_PROFILES}/{id}`,
              needs: 'router_profiles:write',
              fields: [text('name'), json('config'), { ...named('default_target', ONE_MODEL), clears: true }, several('tags', 'free')],
            },
            version: 'etag',
          },
        ],
      }),
      form('validate', {
        method: 'POST',
        path: `${ROUTER_PROFILES}/validate`,
        needs: 'router_profiles:write',
        fields: [choice('kind', ROUTER_KINDS, true), json('config', true), named('default_target', ONE_MODEL), text('org_id')],
      }),
      // No `needs`: a team administrator tests in their own team; the gateway refuses everyone else.
      form('test_routing', {
        method: 'POST',
        path: `${ROUTER_PROFILES}/test-routing`,
        fields: [
          named('model', ROUTERS, true),
          text('team_id', true),
          text('prompt'),
          json('messages'),
          json('system'),
          { name: 'tools', label: 'routing_tools', type: 'json' },
        ],
      }),
    ],
    passthrough_endpoints: [
      list(PASSTHROUGH, {
        detail: { path: `${PASSTHROUGH}/{id}` },
        columns: ['path', 'target', 'auth', 'cost_per_request', 'max_cost_per_request', 'methods', 'org_id', 'id', 'version'],
        secondary: ['target'],
        create: {
          method: 'POST',
          path: PASSTHROUGH,
          needs: 'passthrough:write',
          fields: [
            text('path', true),
            text('target', true),
            text('credential_id'),
            choice('auth', PASSTHROUGH_AUTH),
            text('cost_per_request', true),
            text('max_cost_per_request'),
            several('methods', { options: METHODS }),
            several('allowed_headers', 'free'),
            num('body_limit_bytes'),
            json('usage_parser'),
            text('org_id'),
          ],
        },
        rowActions: [
          row('delete', 'DELETE', `${PASSTHROUGH}/{id}`, { confirm: true, etagFrom: `${PASSTHROUGH}/{id}`, needs: 'passthrough:write' }),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${PASSTHROUGH}/{id}`,
              needs: 'passthrough:write',
              fields: [
                text('path'),
                text('target'),
                text('credential_id'),
                choice('auth', PASSTHROUGH_AUTH),
                text('cost_per_request'),
                text('max_cost_per_request'),
                several('methods', { options: METHODS }),
                several('allowed_headers', 'free'),
              ],
            },
            version: 'etag',
          },
        ],
      }),
      form('allow_routes', {
        method: 'PATCH',
        path: `${KEYS}/{id}`,
        etagFrom: `${KEYS}/{id}`,
        needs: 'keys:write',
        fields: [id, several('allowed_passthrough_routes', 'free', true)],
      }),
      form('deny_routes', {
        method: 'PATCH',
        path: `${KEYS}/{id}`,
        etagFrom: `${KEYS}/{id}`,
        needs: 'keys:write',
        fields: [id, several('denied_passthrough_routes', 'free', true)],
      }),
    ],
    team_model_aliases: form('save', {
      method: 'PATCH',
      path: '/admin/v1/teams/{id}',
      etagFrom: '/admin/v1/teams/{id}',
      needs: 'teams:write',
      fields: [id, { name: 'model_aliases', type: 'json', required: true }],
    }),
    access_group_assignment: [
      list('/admin/v1/access-groups', {
        detail: { path: '/admin/v1/access-groups/{id}' },
        columns: ['name', 'description', 'owner_org_id', 'id', 'version'],
        rowForms: [
          {
            action: 'set_members',
            submit: {
              method: 'PUT',
              path: '/admin/v1/access-groups/{id}/members',
              needs: 'access_groups:write',
              fields: [several('model_group_ids', { ids: 'model_group' }), several('mcp_server_ids', { ids: 'mcp_server' })],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    k8s_pods_poll_every_10s: list(`${DEPLOYMENTS}/{id}/k8s-pods`, { poll: 10 }),
    per_model_spend: list('/admin/v1/spend?scope_type={scope_type}&scope_id={scope_id}&group_by=resource', {
      params: { scope_type: SPEND_SCOPES },
      idField: 'resource_id',
      columns: ['period_start', 'resource_kind', 'resource_id', 'provider', 'cost', 'requests', 'input_tokens', 'output_tokens'],
      window: { days: 30, maxDays: 366 },
    }),
  },
  'router-settings': {
    global_defaults: setting('/admin/v1/routing-defaults', {
      readers: 'platform',
      value: 'value',
      version: 'version',
      needs: 'routing:write',
      ...settingFields('routing_defaults', 'router-settings.global_defaults'),
    }),
    fields_schema: list('/admin/v1/meta/routing-fields'),
  },
  'cost-tracking': {
    margin_and_discount: [
      list(ADJUSTMENTS, {
        readers: 'platform',
        detail: { path: `${ADJUSTMENTS}/{id}` },
        columns: ['id', 'provider', 'model_group_id', 'margin', 'discount', 'effective_from', 'effective_to', 'version'],
        secondary: ['provider'],
        create: {
          method: 'POST',
          path: ADJUSTMENTS,
          needs: 'pricing:write',
          fields: [provider('provider'), text('model_group_id'), text('margin'), text('discount'), time('effective_from', true), time('effective_to')],
        },
        rowActions: [remove(`${ADJUSTMENTS}/{id}`, 'pricing:write')],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${ADJUSTMENTS}/{id}`,
              needs: 'pricing:write',
              fields: [text('margin'), text('discount'), time('effective_from'), { ...time('effective_to'), clears: true }],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    cost_estimator: form('estimate_cost', {
      method: 'POST',
      path: '/admin/v1/pricing/estimate',
      needs: 'pricing:read',
      fields: [{ name: 'model', type: 'model', required: true }, provider('provider'), text('model_group_id'), text('org_id'), json('usage', true), time('at'), json('price_version')],
    }),
    price_overrides: [
      list(OVERRIDES, {
        idField: 'key',
        filters: ['org_id'],
        perOrganization: true,
        create: {
          method: 'POST',
          path: OVERRIDES,
          needs: 'pricing:write',
          fields: [{ name: 'key', type: 'model', required: true }, json('price', true), text('org_id')],
        },
        rowActions: [
          row('remove', 'DELETE', `${OVERRIDES}/{key}`, { confirm: true, when: OF_THE_GATEWAY, needs: 'pricing:write' }),
          row('remove_org', 'DELETE', `${OVERRIDES}/{key}?org_id={org_id}`, {
            confirm: true,
            when: OF_AN_ORGANIZATION,
            needs: 'pricing:write',
          }),
        ],
        rowForms: [
          {
            action: 'edit',
            submit: {
              method: 'PATCH',
              path: `${OVERRIDES}/{key}`,
              needs: 'pricing:write',
              fields: [json('price', true)],
            },
            when: OF_THE_GATEWAY,
            notice: 'kit.priceMerged',
          },
          {
            action: 'edit_org',
            submit: {
              method: 'PATCH',
              path: `${OVERRIDES}/{key}?org_id={org_id}`,
              needs: 'pricing:write',
              fields: [json('price', true)],
            },
            when: OF_AN_ORGANIZATION,
            notice: 'kit.priceMerged',
          },
        ],
      }),
    ],
    catalog_versions_activate_rollback: [catalogList(true), refreshCatalog],
  },
  caching: {
    per_group_ttl_and_switch: setting(`${GROUPS}/{id}/cache-policy`, {
      value: 'cache_policy',
      version: 'version',
      needs: 'routing:write',
      ...settingFields('cache_policy', 'caching.per_group_ttl_and_switch'),
    }),
    hit_rate: report('/admin/v1/analytics/cache', { window: { days: 7, maxDays: 366, inclusive: true } }),
    flush_namespace: form('flush', {
      method: 'POST',
      path: '/admin/v1/cache/flush',
      needs: 'cache:write',
      fields: [text('namespace', true)],
    }),
    redis_status: [list('/admin/v1/cache/ping', { readers: 'cache:read' }), list('/admin/v1/cache/info', { readers: 'cache:read' })],
  },
  'api-reference': {
    admin_and_data_plane_documents: widget('api_reference'),
  },
  'transform-request': {
    preview_transformed_request_with_redacted_credentials: widget('transform_request'),
  },
};
