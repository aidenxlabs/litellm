import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useNavigate } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ApiError } from '../api/errors';
import { dataPlaneRequest, request, runtime } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import type { Seed } from '../test/gateway';
import { openAllPages, renderApp, signIn, strictI18n } from '../test/harness';
import {
  SOME_ID,
  changeUsage,
  chooseFor,
  closePanel,
  createKey,
  definePageCases,
  entryOf,
  headings,
  holds,
  openAs,
  openCreate,
  openFilter,
  openRow,
  openTab,
  rowAction,
  say,
  searchList,
  sectionOf,
  setFilter,
  settled,
  stubRows,
  watchWrites,
  words,
} from '../test/pages';
import type { Who } from '../test/pages';
import { specs } from './registry';
import { fieldText, objectKindOf } from './kit/ObjectPicker';
import { panelsOf } from './kit/types';
import type { FormPanel, ListPanel, RowForm, Submit } from './kit/types';
import { pathParams } from './kit/write';
import { KEY_PLACEHOLDER } from './widgets/ClientConfig';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
  window.localStorage.clear();
});

/** The page where a key is made, as `who` sees it, with a Back button of the browser beside it. */
async function newKey(who: Who, prepare?: (gateway: Seed) => Promise<unknown>, query = '?new=1') {
  const gateway = connectGateway();
  await signIn(gateway[who as 'admin']);
  await prepare?.(gateway);
  renderApp(`/api-keys${query}`, <Back />);
  const form = await screen.findByRole('form', { name: say('create_key.title') });
  return { gateway, form };
}

/** The Back button of the browser. */
function Back() {
  const navigate = useNavigate();
  return (
    <button type="button" onClick={() => void navigate(-1)}>
      back
    </button>
  );
}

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

describe('tenancy', () => {
  for (const id of PAGES) describe(id, () => definePageCases(id));

  it('pages_tenancy::keys_page_shows_the_secret_once_and_never_after_reload', async () => {
    // A key's owner must be a member of its team: the key is created by an organization administrator
    // who is one, not by the platform administrator, who holds no membership.
    const { form, gateway } = await newKey('org_admin');
    const user = userEvent.setup();
    await user.type(within(form).getByLabelText(say('fields.name')), 'console-secret-once');
    await user.type(within(form).getByLabelText(say('fields.team_id')), gateway.org_admin.team_id);
    await user.click(within(form).getByRole('button', { name: say('actions.create') }));
    const notice = await screen.findByRole('status', { name: say('kit.secretTitle') });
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

  it('api-keys::row_actions_follow_the_state_of_the_key', async () => {
    // What the gateway takes in each state; blocking a rotating key would revoke it.
    const ACTIONS = {
      active: ['rotate', 'block', 'revoke'],
      rotating: ['revoke'],
      pending_claim: ['claim', 'revoke'],
      blocked: ['unblock', 'revoke'],
      expired: [],
      revoked: [],
    };
    const states = Object.entries(ACTIONS);
    for (const [page, fn, who, keys] of [
      ['api-keys', 'rotate_claim_block_unblock_revoke', 'admin', ['rotate', 'claim', 'block', 'unblock', 'revoke']],
      ['chat-api-keys', 'revoke', 'member', ['revoke']],
    ] as const) {
      const { me } = await openAs(who, page, async () =>
        stubRows(
          '/admin/v1/keys',
          states.map(([state]) => ({ id: `key-${state}`, name: state, state, team_id: 'team', prefix: 'p', expires_at: null })),
        ),
      );
      for (const needed of ['keys:write', 'keys:rotate', 'keys:claim']) expect(holds(me)(needed)).toBe(true);
      const section = await sectionOf(page, fn);
      await within(section).findByRole('button', { name: `${say('actions.details')} active key-active` });
      for (const [state, taken] of states) {
        const id = `key-${state}`;
        const wanted = taken.filter((key) => keys.some((one) => one === key)).map((key) => `${say(`actions.${key}`)} ${state} ${id}`);
        const menu = within(section).queryByRole('button', { name: `${say('kit.actions')} ${state} ${id}` });
        expect(menu !== null, `${page}: ${state}`).toBe(wanted.length > 0);
        if (menu !== null) {
          await userEvent.click(menu);
          const listed = within(section).getAllByRole('menuitem').map((item) => item.getAttribute('aria-label'));
          expect(listed, `${page}: ${state}`).toEqual(wanted);
          await userEvent.keyboard('{Escape}');
        }
        const panel = await openRow(section, id);
        await settled(panel);
        // The state stands beside the title, and the actions have a heading of their own.
        const title = within(panel).getByRole('heading', { level: 2 });
        expect(within(title.parentElement as HTMLElement).getByText(words(state))).toHaveClass('status');
        expect(within(panel).queryByRole('heading', { level: 3, name: say('kit.actions') }) !== null).toBe(wanted.length > 0);
        const beside = within(panel).queryAllByRole('button', { name: (name) => name.endsWith(` ${id}`) });
        expect(beside.map((button) => button.getAttribute('aria-label')), `${page}: ${state}`).toEqual(wanted);
        await closePanel(panel);
      }
      cleanup();
      clearBrowserCookies();
    }
  });

  it('api-keys::the_team_column_names_the_team_or_shows_its_id', async () => {
    for (const reads of [true, false]) {
      let asked = 0;
      let team = { id: '', name: '' };
      await openAs('org_admin', 'api-keys', async (gateway) => {
        team = (await request<typeof team>('GET', `/admin/v1/teams/${gateway.org_admin.team_id}`)).data;
        // One key of a team on the first page of teams, one of a team that is not.
        stubRows(
          '/admin/v1/keys',
          [team.id, 'team-of-a-later-page'].map((team_id, at) => ({ id: `key-${at}`, name: `key-${at}`, state: 'active', team_id })),
        );
        const live = runtime.fetch;
        runtime.fetch = async (input, init) => {
          const { pathname } = new URL(String(input));
          if (pathname === '/admin/v1/teams') asked += 1;
          const reply = await live(input, init);
          if (pathname !== '/admin/v1/me' || reads) return reply;
          const me = (await reply.json()) as { permissions: string[] };
          const permissions = me.permissions.filter((permission) => permission !== 'teams:read');
          return new Response(JSON.stringify({ ...me, permissions }), {
            status: 200,
            headers: { 'content-type': 'application/json' },
          });
        };
      });
      expect(team.name).not.toBe('');
      const section = await sectionOf('api-keys', 'list_filter_search');
      await within(section).findByRole('button', { name: `${say('actions.details')} key-0 key-0` });
      const table = within(section).getByRole('table');
      const at = within(table).getAllByRole('columnheader').map((header) => header.textContent).indexOf('Team');
      const teams = () => within(table).getAllByRole('row').slice(1).map((row) => within(row).getAllByRole('cell')[at]?.textContent);
      await waitFor(() => expect(teams()).toEqual([reads ? team.name : team.id, 'team-of-a-later-page']));
      expect(asked).toBe(reads ? 1 : 0);
      cleanup();
      clearBrowserCookies();
    }
  });

  it('api-keys::the_spend_tab_covers_this_key', async () => {
    let id = '';
    const asked: string[] = [];
    const sent: unknown[] = [];
    const { gateway } = await openAs('org_admin', 'api-keys', async (seeded) => {
      id = await createKey(seeded.org_admin.team_id, 'console-spend');
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        const { pathname, search } = new URL(String(input));
        if (pathname === '/admin/v1/budget-balances') asked.push(search);
        if (pathname !== '/admin/v1/budget-adjustments') return live(input, init);
        // The gateway adjusts a budget that is there; this key has none.
        sent.push(JSON.parse(String(init?.body)));
        return Promise.resolve(new Response('{}', { status: 201, headers: { 'content-type': 'application/json' } }));
      };
    });
    const panel = await openRow(await sectionOf('api-keys', 'period_spend'), id);
    await settled(panel);
    const name = within(panel).getByLabelText(say('fields.name'));
    await retype(name, 'typed-and-not-saved');
    expect(asked).toEqual([]);
    const tab = await openTab(panel, 'spend');
    await settled(tab);
    expect(asked).toEqual([`?scope_type=key&scope_id=${id}`]);
    expect(name).not.toBeVisible();

    // The adjustment starts at this key, and may be of something else.
    const field = (key: string) => within(tab).getByLabelText(say(`fields.${key}`));
    const of = (kind: string) => within(tab).getByRole('combobox', { name: say(`objects.${kind}`) });
    expect(field('scope_type')).toHaveValue('key');
    expect(of('key')).toHaveValue('console-spend');
    await userEvent.click(of('key'));
    await within(tab).findByRole('option', { name: new RegExp(id) });
    // The id of a key is of no team, and no key is offered as one.
    await userEvent.selectOptions(field('scope_type'), 'team');
    expect(of('team')).toHaveValue('');
    expect(of('team')).toHaveAttribute('placeholder', say('kit.chooseOne'));
    await userEvent.click(of('team'));
    expect(within(tab).queryByRole('option', { name: new RegExp(id) })).toBeNull();
    await retype(of('team'), gateway.org_admin.team_id);
    await userEvent.selectOptions(field('period'), 'total');
    await retype(field('amount'), '1.50');
    await retype(field('reason'), 'spend tab');
    await userEvent.click(within(tab).getByRole('button', { name: say('actions.adjust') }));
    await waitFor(() => expect(asked).toHaveLength(2));
    expect(sent).toEqual([
      { scope_type: 'team', scope_id: gateway.org_admin.team_id, period: 'total', amount: '1.50', reason: 'spend tab' },
    ]);
    expect(field('scope_type')).toHaveValue('key');
    await waitFor(() => expect(of('key')).toHaveValue('console-spend'));

    // The arrow keys move between the tabs, and what was typed in the other one is still there.
    within(panel).getByRole('tab', { name: say('tabs.spend') }).focus();
    await userEvent.keyboard('{ArrowLeft}');
    expect(within(panel).getByRole('tab', { name: say('tabs.access') })).toHaveFocus();
    expect(name).toBeVisible();
    expect(name).toHaveValue('typed-and-not-saved');
  });

  /** The name of the organization `id`, as the caller who is signed in reads it. */
  const organizationName = async (id: string) =>
    (await request<{ name: string }>('GET', `/admin/v1/organizations/${id}`)).data.name;

  it('pages_tenancy::org_admin_does_not_see_other_orgs_in_any_selector', async () => {
    const { gateway } = await openAs('org_admin', 'teams');
    const own = await organizationName(gateway.org_admin.org_id);
    const section = await sectionOf('teams', 'crud');
    await waitFor(() => expect(within(section).queryAllByRole('table').length).toBeGreaterThan(0));
    const table = within(section).getByRole('table');
    const columns = within(table).getAllByRole('columnheader').map((header) => header.textContent);
    const at = columns.indexOf('Organization');
    expect(at).toBeGreaterThanOrEqual(0);
    // An organization the caller may not read has no name here: it would stand there by its id.
    await waitFor(() => {
      const cells = within(table)
        .getAllByRole('row')
        .slice(1)
        .map((row) => within(row).getAllByRole('cell')[at]?.textContent);
      expect(cells.length).toBeGreaterThan(0);
      expect(cells.filter((cell) => cell !== own)).toEqual([]);
    });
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

  it('pages_tenancy::teams_under_org_lists_the_typed_organizations_teams_and_nothing_of_a_foreign_one', async () => {
    const foreign = await foreignOrganization();
    const { gateway } = await openAs('org_admin', 'organizations');
    const section = await sectionOf('organizations', 'teams_under_org');
    await chooseFor(section, { 'fields.org_id': gateway.org_admin.org_id });
    const table = await within(section).findByRole('table');
    const own = await organizationName(gateway.org_admin.org_id);
    expect((await within(table).findAllByText(own)).length).toBeGreaterThan(0);
    expect(within(table).queryByText(foreign.org)).toBeNull();
    cleanup();
    await openAs('org_admin', 'organizations');
    const again = await sectionOf('organizations', 'teams_under_org');
    await chooseFor(again, { 'fields.org_id': foreign.org });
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
    await chooseFor(section, { 'fields.team_id': gateway.org_admin.team_id });
    await within(section).findByText('console-team-key');
    cleanup();
    await openAs('org_admin', 'teams');
    const again = await sectionOf('teams', 'team_keys');
    await chooseFor(again, { 'fields.team_id': foreign.team });
    await within(again).findByText(say('table.empty'));
    expect(within(again).queryByText('console-team-key')).toBeNull();
  });

  /** The queries of the reads of `path` the console sends from now on. */
  function watchReads(path: string): URLSearchParams[] {
    const asked: URLSearchParams[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      const { pathname, searchParams } = new URL(String(input));
      if (pathname === path && (init?.method ?? 'GET') === 'GET') asked.push(searchParams);
      return live(input, init);
    };
    return asked;
  }

  /** The form of a new project, which asks for a team, and a new team; the reader is on the page. */
  async function newProject(): Promise<{ form: HTMLElement; field: HTMLElement; team: { id: string; name: string } }> {
    const team = { id: '', name: `chosen-${crypto.randomUUID()}` };
    await openAs('admin', 'projects', async (gateway) => {
      const body = { org_id: gateway.org_admin.org_id, name: team.name };
      team.id = (await request<{ id: string }>('POST', '/admin/v1/teams', { body })).data.id;
    });
    const form = await openCreate(await sectionOf('projects', 'crud'));
    return { form, field: within(form).getByRole('combobox', { name: say('fields.team_id') }), team };
  }

  it('pages_tenancy::a_team_is_chosen_by_its_name', async () => {
    const { form, field, team } = await newProject();
    const asked = watchReads('/admin/v1/teams');
    const start = team.name.slice(0, 16);
    await userEvent.type(field, start);
    // The list is read when it opens and once for what was typed, not for every key.
    await waitFor(() => expect(asked.map((query) => query.get('q'))).toEqual([null, start]));
    const listed = await within(form).findAllByRole('option');
    expect(listed.map((option) => option.textContent?.startsWith(start))).toEqual(listed.map(() => true));
    await userEvent.click(within(form).getByRole('option', { name: (text) => text.startsWith(team.name) }));
    expect(field).toHaveValue(team.name);
    expect(within(form).queryByRole('listbox')).toBeNull();
    await userEvent.type(within(form).getByLabelText(say('fields.name')), 'of-the-chosen-team');
    const sent = watchWrites();
    await userEvent.click(within(form).getByRole('button', { name: say('actions.create') }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toMatchObject({ path: '/admin/v1/projects', body: { team_id: team.id, name: 'of-the-chosen-team' } });
    // Nothing more was read for what was chosen.
    expect(asked).toHaveLength(2);
  });

  it('pages_tenancy::a_team_is_chosen_with_the_keyboard', async () => {
    const { form, field, team } = await newProject();
    const sent = watchWrites();
    await userEvent.type(field, team.name);
    const entry = await within(form).findByRole('option', { name: (text) => text.startsWith(team.name) });
    // Escape closes the list, not the panel the form is in.
    await userEvent.keyboard('{Escape}');
    expect(within(form).queryByRole('listbox')).toBeNull();
    expect(form).toBeInTheDocument();
    await userEvent.keyboard('{ArrowDown}{ArrowDown}');
    expect(within(form).getByRole('option', { name: entry.textContent ?? '' })).toHaveAttribute(
      'id',
      field.getAttribute('aria-activedescendant'),
    );
    // The key that ends what an input method composes is none for the list.
    for (const composing of [{ isComposing: true }, { keyCode: 229 }]) fireEvent.keyDown(field, { key: 'Enter', ...composing });
    expect(within(form).getByRole('listbox')).toBeVisible();
    await userEvent.keyboard('{Enter}');
    expect(field).toHaveValue(team.name);
    expect(sent).toEqual([]);
  });

  it('pages_tenancy::an_id_can_still_be_pasted', async () => {
    // A team of an organization the caller does not see is in no list it reads.
    const foreign = await foreignOrganization();
    await openAs('org_admin', 'teams');
    const section = await sectionOf('teams', 'team_keys');
    const field = within(section).getByRole('combobox', { name: say('fields.team_id') });
    const asked = watchReads('/admin/v1/keys');
    await userEvent.click(field);
    await userEvent.paste(` ${foreign.team}\n`);
    expect(field).toHaveValue(foreign.team);
    expect(within(section).queryByRole('listbox')).toBeNull();
    await waitFor(() => expect(asked.map((query) => query.get('team_id'))).toEqual([foreign.team]));
  });

  it('pages_tenancy::a_team_that_is_chosen_is_read_at_once_and_another_can_be_chosen', async () => {
    const teams = [0, 1].map((nth) => ({ id: '', name: `chosen-${String(nth)}-${crypto.randomUUID()}` }));
    await openAs('admin', 'teams', async (gateway) => {
      for (const team of teams) {
        const body = { org_id: gateway.org_admin.org_id, name: team.name };
        team.id = (await request<{ id: string }>('POST', '/admin/v1/teams', { body })).data.id;
      }
    });
    const section = await sectionOf('teams', 'team_keys');
    const asked = watchReads('/admin/v1/keys');
    const field = within(section).getByRole('combobox', { name: say('fields.team_id') });
    // Nothing is read before a team is chosen, and there is no button to press after it is.
    expect(within(section).queryByRole('table')).toBeNull();
    expect(within(section).queryByRole('button', { name: say('actions.load') })).toBeNull();
    for (const [nth, team] of teams.entries()) {
      await userEvent.clear(field);
      await userEvent.type(field, team.name);
      // What is typed is no team yet: the one before it stays until another is chosen.
      expect(asked).toHaveLength(nth);
      await userEvent.click(await within(section).findByRole('option', { name: (text) => text.startsWith(team.name) }));
      expect(field).toHaveValue(team.name);
      await waitFor(() => expect(asked.map((query) => query.get('team_id'))).toEqual(teams.slice(0, nth + 1).map(({ id }) => id)));
      await within(section).findByRole('table');
    }
    // A name nobody has is said to be none, and what is shown stays.
    await userEvent.clear(field);
    await userEvent.type(field, 'no-team-has-this-name{Enter}');
    expect(within(section).getByRole('alert')).toHaveTextContent(say('kit.invalidField').replace('{{field}}', say('fields.team_id')));
    expect(asked).toHaveLength(2);
    expect(within(section).getByRole('table')).toBeInTheDocument();
  });

  it('pages_tenancy::invitations_are_those_of_the_organization_that_is_chosen', async () => {
    const { gateway } = await openAs('admin', 'users');
    const section = await sectionOf('users', 'invite_and_resend');
    const asked = watchReads('/admin/v1/invitations');
    expect(within(section).queryByRole('alert')).toBeNull();
    await chooseFor(section, { 'fields.org_id': gateway.org_admin.org_id });
    await within(section).findByRole('table');
    expect(asked.map((query) => query.get('org_id'))).toEqual([gateway.org_admin.org_id]);
    // Nobody is written to: what the form sends is what matters.
    const live = runtime.fetch;
    runtime.fetch = (input, init) =>
      init?.method === 'POST' ? Promise.resolve(new Response('{}', { status: 201 })) : live(input, init);
    const sent = watchWrites();
    const invite = await openCreate(section);
    await userEvent.type(within(invite).getByLabelText(say('fields.email')), 'new@example.com');
    await userEvent.selectOptions(within(invite).getByLabelText(say('fields.role')), 'member');
    await userEvent.click(within(invite).getByRole('button', { name: say('actions.create') }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]?.body).toEqual({ email: 'new@example.com', role: 'member', org_id: gateway.org_admin.org_id });
  });

  it('pages_tenancy::who_is_added_as_a_member_can_be_no_user_yet', async () => {
    const email = `joins-${crypto.randomUUID()}@example.test`;
    const usersNow = async () =>
      (await request<{ items: { id: string; email: string }[] }>('GET', `/admin/v1/users?q=${email}`)).data.items;
    const add = async (who: 'admin' | 'org_admin', page: string, fn: string, of: Record<string, string>) => {
      await openAs(who, page);
      const members = await sectionOf(page, fn);
      await chooseFor(members, of);
      return within(await openCreate(members));
    };
    const join = async (form: Awaited<ReturnType<typeof add>>, role: string, path: string) => {
      await userEvent.type(form.getByLabelText(say('fields.user_id')), email);
      await userEvent.selectOptions(form.getByLabelText(say('fields.role')), role);
      await userEvent.click(form.getByRole('button', { name: say('actions.create') }));
      await waitFor(() => expect(form.getByLabelText(say('fields.user_id'))).toHaveValue(''));
      // The list has them by their email, although nobody had it when the page was opened, and with the role they
      // were given: an organization lists the members of its teams too, so the email alone is there before.
      const given = new RegExp(`${email} .*${say(`roles.${role}`)}`);
      expect(await screen.findByRole('row', { name: given })).toBeInTheDocument();
      const [user, ...others] = await usersNow();
      expect(others).toEqual([]);
      expect(user?.email).toBe(email);
      const { data } = await request<{ items: { user_id: string; role: string }[] }>('GET', `${path}/members?limit=200`);
      expect(data.items).toContainEqual(expect.objectContaining({ user_id: user?.id, role }));
      cleanup();
    };
    const { team_id, org_id } = connectGateway().org_admin;
    // To the team they come as a new user, to the organization as the user they are by then.
    const team = await add('admin', 'teams', 'members_incl_bulk', { 'fields.team_id': team_id });
    expect(await usersNow()).toEqual([]);
    await join(team, 'member', `/admin/v1/teams/${team_id}`);
    const org = await add('admin', 'organizations', 'members_add_remove_role', { 'fields.org_id': org_id });
    await join(org, 'org_admin', `/admin/v1/organizations/${org_id}`);
    // The administrator of an organization makes no users.
    const own = await add('org_admin', 'teams', 'members_incl_bulk', { 'fields.team_id': team_id });
    expect(own.queryByText(say('kit.byEmail'))).toBeNull();
    await userEvent.type(own.getByLabelText(say('fields.user_id')), `other-${email}`);
    await userEvent.selectOptions(own.getByLabelText(say('fields.role')), 'member');
    const sent = watchWrites();
    await userEvent.click(own.getByRole('button', { name: say('actions.create') }));
    expect(own.getByRole('alert')).toHaveTextContent(say('kit.wholeId'));
    expect(sent).toEqual([]);
  });

  it('pages_tenancy::a_role_is_chosen_not_typed', async () => {
    const { gateway } = await openAs('admin', 'teams');
    const live = runtime.fetch;
    // What is sent is what matters here: no member and no user is made.
    runtime.fetch = (input, init) =>
      init?.method === 'POST' ? Promise.resolve(new Response('{}', { status: 201 })) : live(input, init);
    const sent = watchWrites();
    const members = await sectionOf('teams', 'members_incl_bulk');
    await chooseFor(members, { 'fields.team_id': gateway.member.team_id });
    const add = await openCreate(members);
    const role = within(add).getByRole('combobox', { name: say('fields.role') });
    // Nothing is chosen for the reader, and a role that has to be chosen has no way to be left out.
    expect(role).toHaveValue('');
    expect(role).toBeRequired();
    expect(within(role).getAllByRole('option').map((option) => option.textContent)).toEqual([
      say('kit.chooseOne'),
      'Team admin',
      'Member',
      'Viewer',
    ]);
    await userEvent.selectOptions(role, 'Team admin');
    expect(within(role).queryByRole('option', { name: say('kit.chooseOne') })).toBeNull();
    await userEvent.type(within(add).getByLabelText(say('fields.user_id')), gateway.member.user_id);
    await userEvent.click(within(add).getByRole('button', { name: say('actions.create') }));
    await waitFor(() =>
      expect(sent.map(({ body }) => body)).toEqual([{ user_id: gateway.member.user_id, role: 'team_admin' }]),
    );
    cleanup();

    await openAs('admin', 'users');
    const make = runtime.fetch;
    runtime.fetch = (input, init) =>
      init?.method === 'POST' ? Promise.resolve(new Response('{}', { status: 201 })) : make(input, init);
    const written = watchWrites();
    const user = await openCreate(await sectionOf('users', 'crud'));
    const platform = within(user).getByRole('combobox', { name: say('fields.platform_role') });
    expect(platform).not.toBeRequired();
    await userEvent.type(within(user).getByLabelText(say('fields.email')), 'chosen@example.com');
    await userEvent.selectOptions(platform, 'Billing admin');
    await userEvent.selectOptions(platform, say('kit.notSet'));
    await userEvent.click(within(user).getByRole('button', { name: say('actions.create') }));
    await waitFor(() => expect(written.map(({ body }) => body)).toEqual([{ email: 'chosen@example.com' }]));
  });

  it('pages_tenancy::a_picker_without_the_permission_is_a_text_field', async () => {
    const { me } = await openAs('member', 'api-keys');
    expect(holds(me)('projects:read')).toBe(false);
    const asked = watchReads('/admin/v1/projects');
    await userEvent.click(await screen.findByRole('link', { name: say('actions.create_key') }));
    const form = await screen.findByRole('form', { name: say('create_key.title') });
    await userEvent.click(within(form).getByText(say('create_key.tags')));
    const field = within(form).getByLabelText(say('fields.project_id'));
    await userEvent.type(field, 'any');
    expect(within(form).queryByRole('combobox', { name: say('fields.project_id') })).toBeNull();
    expect(within(form).queryByRole('listbox')).toBeNull();
    expect(field).toHaveValue('any');
    expect(asked).toEqual([]);
  });

  it('pages_tenancy::a_picker_whose_list_cannot_be_read_is_a_text_field', async () => {
    const { form, field } = await newProject();
    const live = runtime.fetch;
    runtime.fetch = async (input, init) =>
      new URL(String(input)).pathname === '/admin/v1/teams' ? new Response('{}', { status: 503 }) : live(input, init);
    await userEvent.type(field, 'typed-');
    await waitFor(() => expect(within(form).queryByRole('combobox')).toBeNull());
    // It is the same field: the focus and what was typed are still there.
    await userEvent.keyboard('on');
    expect(within(form).getByRole('textbox', { name: say('fields.team_id') })).toHaveValue('typed-on');
  });

  /** What the address says after the path. */
  const address = () => Object.fromEntries(new URLSearchParams(screen.getByTestId('location').textContent?.split('?')[1]));

  const goBack = () => userEvent.click(screen.getByRole('button', { name: 'back' }));

  /** Shows the administrator what is at `path`, and a new key of the member's team there is. */
  async function showWithKey(path: (key: { id: string; name: string; team: string }) => string) {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const { team_id: team, user_id: owner } = gateway.member;
    const name = `listed-${crypto.randomUUID()}`;
    const id = await createKey(team, name, owner);
    renderApp(path({ id, name, team }), <Back />);
    return { id, name, team };
  }
  const keyList = () => sectionOf('api-keys', 'list_filter_search');
  const details = (name: string) => ({ name: say('kit.detailOf').replace('{{name}}', name) });

  it('pages_tenancy::filters_live_in_the_address', async () => {
    const { id, name, team } = await showWithKey((key) => `/api-keys?q=${key.name}&bogus=1`);
    const section = await keyList();
    await within(section).findByText(name);
    expect(within(section).getByLabelText(say('fields.q'))).toHaveValue(name);

    // A filter that is typed is not one that is set. Setting it is no step to go back from.
    await openFilter(section, 'team_id');
    await userEvent.keyboard(team.slice(0, -1));
    expect(address()).toEqual({ q: name, bogus: '1' });
    await userEvent.keyboard('{Escape}');
    await setFilter(section, 'team_id', team);
    await waitFor(() => expect(address()).toEqual({ q: name, bogus: '1', team_id: team }));
    const { data } = await request<{ name: string }>('GET', `/admin/v1/teams/${team}`);
    await within(section).findByText(`${say('fields.team_id')}: ${data.name}`);

    // An opened row is one: Back closes it and leaves the filters.
    const panel = await openRow(section, id);
    await waitFor(() => expect(address()['open']).toBe(id));
    await goBack();
    await waitFor(() => expect(panel).not.toBeInTheDocument());
    expect(address()).toEqual({ q: name, bogus: '1', team_id: team });
    await goBack();
    expect(address()).toEqual({ q: name, bogus: '1', team_id: team });

    // Closing it says so in the address, and so does the button of a filter.
    await closePanel(await openRow(section, id));
    expect(address()['open']).toBeUndefined();
    const off = say('kit.removeFilter').replace('{{name}}', say('fields.team_id'));
    await userEvent.click(within(section).getByRole('button', { name: off }));
    await waitFor(() => expect(address()).toEqual({ q: name, bogus: '1' }));
  });

  it('pages_tenancy::a_pasted_key_is_never_sent_whole', async () => {
    await openAs('admin', 'api-keys');
    const section = await keyList();
    await settled(section);
    const rest = 'x'.repeat(32);
    const sent: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      sent.push(String(input));
      return live(input, init);
    };
    const field = within(section).getByLabelText(say('fields.q'));
    await userEvent.click(field);
    await userEvent.paste(`sk-1a2b3c4d-${rest}`);
    await userEvent.keyboard('{Enter}');
    // The names of teams and owners may still be on their way: of the list there is this one read.
    const asked = () => sent.map((url) => new URL(url)).filter(({ pathname }) => pathname === '/admin/v1/keys');
    await waitFor(() => expect(asked().map(({ searchParams }) => searchParams.get('q'))).toEqual(['1a2b3c4d']));
    expect(field).toHaveValue('1a2b3c4d');
    expect(address()).toEqual({ q: '1a2b3c4d' });
    // Pasted over its own start, it is cut again.
    await userEvent.clear(field);
    await userEvent.paste(`sk-1a2b3c4d-${rest}`);
    await userEvent.keyboard('{Enter}');
    expect(field).toHaveValue('1a2b3c4d');
    cleanup();

    // Nor where the logs ask for a key: the keys are searched by its start, and what is no id stays out of
    // the address.
    renderApp('/logs');
    const logs = await sectionOf('logs', 'request_logs_filter_detail_session_body_permission');
    const before = asked().length;
    await setFilter(logs, 'key_id', `sk-1a2b3c4d-${rest}`);
    await waitFor(() => expect(asked().slice(before).map(({ searchParams }) => searchParams.get('q'))).toContain('1a2b3c4d'));
    await within(logs).findByText(say('kit.wholeId'));
    expect(address()['key_id']).toBeUndefined();
    expect(sent.join()).not.toContain(rest);
  });

  it('pages_tenancy::a_filter_on_a_deleted_team_shows_its_id', async () => {
    const gone = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
    const { name } = await showWithKey(() => `/api-keys?team_id=${gone}`);
    const section = await keyList();
    await within(section).findByText(`${say('fields.team_id')}: ${gone}`);
    await settled(section);
    expect(within(section).queryByText(name)).toBeNull();
    const off = say('kit.removeFilter').replace('{{name}}', say('fields.team_id'));
    await userEvent.click(within(section).getByRole('button', { name: off }));
    await searchList(section, name);
    await within(section).findByText(name);
    expect(address()).toEqual({ q: name });
  });

  it('pages_tenancy::a_row_from_the_address_is_read_by_its_id', async () => {
    // The list does not have the key: nothing in it has this name.
    const { id, name } = await showWithKey((key) => `/api-keys?q=no-such-key&open=${key.id}`);
    const section = await keyList();
    const panel = await within(section).findByRole('group', details(name));
    await within(section).findByText(say('kit.emptyFiltered'));
    // It is a row like any other: what can be done with it, and what that made of it.
    await userEvent.click(within(panel).getByRole('button', { name: `${say('actions.block')} ${name} ${id}` }));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await within(panel).findByRole('button', { name: `${say('actions.unblock')} ${name} ${id}` });
    await closePanel(panel);
    expect(address()).toEqual({ q: 'no-such-key' });
    cleanup();

    // One that is not there is said in the panel, and the list is as it is.
    const gone = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
    renderApp(`/api-keys?q=${name}&open=${gone}`);
    const again = await keyList();
    const empty = await within(again).findByRole('group', details(gone));
    await within(empty).findByRole('alert');
    expect(within(empty).queryByRole('button', { name: new RegExp(`^${say('actions.block')} `) })).toBeNull();
    await within(again).findByText(name);
  });

  it('pages_tenancy::another_section_starts_without_filters', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/teams?section=crud&q=console&open=01ARZ3NDEKTSV4RRFFQ69G5FAV', <Back />);
    const section = await screen.findByRole('region', { name: say('pages.teams.crud') });
    await waitFor(() => expect(within(section).getByLabelText(say('fields.q'))).toHaveValue('console'));
    await sectionOf('teams', 'deleted_teams_view');
    expect(address()).toEqual({ section: 'deleted_teams_view' });
    await sectionOf('teams', 'crud');
    expect(address()).toEqual({ section: 'crud' });
    expect(within(section).getByLabelText(say('fields.q'))).toHaveValue('');
    // Back is back to what was there.
    await goBack();
    await goBack();
    await waitFor(() => expect(within(section).getByLabelText(say('fields.q'))).toHaveValue('console'));
  });

  it('pages_tenancy::the_name_of_a_row_opens_it', async () => {
    await openAs('org_admin', 'api-keys', async () => {
      stubRows('/admin/v1/keys', [
        { id: 'key-1', name: 'with-a-name', state: 'active', team_id: null },
        { id: 'key-2', name: '', state: 'pending_claim', team_id: null },
      ]);
    });
    const section = await keyList();
    await within(section).findByText('with-a-name');
    const [, first, second] = within(section).getAllByRole('row') as [HTMLElement, HTMLElement, HTMLElement];
    expect(headings(section)[0]).toBe('Name');
    const nameOf = (row: HTMLElement) => within(row).getByRole('button', { name: new RegExp(`^${say('actions.details')} `) });
    expect(nameOf(first)).toHaveTextContent(/^with-a-name$/);
    expect(nameOf(second)).toHaveTextContent(/^key-2$/);
    // A state is a sign and words, never a color alone.
    for (const [row, state] of [[first, 'active'], [second, 'pending_claim']] as const) {
      expect(within(row).getByText(words(state)).closest('[data-tone]')?.querySelector('svg')).toBeInTheDocument();
    }
    await userEvent.click(nameOf(first));
    await within(section).findByRole('group', details('with-a-name'));
  });

  it('pages_tenancy::pages_go_forward_and_back', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const word = `paged-${crypto.randomUUID()}`;
    for (const n of [1, 2, 3]) {
      await request('POST', '/admin/v1/teams', { body: { org_id: gateway.org_admin.org_id, name: `${word}-${String(n)}` } });
    }
    // The gateway's own pages, but of two rows where the console names no length: a page of the usual
    // fifty would take more writes than a caller has in a minute.
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      const url = new URL(String(input));
      if (url.pathname === '/admin/v1/teams' && !url.searchParams.has('limit')) url.searchParams.set('limit', '2');
      return live(url.href, init);
    };
    renderApp('/teams');
    const section = await sectionOf('teams', 'crud');
    await searchList(section, word);
    await within(section).findByText(`${word}-1`);
    const listed = () =>
      within(section)
        .getAllByRole('row')
        .slice(1)
        .map((row) => within(row).getAllByRole('cell')[0]?.textContent);
    const turn = (to: string) => within(section).getByRole('button', { name: say(`kit.${to}`) });
    const length = (rows: string) => userEvent.selectOptions(within(section).getByLabelText(say('kit.pageSize')), rows);
    await within(section).findByText('1 to 2');
    const first = listed();
    expect(first).toEqual([`${word}-1`, `${word}-2`]);
    expect(turn('previousPage')).toBeDisabled();

    await userEvent.click(turn('nextPage'));
    await within(section).findByText('3 to 3');
    expect(listed()).toEqual([`${word}-3`]);
    expect(turn('nextPage')).toBeDisabled();
    await userEvent.click(turn('previousPage'));
    await within(section).findByText('1 to 2');
    expect(listed()).toEqual(first);

    // Another length starts again at the first row; which page is shown is not in the address.
    await userEvent.click(turn('nextPage'));
    await within(section).findByText('3 to 3');
    await length('100');
    await within(section).findByText('1 to 3');
    expect(turn('previousPage')).toBeDisabled();
    expect(turn('nextPage')).toBeDisabled();
    expect(address()).toEqual({ section: 'crud', q: word });

    // A page that loses its last row is not left empty.
    await length('50');
    await within(section).findByText('1 to 2');
    await userEvent.click(turn('nextPage'));
    await within(section).findByText('3 to 3');
    await userEvent.click(within(section).getByRole('button', { name: new RegExp(`^${say('kit.actions')} `) }));
    await userEvent.click(
      within(section).getByRole('menuitem', { name: new RegExp(`^${say('actions.delete_revoke_keys')} `) }),
    );
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await within(section).findByText('1 to 2');
    expect(turn('nextPage')).toBeDisabled();
  });

  it('pages_tenancy::a_list_without_a_cursor_only_counts', async () => {
    await openAs('admin', 'users');
    const section = await sectionOf('users', 'roles');
    await settled(section);
    const rows = within(section).getAllByRole('row').length - 1;
    expect(within(section).getByText(`1 to ${String(rows)}`)).toBeInTheDocument();
    for (const to of ['previousPage', 'nextPage']) {
      expect(within(section).getByRole('button', { name: say(`kit.${to}`) })).toBeDisabled();
    }
    expect(within(section).queryByLabelText(say('kit.pageSize'))).toBeNull();
    // Two columns are nothing to choose from.
    expect(within(section).queryByRole('button', { name: say('kit.columns') })).toBeNull();
  });

  it('pages_tenancy::the_roles_are_listed_with_the_words_for_them', async () => {
    await openAs('admin', 'users');
    const section = await sectionOf('users', 'roles');
    const name = say('options.role.platform_admin');
    const row = (await within(section).findByText(name)).closest('tr') as HTMLElement;
    // Of what it may do a row tells the start; the details have it whole.
    expect(within(row).getAllByRole('cell')[1]).toHaveTextContent(/^Access groups, agents, .+ and \d+ more$/);
  });

  it('pages_tenancy::hidden_columns_stay_hidden', async () => {
    const show = async (who: 'admin' | 'org_admin') => {
      cleanup();
      clearBrowserCookies();
      await openAs(who, 'api-keys');
      const section = await keyList();
      await settled(section);
      return section;
    };
    const choose = async (section: HTMLElement, column: string) => {
      await userEvent.click(within(section).getByRole('button', { name: say('kit.columns') }));
      const box = within(section).getByRole('checkbox', { name: column });
      await userEvent.click(box);
      return box;
    };
    const section = await show('org_admin');
    const all = headings(section);
    expect(all).toContain('Team');
    expect(await choose(section, 'Team')).not.toBeChecked();
    // The name stays: it is what opens the row.
    expect(within(section).queryByRole('checkbox', { name: 'Name' })).toBeNull();
    const left = all.filter((name) => name !== 'Team');
    expect(headings(section)).toEqual(left);
    await userEvent.keyboard('{Escape}');
    expect(within(section).queryByRole('checkbox', { name: 'Team' })).toBeNull();
    expect(within(section).getByRole('button', { name: say('kit.columns') })).toHaveFocus();

    // It lasts in this browser, for this caller.
    expect(headings(await show('org_admin'))).toEqual(left);
    expect(headings(await show('admin'))).toEqual(all);

    // Without a storage it lasts as long as the page.
    const refused = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('full', 'QuotaExceededError');
    });
    const other = await show('admin');
    await choose(other, 'Team');
    expect(headings(other)).toEqual(left);
    refused.mockRestore();
    expect(headings(await show('admin'))).toEqual(all);
  });

  const USE = ['Last used', 'Spend this month'];
  /** The words of the row of the key `id`, by the heading of their column. */
  const cellsOf = (section: HTMLElement, id: string): Record<string, string | null> => {
    const row = within(section).getByRole('button', { name: new RegExp(`^${say('actions.details')} .*${id}$`) }).closest('tr');
    const cells = within(row as HTMLElement).getAllByRole('cell').map((cell) => cell.textContent);
    const before = cells.length - headings(section).length;
    return Object.fromEntries(headings(section).map((name, at) => [name, cells[at + before] ?? null]));
  };

  it('pages_tenancy::keys_show_when_they_were_used_and_what_they_cost', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const { team_id: team, user_id: owner } = gateway.member;
    const word = `used-${crypto.randomUUID()}`;
    const [now, day, idle, unknown] = [
      await createKey(team, `${word}-now`, owner),
      await createKey(team, `${word}-day`, owner),
      await createKey(team, `${word}-idle`, owner),
      await createKey(team, `${word}-unknown`, owner),
    ];
    const at = new Date(Date.now() - 125_000).toISOString();
    const { asked } = changeUsage((entry) => {
      if (entry['key_id'] === unknown) return [];
      if (entry['key_id'] === now) return [{ ...entry, spend_month: '1301.125', last_used_on: at.slice(0, 10), last_used_at: at }];
      return [entry['key_id'] === day ? { ...entry, spend_month: '0.004', last_used_on: '2026-12-02' } : entry];
    });
    renderApp(`/api-keys?q=${word}`);
    const section = await keyList();
    await within(section).findByText('$1,301.13');
    expect(headings(section)).toEqual(['Name', 'Key', 'Team', 'Owner', ...USE, 'Expires', 'Status', say('kit.actions')]);
    const { data: key } = await request<{ prefix: string }>('GET', `/admin/v1/keys/${now}`);
    const { data: member } = await request<{ email: string; display_name: string | null }>('GET', `/admin/v1/users/${owner}`);
    expect(cellsOf(section, now)).toMatchObject({
      Name: `${word}-now`,
      Key: `sk-${key.prefix}…`,
      Team: 'console-team',
      Owner: member.display_name ?? member.email,
      'Last used': '2 min. ago',
      'Spend this month': '$1,301.13',
      Status: 'Active',
    });
    // Without a log of that day there is only the day.
    expect(cellsOf(section, day)).toMatchObject({ 'Last used': '2026-12-02', 'Spend this month': '$0.00' });
    expect(cellsOf(section, idle)).toMatchObject({ 'Last used': 'No use recorded', 'Spend this month': '$0.00' });
    expect(cellsOf(section, unknown)).toMatchObject({ 'Last used': '—', 'Spend this month': '—' });
    // One read for the page, and another when the list is read again.
    expect(asked.map((ids) => ids.split(',').sort())).toEqual([[now, day, idle, unknown].sort()]);
    await userEvent.click(screen.getByRole('button', { name: say('actions.reload') }));
    await waitFor(() => expect(asked).toHaveLength(2));
    expect(cellsOf(section, now)).toMatchObject({ 'Spend this month': '$1,301.13' });
  });

  it('pages_tenancy::keys_are_listed_when_their_usage_cannot_be_read', async () => {
    let refused = true;
    const { id, name } = await showWithKey((key) => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) =>
        refused && new URL(String(input)).pathname === '/admin/v1/keys/usage'
          ? Promise.resolve(new Response('{}', { status: 503 }))
          : live(input, init);
      return `/api-keys?q=${key.name}`;
    });
    const section = await keyList();
    const notice = await within(section).findByText(say('kit.columnsFailed').replace('{{columns}}', USE.join(', ')));
    expect(cellsOf(section, id)).toMatchObject({ Name: name, 'Last used': '—', 'Spend this month': '—', Status: 'Active' });
    refused = false;
    await userEvent.click(within(section).getByRole('button', { name: say('actions.retry') }));
    await waitFor(() => expect(notice).not.toBeInTheDocument());
    await waitFor(() => expect(cellsOf(section, id)).toMatchObject({ 'Last used': 'No use recorded', 'Spend this month': '$0.00' }));

    // Who may not read what is spent is not shown the columns, and nothing is asked for them.
    cleanup();
    clearBrowserCookies();
    const asked: string[] = [];
    await openAs('admin', 'api-keys', async () => {
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const { pathname } = new URL(String(input));
        if (pathname === '/admin/v1/keys/usage') asked.push(String(input));
        const resp = await live(input, init);
        if (pathname !== '/admin/v1/me') return resp;
        const me = (await resp.json()) as { permissions: string[] };
        const permissions = me.permissions.filter((held) => held !== 'spend:read');
        return new Response(JSON.stringify({ ...me, permissions }), { status: 200, headers: { 'content-type': 'application/json' } });
      };
    });
    const without = await keyList();
    await settled(without);
    expect(headings(without)).toEqual(['Name', 'Key', 'Team', 'Owner', 'Expires', 'Status', say('kit.actions')]);
    expect(asked).toEqual([]);
  });

  it('pages_tenancy::a_key_without_a_name_shows_its_start', async () => {
    await openAs('org_admin', 'api-keys', async () => {
      stubRows('/admin/v1/keys', [
        { id: 'key-1', name: null, state: 'active', prefix: '1a2b3c4d', team_id: null, owner_service_account_id: 'account-1' },
      ]);
    });
    const section = await keyList();
    await userEvent.click(await within(section).findByRole('button', { name: `${say('actions.details')} sk-1a2b3c4d… key-1` }));
    expect(cellsOf(section, 'key-1')).toMatchObject({ Name: 'sk-1a2b3c4d…', Owner: 'Service account' });
    await within(section).findByRole('group', details('sk-1a2b3c4d…'));
    // What can be done with it says of which key, and so does the question before it is done.
    await userEvent.click(within(section).getByRole('button', { name: `${say('kit.actions')} sk-1a2b3c4d… key-1` }));
    await userEvent.click(within(section).getByRole('menuitem', { name: `${say('actions.rotate')} sk-1a2b3c4d… key-1` }));
    expect(screen.getByRole('dialog', { name: say('actions.rotate') })).toHaveTextContent('sk-1a2b3c4d…');
    cleanup();

    // It is known by the same words in every other list of keys.
    const { team_id: team } = connectGateway().org_admin;
    for (const [page, fn, given] of [
      ['projects', 'project_keys', { 'fields.project_id': team }],
      ['teams', 'team_keys', { 'fields.team_id': team }],
      ['agents', 'agent_keys', { 'objects.agent': team }],
      ['logs', 'deleted_keys', undefined],
    ] as const) {
      await openAs('admin', page, async () =>
        stubRows('/admin/v1/keys', [{ id: 'key-1', name: null, state: 'active', prefix: '1a2b3c4d', team_id: null }]),
      );
      const list = await sectionOf(page, fn);
      if (given !== undefined) await chooseFor(list, given);
      const first = await within(list).findByRole('button', { name: new RegExp(`^${say('actions.details')} .*key-1$`) });
      expect(first, page).toHaveTextContent(/^sk-1a2b3c4d…$/);
      cleanup();
    }
  });

  /** The list of `count` new keys of one name, numbered from 1 and as many as there are. */
  const showKeys = async (count: number, before: (ids: readonly string[]) => Promise<unknown> = async () => undefined) => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const word = `many-${crypto.randomUUID()}`;
    const names = Array.from({ length: count }, (_, at) => `${word}-${String(at + 1)}`);
    const ids: string[] = [];
    for (const name of names) ids.push(await createKey(gateway.member.team_id, name, gateway.member.user_id));
    await before(ids);
    renderApp(`/api-keys?q=${word}`);
    const section = await keyList();
    await within(section).findByText(names.at(-1) ?? '');
    return { section, names, ids };
  };
  const box = (section: HTMLElement, name: string) =>
    within(section).getByRole('checkbox', { name: say('kit.selectRow').replace('{{name}}', name) });
  /** The button of an action for all that are selected, beside the title of the page. */
  const together = (action: string) => screen.getByRole('button', { name: say(`actions.${action}`) });
  const selected = (n: number) => screen.queryByText(say('kit.selected').replace('{{n}}', String(n)));
  const confirm = () => userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));

  it('pages_tenancy::keys_are_blocked_together', async () => {
    const { section, names } = await showKeys(6);
    expect(together('block')).toBeDisabled();
    expect(together('revoke')).toBeDisabled();
    const all = within(section).getByRole('checkbox', { name: say('kit.selectAll') });
    await userEvent.click(box(section, names[0] ?? ''));
    expect(selected(1)).toBeInTheDocument();
    expect(all).toBePartiallyChecked();
    await userEvent.click(all);
    expect(selected(6)).toBeInTheDocument();
    let [under, most] = [0, 0];
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      if (init?.method !== 'POST') return live(input, init);
      under += 1;
      most = Math.max(most, under);
      return live(input, init).finally(() => {
        under -= 1;
      });
    };
    await userEvent.click(together('block'));
    const dialog = screen.getByRole('dialog', { name: say('actions.block') });
    expect(dialog).toHaveTextContent(`6 selected: ${names.slice(0, 5).join(', ')} and 1 more`);
    expect(dialog).toHaveTextContent(say('consequences.block'));
    expect(dialog).not.toHaveTextContent(names[5] ?? '');
    await confirm();
    const said = (await within(section).findByText('6 blocked')).closest<HTMLElement>('[role="status"]');
    expect(most).toBe(4);
    // The button that was used is off now: the focus is at what came of it, a moment after that is there.
    await waitFor(() => expect(said).toHaveFocus());
    await waitFor(() => expect(within(section).getAllByText(words('blocked'))).toHaveLength(6));
    expect(all).not.toBeChecked();
    expect(together('block')).toBeDisabled();
    // What came of it stays until the reader closes it.
    await userEvent.click(within(said as HTMLElement).getByRole('button', { name: say('actions.close') }));
    expect(within(section).queryByText('6 blocked')).toBeNull();
  });

  it('pages_tenancy::a_part_that_failed_stays_selected', async () => {
    const { section, names, ids } = await showKeys(3);
    const [first, second, third] = names as [string, string, string];
    await userEvent.click(within(section).getByRole('checkbox', { name: say('kit.selectAll') }));
    await userEvent.click(together('block'));
    // Someone else revokes one of them before the reader confirms.
    await request('POST', `/admin/v1/keys/${ids[1] ?? ''}/revoke`, { body: {} });
    await confirm();
    const said = (await within(section).findByText('2 blocked, 1 failed')).closest<HTMLElement>('[role="status"]') as HTMLElement;
    const [failed, ...others] = within(said).getAllByRole('listitem');
    expect(others).toEqual([]);
    expect(failed?.textContent).toMatch(new RegExp(`^${second}: .+`));
    await within(section).findByText(words('revoked'));
    expect(box(section, second)).toBeChecked();
    expect(box(section, first)).not.toBeChecked();
    expect(box(section, third)).not.toBeChecked();
    // The next action takes its place.
    await userEvent.click(box(section, second));
    await userEvent.click(box(section, first));
    await userEvent.click(together('revoke'));
    expect(screen.getByRole('dialog')).toHaveTextContent(say('consequences.revoke'));
    await confirm();
    await within(section).findByText('1 revoked');
    expect(within(section).queryByText('2 blocked, 1 failed')).toBeNull();
  });

  it('pages_tenancy::an_action_that_does_not_fit_is_off', async () => {
    const { section, names } = await showKeys(2, (ids) => request('POST', `/admin/v1/keys/${ids[0] ?? ''}/block`, { body: {} }));
    const [blocked, active] = names as [string, string];
    const why = say('unfit.block').replace('{{names}}', blocked);
    await userEvent.click(box(section, blocked));
    await userEvent.click(box(section, active));
    expect(together('block')).toBeDisabled();
    expect(together('block')).toHaveAccessibleDescription(why);
    expect(within(section).getByText(why)).toBeVisible();
    expect(together('revoke')).toBeEnabled();
    expect(together('revoke')).not.toHaveAccessibleDescription();
    await userEvent.click(box(section, blocked));
    expect(together('block')).toBeEnabled();
    expect(within(section).queryByText(why)).toBeNull();
    // Nothing that is out of sight stays selected.
    await searchList(section, blocked);
    await waitFor(() => expect(within(section).queryByText(active)).toBeNull());
    expect(together('revoke')).toBeDisabled();
    await searchList(section, active);
    await within(section).findByText(active);
    expect(box(section, active)).not.toBeChecked();
  });

  it('pages_tenancy::one_key_says_what_it_answered_today', async () => {
    const asked: URLSearchParams[] = [];
    let broken = false;
    const { section, names, ids } = await showKeys(2, () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        const url = new URL(String(input));
        if (url.pathname !== '/admin/v1/spend') return live(input, init);
        asked.push(url.searchParams);
        const items = [{ requests: 1200 }, { requests: 4 }];
        return Promise.resolve(
          new Response(JSON.stringify({ items, next_cursor: null }), {
            status: broken ? 503 : 200,
            headers: { 'content-type': 'application/json' },
          }),
        );
      };
      return Promise.resolve();
    });
    const [first, second] = names as [string, string];
    const answered = say('kit.answeredToday').replace('{{n}}', '1,204');
    const cancel = () => userEvent.click(screen.getByRole('button', { name: say('dialog.cancel') }));
    await userEvent.click(box(section, first));
    await userEvent.click(together('block'));
    await screen.findByText(answered);
    const day = (ahead: number) => new Date(Date.now() + ahead * 86_400_000).toISOString().slice(0, 10);
    expect(Object.fromEntries(asked[0] ?? [])).toEqual({
      scope_type: 'key',
      scope_id: ids[0],
      from: day(0),
      to: day(1),
      limit: '200',
    });
    await cancel();
    // Of one row's menu it is the same; of several keys nothing is asked.
    await userEvent.click(await rowAction(section, 'block', ids[1] ?? ''));
    await screen.findByText(answered);
    expect(screen.getByRole('dialog')).toHaveTextContent(second);
    expect(asked.at(-1)?.get('scope_id')).toBe(ids[1]);
    await cancel();
    expect(asked).toHaveLength(2);
    await userEvent.click(box(section, second));
    await userEvent.click(together('block'));
    await cancel();
    expect(asked).toHaveLength(2);
    // It is only said when it is known, and stands in the way of nothing.
    broken = true;
    await userEvent.click(await rowAction(section, 'block', ids[0] ?? ''));
    await waitFor(() => expect(asked).toHaveLength(3));
    expect(screen.queryByText(answered)).toBeNull();
    await confirm();
    await within(section).findByText(words('blocked'));
  });

  it('pages_tenancy::group_budget_is_a_read_only_report_of_the_scopes_access_group_balances', async () => {
    const { gateway } = await openAs('org_admin', 'access-groups');
    const section = await sectionOf('access-groups', 'group_budget');
    await chooseFor(section, { 'fields.scope_type': 'team', 'objects.team': gateway.org_admin.team_id });
    await waitFor(() => expect(within(section).queryAllByText(say('shell.loading'))).toEqual([]));
    expect(within(section).queryByRole('form', { name: say('actions.create') })).toBeNull();
    const reply = await request<{ items: { resource_kind: string }[] }>(
      'GET',
      `/admin/v1/budget-balances?scope_type=team&scope_id=${gateway.org_admin.team_id}&resource_kind=access_group`,
    );
    for (const row of reply.data.items) expect(row.resource_kind).toBe('access_group');
  });

  it('pages_tenancy::what_an_organization_administrator_adds_is_of_their_organization', async () => {
    const { me } = await openAs('org_admin', 'access-groups');
    const form = await openCreate(await sectionOf('access-groups', 'crud'));
    expect(within(form).getByLabelText(say('fields.owner_org_id'))).not.toHaveValue('');
    const name = `console-own-${crypto.randomUUID()}`;
    await userEvent.type(within(form).getByLabelText(say('fields.name')), name);
    await userEvent.click(within(form).getByRole('button', { name: say('actions.create') }));
    await waitFor(async () => {
      const { data } = await request<{ items: { name: string; owner_org_id: string | null }[] }>('GET', '/admin/v1/access-groups');
      expect(data.items.find((group) => group.name === name)?.owner_org_id).toBe(me.orgs[0]);
    });
    expect(within(form).queryByRole('alert')).toBeNull();
    cleanup();
    // Not every list calls it the same.
    await openAs('org_admin', 'mcp-servers');
    const submitted = await sectionOf('mcp-servers', 'submissions_and_toolsets');
    expect(await within(submitted).findByLabelText(say('fields.owner_org'))).not.toHaveValue('');
    cleanup();
    // Who has a role of the whole gateway says whose it is.
    await openAs('admin', 'access-groups');
    const asked = await openCreate(await sectionOf('access-groups', 'crud'));
    expect(within(asked).getByLabelText(say('fields.owner_org_id'))).toHaveValue('');
  });

  it('pages_tenancy::template_referrers_report_reads_the_templates_referrer_route', async () => {
    await openAs('admin', 'budgets');
    const made = await request<{ id: string }>('POST', '/admin/v1/limit-policy-templates', {
      body: { name: `console-referrers-${crypto.randomUUID()}`, policy: {} },
    });
    cleanup();
    await openAs('admin', 'budgets');
    const section = await sectionOf('budgets', 'referrers_update_together');
    await chooseFor(section, { 'objects.limit_policy_template': made.data.id });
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
      await openAs('admin', page, () => {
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
      // What the panel is of is chosen above it, unless it asks in a field of its own.
      const of = list?.path ?? edit.submit.path;
      const asked = pathParams(of).map((name) => [fieldText(name, objectKindOf(name, of)), SOME_ID]);
      const above = asked.length > 0 && within(section).queryByRole('form', { name: say('kit.chooser') }) !== null;
      if (above) {
        await chooseFor(section, Object.fromEntries(asked) as Record<string, string>);
      }
      const scope = list === undefined ? section : await openRow(section, 'stale-row');
      const form = await within(scope).findByRole('form', { name: say(`actions.${edit.action}`) });
      const fields = (edit.submit.fields ?? []).filter(({ name }) => !above || !pathParams(of).includes(name));
      const required = fields.filter((field) => field.required === true);
      // A row's form sends what was changed, so one without a required field is given a change.
      const typedIn = list === undefined || required.length > 0 ? required : fields.slice(0, 1);
      for (const field of typedIn) {
        const kind = objectKindOf(field.name, edit.submit.path);
        const label = say(fieldText(field.label ?? field.name, kind));
        if (field.type === 'limits') {
          // A policy is a group of controls.
          const policy = within(form).getByRole('group', { name: label });
          await user.type(within(policy).getByLabelText(say('create_key.limits.hard_limit')), '1');
          continue;
        }
        // A list of ids takes whole ones only: anything else keeps the form from being sent.
        const ofIds = typeof field.source === 'object' && 'ids' in field.source;
        const text = kind === undefined && !ofIds ? 'x' : SOME_ID;
        const value = field.type === 'json' || field.type === 'secret_json' ? '{{}' : field.type === 'number' ? '1' : text;
        const control = within(form).getByLabelText(label);
        if (field.type === 'choice') await user.selectOptions(control, field.options?.[0] ?? '');
        else await user.type(control, value);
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

  /** The entries of the list `key` in `form`. */
  const entriesIn = (form: HTMLElement, key: string) => {
    const list = within(form).queryByRole('list', { name: say('kit.entriesOf').replace('{{name}}', say(`fields.${key}`)) });
    return list === null ? [] : within(list).getAllByRole('listitem').map((item) => item.firstChild?.textContent);
  };
  /** Drops `entry` from the list in `form` that has it. */
  const dropIn = (form: HTMLElement, entry: string) =>
    userEvent.click(within(form).getByRole('button', { name: say('kit.removeEntry').replace('{{name}}', entry) }));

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
    /** Presses Save once it can be: it is off while the row is read again after a save. */
    const save = async () => {
      const button = within(form).getByRole('button', { name: say('actions.save') });
      await waitFor(() => expect(button).toBeEnabled());
      await userEvent.click(button);
    };
    const entries = (key: string) => entriesIn(form, key);
    const drop = (entry: string) => dropIn(form, entry);
    return { id, name, section, form, field, save, entries, drop };
  }

  async function retype(input: HTMLElement, value: string): Promise<void> {
    await userEvent.clear(input);
    if (value !== '') await userEvent.type(input, value);
  }

  it('row_forms::a_patch_sends_only_what_was_changed', async () => {
    const { id, name, section, form, field, save, entries } = await editTeam(['rf-one']);
    expect(field('name')).toHaveValue(name);
    expect(entries('allowed_tags')).toEqual(['rf-one']);
    const held = (await readTeam(id)).etag;
    const sent = watchWrites();
    await retype(field('name'), `${name}-2`);
    await save();
    await within(form).findByText(say('kit.saved'));
    expect(sent).toEqual([{ path: `/admin/v1/teams/${id}`, body: { name: `${name}-2` }, ifMatch: held }]);
    // The list shows it, and the next save goes out at the version this one made.
    await within(section).findByText(`${name}-2`, { selector: 'td button' });
    await waitFor(() => expect(within(section).getByText('Version', { selector: 'dt' }).nextSibling).toHaveTextContent('3'));
    await retype(field('name'), `${name}-3`);
    await save();
    await within(section).findByText(`${name}-3`, { selector: 'td button' });
    expect(sent[1]).toEqual({ path: `/admin/v1/teams/${id}`, body: { name: `${name}-3` }, ifMatch: '"3"' });
  });

  it('row_forms::a_cleared_list_is_sent_empty_and_another_cleared_field_is_kept_with_a_note', async () => {
    const { id, name, form, field, save, drop } = await editTeam(['rf-one']);
    const sent = watchWrites();
    await drop('rf-one');
    await retype(field('name'), '');
    await save();
    await within(form).findByText(say('kit.notCleared'));
    expect(sent.map((write) => write.body)).toEqual([{ allowed_tags: [] }]);
    await waitFor(() => expect(field('name')).toHaveValue(name));
    expect(field('name')).toHaveAccessibleDescription(say('kit.notCleared'));
    expect((await readTeam(id)).data).toMatchObject({ name, allowed_tags: [] });
  });

  it('row_forms::an_entry_with_a_comma_is_left_whole', async () => {
    const { id, name, form, field, save, entries, drop } = await editTeam(['rf,comma', 'rf-one']);
    const sent = watchWrites();
    expect(entries('allowed_tags')).toEqual(['rf,comma', 'rf-one']);
    await retype(field('name'), `${name}-2`);
    await save();
    await within(form).findByText(say('kit.saved'));
    expect(sent[0]?.body).toEqual({ name: `${name}-2` });
    await drop('rf-one');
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
    expect(within(policies).queryByLabelText(say('fields.policies'))).toBeNull();
    const sent = watchWrites();
    const save = () => userEvent.click(within(form).getByRole('button', { name: say('actions.save') }));
    await retype(within(form).getByLabelText(say('fields.name')), 'console-unread-2');
    await save();
    await within(section).findByRole('button', { name: `${say('actions.details')} console-unread-2 ${id}` });
    expect(sent.map((write) => write.body)).toEqual([{ name: 'console-unread-2' }]);
    await userEvent.click(within(policies).getByRole('radio', { name: say('kit.replace') }));
    expect(within(policies).getByLabelText(say('fields.policies'))).toHaveValue('');
    await save();
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1]?.body).toEqual({ policies: [] });
    // Written once: the next save leaves it alone again.
    await waitFor(() => expect(within(policies).getByRole('radio', { name: say('kit.keepCurrent') })).toBeChecked());
  });

  /** Holds back what the gateway answers to `method` at `path` until it is let go. */
  function holdBack(method: string, path: string): () => void {
    let letGo = () => {};
    const held = new Promise<void>((resolve) => {
      letGo = resolve;
    });
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const reply = await live(input, init);
      if ((init?.method ?? 'GET') === method && new URL(String(input)).pathname === path) await held;
      return reply;
    };
    return letGo;
  }

  it('row_forms::no_form_of_the_row_saves_until_the_row_is_read_again', async () => {
    const { id, name, section, form, field, save } = await editTeam();
    const sent = watchWrites();
    const letGo = holdBack('GET', `/admin/v1/teams/${id}`);
    await retype(field('name'), `${name}-2`);
    await save();
    await within(form).findByText(say('kit.saved'));
    // The next save would go out at the version the first one replaced, whichever form it is of.
    const other = within(section).getByRole('button', { name: say('actions.replace_limit_policy') });
    const own = within(form).getByRole('button', { name: say('actions.save') });
    expect(own).toBeDisabled();
    expect(other).toBeDisabled();
    await retype(field('name'), `${name}-3`);
    letGo();
    await waitFor(() => expect(own).toBeEnabled());
    expect(other).toBeEnabled();
    expect(field('name')).toHaveValue(`${name}-3`);
    await save();
    await waitFor(async () => expect((await readTeam(id)).data.name).toBe(`${name}-3`));
    expect(sent.map((write) => write.ifMatch)).toEqual(['"1"', '"2"']);
    expect(within(form).queryByText(say('shell.conflict'))).toBeNull();
  });

  it('row_forms::what_is_typed_while_a_save_is_under_way_is_kept', async () => {
    const { id, name, form, field, save, entries, drop } = await editTeam(['rf-one', 'rf-two']);
    const sent = watchWrites();
    const letGo = holdBack('PATCH', `/admin/v1/teams/${id}`);
    await retype(field('name'), `${name}-2`);
    await save();
    await drop('rf-one');
    letGo();
    await waitFor(() => expect(within(form).getByRole('button', { name: say('actions.save') })).toBeEnabled());
    expect(entries('allowed_tags')).toEqual(['rf-two']);
    expect(field('name')).toHaveValue(`${name}-2`);
    await save();
    await waitFor(async () => expect((await readTeam(id)).data.allowed_tags).toEqual(['rf-two']));
    expect(sent.map((write) => write.body)).toEqual([{ name: `${name}-2` }, { allowed_tags: ['rf-two'] }]);
  });

  it('row_forms::nothing_changed_sends_nothing', async () => {
    const { form, save } = await editTeam(['rf-one']);
    const sent = watchWrites();
    await save();
    await within(form).findByText(say('kit.nothingToSave'));
    expect(sent).toEqual([]);
  });

  interface Members {
    model_group_ids: string[];
    mcp_server_ids: string[];
  }

  it('row_forms::one_kind_of_access_group_member_changes_alone', async () => {
    const named = `members_${crypto.randomUUID().replaceAll('-', '_')}`;
    let [group, before, after, server] = ['', '', '', ''];
    await openAs('admin', 'access-groups', async () => {
      const make = async (path: string, body: object) =>
        (await request<{ id: string }>('POST', path, { body, idempotencyKey: crypto.randomUUID() })).data.id;
      before = await make('/admin/v1/model-groups', { name: `${named}_before` });
      after = await make('/admin/v1/model-groups', { name: `${named}_after` });
      server = await make('/admin/v1/mcp-servers', {
        name: named,
        transport: 'http',
        url: 'https://mcp.example.com/mcp',
        auth: { kind: 'none' },
        default_cost_per_query: '0',
      });
      group = await make('/admin/v1/access-groups', { name: named });
      const { etag = '' } = await request('GET', `/admin/v1/access-groups/${group}`);
      const body = { model_group_ids: [before], mcp_server_ids: [server] };
      await request('PUT', `/admin/v1/access-groups/${group}/members`, { body, ifMatch: etag });
    });
    const panel = await openRow(await sectionOf('access-groups', 'crud'), group);
    const form = await within(panel).findByRole('form', { name: say('actions.set_members') });
    // Both kinds are there to begin with, by their names.
    await waitFor(() => expect(entriesIn(form, 'model_group_ids')).toEqual([`${named}_before`]));
    await waitFor(() => expect(entriesIn(form, 'mcp_server_ids')).toEqual([named]));
    const sent = watchWrites();
    await dropIn(form, `${named}_before`);
    fireEvent.change(within(form).getByLabelText(say('fields.model_group_ids')), { target: { value: after } });
    await userEvent.click(within(form).getByRole('button', { name: say('actions.set_members') }));
    await within(form).findByText(say('kit.saved'));
    expect(sent.at(-1)?.body).toEqual({ model_group_ids: [after], mcp_server_ids: [server] });
    const held = (await request<Members>('GET', `/admin/v1/access-groups/${group}`)).data;
    expect(held).toMatchObject({ model_group_ids: [after], mcp_server_ids: [server] });
  });

  /** A new team of `org_id`; its id. */
  const newTeam = async (org_id: string, held: Record<string, unknown> = {}): Promise<string> => {
    const body = { org_id, name: `team-${crypto.randomUUID()}`, ...held };
    return (await request<{ id: string }>('POST', '/admin/v1/teams', { body })).data.id;
  };
  /** A field of the form of a new key. */
  const keyField = (form: HTMLElement, key: string) => within(form).getByLabelText(say(key));
  const makeKey = (form: HTMLElement) =>
    userEvent.click(within(form).getByRole('button', { name: say('actions.create') }));
  /** The view of the form or of its document. */
  const seeAs = (view: 'form' | 'json') => userEvent.click(screen.getByRole('button', { name: say(`kit.${view}`) }));
  const written = () => screen.getByLabelText<HTMLTextAreaElement>(say('kit.document'));
  /** The writes of keys from now on, with the `Idempotency-Key` of each. */
  function watchKeys(): { body: Record<string, unknown>; idempotency: string | null }[] {
    const sent: { body: Record<string, unknown>; idempotency: string | null }[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      if (init?.method === 'POST' && new URL(String(input)).pathname === '/admin/v1/keys') {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        sent.push({ body, idempotency: new Headers(init.headers).get('idempotency-key') });
      }
      return live(input, init);
    };
    return sent;
  }
  const shownSecret = async (): Promise<{ notice: HTMLElement; secret: string }> => {
    const notice = await screen.findByRole('status', { name: say('kit.secretTitle') });
    return { notice, secret: within(notice).getByText(/^sk-\S+$/, { selector: 'output code' }).textContent ?? '' };
  };

  it('pages_tenancy::a_key_is_made_on_its_own_page', async () => {
    const gateway = connectGateway();
    await signIn(gateway.org_admin);
    const team = { id: '', name: `chosen-${crypto.randomUUID()}` };
    team.id = await newTeam(gateway.org_admin.org_id, { name: team.name });
    renderApp('/api-keys', <Back />);
    await userEvent.click(await screen.findByRole('link', { name: say('actions.create_key') }));
    expect(screen.getByTestId('location')).toHaveTextContent('/api-keys?new=1');
    await screen.findByRole('heading', { level: 1, name: say('create_key.title') });
    const form = screen.getByRole('form', { name: say('create_key.title') });
    // Nothing is sent without what a key has to have, and each field says what is missing.
    const sent = watchKeys();
    await makeKey(form);
    expect(within(form).getByText(say('create_key.wrong.name'))).toBeInTheDocument();
    expect(within(form).getByText(say('create_key.wrong.team'))).toBeInTheDocument();
    expect(keyField(form, 'fields.name')).toHaveFocus();
    expect(sent).toEqual([]);

    const name = `made-${crypto.randomUUID()}`;
    await userEvent.type(keyField(form, 'fields.name'), name);
    await userEvent.type(within(form).getByRole('combobox', { name: say('fields.team_id') }), team.name);
    await userEvent.click(await within(form).findByRole('option', { name: new RegExp(team.name) }));
    const card = screen.getByRole('complementary', { name: say('create_key.card') });
    await waitFor(() => expect(card).toHaveTextContent(team.name));
    expect(card).toHaveTextContent(say('create_key.models.all'));
    await makeKey(form);
    const { notice, secret } = await shownSecret();
    expect(sent.map(({ body }) => body)).toEqual([
      { name, team_id: team.id, scopes: ['inference'], expires_at: expect.stringMatching(/^\d{4}-\d{2}-\d{2}T00:00:00Z$/) as string },
    ]);
    // The command to try has the address of the gateway and never the key.
    const command = (await within(notice).findByText(/^curl /)).textContent ?? '';
    expect(command).toContain(KEY_PLACEHOLDER);
    // This gateway names no address of its own: it is where the console is.
    expect(command).toContain(`curl ${window.location.origin}/v1/models`);
    expect(command).not.toContain(secret);
    expect(screen.getByTestId('location')).not.toHaveTextContent(secret);
    await dataPlaneRequest('GET', `${gateway.base_url}/v1/models`, secret);

    await userEvent.click(within(notice).getByRole('button', { name: say('kit.secretDone') }));
    await waitFor(() => expect(Object.keys(address())).toEqual(['open']));
    await screen.findByRole('group', details(name));
    expect(document.body.textContent).not.toContain(secret);
    // Back leads to the list the reader came from, not to the form of a key that is made.
    await goBack();
    await waitFor(() => expect(screen.getByTestId('location').textContent).toBe('/api-keys'));
  });

  it('pages_tenancy::create_pressed_twice_makes_one_key', async () => {
    const { form, gateway } = await newKey('org_admin');
    const name = `twice-${crypto.randomUUID()}`;
    await userEvent.type(keyField(form, 'fields.name'), name);
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.org_admin.team_id);
    const sent = watchKeys();
    await userEvent.dblClick(within(form).getByRole('button', { name: say('actions.create') }));
    await shownSecret();
    expect(sent).toHaveLength(1);
    const listed = await request<{ items: unknown[] }>('GET', `/admin/v1/keys?q=${name}`);
    expect(listed.data.items).toHaveLength(1);
  });

  it('pages_tenancy::another_team_clears_the_owner', async () => {
    let another = '';
    const { form, gateway } = await newKey('admin', async ({ org_admin }) => {
      another = await newTeam(org_admin.org_id);
    });
    await userEvent.type(keyField(form, 'fields.name'), 'of-another-team');
    const team = keyField(form, 'fields.team_id');
    await userEvent.type(team, gateway.member.team_id);
    await userEvent.click(within(form).getByRole('radio', { name: say('create_key.owner.user') }));
    const member = await within(form).findByRole('combobox', { name: say('create_key.member') });
    await within(member).findByRole('option', { name: gateway.member.email });
    await userEvent.selectOptions(member, gateway.member.user_id);
    expect(member).toHaveValue(gateway.member.user_id);
    await userEvent.clear(team);
    await userEvent.type(team, another);
    const other = await within(form).findByRole('combobox', { name: say('create_key.member') });
    expect(other).toHaveValue('');
    const sent = watchKeys();
    await makeKey(form);
    expect(within(form).getByText(say('create_key.wrong.user'))).toBeInTheDocument();
    expect(sent).toEqual([]);
  });

  it('pages_tenancy::leaving_asks_while_something_is_unsaved', async () => {
    const gateway = connectGateway();
    await signIn(gateway.org_admin);
    renderApp('/api-keys', <Back />);
    const begin = async () => {
      await userEvent.click(await screen.findByRole('link', { name: say('actions.create_key') }));
      return screen.findByRole('form', { name: say('create_key.title') });
    };
    const question = () => screen.queryByRole('dialog', { name: say('create_key.leave') });
    const answer = (key: 'confirm' | 'cancel') =>
      userEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: say(`create_key.leave.${key}`) }));
    const elsewhere = async () => userEvent.click(within(await openAllPages()).getByRole('link', { name: say('nav.teams') }));

    // An untouched form is left without a word.
    await begin();
    await goBack();
    await waitFor(() => expect(screen.getByTestId('location').textContent).toBe('/api-keys'));
    expect(question()).toBeNull();

    const form = await begin();
    await userEvent.type(keyField(form, 'fields.name'), 'unsaved');
    await elsewhere();
    expect(question()).toHaveTextContent(say('create_key.leave.unsaved'));
    await answer('cancel');
    expect(question()).toBeNull();
    expect(keyField(form, 'fields.name')).toHaveValue('unsaved');
    await goBack();
    await waitFor(() => expect(question()).not.toBeNull());
    await answer('cancel');
    // The browser asks before the tab is closed or read again.
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(false);
    expect(screen.getByTestId('location').textContent).toBe('/api-keys?new=1');

    // A secret nobody said was copied is not left behind either.
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.org_admin.team_id);
    await makeKey(form);
    await shownSecret();
    await elsewhere();
    expect(question()).toHaveTextContent(say('create_key.leave.secret'));
    await answer('confirm');
    await waitFor(() => expect(screen.getByTestId('location').textContent).toBe('/teams'));
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(true);

    // The way to sign in is never held up.
    cleanup();
    renderApp('/api-keys?new=1');
    const again = await screen.findByRole('form', { name: say('create_key.title') });
    await userEvent.type(keyField(again, 'fields.name'), 'lost');
    act(() => runtime.onUnauthorized?.());
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login/));
    expect(question()).toBeNull();
  });

  it('pages_tenancy::the_page_of_a_new_key_needs_the_permission', async () => {
    const gateway = connectGateway();
    await signIn(gateway.org_admin);
    const id = await createKey(gateway.org_admin.team_id, 'beside-a-new-one');
    renderApp(`/api-keys?open=${id}&new=1`);
    await screen.findByRole('heading', { level: 1, name: say('create_key.title') });
    expect(screen.queryByRole('group', { name: /beside-a-new-one/ })).toBeNull();
    cleanup();
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const reply = await live(input, init);
      if (new URL(String(input)).pathname !== '/admin/v1/me') return reply;
      const me = (await reply.json()) as { permissions: string[] };
      return Response.json({ ...me, permissions: me.permissions.filter((name) => name !== 'keys:write') });
    };
    renderApp('/api-keys?new=1');
    await screen.findByText(say('shell.forbidden'));
    expect(screen.queryByRole('form', { name: say('create_key.title') })).toBeNull();
    cleanup();
    renderApp('/api-keys');
    await settled(await keyList());
    expect(screen.queryByRole('link', { name: say('actions.create_key') })).toBeNull();
  });

  it('pages_tenancy::a_key_can_belong_to_a_service_account', async () => {
    const accounts = { own: '', off: '', other: '' };
    const word = crypto.randomUUID();
    const { form, gateway } = await newKey('admin', async ({ member, org_admin }) => {
      const make = async (team_id: string, name: string) =>
        (await request<{ id: string }>('POST', '/admin/v1/service-accounts', { body: { team_id, name, role: 'member' } })).data.id;
      accounts.own = await make(member.team_id, `own-${word}`);
      accounts.off = await make(member.team_id, `off-${word}`);
      accounts.other = await make(await newTeam(org_admin.org_id), `other-${word}`);
      const { etag } = await request('GET', `/admin/v1/service-accounts/${accounts.off}`);
      await request('PATCH', `/admin/v1/service-accounts/${accounts.off}`, { body: { disabled: true }, ifMatch: etag ?? '' });
    });
    const name = `for-a-program-${crypto.randomUUID()}`;
    await userEvent.type(keyField(form, 'fields.name'), name);
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.member.team_id);
    // The administrator of the platform is in no team.
    const mine = within(form).getByRole('radio', { name: say('create_key.owner.me') });
    await waitFor(() => expect(mine).toBeDisabled());
    expect(mine).toHaveAccessibleDescription(say('create_key.owner.not_a_member'));
    expect(mine).not.toBeChecked();
    await makeKey(form);
    expect(within(form).getByText(say('create_key.wrong.owner'))).toBeInTheDocument();
    await userEvent.click(within(form).getByRole('radio', { name: say('create_key.owner.service_account') }));
    const account = await within(form).findByRole('combobox', { name: say('create_key.account') });
    await waitFor(() => expect(within(account).queryByRole('option', { name: `own-${word}` })).not.toBeNull());
    const offered = within(account).getAllByRole<HTMLOptionElement>('option').map(({ value }) => value);
    expect(offered).toContain(accounts.own);
    expect(offered).not.toContain(accounts.off);
    expect(offered).not.toContain(accounts.other);
    await userEvent.selectOptions(account, accounts.own);
    const sent = watchKeys();
    await makeKey(form);
    await shownSecret();
    expect(sent.map(({ body }) => body['owner'])).toEqual([{ service_account_id: accounts.own }]);
  });

  it('pages_tenancy::form_and_json_keep_each_other', async () => {
    const { form, gateway } = await newKey('org_admin');
    const name = `both-${crypto.randomUUID()}`;
    await userEvent.type(keyField(form, 'fields.name'), name);
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.org_admin.team_id);
    await userEvent.click(within(form).getByRole('checkbox', { name: say('create_key.scope.mcp') }));
    await seeAs('json');
    const body = JSON.parse(written().value) as Record<string, unknown>;
    expect(body).toMatchObject({ name, team_id: gateway.org_admin.team_id, scopes: ['inference', 'mcp'] });
    // Text that is no document cannot be shown as a form, nor one the form cannot show.
    const write = async (text: string) => {
      await userEvent.clear(written());
      await userEvent.click(written());
      await userEvent.paste(text);
    };
    await write('{');
    await seeAs('form');
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 2: the { on line 1 is never closed.');
    expect(written()).toHaveValue('{');
    await write(JSON.stringify({ ...body, expires_at: 'soon' }, null, 2));
    const line = `Line ${String(written().value.split('\n').findIndex((one) => one.includes('expires_at')) + 1)}, column 17: `;
    const unshown = await screen.findByText((said) => said.startsWith(`${line}The form cannot show expires_at`));
    expect(unshown.closest('[role="alert"]')).toBeNull();
    await seeAs('form');
    expect(screen.getByRole('alert')).toHaveTextContent(line);
    await write(JSON.stringify({ ...body, allowed_cache_controls: ['no-store'], allowed_tags: [] }));
    await seeAs('form');
    expect(within(form).getByText('allowed_cache_controls', { selector: '.json-only code' })).toBeInTheDocument();
    expect(within(form).getByRole('button', { name: say('kit.editJson') })).toBeInTheDocument();
    expect(keyField(form, 'fields.name')).toHaveValue(name);
    await userEvent.type(keyField(form, 'fields.name'), '-2');
    const sent = watchKeys();
    await makeKey(form);
    await shownSecret();
    expect(sent.map((one) => one.body)).toEqual([{ ...body, name: `${name}-2`, allowed_cache_controls: ['no-store'] }]);
  });

  it('pages_tenancy::a_retry_after_a_lost_reply_says_so', async () => {
    const { form, gateway } = await newKey('org_admin');
    const name = `lost-${crypto.randomUUID()}`;
    await userEvent.type(keyField(form, 'fields.name'), name);
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.org_admin.team_id);
    const live = runtime.fetch;
    let made: { key_id: string } | undefined;
    runtime.fetch = async (input, init) => {
      const reply = await live(input, init);
      if (made !== undefined || init?.method !== 'POST' || new URL(String(input)).pathname !== '/admin/v1/keys') return reply;
      made = (await reply.json()) as { key_id: string };
      throw new TypeError('the connection was lost');
    };
    const sent = watchKeys();
    await makeKey(form);
    await within(form).findByText(say('shell.failed'));
    expect(keyField(form, 'fields.name')).toHaveValue(name);
    await makeKey(form);
    await within(form).findByText(say('create_key.already'));
    expect(within(form).getByRole('link', { name: say('create_key.open') })).toHaveAttribute('href', `/api-keys?open=${made?.key_id ?? ''}`);
    // Another key is another request.
    await userEvent.type(keyField(form, 'fields.name'), '-2');
    expect(within(form).queryByText(say('create_key.already'))).toBeNull();
    await makeKey(form);
    await shownSecret();
    const [first, second, third] = sent.map((one) => one.idempotency);
    expect(first).toBeTruthy();
    expect(second).toBe(first);
    expect(third).not.toBe(first);
  });

  it('pages_tenancy::a_limit_wider_than_the_team_is_explained', async () => {
    let team = '';
    const { form } = await newKey('org_admin', async ({ org_admin }) => {
      team = await newTeam(org_admin.org_id, { limit_policy: { budget: { hard_limit: '5', period: 'month' } } });
    });
    await userEvent.type(keyField(form, 'fields.name'), 'too-wide');
    await userEvent.type(keyField(form, 'fields.team_id'), team);
    await userEvent.click(within(form).getByText(say('create_key.limits')));
    const budget = keyField(form, 'create_key.limits.hard_limit');
    await userEvent.type(budget, 'much');
    await makeKey(form);
    expect(budget).toHaveAccessibleDescription(expect.stringContaining(say('create_key.wrong.amount')));
    await userEvent.clear(budget);
    await userEvent.type(budget, '50');
    await makeKey(form);
    await within(form).findByText(say('create_key.wider'));
    expect(budget).toHaveValue('50');
    await userEvent.clear(budget);
    await userEvent.type(budget, '5');
    await makeKey(form);
    await shownSecret();
  });

  it('pages_tenancy::the_card_says_what_is_left_of_the_team', async () => {
    const balance = { resource_kind: null, resource_id: null, scope_type: 'team', adjustments: '0', reserved: '0', soft_limit: null };
    const { form, gateway } = await newKey('org_admin', async () => {
      stubRows('/admin/v1/budget-balances', [
        { ...balance, period: 'month', hard_limit: '500', settled: '462' },
        { ...balance, period: 'day', hard_limit: '900', settled: '1' },
      ]);
    });
    const card = screen.getByRole('complementary', { name: say('create_key.card') });
    expect(within(card).queryByRole('progressbar')).toBeNull();
    await userEvent.type(keyField(form, 'fields.team_id'), gateway.org_admin.team_id);
    const bar = await within(card).findByRole('progressbar', { name: say('create_key.card.budget') });
    expect(bar).toHaveAttribute('data-level', 'warning');
    expect(card).toHaveTextContent('$462.00 of $500.00');
    expect(card).toHaveTextContent('$38.00 left this month');
  });
});
