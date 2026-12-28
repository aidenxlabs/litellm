import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../api/client';
import { ApiError, request, runtime } from '../api/request';
import type { Reply } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { signIn, strictI18n } from '../test/harness';
import { chooseFor, entryOf, openAs, say, sectionOf, settingPanels, settled } from '../test/pages';
import type { Who } from '../test/pages';
import { fieldText, objectKindOf } from './kit/ObjectPicker';
import { flatten, readAt, undeclared, writeAt } from './kit/settingDraft';
import type { SettingField, SettingPanel } from './kit/types';
import { fillPath } from './kit/write';
import { adminPanelGroups } from './specs/adminPanel';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

/** The document inside a reply and the version a write of it names. */
function documentOf(panel: SettingPanel, reply: Reply<Record<string, unknown>>) {
  const held = panel.value === undefined ? reply.data : reply.data[panel.value];
  const version = panel.version === undefined ? undefined : reply.data[panel.version];
  const doc =
    panel.omit === undefined
      ? held
      : Object.fromEntries(Object.entries(held as object).filter(([name]) => !panel.omit?.includes(name)));
  const ifMatch = reply.etag ?? (typeof version === 'number' && version > 0 ? `"${String(version)}"` : undefined);
  return { doc, ifMatch };
}

/** A new model group: what the routing documents belong to. */
async function newGroup(): Promise<string> {
  const { data } = await request<{ id: string }>('POST', '/admin/v1/model-groups', {
    body: { name: `settings-${crypto.randomUUID()}` },
  });
  return data.id;
}

const AUTH = '/admin/v1/platform-settings/auth';
const LOGGING = '/admin/v1/settings/request-logging';

/** Section `<page id>.<function>` with every document of it read. */
async function openSettings(section: string, who: Who = 'admin', prepare?: () => Promise<void>) {
  const [page = '', fn = ''] = section.split('.');
  const { gateway } = await openAs(who, page, prepare);
  const scope = await sectionOf(page, fn);
  await settled(scope);
  return { gateway, scope };
}

const press = async (scope: HTMLElement, key: string) =>
  userEvent.click(within(scope).getByRole('button', { name: say(key) }));
const box = (scope: HTMLElement) => within(scope).getByLabelText<HTMLTextAreaElement>(say('kit.document'));
const input = (scope: HTMLElement, field: string) =>
  within(scope).getByLabelText<HTMLInputElement>(say(`settings.${field}`));
const put = (control: HTMLElement, value: string) => fireEvent.change(control, { target: { value } });
const shown = (scope: HTMLElement): unknown => JSON.parse(box(scope).value);

interface Write {
  method: string;
  body: unknown;
  headers: Headers;
}

/** Records every write to `path`. `answer` stands in for the gateway; without it the write is made. */
function watchWrites(path: string, answer?: (write: Write) => Response | Promise<Response>): Write[] {
  const writes: Write[] = [];
  const live = runtime.fetch;
  runtime.fetch = async (url, init) => {
    const method = init?.method ?? 'GET';
    if (method === 'GET' || new URL(String(url)).pathname !== path) return live(url, init);
    const write = { method, body: JSON.parse(String(init?.body)) as unknown, headers: new Headers(init?.headers) };
    writes.push(write);
    return answer === undefined ? live(url, init) : answer(write);
  };
  return writes;
}

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

/** Answers the reads of `path` as the gateway does for a document that was never saved. */
function neverSaved(path: string): void {
  const live = runtime.fetch;
  runtime.fetch = async (url, init) =>
    (init?.method ?? 'GET') === 'GET' && new URL(String(url)).pathname === path
      ? json({ error: { code: 'not_found', message: 'not found' } }, 404)
      : live(url, init);
}

describe('settings', () => {
  it('settings::every_panel_switches_between_form_and_json_and_back', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const params = { org_id: gateway.org_admin.org_id, team_id: gateway.org_admin.team_id, id: await newGroup() };
    const sections = new Map<string, SettingPanel[]>();
    for (const { section, panel } of settingPanels()) sections.set(section, [...(sections.get(section) ?? []), panel]);
    for (const [section, panels] of sections) {
      const { scope } = await openSettings(section);
      for (const [name, value] of Object.entries(params)) {
        const asked = panels.find((panel) => panel.path.includes(`{${name}}`));
        if (asked === undefined) continue;
        const text = fieldText(name, objectKindOf(name, asked.path));
        for (const chooser of within(scope).getAllByRole('form', { name: say('kit.chooser') })) {
          const field = within(chooser).queryByLabelText(say(text));
          if (field !== null) put(field, value);
        }
      }
      await settled(scope);
      const forms = within(scope).getAllByRole('form', { name: say('actions.save') });
      expect(forms, section).toHaveLength(panels.length);
      for (const [at, panel] of panels.entries()) {
        const form = forms[at] as HTMLElement;
        const pressed = (key: string) => within(form).getByRole('button', { name: say(key), pressed: true });
        pressed('kit.form');
        expect(within(form).queryByLabelText(say('kit.document'))).toBeNull();
        await press(form, 'kit.json');
        pressed('kit.json');
        const read = await request<Record<string, unknown>>('GET', fillPath(panel.path, params)).catch(() => undefined);
        expect(shown(form), section).toEqual(read === undefined ? panel.initial : documentOf(panel, read).doc);
        await press(form, 'kit.form');
        expect(within(form).queryByLabelText(say('kit.document'))).toBeNull();
        const first = panel.nullable === true ? 'kit.setPolicy' : (panel.fields[0]?.text ?? '');
        expect(within(form).getAllByText(say(first)).length, section).toBeGreaterThan(0);
      }
      cleanup();
    }
  });

  it('settings::a_change_in_one_view_shows_in_the_other', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    put(input(scope, 'auth.session.idle_s'), '1234');
    await press(scope, 'kit.json');
    expect(shown(scope)).toMatchObject({ session: { idle_s: 1234 } });
    put(box(scope), box(scope).value.replace('1234', '2345'));
    await press(scope, 'kit.form');
    expect(input(scope, 'auth.session.idle_s')).toHaveValue('2345');
    // The JSON view says which other sections its document holds.
    await press(scope, 'kit.json');
    expect(scope).toHaveTextContent(say('pages.admin-panel.login_throttle_and_password_policy'));
    await press(scope, 'actions.discard');
    expect(shown(scope)).not.toMatchObject({ session: { idle_s: 2345 } });
    expect(within(scope).getByRole('button', { name: say('actions.discard') })).toBeDisabled();
  });

  it('settings::a_number_says_its_unit_and_range', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const field = input(scope, 'auth.session.idle_s');
    const bounds = field.parentElement?.querySelector('.hint');
    expect(bounds).toHaveTextContent(say('kit.unit.s'));
    // Whoever does not see it beside the field hears it with the explanation.
    expect(field).toHaveAccessibleDescription(`${say('settings.auth.session.idle_s.hint')} ${bounds?.textContent ?? ''}`);
  });

  it('settings::keys_the_form_does_not_know_survive_a_save', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const writes = watchWrites(AUTH, () => json({ version: 2 }));
    await press(scope, 'kit.json');
    put(box(scope), JSON.stringify({ ...(shown(scope) as object), x_future: 1 }));
    await press(scope, 'kit.form');
    expect(within(scope).getByText('x_future')).toBeInTheDocument();
    expect(within(scope).getByText('admin_only_routes')).toBeInTheDocument();
    put(input(scope, 'auth.session.idle_s'), '1234');
    await press(scope, 'actions.save');
    await waitFor(() => expect(writes).toHaveLength(1));
    expect(writes[0]?.body).toEqual({ x_future: 1, session: { idle_s: 1234 } });
    // The way to a setting without a control is one press away.
    await press(scope, 'kit.editJson');
    expect(box(scope)).toBeInTheDocument();
  });

  it('settings::invalid_json_and_a_wrong_type_stay_in_json_with_the_text_kept', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    await press(scope, 'kit.json');
    put(box(scope), '{');
    await press(scope, 'kit.form');
    expect(within(scope).getByRole('alert')).toHaveTextContent('Line 1, column 2: the { on line 1 is never closed.');
    expect(box(scope)).toHaveValue('{');
    const wrong = '{"session":{"idle_s":"5"}}';
    put(box(scope), wrong);
    expect(within(scope).queryByRole('alert')).toBeNull();
    await press(scope, 'kit.form');
    expect(within(scope).getByRole('alert')).toHaveTextContent(/^Line 1, column 22: .*session\.idle_s/);
    expect(box(scope)).toHaveValue(wrong);
  });

  it('settings::an_invalid_field_keeps_the_form_open', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const writes = watchWrites(AUTH);
    const idle = input(scope, 'auth.session.idle_s');
    await userEvent.clear(idle);
    await userEvent.type(idle, '1x');
    await press(scope, 'kit.json');
    expect(within(scope).queryByLabelText(say('kit.document'))).toBeNull();
    expect(idle).toHaveValue('1x');
    expect(idle).toHaveAttribute('aria-invalid', 'true');
    expect(idle).toHaveFocus();
    await press(scope, 'actions.save');
    expect(writes).toEqual([]);
    cleanup();

    // A group without defaults of its own has to be filled in before it can be saved.
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const id = await newGroup();
    const { scope: cache } = await openSettings('caching.per_group_ttl_and_switch');
    await chooseFor(cache, { 'objects.model_group': id });
    await settled(cache);
    // A field that takes JSON says where it is none, and says it once.
    const marks = input(cache, 'cache_policy.cache_control_injection_points');
    put(marks, '{"a" 1}');
    await press(cache, 'kit.json');
    expect(within(cache).getByRole('alert')).toHaveTextContent('Line 1, column 6: a colon is missing after "a".');
    expect(marks).toHaveFocus();
    put(marks, '[]');
    expect(within(cache).queryByRole('alert')).toBeNull();
    await userEvent.click(input(cache, 'cache_policy.semantic'));
    await press(cache, 'kit.json');
    const threshold = input(cache, 'cache_policy.semantic.threshold_milli');
    expect(threshold).toHaveAttribute('aria-invalid', 'true');
    // A decimal can be typed one character at a time.
    await userEvent.type(threshold, '0.05');
    expect(threshold).toHaveValue('0.05');
  });

  it('settings::deleting_a_key_of_the_auth_document_takes_effect', async () => {
    const { scope } = await openSettings('admin-panel.platform_ip_allowlist_with_lockout_confirmation');
    const everyone = ['0.0.0.0/0', '::/0'];
    await press(scope, 'kit.json');
    put(box(scope), JSON.stringify({ ...(shown(scope) as object), login_ip_allowlist: everyone }));
    await press(scope, 'actions.save');
    await within(scope).findByText(say('kit.saved'));
    expect(shown(scope)).toMatchObject({ login_ip_allowlist: everyone });
    const { login_ip_allowlist: _, ...rest } = shown(scope) as Record<string, unknown>;
    put(box(scope), JSON.stringify(rest));
    await press(scope, 'actions.save');
    await waitFor(() => expect(shown(scope)).toMatchObject({ login_ip_allowlist: null }));
  });

  it('settings::a_first_save_sends_the_whole_document', async () => {
    const { scope } = await openSettings('admin-panel.settings_read_write');
    // Never saved: this gateway says so, and the form starts from the defaults.
    expect(scope).toHaveTextContent(say('kit.notSavedYet'));
    await userEvent.click(input(scope, 'websearch.enabled_providers'));
    await press(scope, 'actions.save');
    await within(scope).findByText(say('kit.saved'));
    expect(scope).not.toHaveTextContent(say('kit.notSavedYet'));
    const { data } = await request<{ value: unknown }>('GET', '/admin/v1/settings/websearch-interception');
    expect(data.value).toMatchObject({ enabled: false, enabled_providers: [] });
    cleanup();

    const path = '/admin/v1/ui-settings';
    const [page = '', fn = ''] = 'admin-panel.user_banner'.split('.');
    await openAs('admin', page);
    neverSaved(path);
    const writes = watchWrites(path, () => json({ version: 1 }));
    const banner = await sectionOf(page, fn);
    await settled(banner);
    put(input(banner, 'ui.banner'), 'Maintenance on Sunday');
    await press(banner, 'actions.save');
    await waitFor(() => expect(writes).toHaveLength(1));
    expect(writes[0]).toMatchObject({
      method: 'PUT',
      body: { theme: null, nav_visibility: [], page_access: [], banner: 'Maintenance on Sunday', default_language: 'en' },
    });
    expect(writes[0]?.headers.has('if-match')).toBe(false);
  });

  it('settings::a_refusal_names_the_field_beside_it', async () => {
    const { scope } = await openSettings('admin-panel.body_mode_retention_redaction');
    const field = () => input(scope, 'request_logging.max_body_bytes');
    put(field(), '9999999');
    await press(scope, 'actions.save');
    const alert = await within(scope).findByRole('alert');
    await waitFor(() => expect(field()).toHaveFocus());
    expect(field()).toHaveAttribute('aria-invalid', 'true');
    expect(field()).toHaveAccessibleDescription(expect.stringContaining(alert.textContent ?? '') as string);
    await press(scope, 'kit.json');
    expect(within(scope).getByRole('alert')).toHaveTextContent('max_body_bytes');
    expect(within(scope).getByRole('alert')).toHaveTextContent(alert.textContent ?? '');
  });

  it('settings::a_refusal_in_one_sentence_shows_once_below', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    put(input(scope, 'auth.session.idle_s'), '1');
    await press(scope, 'actions.save');
    const alerts = async () => (await within(scope).findAllByRole('alert')).map((alert) => alert.textContent);
    const said = await alerts();
    expect(said).toHaveLength(1);
    await press(scope, 'kit.json');
    expect(await alerts()).toEqual(said);
  });

  it('settings::a_logging_policy_switched_off_is_stored_as_null', async () => {
    const { gateway, scope } = await openSettings('teams.team_callbacks');
    const path = `/admin/v1/teams/${gateway.org_admin.team_id}/logging-policy`;
    await chooseFor(scope, { 'fields.team_id': gateway.org_admin.team_id });
    await settled(scope);
    const stored = async () => (await request<{ policy: unknown }>('GET', path)).data.policy;
    const policy = () => within(scope).getByRole('checkbox', { name: say('kit.setPolicy') });
    expect(await stored()).toBeNull();
    expect(policy()).not.toBeChecked();
    expect(within(scope).queryByLabelText(say('settings.logging_policy.content'))).toBeNull();
    await userEvent.click(policy());
    expect(input(scope, 'logging_policy.content')).toHaveValue('none');
    await press(scope, 'actions.save');
    await within(scope).findByText(say('kit.saved'));
    const initial = settingPanels().find(({ section }) => section === 'teams.team_callbacks')?.panel.initial;
    expect(await stored()).toEqual(initial);
    await userEvent.click(policy());
    await press(scope, 'actions.save');
    await waitFor(async () => expect(await stored()).toBeNull());
    await press(scope, 'kit.json');
    expect(box(scope)).toHaveValue('null');
  });

  it('settings::all_three_sign_in_sections_ask_before_locking_out', async () => {
    const elsewhere = ['198.51.100.0/24'];
    for (const { section } of settingPanels().filter(({ panel }) => panel.path === AUTH)) {
      const { scope } = await openSettings(section);
      const writes = watchWrites(AUTH, (write) =>
        write.headers.get('x-confirm-lockout') === 'true'
          ? json({ version: 2 })
          : json(
              {
                error: {
                  code: 'lockout_warning',
                  message: 'lock out',
                  details: { client_ip: '203.0.113.9', allowlist: elsewhere },
                },
              },
              409,
            ),
      );
      await press(scope, 'kit.json');
      put(box(scope), JSON.stringify({ ...(shown(scope) as object), ip_allowlist: elsewhere }));
      await press(scope, 'actions.save');
      const warning = await within(scope).findByRole('alert');
      expect(warning).toHaveAttribute('data-lockout', 'true');
      expect(warning).toHaveTextContent('203.0.113.9');
      await press(scope, 'actions.confirm_lockout');
      await waitFor(() => expect(writes).toHaveLength(2));
      expect(writes.map(({ headers }) => headers.get('x-confirm-lockout'))).toEqual([null, 'true']);
      expect(writes.map(({ body }) => body)).toEqual([{ ip_allowlist: elsewhere }, { ip_allowlist: elsewhere }]);
      cleanup();
    }
  });

  it('settings::a_reader_without_the_permission_sees_both_views_read_only', async () => {
    // The gateway answers as it does the administrator, but says the caller may not write the document.
    const { scope } = await openSettings('admin-panel.user_banner', 'admin', async () => {
      const live = runtime.fetch;
      runtime.fetch = async (url, init) => {
        const resp = await live(url, init);
        if (!String(url).endsWith('/admin/v1/me')) return resp;
        const me = (await resp.json()) as Me;
        return json({ ...me, permissions: me.permissions?.filter((permission) => permission !== 'ui_settings:write') });
      };
    });
    expect(input(scope, 'ui.banner')).toBeDisabled();
    await press(scope, 'kit.json');
    expect(box(scope)).toHaveAttribute('readonly');
    for (const key of ['actions.save', 'actions.discard']) {
      expect(within(scope).queryByRole('button', { name: say(key) }), key).toBeNull();
    }
  });

  it('settings::saving_twice_in_a_row_sends_one_request', async () => {
    const { scope } = await openSettings('admin-panel.body_mode_retention_redaction');
    let release: (resp: Response) => void = () => undefined;
    const writes = watchWrites(LOGGING, () => new Promise<Response>((resolve) => (release = resolve)));
    const form = within(scope).getByRole('form', { name: say('actions.save') });
    fireEvent.submit(form);
    fireEvent.submit(form);
    await waitFor(() => expect(within(scope).getByRole('button', { name: say('actions.save') })).toBeDisabled());
    fireEvent.submit(form);
    release(json({ version: 1 }));
    await within(scope).findByText(say('kit.saved'));
    expect(within(scope).getByRole('button', { name: say('actions.save') })).toBeEnabled();
    expect(writes).toHaveLength(1);
  });

  it('settings::two_sections_of_one_document_save_one_after_the_other', async () => {
    const { scope: session } = await openSettings('admin-panel.session_limits');
    const throttle = await sectionOf('admin-panel', 'login_throttle_and_password_policy');
    await settled(throttle);
    put(input(throttle, 'auth.login_throttle.max_failures'), '11');
    await press(throttle, 'actions.save');
    await within(throttle).findByText(say('kit.saved'));
    await sectionOf('admin-panel', 'session_limits');
    put(input(session, 'auth.session.idle_s'), '1800');
    await press(session, 'actions.save');
    await within(session).findByText(say('kit.saved'));
    const { data } = await request<{ settings: unknown }>('GET', AUTH);
    expect(data.settings).toMatchObject({ session: { idle_s: 1800 }, login_throttle: { max_failures: 11 } });
  });

  it('settings::an_unsaved_change_is_replayed_after_a_neighbour_saves', async () => {
    const everyone = ['0.0.0.0/0', '::/0'];
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const before = await request<{ version: number }>('GET', AUTH);
    await request('PATCH', AUTH, {
      body: { login_ip_allowlist: everyone },
      ifMatch: before.etag ?? `"${String(before.data.version)}"`,
    });
    const { scope: allowlist } = await openSettings('admin-panel.platform_ip_allowlist_with_lockout_confirmation');
    const list = within(allowlist).getByRole('checkbox', {
      name: `${say('kit.setList')} ${say('settings.auth.login_ip_allowlist')}`,
    });
    expect(list).toBeChecked();
    await userEvent.click(list);

    const session = await sectionOf('admin-panel', 'session_limits');
    await settled(session);
    put(input(session, 'auth.session.idle_s'), '1900');
    await press(session, 'actions.save');
    await within(session).findByText(say('kit.saved'));

    await sectionOf('admin-panel', 'platform_ip_allowlist_with_lockout_confirmation');
    // The neighbour's change is in, and the list is still switched off.
    await press(allowlist, 'kit.json');
    await waitFor(() => expect(shown(allowlist)).toMatchObject({ session: { idle_s: 1900 } }));
    expect((shown(allowlist) as { login_ip_allowlist?: unknown }).login_ip_allowlist ?? null).toBeNull();
    await press(allowlist, 'actions.save');
    await within(allowlist).findByText(say('kit.saved'));
    const { data } = await request<{ settings: unknown }>('GET', AUTH);
    expect(data.settings).toMatchObject({ session: { idle_s: 1900 }, login_ip_allowlist: null });
  });

  it('settings::what_a_document_is_of_stays_while_it_has_changes', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const [id, other] = [await newGroup(), await newGroup()];
    const { scope } = await openSettings('caching.per_group_ttl_and_switch');
    await chooseFor(scope, { 'objects.model_group': id });
    await settled(scope);
    const group = () => within(scope).getByLabelText(say('objects.model_group'));
    put(input(scope, 'cache_policy.cache_control_injection_points'), '[{"location": "message"}]');
    expect(group()).toBeDisabled();
    expect(within(scope).getByText(say('kit.chooserHeld'))).toBeInTheDocument();
    await press(scope, 'actions.discard');
    expect(group()).toBeEnabled();
    const reads: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (url, init) => {
      reads.push(new URL(String(url)).pathname);
      return live(url, init);
    };
    await chooseFor(scope, { 'objects.model_group': other });
    await waitFor(() => expect(reads.some((path) => path.includes(other))).toBe(true));
  });

  it('settings::routing_policy_and_fallbacks_save_one_after_the_other', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const [id, other] = [await newGroup(), await newGroup()];
    const { scope } = await openSettings('models-and-endpoints.per_group_routing_policy_and_fallbacks');
    // Both documents are of one group, which is asked for once.
    expect(within(scope).getAllByRole('combobox', { name: say('objects.model_group') })).toHaveLength(1);
    await chooseFor(scope, { 'objects.model_group': id });
    await waitFor(() => expect(within(scope).getAllByRole('form', { name: say('actions.save') })).toHaveLength(2));
    const [policy, chains] = within(scope).getAllByRole('form', { name: say('actions.save') }) as [
      HTMLElement,
      HTMLElement,
    ];
    put(input(policy, 'routing_policy.retry.base_ms'), '700');
    await press(policy, 'actions.save');
    await within(policy).findByText(say('kit.saved'));
    put(input(chains, 'fallbacks.general'), other);
    await press(chains, 'actions.save');
    await within(chains).findByText(say('kit.saved'));
    put(input(policy, 'routing_policy.retry.base_ms'), '800');
    await press(policy, 'actions.save');
    await waitFor(async () => {
      const { data } = await request<{ routing_policy: unknown }>('GET', `/admin/v1/model-groups/${id}/routing-policy`);
      expect(data.routing_policy).toMatchObject({ retry: { base_ms: 800 }, fallbacks: { generic: [other] } });
    });
  });

  it('settings::a_conflict_keeps_the_draft_until_the_latest_version_is_asked_for', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const idle = () => input(scope, 'auth.session.idle_s');
    put(idle(), '1500');
    // Someone else saves in the meantime.
    const { data, etag } = await request<{ version: number }>('GET', AUTH);
    await request('PATCH', AUTH, {
      body: { session: { idle_s: 1700 } },
      ifMatch: etag ?? `"${String(data.version)}"`,
    });
    await press(scope, 'actions.save');
    expect(await within(scope).findByRole('alert')).toHaveTextContent(say('shell.conflict'));
    expect(idle()).toHaveValue('1500');
    await press(scope, 'kit.loadLatest');
    await waitFor(() => expect(idle()).toHaveValue('1700'));
    expect(within(scope).queryByRole('alert')).toBeNull();
    put(idle(), '1600');
    await press(scope, 'actions.save');
    await within(scope).findByText(say('kit.saved'));
  });

  it('settings::a_lockout_warning_is_not_shown_as_a_conflict', async () => {
    const refused = (code: string) => () =>
      json({ error: { code, message: code, details: { client_ip: '203.0.113.9', allowlist: [] } } }, 409);
    const { scope } = await openSettings('admin-panel.session_limits');
    const live = runtime.fetch;
    watchWrites(AUTH, refused('lockout_warning'));
    await press(scope, 'actions.save');
    expect(await within(scope).findByRole('alert')).toHaveAttribute('data-lockout', 'true');
    expect(within(scope).queryByRole('button', { name: say('kit.loadLatest') })).toBeNull();
    // Any other 409 is no conflict of versions either.
    runtime.fetch = live;
    watchWrites(AUTH, refused('in_use'));
    await press(scope, 'actions.save');
    await waitFor(() => expect(within(scope).getByRole('alert')).not.toHaveAttribute('data-lockout'));
    expect(within(scope).queryByRole('button', { name: say('kit.loadLatest') })).toBeNull();
  });

  it('settings::the_sections_of_the_admin_panel_are_listed_once', async () => {
    await openSettings('admin-panel.session_limits');
    const column = screen.getByRole('navigation', { name: say('shell.navGroup.settings') });
    const directory = screen.getByRole('navigation', { name: say('kit.sections') });
    // Under the page they are of, not in the page.
    expect(within(column).getByRole('link', { current: 'page' }).closest('li')).toContainElement(directory);
    const named = within(directory).getAllByRole('link').map((link) => link.textContent);
    expect(named).toEqual(adminPanelGroups.flatMap(({ keys }) => keys.map((key) => say(`pages.admin-panel.${key}`))));
    expect(named).toHaveLength(16);
    expect([...directory.querySelectorAll('p')].map((title) => title.textContent)).toEqual(
      adminPanelGroups.map(({ title }) => say(title)),
    );
    // They leave with the page.
    await userEvent.click(within(column).getByRole('link', { name: say('nav.ui-theme') }));
    await screen.findByRole('heading', { level: 1, name: say('nav.ui-theme') });
    expect(screen.queryByRole('navigation', { name: say('kit.sections') })).toBeNull();
  });

  it('settings::a_section_with_unsaved_changes_is_marked_in_the_directory', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const item = () => {
      const column = screen.getByRole('navigation', { name: say('shell.navGroup.settings') });
      const directory = within(column).getByRole('navigation', { name: say('kit.sections') });
      const title = say('pages.admin-panel.session_limits');
      return within(directory).getByRole('link', { name: title }).closest('li') as HTMLElement;
    };
    expect(within(item()).queryByText(say('kit.unsaved'))).toBeNull();
    put(input(scope, 'auth.session.idle_s'), '1234');
    await within(item()).findByText(say('kit.unsaved'));
    // The mark stays while another section is open.
    await sectionOf('admin-panel', 'login_throttle_and_password_policy');
    expect(within(item()).getByText(say('kit.unsaved'))).toBeInTheDocument();
    await sectionOf('admin-panel', 'session_limits');
    await press(scope, 'actions.discard');
    await waitFor(() => expect(within(item()).queryByText(say('kit.unsaved'))).toBeNull());
  });

  it('settings::the_save_bar_counts_what_changed', async () => {
    const { scope } = await openSettings('admin-panel.session_limits');
    const idle = input(scope, 'auth.session.idle_s').value;
    const absolute = input(scope, 'auth.session.absolute_s').value;
    expect(within(scope).queryByText(/unsaved change/i)).toBeNull();
    put(input(scope, 'auth.session.idle_s'), '1234');
    put(input(scope, 'auth.session.absolute_s'), '4321');
    expect(within(scope).getByText('2 unsaved changes')).toBeInTheDocument();
    put(input(scope, 'auth.session.absolute_s'), absolute);
    expect(within(scope).getByText('1 unsaved change')).toBeInTheDocument();
    // What cannot be read as a value is a change too.
    put(input(scope, 'auth.session.absolute_s'), 'soon');
    expect(within(scope).getByText('2 unsaved changes')).toBeInTheDocument();
    put(input(scope, 'auth.session.absolute_s'), absolute);
    // A document is not counted in fields.
    await press(scope, 'kit.json');
    expect(within(scope).getByText('Unsaved changes')).toBeInTheDocument();
    // Nor is what it changed that no field shows.
    put(box(scope), JSON.stringify({ ...(shown(scope) as object), later: 1 }));
    await press(scope, 'kit.form');
    put(input(scope, 'auth.session.idle_s'), idle);
    expect(within(scope).getByText('Unsaved changes')).toBeInTheDocument();
    await press(scope, 'actions.discard');
    expect(within(scope).queryByText(/unsaved change/i)).toBeNull();
  });

  it('settings::a_changed_setting_says_what_it_was', async () => {
    const { scope } = await openSettings('admin-panel.body_mode_retention_redaction');
    const changed = (field: string) => (input(scope, field).closest('.setting-row') as HTMLElement).textContent;
    const mode = input(scope, 'request_logging.body_mode');
    const before = mode.value;
    const other = before === 'all' ? 'none' : 'all';
    expect(scope).not.toHaveTextContent('Changed from');
    await userEvent.selectOptions(mode, other);
    expect(changed('request_logging.body_mode')).toContain(`Changed from ${before}`);
    expect(mode).toHaveAccessibleDescription(expect.stringContaining(`Changed from ${before}`));
    const ip = input(scope, 'request_logging.store_client_ip');
    const was = ip.checked ? 'on' : 'off';
    await userEvent.click(ip);
    expect(changed('request_logging.store_client_ip')).toContain(`Changed from ${was}`);
    const patterns = input(scope, 'request_logging.redaction.extra_patterns');
    const held = patterns.value;
    put(patterns, `${held}\nnew-pattern`);
    expect(changed('request_logging.redaction.extra_patterns')).toContain(
      held === '' ? 'Changed from nothing' : `Changed from ${held.split('\n').join(', ')}`,
    );
    await userEvent.selectOptions(mode, before);
    expect(changed('request_logging.body_mode')).not.toContain('Changed from');
    expect(within(scope).getByText('2 unsaved changes')).toBeInTheDocument();
  });

  it('settings::two_policies_have_a_save_bar_each', async () => {
    const { gateway, scope } = await openSettings('admin-panel.org_and_team_overrides_only_tighten');
    for (const name of ['org_id', 'team_id'] as const) {
      const field = within(scope).getByLabelText(say(`fields.${name}`));
      put(field, gateway.org_admin[name]);
      fireEvent.submit(field.closest('form') as HTMLFormElement);
    }
    await waitFor(() => expect(within(scope).getAllByRole('form', { name: say('actions.save') })).toHaveLength(2));
    await settled(scope);
    const [first, second] = within(scope).getAllByRole('form', { name: say('actions.save') }) as [HTMLElement, HTMLElement];
    for (const form of [first, second]) {
      const bar = form.lastElementChild as HTMLElement;
      expect(within(bar).getAllByRole('button').map((button) => button.textContent)).toEqual(['Save changes', 'Discard']);
    }
    await userEvent.click(within(first).getByRole('checkbox', { name: say('kit.setPolicy') }));
    expect(within(first).getByText('1 unsaved change')).toBeInTheDocument();
    expect(within(second).queryByText(/unsaved change/i)).toBeNull();
  });

  it('settings::the_declared_fields_match_every_document_of_the_gateway', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const params = { org_id: gateway.org_admin.org_id, team_id: gateway.org_admin.team_id, id: await newGroup() };
    const panels = settingPanels();
    expect(new Set(panels.map(({ panel }) => panel.path)).size).toBe(15);

    for (const { section, panel } of panels) {
      const path = fillPath(panel.path, params);
      const read = () =>
        request<Record<string, unknown>>('GET', path).catch((error: unknown) => {
          if (error instanceof ApiError && error.status === 404) return undefined;
          throw error;
        });
      const first = await read();
      if (panel.initial === undefined) expect(first, `${section}: read before it is written`).toBeDefined();
      else {
        const ifMatch = first === undefined ? undefined : documentOf(panel, first).ifMatch;
        await request(panel.method ?? 'PUT', path, {
          body: panel.initial,
          ...(ifMatch === undefined ? {} : { ifMatch }),
        });
      }
      const reply = await read();
      if (reply === undefined) throw new Error(`${section}: nothing to read after the write`);
      const { doc } = documentOf(panel, reply);
      // The gateway may add keys of its own to the defaults, and changes none of them.
      if (panel.initial !== undefined) expect(doc, section).toMatchObject(panel.initial as object);
      expect(undeclared(doc, panel.covered), `${section}: keys no field covers`).toEqual([]);

      // Every group that starts complete, switched on: its keys are covered too.
      const complete = (group: SettingField): boolean => (group.fields ?? []).every((inner) => inner.required !== true);
      const switchedOn = (fields: readonly SettingField[], into: unknown): unknown =>
        fields
          .filter((held) => held.type === 'group' && complete(held))
          .reduce((next, group) => writeAt(next, group.path, switchedOn(group.fields ?? [], group.initial)), into);
      const full = switchedOn(panel.fields, doc);
      if (full !== doc) {
        const { ifMatch } = documentOf(panel, reply);
        await request(panel.method ?? 'PUT', path, { body: full, ...(ifMatch === undefined ? {} : { ifMatch }) });
        const grown = await read();
        if (grown === undefined) throw new Error(`${section}: nothing to read after the groups are on`);
        expect(undeclared(documentOf(panel, grown).doc, panel.covered), `${section}: keys of its groups`).toEqual([]);
      }

      const required = (fields: readonly SettingField[]) =>
        flatten(fields.map((field) => (field.optional === true ? { ...field, fields: [] } : field)))
          .filter(({ field }) => field.optional !== true)
          .map(({ path: at }) => at);
      const missing = required(panel.fields).filter((at) => readAt(doc, at) === undefined);
      expect(missing, `${section}: declared and not in the document`).toEqual([]);
    }
  });
});
