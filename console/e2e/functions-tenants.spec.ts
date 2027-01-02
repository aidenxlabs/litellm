import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  chat,
  chatIs,
  done,
  everyItem,
  idsOf,
  keyRow,
  lacking,
  limitMember,
  mailServer,
  makeKey,
  makeModel,
  people,
  proves,
  refused,
  row,
  rows,
  send,
  sessionOf,
  settled,
  standIn,
  steady,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { FunctionSeed, Mail, Model, Reply, Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  addNames,
  cardFigures,
  choose,
  directoryOf,
  everyRow,
  fieldOf,
  filterBy,
  formOf,
  lineOf,
  openCreate,
  openRow,
  openSection,
  press,
  rowAction,
  rowButton,
  saved,
  searchFor,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';
import type { Written } from './support/pages';

const ORGS = '/admin/v1/organizations';
const TEAMS = '/admin/v1/teams';
const USERS = '/admin/v1/users';
const KEYS = '/admin/v1/keys';
const INVITATIONS = '/admin/v1/invitations';
const DEFAULTS = '/admin/v1/tenant-defaults';

type PageId = 'organizations' | 'teams' | 'users';

/** Section `fn` of page `id`, read anew by whoever is signed in. */
async function open(page: Page, id: PageId, fn: string): Promise<Locator> {
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, fn);
}

type Who = 'admin' | 'platform_viewer' | 'billing_admin' | 'org_admin' | 'team_admin' | 'member' | 'viewer' | 'dual' | 'bare';
const credentialsOf = (name: Who): Credentials => (people() satisfies FunctionSeed)[name];

/** Has each of `names` ask beside the page; a failure says whose it is. */
async function each(names: readonly Who[], ask: (as: APIRequestContext, name: Who) => Promise<void>): Promise<void> {
  for (const name of names) await test.step(name, async () => ask(await sessionOf(credentialsOf(name)), name));
}

/** Page `id` says to each of `names` that it is not for them. */
async function closedTo(page: Page, id: PageId, ...names: Who[]): Promise<void> {
  for (const name of names) {
    await become(page, credentialsOf(name));
    await page.goto(consoleUrl(`/${id}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), name).toBeVisible();
  }
}

const buttonOf = (place: Locator, action: string): Locator =>
  place.getByRole('button', { name: text(`actions.${action}`), exact: true });

/** The boxes and buttons that write something in `section` or beside the title of its page. */
const writesOf = (section: Locator, action: string): Locator =>
  buttonOf(section, action).or(buttonOf(section.page().getByRole('main'), action));

/** Presses `press`, by which nothing may be written. */
async function writesNothing(page: Page, press: () => Promise<unknown>): Promise<void> {
  const sent: string[] = [];
  const note = (asked: { method: () => string; url: () => string }) => {
    if (asked.method() !== 'GET') sent.push(`${asked.method()} ${asked.url()}`);
  };
  page.on('request', note);
  await press();
  // The page reads something of its own after what it would have sent.
  await page.reload();
  page.off('request', note);
  expect(sent).toEqual([]);
}

const isLive = (one: Row): boolean => one['deleted_at'] === null;
const orgRow = (id: string): Promise<Row> => row('organizations', { id: uuid(id) });
const teamRow = (id: string): Promise<Row> => row('teams', { id: uuid(id) });
const userRow = (id: string): Promise<Row> => row('users', { id: uuid(id) });

/** Changes what is at `path`, as it stands now. */
async function change(as: APIRequestContext, path: string, body: Row): Promise<void> {
  const { version } = await done(as, 'GET', path);
  await done(as, 'PATCH', path, { version, body });
}

/** Gives what is at `path` the limit `policy`; null takes every limit away. */
async function limit(as: APIRequestContext, path: string, policy: Row | null): Promise<void> {
  const { version } = await done(as, 'GET', path);
  await done(as, 'PUT', `${path}/limit-policy`, { version, body: { policy } });
}

const makeOrg = async (admin: APIRequestContext, name: string): Promise<string> =>
  (await done(admin, 'POST', ORGS, { body: { name } })).id as string;
const makeTeam = async (as: APIRequestContext, org_id: string, name: string, more: Row = {}): Promise<string> =>
  (await done(as, 'POST', TEAMS, { body: { org_id, name, ...more } })).id as string;
const makeUser = async (admin: APIRequestContext, name: string, more: Row = {}): Promise<string> =>
  (await done(admin, 'POST', USERS, { body: { email: `${name}@tenants.test`, ...more } })).id as string;

/** Lets organization `org` call the `models`, which belong to the platform. */
async function granted(admin: APIRequestContext, org: string, ...models: Model[]): Promise<void> {
  for (const { group } of models) {
    await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: org, model_group_id: group } });
  }
}

interface Staff {
  user: string;
  membership: string;
  id: string;
  secret: string;
}

/** Somebody new called `name` in `team`, with a key of theirs. */
async function staff(admin: APIRequestContext, team: string, name: string): Promise<Staff> {
  const user = await makeUser(admin, name);
  const { id: membership } = await done(admin, 'POST', `${TEAMS}/${team}/members`, { body: { user_id: user, role: 'member' } });
  const key = await makeKey(admin, name, { team_id: team, owner: { user_id: user } });
  return { user, membership, ...key };
}

/** Asks until the answer has `status`, once what was changed is in effect; that answer. */
async function until(status: number, ask: () => Promise<Reply>): Promise<Reply> {
  await settled();
  let last: Reply | undefined;
  await expect
    .poll(async () => {
      last = await ask();
      return last.status;
    })
    .toBe(status);
  if (last === undefined) throw new Error('nothing was asked');
  return last;
}

/** Three requests in a row: how each was answered, by its status or by the code it was refused with. */
async function thrice(secret: string, model: string): Promise<unknown[]> {
  const answers: unknown[] = [];
  for (let n = 0; n < 3; n += 1) {
    const { status, body } = await chat(secret, model);
    answers.push(status === 200 ? 200 : body.error.code);
  }
  return answers;
}

/** Requests until the budget is used up, each of them small enough to be asked for. */
const untilSpent = (secret: string, model: string): Promise<void> =>
  expect
    .poll(async () => {
      const { status, body } = await chat(secret, model, { max_tokens: 100 });
      return [status, body.error?.code];
    })
    .toEqual([402, 'budget_exceeded']);

/** Waits until key `id` has paid for `n` requests: what is still being settled keeps its team from going. */
const paid = (id: string, n: number): Promise<void> =>
  expect.poll(async () => (await rows('spend_events', { key_id: uuid(id) })).length).toBeGreaterThanOrEqual(n);

/** Adds `names` to the entries of the field `name`, and closes the list of names: it stays open for another
 * one, over what stands below it. */
async function adds(form: Locator, name: string, ...names: string[]): Promise<void> {
  const label = text(`fields.${name}`);
  await addNames(form, label, ...names);
  await form.getByRole('combobox', { name: label, exact: true }).press('Escape');
}

/** Lists what is found for `words` in the list of `path` in `section`. */
const lookFor = (section: Locator, path: string, words: string): Promise<string[]> =>
  everyRow(section, path, () => searchFor(section, words));

/** Opens the details of row `id` of the list in `section`; what they say, once they are read. */
async function detailsOf(section: Locator, id: string): Promise<Awaited<ReturnType<typeof cardFigures>>> {
  const details = await openRow(section, id);
  await expect(details.getByText(text('columns.version'), { exact: true }).first()).toBeVisible();
  return cardFigures(details);
}

const CONFLICT = text('shell.conflict');
const REFUSED = text('shell.refused');
const ORGANIZATION = text('objects.org');
const TEAM = text('objects.team');
const USER = text('objects.user');

const ORG_CRUD = 'organizations/crud';

/** What organization `org` may do, on the page: it is asked for once, above all of the forms. */
async function limitsOf(page: Page, org: string): Promise<Locator> {
  const section = await open(page, 'organizations', 'models_limits_object_permissions');
  await choose(section, ORGANIZATION, org);
  return section;
}

proves(ORG_CRUD, 'an_organization_is_made_renamed_and_deleted_with_its_keys', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'org-made-model');
  await signIn(page, people().admin);
  let section = await open(page, 'organizations', 'crud');
  expect(await rows('organizations', { name: 'org-made' })).toEqual([]);
  const panel = await openCreate(section);
  await fieldOf(panel, 'name').fill('org-made');
  const made = await wrote(page, ORGS, () => press(panel, 'create'));
  expect([made.sent, made.status]).toEqual([{ name: 'org-made' }, 201]);
  const id = made.body.id as string;
  const stored = await orgRow(id);
  expect(stored).toMatchObject({ name: 'org-made', allowed_models: [], limit_policy: null, is_system: false, deleted_at: null });
  section = await open(page, 'organizations', 'crud');
  await turnToRow(section, id);
  await expect(lineOf(section, id)).toContainText('org-made');

  await granted(admin, id, model);
  const team = await makeTeam(admin, id, 'org-made-team');
  const key = await staff(admin, team, 'org-made-member');
  await chatIs(key.secret, model.name, 200);
  await paid(key.id, 1);

  const form = formOf(await limitsOf(page, id), 'save');
  await fieldOf(form, 'name').fill('org-renamed');
  const renamed = await wrote(page, `${ORGS}/${id}`, () => press(form, 'save'));
  expect([renamed.sent, renamed.status]).toEqual([{ name: 'org-renamed' }, 200]);
  const after = await orgRow(id);
  expect(steady(after)).toEqual({ ...steady(stored), name: 'org-renamed' });
  expect(after['version']).toBe(Number(stored['version']) + 1);
  await chatIs(key.secret, model.name, 200);

  // A team of its own keeps it: nothing is deleted along that was not named.
  section = await open(page, 'organizations', 'crud');
  await turnToRow(section, id);
  await expect(lineOf(section, id)).toContainText('org-renamed');
  await unchanged('organizations', { id: uuid(id) }, async () => {
    const kept = await wrote(page, `${ORGS}/${id}`, () => act(section, 'delete', id));
    expect([kept.status, kept.body.error.code]).toEqual([409, 'cascade_conflict']);
  });
  await lacking('D55', /element\(s\) not found/, () =>
    expect(section.getByRole('alert').filter({ hasText: /team/i })).toBeVisible({ timeout: 3_000 }),
  );
  await chatIs(key.secret, model.name, 200);
  await paid(key.id, 3);

  const teams = await open(page, 'teams', 'crud');
  const gone = await wrote(page, `${TEAMS}/${team}`, () => act(teams, 'delete_revoke_keys', team));
  expect([gone.status, gone.body.revoked_keys]).toEqual([200, 1]);
  await until(401, () => chat(key.secret, model.name));
  section = await open(page, 'organizations', 'crud');
  expect((await wrote(page, `${ORGS}/${id}`, () => act(section, 'delete', id))).status).toBe(200);
  await expect(lineOf(section, id)).toHaveCount(0);
  expect((await orgRow(id))['deleted_at']).not.toBeNull();
  await refused(admin, 'GET', `${ORGS}/${id}`, 404, 'not_found');

  // The name is free again, and the key of the one before does not come back with it.
  const again = await makeOrg(admin, 'org-renamed');
  expect(again).not.toBe(id);
  await granted(admin, again, model);
  await makeTeam(admin, again, 'org-made-team');
  await until(401, () => chat(key.secret, model.name));
});

proves(ORG_CRUD, 'only_the_platform_makes_and_deletes_organizations', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const { org_id } = who.org_admin;
  const path = `${ORGS}/${org_id}`;
  const stored = await orgRow(org_id);
  const version = stored['version'];
  await unchanged('organizations', {}, async () => {
    await each(['org_admin', 'platform_viewer', 'team_admin', 'viewer', 'member', 'billing_admin'], async (as, name) => {
      await refused(as, 'POST', ORGS, 403, 'forbidden', { body: { name: 'org-refused' } });
      await refused(as, 'DELETE', path, 403, 'forbidden');
      if (name !== 'org_admin') await refused(as, 'PATCH', path, 403, 'forbidden', { version, body: { name: 'org-refused' } });
    });
    const admin = await sessionOf(who.admin);
    await refused(admin, 'PATCH', path, 428, 'precondition_required', { body: { name: 'org-refused' } });
    await refused(admin, 'PATCH', path, 409, 'version_conflict', { version: Number(version) + 1, body: { name: 'org-refused' } });
    await refused(admin, 'POST', ORGS, 409, 'conflict', { body: { name: stored['name'] } });
    await refused(admin, 'POST', ORGS, 400, 'invalid_request', { body: { name: '' } });
  });
  await each(['team_admin', 'member', 'billing_admin'], (as) => refused(as, 'GET', path, 404, 'not_found'));
  const all = idsOf((await rows('organizations')).filter(isLive));
  await each(['admin', 'platform_viewer'], async (as) => {
    expect((await everyItem(as, ORGS)).map(({ id }) => id as string).sort()).toEqual(all);
  });
  await each(['org_admin'], async (as) => {
    expect((await everyItem(as, ORGS)).map(({ id }) => id as string)).toEqual([org_id]);
    // The name is all they may change of it.
    await change(as, path, { name: 'org-named-by-its-own' });
    expect(steady(await orgRow(org_id))).toEqual({ ...steady(stored), name: 'org-named-by-its-own' });
    await change(as, path, { name: stored['name'] });
  });

  // An organization without a name is not even asked for.
  await signIn(page, who.admin);
  let section = await open(page, 'organizations', 'crud');
  const panel = await openCreate(section);
  await unchanged('organizations', {}, () => writesNothing(page, () => press(panel, 'create')));

  await become(page, who.platform_viewer);
  section = await open(page, 'organizations', 'crud');
  await turnToRow(section, org_id);
  await expect(writesOf(section, 'create')).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), org_id)).toHaveCount(0);
  await become(page, who.org_admin);
  section = await open(page, 'organizations', 'crud');
  await turnToRow(section, org_id);
  await expect(writesOf(section, 'create')).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), org_id)).toHaveCount(0);
  const settings = await open(page, 'organizations', 'models_limits_object_permissions');
  await expect(formOf(settings, 'set_limit_policy')).toBeVisible();
  await lacking('D64', /element\(s\) not found/, () => expect(fieldOf(settings, 'name')).toBeVisible({ timeout: 3_000 }));
  await closedTo(page, 'organizations', 'team_admin', 'member', 'billing_admin');
});

const ORG_MEMBERS = 'organizations/members_add_remove_role';
const idOf = async (who: Credentials): Promise<string> => ulid(String((await row('users', { email: who.email }))['id']));

proves(ORG_MEMBERS, 'an_administrator_of_an_organization_is_made_and_unmade', async (page) => {
  test.setTimeout(120_000);
  const { org_id, team_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'org-member-model');
  const user = await idOf(people().bare);
  const own = await sessionOf(people().bare);
  const past = (await rows('past_memberships', { user_id: uuid(user) })).length;
  await refused(own, 'GET', `${ORGS}/${org_id}`, 404, 'not_found');
  await refused(own, 'POST', TEAMS, 403, 'forbidden', { body: { org_id, name: 'org-member-team' } });

  await signIn(page, people().admin);
  let section = await open(page, 'organizations', 'members_add_remove_role');
  await choose(section, ORGANIZATION, org_id);
  const panel = await openCreate(section);
  await fieldOf(panel, 'user_id').fill(user);
  await fieldOf(panel, 'role').selectOption('org_admin');
  const members = `${ORGS}/${org_id}/members`;
  const added = await wrote(page, members, () => press(panel, 'create'));
  expect([added.sent, added.status]).toEqual([{ user_id: user, role: 'org_admin' }, 201]);
  const id = added.body.id as string;
  expect(await row('memberships', { id: uuid(id) })).toMatchObject({
    user_id: uuid(user),
    org_id: uuid(org_id),
    team_id: null,
    project_id: null,
    role: 'org_admin',
  });
  section = await open(page, 'organizations', 'members_add_remove_role');
  await choose(section, ORGANIZATION, org_id);
  await turnToRow(section, id);
  await expect(lineOf(section, id)).toContainText(text('options.role.org_admin'));

  await until(200, () => send(own, 'GET', `${ORGS}/${org_id}`));
  const team = await makeTeam(own, org_id, 'org-member-team');
  await done(own, 'DELETE', `${TEAMS}/${team}`);
  const key = await makeKey(admin, 'org-member-key', { team_id, owner: { user_id: user } });
  await chatIs(key.secret, model.name, 200);

  const removed = await wrote(page, `${members}/${id}`, () => act(section, 'delete', id));
  expect([removed.status, removed.body.revoked_keys]).toEqual([200, 1]);
  await expect(lineOf(section, id)).toHaveCount(0);
  expect(await rows('memberships', { user_id: uuid(user) })).toEqual([]);
  expect((await rows('past_memberships', { user_id: uuid(user) })).length).toBe(past + 1);
  await until(404, () => send(own, 'GET', `${ORGS}/${org_id}`));
  await until(401, () => chat(key.secret, model.name));
});

proves(ORG_MEMBERS, 'an_email_of_nobody_makes_a_user_first', async (page) => {
  const { org_id } = people().org_admin;
  const email = 'org-by-email@tenants.test';
  await signIn(page, people().admin);
  let section = await open(page, 'organizations', 'members_add_remove_role');
  await choose(section, ORGANIZATION, org_id);
  let panel = await openCreate(section);
  await expect(panel.getByText(text('kit.byEmail'), { exact: true })).toBeVisible();
  expect(await rows('users', { email })).toEqual([]);
  await fieldOf(panel, 'user_id').fill(email);
  await fieldOf(panel, 'role').selectOption('org_admin');
  const added = await wrote(page, `${ORGS}/${org_id}/members`, () => press(panel, 'create'));
  const user = await row('users', { email });
  expect(user).toMatchObject({ status: 'active', platform_role: null, deleted_at: null });
  expect([added.sent, added.status]).toEqual([{ user_id: ulid(String(user['id'])), role: 'org_admin' }, 201]);
  expect(await rows('memberships', { user_id: user['id'], org_id: uuid(org_id), role: 'org_admin' })).toHaveLength(1);

  // Who may not make users may only choose one that is there.
  await become(page, people().org_admin);
  section = await open(page, 'organizations', 'members_add_remove_role');
  panel = await openCreate(section);
  await expect(fieldOf(panel, 'user_id')).toBeVisible();
  await expect(panel.getByText(text('kit.byEmail'), { exact: true })).toHaveCount(0);
});

proves(ORG_MEMBERS, 'a_membership_is_only_changed_by_who_stands_above_it', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_id, user_id } = who.org_admin;
  const members = `${ORGS}/${org_id}/members`;
  const admin = await sessionOf(who.admin);
  const above = await done(admin, 'POST', members, { body: { user_id: await idOf(who.admin), role: 'org_admin' } });
  const own = await row('memberships', { user_id: uuid(user_id), org_id: uuid(org_id), team_id: null });
  const nobody = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
  const body = { user_id: await idOf(who.bare), role: 'org_admin' };
  await unchanged('memberships', { org_id: uuid(org_id) }, async () => {
    await each(['team_admin', 'platform_viewer', 'viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'POST', members, 403, 'forbidden', { body });
      await refused(as, 'DELETE', `${members}/${ulid(String(own['id']))}`, 403, 'forbidden');
    });
    const as = await sessionOf(who.org_admin);
    await refused(as, 'DELETE', `${members}/${above.id}`, 403, 'forbidden');
    await refused(as, 'POST', members, 403, 'forbidden', { body: { user_id: nobody, role: 'org_admin' } });
    await refused(admin, 'POST', members, 404, 'not_found', { body: { user_id: nobody, role: 'org_admin' } });
    await refused(admin, 'POST', members, 409, 'conflict', { body: { user_id, role: 'org_admin' } });
    const path = `${members}/${ulid(String(own['id']))}`;
    await refused(admin, 'PATCH', path, 409, 'version_conflict', { version: Number(own['version']) + 1, body: { role: 'org_admin' } });
  });
  await refused(await sessionOf(who.org_admin), 'POST', USERS, 403, 'forbidden', { body: { email: 'org-refused@tenants.test' } });

  // Everybody in the organization is listed, and the one role that is offered fits none of them.
  const lower = ulid(String((await row('memberships', { user_id: uuid(who.member.user_id), org_id: uuid(org_id) }))['id']));
  await signIn(page, who.admin);
  const section = await open(page, 'organizations', 'members_add_remove_role');
  await choose(section, ORGANIZATION, org_id);
  const form = formOf(await openRow(section, lower), 'set_role');
  await fieldOf(form, 'role').selectOption('org_admin');
  await unchanged('memberships', { org_id: uuid(org_id) }, async () => {
    const said = await wrote(page, `${members}/${lower}`, () => press(form, 'set_role'));
    expect([said.sent, said.status]).toEqual([{ role: 'org_admin' }, 403]);
  });
  await lacking('D35', /element\(s\) not found/, () =>
    expect(form.getByRole('status').filter({ hasText: text('kit.saved') })).toBeVisible({ timeout: 3_000 }),
  );
  await done(admin, 'DELETE', `${members}/${above.id}`);
});

const ORG_LIMITS = 'organizations/models_limits_object_permissions';

/** An organization `name` that may call `models`, with one team and somebody in it. */
async function company(admin: APIRequestContext, name: string, ...models: Model[]): Promise<Staff & { org: string; team: string }> {
  const org = await makeOrg(admin, name);
  await granted(admin, org, ...models);
  const team = await makeTeam(admin, org, `${name}-team`);
  return { org, team, ...(await staff(admin, team, `${name}-member`)) };
}

proves(ORG_LIMITS, 'an_organization_calls_the_models_it_is_allowed', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const [one, two] = [await makeModel(admin, 'org-allowed-one'), await makeModel(admin, 'org-allowed-two')];
  const { org, secret } = await company(admin, 'org-allowed', one, two);
  const path = `${ORGS}/${org}`;
  await chatIs(secret, two.name, 200);
  const stored = await orgRow(org);

  await signIn(page, people().admin);
  const form = formOf(await limitsOf(page, org), 'save');
  const save = () => press(form, 'save');
  await adds(form, 'allowed_models', one.name);
  let reply = await wrote(page, path, save);
  expect([reply.sent, reply.status]).toEqual([{ allowed_models: [one.name] }, 200]);
  expect(steady(await orgRow(org))).toEqual({ ...steady(stored), allowed_models: [one.name] });
  await chatIs(secret, two.name, 404, 'model_not_found');
  await chatIs(secret, one.name, 200);
  await adds(form, 'allowed_models', one.name, two.name);
  reply = await wrote(page, path, save);
  expect(reply.sent).toEqual({ allowed_models: [one.name, two.name] });
  await chatIs(secret, two.name, 200);

  // Once there are any, no form takes the last of them away again.
  await save();
  await lacking('D50', /Received[\s\S]*org-allowed-one/, () =>
    expect.poll(async () => (await orgRow(org))['allowed_models'], { timeout: 3_000 }).toEqual([]),
  );
  await change(admin, path, { allowed_models: [one.name] });
  await chatIs(secret, two.name, 404, 'model_not_found');
  await change(admin, path, { allowed_models: [] });
  await chatIs(secret, two.name, 200);
});

proves(ORG_LIMITS, 'new_end_users_are_refused_at_the_cap', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'org-capped-model');
  const { org, secret } = await company(admin, 'org-capped', model);
  const by = (user: string) => () => chat(secret, model.name, { user });
  await until(200, by('capped-1'));
  await signIn(page, people().admin);
  const form = formOf(await limitsOf(page, org), 'save');
  const cap = async (n: number) => {
    await fieldOf(form, 'end_user_cap').fill(String(n));
    const reply = await wrote(page, `${ORGS}/${org}`, () => press(form, 'save'));
    expect([reply.sent, reply.status]).toEqual([{ end_user_cap: n }, 200]);
    expect(await orgRow(org)).toMatchObject({ end_user_cap: n });
  };
  await cap(1);
  expect((await until(403, by('capped-2'))).body.error.code).toBe('end_user_capacity_exceeded');
  // Who was there before still is.
  await until(200, by('capped-1'));
  await cap(2);
  await until(200, by('capped-2'));
  await refused(admin, 'PATCH', `${ORGS}/${org}`, 400, 'invalid_request', {
    version: (await orgRow(org))['version'],
    body: { end_user_cap: -1 },
  });
});

proves(ORG_LIMITS, 'the_limits_of_an_organization_hold_until_they_are_removed', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'org-limited-model');
  const { org, secret } = await company(admin, 'org-limited', model);
  await chatIs(secret, model.name, 200);
  expect(await thrice(secret, model.name)).toEqual([200, 200, 200]);
  await signIn(page, people().admin);
  const form = formOf(await limitsOf(page, org), 'set_limit_policy');
  const set = async (fill: () => Promise<void>) => {
    await fill();
    const reply = await wrote(page, `${ORGS}/${org}/limit-policy`, () => press(form, 'set_limit_policy'));
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    await settled();
    return (await orgRow(org))['limit_policy'];
  };
  const removed = () => set(() => form.getByLabel(text('limits.removeAll'), { exact: true }).check());

  const rated = await set(() => form.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('1'));
  expect(rated).toMatchObject({ rate: { rpm: 1 } });
  expect(await thrice(secret, model.name)).toContain('rate_limited');
  expect(await removed()).toBeNull();
  await expect.poll(() => thrice(secret, model.name)).toEqual([200, 200, 200]);

  const budget = await set(() => form.getByLabel(text('create_key.limits.hard_limit'), { exact: true }).fill('0.005'));
  expect(Number((budget as { budget: { hard_limit: string } }).budget.hard_limit)).toBe(0.005);
  await untilSpent(secret, model.name);
  expect(await removed()).toBeNull();
  await chatIs(secret, model.name, 200);

  // More to warn at than there is to spend is no limit.
  await form.getByLabel(text('create_key.limits.hard_limit'), { exact: true }).fill('1');
  const warn = form.getByLabel(text('create_key.limits.soft_limit'), { exact: true });
  await warn.fill('2');
  expect(await warn.evaluate((input: HTMLInputElement) => input.validationMessage)).toBe(text('create_key.wrong.soft_limit'));
  await unchanged('organizations', { id: uuid(org) }, async () => {
    await writesNothing(page, () => press(form, 'set_limit_policy'));
    const policy = { budget: { hard_limit: '1', soft_limit: '2', period: 'month' } };
    const { version } = await orgRow(org);
    await refused(admin, 'PUT', `${ORGS}/${org}/limit-policy`, 400, 'invalid_request', { version, body: { policy } });
  });
});

proves(ORG_LIMITS, 'only_the_platform_changes_what_an_organization_may_do', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const { org_id } = who.org_admin;
  const path = `${ORGS}/${org_id}`;
  const { version } = await orgRow(org_id);
  const policy = { rate: { rpm: 1 } };
  await unchanged('organizations', { id: uuid(org_id) }, async () => {
    await each(['org_admin', 'platform_viewer', 'team_admin', 'viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'PATCH', path, 403, 'forbidden', { version, body: { allowed_models: ['gpt-4o'] } });
      await refused(as, 'PUT', `${path}/limit-policy`, 403, 'forbidden', { version, body: { policy } });
    });
    const admin = await sessionOf(who.admin);
    await refused(admin, 'PUT', `${path}/limit-policy`, 428, 'precondition_required', { body: { policy } });
    await refused(admin, 'PUT', `${path}/limit-policy`, 409, 'version_conflict', { version: Number(version) + 1, body: { policy } });
    await refused(admin, 'PATCH', `${ORGS}/01ARZ3NDEKTSV4RRFFQ69G5FAV`, 404, 'not_found', { version: 1, body: { end_user_cap: 5 } });

    // Their administrator is shown a form of which nothing comes, and which asks by itself for the organization.
    await signIn(page, who.org_admin);
    const section = await open(page, 'organizations', 'models_limits_object_permissions');
    const form = formOf(section, 'set_limit_policy');
    await expect(formOf(section, 'save')).toHaveCount(0);
    await form.getByLabel(ORGANIZATION, { exact: true }).fill(org_id);
    await form.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('1');
    const said = await wrote(page, `${path}/limit-policy`, () => press(form, 'set_limit_policy'));
    expect(said.status).toBe(403);
    await expect(form.getByRole('alert')).toHaveText(REFUSED);
    // What was typed is still there.
    await expect(form.getByLabel(text('create_key.limits.rpm'), { exact: true })).toHaveValue('1');
    await lacking('D63', /toHaveCount[\s\S]*Received: +1/, () => expect(form).toHaveCount(0, { timeout: 3_000 }));
  });
  await become(page, who.platform_viewer);
  await page.goto(consoleUrl('/organizations'));
  await openSection(page, 'organizations', 'teams_under_org');
  // A section of forms has nothing for who may send none of them.
  const name = text('pages.organizations.models_limits_object_permissions');
  await expect(directoryOf(page).getByRole('link', { name, exact: true })).toHaveCount(0);
});

const ORG_TEAMS = 'organizations/teams_under_org';

proves(ORG_TEAMS, 'the_teams_of_an_organization_are_those_of_the_database', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const org = await makeOrg(admin, 'org-of-teams');
  const teams: string[] = [];
  for (let n = 0; n < 60; n += 1) teams.push(await makeTeam(admin, org, `under-${String(n).padStart(2, '0')}`));
  const [blocked = '', gone = ''] = teams;
  await done(admin, 'POST', `${TEAMS}/${blocked}/block`, { version: 1 });
  await done(admin, 'DELETE', `${TEAMS}/${gone}`);
  const due = idsOf((await rows('teams', { org_id: uuid(org) })).filter(isLive));
  expect(due).toHaveLength(60);
  const asked = await everyItem(await sessionOf(people().platform_viewer), `${TEAMS}?org_id=${org}`);
  const held = new Map((await rows('teams', { org_id: uuid(org) })).map((one) => [ulid(String(one['id'])), one]));
  expect(asked.map(({ id, name, blocked, version }) => ({ id, name, blocked, version }))).toEqual(
    asked.map(({ id }) => ({ id, name: held.get(id)?.['name'], blocked: held.get(id)?.['blocked'], version: held.get(id)?.['version'] })),
  );
  expect(asked.filter(({ blocked: is }) => is === true).map(({ id }) => id)).toEqual([blocked]);

  await signIn(page, people().platform_viewer);
  const section = await open(page, 'organizations', 'teams_under_org');
  await choose(section, ORGANIZATION, people().other_org.org_id);
  const ids = await everyRow(section, TEAMS, () => choose(section, ORGANIZATION, org));
  expect(ids.sort()).toEqual(due);
  await choose(section, ORGANIZATION, people().other_org.org_id);
  await turnToRow(section, people().other_org.team_id);
  await choose(section, ORGANIZATION, org);
  await turnToRow(section, blocked);
  await expect(lineOf(section, blocked)).toContainText('under-00');
  await expect(lineOf(section, blocked)).toContainText(text('kit.yes'));
  const shown = await detailsOf(section, blocked);
  const valueOf = (column: string) => shown.find((cell) => cell.column === column)?.value;
  expect([valueOf(text('columns.name')), valueOf(text('columns.version'))]).toEqual(['under-00', String((await teamRow(blocked))['version'])]);
});

proves(ORG_TEAMS, 'everyone_lists_the_teams_they_may_see', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const list = (org: string) => `${TEAMS}?org_id=${org}`;
  const idsFor = async (as: APIRequestContext, org: string) => (await everyItem(as, list(org))).map(({ id }) => id as string).sort();
  const inOrg = async (org: string) => idsOf((await rows('teams', { org_id: uuid(org) })).filter(isLive));
  const { org_id, team_id } = who.org_admin;
  await each(['admin', 'platform_viewer'], async (as) => {
    expect(await idsFor(as, org_id)).toEqual(await inOrg(org_id));
    expect(await idsFor(as, who.other_org.org_id)).toEqual(await inOrg(who.other_org.org_id));
  });
  await each(['org_admin'], async (as) => {
    expect(await idsFor(as, org_id)).toEqual(await inOrg(org_id));
    expect(await idsFor(as, who.other_org.org_id)).toEqual([]);
    await refused(as, 'GET', list('unheard-of'), 400, 'invalid_request');
  });
  await each(['team_admin'], async (as) => expect(await idsFor(as, org_id)).toEqual([team_id]));
  await each(['member', 'billing_admin'], async (as) => expect(await idsFor(as, org_id)).toEqual([]));

  // Their administrator is not asked which: there is one.
  await signIn(page, who.org_admin);
  const section = await open(page, 'organizations', 'teams_under_org');
  await turnToRow(section, team_id);
  await closedTo(page, 'organizations', 'member');
});

const TEAM_CRUD = 'teams/crud';

proves(TEAM_CRUD, 'a_team_is_made_and_changed', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'team-made-model');
  for (const name of ['team-tag-a', 'team-tag-b']) await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name } });
  await signIn(page, people().admin);
  let section = await open(page, 'teams', 'crud');
  const panel = await openCreate(section);
  await fieldOf(panel, 'org_id').fill(org_id);
  await fieldOf(panel, 'name').fill('team-made');
  await panel.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('100');
  await adds(panel, 'allowed_models', model.name);
  const made = await wrote(page, TEAMS, () => press(panel, 'create'));
  expect(made.status, JSON.stringify(made.body)).toBe(201);
  expect(made.sent).toMatchObject({ org_id, name: 'team-made', limit_policy: { rate: { rpm: 100 } }, allowed_models: [model.name] });
  const id = made.body.id as string;
  const stored = await teamRow(id);
  expect(stored).toMatchObject({
    org_id: uuid(org_id),
    name: 'team-made',
    allowed_models: [model.name],
    limit_policy: { rate: { rpm: 100 } },
    blocked: false,
    deleted_at: null,
    joinable: false,
  });

  section = await open(page, 'teams', 'crud');
  await lookFor(section, TEAMS, 'team-made');
  let form = formOf(await openRow(section, id), 'save');
  await expect(fieldOf(form, 'name')).toHaveValue('team-made');
  await fieldOf(form, 'name').fill('team-made-changed');
  await adds(form, 'allowed_tags', 'team-tag-a', 'team-tag-b');
  await adds(form, 'default_tags', 'team-tag-a');
  // Whatever else a team is bound to need not be there yet: a name is typed.
  for (const name of ['policies', 'allowed_prompts', 'allowed_plugins', 'allowed_search_tools']) {
    const box = form.getByRole('combobox', { name: text(`fields.${name}`), exact: true });
    await box.fill('team-bound');
    await box.press('Enter');
    await box.press('Escape');
  }
  await form.getByRole('checkbox', { name: text('options.allowed_harnesses.codex'), exact: true }).check();
  const reply = await wrote(page, `${TEAMS}/${id}`, () => press(form, 'save'));
  const changes = {
    name: 'team-made-changed',
    allowed_tags: ['team-tag-a', 'team-tag-b'],
    default_tags: ['team-tag-a'],
    policies: ['team-bound'],
    allowed_prompts: ['team-bound'],
    allowed_plugins: ['team-bound'],
    allowed_search_tools: ['team-bound'],
    allowed_harnesses: ['codex'],
  };
  expect([reply.sent, reply.status]).toEqual([changes, 200]);
  await saved(form);
  const after = await teamRow(id);
  expect(steady(after)).toEqual({ ...steady(stored), ...changes });
  expect(after['version']).toBe(Number(stored['version']) + 1);

  // What was saved elsewhere since the row was opened is not written over.
  await fieldOf(form, 'name').fill('team-too-late');
  await change(admin, `${TEAMS}/${id}`, { joinable: true });
  await unchanged('teams', { id: uuid(id) }, async () => {
    const late = await wrote(page, `${TEAMS}/${id}`, () => press(form, 'save'));
    expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
    await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toBeVisible();
  });
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(fieldOf(form, 'name')).toHaveValue('team-made-changed');

  section = await open(page, 'teams', 'crud');
  await lookFor(section, TEAMS, 'team-made-changed');
  await expect(lineOf(section, id)).toContainText('team-made-changed');
  form = formOf(await openRow(section, id), 'save');
  await expect(form.getByRole('checkbox', { name: text('options.allowed_harnesses.codex'), exact: true })).toBeChecked();
  await expect(form.getByRole('checkbox', { name: text('options.allowed_harnesses.pi'), exact: true })).not.toBeChecked();
  const tags = form.getByRole('list', { name: text('kit.entriesOf').replace('{{name}}', text('fields.allowed_tags')), exact: true });
  await expect(tags.getByRole('listitem')).toHaveCount(2);
});

proves(TEAM_CRUD, 'the_tags_of_a_team_decide_which_tags_a_request_may_have', async (page) => {
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  for (const name of ['tagged-a', 'tagged-b']) await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name } });
  const model = await makeModel(admin, 'team-tagged-model', undefined, { tags: ['tagged-a', 'tagged-b'] });
  const team = await makeTeam(admin, org_id, 'team-tagged', { allowed_models: [model.name] });
  await change(admin, `${TEAMS}/${team}`, { allowed_tags: ['tagged-a', 'tagged-b'] });
  const { secret } = await staff(admin, team, 'team-tagged-member');
  const tagged = (tag: string) => () =>
    call(secret, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: 'hello' }] }, { 'x-litellm-tags': tag });
  await until(200, tagged('tagged-b'));
  await signIn(page, people().admin);
  const save = async (pick: (form: Locator) => Promise<void>) => {
    const section = await open(page, 'teams', 'crud');
    await lookFor(section, TEAMS, 'team-tagged');
    const form = formOf(await openRow(section, team), 'save');
    await pick(form);
    expect((await wrote(page, `${TEAMS}/${team}`, () => press(form, 'save'))).status).toBe(200);
  };
  await save((form) => form.getByRole('button', { name: 'Remove tagged-b', exact: true }).click());
  expect(await teamRow(team)).toMatchObject({ allowed_tags: ['tagged-a'] });
  expect((await until(400, tagged('tagged-b'))).body.error.code).toBe('tag_not_allowed');
  await until(200, tagged('tagged-a'));
  await save((form) => adds(form, 'allowed_tags', 'tagged-b'));
  await until(200, tagged('tagged-b'));
  // A tag that neither the team nor the key names may not be sent at all.
  await change(admin, `${TEAMS}/${team}`, { allowed_tags: [] });
  expect((await until(400, tagged('tagged-b'))).body.error.code).toBe('tag_not_allowed');
});

proves(TEAM_CRUD, 'a_blocked_team_calls_nothing_and_a_limited_one_too_little', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'team-blocked-model');
  const [team, other] = [await makeTeam(admin, org_id, 'team-blocked'), await makeTeam(admin, org_id, 'team-unblocked')];
  const { secret } = await staff(admin, team, 'team-blocked-member');
  const beside = await staff(admin, other, 'team-unblocked-member');
  await chatIs(secret, model.name, 200);
  const stored = await teamRow(team);
  await signIn(page, people().org_admin);
  const section = await open(page, 'teams', 'crud');
  await lookFor(section, TEAMS, 'team-blocked');
  expect((await wrote(page, `${TEAMS}/${team}/block`, () => act(section, 'block', team, false))).status).toBe(200);
  expect(steady(await teamRow(team))).toEqual({ ...steady(stored), blocked: true });
  await expect(lineOf(section, team)).toContainText(text('kit.yes'));
  await chatIs(secret, model.name, 403, 'forbidden');
  await chatIs(beside.secret, model.name, 200);
  expect((await wrote(page, `${TEAMS}/${team}/unblock`, () => act(section, 'unblock', team, false))).status).toBe(200);
  expect(steady(await teamRow(team))).toEqual(steady(stored));
  await chatIs(secret, model.name, 200);

  expect(await thrice(secret, model.name)).toEqual([200, 200, 200]);
  const form = formOf(await openRow(section, team), 'replace_limit_policy');
  await form.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('1');
  const limited = await wrote(page, `${TEAMS}/${team}/limit-policy`, () => press(form, 'replace_limit_policy'));
  expect(limited.status, JSON.stringify(limited.body)).toBe(200);
  expect(await teamRow(team)).toMatchObject({ limit_policy: { rate: { rpm: 1 } } });
  await settled();
  expect(await thrice(secret, model.name)).toContain('rate_limited');
  expect(await thrice(beside.secret, model.name)).toEqual([200, 200, 200]);
  await form.getByLabel(text('limits.removeAll'), { exact: true }).check();
  const freed = await wrote(page, `${TEAMS}/${team}/limit-policy`, () => press(form, 'replace_limit_policy'));
  expect([freed.sent, freed.status]).toEqual([{ policy: null }, 200]);
  expect(await teamRow(team)).toMatchObject({ limit_policy: null });
  await settled();
  await expect.poll(() => thrice(secret, model.name)).toEqual([200, 200, 200]);
});

proves(TEAM_CRUD, 'a_team_with_keys_is_only_deleted_together_with_them', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'team-deleted-model');
  const team = await makeTeam(admin, org_id, 'team-deleted');
  const key = await staff(admin, team, 'team-deleted-member');
  await chatIs(key.secret, model.name, 200);
  await paid(key.id, 1);
  await signIn(page, people().org_admin);
  const section = await open(page, 'teams', 'crud');
  await lookFor(section, TEAMS, 'team-deleted');
  await unchanged('teams', { id: uuid(team) }, async () => {
    const kept = await wrote(page, `${TEAMS}/${team}`, async () => {
      const entry = (await rowAction(section, 'delete', team)).filter({ hasNotText: text('actions.delete_revoke_keys') });
      await entry.click();
      await page.getByRole('button', { name: text('dialog.confirm'), exact: true }).click();
    });
    expect([kept.status, kept.body.error.code]).toEqual([409, 'cascade_conflict']);
  });
  // The team did not change: it has keys, and nothing on the page says that they are why.
  await lacking('D55', /element\(s\) not found/, () =>
    expect(section.getByRole('alert').filter({ hasText: /key/i })).toBeVisible({ timeout: 3_000 }),
  );
  await chatIs(key.secret, model.name, 200);
  await paid(key.id, 2);
  const gone = await wrote(page, `${TEAMS}/${team}`, () => act(section, 'delete_revoke_keys', team));
  expect([gone.status, gone.body.revoked_keys]).toEqual([200, 1]);
  await expect(lineOf(section, team)).toHaveCount(0);
  expect((await teamRow(team))['deleted_at']).not.toBeNull();
  expect(await keyRow(key.id)).toMatchObject({ state: 'revoked' });
  await until(401, () => chat(key.secret, model.name));
  await refused(admin, 'GET', `${TEAMS}/${team}`, 404, 'not_found');
});

proves(TEAM_CRUD, 'only_administrators_of_the_organization_change_its_teams', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const { org_id, team_id } = who.org_admin;
  const path = `${TEAMS}/${team_id}`;
  const stored = await teamRow(team_id);
  const version = stored['version'];
  const body = { name: 'team-refused' };
  await unchanged('teams', {}, async () => {
    await each(['team_admin', 'viewer', 'platform_viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'POST', TEAMS, 403, 'forbidden', { body: { org_id, ...body } });
      await refused(as, 'PATCH', path, 403, 'forbidden', { version, body });
      await refused(as, 'POST', `${path}/block`, 403, 'forbidden', { version });
      await refused(as, 'PUT', `${path}/limit-policy`, 403, 'forbidden', { version, body: { policy: null } });
      await refused(as, 'DELETE', path, 403, 'forbidden');
    });
    const as = await sessionOf(who.org_admin);
    await refused(as, 'POST', TEAMS, 403, 'forbidden', { body: { org_id: who.other_org.org_id, ...body } });
    await refused(as, 'DELETE', `${TEAMS}/${who.other_org.team_id}`, 403, 'forbidden');
    const admin = await sessionOf(who.admin);
    await refused(admin, 'POST', TEAMS, 409, 'conflict', { body: { org_id, name: stored['name'] } });
    await refused(admin, 'PATCH', path, 428, 'precondition_required', { body });
    await refused(admin, 'PATCH', path, 409, 'version_conflict', { version: Number(version) + 1, body });
    await refused(admin, 'POST', `${path}/block`, 409, 'version_conflict', { version: Number(version) + 1 });
    const policy = { budget: { hard_limit: '1', soft_limit: '2', period: 'month' } };
    await refused(admin, 'PUT', `${path}/limit-policy`, 400, 'invalid_request', { version, body: { policy } });
  });
  // A team cannot be given more than its organization has.
  const admin = await sessionOf(who.admin);
  const org = await makeOrg(admin, 'team-limited-org');
  await limit(admin, `${ORGS}/${org}`, { budget: { hard_limit: '1', period: 'month' } });
  const above = { org_id: org, name: 'team-above', limit_policy: { budget: { hard_limit: '2', period: 'month' } } };
  await unchanged('teams', { org_id: uuid(org) }, () => refused(admin, 'POST', TEAMS, 400, 'invalid_request', { body: above }));
  await each(['member', 'billing_admin'], (as) => refused(as, 'GET', path, 404, 'not_found'));

  for (const name of ['team_admin', 'viewer', 'platform_viewer'] as const) {
    await become(page, who[name]);
    const section = await open(page, 'teams', 'crud');
    await turnToRow(section, team_id);
    await expect(writesOf(section, 'create'), name).toHaveCount(0);
    await expect(rowButton(section, text('kit.actions'), team_id), name).toHaveCount(0);
    const details = await openRow(section, team_id);
    await expect(details.getByText(text('columns.version'), { exact: true }).first()).toBeVisible();
    await expect(formOf(details, 'save'), name).toHaveCount(0);
    await expect(formOf(details, 'replace_limit_policy'), name).toHaveCount(0);
  }
  await closedTo(page, 'teams', 'member', 'billing_admin');
});

const TEAM_MEMBERS = 'teams/members_incl_bulk';

/** The members of `team`, on the page. */
async function membersOf(page: Page, team: string): Promise<Locator> {
  const section = await open(page, 'teams', 'members_incl_bulk');
  await choose(section, TEAM, team);
  await expect(section.getByRole('table')).toBeVisible();
  return section;
}

proves(TEAM_MEMBERS, 'a_member_gets_a_key_and_loses_it_with_the_membership', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'joined-model');
  const team = await makeTeam(admin, org_id, 'team-joined');
  const user = await idOf(people().bare);
  const own = await sessionOf(people().bare);
  const past = (await rows('past_memberships', { user_id: uuid(user) })).length;
  const body = { team_id: team, name: 'joined-key', scopes: ['inference'] };
  await refused(own, 'POST', KEYS, 403, 'forbidden', { body });

  await signIn(page, people().org_admin);
  let section = await membersOf(page, team);
  const panel = await openCreate(section);
  await fieldOf(panel, 'user_id').fill(user);
  await fieldOf(panel, 'role').selectOption('member');
  const members = `${TEAMS}/${team}/members`;
  const added = await wrote(page, members, () => press(panel, 'create'));
  expect([added.sent, added.status]).toEqual([{ user_id: user, role: 'member' }, 201]);
  const id = added.body.id as string;
  const stored = await row('memberships', { id: uuid(id) });
  expect(stored).toMatchObject({ user_id: uuid(user), org_id: uuid(org_id), team_id: uuid(team), project_id: null, role: 'member' });
  const key = (await until(201, () => send(own, 'POST', KEYS, { body }))).body;
  await chatIs(key.secret, model.name, 200);

  section = await membersOf(page, team);
  await turnToRow(section, id);
  await expect(lineOf(section, id)).toContainText(text('options.role.member'));
  await refused(own, 'GET', `${TEAMS}/${team}`, 404, 'not_found');
  const role = async (to: string) => {
    const form = formOf(await openRow(section, id), 'set_role');
    await fieldOf(form, 'role').selectOption(to);
    const set = await wrote(page, `${members}/${id}`, () => press(form, 'set_role'));
    expect([set.sent, set.status]).toEqual([{ role: to }, 200]);
    expect(steady(await row('memberships', { id: uuid(id) }))).toEqual({ ...steady(stored), role: to });
    section = await membersOf(page, team);
  };
  await role('team_admin');
  await until(200, () => send(own, 'GET', `${TEAMS}/${team}`));
  await role('member');
  await until(404, () => send(own, 'GET', `${TEAMS}/${team}`));
  await chatIs(key.secret, model.name, 200);

  await turnToRow(section, id);
  const removed = await wrote(page, `${members}/${id}`, () => act(section, 'delete', id));
  expect([removed.status, removed.body.revoked_keys]).toEqual([200, 1]);
  await expect(lineOf(section, id)).toHaveCount(0);
  expect(await rows('memberships', { user_id: uuid(user) })).toEqual([]);
  expect((await rows('past_memberships', { user_id: uuid(user) })).length).toBe(past + 1);
  await until(401, () => chat(key.secret, model.name));
  await refused(own, 'POST', KEYS, 403, 'forbidden', { body: { ...body, name: 'joined-key-again' } });
});

proves(TEAM_MEMBERS, 'members_are_added_in_bulk_all_or_none', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const team = await makeTeam(admin, org_id, 'team-bulk');
  const users = [await makeUser(admin, 'bulk-one'), await makeUser(admin, 'bulk-two'), await makeUser(admin, 'bulk-three')];
  const [one = '', two = '', three = ''] = users;
  await signIn(page, people().admin);
  const section = await membersOf(page, team);
  const panel = await openCreate(section, 'bulk_add');
  const box = fieldOf(panel, 'members');
  const path = `${TEAMS}/${team}/members/bulk`;
  const members = [
    { user_id: one, role: 'team_admin' },
    { user_id: two, role: 'member' },
  ];
  await box.fill(JSON.stringify(members));
  const added = await wrote(page, path, () => press(panel, 'bulk_add'));
  expect([added.sent, added.status]).toEqual([{ members }, 201]);
  const ids = added.body.ids as string[];
  expect(ids).toHaveLength(2);
  for (const [n, { user_id, role }] of members.entries()) {
    expect(await row('memberships', { id: uuid(ids[n] ?? '') })).toMatchObject({ user_id: uuid(user_id), team_id: uuid(team), role });
  }
  await unchanged('memberships', { team_id: uuid(team) }, async () => {
    const refusal = async (list: unknown, says?: string) => {
      const reply = await send(admin, 'POST', path, { body: { members: list } });
      expect([reply.status, reply.body.error.code], JSON.stringify(reply.body)).toEqual([400, 'invalid_request']);
      if (says !== undefined) expect(reply.body.error.message).toContain(says);
    };
    await refusal([], '`members` holds 1 to 100 entries');
    await refusal(Array.from({ length: 101 }, () => ({ user_id: three, role: 'member' })), '`members` holds 1 to 100 entries');
    await refusal([{ user_id: three, role: 'member' }, { user_id: three, role: 'viewer' }], 'a user appears more than once in `members`');
    await refused(admin, 'POST', path, 400, 'idempotency_key_required', { body: { members: [{ user_id: three, role: 'member' }] }, once: null });
    // Whoever could be added is not either when somebody else in the list cannot be.
    await refused(admin, 'POST', path, 409, 'conflict', { body: { members: [{ user_id: three, role: 'member' }, { user_id: one, role: 'member' }] } });
    const again = await openCreate(await membersOf(page, team), 'bulk_add');
    await fieldOf(again, 'members').fill('[{"user_id": ');
    await writesNothing(page, async () => {
      await press(again, 'bulk_add');
      await expect(fieldOf(again, 'members')).toHaveAttribute('aria-invalid', 'true');
    });
  });
});

/** Who cannot see a team is told that there is none, where every other write says that it is not for them. */
const UNSEEN = /"code":"not_found"[\s\S]*404/;

proves(TEAM_MEMBERS, 'a_team_is_staffed_by_who_administers_it', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const { org_id, team_id } = who.org_admin;
  const members = `${TEAMS}/${team_id}/members`;
  const admin = await sessionOf(who.admin);
  const user = await makeUser(admin, 'staffed');
  const body = { user_id: user, role: 'member' };
  const above = await done(admin, 'POST', members, { body: { user_id: await idOf(who.admin), role: 'member' } });
  const lower = await row('memberships', { user_id: uuid(who.viewer.user_id), team_id: uuid(team_id) });
  const path = `${members}/${ulid(String(lower['id']))}`;
  await unchanged('memberships', { org_id: uuid(org_id) }, async () => {
    await each(['platform_viewer', 'viewer', 'member', 'billing_admin'], async (as, name) => {
      const one = () => refused(as, 'POST', members, 403, 'forbidden', { body });
      await (name === 'member' || name === 'billing_admin' ? lacking('D130', UNSEEN, one) : one());
      await refused(as, 'POST', `${members}/bulk`, 403, 'forbidden', { body: { members: [body] } });
      await refused(as, 'PATCH', path, 403, 'forbidden', { version: lower['version'], body: { role: 'member' } });
      await refused(as, 'DELETE', path, 403, 'forbidden');
    });
    await refused(await sessionOf(who.org_admin), 'DELETE', `${members}/${above.id}`, 403, 'forbidden');
    const outside = await sessionOf(who.team_admin);
    await lacking('D130', UNSEEN, () => refused(outside, 'POST', `${TEAMS}/${who.second_team}/members`, 403, 'forbidden', { body }));
    await refused(admin, 'PATCH', path, 409, 'version_conflict', { version: Number(lower['version']) + 1, body: { role: 'member' } });
    await refused(admin, 'POST', members, 409, 'conflict', { body: { user_id: who.viewer.user_id, role: 'member' } });
  });
  await done(admin, 'DELETE', `${members}/${above.id}`);

  // Who administers the team does it on the page.
  await signIn(page, who.team_admin);
  let section = await membersOf(page, team_id);
  const panel = await openCreate(section);
  await fieldOf(panel, 'user_id').fill(user);
  await fieldOf(panel, 'role').selectOption('viewer');
  const added = await wrote(page, members, () => press(panel, 'create'));
  expect(added.status, JSON.stringify(added.body)).toBe(201);
  const id = added.body.id as string;
  section = await membersOf(page, team_id);
  expect((await wrote(page, `${members}/${id}`, () => act(section, 'delete', id))).status).toBe(200);
  expect(await rows('memberships', { user_id: uuid(user) })).toEqual([]);

  await become(page, who.viewer);
  section = await membersOf(page, team_id);
  const line = ulid(String(lower['id']));
  await turnToRow(section, line);
  await expect(writesOf(section, 'create')).toHaveCount(0);
  await expect(writesOf(section, 'bulk_add')).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), line)).toHaveCount(0);
});

/** What the page is to say of `permissions`: each resource, with what may be done to it. */
function toldOf(permissions: readonly string[]): string[] {
  const told = new Map<string, string[]>();
  for (const [resource = '', action = ''] of permissions.map((permission) => permission.split(':'))) {
    told.set(resource, [...(told.get(resource) ?? []), text(`permission_actions.${action}`)]);
  }
  return [...told].map(([resource, actions]) => `${text(`resources.${resource}`)}: ${actions.sort().join(', ')}`).sort();
}

/** What the table of permissions in `place` says, in the same words: only the first of them has a capital. */
async function toldIn(place: Locator): Promise<string[]> {
  const table = place.getByRole('table', { name: text('columns.permissions'), exact: true });
  const lines = await table
    .locator('tbody tr')
    .evaluateAll((all) => all.map((line) => [...line.children].map((cell) => cell.textContent ?? '')));
  return lines.map(([resource = '', actions = '']) => `${resource}: ${actions.toLowerCase().split(', ').sort().join(', ')}`).sort();
}

const TEAM_PERMISSIONS = 'teams/member_permissions_read_only';

proves(TEAM_PERMISSIONS, 'the_permissions_of_a_member_are_those_of_the_role', async (page) => {
  const who = people();
  const { team_id } = who.org_admin;
  const path = `${TEAMS}/${team_id}/member-permissions`;
  const admin = await sessionOf(who.admin);
  const roles = (await done(admin, 'GET', '/admin/v1/meta/roles')).roles as { name: string; permissions: string[] }[];
  const due = [...(roles.find(({ name }) => name === 'member')?.permissions ?? [])].sort();
  expect(due.length).toBeGreaterThan(0);
  await each(['admin', 'platform_viewer', 'org_admin', 'team_admin', 'viewer'], async (as) => {
    expect([...((await done(as, 'GET', path)).permissions as string[])].sort()).toEqual(due);
  });
  const mine = (await done(await sessionOf(who.member), 'GET', '/admin/v1/me')).permissions as string[];
  expect(due.filter((permission) => !mine.includes(permission))).toEqual([]);
  await each(['member', 'billing_admin'], (as) => refused(as, 'GET', path, 404, 'not_found'));
  const gone = await makeTeam(admin, who.org_admin.org_id, 'team-permitted');
  await done(admin, 'DELETE', `${TEAMS}/${gone}`);
  for (const id of [gone, '01ARZ3NDEKTSV4RRFFQ69G5FAV', 'unheard-of']) {
    await refused(admin, 'GET', `${TEAMS}/${id}/member-permissions`, 404, 'not_found');
  }

  await signIn(page, who.team_admin);
  const section = await open(page, 'teams', 'member_permissions_read_only');
  await choose(section, TEAM, team_id);
  await expect.poll(() => toldIn(section)).toEqual(toldOf(due));
  await choose(section, TEAM, gone);
  await expect(section.getByRole('alert')).toContainText('not_found');
  await choose(section, TEAM, team_id);
  await expect.poll(() => toldIn(section)).toEqual(toldOf(due));
  await expect(section.getByRole('checkbox')).toHaveCount(0);
  await expect(buttonOf(section, 'save')).toHaveCount(0);
});

const TEAM_BUDGET = 'teams/member_budget_adjustment';

proves(TEAM_BUDGET, 'a_member_out_of_budget_is_given_more', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'budgeted-model');
  const team = await makeTeam(admin, org_id, 'team-budgeted');
  const [short, other] = [await staff(admin, team, 'budgeted-short'), await staff(admin, team, 'budgeted-other')];
  // The page is to set the limit of a member (design, line 7327). Nothing does, so it is written where it is kept.
  const policy = { budget: { hard_limit: '0.005', period: 'month' } };
  const limits = await send(admin, 'PUT', `${TEAMS}/${team}/members/${short.membership}/limit-policy`, { version: 1, body: { policy } });
  await lacking('D219', /Received: +40[45]/, async () => expect(limits.status).toBe(200));
  for (const { membership } of [short, other]) await limitMember(membership, org_id, policy);
  await settled();
  const spends = (secret: string) => () => chat(secret, model.name, { max_tokens: 100 });
  await untilSpent(short.secret, model.name);
  await until(200, spends(other.secret));
  const account = { scope_kind: 'membership', scope_id: short.membership };
  await expect.poll(async () => Number((await row('budget_accounts', account))['reserved'])).toBe(0);
  const before = await row('budget_accounts', account);

  await signIn(page, people().admin);
  const form = formOf(await open(page, 'teams', 'member_budget_adjustment'), 'adjust');
  const more = { scope_type: 'membership', scope_id: short.membership, period: 'month', amount: '0.01', reason: 'budgeted-reason' };
  const fill = async () => {
    await fieldOf(form, 'scope_type').selectOption(more.scope_type);
    await fieldOf(form, 'scope_id').fill(more.scope_id);
    await fieldOf(form, 'period').selectOption(more.period);
    await fieldOf(form, 'amount').fill(more.amount);
    await fieldOf(form, 'reason').fill(more.reason);
  };
  await fill();
  const adjusted = await wrote(page, '/admin/v1/budget-adjustments', () => press(form, 'adjust'));
  expect([adjusted.sent, adjusted.status]).toEqual([more, 201]);
  const entry = await row('budget_adjustments', { id: uuid(adjusted.body.adjustment_id) });
  expect(entry).toMatchObject({ account_id: before['id'], reason: more.reason, actor_user_id: uuid(await idOf(people().admin)) });
  expect(Number(entry['amount'])).toBe(0.01);
  const after = await row('budget_accounts', account);
  expect([Number(after['adjustments']), after['settled']]).toEqual([0.01, before['settled']]);
  await until(200, spends(short.secret));
  await untilSpent(short.secret, model.name);
  // The other member got nothing of it.
  expect(Number((await row('budget_accounts', { ...account, scope_id: other.membership }))['adjustments'])).toBe(0);

  const once = randomUUID();
  const path = '/admin/v1/budget-adjustments';
  await done(admin, 'POST', path, { body: more, once });
  await unchanged('budget_adjustments', { account_id: before['id'] }, async () => {
    const again = await send(admin, 'POST', path, { body: more, once });
    expect([again.status, again.body]).toEqual([200, expect.objectContaining({ replayed: true })]);
    await refused(admin, 'POST', path, 422, 'validation_failed', { body: { ...more, amount: '0' } });
    await refused(admin, 'POST', path, 422, 'validation_failed', { body: { ...more, amount: '-1' } });
    await refused(admin, 'POST', path, 422, 'validation_failed', { body: { ...more, reason: '' } });
    await each(['team_admin', 'platform_viewer', 'member', 'viewer'], (as) => refused(as, 'POST', path, 403, 'forbidden', { body: more }));
  });
  const { membership } = await staff(admin, team, 'budgeted-never');
  await refused(admin, 'POST', path, 404, 'not_found', { body: { ...more, scope_id: membership } });
  await each(['billing_admin', 'org_admin'], async (as, name) => {
    expect((await send(as, 'POST', path, { body: { ...more, reason: `by ${name}` } })).status).toBe(201);
  });

  for (const name of ['team_admin', 'platform_viewer'] as const) {
    await become(page, credentialsOf(name));
    await page.goto(consoleUrl('/teams'));
    await openSection(page, 'teams', 'crud');
    const link = directoryOf(page).getByRole('link', { name: text('pages.teams.member_budget_adjustment'), exact: true });
    await expect(link, name).toHaveCount(0);
  }
  await closedTo(page, 'teams', 'billing_admin');
});

const TEAM_MODELS = 'teams/models_and_aliases';

proves(TEAM_MODELS, 'a_team_calls_the_models_it_is_allowed_by_the_names_it_gave_them', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const [one, two] = [await makeModel(admin, 'aliased-one'), await makeModel(admin, 'aliased-two')];
  const [team, other] = [await makeTeam(admin, org_id, 'team-aliased'), await makeTeam(admin, org_id, 'team-unaliased')];
  const { id: key, secret } = await staff(admin, team, 'aliased-member');
  const beside = await staff(admin, other, 'unaliased-member');
  const path = `${TEAMS}/${team}`;
  const stored = await teamRow(team);
  await chatIs(secret, two.name, 200);
  await signIn(page, people().admin);
  const form = formOf(await open(page, 'teams', 'models_and_aliases'), 'save');
  const allow = async (...models: string[]) => {
    await form.getByLabel(TEAM, { exact: true }).fill(team);
    await adds(form, 'allowed_models', ...models);
    return wrote(page, path, () => press(form, 'save'));
  };
  let reply = await allow(one.name);
  expect([reply.sent, reply.status]).toEqual([{ allowed_models: [one.name] }, 200]);
  expect(steady(await teamRow(team))).toEqual({ ...steady(stored), allowed_models: [one.name] });
  await chatIs(secret, two.name, 404, 'model_not_found');
  await chatIs(secret, one.name, 200);
  await chatIs(beside.secret, two.name, 200);
  await allow(one.name, two.name);
  await chatIs(secret, two.name, 200);

  await chatIs(secret, 'aliased-fast', 404, 'model_not_found');
  const alias = async (aliases: string) => {
    await form.getByLabel(TEAM, { exact: true }).fill(team);
    await fieldOf(form, 'model_aliases').fill(aliases);
  };
  await alias(JSON.stringify({ 'aliased-fast': one.name }));
  reply = await wrote(page, path, () => press(form, 'save'));
  expect([reply.sent, reply.status]).toEqual([{ model_aliases: { 'aliased-fast': one.name } }, 200]);
  expect(await teamRow(team)).toMatchObject({ model_aliases: { 'aliased-fast': one.name }, allowed_models: [one.name, two.name] });
  await chatIs(secret, 'aliased-fast', 200);
  await expect.poll(async () => (await rows('request_logs', { key_id: uuid(key), requested_model: 'aliased-fast' })).length).toBeGreaterThan(0);
  await chatIs(beside.secret, 'aliased-fast', 404, 'model_not_found');

  // An alias of something the organization cannot see, and a text that is no document.
  await unchanged('teams', { id: uuid(team) }, async () => {
    await alias(JSON.stringify({ fast: 'aliased-to-nothing' }));
    const bad = await wrote(page, path, () => press(form, 'save'));
    expect([bad.status, bad.body.error.code]).toEqual([400, 'invalid_request']);
    await expect(form.getByRole('alert')).toContainText('model_aliases.fast: names no model group this organization can use');
    await alias('{"fast": ');
    await writesNothing(page, async () => {
      await press(form, 'save');
      await expect(fieldOf(form, 'model_aliases')).toHaveAttribute('aria-invalid', 'true');
    });
  });
  await open(page, 'teams', 'models_and_aliases');
  await alias('{}');
  reply = await wrote(page, path, () => press(form, 'save'));
  expect([reply.sent, reply.status]).toEqual([{ model_aliases: {} }, 200]);
  await chatIs(secret, 'aliased-fast', 404, 'model_not_found');

  await form.getByLabel(TEAM, { exact: true }).fill(team);
  await press(form, 'save');
  await lacking('D50', /Received[\s\S]*aliased-one/, () =>
    expect.poll(async () => (await teamRow(team))['allowed_models'], { timeout: 3_000 }).toEqual([]),
  );
});

proves(TEAM_MODELS, 'the_models_of_a_team_are_not_changed_by_its_members', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { team_id } = who.org_admin;
  const path = `${TEAMS}/${team_id}`;
  const { version } = await teamRow(team_id);
  await unchanged('teams', { id: uuid(team_id) }, async () => {
    await each(['team_admin', 'viewer', 'platform_viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'PATCH', path, 403, 'forbidden', { version, body: { allowed_models: [], model_aliases: {} } });
    });
    await refused(await sessionOf(who.admin), 'PATCH', path, 409, 'version_conflict', {
      version: Number(version) + 1,
      body: { model_aliases: {} },
    });
  });
  // What the organization may not call no team of it can: it is not made with such a model, and one that is
  // given it later gets nothing by it.
  const admin = await sessionOf(who.admin);
  const [one, two] = [await makeModel(admin, 'aliased-inside'), await makeModel(admin, 'aliased-outside')];
  const org = await makeOrg(admin, 'aliased-org');
  await granted(admin, org, one, two);
  const team = await makeTeam(admin, org, 'team-aliased-inside');
  await change(admin, `${ORGS}/${org}`, { allowed_models: [one.name] });
  const beyond = { org_id: org, name: 'team-aliased-beyond', allowed_models: [two.name] };
  await unchanged('teams', { org_id: uuid(org) }, () => refused(admin, 'POST', TEAMS, 400, 'invalid_request', { body: beyond }));
  const { secret } = await staff(admin, team, 'aliased-inside-member');
  await chatIs(secret, one.name, 200);
  await change(admin, `${TEAMS}/${team}`, { allowed_models: [one.name, two.name] });
  await chatIs(secret, two.name, 404, 'model_not_found');
  await chatIs(secret, one.name, 200);
  for (const name of ['team_admin', 'viewer', 'platform_viewer'] as const) {
    await become(page, who[name]);
    await page.goto(consoleUrl('/teams'));
    await openSection(page, 'teams', 'crud');
    const link = directoryOf(page).getByRole('link', { name: text('pages.teams.models_and_aliases'), exact: true });
    await expect(link, name).toHaveCount(0);
  }
});

const KEY_LIFETIME = 'teams/member_key_lifetime';

proves(KEY_LIFETIME, 'no_key_of_a_member_outlives_the_cap', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'capped-model');
  const team = await makeTeam(admin, org_id, 'team-capped');
  const long = await staff(admin, team, 'capped-member');
  const joined = await done(admin, 'POST', `${TEAMS}/${team}/members`, { body: { user_id: people().team_admin.user_id, role: 'team_admin' } });
  const inDays = (days: number) => new Date(Date.now() + days * 86_400_000).toISOString();
  const lasting = (name: string, days: number) => ({
    body: { team_id: team, name, scopes: ['inference'], owner: { user_id: long.user }, expires_at: inDays(days) },
  });
  const before = await done(admin, 'POST', KEYS, lasting('capped-before', 90));
  const stored = await teamRow(team);

  // Who administers the team and no more may say how long its keys last.
  await signIn(page, people().team_admin);
  const section = await open(page, 'teams', 'member_key_lifetime');
  const form = formOf(section, 'save');
  await form.getByLabel(TEAM, { exact: true }).fill(team);
  await fieldOf(form, 'member_key_max_duration_seconds').fill('86400');
  const reply = await wrote(page, `${TEAMS}/${team}`, () => press(form, 'save'));
  expect([reply.sent, reply.status]).toEqual([{ member_key_max_duration_seconds: 86_400 }, 200]);
  expect(steady(await teamRow(team))).toEqual({ ...steady(stored), member_key_max_duration: 86_400 });
  expect(await done(admin, 'GET', `${TEAMS}/${team}`)).toMatchObject({ member_key_max_duration_seconds: 86_400 });
  await settled();
  const tooLong = await send(admin, 'POST', KEYS, lasting('capped-long', 90));
  expect([tooLong.status, tooLong.body.error.code], JSON.stringify(tooLong.body)).toEqual([422, 'validation_failed']);
  await refused(admin, 'POST', KEYS, 422, 'validation_failed', {
    body: { team_id: team, name: 'capped-never', scopes: ['inference'], owner: { user_id: long.user } },
  });
  expect((await send(admin, 'POST', KEYS, lasting('capped-short', 1 / 24))).status).toBe(201);
  await refused(admin, 'POST', `${KEYS}/${before.key_id}/rotate`, 422, 'validation_failed');
  await refused(admin, 'POST', `${KEYS}/${long.id}/rotate`, 422, 'validation_failed');
  // Those that were there go on.
  await chatIs(before.secret, model.name, 200);
  await chatIs(long.secret, model.name, 200);

  // An empty field is not sent: no form takes the cap away again.
  await form.getByLabel(TEAM, { exact: true }).fill(team);
  await fieldOf(form, 'member_key_max_duration_seconds').fill('');
  await press(form, 'save');
  await lacking('D50', /Received: +86400/, () =>
    expect.poll(async () => (await teamRow(team))['member_key_max_duration'], { timeout: 3_000 }).toBeNull(),
  );
  await change(admin, `${TEAMS}/${team}`, { member_key_max_duration_seconds: null });
  expect(await teamRow(team)).toMatchObject({ member_key_max_duration: null });
  await settled();
  expect((await send(admin, 'POST', KEYS, lasting('capped-long-again', 90))).status).toBe(201);
  await done(admin, 'DELETE', `${TEAMS}/${team}/members/${joined.id}`);
});

proves(KEY_LIFETIME, 'the_cap_is_changed_by_who_writes_the_keys_of_the_team', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { team_id } = who.org_admin;
  const path = `${TEAMS}/${team_id}`;
  const { version } = await teamRow(team_id);
  const body = { member_key_max_duration_seconds: 86_400 };
  await unchanged('teams', { id: uuid(team_id) }, async () => {
    await each(['platform_viewer', 'viewer', 'member', 'billing_admin'], (as) => refused(as, 'PATCH', path, 403, 'forbidden', { version, body }));
    const as = await sessionOf(who.team_admin);
    await refused(as, 'PATCH', path, 403, 'forbidden', { version, body: { ...body, name: 'team-capped-too' } });
    const zero = await send(as, 'PATCH', path, { version, body: { member_key_max_duration_seconds: 0 } });
    expect([zero.status, zero.body.error.code]).toEqual([400, 'invalid_request']);
    expect(zero.body.error.message).toContain('member_key_max_duration_seconds must be a positive number of seconds');
    await refused(as, 'PATCH', path, 409, 'version_conflict', { version: Number(version) + 1, body });
  });
  for (const name of ['platform_viewer', 'viewer'] as const) {
    await become(page, who[name]);
    await page.goto(consoleUrl('/teams'));
    await openSection(page, 'teams', 'crud');
    const link = directoryOf(page).getByRole('link', { name: text('pages.teams.member_key_lifetime'), exact: true });
    await expect(link, name).toHaveCount(0);
  }
});

const TEAM_LOGGING = 'teams/team_callbacks';

/** The logging policy of `team` on the page; its form. */
async function loggingOf(page: Page, team: string): Promise<Locator> {
  const section = await open(page, 'teams', 'team_callbacks');
  await choose(section, TEAM, team);
  const form = formOf(section, 'save');
  await expect(form).toBeVisible();
  return form;
}

const loggingField = (form: Locator, name: string): Locator =>
  form.getByLabel(text(`settings.logging_policy.${name}`), { exact: true });

proves(TEAM_LOGGING, 'the_policy_of_a_team_decides_what_is_kept_of_its_requests_for_others_to_read', async (page) => {
  // Each step waits for the next batch of events that is sent out.
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'logged-model');
  const ours = await company(admin, 'logged-org', model);
  const other = await makeTeam(admin, ours.org, 'logged-other');
  const beside = await staff(admin, other, 'logged-beside');
  const ahead = await makeTeam(admin, ours.org, 'logged-ahead');
  const scout = await staff(admin, ahead, 'logged-scout');
  const full = { content: 'full', redaction: [], max_content_bytes: 65_536, retention_days: 7, header_allowlist: ['user-agent'] };
  await done(admin, 'PUT', `/admin/v1/orgs/${ours.org}/logging-policy`, { body: full });
  const sink = await standIn({ json: {} });
  const { id: destination } = await done(admin, 'POST', '/admin/v1/integrations', {
    body: {
      kind: 'generic_api',
      name: 'logged-destination',
      scope: { type: 'global' },
      config: { endpoint: `${sink.url}/events` },
      content: 'full',
    },
  });
  // It reads what is kept of a request, and flags one in which it finds the words and nothing that looks like a key.
  const { id: reader } = await done(admin, 'POST', '/admin/v1/guardrails', {
    body: {
      name: 'logged-reader',
      driver: 'cel_rule',
      modes: ['logging_only'],
      params: {
        program: '{"action": input.texts.exists(t, t.contains("logged words") && !t.contains("sk-")) ? "block" : "allow"}',
        max_cost: 1_000_000,
      },
      default_on: true,
      owner_org: ours.org,
    },
  });
  try {
    // A destination of the platform is sent nothing of an organization that has not agreed to it.
    await done(admin, 'PUT', '/admin/v1/plugin-consents', {
      body: { org_id: ours.org, target_kind: 'integration', target_id: destination, data_categories: ['content'] },
    });
    const eventsOf = async (team: string): Promise<Row[]> =>
      (await sink.asked()).flatMap(({ json }) => json as Row[]).filter((one) => one['kind'] === 'usage' && one['team'] === team);
    const found = async (team: string) =>
      (await rows('guardrail_results', { guardrail_id: uuid(reader), team_id: uuid(team) })).map(({ mode, status }) => [mode, status]);
    const says = async (secret: string, content: string) => {
      expect((await chat(secret, model.name, { messages: [{ role: 'user', content }] })).status).toBe(200);
    };
    /** The destination is told of `asked` requests of `team`; the words of `kept` of them, the last included, are there to be read. */
    const isRead = async (team: string, asked: number, kept: number, words: string) => {
      await expect.poll(async () => (await eventsOf(team)).length, { timeout: 45_000 }).toBe(asked);
      await expect.poll(() => found(team), { timeout: 45_000 }).toEqual(Array.from({ length: kept }, () => ['logging_only', 'flagged']));
      const event = (await eventsOf(team)).at(-1);
      await lacking('D133', /Received string: +"null"/, async () => expect(JSON.stringify(event?.['content'])).toContain(words));
    };
    await settled();
    // A round of deliveries goes by the consents it began with: nobody is left out once one has brought what a team
    // of its own says, which none of the others is counted by.
    await expect(async () => {
      await says(scout.secret, 'is anybody there');
      await expect.poll(async () => (await eventsOf(ahead)).length, { timeout: 10_000 }).toBeGreaterThan(0);
    }).toPass({ timeout: 45_000 });
    await says(ours.secret, 'logged words one');
    await isRead(ours.team, 1, 1, 'logged words one');
    const stored = await teamRow(ours.team);
    expect(stored['logging_policy']).toBeNull();

    const path = `${TEAMS}/${ours.team}/logging-policy`;
    const save = async (form: Locator) => {
      const reply = await wrote(page, path, () => press(form, 'save'));
      expect(reply.status, JSON.stringify(reply.body)).toBeLessThan(300);
      await saved(form);
      await settled();
      const { logging_policy, ...rest } = steady(await teamRow(ours.team));
      expect({ ...rest, logging_policy: null }).toEqual(steady(stored));
      return logging_policy;
    };
    await signIn(page, people().admin);
    let form = await loggingOf(page, ours.team);
    await expect(form.getByLabel(text('kit.setPolicy'), { exact: true })).not.toBeChecked();
    await form.getByLabel(text('kit.setPolicy'), { exact: true }).check();
    await loggingField(form, 'content').selectOption('none');
    expect(await save(form)).toMatchObject({ content: 'none' });
    await says(ours.secret, 'logged words two');
    await says(beside.secret, 'logged words three');
    await isRead(other, 1, 1, 'logged words three');
    // Events are read in their order: the second request of the team is through as well, and nothing of it was kept.
    await expect.poll(async () => (await eventsOf(ours.team)).slice(1).map(({ content }) => content)).toEqual([null]);
    expect(await found(ours.team)).toHaveLength(1);

    form = await loggingOf(page, ours.team);
    await expect(loggingField(form, 'content')).toHaveValue('none');
    await loggingField(form, 'content').selectOption('redacted');
    expect(await save(form)).toMatchObject({ content: 'redacted' });
    expect((await done(admin, 'GET', path)).policy).toMatchObject({ content: 'redacted' });
    const hidden = `sk-${randomUUID().replaceAll('-', '')}${randomUUID().replaceAll('-', '')}`;
    await says(ours.secret, `logged words four ${hidden}`);
    await isRead(ours.team, 3, 2, 'logged words four');

    form = await loggingOf(page, ours.team);
    await form.getByLabel(text('kit.setPolicy'), { exact: true }).uncheck();
    expect(await save(form)).toBeNull();
    await says(ours.secret, 'logged words five');
    await isRead(ours.team, 4, 3, 'logged words five');
    const sent = (await sink.asked()).map(({ text: one }) => one).join();
    for (const never of ['logged words two', hidden]) expect(sent.includes(never)).toBe(false);
  } finally {
    await done(admin, 'DELETE', `/admin/v1/integrations/${destination}`);
  }
});

proves(TEAM_LOGGING, 'a_policy_is_only_written_by_who_may_and_only_as_it_may_be', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const team = await makeTeam(admin, people().org_admin.org_id, 'team-logged');
  const path = `${TEAMS}/${team}/logging-policy`;
  const policy = { content: 'none', redaction: [], max_content_bytes: 1024, retention_days: 3, header_allowlist: [] };
  await unchanged('teams', { id: uuid(team) }, async () => {
    const as = await sessionOf(people().platform_viewer);
    expect((await done(as, 'GET', path)).policy).toBeNull();
    await refused(as, 'PUT', path, 403, 'forbidden', { body: policy });
    await each(['viewer', 'member', 'billing_admin'], async (one) => {
      await refused(one, 'GET', path, 404, 'not_found');
      await refused(one, 'PUT', path, 404, 'not_found', { body: policy });
    });
    for (const wrong of [{ header_allowlist: ['authorization'] }, { retention_days: 3651 }]) {
      await refused(admin, 'PUT', path, 422, 'invalid_logging_policy', { body: { ...policy, ...wrong } });
    }
    await signIn(page, people().admin);
    const form = await loggingOf(page, team);
    await form.getByLabel(text('kit.setPolicy'), { exact: true }).check();
    await loggingField(form, 'header_allowlist').fill('user-agent\nauthorization');
    expect((await wrote(page, path, () => press(form, 'save'))).status).toBe(422);
    await expect(form.getByRole('alert').first()).toBeVisible();
    await loggingField(form, 'header_allowlist').fill('user-agent');
    const days = loggingField(form, 'retention_days');
    await days.fill('3651');
    expect((await wrote(page, path, () => press(form, 'save'))).status).toBe(422);
    await expect(form.getByRole('alert').first()).toBeVisible();
    // Which of the fields it is, neither the answer nor the page says.
    await lacking('D131', /toHaveAttribute[\s\S]*Received: +"false"/, () => expect(days).toHaveAttribute('aria-invalid', 'true', { timeout: 3_000 }));
  });

  // Who administers the team and no more has the right to write it.
  const bare = await sessionOf(people().bare);
  const user_id = await idOf(people().bare);
  const joined = await done(admin, 'POST', `${TEAMS}/${team}/members`, { body: { user_id, role: 'team_admin' } });
  try {
    await until(200, () => send(bare, 'GET', path));
    expect((await send(bare, 'PUT', path, { body: policy })).status).toBeLessThan(300);
    expect(await teamRow(team)).toMatchObject({ logging_policy: { content: 'none', max_content_bytes: 1024, retention_days: 3 } });
    await become(page, people().bare);
    const form = await loggingOf(page, team);
    await expect(loggingField(form, 'content')).toHaveValue('none');
    await lacking('D67', /element\(s\) not found/, () => expect(buttonOf(form, 'save')).toBeVisible({ timeout: 3_000 }));
  } finally {
    await done(admin, 'DELETE', `${TEAMS}/${team}/members/${joined.id}`);
  }
});

const TEAM_DEFAULTS = 'teams/default_team_settings';

/** What new objects of `kind` start with, and its version: none while nothing was ever stored. */
async function defaultsOf(admin: APIRequestContext, kind: 'team' | 'user'): Promise<{ value: Row | null; version: number | undefined }> {
  const reply = await send(admin, 'GET', `${DEFAULTS}/${kind}`);
  if (reply.status === 404) return { value: null, version: undefined };
  return { value: reply.body.value as Row, version: reply.body.version as number };
}

/** Stores `value` as what new objects of `kind` start with. */
async function storeDefaults(admin: APIRequestContext, kind: 'team' | 'user', value: Row): Promise<void> {
  const { version } = await defaultsOf(admin, kind);
  await done(admin, 'PUT', `${DEFAULTS}/${kind}`, { version, body: value });
}

/** Section `fn` of page `id`, which says what new objects start with; its form. */
async function defaultsForm(page: Page, id: PageId, fn: string): Promise<Locator> {
  const form = formOf(await open(page, id, fn), 'save');
  await expect(form).toBeVisible();
  return form;
}

const defaultField = (form: Locator, name: string): Locator => form.getByLabel(text(`settings.team_defaults.${name}`), { exact: true });

const NO_DEFAULTS = { limit_policy: null, allowed_models: [] };

proves(TEAM_DEFAULTS, 'a_new_team_starts_with_the_defaults', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const [one, two] = [await makeModel(admin, 'default-one'), await makeModel(admin, 'default-two')];
  const before = await makeTeam(admin, org_id, 'defaults-before');
  const kept = await teamRow(before);
  expect(kept).toMatchObject(NO_DEFAULTS);
  const free = await staff(admin, before, 'defaults-before-member');
  await settled();
  expect(await thrice(free.secret, two.name)).toEqual([200, 200, 200]);
  const { version = 0 } = await defaultsOf(admin, 'team');
  const path = `${DEFAULTS}/team`;
  try {
    await signIn(page, people().admin);
    let form = await defaultsForm(page, 'teams', 'default_team_settings');
    await defaultField(form, 'allowed_models').fill(one.name);
    await defaultField(form, 'limit_policy').check();
    await defaultField(form, 'limit_policy.rate').check();
    await defaultField(form, 'limit_policy.rate.rpm').fill('1');
    const reply = await wrote(page, path, () => press(form, 'save'));
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    await saved(form);
    const stored = await row('settings', { namespace: 'tenant-defaults.team', owner_org: null });
    expect(stored).toMatchObject({ value: { allowed_models: [one.name], limit_policy: { rate: { rpm: 1 } } }, version: version + 1 });
    expect((await defaultsOf(admin, 'team')).value).toEqual(stored['value']);

    const after = await makeTeam(admin, org_id, 'defaults-after');
    expect(await teamRow(after)).toMatchObject({ allowed_models: [one.name], limit_policy: { rate: { rpm: 1 } } });
    const held = await staff(admin, after, 'defaults-after-member');
    await settled();
    expect(await thrice(held.secret, one.name)).toContain('rate_limited');
    const own = await makeTeam(admin, org_id, 'defaults-own', { allowed_models: [two.name], limit_policy: { rate: { rpm: 100 } } });
    expect(await teamRow(own)).toMatchObject({ allowed_models: [two.name], limit_policy: { rate: { rpm: 100 } } });
    // With room enough of its own, it is the model that is refused.
    const mixed = await makeTeam(admin, org_id, 'defaults-mixed', { limit_policy: { rate: { rpm: 100 } } });
    const narrow = await staff(admin, mixed, 'defaults-mixed-member');
    await chatIs(narrow.secret, two.name, 404, 'model_not_found');
    await chatIs(narrow.secret, one.name, 200);
    expect(await teamRow(before)).toEqual(kept);

    // Somebody else was faster: what is typed here is not written over it.
    form = await defaultsForm(page, 'teams', 'default_team_settings');
    await expect(defaultField(form, 'limit_policy.rate.rpm')).toHaveValue('1');
    await storeDefaults(admin, 'team', { ...NO_DEFAULTS, allowed_models: [two.name] });
    await defaultField(form, 'limit_policy').uncheck();
    expect((await wrote(page, path, () => press(form, 'save'))).body.error.code).toBe('version_conflict');
    await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toBeVisible();
    await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
    await expect(defaultField(form, 'allowed_models')).toHaveValue(two.name);
    await defaultField(form, 'allowed_models').fill('');
    expect((await wrote(page, path, () => press(form, 'save'))).status).toBe(200);
    const last = await makeTeam(admin, org_id, 'defaults-undone');
    expect(await teamRow(last)).toMatchObject(NO_DEFAULTS);
  } finally {
    await storeDefaults(admin, 'team', NO_DEFAULTS);
  }
});

proves(TEAM_DEFAULTS, 'only_the_platform_sets_the_defaults_of_every_team', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await storeDefaults(admin, 'team', NO_DEFAULTS);
  const path = `${DEFAULTS}/team`;
  const { version } = await defaultsOf(admin, 'team');
  await unchanged('settings', { namespace: 'tenant-defaults.team' }, async () => {
    await each(['platform_viewer', 'org_admin', 'team_admin', 'member', 'billing_admin'], (as) =>
      refused(as, 'PUT', path, 403, 'forbidden', { version, body: NO_DEFAULTS }),
    );
    await refused(admin, 'PUT', path, 428, 'precondition_required', { body: NO_DEFAULTS });
    await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(version) + 1, body: NO_DEFAULTS });
    const limit_policy = { budget: { hard_limit: '1', soft_limit: '2', period: 'month' } };
    const above = await send(admin, 'PUT', path, { version, body: { ...NO_DEFAULTS, limit_policy } });
    expect(JSON.stringify(above.body)).toContain('soft_limit');
    // It is refused as if it were no document at all, without the place that is wrong.
    await lacking('D132', /"invalid_request"/, async () => expect([above.status, above.body.error.code]).toEqual([422, 'validation_failed']));

    await signIn(page, people().admin);
    const form = await defaultsForm(page, 'teams', 'default_team_settings');
    await defaultField(form, 'limit_policy').check();
    await defaultField(form, 'limit_policy.budget').check();
    await defaultField(form, 'limit_policy.budget.hard_limit').fill('1');
    await defaultField(form, 'limit_policy.budget.soft_limit').fill('2');
    expect((await wrote(page, path, () => press(form, 'save'))).status).toBe(above.status);
    await expect(form.getByRole('alert').first()).toContainText('soft_limit');
  });
  await become(page, people().platform_viewer);
  const form = await defaultsForm(page, 'teams', 'default_team_settings');
  await expect(defaultField(form, 'allowed_models')).toBeDisabled();
  await expect(buttonOf(form, 'save')).toHaveCount(0);
  await become(page, people().org_admin);
  await open(page, 'teams', 'crud');
  const link = directoryOf(page).getByRole('link', { name: text('pages.teams.default_team_settings'), exact: true });
  await expect(link).toHaveCount(0);
});

const JOINABLE = 'teams/joinable_teams';

proves(JOINABLE, 'a_team_that_can_be_joined_is_joined_from_the_page', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_id } = who.org_admin;
  const { user_id } = who.team_admin;
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'joinable-model');
  const team = await makeTeam(admin, org_id, 'team-joinable');
  const closed = await makeTeam(admin, org_id, 'team-unjoinable');
  const stopped = await makeTeam(admin, org_id, 'team-joinable-blocked');
  for (const id of [team, stopped]) await change(admin, `${TEAMS}/${id}`, { joinable: true });
  await done(admin, 'POST', `${TEAMS}/${stopped}/block`, { version: (await teamRow(stopped))['version'] });
  const due = async () => {
    const mine = (await rows('memberships', { user_id: uuid(user_id) })).map((one) => one['team_id']);
    const all = await rows('teams', { org_id: uuid(org_id), joinable: true, blocked: false, is_system: false });
    return idsOf(all.filter((one) => isLive(one) && !mine.includes(one['id'])));
  };
  expect(await due()).toContain(team);

  await signIn(page, who.team_admin);
  const as = page.request;
  const body = { team_id: team, name: 'joinable-key', scopes: ['inference'] };
  await refused(as, 'POST', KEYS, 403, 'forbidden', { body });
  let section = await open(page, 'teams', 'joinable_teams');
  await turnToRow(section, team);
  await expect(lineOf(section, closed)).toHaveCount(0);
  await expect(lineOf(section, stopped)).toHaveCount(0);
  expect((await everyItem(as, `${TEAMS}?joinable=true`)).map(({ id }) => id as string).sort()).toEqual(await due());
  const joined = await wrote(page, `${TEAMS}/${team}/join`, () => act(section, 'join', team, false));
  expect([joined.status, joined.body]).toEqual([201, { membership_id: expect.any(String), team_id: team }]);
  await expect(lineOf(section, team)).toHaveCount(0);
  const membership = joined.body.membership_id as string;
  expect(await row('memberships', { id: uuid(membership) })).toMatchObject({
    user_id: uuid(user_id),
    team_id: uuid(team),
    org_id: uuid(org_id),
    role: 'member',
  });
  const key = (await until(201, () => send(as, 'POST', KEYS, { body }))).body;
  await chatIs(key.secret, model.name, 200);
  expect(await due()).not.toContain(team);

  await done(admin, 'DELETE', `${TEAMS}/${team}/members/${membership}`);
  await until(401, () => chat(key.secret, model.name));
  section = await open(page, 'teams', 'joinable_teams');
  await turnToRow(section, team);
  // Which of the reasons it is, is not told.
  await unchanged('memberships', { user_id: uuid(user_id) }, async () => {
    for (const id of [closed, stopped, who.other_org.team_id, '01ARZ3NDEKTSV4RRFFQ69G5FAV']) {
      await refused(as, 'POST', `${TEAMS}/${id}/join`, 403, 'forbidden');
    }
  });
});

proves(JOINABLE, 'whoever_is_in_the_organization_may_join', async (page) => {
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const team = await makeTeam(admin, org_id, 'team-open-to-all');
  await change(admin, `${TEAMS}/${team}`, { joinable: true });
  const as = await sessionOf(who.member);
  const offered = async (to: APIRequestContext) => (await everyItem(to, `${TEAMS}?joinable=true`)).map(({ id }) => id as string);
  expect(await offered(as)).toContain(team);
  expect(await offered(await sessionOf(who.bare))).toEqual([]);
  const joined = await done(as, 'POST', `${TEAMS}/${team}/join`);
  expect(await rows('audit_log', { action: 'membership.add', target_id: joined.membership_id })).toHaveLength(1);
  // Joining again is answered with the membership that is there: nothing is made, and nothing is written down.
  await unchanged('audit_log', { action: 'membership.add' }, () =>
    unchanged('memberships', { user_id: uuid(who.member.user_id) }, async () => {
      const again = await send(as, 'POST', `${TEAMS}/${team}/join`);
      expect([again.status, again.body]).toEqual([201, { membership_id: joined.membership_id, team_id: team }]);
    }),
  );
  expect(await rows('memberships', { user_id: uuid(who.member.user_id), team_id: uuid(team) })).toHaveLength(1);
  expect(await offered(as)).not.toContain(team);
  await done(admin, 'DELETE', `${TEAMS}/${team}/members/${joined.membership_id}`);

  // Those it is there for have no page to do it on.
  await signIn(page, who.member);
  await page.goto(consoleUrl('/teams'));
  await expect(page.getByRole('main')).toBeVisible();
  await lacking('D30', /element\(s\) not found/, () =>
    expect(page.getByRole('link', { name: text('pages.teams.joinable_teams'), exact: true })).toBeVisible({ timeout: 3_000 }),
  );
});

proves(JOINABLE, 'a_team_of_another_organization_is_neither_offered_nor_joined', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const made: string[] = [];
  const opened = async (org: string, name: string) => {
    const team = await makeTeam(admin, org, name);
    made.push(team);
    await change(admin, `${TEAMS}/${team}`, { joinable: true });
    expect(await teamRow(team)).toMatchObject({ org_id: uuid(org), joinable: true, blocked: false, is_system: false, deleted_at: null });
    return team;
  };
  const heldBy = (user: string, team: string) => rows('memberships', { user_id: uuid(user), team_id: uuid(team) });
  try {
    const [ours, theirs] = [
      await opened(who.org_admin.org_id, 'team-open-here'),
      await opened(who.other_org.org_id, 'team-open-elsewhere'),
    ];
    const { user_id } = who.team_admin;
    expect(await rows('memberships', { user_id: uuid(user_id), org_id: uuid(who.other_org.org_id) })).toEqual([]);
    await signIn(page, who.team_admin);
    // It is asked for first: a list without it would not say whether the gateway lets one in who knows its id.
    await unchanged('memberships', {}, () => refused(page.request, 'POST', `${TEAMS}/${theirs}/join`, 403, 'forbidden'));
    let section = await open(page, 'teams', 'joinable_teams');
    const offered = await everyRow(section, TEAMS, () => page.reload());
    expect(offered).toContain(ours);
    expect(offered).not.toContain(theirs);

    // Nothing but the organization is in the way: the same person joins one of their own, and who is in the other joins that.
    section = await open(page, 'teams', 'joinable_teams');
    await turnToRow(section, ours);
    expect((await wrote(page, `${TEAMS}/${ours}/join`, () => act(section, 'join', ours, false))).status).toBe(201);
    expect(await heldBy(user_id, ours)).toEqual([expect.objectContaining({ org_id: uuid(who.org_admin.org_id), role: 'member' })]);
    const dual = await sessionOf(who.dual);
    expect((await everyItem(dual, `${TEAMS}?joinable=true`)).map(({ id }) => id)).toContain(theirs);
    expect((await send(dual, 'POST', `${TEAMS}/${theirs}/join`)).status).toBe(201);
    expect(await heldBy(who.dual.user_id, theirs)).toEqual([expect.objectContaining({ org_id: uuid(who.other_org.org_id), role: 'member' })]);
  } finally {
    // Whoever joined is out again: everybody else's cases go by who is in which team.
    for (const team of made) await done(admin, 'DELETE', `${TEAMS}/${team}`);
  }
});

const TEAM_KEYS = 'teams/team_keys';
const isListed = (key: Row): boolean => isLive(key) && key['state'] !== 'pending_claim';

proves(TEAM_KEYS, 'the_keys_of_a_team_are_those_of_the_database', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const team = await makeTeam(admin, who.org_admin.org_id, 'team-of-keys');
  const first = await staff(admin, team, 'keyed');
  const made = [first.id];
  for (let n = 1; n < 60; n += 1) {
    made.push((await makeKey(admin, `keyed-${String(n)}`, { team_id: team, owner: { user_id: first.user } })).id);
  }
  const [, blocked = '', revoked = ''] = made;
  await done(admin, 'POST', `${KEYS}/${blocked}/block`);
  await done(admin, 'POST', `${KEYS}/${revoked}/revoke`);
  const due = idsOf((await rows('api_keys', { team_id: uuid(team) })).filter(isListed));
  expect(due).toEqual([...made].sort());

  await signIn(page, who.org_admin);
  const section = await open(page, 'teams', 'team_keys');
  await choose(section, TEAM, who.second_team);
  await expect(section.getByRole('table')).toBeVisible();
  expect((await everyRow(section, KEYS, () => choose(section, TEAM, team))).sort()).toEqual(due);
  await choose(section, TEAM, who.second_team);
  await expect(section.getByRole('table')).toBeVisible();
  await choose(section, TEAM, team);
  await turnToRow(section, blocked);
  await expect(lineOf(section, blocked)).toContainText('keyed-1');
  const told = await everyItem(admin, `${KEYS}?team_id=${team}`);
  for (const key of await rows('api_keys', { team_id: uuid(team) })) {
    expect(told.find(({ id }) => id === ulid(String(key['id'])))).toMatchObject({ name: key['name'], state: key['state'] });
  }
  await refused(admin, 'GET', `${KEYS}?team_id=unheard-of`, 400, 'invalid_request');
});

proves(TEAM_KEYS, 'nobody_lists_the_keys_of_others', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { team_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  await makeKey(admin, 'keyed-of-member', { owner: { user_id: who.member.user_id } });
  await makeKey(admin, 'keyed-of-theirs', { team_id: who.other_org.team_id, owner: { user_id: who.dual.user_id } });
  const list = async (as: APIRequestContext, team: string) => (await everyItem(as, `${KEYS}?team_id=${team}`)).map(({ id }) => id as string).sort();
  const held = async (holding: Row) => idsOf((await rows('api_keys', holding)).filter(isListed));
  const all = await held({ team_id: uuid(team_id) });
  await each(['admin', 'platform_viewer', 'org_admin', 'team_admin', 'viewer'], async (as) => expect(await list(as, team_id)).toEqual(all));
  await each(['member'], async (as) => {
    expect(await list(as, team_id)).toEqual(await held({ team_id: uuid(team_id), owner_user_id: uuid(who.member.user_id) }));
  });
  expect((await list(admin, who.other_org.team_id)).length).toBeGreaterThan(0);
  await each(['org_admin', 'team_admin', 'viewer', 'member'], async (as) => expect(await list(as, who.other_org.team_id)).toEqual([]));
  await closedTo(page, 'teams', 'member');
});

const MEMBER_SPEND = 'teams/spend_by_member';
/** The day `from` days after today, as the gateway writes it. */
const day = (from: number): string => new Date(Date.now() + from * 86_400_000).toISOString().slice(0, 10);
const total = (of: readonly Row[], column: string): number =>
  of.reduce((sum, one) => sum + Math.round(Number(one[column]) * 1e9), 0) / 1e9;

proves(MEMBER_SPEND, 'what_each_member_spends_is_what_their_requests_cost', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'spent-model');
  const team = await makeTeam(admin, who.org_admin.org_id, 'team-spending');
  const [one, two] = [await staff(admin, team, 'spender-one'), await staff(admin, team, 'spender-two')];
  await settled();
  for (const { secret } of [one, one, two]) expect((await chat(secret, model.name)).status).toBe(200);
  const path = (from: string, to: string) => `/admin/v1/spend?scope_type=team&scope_id=${team}&group_by=user&from=${from}&to=${to}`;
  const read = async (as: APIRequestContext, from = day(-1), to = day(1)): Promise<Row[]> => everyItem(as, path(from, to));
  // 1000 tokens read and 100 written each time, at the prices of gpt-4o.
  for (const [{ user, membership }, requests, cost] of [[one, 2, 0.007], [two, 1, 0.0035]] as const) {
    const rolled = () => rows('spend_rollups', { scope_type: 'membership', scope_id: membership, period_type: 'day' });
    await expect.poll(async () => [total(await rolled(), 'requests'), total(await rolled(), 'cost')]).toEqual([requests, cost]);
    const events = await rows('spend_events', { team_id: uuid(team), user_id: uuid(user) });
    expect([events.length, total(events, 'cost')]).toEqual([requests, cost]);
    const items = (await read(admin)).filter((item) => item['user_id'] === user);
    expect([total(items, 'requests'), total(items, 'cost')]).toEqual([requests, cost]);
  }
  expect(total(await read(admin), 'cost')).toBe(0.0105);
  expect(await read(admin, day(-9), day(-2))).toEqual([]);

  await signIn(page, who.org_admin);
  const section = await open(page, 'teams', 'spend_by_member');
  await choose(section, TEAM, team);
  const shown = async () => {
    const cells = await tableFigures(section.getByRole('table').first(), [text('columns.user')]);
    // A member is told by the email or by the id.
    const of = ({ user }: Staff, name: string, column: string) =>
      cells
        .filter((cell) => cell.column === text(`columns.${column}`) && [name, user].some((words) => cell.row[0]?.includes(words)))
        .reduce((sum, { value }) => sum + Number(value.replace(/[^\d.]/g, '')), 0);
    return ['requests', 'cost'].flatMap((column) => [of(one, 'spender-one', column), of(two, 'spender-two', column)]);
  };
  await expect.poll(shown).toEqual([2, 1, 0.007, 0.0035]);
  const bar = section.getByRole('search');
  await bar.getByLabel(text('kit.window'), { exact: true }).selectOption('dates');
  const range = async (from: string, to: string) => {
    await bar.getByLabel(text('fields.from'), { exact: true }).fill(from);
    await bar.getByLabel(text('fields.to'), { exact: true }).fill(to);
    await press(section, 'apply_window');
  };
  await range(day(-400), day(0));
  await expect(section.getByRole('alert')).toContainText(text('kit.windowTooLong').replace('{{days}}', '366'));
  await range(day(-9), day(-2));
  await expect(section.getByText(text('kit.emptyWindow'), { exact: true })).toBeVisible();
  expect(await shown()).toEqual([0, 0, 0, 0]);
  const long = await send(admin, 'GET', path(day(-400), day(1)));
  expect(long.status, JSON.stringify(long.body)).toBe(422);

  await each(['platform_viewer', 'org_admin', 'billing_admin'], async (as) => expect(total(await read(as), 'cost')).toBe(0.0105));
  // It is a team that none of them is in.
  await each(['team_admin', 'viewer', 'member'], async (as) => {
    await refused(as, 'GET', path(day(-1), day(1)), 404, 'not_found');
  });
  const theirs = path(day(-1), day(1)).replace(team, who.org_admin.team_id);
  const whole = await everyItem(admin, theirs);
  await each(['team_admin', 'viewer'], async (as) => expect(await everyItem(as, theirs)).toEqual(whole));
  await closedTo(page, 'teams', 'member', 'billing_admin');
});

const DELETED_TEAMS = 'teams/deleted_teams_view';

proves(DELETED_TEAMS, 'a_deleted_team_is_listed_with_the_deleted', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const [gone, left] = [await makeTeam(admin, org_id, 'team-gone'), await makeTeam(admin, org_id, 'team-left')];
  await done(admin, 'DELETE', `${TEAMS}/${gone}`);
  const deleted = async (holding: Row = {}) => idsOf((await rows('teams', holding)).filter((one) => !isLive(one)));
  const list = async (as: APIRequestContext) => (await everyItem(as, `${TEAMS}?state=deleted`)).map(({ id }) => id as string).sort();
  await each(['admin', 'platform_viewer'], async (as) => expect(await list(as)).toEqual(await deleted()));
  await each(['org_admin'], async (as) => expect(await list(as)).toEqual(await deleted({ org_id: uuid(org_id) })));
  await each(['team_admin', 'viewer', 'member', 'billing_admin'], async (as) => expect(await list(as)).toEqual([]));

  await signIn(page, who.org_admin);
  let section = await open(page, 'teams', 'deleted_teams_view');
  await turnToRow(section, gone);
  await expect(lineOf(section, gone)).toContainText('team-gone');
  await expect(lineOf(section, gone)).toContainText(text('kit.yes'));
  await expect(rowButton(section, text('kit.actions'), gone)).toHaveCount(0);
  await expect(lineOf(section, left)).toHaveCount(0);
  section = await open(page, 'teams', 'crud');
  expect(await lookFor(section, TEAMS, 'team-left')).toEqual([left]);
  expect(await lookFor(section, TEAMS, 'team-gone')).toEqual([]);
  await expect(section.getByRole('table').first()).toContainText(text('kit.emptyFiltered'));

  await refused(admin, 'GET', `${TEAMS}?state=unheard-of`, 400, 'invalid_request');
  const { version } = await teamRow(gone);
  await unchanged('teams', { id: uuid(gone) }, () =>
    refused(admin, 'PATCH', `${TEAMS}/${gone}`, 404, 'not_found', { version, body: { name: 'team-back' } }),
  );
});

const USER_CRUD = 'users/crud';

/** What signing in with `who` is answered with. */
async function signInOf({ email, password }: Credentials): Promise<{ status: number; body: Reply['body'] }> {
  const reply = await fetch(`${people().base_url}/auth/v1/local/login`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ email, password }),
  });
  const said = await reply.text();
  return { status: reply.status, body: said === '' ? null : JSON.parse(said) };
}

proves(USER_CRUD, 'a_user_is_made_found_and_changed', async (page) => {
  test.setTimeout(120_000);
  const { org_id, team_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  await signIn(page, people().admin);
  let section = await open(page, 'users', 'crud');
  const panel = await openCreate(section);
  await fieldOf(panel, 'email').fill('person-made@tenants.test');
  await fieldOf(panel, 'platform_role').selectOption('billing_admin');
  const made = await wrote(page, USERS, () => press(panel, 'create'));
  expect([made.sent, made.status]).toEqual([{ email: 'person-made@tenants.test', platform_role: 'billing_admin' }, 201]);
  const id = made.body.id as string;
  const stored = await userRow(id);
  expect(stored).toMatchObject({
    email: 'person-made@tenants.test',
    platform_role: 'billing_admin',
    status: 'active',
    display_name: null,
    deleted_at: null,
    version: 1,
  });
  const other = await makeUser(admin, 'person-other');
  await done(admin, 'POST', `${TEAMS}/${team_id}/members`, { body: { user_id: other, role: 'viewer' } });

  // Each filter has what the database has for it.
  const live = async () => (await rows('users')).filter(isLive);
  const inMemberships = async (holding: Row) => new Set((await rows('memberships', holding)).map((one) => one['user_id']));
  const listed = async (asks: () => Promise<unknown>) => {
    section = await open(page, 'users', 'crud');
    return (await everyRow(section, USERS, asks)).sort();
  };
  expect(await listed(() => searchFor(section, 'person-'))).toEqual(
    idsOf((await live()).filter(({ email }) => String(email).includes('person-'))),
  );
  for (const role of ['billing_admin', 'viewer']) {
    const holders = await inMemberships({ role });
    expect(await listed(() => filterBy(section, 'role', role)), role).toEqual(
      idsOf((await live()).filter((one) => one['platform_role'] === role || holders.has(one['id']))),
    );
  }
  const members = await inMemberships({ org_id: uuid(org_id) });
  expect(await listed(() => filterBy(section, 'org_id', org_id))).toEqual(idsOf((await live()).filter((one) => members.has(one['id']))));

  section = await open(page, 'users', 'crud');
  // The list is of what was looked for: a name that changes would take the row out of it.
  await lookFor(section, USERS, 'person-');
  const form = formOf(await openRow(section, id), 'save');
  await expect(fieldOf(form, 'email')).toHaveValue('person-made@tenants.test');
  await fieldOf(form, 'email').fill('person-changed@tenants.test');
  await fieldOf(form, 'display_name').fill('Somebody Changed');
  await fieldOf(form, 'platform_role').selectOption('platform_viewer');
  const reply = await wrote(page, `${USERS}/${id}`, () => press(form, 'save'));
  const changes = { email: 'person-changed@tenants.test', display_name: 'Somebody Changed', platform_role: 'platform_viewer' };
  expect([reply.sent, reply.status]).toEqual([changes, 200]);
  await saved(form);
  expect(steady(await userRow(id))).toEqual({ ...steady(stored), ...changes });
  expect(await userRow(id)).toMatchObject({ version: 2 });
  expect(await done(admin, 'GET', `${USERS}/${id}`)).toMatchObject({ id, ...changes, status: 'active', version: 2 });

  await change(admin, `${USERS}/${id}`, { display_name: 'Somebody Else' });
  await fieldOf(form, 'display_name').fill('Somebody Late');
  await unchanged('users', { id: uuid(id) }, async () => {
    const late = await wrote(page, `${USERS}/${id}`, () => press(form, 'save'));
    expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
    await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toBeVisible();
  });
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(fieldOf(form, 'display_name')).toHaveValue('Somebody Else');
});

proves(USER_CRUD, 'a_blocked_user_is_out_until_unblocked', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'person-blocked-model');
  const user = await idOf(who.bare);
  const { team_id } = who.org_admin;
  const { id: membership } = await done(admin, 'POST', `${TEAMS}/${team_id}/members`, { body: { user_id: user, role: 'member' } });
  const [key, shut] = [
    await makeKey(admin, 'person-blocked-key', { owner: { user_id: user } }),
    await makeKey(admin, 'person-blocked-twice', { owner: { user_id: user } }),
  ];
  const stored = await userRow(user);
  try {
    let own = await sessionOf(who.bare);
    expect((await send(own, 'GET', '/admin/v1/me')).status).toBe(200);
    await chatIs(key.secret, model.name, 200);
    await done(admin, 'POST', `${KEYS}/${shut.id}/block`);

    await signIn(page, who.admin);
    const section = await open(page, 'users', 'crud');
    await lookFor(section, USERS, who.bare.email);
    expect((await wrote(page, `${USERS}/${user}/block`, () => act(section, 'block', user))).status).toBe(200);
    // Its sessions end by the number they were made with.
    const session_epoch = Number(stored['session_epoch']) + 1;
    expect(steady(await userRow(user))).toEqual({ ...steady(stored), status: 'disabled', session_epoch });
    expect((await keyRow(key.id))['block_reasons']).toEqual(['owner_disabled']);
    expect([...((await keyRow(shut.id))['block_reasons'] as string[])].sort()).toEqual(['admin', 'owner_disabled']);
    await until(401, () => send(own, 'GET', '/admin/v1/me'));
    await until(401, () => chat(key.secret, model.name));
    const barred = await signInOf(who.bare);
    expect([barred.status, barred.body]).toEqual([403, { code: 'account_disabled' }]);

    expect((await wrote(page, `${USERS}/${user}/unblock`, () => act(section, 'unblock', user, false))).status).toBe(200);
    expect(steady(await userRow(user))).toEqual({ ...steady(stored), session_epoch });
    own = await sessionOf(who.bare);
    expect((await send(own, 'GET', '/admin/v1/me')).status).toBe(200);
    await chatIs(key.secret, model.name, 200);
    // One that was blocked for a reason of its own stays so.
    expect((await keyRow(shut.id))['block_reasons']).toEqual(['admin']);
    expect((await chat(shut.secret, model.name)).status).toBe(401);
  } finally {
    // Everybody else's cases sign in as the same person.
    if ((await userRow(user))['status'] === 'disabled') await done(admin, 'POST', `${USERS}/${user}/unblock`);
    await done(admin, 'DELETE', `${TEAMS}/${team_id}/members/${membership}`);
  }
});

proves(USER_CRUD, 'a_deleted_user_takes_keys_and_memberships_along', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'person-deleted-model');
  const team = await makeTeam(admin, people().org_admin.org_id, 'team-of-the-deleted');
  const { user, id, secret } = await staff(admin, team, 'person-deleted');
  await chatIs(secret, model.name, 200);
  await signIn(page, people().admin);
  const section = await open(page, 'users', 'crud');
  await lookFor(section, USERS, 'person-deleted');
  const gone = await wrote(page, `${USERS}/${user}`, () => act(section, 'delete', user));
  expect(gone.status, JSON.stringify(gone.body)).toBe(200);
  await expect(lineOf(section, user)).toHaveCount(0);
  expect((await userRow(user))['deleted_at']).not.toBeNull();
  expect(await rows('memberships', { user_id: uuid(user) })).toEqual([]);
  expect((await keyRow(id))['state']).not.toBe('active');
  await until(401, () => chat(secret, model.name));
  await refused(admin, 'GET', `${USERS}/${user}`, 404, 'not_found');
});

proves(USER_CRUD, 'users_are_only_changed_by_who_stands_above_them', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const team = await makeTeam(admin, who.org_admin.org_id, 'team-below');
  const { user } = await staff(admin, team, 'person-below');
  const path = `${USERS}/${user}`;
  const { version } = await userRow(user);
  const body = { display_name: 'Nobody' };
  await unchanged('users', {}, async () => {
    await each(['platform_viewer', 'team_admin', 'viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'POST', USERS, 403, 'forbidden', { body: { email: 'person-refused@tenants.test' } });
      await refused(as, 'PATCH', path, 403, 'forbidden', { version, body });
      await refused(as, 'POST', `${path}/block`, 403, 'forbidden');
      await refused(as, 'DELETE', path, 403, 'forbidden');
    });
    await each(['team_admin', 'member', 'billing_admin'], (as) => refused(as, 'GET', path, 404, 'not_found'));
    const as = await sessionOf(who.org_admin);
    await refused(as, 'POST', USERS, 403, 'forbidden', { body: { email: 'person-refused@tenants.test' } });
    await refused(as, 'PATCH', path, 403, 'forbidden', { version, body: { platform_role: 'platform_viewer' } });
    // One of the platform, and one who is in another organization too.
    for (const id of [who.platform_viewer.user_id, who.dual.user_id]) await refused(as, 'POST', `${USERS}/${id}/block`, 403, 'forbidden');

    const [last, ...more] = await rows('users', { platform_role: 'platform_admin', status: 'active', deleted_at: null });
    expect(more).toEqual([]);
    const first = `${USERS}/${ulid(String(last?.['id']))}`;
    await refused(admin, 'POST', `${first}/block`, 409, 'cascade_conflict');
    await refused(admin, 'DELETE', first, 409, 'cascade_conflict');
    await refused(admin, 'PATCH', first, 409, 'cascade_conflict', { version: last?.['version'], body: { platform_role: 'platform_viewer' } });
    await refused(admin, 'PATCH', path, 428, 'precondition_required', { body });
    await refused(admin, 'PATCH', path, 409, 'version_conflict', { version: Number(version) + 1, body });
    await refused(admin, 'POST', USERS, 409, 'conflict', { body: { email: 'Person-Below@tenants.test' } });

    await signIn(page, who.admin);
    const panel = await openCreate(await open(page, 'users', 'crud'));
    await fieldOf(panel, 'email').fill('person-without-address');
    expect((await wrote(page, USERS, () => press(panel, 'create'))).status).toBe(400);
    await expect(panel.getByRole('alert')).toContainText('email must contain `@`');
    await fieldOf(panel, 'email').fill('person-below@tenants.test');
    expect((await wrote(page, USERS, () => press(panel, 'create'))).status).toBe(409);
    // It is the address that is taken: there is nothing to reload.
    await lacking('D55', /element\(s\) not found/, () =>
      expect(panel.getByRole('alert').filter({ hasText: /email|already/i })).toBeVisible({ timeout: 3_000 }),
    );
  });
  // Somebody who is only in their organization is theirs to change.
  await change(await sessionOf(who.org_admin), path, body);
  expect(await userRow(user)).toMatchObject(body);

  await become(page, who.platform_viewer);
  let section = await open(page, 'users', 'crud');
  expect(await lookFor(section, USERS, 'person-below')).toEqual([user]);
  await expect(writesOf(section, 'create')).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), user)).toHaveCount(0);
  await become(page, who.org_admin);
  section = await open(page, 'users', 'crud');
  await expect(section.getByRole('table').first()).toBeVisible();
  await lacking('D68', /toHaveCount[\s\S]*Received: +1/, () => expect(writesOf(section, 'create')).toHaveCount(0, { timeout: 3_000 }));
  await closedTo(page, 'users', 'team_admin', 'member', 'billing_admin');
});

const USER_BULK = 'users/bulk_create_and_update';

proves(USER_BULK, 'users_are_made_and_changed_in_bulk', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await signIn(page, people().admin);
  let section = await open(page, 'users', 'bulk_create_and_update');
  const items = [
    { email: 'crowd-a@tenants.test', platform_role: 'platform_viewer' },
    { email: 'crowd-c@tenants.test' },
    { email: 'crowd-b@tenants.test', platform_role: 'billing_admin' },
  ];
  const count = (await rows('users')).length;
  let form = formOf(section, 'bulk_create');
  await fieldOf(form, 'items').fill(JSON.stringify(items));
  const made = await wrote(page, `${USERS}/bulk-create`, () => press(form, 'bulk_create'));
  expect([made.sent, made.status]).toEqual([{ items }, 201]);
  const ids = (made.body.results as { id: string }[]).map(({ id }) => id);
  const stored: Row[] = [];
  for (const id of ids) stored.push(await userRow(id));
  expect(stored.map(({ email, platform_role }) => [email, platform_role])).toEqual(
    items.map(({ email, platform_role = null }) => [email, platform_role]),
  );
  expect((await rows('users')).length).toBe(count + 3);

  form = formOf(section, 'bulk_update');
  const [one, two, three] = stored;
  const updates = [
    { id: ids[0], version: one?.['version'], display_name: 'Crowd A' },
    { id: ids[1], version: two?.['version'], platform_role: 'platform_viewer' },
  ];
  await fieldOf(form, 'items').fill(JSON.stringify(updates));
  const changed = await wrote(page, `${USERS}/bulk-update`, () => press(form, 'bulk_update'));
  expect([changed.sent, changed.status]).toEqual([{ items: updates }, 200]);
  expect(changed.body.results).toEqual(updates.map(({ id, version }) => ({ id, version: Number(version) + 1 })));
  const after = await Promise.all(ids.map(userRow));
  expect(after.map(steady)).toEqual([
    { ...steady(one ?? {}), display_name: 'Crowd A' },
    { ...steady(two ?? {}), platform_role: 'platform_viewer' },
    steady(three ?? {}),
  ]);
  section = await open(page, 'users', 'crud');
  expect((await lookFor(section, USERS, 'crowd-')).sort()).toEqual([...ids].sort());

  // The same request once more makes nobody.
  const once = randomUUID();
  const again = { body: { items: [{ email: 'crowd-once@tenants.test' }] }, once };
  const first = await done(admin, 'POST', `${USERS}/bulk-create`, again);
  expect(await done(admin, 'POST', `${USERS}/bulk-create`, again)).toEqual(first);
  expect(await rows('users', { email: 'crowd-once@tenants.test' })).toHaveLength(1);
});

/** The answer to `items`. One person has ten calls of this kind in any minute, and one that is refused for that does
 * not count: it is sent again until there is room for it. */
async function inTurn(as: APIRequestContext, path: string, items: readonly unknown[]): Promise<Reply> {
  const ask = () => send(as, 'POST', path, { body: { items } });
  let reply = await ask();
  const answered = async () => {
    if (reply.status === 429) reply = await ask();
    return reply.status;
  };
  await expect.poll(answered, { timeout: 65_000, intervals: [1_000] }).not.toBe(429);
  return reply;
}

proves(USER_BULK, 'one_bad_item_keeps_all_of_them_out', async (page) => {
  // What the case before has used up of the calls of the administrator may have to pass first.
  test.setTimeout(180_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const [one, two] = [await makeUser(admin, 'mob-one'), await makeUser(admin, 'mob-two')];
  const create = `${USERS}/bulk-create`;
  const update = `${USERS}/bulk-update`;
  await unchanged('users', {}, async () => {
    await each(['platform_viewer', 'org_admin', 'team_admin', 'viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'POST', create, 403, 'forbidden', { body: { items: [{ email: 'mob-new@tenants.test' }] } });
    });
    await each(['platform_viewer', 'member', 'billing_admin'], async (as) => {
      await refused(as, 'POST', update, 403, 'forbidden', { body: { items: [{ id: one, version: 1, display_name: 'Mob' }] } });
    });

    await signIn(page, who.admin);
    let form = formOf(await open(page, 'users', 'bulk_create_and_update'), 'bulk_create');
    await fieldOf(form, 'items').fill(JSON.stringify([{ email: 'mob-new@tenants.test' }, { email: 'mob-without-address' }]));
    expect((await wrote(page, create, () => press(form, 'bulk_create'))).status).toBe(400);
    await expect(form.getByRole('alert')).toContainText('nothing was written');
    await lacking('D54', /element\(s\) not found/, () =>
      expect(form.getByRole('alert').filter({ hasText: /must contain/ })).toBeVisible({ timeout: 3_000 }),
    );
    await fieldOf(form, 'items').fill('[{"email": ');
    await writesNothing(page, async () => {
      await press(form, 'bulk_create');
      await expect(fieldOf(form, 'items')).toHaveAttribute('aria-invalid', 'true');
    });

    await become(page, who.org_admin);
    form = formOf(await open(page, 'users', 'bulk_create_and_update'), 'bulk_create');
    await fieldOf(form, 'items').fill(JSON.stringify([{ email: 'mob-new@tenants.test' }]));
    expect((await wrote(page, create, () => press(form, 'bulk_create'))).status).toBe(403);
    await expect(form.getByRole('alert')).toHaveText(REFUSED);
    await lacking('D68', /toHaveCount[\s\S]*Received: +1/, () => expect(form).toHaveCount(0, { timeout: 3_000 }));

    const twice = await inTurn(admin, create, [{ email: 'mob-new@tenants.test' }, { email: 'mob-one@tenants.test' }]);
    expect([twice.status, twice.body.error.code, twice.body.error.details]).toEqual([409, 'conflict', { index: 1 }]);
    const stale = [{ id: one, version: 1, display_name: 'Mob' }, { id: two, version: 9, display_name: 'Mob' }];
    const late = await inTurn(admin, update, stale);
    expect([late.status, late.body.error.details]).toEqual([409, { index: 1 }]);
    const many = Array.from({ length: 101 }, (_, n) => ({ email: `mob-${String(n)}@tenants.test` }));
    for (const [path, items] of [[create, []], [create, many], [update, []]] as const) {
      const none = await inTurn(admin, path, items);
      expect([none.status, none.body.error.code]).toEqual([400, 'invalid_request']);
    }
  });
  // What is theirs they may change, several at a time too.
  const team = await makeTeam(admin, who.org_admin.org_id, 'team-of-the-mob');
  await done(admin, 'POST', `${TEAMS}/${team}/members`, { body: { user_id: one, role: 'member' } });
  const { version } = await userRow(one);
  await done(await sessionOf(who.org_admin), 'POST', update, { body: { items: [{ id: one, version, display_name: 'Mob' }] } });
  expect(await userRow(one)).toMatchObject({ display_name: 'Mob' });

  await become(page, who.platform_viewer);
  await open(page, 'users', 'crud');
  const link = directoryOf(page).getByRole('link', { name: text('pages.users.bulk_create_and_update'), exact: true });
  await expect(link).toHaveCount(0);
});

const ROLES = 'users/roles';

proves(ROLES, 'the_table_of_roles_says_what_each_may_do', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const { roles } = (await done(admin, 'GET', '/admin/v1/meta/roles')) as { roles: { name: string; permissions: string[] }[] };
  expect(roles.map(({ name }) => name)).toEqual(expect.arrayContaining(['platform_admin', 'org_admin', 'member']));
  await each(['member', 'bare'], async (as) => expect((await done(as, 'GET', '/admin/v1/meta/roles')).roles).toEqual(roles));
  const nobody = await fetch(`${people().base_url}/admin/v1/meta/roles`);
  expect([nobody.status, ((await nobody.json()) as Reply['body']).error.code]).toEqual([401, 'unauthenticated']);

  await signIn(page, who.platform_viewer);
  const section = await open(page, 'users', 'roles');
  await turnToRow(section, roles[0]?.name ?? '');
  await expect(rowButton(section, text('actions.details'), '[a-z_]+')).toHaveCount(roles.length);
  for (const { name, permissions } of roles) {
    await expect(lineOf(section, name)).toContainText(text(`options.role.${name}`));
    if (permissions.length === 0) continue;
    const details = await openRow(section, name);
    await expect.poll(() => toldIn(details), name).toEqual(toldOf(permissions));
    await page.keyboard.press('Escape');
  }

  // Who has a role may do what the table says of it.
  const without = async (name: 'admin' | 'org_admin' | 'member', role: string) => {
    const mine = (await done(await sessionOf(who[name]), 'GET', '/admin/v1/me')).permissions as string[];
    const due = roles.find((one) => one.name === role)?.permissions ?? [];
    return due.filter((permission) => !mine.includes(permission));
  };
  expect(await without('admin', 'platform_admin')).toEqual([]);
  expect(await without('member', 'member')).toEqual([]);
  expect(await without('org_admin', 'org_admin')).toEqual([]);

  await page.context().clearCookies();
  await page.reload();
  await expect(page.getByRole('heading', { name: text('login.title'), exact: true })).toBeVisible();
  await closedTo(page, 'users', 'team_admin', 'member', 'billing_admin');
});

const INVITE = 'users/invite_and_resend';

/** Has the gateway send its mails to `server`; what takes that back. */
async function mailsThrough(admin: APIRequestContext, server: Awaited<ReturnType<typeof mailServer>>): Promise<() => Promise<void>> {
  const { host, port, ca } = server;
  const { id } = await done(admin, 'POST', '/admin/v1/alert-channels', {
    body: { kind: 'smtp', config: { host, port, sender: 'console@tenants.test', tls_ca_pem: ca }, credential_id: null, owner_org: null },
  });
  await settled();
  return async () => {
    // It may have been taken back in the middle of a case.
    expect([200, 204, 404]).toContain((await send(admin, 'DELETE', `/admin/v1/alert-channels/${id}`)).status);
    await settled();
  };
}

/** The links to the page of invitations in the mails to `email`, in their order. */
function linksTo(mails: readonly Mail[], email: string): URL[] {
  return mails
    .filter(({ to }) => to.some((address) => address.includes(email)))
    .flatMap(({ text: raw }) => {
      const joined = raw.replace(/=\r?\n/g, '');
      const plain = /quoted-printable/i.test(raw) ? joined.replace(/=([0-9A-F]{2})/g, (_, code: string) => String.fromCharCode(parseInt(code, 16))) : raw;
      return [...plain.matchAll(/https?:\/\/\S+\/onboarding\?\S+/g)].map(([link]) => new URL(link));
    });
}

const tokenOf = (link: URL | undefined): string => link?.searchParams.get('invite') ?? '';

/** What the gateway says of an invitation to whoever has its link. */
async function onboardingOf(link: URL | undefined): Promise<{ status: number; body: Reply['body'] }> {
  const reply = await fetch(`${people().base_url}/onboarding/get_token?invite_link=${encodeURIComponent(tokenOf(link))}`);
  return { status: reply.status, body: await reply.json() };
}

/** The invitations of the organization of `org_admin`, on the page. */
async function invitationsOf(page: Page): Promise<Locator> {
  const section = await open(page, 'users', 'invite_and_resend');
  await choose(section, ORGANIZATION, people().org_admin.org_id);
  await expect(section.getByRole('table').first()).toBeVisible();
  return section;
}

/** The form that invites `email` to `role` of the team of `org_admin`, filled in. */
async function invitationTo(section: Locator, email: string, role: string): Promise<Locator> {
  const panel = await openCreate(section);
  await fieldOf(panel, 'email').fill(email);
  await fieldOf(panel, 'role').selectOption(role);
  await fieldOf(panel, 'team_id').fill(people().org_admin.team_id);
  return panel;
}

/** Invites `email` to `role` of the team of `org_admin`; the answer. */
async function invites(section: Locator, email: string, role: string): Promise<Written> {
  const panel = await invitationTo(section, email, role);
  return wrote(section.page(), INVITATIONS, () => press(panel, 'create'));
}

proves(INVITE, 'an_invitation_reaches_its_reader_who_sets_a_password', async (page) => {
  test.setTimeout(150_000);
  const { org_id, team_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const server = await mailServer();
  const undo = await mailsThrough(admin, server);
  const email = 'invited@tenants.test';
  try {
    await signIn(page, people().org_admin);
    const made = await invites(await invitationsOf(page), email, 'member');
    expect([made.sent, made.status], JSON.stringify(made.body)).toEqual([{ org_id, email, role: 'member', team_id }, 201]);
    const id = made.body.id as string;
    const stored = await row('invitations', { id: uuid(id) });
    expect(stored).toMatchObject({ email, org_id: uuid(org_id), team_id: uuid(team_id), role: 'member', accepted_at: null, revoked_at: null });
    expect(Date.parse(String(stored['expires_at']))).toBe(Date.parse(made.body.expires_at));
    const section = await invitationsOf(page);
    await turnToRow(section, id);
    await expect(lineOf(section, id)).toContainText(email);

    await expect.poll(async () => linksTo(await server.mails(), email).length).toBe(1);
    const [link] = linksTo(await server.mails(), email);
    const token = tokenOf(link);
    expect(token.length).toBeGreaterThan(20);
    // Neither the answer nor the database has what lets one in.
    expect(JSON.stringify([made.body, stored])).not.toContain(token);
    expect((await signInOf({ email, password: randomUUID() })).status).toBe(401);

    await page.context().clearCookies();
    await page.goto(`${people().base_url}${link?.pathname ?? ''}${link?.search ?? ''}`);
    const password = page.getByLabel(text('fields.new_password'), { exact: true });
    await lacking('D21', /element\(s\) not found/, () => expect(password).toBeVisible({ timeout: 3_000 }));
    // With the name the page looks for, the same link does what it should.
    await page.goto(consoleUrl(`/onboarding?invite_link=${encodeURIComponent(token)}`));
    const chosen = `Aa1-${randomUUID()}`;
    await password.fill(chosen);
    const claimed = await wrote(page, '/onboarding/claim_token', () => press(formOf(page.getByRole('main'), 'set_password'), 'set_password'));
    expect(claimed.status).toBe(200);
    const user = await row('users', { email });
    expect(user).toMatchObject({ status: 'active', deleted_at: null });
    expect((await row('invitations', { id: uuid(id) }))['accepted_at']).not.toBeNull();
    expect(await row('memberships', { user_id: user['id'] })).toMatchObject({ org_id: uuid(org_id), team_id: uuid(team_id), role: 'member' });
    const own = await sessionOf({ email, password: chosen });
    expect((await done(own, 'GET', '/admin/v1/me')).permissions.length).toBeGreaterThan(0);
    // It is good for one account, and nothing is left to send again.
    expect(await onboardingOf(link)).toEqual({ status: 409, body: { code: 'already_accepted' } });
    await refused(await sessionOf(people().org_admin), 'POST', `${INVITATIONS}/${id}/resend`, 409, 'already_accepted');
    await done(admin, 'DELETE', `${USERS}/${ulid(String(user['id']))}`);
  } finally {
    await undo();
  }
});

proves(INVITE, 'a_link_ends_with_the_next_one_and_with_the_invitation', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const server = await mailServer();
  const undo = await mailsThrough(admin, server);
  const email = 'invited-again@tenants.test';
  const links = async (n: number) => {
    await expect.poll(async () => linksTo(await server.mails(), email).length).toBe(n);
    return linksTo(await server.mails(), email);
  };
  try {
    await signIn(page, people().org_admin);
    const made = await invites(await invitationsOf(page), email, 'viewer');
    expect(made.status, JSON.stringify(made.body)).toBe(201);
    const id = made.body.id as string;
    const stored = await row('invitations', { id: uuid(id) });
    const [first] = await links(1);
    expect((await onboardingOf(first)).status).toBe(200);
    const section = await invitationsOf(page);
    const resent = await wrote(page, `${INVITATIONS}/${id}/resend`, () => act(section, 'resend', id, false));
    expect(resent.status, JSON.stringify(resent.body)).toBe(200);
    const [, second] = await links(2);
    expect(tokenOf(second)).not.toBe(tokenOf(first));
    const after = await row('invitations', { id: uuid(id) });
    expect(after['token_sha256']).not.toBe(stored['token_sha256']);
    expect({ ...after, token_sha256: null }).toEqual({ ...stored, token_sha256: null });
    expect(await onboardingOf(first)).toEqual({ status: 400, body: { code: 'invalid_token' } });
    expect((await onboardingOf(second)).status).toBe(200);

    // When it cannot be sent again, the link that was sent last is still good.
    await undo();
    const as = await sessionOf(people().org_admin);
    await unchanged('invitations', { id: uuid(id) }, () => refused(as, 'POST', `${INVITATIONS}/${id}/resend`, 503, 'delivery_failed'));
    expect((await onboardingOf(second)).status).toBe(200);

    expect((await wrote(page, `${INVITATIONS}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
    expect((await row('invitations', { id: uuid(id) }))['revoked_at']).not.toBeNull();
    expect(await onboardingOf(second)).toEqual({ status: 410, body: { code: 'invitation_revoked' } });
    await refused(as, 'POST', `${INVITATIONS}/${id}/resend`, 410, 'invitation_revoked');
    expect(await rows('users', { email })).toEqual([]);
  } finally {
    await undo();
  }
});

proves(INVITE, 'nobody_is_invited_who_may_not_be_or_cannot_be_told', async (page) => {
  // Up to a minute of it waits for the next one to begin.
  test.setTimeout(210_000);
  const who = people();
  const { org_id, team_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const body = { org_id, team_id, email: 'invited-never@tenants.test', role: 'member' };
  await unchanged('invitations', {}, async () => {
    await each(['platform_viewer', 'member', 'billing_admin', 'viewer'], (as) => refused(as, 'POST', INVITATIONS, 403, 'forbidden', { body }));
    await each(['team_admin'], (as) => refused(as, 'POST', INVITATIONS, 403, 'forbidden', { body: { org_id, email: body.email, role: 'org_admin' } }));
    await each(['org_admin'], (as) =>
      refused(as, 'POST', INVITATIONS, 403, 'forbidden', { body: { ...body, org_id: who.other_org.org_id, team_id: who.other_org.team_id } }),
    );
    // The role of a member is one of a team: without a team it is above what anybody may give.
    await refused(admin, 'POST', INVITATIONS, 403, 'forbidden', { body: { org_id, email: body.email, role: 'member' } });
    await refused(admin, 'POST', INVITATIONS, 400, 'invalid_request', { body: { ...body, email: 'invited-without-address' } });
    // Without a server for mails nobody can be told: no invitation is left that nobody knows of.
    await refused(admin, 'POST', INVITATIONS, 503, 'unavailable', { body });
    expect(await rows('invitations', { email: body.email })).toEqual([]);

    // Each try that could have been sent counts: 30 in a minute. They are counted by the minutes of the clock,
    // and those of the last one fade out over the next, so all of them are sent in one that has just begun.
    await signIn(page, who.dual);
    const section = await invitationsOf(page);
    const panel = await invitationTo(section, body.email, 'member');
    const as = await sessionOf(who.dual);
    const second = () => new Date().getUTCSeconds();
    await expect.poll(() => second() >= 2 && second() < 10, { timeout: 65_000 }).toBe(true);
    const tries: number[] = [];
    while (!tries.includes(429) && tries.length < 40) tries.push((await send(as, 'POST', INVITATIONS, { body })).status);
    expect(tries).toEqual([...Array.from({ length: 30 }, () => 503), 429]);
    const late = await wrote(page, INVITATIONS, () => press(panel, 'create'));
    expect([late.status, late.body.error.code]).toEqual([429, 'rate_limited']);
    const wait = new RegExp(text('shell.rateLimited').replace('{{seconds}}', '\\d+'));
    await expect(section.getByRole('alert').filter({ hasText: wait })).toBeVisible();
  });
  await become(page, who.platform_viewer);
  await invitationsOf(page);
  await expect(writesOf(page.getByRole('main'), 'create')).toHaveCount(0);
  await closedTo(page, 'users', 'member', 'billing_admin');
});

const USER_DEFAULTS = 'users/default_user_settings';

proves(USER_DEFAULTS, 'a_new_user_starts_with_the_default_role', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const before = await makeUser(admin, 'starter-before');
  const kept = await userRow(before);
  expect(kept).toMatchObject({ platform_role: null });
  const { version = 0 } = await defaultsOf(admin, 'user');
  const path = `${DEFAULTS}/user`;
  const role = (form: Locator) => form.getByLabel(text('settings.user_defaults.platform_role'), { exact: true });
  try {
    await signIn(page, people().admin);
    let form = await defaultsForm(page, 'users', 'default_user_settings');
    await expect(role(form).getByRole('option')).toHaveCount(2);
    await role(form).selectOption('platform_viewer');
    const reply = await wrote(page, path, () => press(form, 'save'));
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    await saved(form);
    const stored = await row('settings', { namespace: 'tenant-defaults.user' });
    expect(stored).toMatchObject({ value: { platform_role: 'platform_viewer' }, version: version + 1 });
    expect((await defaultsOf(admin, 'user')).value).toEqual(stored['value']);

    // Made on the page, with no role chosen there.
    const panel = await openCreate(await open(page, 'users', 'crud'));
    await fieldOf(panel, 'email').fill('starter-after@tenants.test');
    const made = await wrote(page, USERS, () => press(panel, 'create'));
    expect([made.sent, made.status]).toEqual([{ email: 'starter-after@tenants.test' }, 201]);
    expect(await userRow(made.body.id)).toMatchObject({ platform_role: 'platform_viewer' });
    const own = await makeUser(admin, 'starter-own', { platform_role: 'billing_admin' });
    expect(await userRow(own)).toMatchObject({ platform_role: 'billing_admin' });
    expect(await userRow(before)).toEqual(kept);

    form = await defaultsForm(page, 'users', 'default_user_settings');
    await expect(role(form)).toHaveValue('platform_viewer');
    await role(form).selectOption('');
    expect((await wrote(page, path, () => press(form, 'save'))).status).toBe(200);
    expect(await userRow(await makeUser(admin, 'starter-undone'))).toMatchObject({ platform_role: null });
  } finally {
    await storeDefaults(admin, 'user', { platform_role: null });
  }
});

proves(USER_DEFAULTS, 'only_the_platform_sets_the_default_role', async (page) => {
  const admin = await sessionOf(people().admin);
  await storeDefaults(admin, 'user', { platform_role: null });
  const path = `${DEFAULTS}/user`;
  const { version } = await defaultsOf(admin, 'user');
  const body = { platform_role: 'platform_viewer' };
  await unchanged('settings', { namespace: 'tenant-defaults.user' }, async () => {
    await each(['platform_viewer', 'org_admin', 'team_admin', 'member', 'billing_admin'], (as) =>
      refused(as, 'PUT', path, 403, 'forbidden', { version, body }),
    );
    for (const platform_role of ['platform_admin', 'billing_admin']) {
      await refused(admin, 'PUT', path, 422, 'validation_failed', { version, body: { platform_role } });
    }
    await refused(admin, 'PUT', path, 428, 'precondition_required', { body });
    await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(version) + 1, body });
  });
  await signIn(page, people().platform_viewer);
  const form = await defaultsForm(page, 'users', 'default_user_settings');
  await expect(form.getByLabel(text('settings.user_defaults.platform_role'), { exact: true })).toBeDisabled();
  await expect(buttonOf(form, 'save')).toHaveCount(0);
  await become(page, people().org_admin);
  await open(page, 'users', 'crud');
  const link = directoryOf(page).getByRole('link', { name: text('pages.users.default_user_settings'), exact: true });
  await expect(link).toHaveCount(0);
});

proves('users/user_detail', 'a_user_is_shown_as_the_database_has_them', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const team = await makeTeam(admin, who.org_admin.org_id, 'team-detailed');
  const { user } = await staff(admin, team, 'detailed');
  const path = `${USERS}/${user}`;
  await change(admin, path, { display_name: 'Detailed One' });
  const told = (await done(admin, 'GET', path)) as Row;
  const stored = await userRow(user);
  expect(told).toMatchObject({ id: user, email: 'detailed@tenants.test', status: 'active', display_name: 'Detailed One' });
  for (const [name, value] of Object.entries(told)) if (name !== 'id' && name in stored) expect(value, name).toEqual(stored[name]);
  expect(Object.keys(told).filter((name) => /password|hash|secret|token/i.test(name))).toEqual([]);

  await signIn(page, who.org_admin);
  const shown = async () => {
    const section = await open(page, 'users', 'user_detail');
    await choose(section, USER, user);
    await expect(section.getByText('detailed@tenants.test', { exact: true }).first()).toBeVisible();
    return Object.fromEntries((await cardFigures(section)).map(({ column, value }) => [column, value]));
  };
  /** What the page has of the user as `told`: every field of the answer, and "None" for the one that has no value. */
  const due = (display_name: string, version: number): Record<string, string> => ({
    ID: user,
    Email: 'detailed@tenants.test',
    Status: 'active',
    'Platform role': text('kit.none'),
    'Display name': display_name,
    'Allowed vector stores': text('kit.none'),
    Version: String(version),
  });
  expect(Object.keys(told).sort()).toEqual(['allowed_vector_stores', 'display_name', 'email', 'id', 'platform_role', 'status', 'version']);
  expect(await shown()).toEqual(due('Detailed One', Number(stored['version'])));
  await change(admin, path, { display_name: 'Detailed Two' });
  expect(await shown()).toEqual(due('Detailed Two', Number(stored['version']) + 1));
  // It is to have the keys of the user as well, the teams and the spend (design, line 7333).
  for (const part of [/\bkeys\b/i, /\bteams\b/i, /\bspen[dt]\b/i]) {
    const section = page.getByRole('region', { name: text('pages.users.user_detail'), exact: true });
    await lacking('D218', /Received string:/, () => expect(section).toContainText(part, { timeout: 3_000 }));
  }

  await each(['platform_viewer', 'org_admin'], async (as) => expect(await done(as, 'GET', path)).toMatchObject({ id: user }));
  await each(['team_admin', 'member', 'billing_admin'], (as) => refused(as, 'GET', path, 404, 'not_found'));
  const gone = await makeUser(admin, 'detailed-gone');
  await done(admin, 'DELETE', `${USERS}/${gone}`);
  // Somebody of no organization is nobody to the administrator of one.
  const stranger = await makeUser(admin, 'detailed-stranger');
  const { user: foreigner } = await staff(admin, who.other_org.team_id, 'detailed-elsewhere');
  for (const id of [stranger, foreigner]) await refused(await sessionOf(who.org_admin), 'GET', `${USERS}/${id}`, 404, 'not_found');
  for (const id of [gone, 'unheard-of']) await refused(admin, 'GET', `${USERS}/${id}`, 404, 'not_found');
  const section = await open(page, 'users', 'user_detail');
  await choose(section, USER, stranger);
  await expect(section.getByRole('alert')).toBeVisible();
  await closedTo(page, 'users', 'team_admin', 'member', 'billing_admin');
});
