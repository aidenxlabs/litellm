import { cleanup, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { ApiError } from '../api/errors';
import { request, runtime } from '../api/request';
import { clearBrowserCookies } from '../test/gateway';
import { strictI18n } from '../test/harness';
import { definePageCases, entryOf, openAs, openRow, rowAction, say, sectionOf, watchWrites } from '../test/pages';
import { specs } from './registry';
import { panelsOf } from './kit/types';
import type { FormPanel, ListPanel, RowForm, Submit } from './kit/types';
import { pathParams } from './kit/write';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

const PAGES = [
  'api-keys',
  'access-groups',
  'budgets',
  'organizations',
  'projects',
  'tag-management',
  'teams',
  'users',
] as const;

async function createKey(teamId: string, name: string): Promise<string> {
  const reply = await request<{ key_id: string }>('POST', '/admin/v1/keys', {
    body: { team_id: teamId, name, scopes: ['inference'] },
    idempotencyKey: crypto.randomUUID(),
  });
  return reply.data.key_id;
}

describe('tenancy', () => {
  for (const id of PAGES) describe(id, () => definePageCases(id));

  it('pages_tenancy::keys_page_shows_the_secret_once_and_never_after_reload', async () => {
    // A key's owner must be a member of its team: the key is created by an organization administrator
    // who is one, not by the platform administrator, who holds no membership.
    const { gateway } = await openAs('org_admin', 'api-keys');
    const section = await sectionOf('api-keys', 'create_incl_service_account_and_agent_key');
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say('fields.name')), 'console-secret-once');
    await user.type(within(section).getByLabelText(say('fields.team_id')), gateway.org_admin.team_id);
    await user.type(within(section).getByLabelText(say('fields.scopes')), 'inference');
    await user.click(within(section).getByRole('button', { name: say('actions.create') }));
    const notice = await within(section).findByRole('status', { name: say('kit.secretTitle') });
    const secret = within(notice).getByText(/\S+/, { selector: 'code' }).textContent ?? '';
    expect(secret.length).toBeGreaterThan(8);
    await user.click(within(notice).getByRole('button', { name: say('kit.secretDone') }));
    expect(document.body.textContent).not.toContain(secret);
    // After a reload of the page the secret is nowhere, in the list or in a key read by id.
    cleanup();
    await openAs('org_admin', 'api-keys');
    await sectionOf('api-keys', 'list_filter_search');
    await waitFor(() => expect(screen.queryAllByText('console-secret-once').length).toBeGreaterThan(0));
    expect(document.body.textContent).not.toContain(secret);
    const listed = await request<{ items: { id: string; name: string | null }[] }>('GET', '/admin/v1/keys?q=console-secret-once');
    const key = listed.data.items.find((item) => item.name === 'console-secret-once');
    const read = await request<Record<string, unknown>>('GET', `/admin/v1/keys/${key?.id ?? ''}`);
    expect(JSON.stringify(read.data)).not.toContain(secret);
  });

  it('pages_tenancy::rotate_shows_the_new_secret_once', async () => {
    const { gateway } = await openAs('org_admin', 'api-keys');
    const keyId = await createKey(gateway.org_admin.team_id, 'console-rotate');
    cleanup();
    await openAs('org_admin', 'api-keys');
    const section = await sectionOf('api-keys', 'rotate_claim_block_unblock_revoke');
    const user = userEvent.setup();
    await user.click(await rowAction(section, 'rotate', keyId));
    await user.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    const notice = await within(section).findByRole('status', { name: say('kit.secretTitle') });
    const secret = within(notice).getByText(/\S+/, { selector: 'code' }).textContent ?? '';
    expect(secret.length).toBeGreaterThan(8);
    await user.click(within(notice).getByRole('button', { name: say('kit.secretDone') }));
    expect(document.body.textContent).not.toContain(secret);
  });

  it('pages_tenancy::org_admin_does_not_see_other_orgs_in_any_selector', async () => {
    const { gateway } = await openAs('org_admin', 'teams');
    const section = await sectionOf('teams', 'crud');
    await waitFor(() => expect(within(section).queryAllByRole('table').length).toBeGreaterThan(0));
    const table = within(section).getByRole('table');
    const columns = within(table).getAllByRole('columnheader').map((header) => header.textContent);
    const at = columns.indexOf('org_id');
    expect(at).toBeGreaterThanOrEqual(0);
    const cells = within(table)
      .getAllByRole('row')
      .slice(1)
      .map((row) => within(row).getAllByRole('cell')[at]?.textContent);
    for (const cell of cells) {
      if (cell !== say('table.empty')) expect(cell).toBe(gateway.org_admin.org_id);
    }
  });

  /** An organization with one team, made by the platform administrator; returns both ids. */
  async function foreignOrganization(): Promise<{ org: string; team: string }> {
    await openAs('admin', 'organizations');
    const org = await request<{ id: string }>('POST', '/admin/v1/organizations', {
      body: { name: `foreign-${crypto.randomUUID()}` },
    });
    const team = await request<{ id: string }>('POST', '/admin/v1/teams', {
      body: { org_id: org.data.id, name: 'foreign-team' },
    });
    cleanup();
    return { org: org.data.id, team: team.data.id };
  }

  async function loadFor(section: HTMLElement, field: string, value: string): Promise<void> {
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say(`fields.${field}`)), value);
    await user.click(within(section).getByRole('button', { name: say('actions.load') }));
  }

  it('pages_tenancy::teams_under_org_lists_the_typed_organizations_teams_and_nothing_of_a_foreign_one', async () => {
    const foreign = await foreignOrganization();
    const { gateway } = await openAs('org_admin', 'organizations');
    const section = await sectionOf('organizations', 'teams_under_org');
    await loadFor(section, 'org_id', gateway.org_admin.org_id);
    const table = await within(section).findByRole('table');
    expect(within(table).getAllByText(gateway.org_admin.org_id).length).toBeGreaterThan(0);
    expect(within(table).queryByText(foreign.org)).toBeNull();
    cleanup();
    await openAs('org_admin', 'organizations');
    const again = await sectionOf('organizations', 'teams_under_org');
    await loadFor(again, 'org_id', foreign.org);
    await within(again).findByText(say('table.empty'));
    expect(within(again).queryByText('foreign-team')).toBeNull();
  });

  it('pages_tenancy::team_keys_lists_the_typed_teams_keys_and_nothing_of_a_foreign_team', async () => {
    const foreign = await foreignOrganization();
    const { gateway } = await openAs('org_admin', 'teams');
    await createKey(gateway.org_admin.team_id, 'console-team-key');
    cleanup();
    await openAs('org_admin', 'teams');
    const section = await sectionOf('teams', 'team_keys');
    await loadFor(section, 'team_id', gateway.org_admin.team_id);
    await within(section).findByText('console-team-key');
    cleanup();
    await openAs('org_admin', 'teams');
    const again = await sectionOf('teams', 'team_keys');
    await loadFor(again, 'team_id', foreign.team);
    await within(again).findByText(say('table.empty'));
    expect(within(again).queryByText('console-team-key')).toBeNull();
  });

  it('pages_tenancy::group_budget_is_a_read_only_report_of_the_scopes_access_group_balances', async () => {
    const { gateway } = await openAs('org_admin', 'access-groups');
    const section = await sectionOf('access-groups', 'group_budget');
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say('fields.scope_type')), 'team');
    await user.type(within(section).getByLabelText(say('fields.scope_id')), gateway.org_admin.team_id);
    await user.click(within(section).getByRole('button', { name: say('actions.load') }));
    await waitFor(() => expect(within(section).queryAllByText(say('shell.loading'))).toEqual([]));
    expect(within(section).queryByRole('form', { name: say('actions.create') })).toBeNull();
    const reply = await request<{ items: { resource_kind: string }[] }>(
      'GET',
      `/admin/v1/budget-balances?scope_type=team&scope_id=${gateway.org_admin.team_id}&resource_kind=access_group`,
    );
    for (const row of reply.data.items) expect(row.resource_kind).toBe('access_group');
  });

  it('pages_tenancy::template_referrers_report_reads_the_templates_referrer_route', async () => {
    await openAs('admin', 'budgets');
    const made = await request<{ id: string }>('POST', '/admin/v1/limit-policy-templates', {
      body: { name: `console-referrers-${crypto.randomUUID()}`, policy: {} },
    });
    cleanup();
    await openAs('admin', 'budgets');
    const section = await sectionOf('budgets', 'referrers_update_together');
    await loadFor(section, 'id', made.data.id);
    // Nothing refers to the new template: the three kinds the route names are empty lists.
    await waitFor(() => expect(within(section).queryAllByText(say('shell.loading'))).toEqual([]));
    const reply = await request<{ teams: unknown[]; keys: unknown[]; end_users: unknown[]; truncated: boolean }>(
      'GET',
      `/admin/v1/limit-policy-templates/${made.data.id}/referrers`,
    );
    expect(reply.data).toEqual({ teams: [], keys: [], end_users: [], truncated: false });
  });

  it('pages_tenancy::stale_version_conflict_prompts_reload_on_every_edit_form', async () => {
    // Every edit form of this batch: a write under If-Match (read from the resource's ETag or from
    // the version the reader saw in a list), whose server answer is 409.
    const edits = Object.entries(specs)
      .filter(([page]) => (PAGES as readonly string[]).includes(page))
      .flatMap(([page, spec]) =>
        Object.entries(spec).flatMap(([fn, entry]) =>
          panelsOf(entry).flatMap((panel): { page: string; fn: string; form: FormPanel | RowForm; list?: ListPanel }[] => {
            if (panel.kind === 'form') {
              const { etagFrom, ifMatchFrom } = panel.submit;
              return etagFrom === undefined && ifMatchFrom === undefined ? [] : [{ page, fn, form: panel }];
            }
            if (panel.kind !== 'list') return [];
            return (panel.rowForms ?? [])
              .filter(({ version }) => version !== undefined)
              .map((form) => ({ page, fn, form, list: panel }));
          }),
        ),
      );
    expect(edits.filter(({ list }) => list === undefined).length).toBeGreaterThan(0);
    expect(edits.filter(({ list }) => list !== undefined).length).toBeGreaterThan(0);
    const json = (body: unknown, status = 200) =>
      new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', etag: '"1"' } });
    const like = (path: string) => new RegExp(`^${path.replace(/\{\w+\}/g, '[^/]+')}$`);
    for (const { page, fn, form: edit, list } of edits) {
      // A form a license widens is only there when the license holds its feature.
      await openAs('admin', page, Object.fromEntries(entryOf(page).gated.map((feature) => [feature, true])), () => {
        const live = runtime.fetch;
        const submit: Submit = edit.submit;
        const one = list === undefined ? submit.etagFrom : list.detail?.path;
        const row = { [list?.idField ?? 'id']: 'stale-row', version: 1 };
        runtime.fetch = async (input, init) => {
          const path = new URL(String(input)).pathname;
          const read = (init?.method ?? 'GET') === 'GET';
          if (init?.method === 'PATCH' || init?.method === 'PUT') {
            return json({ error: { code: 'version_conflict', message: 'stale', details: null } }, 409);
          }
          if (read && list !== undefined && like(list.path).test(path)) return json({ items: [row], next_cursor: null });
          if (read && one !== undefined && like(one).test(path)) return json(list === undefined ? {} : row);
          return live(input, init);
        };
        return Promise.resolve();
      });
      const user = userEvent.setup();
      const section = await sectionOf(page, fn);
      if (list !== undefined) {
        for (const name of pathParams(list.path)) await loadFor(section, name, 'x');
      }
      const scope = list === undefined ? section : await openRow(section, 'stale-row');
      const form = await within(scope).findByRole('form', { name: say(`actions.${edit.action}`) });
      const fields = edit.submit.fields ?? [];
      const required = fields.filter((field) => field.required === true);
      // A row's form sends what was changed, so one without a required field is given a change.
      const typedIn = list === undefined || required.length > 0 ? required : fields.slice(0, 1);
      for (const field of typedIn) {
        const value = field.type === 'json' || field.type === 'secret_json' ? '{{}' : field.type === 'number' ? '1' : 'x';
        await user.type(within(form).getByLabelText(say(`fields.${field.label ?? field.name}`)), value);
      }
      await user.click(within(form).getByRole('button', { name: say(`actions.${edit.action}`) }));
      await within(form).findByText(say('shell.conflict'));
      cleanup();
    }
  });

  interface Team {
    id: string;
    name: string;
    allowed_tags: string[];
  }

  const readTeam = async (id: string) => request<Team>('GET', `/admin/v1/teams/${id}`);

  /** A write to a team by someone else than the page. */
  async function patchTeam(id: string, body: Partial<Team>): Promise<void> {
    const { etag } = await readTeam(id);
    await request('PATCH', `/admin/v1/teams/${id}`, { body, ...(etag === undefined ? {} : { ifMatch: etag }) });
  }

  /** The edit form in the details of a new team that has `tags`. */
  async function editTeam(tags: readonly string[] = []) {
    const { gateway } = await openAs('admin', 'teams');
    const org = gateway.org_admin.org_id;
    for (const name of tags) {
      await request('POST', '/admin/v1/tags', { body: { org_id: org, name } }).catch((error: unknown) => {
        // A tag an earlier case made is there already.
        if (!(error instanceof ApiError && error.status === 409)) throw error;
      });
    }
    const name = `edited-${crypto.randomUUID()}`;
    const { id } = (await request<{ id: string }>('POST', '/admin/v1/teams', { body: { org_id: org, name } })).data;
    if (tags.length > 0) await patchTeam(id, { allowed_tags: [...tags] });
    cleanup();
    await openAs('admin', 'teams');
    const section = await sectionOf('teams', 'crud');
    const panel = await openRow(section, id);
    const form = await within(panel).findByRole('form', { name: say('actions.save') });
    const field = (key: string) => within(form).getByLabelText(say(`fields.${key}`));
    const save = () => userEvent.click(within(form).getByRole('button', { name: say('actions.save') }));
    return { id, name, section, form, field, save };
  }

  async function retype(input: HTMLElement, value: string): Promise<void> {
    await userEvent.clear(input);
    if (value !== '') await userEvent.type(input, value);
  }

  it('row_forms::a_patch_sends_only_what_was_changed', async () => {
    const { id, name, section, form, field, save } = await editTeam(['rf-one']);
    expect(field('name')).toHaveValue(name);
    expect(field('allowed_tags')).toHaveValue('rf-one');
    const held = (await readTeam(id)).etag;
    const sent = watchWrites();
    await retype(field('name'), `${name}-2`);
    await save();
    await within(form).findByText(say('kit.saved'));
    expect(sent).toEqual([{ path: `/admin/v1/teams/${id}`, body: { name: `${name}-2` }, ifMatch: held }]);
    // The list shows it, and the next save goes out at the version this one made.
    await within(section).findByText(`${name}-2`, { selector: 'td' });
    await waitFor(() => expect(within(section).getByText('version', { selector: 'dt' }).nextSibling).toHaveTextContent('3'));
    await retype(field('name'), `${name}-3`);
    await save();
    await within(section).findByText(`${name}-3`, { selector: 'td' });
    expect(sent[1]).toEqual({ path: `/admin/v1/teams/${id}`, body: { name: `${name}-3` }, ifMatch: '"3"' });
  });

  it('row_forms::a_cleared_list_is_sent_empty_and_another_cleared_field_is_kept_with_a_note', async () => {
    const { id, name, form, field, save } = await editTeam(['rf-one']);
    const sent = watchWrites();
    await retype(field('allowed_tags'), '');
    await retype(field('name'), '');
    await save();
    await within(form).findByText(say('kit.notCleared'));
    expect(sent.map((write) => write.body)).toEqual([{ allowed_tags: [] }]);
    await waitFor(() => expect(field('name')).toHaveValue(name));
    expect(field('name')).toHaveAccessibleDescription(say('kit.notCleared'));
    expect((await readTeam(id)).data).toMatchObject({ name, allowed_tags: [] });
  });

  it('row_forms::an_entry_with_a_comma_is_left_whole', async () => {
    const { id, name, form, field, save } = await editTeam(['rf,comma', 'rf-one']);
    const sent = watchWrites();
    expect(field('allowed_tags')).toHaveValue('rf,comma\nrf-one');
    await retype(field('name'), `${name}-2`);
    await save();
    await within(form).findByText(say('kit.saved'));
    expect(sent[0]?.body).toEqual({ name: `${name}-2` });
    await retype(field('allowed_tags'), 'rf,comma');
    await save();
    await waitFor(async () => expect((await readTeam(id)).data.allowed_tags).toEqual(['rf,comma']));
  });

  it('row_forms::an_edit_opened_before_another_writer_conflicts_and_keeps_the_input', async () => {
    const { id, name, form, field, save } = await editTeam();
    await patchTeam(id, { name: `${name}-theirs` });
    await retype(field('name'), `${name}-mine`);
    await save();
    await within(form).findByText(say('shell.conflict'));
    expect(field('name')).toHaveValue(`${name}-mine`);
    expect((await readTeam(id)).data.name).toBe(`${name}-theirs`);
    await userEvent.click(within(form).getByRole('button', { name: say('kit.loadLatest') }));
    await waitFor(() => expect(field('name')).toHaveValue(`${name}-theirs`));
    expect(within(form).queryByText(say('shell.conflict'))).toBeNull();
    await retype(field('name'), `${name}-mine`);
    await save();
    await waitFor(async () => expect((await readTeam(id)).data.name).toBe(`${name}-mine`));
  });

  it('row_forms::a_field_the_gateway_does_not_return_is_sent_only_when_replaced', async () => {
    const { gateway } = await openAs('org_admin', 'api-keys');
    const id = await createKey(gateway.org_admin.team_id, 'console-unread');
    cleanup();
    await openAs('org_admin', 'api-keys');
    const section = await sectionOf('api-keys', 'edit_models_tags_limits_object_permissions');
    const panel = await openRow(section, id);
    const form = await within(panel).findByRole('form', { name: say('actions.save') });
    const policies = within(form).getByRole('group', { name: say('fields.policies') });
    expect(within(policies).getByText(say('kit.notReturned'))).toBeInTheDocument();
    expect(within(policies).getByRole('radio', { name: say('kit.keepCurrent') })).toBeChecked();
    expect(within(policies).queryByRole('textbox')).toBeNull();
    const sent = watchWrites();
    const save = () => userEvent.click(within(form).getByRole('button', { name: say('actions.save') }));
    await retype(within(form).getByLabelText(say('fields.name')), 'console-unread-2');
    await save();
    await within(section).findByText('console-unread-2', { selector: 'td' });
    expect(sent.map((write) => write.body)).toEqual([{ name: 'console-unread-2' }]);
    await userEvent.click(within(policies).getByRole('radio', { name: say('kit.replace') }));
    expect(within(policies).getByRole('textbox')).toHaveValue('');
    await save();
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1]?.body).toEqual({ policies: [] });
    // Written once: the next save leaves it alone again.
    await waitFor(() => expect(within(policies).getByRole('radio', { name: say('kit.keepCurrent') })).toBeChecked());
  });

  it('row_forms::nothing_changed_sends_nothing', async () => {
    const { form, save } = await editTeam(['rf-one']);
    const sent = watchWrites();
    await save();
    await within(form).findByText(say('kit.nothingToSave'));
    expect(sent).toEqual([]);
  });
});
