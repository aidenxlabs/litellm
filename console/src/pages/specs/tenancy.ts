import { panelsOf } from '../kit/types';
import type { Field, LinkPanel, ListPanel, PageSpec, RowForm } from '../kit/types';
import { body, choice, form, id, json, limits, list, note, num, remove, report, row, setting, several, text } from './helpers';
import { DAYS, spend } from './usage';
import { settingFields } from './settingFields';

const KEYS = '/admin/v1/keys';
const ACCESS_GROUPS = '/admin/v1/access-groups';
const GRANTS = '/admin/v1/grants';
const TEMPLATES = '/admin/v1/limit-policy-templates';
const ORGS = '/admin/v1/organizations';
const PROJECTS = '/admin/v1/projects';
const TAGS = '/admin/v1/tags';
const TEAMS = '/admin/v1/teams';
const USERS = '/admin/v1/users';
const DEFAULTS = '/admin/v1/tenant-defaults';

/** Revoking a key, in the states it can still be revoked in. */
export const revokeKey = row('revoke', 'POST', `${KEYS}/{id}/revoke`, {
  confirm: true,
  when: { state: ['active', 'rotating', 'pending_claim', 'blocked'] },
  needs: 'keys:write',
});

/** A key is made on a page of its own. */
export const newKey: LinkPanel = { kind: 'link', action: 'create_key', to: '?new=1', needs: 'keys:write' };

/** What an access group holds. A kind of member that is sent empty is cleared, so the form is one of a row: it
 * starts with the members that were read, and sends the kind that was left alone as it is. */
export const setMembers: RowForm = {
  action: 'set_members',
  submit: {
    method: 'PUT',
    path: `${ACCESS_GROUPS}/{id}/members`,
    needs: 'access_groups:write',
    fields: [several('model_group_ids', { ids: 'model_group' }), several('mcp_server_ids', { ids: 'mcp_server' })],
  },
  version: 'etag',
  // The gateway replaces each kind of member on its own.
  keeps: ['model_group_ids', 'mcp_server_ids', 'claude_code_plugin_ids'],
};

/** The coding tools a team or a project can be limited to (`Harness`). */
const HARNESSES = ['claude_code', 'codex', 'opencode', 'pi'];

/** What a grant can be of (`grants`: the kind of its resource). */
const GRANTED = [
  'model_group',
  'access_group',
  'mcp_server',
  'mcp_toolset',
  'search_tool',
  'claude_code_plugin',
  'prompt',
  'skill',
  'agent',
  'sandbox_profile',
];

/** What a budget is counted for (`budget_adjustments.scope_kind`), and over how long. */
const SCOPES = [
  'key',
  'project',
  'team',
  'membership',
  'org',
  'end_user',
  'tag',
  'model_group',
  'agent_session',
  'mcp_server',
  'shadow_eval_job',
];
const PERIODS = ['day', 'week', 'month', 'total'];

const ORG_ROLES = ['org_admin'];
const TEAM_ROLES = ['team_admin', 'member', 'viewer'];
/** Who is added as a member. */
const MEMBER: Field = { ...text('user_id', true), byEmail: true };
/** The roles someone can be invited to: of an organization, or of a team when one is named. */
const INVITED_ROLES = [...ORG_ROLES, ...TEAM_ROLES];
const PLATFORM_ROLES = ['platform_admin', 'platform_viewer', 'billing_admin'];
/** Every role a user can hold, on the platform or by a membership. */
const ROLES = [
  'platform_admin',
  'platform_viewer',
  'org_admin',
  'team_admin',
  'project_admin',
  'member',
  'viewer',
  'billing_admin',
];

/** What was made of each key of a page this month. */
const USE = {
  path: `${KEYS}/usage`,
  needs: 'spend:read',
  key: 'key_id',
  columns: ['last_used_at', 'spend_this_month'],
} as const;

/** A page of keys as one list: a new key and the bulk update behind its buttons, the actions and the
 * forms of a key with its row, and what is spent, where the page has it, in a tab of the row. */
export function mergedKeys(spec: PageSpec): ListPanel {
  const panels = Object.values(spec).flatMap((entry) => panelsOf(entry));
  const lists = panels.filter((panel) => panel.kind === 'list');
  const forms = panels.filter((panel) => panel.kind === 'form');
  const spend = panels.filter((panel) => panel.kind === 'report' || (panel.kind === 'form' && panel.action === 'adjust'));
  const [keys] = lists;
  const create = panels.find((panel) => panel.kind === 'link');
  if (keys === undefined || create === undefined) throw new Error('a page of keys lists them and makes new ones');
  return {
    ...keys,
    shows: 'key',
    select: ['block', 'revoke'],
    joined: USE,
    secondary: ['team_id', 'owner'].filter((column) => keys.columns?.includes(column) === true),
    createAt: create,
    listForms: forms.filter((panel) => panel.action === 'bulk_update'),
    rowActions: lists.flatMap((panel) => panel.rowActions ?? []),
    ...(spend.length === 0
      ? {}
      : {
          tabs: [
            { key: 'access', forms: lists.flatMap((panel) => panel.rowForms ?? []) },
            { key: 'spend', panels: spend, scope: 'key' },
          ],
        }),
  };
}

/** Identity and tenancy pages. Routes the gateway has: keys, budget balances and adjustments,
 * teams (list, joinable, join), invitations. The rest of the resources have no management route
 * yet and say so. */
export const tenancySpecs: Readonly<Record<string, PageSpec>> = {
  'api-keys': {
    list_filter_search: list(KEYS, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'key', 'team_id', 'owner', ...USE.columns, 'expires_at', 'status'],
      filters: ['q', { name: 'state', options: ['active', 'expired', 'rotating', 'blocked', 'revoked'] }, 'team_id', 'project_id'],
      search: 'key',
    }),
    create_incl_service_account_and_agent_key: newKey,
    edit_models_tags_limits_object_permissions: list(KEYS, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'state', 'team_id', 'prefix', 'expires_at', 'id', 'version'],
      rowForms: [
        {
          action: 'save',
          submit: {
            method: 'PATCH',
            path: `${KEYS}/{id}`,
            needs: 'keys:write',
            fields: [
              text('name'),
              several('allowed_models', { names: 'model_group' }),
              several('allowed_tags', { names: 'tag' }),
              several('default_tags', { names: 'tag' }),
              several('policies', { names: 'policy' }),
              several('allowed_prompts', { names: 'prompt' }),
              several('allowed_search_tools', { names: 'search_tool' }),
            ],
          },
          version: 'etag',
          unread: ['policies', 'allowed_prompts', 'allowed_search_tools'],
        },
      ],
    }),
    rotate_claim_block_unblock_revoke: list(KEYS, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'state', 'owner_user_id', 'id'],
      rowActions: [
        row('rotate', 'POST', `${KEYS}/{id}/rotate`, {
          secret: 'secret',
          confirm: true,
          when: { state: ['active'] },
          needs: 'keys:rotate',
        }),
        row('claim', 'POST', `${KEYS}/{id}/claim`, {
          secret: 'secret',
          confirm: true,
          when: { state: ['pending_claim'] },
          needs: 'keys:claim',
        }),
        // A block of a rotating key would revoke it: that key can be revoked, and says so.
        row('block', 'POST', `${KEYS}/{id}/block`, { confirm: true, when: { state: ['active'] }, needs: 'keys:write' }),
        row('unblock', 'POST', `${KEYS}/{id}/unblock`, { when: { state: ['blocked'] }, needs: 'keys:write' }),
        revokeKey,
      ],
    }),
    bulk_update: form('bulk_update', {
      method: 'POST',
      path: `${KEYS}/bulk-update`,
      needs: 'keys:write',
      fields: [{ name: 'items', type: 'json', required: true }],
    }),
    period_spend: report('/admin/v1/budget-balances?scope_type={scope_type}&scope_id={scope_id}', {
      params: { scope_type: SCOPES },
    }),
    reset_spend_via_adjustment: form('adjust', {
      method: 'POST',
      path: '/admin/v1/budget-adjustments',
      needs: 'billing:adjust',
      fields: [
        choice('scope_type', SCOPES, true),
        text('scope_id', true),
        choice('period', PERIODS, true),
        text('amount', true),
        text('reason', true),
      ],
    }),
  },
  'access-groups': {
    crud: [
      list(ACCESS_GROUPS, {
        detail: { path: `${ACCESS_GROUPS}/{id}` },
        columns: ['name', 'owner_org_id', 'description', 'id', 'version'],
        create: {
          method: 'POST',
          path: ACCESS_GROUPS,
          needs: 'access_groups:write',
          fields: [text('name', true), text('owner_org_id'), text('description')],
        },
        rowActions: [remove(`${ACCESS_GROUPS}/{id}`, 'access_groups:write')],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${ACCESS_GROUPS}/{id}`,
              needs: 'access_groups:write',
              fields: [text('name'), text('description')],
            },
            version: 'etag',
          },
          setMembers,
        ],
      }),
    ],
    // A grant gives a model group to an organization, team or project; there is no grant to a key.
    grant_to_org_team_key: [
      list(GRANTS, {
        detail: { path: `${GRANTS}/{id}` },
        columns: ['id', 'resource_kind', 'resource_id', 'grantee', 'created_by_user_id'],
        secondary: ['resource_kind', 'grantee'],
        filters: ['grantee_org_id', 'grantee_team_id', 'grantee_project_id', { name: 'resource_kind', options: GRANTED }],
        create: {
          method: 'POST',
          path: GRANTS,
          needs: 'grants:write',
          fields: [text('model_group_id', true), choice('grantee_kind', ['org', 'team', 'project'], true), text('grantee_id', true)],
        },
        rowActions: [remove(`${GRANTS}/{id}`, 'grants:write')],
      }),
    ],
    // Read only: an access group holds no limit of its own. The budgets set on a scope for access
    // groups are its balance rows of resource kind access_group (the group is the resource_id).
    group_budget: report('/admin/v1/budget-balances?scope_type={scope_type}&scope_id={scope_id}&resource_kind=access_group', {
      params: { scope_type: SCOPES },
    }),
  },
  budgets: {
    template_crud: [
      list(TEMPLATES, {
        detail: { path: `${TEMPLATES}/{id}` },
        columns: ['name', 'owner_org_id', 'policy', 'id', 'version'],
        create: {
          method: 'POST',
          path: TEMPLATES,
          needs: 'limits:write',
          fields: [text('name', true), text('owner_org_id'), limits('policy', { required: true })],
        },
        rowActions: [remove(`${TEMPLATES}/{id}`, 'limits:write')],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${TEMPLATES}/{id}`,
              needs: 'limits:write',
              fields: [text('name'), limits('policy')],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    // A template edit reaches every referrer; the report names them (teams, keys, end users) as far
    // as the reader's scope sees them.
    referrers_update_together: report(`${TEMPLATES}/{id}/referrers`),
  },
  organizations: {
    crud: list(ORGS, {
      detail: { path: `${ORGS}/{id}` },
      columns: ['name', 'allowed_models', 'end_user_auto_create', 'end_user_cap', 'id', 'version'],
      create: { method: 'POST', path: ORGS, needs: 'organizations:write', fields: [text('name', true)] },
      rowActions: [remove(`${ORGS}/{id}`, 'organizations:write')],
    }),
    members_add_remove_role: [
      list(`${ORGS}/{org_id}/members`, {
        columns: ['id', 'user_id', 'org_id', 'role', 'version'],
        secondary: ['user_id', 'role'],
        create: {
          method: 'POST',
          path: `${ORGS}/{org_id}/members`,
          needs: 'memberships:write',
          fields: [MEMBER, choice('role', ORG_ROLES, true)],
        },
        rowActions: [remove(`${ORGS}/{org_id}/members/{id}`, 'memberships:write')],
        rowForms: [
          {
            action: 'set_role',
            submit: {
              method: 'PATCH',
              path: `${ORGS}/{org_id}/members/{membership_id}`,
              needs: 'memberships:write',
              fields: [choice('role', ORG_ROLES, true)],
            },
            version: 'version',
          },
        ],
      }),
    ],
    models_limits_object_permissions: [
      form('save', {
        method: 'PATCH',
        path: `${ORGS}/{id}`,
        etagFrom: `${ORGS}/{id}`,
        needs: 'organizations:write',
        fields: [id, text('name'), several('allowed_models', { names: 'model_group' }), num('end_user_cap')],
      }),
      form('set_limit_policy', {
        method: 'PUT',
        path: `${ORGS}/{id}/limit-policy`,
        etagFrom: `${ORGS}/{id}`,
        needs: 'limits:write',
        fields: [id, limits('policy', { required: true, clears: true })],
      }),
    ],
    teams_under_org: list(`${TEAMS}?org_id={org_id}`, {
      detail: { path: `${TEAMS}/{id}` },
      columns: ['name', 'org_id', 'blocked', 'id', 'version'],
      secondary: ['org_id'],
    }),
  },
  projects: {
    crud: [
      list(PROJECTS, {
        detail: { path: `${PROJECTS}/{id}` },
        columns: ['name', 'org_id', 'team_id', 'allowed_models', 'priority_class', 'id', 'version'],
        secondary: ['org_id'],
        create: {
          method: 'POST',
          path: PROJECTS,
          needs: 'projects:write',
          fields: [text('team_id', true), text('name', true)],
        },
        rowActions: [remove(`${PROJECTS}/{id}`, 'projects:write')],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${PROJECTS}/{id}`,
              needs: 'projects:write',
              fields: [
                text('name'),
                several('allowed_models', { names: 'model_group' }),
                text('priority_class'),
                several('policies', { names: 'policy' }),
                several('allowed_prompts', { names: 'prompt' }),
                several('allowed_plugins', { names: 'claude_code_plugin' }),
                several('allowed_search_tools', { names: 'search_tool' }),
                several('allowed_harnesses', { options: HARNESSES }),
              ],
            },
            version: 'etag',
          },
          {
            action: 'replace_limit_policy',
            submit: {
              method: 'PUT',
              path: `${PROJECTS}/{id}/limit-policy`,
              needs: 'limits:write',
              fields: [limits('policy', { required: true, clears: true })],
            },
            version: 'etag',
            notice: 'kit.limitPolicyReplaced',
          },
        ],
      }),
    ],
    project_keys: list(`${KEYS}?project_id={project_id}`, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'state', 'project_id', 'id'],
      shows: 'key',
    }),
    model_quota: note('projects.model_quota_note'),
  },
  'tag-management': {
    crud: [
      list(TAGS, {
        detail: { path: `${TAGS}/{id}` },
        columns: ['name', 'org_id', 'id', 'version'],
        secondary: ['org_id'],
        filters: ['org_id'],
        create: {
          method: 'POST',
          path: TAGS,
          needs: 'tags:write',
          fields: [text('org_id', true), text('name', true), limits('policy', { ofTag: true })],
        },
        rowActions: [remove(`${TAGS}/{id}`, 'tags:write')],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${TAGS}/{id}`,
              needs: 'tags:write',
              fields: [text('name', true)],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    // The usage rollups by tag: requests, tokens and spend per UTC day and tag.
    tag_usage: report('/admin/v1/analytics/tags', { window: DAYS }),
  },
  teams: {
    crud: [
      list(TEAMS, {
        detail: { path: `${TEAMS}/{id}` },
        columns: ['name', 'org_id', 'blocked', 'id', 'version'],
        secondary: ['org_id'],
        filters: ['q'],
        search: 'team',
        create: {
          method: 'POST',
          path: TEAMS,
          needs: 'teams:write',
          fields: [text('org_id', true), text('name', true), limits('limit_policy'), several('allowed_models', { names: 'model_group' })],
        },
        rowActions: [
          row('block', 'POST', `${TEAMS}/{id}/block`, { ifMatchFrom: 'version', needs: 'teams:write' }),
          row('unblock', 'POST', `${TEAMS}/{id}/unblock`, { ifMatchFrom: 'version', needs: 'teams:write' }),
          remove(`${TEAMS}/{id}`, 'teams:write'),
          row('delete_revoke_keys', 'DELETE', `${TEAMS}/{id}?cascade=revoke`, { confirm: true, needs: 'teams:write' }),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${TEAMS}/{id}`,
              needs: 'teams:write',
              fields: [
                text('name'),
                several('allowed_tags', { names: 'tag' }),
                several('default_tags', { names: 'tag' }),
                several('policies', { names: 'policy' }),
                several('allowed_prompts', { names: 'prompt' }),
                several('allowed_plugins', { names: 'claude_code_plugin' }),
                several('allowed_search_tools', { names: 'search_tool' }),
                several('allowed_harnesses', { options: HARNESSES }),
              ],
            },
            version: 'etag',
          },
          {
            action: 'replace_limit_policy',
            submit: {
              method: 'PUT',
              path: `${TEAMS}/{id}/limit-policy`,
              needs: 'limits:write',
              fields: [limits('policy', { required: true, clears: true })],
            },
            version: 'etag',
            notice: 'kit.limitPolicyReplaced',
          },
        ],
      }),
    ],
    members_incl_bulk: [
      list(`${TEAMS}/{team_id}/members`, {
        columns: ['id', 'user_id', 'org_id', 'team_id', 'role', 'version'],
        secondary: ['user_id', 'role'],
        create: {
          method: 'POST',
          path: `${TEAMS}/{team_id}/members`,
          needs: 'memberships:write',
          fields: [MEMBER, choice('role', TEAM_ROLES, true)],
        },
        listForms: [
          form('bulk_add', {
            method: 'POST',
            path: `${TEAMS}/{team_id}/members/bulk`,
            needs: 'memberships:write',
            fields: [json('members', true)],
          }),
        ],
        rowActions: [remove(`${TEAMS}/{team_id}/members/{id}`, 'memberships:write')],
        rowForms: [
          {
            action: 'set_role',
            submit: {
              method: 'PATCH',
              path: `${TEAMS}/{team_id}/members/{membership_id}`,
              needs: 'memberships:write',
              fields: [choice('role', TEAM_ROLES, true)],
            },
            version: 'version',
          },
        ],
      }),
    ],
    member_permissions_read_only: list(`${TEAMS}/{team_id}/member-permissions`),
    member_budget_adjustment: form('adjust', {
      method: 'POST',
      path: '/admin/v1/budget-adjustments',
      needs: 'billing:adjust',
      fields: [
        choice('scope_type', SCOPES, true),
        text('scope_id', true),
        choice('period', PERIODS, true),
        text('amount', true),
        text('reason', true),
      ],
    }),
    models_and_aliases: form('save', {
      method: 'PATCH',
      path: `${TEAMS}/{id}`,
      etagFrom: `${TEAMS}/{id}`,
      needs: 'teams:write',
      fields: [id, several('allowed_models', { names: 'model_group' }), json('model_aliases')],
    }),
    // The longest lifetime a member's key of the team may have (ruling 262): a team admin governs
    // it with `keys:write`.
    member_key_lifetime: form('save', {
      method: 'PATCH',
      path: `${TEAMS}/{id}`,
      etagFrom: `${TEAMS}/{id}`,
      needs: 'keys:write',
      fields: [id, num('member_key_max_duration_seconds')],
    }),
    // A team's callbacks are its logging policy: the destinations and body mode of its own logs.
    team_callbacks: setting(`${TEAMS}/{team_id}/logging-policy`, {
      value: 'policy',
      needs: 'settings:write',
      ...settingFields('logging_policy', 'teams.team_callbacks'),
    }),
    default_team_settings: setting(`${DEFAULTS}/team`, {
      readers: 'platform',
      value: 'value',
      needs: 'settings:write',
      ...settingFields('team_defaults', 'teams.default_team_settings'),
    }),
    joinable_teams: list('/admin/v1/teams?joinable=true', {
      columns: ['name', 'org_id', 'id'],
      rowActions: [row('join', 'POST', '/admin/v1/teams/{id}/join')],
    }),
    team_keys: list(`${KEYS}?team_id={team_id}`, {
      detail: { path: `${KEYS}/{id}` },
      columns: ['name', 'state', 'team_id', 'id'],
      shows: 'key',
    }),
    spend_by_member: spend(`/admin/v1/spend?scope_type=team&scope_id={team_id}&group_by=user`, []),
    deleted_teams_view: list('/admin/v1/teams?state=deleted', {
      columns: ['name', 'org_id', 'deleted', 'id'],
    }),
  },
  users: {
    crud: [
      list(USERS, {
        detail: { path: `${USERS}/{id}` },
        columns: ['email', 'status', 'platform_role', 'display_name', 'id', 'version'],
        secondary: ['display_name', 'platform_role'],
        filters: ['q', { name: 'role', options: ROLES }, 'org_id'],
        search: 'user',
        create: { method: 'POST', path: USERS, needs: 'users:write', fields: [text('email', true), choice('platform_role', PLATFORM_ROLES)] },
        rowActions: [
          row('block', 'POST', `${USERS}/{id}/block`, { confirm: true, needs: 'users:write' }),
          row('unblock', 'POST', `${USERS}/{id}/unblock`, { needs: 'users:write' }),
          remove(`${USERS}/{id}`, 'users:write'),
        ],
        rowForms: [
          {
            action: 'save',
            submit: {
              method: 'PATCH',
              path: `${USERS}/{id}`,
              needs: 'users:write',
              fields: [text('email'), text('display_name'), choice('platform_role', PLATFORM_ROLES)],
            },
            version: 'etag',
          },
        ],
      }),
    ],
    bulk_create_and_update: [
      form('bulk_create', {
        method: 'POST',
        path: `${USERS}/bulk-create`,
        needs: 'users:write',
        fields: [json('items', true)],
      }),
      form('bulk_update', {
        method: 'POST',
        path: `${USERS}/bulk-update`,
        needs: 'users:write',
        fields: [json('items', true)],
      }),
    ],
    roles: list('/admin/v1/meta/roles', {
      items: 'roles',
      idField: 'name',
      columns: ['name', 'permissions'],
      secondary: ['permissions'],
      words: { name: 'role' },
    }),
    invite_and_resend: list('/admin/v1/invitations?org_id={org_id}', {
      create: {
        method: 'POST',
        path: '/admin/v1/invitations',
        needs: 'invitations:write',
        fields: [text('email', true), choice('role', INVITED_ROLES, true), text('team_id')],
        // The organization that was chosen above the list.
        rowFields: ['org_id'],
      },
      rowActions: [
        row('resend', 'POST', '/admin/v1/invitations/{id}/resend', { needs: 'invitations:write' }),
        row('delete', 'DELETE', '/admin/v1/invitations/{id}', { confirm: true, needs: 'invitations:write' }),
      ],
    }),
    default_user_settings: setting(`${DEFAULTS}/user`, {
      readers: 'platform',
      value: 'value',
      needs: 'settings:write',
      ...settingFields('user_defaults', 'internal-users.default_user_settings'),
    }),
    user_detail: list(`${USERS}/{user_id}`),
  },
};
