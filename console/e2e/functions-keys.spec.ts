import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  chat,
  chatIs,
  done,
  everyItem,
  lacking,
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
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import { signIn } from './support/login';
import {
  act,
  addNames,
  choose,
  confirm,
  everyRow,
  filterBy,
  openCreate,
  openRow,
  openSection,
  rowButton,
  searchFor,
  secretShown,
  tableFigures,
  text,
  turnToRow,
} from './support/pages';

const KEYS = '/admin/v1/keys';

/** The page of keys, opened by whoever is signed in; its list. */
async function keysPage(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/api-keys'));
  return openSection(page, 'api-keys', 'list_filter_search');
}

const keyRow = (id: string): Promise<Row> => row('api_keys', { id: uuid(id) });

/** The page a key is made on, opened from the list; its form. */
async function newKeyForm(page: Page): Promise<Locator> {
  await keysPage(page);
  await page.getByRole('link', { name: text('actions.create_key'), exact: true }).click();
  return page.getByRole('form', { name: text('create_key.title'), exact: true });
}

/** Gives the organization of `org_admin` the `tags`. */
async function makeTags(as: APIRequestContext, ...tags: string[]): Promise<void> {
  for (const name of tags) await done(as, 'POST', '/admin/v1/tags', { body: { org_id: people().org_admin.org_id, name } });
}

/** Has the team of `org_admin` allow `allowed_tags` and no others: its keys may have no more than that. */
async function teamAllows(as: APIRequestContext, ...allowed_tags: string[]): Promise<void> {
  const path = `/admin/v1/teams/${people().org_admin.team_id}`;
  const { version } = await done(as, 'GET', path);
  await done(as, 'PATCH', path, { version, body: { allowed_tags } });
}

/** Makes a key on its own page out of what `fill` types there. */
async function keyFromPage(page: Page, name: string, fill: (form: Locator) => Promise<void>): Promise<{ id: string; secret: string }> {
  const form = await newKeyForm(page);
  await form.getByLabel('Name', { exact: true }).fill(name);
  await form.getByLabel('Team', { exact: true }).fill(people().org_admin.team_id);
  await fill(form);
  await form.getByRole('button', { name: text('actions.create'), exact: true }).click();
  const secret = await secretShown(page);
  await expect.poll(() => new URL(page.url()).searchParams.get('open')).not.toBeNull();
  return { id: new URL(page.url()).searchParams.get('open') ?? '', secret };
}

/** The form that edits key `id`. */
const editOf = async (section: Locator, id: string): Promise<Locator> =>
  (await openRow(section, id)).getByRole('form', { name: text('actions.save'), exact: true });

/** Saves `form`; the body that was sent. */
async function save(form: Locator): Promise<unknown> {
  const sent = form.page().waitForRequest((request) => request.method() === 'PATCH');
  await form.getByRole('button', { name: text('actions.save'), exact: true }).click();
  await expect(form.getByRole('status').filter({ hasText: text('kit.saved') })).toBeVisible();
  return (await sent).postDataJSON() as unknown;
}

/** What of a row a write may change without having been asked to. */
const steady = ({ version: _version, updated_at: _updated, ...rest }: Row): Row => rest;

const listed = (key: Row): boolean => key['deleted_at'] === null && key['state'] !== 'pending_claim';
const isPast = (at: unknown): boolean => typeof at === 'string' && Date.parse(at) <= Date.now();
const idsOf = (keys: readonly Row[]): string[] => keys.map((key) => ulid(String(key['id']))).sort();

/** The filters of the list as the page describes them, on the rows of the database. */
const STATES: Readonly<Record<string, (key: Row) => boolean>> = {
  active: (key) => key['state'] === 'active' && !isPast(key['expires_at']),
  expired: (key) => key['state'] === 'expired' || (key['state'] === 'active' && isPast(key['expires_at'])),
  rotating: (key) => key['state'] === 'rotating',
  blocked: (key) => key['state'] === 'blocked',
  revoked: (key) => key['state'] === 'revoked',
};

proves('api-keys/list_filter_search', 'each_filter_lists_the_keys_the_database_has_for_it', async (page) => {
  test.setTimeout(240_000);
  const { team_id, org_id } = people().org_admin;
  await signIn(page, people().org_admin);
  const as = page.request;
  const project = await done(as, 'POST', '/admin/v1/projects', { body: { team_id, name: 'listed' } });
  const made: { id: string; secret: string }[] = [];
  for (let n = 0; n < 60; n += 1) {
    const own = n < 5 ? { project_id: project.id } : n < 10 ? { expires_at: new Date(Date.now() + 5_000).toISOString() } : {};
    made.push(await makeKey(as, `listed-${n}`, own));
  }
  const some = (from: number) => made.slice(from, from + 5);
  for (const { id } of some(10)) await done(as, 'POST', `${KEYS}/${id}/block`);
  for (const { id } of some(15)) await done(as, 'POST', `${KEYS}/${id}/revoke`);
  for (const { id } of some(20)) await done(as, 'POST', `${KEYS}/${id}/rotate`);
  await makeKey(as, 'listed-elsewhere', { team_id: people().second_team, owner: { user_id: people().org_admin.user_id } });
  const last = made[9];
  if (last === undefined) throw new Error('no key was made');
  await expect.poll(async () => isPast((await keyRow(last.id))['expires_at'])).toBe(true);

  const section = await keysPage(page);
  const due = async (fits: (key: Row) => boolean) =>
    idsOf((await rows('api_keys', { org_id: uuid(org_id) })).filter((key) => listed(key) && fits(key)));
  const shows = async (asks: () => Promise<unknown>, fits: (key: Row) => boolean) => {
    const ids = await everyRow(section, KEYS, asks);
    expect(new Set(ids).size, 'a key is listed twice').toBe(ids.length);
    expect(ids.sort()).toEqual(await due(fits));
    return ids.length;
  };
  // More than a page of fifty, and back to the first.
  expect(await shows(() => page.reload(), () => true)).toBeGreaterThan(60);
  await section.getByRole('button', { name: text('kit.previousPage'), exact: true }).click();
  await expect(section.getByRole('button', { name: text('kit.previousPage'), exact: true })).toBeDisabled();

  for (const [state, fits] of Object.entries(STATES)) {
    expect(await shows(() => filterBy(section, 'state', state), fits), state).toBeGreaterThanOrEqual(5);
  }
  const revoked = STATES['revoked'] ?? (() => false);
  await shows(() => page.reload(), revoked);
  const clear = () => section.getByRole('button', { name: text('kit.clearFilters'), exact: true }).click();
  await shows(clear, () => true);
  const inTeam = (key: Row) => key['team_id'] === uuid(people().second_team);
  expect(await shows(() => filterBy(section, 'team_id', people().second_team), inTeam)).toBeGreaterThan(0);
  await shows(clear, () => true);
  const inProject = (key: Row) => key['project_id'] === uuid(project.id);
  expect(await shows(() => filterBy(section, 'project_id', project.id), inProject)).toBe(5);
  await shows(clear, () => true);
  const startsWith = (words: string) => (key: Row) =>
    String(key['name']).toLowerCase().startsWith(words.toLowerCase()) || String(key['key_prefix']).toLowerCase().startsWith(words.toLowerCase());
  expect(await shows(() => searchFor(section, 'LISTED-1'), startsWith('listed-1'))).toBe(11);
  const prefix = made[30]?.secret.slice(3, 11) ?? '';
  expect(await shows(() => searchFor(section, prefix), startsWith(prefix))).toBe(1);

  await searchFor(section, 'nothing-is-called-this');
  await expect(section.getByText(text('kit.emptyFiltered'), { exact: true })).toBeVisible();
  await shows(() => section.getByRole('button', { name: text('actions.clear_filter'), exact: true }).click(), () => true);
});

proves('api-keys/list_filter_search', 'everyone_lists_the_keys_they_may_see', async (page) => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  await makeKey(by, 'seen-by-its-owner', { owner: { user_id: who.member.user_id } });
  const all = async () => (await rows('api_keys')).filter(listed);
  const sees: [string, Parameters<typeof sessionOf>[0], (key: Row) => boolean][] = [
    ['admin', who.admin, () => true],
    ['platform_viewer', who.platform_viewer, () => true],
    ['org_admin', who.org_admin, (key) => key['org_id'] === uuid(who.org_admin.org_id)],
    ['team_admin', who.team_admin, (key) => key['team_id'] === uuid(who.team_admin.team_id)],
    ['member', who.member, (key) => key['owner_user_id'] === uuid(who.member.user_id)],
    ['billing_admin', who.billing_admin, () => false],
  ];
  for (const [name, credentials, fits] of sees) {
    const context = await sessionOf(credentials);
    const ids = (await everyItem(context, KEYS)).map(({ id }) => id as string);
    expect(ids.sort(), name).toEqual(idsOf((await all()).filter(fits)));
  }
  const [any] = await all();
  const billing = await sessionOf(who.billing_admin);
  await refused(billing, 'GET', `${KEYS}/${ulid(String(any?.['id']))}`, 404, 'not_found');
  await refused(by, 'GET', `${KEYS}?state=unheard-of`, 400, 'invalid_request');
  await refused(by, 'GET', `${KEYS}?cursor=unheard-of`, 400, 'invalid_request');
  await signIn(page, who.billing_admin);
  await page.goto(consoleUrl('/api-keys'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
});

const CREATE = 'api-keys/create_incl_service_account_and_agent_key';

proves(CREATE, 'a_key_is_what_was_filled_in_and_calls_what_it_may', async (page) => {
  const admin = await sessionOf(people().admin);
  const [named, other] = [await makeModel(admin, 'made-named'), await makeModel(admin, 'made-other')];
  await signIn(page, people().admin);
  const { team_id, org_id, user_id } = people().org_admin;
  await makeTags(admin, 'made-one', 'made-two');
  await teamAllows(admin, 'made-one', 'made-two');
  const { id, secret } = await keyFromPage(page, 'made-on-the-page', async (form) => {
    await form.getByLabel(text('create_key.owner.user'), { exact: true }).check();
    await form.getByLabel(text('create_key.member'), { exact: true }).selectOption({ value: user_id });
    await form.getByLabel(text('create_key.models'), { exact: true }).selectOption('choose');
    await form.getByRole('group', { name: text('create_key.models.names') }).getByLabel(named.name, { exact: true }).check();
    await form.getByLabel(text('create_key.expires'), { exact: true }).selectOption('date');
    await form.getByLabel(text('create_key.last_day'), { exact: true }).fill('2027-11-30');
    await form.locator('summary').filter({ hasText: text('create_key.limits.none') }).click();
    await form.getByLabel(text('create_key.limits.hard_limit'), { exact: true }).fill('25');
    await form.getByLabel(text('create_key.limits.soft_limit'), { exact: true }).fill('20');
    await form.getByLabel(text('create_key.limits.period'), { exact: true }).selectOption('week');
    await form.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('1000');
    await form.getByLabel(text('create_key.limits.tpm'), { exact: true }).fill('900000');
    await form.locator('summary').filter({ hasText: text('create_key.tags.none') }).click();
    await form.getByLabel('Allowed tags', { exact: true }).fill('made-one\nmade-two');
    await form.getByLabel('Default tags', { exact: true }).fill('made-one');
  });

  const held = await keyRow(id);
  expect(held).toMatchObject({
    name: 'made-on-the-page',
    state: 'active',
    team_id: uuid(team_id),
    org_id: uuid(org_id),
    owner_user_id: uuid(user_id),
    owner_service_account_id: null,
    project_id: null,
    agent_id: null,
    scopes: ['inference'],
    allowed_models: [named.name],
    allowed_tags: ['made-one', 'made-two'],
    default_tags: ['made-one'],
    policies: [],
    allowed_prompts: [],
    allowed_search_tools: [],
    allowed_cidrs: null,
    rotation_interval_s: null,
    key_prefix: secret.slice(3, 11),
  });
  // It works until the end of its last day, in UTC.
  expect(Math.abs(Date.parse(String(held['expires_at'])) - Date.UTC(2027, 11, 1))).toBeLessThanOrEqual(1_000);
  const limits = held['limit_policy'] as { budget: Row; rate: Row };
  expect([Number(limits.budget['hard_limit']), Number(limits.budget['soft_limit']), limits.budget['period']]).toEqual([25, 20, 'week']);
  expect([limits.rate['rpm'], limits.rate['tpm']]).toEqual([1000, 900000]);
  expect(JSON.stringify(await rows('api_keys', { id: held['id'] }))).not.toContain(secret);
  const read = await done(page.request, 'GET', `${KEYS}/${id}`);
  for (const name of ['name', 'scopes', 'allowed_models', 'allowed_tags', 'default_tags']) expect(read[name], name).toEqual(held[name]);
  expect(Date.parse(read.expires_at)).toBe(Date.parse(String(held['expires_at'])));

  expect((await chat(`sk-${randomUUID()}`, named.name)).status).toBe(401);
  await chatIs(secret, named.name, 200);
  await chatIs(secret, other.name, 404, 'model_not_found');
  expect(await other.provider.asked()).toEqual([]);
  await act(await keysPage(page), 'revoke', id);
  await expect.poll(async () => (await keyRow(id))['state']).toBe('revoked');
  await chatIs(secret, named.name, 401);
  await teamAllows(admin);
});

proves(CREATE, 'the_models_an_organization_was_granted_are_there_to_choose', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'made-granted');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'calls-what-was-granted', { allowed_models: [model.name] });
  await chatIs(key.secret, model.name, 200);
  const form = await newKeyForm(page);
  await form.getByLabel(text('create_key.models'), { exact: true }).selectOption('choose');
  const names = form.getByRole('group', { name: text('create_key.models.names') });
  await expect(names).toBeVisible();
  await lacking('D90', /element\(s\) not found/, () =>
    expect(names.getByLabel(model.name, { exact: true })).toBeVisible({ timeout: 3_000 }),
  );
});

proves(CREATE, 'the_limits_of_a_new_key_hold', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'made-limited');
  await signIn(page, people().org_admin);
  const limited = (label: string, value: string) => async (form: Locator) => {
    await form.locator('summary').filter({ hasText: text('create_key.limits.none') }).click();
    await form.getByLabel(text(`create_key.limits.${label}`), { exact: true }).fill(value);
  };
  const slow = await keyFromPage(page, 'one-a-minute', limited('rpm', '1'));
  await settled();
  // A minute may end between two of them, not between three.
  const replies = [await chat(slow.secret, model.name), await chat(slow.secret, model.name), await chat(slow.secret, model.name)];
  expect(replies[0]?.status).toBe(200);
  expect(replies.filter(({ status }) => status === 429).map(({ body }) => body.error.code)).toContain('rate_limited');

  // A chat costs 0.0035, so the budget is gone after two.
  const poor = await keyFromPage(page, 'five-thousandths', limited('hard_limit', '0.005'));
  await settled();
  const spends = () => chat(poor.secret, model.name, { max_tokens: 100 });
  expect((await spends()).status).toBe(200);
  await expect.poll(async () => (await spends()).status).toBe(402);
  expect((await spends()).body.error.code).toBe('budget_exceeded');
  const account = await row('budget_accounts', { scope_kind: 'key', scope_id: poor.id });
  expect(Number(account['hard_limit'])).toBe(0.005);
  expect(Number(account['settled'])).toBeGreaterThanOrEqual(0.0035);
});

proves(CREATE, 'a_key_of_a_service_account_is_its_own', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'made-for-a-program');
  await signIn(page, people().org_admin);
  const { team_id } = people().org_admin;
  const account = await done(page.request, 'POST', '/admin/v1/service-accounts', { body: { team_id, name: 'nightly', role: 'member' } });
  const { id, secret } = await keyFromPage(page, 'of-the-program', async (form) => {
    await form.getByLabel(text('create_key.owner.service_account'), { exact: true }).check();
    await form.getByLabel(text('create_key.account'), { exact: true }).selectOption({ label: 'nightly' });
  });
  expect(await keyRow(id)).toMatchObject({ owner_user_id: null, owner_service_account_id: uuid(account.id), bound_role: 'member' });
  await chatIs(secret, model.name, 200);
  await done(page.request, 'POST', `${KEYS}/${id}/revoke`);
  await chatIs(secret, model.name, 401);
});

proves(CREATE, 'a_key_of_an_agent_acts_as_it', async (page) => {
  const { team_id, user_id } = people().org_admin;
  await signIn(page, people().admin);
  const model = await makeModel(page.request, 'made-for-an-agent');
  const url = model.provider.url;
  const agent = await done(page.request, 'POST', '/admin/v1/agents', {
    body: {
      name: 'keyed',
      backend_kind: 'a2a',
      backend_url: url,
      card: { name: 'keyed', url, protocolVersion: '0.3' },
      card_version: '0.3',
      price: { cost_per_query: '0' },
    },
  });
  await page.goto(consoleUrl('/agents'));
  const section = await openSection(page, 'agents', 'agent_keys');
  await choose(section, 'Agent', agent.id);
  const form = section.getByRole('form', { name: text('actions.create_agent_key'), exact: true });
  await form.getByLabel('Name', { exact: true }).fill('of-the-agent');
  await form.getByLabel('Team', { exact: true }).fill(team_id);
  await form.getByLabel(text('create_key.scope.inference'), { exact: true }).check();
  await form.getByLabel(text('fields.owner'), { exact: true }).fill(JSON.stringify({ user_id }));
  await form.getByRole('button', { name: text('actions.create_agent_key'), exact: true }).click();
  const secret = await secretShown(page);
  const held = await row('api_keys', { name: 'of-the-agent' });
  expect(held).toMatchObject({ agent_id: uuid(agent.id), team_id: uuid(team_id), owner_user_id: uuid(user_id), scopes: ['inference'], key_prefix: secret.slice(3, 11) });
  await chatIs(secret, model.name, 200);
  await done(page.request, 'POST', `${KEYS}/${ulid(String(held['id']))}/revoke`);
  await chatIs(secret, model.name, 401);
});

proves(CREATE, 'nobody_makes_a_key_they_may_not_make', async (page) => {
  const who = people();
  const { team_id, org_id, user_id } = who.org_admin;
  const [by, member] = [await sessionOf(who.org_admin), await sessionOf(who.member)];
  const body = { team_id, name: 'never-made', scopes: ['inference'] };
  const once = randomUUID();
  await done(by, 'POST', KEYS, { body: { ...body, name: 'made-once' }, once });
  await unchanged('api_keys', { org_id: uuid(org_id) }, async () => {
    await refused(by, 'POST', KEYS, 409, 'secret_already_issued', { body: { ...body, name: 'made-once' }, once });
    await refused(by, 'POST', KEYS, 422, 'idempotency_mismatch', { body, once });
    await refused(by, 'POST', KEYS, 400, 'idempotency_key_required', { body, once: null });
    await refused(by, 'POST', KEYS, 422, 'validation_failed', { body: { ...body, allowed_tags: ['never-registered'] } });
    await refused(member, 'POST', KEYS, 403, 'forbidden', { body: { ...body, owner: { user_id } } });
    for (const other of [who.platform_viewer, who.billing_admin]) {
      await refused(await sessionOf(other), 'POST', KEYS, 403, 'forbidden', { body: { ...body, owner: { user_id } } });
    }
    await signIn(page, who.org_admin);
    await page.goto(consoleUrl('/api-keys?new=1'));
    const form = page.getByRole('form', { name: text('create_key.title'), exact: true });
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') sent.push(request.url());
    });
    await form.getByLabel(text('create_key.models'), { exact: true }).selectOption('choose');
    await form.getByRole('button', { name: text('actions.create'), exact: true }).click();
    await expect(form.getByRole('alert').first()).toBeVisible();
    expect(await form.getByRole('alert').count()).toBeGreaterThanOrEqual(3);
    expect(sent).toEqual([]);
  });
});

proves(CREATE, 'who_may_not_make_keys_is_not_offered_to', async (page) => {
  await signIn(page, people().platform_viewer);
  await keysPage(page);
  await expect(page.getByRole('table').first()).toBeVisible();
  await expect(page.getByRole('link', { name: text('actions.create_key'), exact: true })).toHaveCount(0);
});

const EDIT = 'api-keys/edit_models_tags_limits_object_permissions';

proves(EDIT, 'the_models_of_a_key_narrow_what_it_calls_until_they_are_taken_off', async (page) => {
  const admin = await sessionOf(people().admin);
  const [kept, dropped] = [await makeModel(admin, 'edit-kept'), await makeModel(admin, 'edit-dropped')];
  await signIn(page, people().admin);
  const key = await makeKey(await sessionOf(people().org_admin), 'edited');
  await chatIs(key.secret, dropped.name, 200);
  const before = await keyRow(key.id);

  let form = await editOf(await keysPage(page), key.id);
  await addNames(form, 'Allowed models', kept.name);
  expect(await save(form)).toEqual({ allowed_models: [kept.name] });
  const after = await keyRow(key.id);
  expect(steady(after)).toEqual({ ...steady(before), allowed_models: [kept.name] });
  expect(after['version']).toBe(Number(before['version']) + 1);
  await chatIs(key.secret, dropped.name, 404, 'model_not_found');
  await chatIs(key.secret, kept.name, 200);

  form = await editOf(await keysPage(page), key.id);
  await form.getByRole('button', { name: `Remove ${kept.name}`, exact: true }).click();
  expect(await save(form)).toEqual({ allowed_models: [] });
  expect((await keyRow(key.id))['allowed_models']).toEqual([]);
  await chatIs(key.secret, dropped.name, 200);
});

proves(EDIT, 'the_models_an_organization_was_granted_are_there_to_add', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'edit-granted');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'edited-by-its-organization');
  const form = await editOf(await keysPage(page), key.id);
  const models = form.getByRole('combobox', { name: 'Allowed models', exact: true });
  await models.fill(model.name);
  await expect(models).toHaveAttribute('aria-expanded', 'true');
  await expect(form.getByText(text('shell.loading'), { exact: true })).toHaveCount(0);
  await lacking('D90', /element\(s\) not found/, () =>
    expect(page.getByRole('option', { name: model.name, exact: true })).toBeVisible({ timeout: 3_000 }),
  );
  // A name that is not on the list is as good.
  await models.press('Enter');
  expect(await save(form)).toEqual({ allowed_models: [model.name] });
  await chatIs(key.secret, model.name, 200);
});

proves(EDIT, 'a_key_sends_the_tags_it_or_its_team_allows', async (page) => {
  // A request that names a tag goes to the deployments that have it, and to no others.
  const model = await makeModel(await sessionOf(people().admin), 'edit-tagged', undefined, { tags: ['edit-one'] });
  await signIn(page, people().org_admin);
  await makeTags(page.request, 'edit-one', 'edit-two');
  await teamAllows(page.request, 'edit-one');
  const key = await makeKey(page.request, 'tagged');
  const tagged = (tag: string) =>
    call(key.secret, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: 'hello' }] }, { 'x-litellm-tags': tag });
  const answers = async (tag: string) => {
    const { status, body } = await tagged(tag);
    return status === 200 ? 200 : [status, body.error.code];
  };
  const refusal = [400, 'tag_not_allowed'];
  const logged = () => rows('request_logs', { key_id: uuid(key.id), http_status: 200 });
  const withTag = async () => (await logged()).filter(({ tags }) => (tags as string[] | null)?.includes('edit-one')).length;
  await settled();
  await chatIs(key.secret, model.name, 200);
  // What its team allows it may send, and nothing is sent that it does not name.
  expect([await answers('edit-one'), await answers('edit-two')]).toEqual([200, refusal]);
  await expect.poll(async () => (await logged()).length).toBeGreaterThanOrEqual(2);
  expect(await withTag()).toBe(1);

  let form = await editOf(await keysPage(page), key.id);
  await addNames(form, 'Allowed tags', 'edit-one');
  await addNames(form, 'Default tags', 'edit-one');
  expect(await save(form)).toEqual({ allowed_tags: ['edit-one'], default_tags: ['edit-one'] });
  expect(await keyRow(key.id)).toMatchObject({ allowed_tags: ['edit-one'], default_tags: ['edit-one'] });
  await teamAllows(page.request);
  await settled();
  // It has the tag from its own list now, and with every request.
  expect([await answers('edit-one'), await answers('edit-two')]).toEqual([200, refusal]);
  expect((await chat(key.secret, model.name)).status).toBe(200);
  await expect.poll(withTag).toBe(3);

  form = await editOf(await keysPage(page), key.id);
  for (const label of ['Allowed tags', 'Default tags']) {
    await form.getByRole('list', { name: new RegExp(label) }).getByRole('button', { name: 'Remove edit-one', exact: true }).click();
  }
  await save(form);
  await settled();
  expect(await answers('edit-one')).toEqual(refusal);
  expect((await chat(key.secret, model.name)).status).toBe(200);
  await expect.poll(async () => (await logged()).length).toBeGreaterThanOrEqual(5);
  expect(await withTag()).toBe(3);
});

proves(EDIT, 'lists_that_are_not_shown_are_kept_until_they_are_replaced', async (page) => {
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'unread', { allowed_prompts: ['held-prompt'], allowed_search_tools: ['held-tool'] });
  const form = await editOf(await keysPage(page), key.id);
  const before = await keyRow(key.id);
  await form.getByLabel('Name', { exact: true }).fill('unread-renamed');
  expect(await save(form)).toEqual({ name: 'unread-renamed' });
  expect(steady(await keyRow(key.id))).toEqual({ ...steady(before), name: 'unread-renamed' });

  const replaces = { Policies: 'new-policy', 'Allowed prompts': 'new-prompt', 'Allowed search tools': 'new-tool' };
  for (const [label, name] of Object.entries(replaces)) {
    const field = form.getByRole('group', { name: label, exact: true });
    await field.getByLabel(text('kit.replace'), { exact: true }).check();
    await field.getByRole('combobox', { name: label, exact: true }).fill(name);
    await field.getByRole('combobox', { name: label, exact: true }).press('Enter');
    await expect(field.getByRole('button', { name: `Remove ${name}`, exact: true })).toBeVisible();
  }
  await save(form);
  expect(await keyRow(key.id)).toMatchObject({ policies: ['new-policy'], allowed_prompts: ['new-prompt'], allowed_search_tools: ['new-tool'] });
});

proves(EDIT, 'a_save_over_a_later_one_is_refused_and_keeps_what_was_typed', async (page) => {
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'contested');
  const form = await editOf(await keysPage(page), key.id);
  await expect(form.getByLabel('Name', { exact: true })).toHaveValue('contested');
  const { version } = await done(page.request, 'GET', `${KEYS}/${key.id}`);
  await done(page.request, 'PATCH', `${KEYS}/${key.id}`, { version, body: { name: 'by-another' } });
  await unchanged('api_keys', { id: uuid(key.id) }, async () => {
    await form.getByLabel('Name', { exact: true }).fill('by-me');
    await form.getByRole('button', { name: text('actions.save'), exact: true }).click();
    await expect(form.getByRole('button', { name: text('kit.loadLatest'), exact: true })).toBeVisible();
    await expect(form.getByLabel('Name', { exact: true })).toHaveValue('by-me');
  });
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(form.getByLabel('Name', { exact: true })).toHaveValue('by-another');
});

proves(EDIT, 'nobody_edits_a_key_they_may_not_edit', async (page) => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const key = await makeKey(by, 'not-theirs');
  const { version } = await done(by, 'GET', `${KEYS}/${key.id}`);
  const path = `${KEYS}/${key.id}`;
  await unchanged('api_keys', { id: uuid(key.id) }, async () => {
    const body = { name: 'taken' };
    for (const other of [who.member, who.platform_viewer, who.billing_admin]) {
      const reply = await send(await sessionOf(other), 'PATCH', path, { version, body });
      expect([403, 404], other.email).toContain(reply.status);
    }
    await refused(by, 'PATCH', path, 422, 'validation_failed', { version, body: { allowed_tags: ['never-registered'] } });
    await refused(by, 'PATCH', path, 428, 'precondition_required', { body });
    await signIn(page, who.platform_viewer);
    const panel = await openRow(await keysPage(page), key.id);
    await expect(panel.getByText('not-theirs').first()).toBeVisible();
    await expect(panel.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  });
});

proves(EDIT, 'the_limits_of_a_key_are_shown_and_changed', async (page) => {
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'limited-for-good', { limit_policy: { rate: { rpm: 7 } } });
  const form = await editOf(await keysPage(page), key.id);
  await expect(form.getByLabel('Name', { exact: true })).toHaveValue('limited-for-good');
  await lacking('D28', /toHaveValue[\s\S]*not found/, () =>
    expect(form.getByLabel(text('create_key.limits.rpm'), { exact: true })).toHaveValue('7', { timeout: 3_000 }),
  );
});

const ACTIONS = 'api-keys/rotate_claim_block_unblock_revoke';

proves(ACTIONS, 'a_block_stops_a_key_until_it_is_taken_off', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'act-blocked');
  await signIn(page, people().org_admin);
  // Whoever owns a key does not take a block off it: this one is of somebody else.
  const key = await makeKey(page.request, 'blocked-for-a-while', { owner: { user_id: people().member.user_id } });
  await chatIs(key.secret, model.name, 200);
  const section = await keysPage(page);
  await act(section, 'block', key.id);
  await expect.poll(async () => (await keyRow(key.id))['state']).toBe('blocked');
  await chatIs(key.secret, model.name, 401);
  await refused(await sessionOf(people().member), 'POST', `${KEYS}/${key.id}/unblock`, 403, 'forbidden');
  await act(section, 'unblock', key.id, false);
  await expect.poll(async () => (await keyRow(key.id))['state']).toBe('active');
  await chatIs(key.secret, model.name, 200);
});

proves(ACTIONS, 'a_rotated_key_works_beside_its_successor_until_its_grace_is_over', async (page) => {
  test.setTimeout(180_000);
  const model = await makeModel(await sessionOf(people().admin), 'act-rotated');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'turned-over');
  await chatIs(key.secret, model.name, 200);
  const section = await keysPage(page);
  await act(section, 'rotate', key.id);
  const secret = await secretShown(section);
  const successor = await row('api_keys', { predecessor_key_id: uuid(key.id) });
  expect(successor).toMatchObject({ state: 'active', name: 'turned-over', key_prefix: secret.slice(3, 11), lineage_root_id: uuid(key.id) });
  const former = await keyRow(key.id);
  expect(former['state']).toBe('rotating');
  expect(isPast(former['grace_until'])).toBe(false);
  expect((await chat(key.secret, model.name)).status).toBe(200);
  await chatIs(secret, model.name, 200);
  await expect.poll(async () => (await chat(key.secret, model.name)).status, { timeout: 60_000, intervals: [2_000] }).toBe(401);
  expect(isPast(former['grace_until'])).toBe(true);
  await chatIs(secret, model.name, 200);
});

proves(ACTIONS, 'a_revoked_key_never_works_again', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'act-revoked');
  await signIn(page, people().org_admin);
  // Of somebody else: whoever owns a key may not take a block off it, whatever its state.
  const key = await makeKey(page.request, 'gone', { owner: { user_id: people().member.user_id } });
  await chatIs(key.secret, model.name, 200);
  const section = await keysPage(page);
  await act(section, 'revoke', key.id);
  await expect.poll(async () => (await keyRow(key.id))['state']).toBe('revoked');
  await chatIs(key.secret, model.name, 401);
  await unchanged('api_keys', { id: uuid(key.id) }, async () => {
    for (const action of ['block', 'unblock', 'rotate']) {
      await refused(page.request, 'POST', `${KEYS}/${key.id}/${action}`, 409, 'invalid_transition');
    }
  });
  await turnToRow(section, key.id);
  await expect(rowButton(section, text('kit.actions'), key.id)).toHaveCount(0);
});

proves(ACTIONS, 'keys_that_are_selected_are_blocked_and_revoked_together', async (page) => {
  await signIn(page, people().org_admin);
  const [one, two, out] = [
    await makeKey(page.request, 'together-one'),
    await makeKey(page.request, 'together-two'),
    await makeKey(page.request, 'together-out'),
  ];
  await done(page.request, 'POST', `${KEYS}/${out.id}/block`);
  const section = await keysPage(page);
  await everyRow(section, KEYS, () => searchFor(section, 'together-'));
  const states = () => Promise.all([one, two, out].map(async ({ id }) => (await keyRow(id))['state']));
  const pick = (name: string) => section.getByRole('checkbox', { name: `Select ${name}`, exact: true });
  // What is done to several rows stands beside the title of the page.
  const press = (key: string) => page.getByRole('main').getByRole('button', { name: text(`actions.${key}`), exact: true });
  for (const name of ['together-one', 'together-two', 'together-out']) await pick(name).check();
  await expect(section.getByText(text('unfit.block').replace('{{names}}', 'together-out'), { exact: true })).toBeVisible();
  await expect(press('block')).toBeDisabled();
  await pick('together-out').uncheck();
  await press('block').click();
  await confirm(page);
  await expect.poll(states).toEqual(['blocked', 'blocked', 'blocked']);
  await pick('together-one').check();
  await pick('together-out').check();
  await press('revoke').click();
  await confirm(page);
  await expect.poll(states).toEqual(['revoked', 'blocked', 'revoked']);
});

proves(ACTIONS, 'a_key_that_is_due_is_claimed_by_its_owner', async (page) => {
  test.setTimeout(240_000);
  const model = await makeModel(await sessionOf(people().admin), 'act-claimed');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'turns-over-by-itself', { rotation_interval_seconds: 1 });
  const pending = { predecessor_key_id: uuid(key.id) };
  // The job that looks for keys that are due runs once a minute.
  await expect.poll(async () => (await rows('api_keys', pending)).length, { timeout: 150_000, intervals: [2_000] }).toBe(1);
  const due = await row('api_keys', pending);
  expect(due).toMatchObject({ state: 'pending_claim', key_hash: null, key_prefix: null });
  const id = ulid(String(due['id']));
  const section = await keysPage(page);
  await everyRow(section, KEYS, () => searchFor(section, 'turns-over-by-itself'));
  await lacking('D34', /element\(s\) not found|Timeout/, () =>
    expect(rowButton(section, text('kit.actions'), id)).toBeVisible({ timeout: 3_000 }),
  );
  await refused(await sessionOf(people().member), 'POST', `${KEYS}/${id}/claim`, 403, 'forbidden');
  const claimed = await done(page.request, 'POST', `${KEYS}/${id}/claim`);
  expect(claimed.key_id).toBe(id);
  expect(await keyRow(id)).toMatchObject({ state: 'active', key_prefix: claimed.secret.slice(3, 11) });
  await chatIs(claimed.secret, model.name, 200);
});

proves(ACTIONS, 'nobody_acts_on_a_key_they_may_not_change', async (page) => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const key = await makeKey(by, 'left-alone');
  await unchanged('api_keys', { id: uuid(key.id) }, async () => {
    for (const other of [who.member, who.platform_viewer, who.billing_admin]) {
      const context = await sessionOf(other);
      for (const action of ['rotate', 'block', 'unblock', 'revoke']) {
        const reply = await send(context, 'POST', `${KEYS}/${key.id}/${action}`);
        expect([403, 404], `${other.email} ${action}`).toContain(reply.status);
      }
    }
    await refused(by, 'POST', `${KEYS}/${key.id}/rotate`, 400, 'idempotency_key_required', { once: null });
    await signIn(page, who.platform_viewer);
    const section = await keysPage(page);
    await expect(section.getByRole('table')).toBeVisible();
    await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
  });
});

const BULK = 'api-keys/bulk_update';

proves(BULK, 'each_key_is_changed_alone', async (page) => {
  const admin = await sessionOf(people().admin);
  const [kept, dropped] = [await makeModel(admin, 'bulk-kept'), await makeModel(admin, 'bulk-dropped')];
  await signIn(page, people().org_admin);
  const [right, late] = [await makeKey(page.request, 'bulk-right'), await makeKey(page.request, 'bulk-late')];
  const versionOf = async (id: string) => Number((await keyRow(id))['version']);
  const runs = async (items: unknown): Promise<Row[]> => {
    const section = await keysPage(page);
    const form = await openCreate(section, 'bulk_update');
    await form.getByLabel('Items (JSON)', { exact: true }).fill(JSON.stringify(items));
    const answered = page.waitForResponse((reply) => reply.url().endsWith(`${KEYS}/bulk-update`));
    await form.getByRole('button', { name: text('actions.bulk_update'), exact: true }).last().click();
    const { results } = (await (await answered).json()) as { results: Row[] };
    // What became of each of them is on the page.
    for (const { id, code } of results) {
      await expect(form.getByText(String(id)).first()).toBeVisible();
      if (code !== undefined) await expect(form.getByText(String(code)).first()).toBeVisible();
    }
    return results;
  };
  for (const { secret } of [right, late]) await chatIs(secret, dropped.name, 200);
  const before = await keyRow(late.id);
  const [now, stale] = [await versionOf(right.id), (await versionOf(late.id)) + 5];
  const allowed_models = [kept.name];
  expect(await runs([{ id: right.id, version: now, allowed_models }, { id: late.id, version: stale, allowed_models }])).toEqual([
    { id: right.id, ok: true, version: now + 1 },
    { id: late.id, ok: false, code: 'version_conflict' },
  ]);
  expect(await keyRow(right.id)).toMatchObject({ allowed_models, version: now + 1 });
  expect(await keyRow(late.id)).toEqual(before);
  await chatIs(right.secret, dropped.name, 404, 'model_not_found');
  await chatIs(late.secret, dropped.name, 200);
  await runs(await Promise.all([right, late].map(async ({ id }) => ({ id, version: await versionOf(id), allowed_models: [] }))));
  for (const { secret } of [right, late]) await chatIs(secret, dropped.name, 200);
});

proves(BULK, 'a_list_that_is_none_changes_nothing', async (page) => {
  const who = people();
  await signIn(page, who.org_admin);
  const key = await makeKey(page.request, 'bulk-untouched');
  const path = `${KEYS}/bulk-update`;
  const item = { id: key.id, version: 1, name: 'taken' };
  await unchanged('api_keys', { org_id: uuid(who.org_admin.org_id) }, async () => {
    await refused(page.request, 'POST', path, 400, 'invalid_request', { body: { items: [] } });
    await refused(page.request, 'POST', path, 400, 'invalid_request', { body: { items: Array.from({ length: 101 }, () => item) } });
    await refused(page.request, 'POST', path, 400, 'idempotency_key_required', { body: { items: [item] }, once: null });
    for (const other of [who.platform_viewer, who.billing_admin, who.member]) {
      const reply = await send(await sessionOf(other), 'POST', path, { body: { items: [item] } });
      if (reply.status === 200) expect(reply.body.results).toMatchObject([{ id: key.id, ok: false }]);
      else expect(reply.status, other.email).toBe(403);
    }
    const form = await openCreate(await keysPage(page), 'bulk_update');
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') sent.push(request.url());
    });
    await form.getByLabel('Items (JSON)', { exact: true }).fill('[{"id": ');
    await form.getByRole('button', { name: text('actions.bulk_update'), exact: true }).last().click();
    await expect(form.getByRole('alert').first()).toBeVisible();
    expect(sent).toEqual([]);
  });
});

/** Opens what key `id` spends, in the details of its row. */
async function spendOf(page: Page, id: string): Promise<Locator> {
  const panel = await openRow(await keysPage(page), id);
  await panel.getByRole('tab', { name: text('tabs.spend'), exact: true }).click();
  return panel.getByRole('tabpanel', { name: text('tabs.spend'), exact: true });
}

const accountOf = (id: string): Promise<Row> => row('budget_accounts', { scope_kind: 'key', scope_id: id });

proves('api-keys/period_spend', 'the_spend_of_a_key_is_what_its_requests_cost', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'spend-counted');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'counted', { limit_policy: { budget: { hard_limit: '1', soft_limit: '0.5', period: 'month' } } });
  await chatIs(key.secret, model.name, 200);
  expect((await chat(key.secret, model.name)).status).toBe(200);
  const events = () => rows('spend_events', { key_id: uuid(key.id) });
  const spent = async () => (await events()).reduce((sum, { cost }) => sum + Math.round(Number(cost) * 1e9), 0) / 1e9;
  await expect.poll(async () => Number((await accountOf(key.id))['reserved'])).toBe(0);
  // 1000 tokens read and 100 written, twice, at the prices of gpt-4o.
  await expect.poll(spent).toBe(0.007);
  const account = await accountOf(key.id);
  expect(Number(account['settled'])).toBe(0.007);

  const { items } = await done(page.request, 'GET', `/admin/v1/budget-balances?scope_type=key&scope_id=${key.id}`);
  expect(items).toHaveLength(1);
  for (const name of ['settled', 'reserved', 'adjustments', 'hard_limit', 'soft_limit']) {
    expect(Number(items[0][name]), name).toBe(Number(account[name]));
  }
  expect([items[0].period, items[0].period_start]).toEqual([account['period_type'], account['period_start']]);
  const table = (await spendOf(page, key.id)).getByRole('table').first();
  const shown = async () => {
    const cells = await tableFigures(table, []);
    return ['Settled', 'Reserved', 'Adjustments', 'Hard limit', 'Soft limit'].map((name) => Number(cells.find(({ column }) => column === name)?.value));
  };
  await expect.poll(shown).toEqual([0.007, 0, 0, 1, 0.5]);
});

proves('api-keys/period_spend', 'nobody_reads_the_spend_of_what_they_may_not_see', async (page) => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const key = await makeKey(by, 'unspent');
  const path = (type: string, id: string) => `/admin/v1/budget-balances?scope_type=${type}&scope_id=${id}`;
  expect((await done(by, 'GET', path('key', key.id))).items).toEqual([]);
  await refused(by, 'GET', path('key', 'no-id'), 404, 'not_found');
  // Whether what they may not see is there is not told: nothing at all has the same answer.
  for (const id of [who.other_org.team_id, '0'.repeat(26)]) await refused(by, 'GET', path('team', id), 403, 'forbidden');
  await refused(await sessionOf(who.member), 'GET', path('key', key.id), 403, 'forbidden');
  for (const other of [who.admin, who.platform_viewer, who.billing_admin, who.team_admin]) {
    expect((await send(await sessionOf(other), 'GET', path('key', key.id))).status, other.email).toBe(200);
  }
  await signIn(page, who.org_admin);
  await expect((await spendOf(page, key.id)).getByRole('table').getByRole('row')).toHaveText([text('table.empty')]);
});

const RESET = 'api-keys/reset_spend_via_adjustment';

proves(RESET, 'an_adjustment_lets_a_key_that_is_out_of_budget_call_again', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'reset-spent');
  await signIn(page, people().org_admin);
  const key = await makeKey(page.request, 'spent-up', { limit_policy: { budget: { hard_limit: '0.005', period: 'month' } } });
  const spends = async () => (await chat(key.secret, model.name, { max_tokens: 100 })).status;
  await settled();
  await expect.poll(spends).toBe(402);
  await expect.poll(async () => Number((await accountOf(key.id))['reserved'])).toBe(0);
  const before = await accountOf(key.id);

  const form = (await spendOf(page, key.id)).getByRole('form', { name: text('actions.adjust'), exact: true });
  await form.getByLabel('Period', { exact: true }).selectOption('month');
  await form.getByLabel('Amount', { exact: true }).fill('0.01');
  await form.getByLabel('Reason', { exact: true }).fill('the provider was at fault');
  await form.getByRole('button', { name: text('actions.adjust'), exact: true }).click();
  await expect.poll(async () => (await rows('budget_adjustments', { account_id: before['id'] })).length).toBe(1);
  const entry = await row('budget_adjustments', { account_id: before['id'] });
  expect([Math.abs(Number(entry['amount'])), entry['reason']]).toEqual([0.01, 'the provider was at fault']);
  expect(JSON.stringify(entry)).toContain(uuid(people().org_admin.user_id));
  const after = await accountOf(key.id);
  expect([Number(after['adjustments']), after['settled']]).toEqual([0.01, before['settled']]);
  await expect.poll(spends).toBe(200);
  // It was that much and no more.
  await expect.poll(spends).toBe(402);
});

proves(RESET, 'an_adjustment_that_is_none_changes_nothing', async (page) => {
  const who = people();
  const model = await makeModel(await sessionOf(who.admin), 'reset-refused');
  await signIn(page, who.org_admin);
  const key = await makeKey(page.request, 'not-adjusted', { limit_policy: { budget: { hard_limit: '1', period: 'month' } } });
  await chatIs(key.secret, model.name, 200);
  const path = '/admin/v1/budget-adjustments';
  const body = { scope_type: 'key', scope_id: key.id, period: 'month', amount: '1', reason: 'none' };
  await unchanged('budget_adjustments', {}, async () => {
    for (const wrong of [{ amount: '0' }, { amount: '-1' }, { reason: '' }, { reason: 'x'.repeat(1001) }]) {
      await refused(page.request, 'POST', path, 422, 'validation_failed', { body: { ...body, ...wrong } });
    }
    await refused(page.request, 'POST', path, 404, 'not_found', { body: { ...body, period: 'day' } });
    await refused(page.request, 'POST', path, 403, 'forbidden', { body: { ...body, scope_type: 'model_group', scope_id: model.group } });
    await refused(page.request, 'POST', path, 400, 'idempotency_key_required', { body, once: null });
    for (const other of [who.team_admin, who.member, who.platform_viewer]) {
      await refused(await sessionOf(other), 'POST', path, 403, 'forbidden', { body });
    }
  });
  const by: APIRequestContext = await sessionOf(who.billing_admin);
  expect((await send(by, 'POST', path, { body })).status).toBe(201);
});
