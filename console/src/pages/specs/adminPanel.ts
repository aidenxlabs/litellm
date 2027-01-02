import type { PageSpec, SectionGroup } from '../kit/types';
import { body, form, list, remove, row, setting, text, time, widget } from './helpers';
import { settingFields } from './settingFields';

const IDP = '/admin/v1/identity-providers';
const AUTH = '/admin/v1/platform-settings/auth';
const UI_PLUGINS = '/admin/v1/ui-plugins';

/** The headings of the admin panel's directory, each with its sections. */
export const adminPanelGroups: readonly SectionGroup[] = [
  {
    title: 'pages.admin-panel.group.sign_in',
    keys: [
      'idp_crud_and_test',
      'group_to_role_mapping',
      'org_email_domains',
      'scim_tokens_shown_once',
      'scim_guard_approve_reset',
    ],
  },
  {
    title: 'pages.admin-panel.group.security',
    keys: [
      'platform_ip_allowlist_with_lockout_confirmation',
      'login_throttle_and_password_policy',
      'session_limits',
    ],
  },
  {
    title: 'pages.admin-panel.group.logging',
    keys: ['body_mode_retention_redaction', 'org_and_team_overrides_only_tighten'],
  },
  {
    title: 'pages.admin-panel.group.console',
    keys: ['nav_visibility_and_page_access', 'user_banner', 'default_language', 'plugin_list_and_enable'],
  },
  { title: 'pages.admin-panel.group.connections', keys: ['read_only_status_and_test', 'settings_read_write'] },
];

/** The admin panel's sections, one per function. */
export const adminPanelSpecs: Readonly<Record<string, PageSpec>> = {
  'admin-panel': {
    idp_crud_and_test: list(IDP, {
      detail: { path: `${IDP}/{id}` },
      create: { method: 'POST', path: IDP, needs: 'identity_providers:write', fields: [body] },
      rowActions: [
        row('test', 'POST', `${IDP}/{id}/test`, { needs: 'identity_providers:write' }),
        remove(`${IDP}/{id}`, 'identity_providers:write'),
      ],
    }),
    group_to_role_mapping: list(`${IDP}/{idp_id}/role-mappings`, {
      create: {
        method: 'POST',
        path: `${IDP}/{idp_id}/role-mappings`,
        needs: 'role_mappings:write',
        fields: [body],
      },
      rowActions: [remove(`${IDP}/{idp_id}/role-mappings/{id}`, 'role_mappings:write')],
    }),
    org_email_domains: list('/admin/v1/org-email-domains', {
      filters: ['org_id'],
      perOrganization: true,
      create: { method: 'POST', path: '/admin/v1/org-email-domains', needs: 'email_domains:write', fields: [body] },
      rowActions: [
        row('verify', 'POST', '/admin/v1/org-email-domains/{id}/verify', { needs: 'email_domains:write' }),
        row('approve', 'POST', '/admin/v1/org-email-domains/{id}/approve', { needs: 'email_domains:approve' }),
        row('revoke', 'POST', '/admin/v1/org-email-domains/{id}/revoke', { confirm: true, needs: 'email_domains:write' }),
      ],
    }),
    platform_ip_allowlist_with_lockout_confirmation: setting(AUTH, {
      readers: 'platform',
      method: 'PATCH',
      value: 'settings',
      version: 'version',
      confirmLockout: true,
      needs: 'auth_settings:write',
      ...settingFields('auth', 'admin-panel.platform_ip_allowlist_with_lockout_confirmation'),
    }),
    login_throttle_and_password_policy: setting(AUTH, {
      readers: 'platform',
      method: 'PATCH',
      value: 'settings',
      version: 'version',
      confirmLockout: true,
      needs: 'auth_settings:write',
      ...settingFields('auth', 'admin-panel.login_throttle_and_password_policy'),
    }),
    session_limits: setting(AUTH, {
      readers: 'platform',
      method: 'PATCH',
      value: 'settings',
      version: 'version',
      confirmLockout: true,
      needs: 'auth_settings:write',
      ...settingFields('auth', 'admin-panel.session_limits'),
    }),
    scim_tokens_shown_once: list(`${IDP}/{idp_id}/scim-tokens`, {
      create: {
        method: 'POST',
        path: `${IDP}/{idp_id}/scim-tokens`,
        needs: 'scim_tokens:write',
        secret: 'token',
        fields: [body],
      },
      rowActions: [
        row('rotate', 'POST', `${IDP}/{idp_id}/scim-tokens/{id}/rotate`, {
          secret: 'token',
          confirm: true,
          needs: 'scim_tokens:write',
        }),
        remove(`${IDP}/{idp_id}/scim-tokens/{id}`, 'scim_tokens:write'),
      ],
    }),
    scim_guard_approve_reset: list(`${IDP}/{idp_id}/scim-guard`, {
      listForms: [
        form('approve', {
          method: 'POST',
          path: `${IDP}/{idp_id}/scim-guard/approve`,
          needs: 'scim_guard:approve',
          fields: [time('until', true)],
        }),
        form('reset', { method: 'POST', path: `${IDP}/{idp_id}/scim-guard/reset`, needs: 'scim_guard:approve' }),
      ],
    }),
    nav_visibility_and_page_access: setting('/admin/v1/ui-settings', {
      readers: 'platform',
      value: 'value',
      needs: 'ui_settings:write',
      ...settingFields('ui', 'admin-panel.nav_visibility_and_page_access'),
    }),
    user_banner: setting('/admin/v1/ui-settings', {
      readers: 'platform',
      value: 'value',
      needs: 'ui_settings:write',
      ...settingFields('ui', 'admin-panel.user_banner'),
    }),
    default_language: setting('/admin/v1/ui-settings', {
      readers: 'platform',
      value: 'value',
      needs: 'ui_settings:write',
      ...settingFields('ui', 'admin-panel.default_language'),
    }),
    body_mode_retention_redaction: setting('/admin/v1/settings/request-logging', {
      readers: 'platform',
      value: 'value',
      needs: 'settings:write',
      ...settingFields('request_logging', 'admin-panel.body_mode_retention_redaction'),
    }),
    org_and_team_overrides_only_tighten: [
      setting('/admin/v1/orgs/{org_id}/logging-policy', {
        value: 'policy',
        needs: 'settings:write',
        ...settingFields('logging_policy', 'admin-panel.org_and_team_overrides_only_tighten'),
      }),
      setting('/admin/v1/teams/{team_id}/logging-policy', {
        value: 'policy',
        needs: 'settings:write',
        ...settingFields('logging_policy', 'admin-panel.org_and_team_overrides_only_tighten'),
      }),
    ],
    read_only_status_and_test: [
      list('/admin/v1/system/secret-backends', {
        readers: 'platform',
        idField: 'name',
        columns: ['name', 'configured', 'reachable', 'latency_ms'],
      }),
      form('test', { method: 'POST', path: '/admin/v1/system/secret-backends:test', needs: 'system:write' }),
    ],
    plugin_list_and_enable: [
      list(UI_PLUGINS, {
        readers: 'platform',
        detail: { path: `${UI_PLUGINS}/{id}` },
        columns: ['name', 'display_name', 'url', 'enabled', 'id', 'version'],
        secondary: ['display_name'],
        create: {
          method: 'POST',
          path: UI_PLUGINS,
          needs: 'ui_plugins:write',
          fields: [text('name', true), text('display_name'), text('url', true), text('credential_id')],
        },
        rowActions: [
          row('enable', 'PATCH', `${UI_PLUGINS}/{id}`, { body: { enabled: true }, ifMatchFrom: 'version', needs: 'ui_plugins:write' }),
          row('disable', 'PATCH', `${UI_PLUGINS}/{id}`, { body: { enabled: false }, ifMatchFrom: 'version', needs: 'ui_plugins:write' }),
          remove(`${UI_PLUGINS}/{id}`, 'ui_plugins:write'),
        ],
      }),
      widget('ui_plugins', 'platform'),
    ],
    settings_read_write: setting('/admin/v1/settings/websearch-interception', {
      readers: 'platform',
      value: 'value',
      needs: 'settings:write',
      ...settingFields('websearch', 'admin-panel.settings_read_write'),
    }),
  },
};
