import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  chat,
  chatIs,
  dayIn,
  done,
  everyItem,
  idsOf,
  isListedKey,
  isPast,
  KEY_STATES,
  keyRow,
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
  steady,
  toolServer,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Model, Reply, Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  addNames,
  choose,
  confirm,
  everyRow,
  filterBy,
  formOf,
  lineOf,
  openCreate,
  openedRow,
  openRow,
  openSection,
  press,
  rowButton,
  saved,
  saysWhy,
  searchFor,
  secretShown,
  shutTo,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';

const KEYS = '/admin/v1/keys';

/** The page of keys, opened by whoever is signed in; its list. */
async function keysPage(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/api-keys'));
  return openSection(page, 'api-keys', 'list_filter_search');
}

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
  formOf(await openRow(section, id), 'save');

/** Saves `form`; the body that was sent. */
async function save(form: Locator): Promise<unknown> {
  const sent = form.page().waitForRequest((request) => request.method() === 'PATCH');
  await press(form, 'save');
  await saved(form);
  return (await sent).postDataJSON() as unknown;
}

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
    idsOf((await rows('api_keys', { org_id: uuid(org_id) })).filter((key) => isListedKey(key) && fits(key)));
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

  for (const [state, fits] of Object.entries(KEY_STATES)) {
    expect(await shows(() => filterBy(section, 'state', state), fits), state).toBeGreaterThanOrEqual(5);
  }
  const revoked = KEY_STATES['revoked'] ?? (() => false);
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
  const all = async () => (await rows('api_keys')).filter(isListedKey);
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
  const lastDay = dayIn(90);
  const { id, secret } = await keyFromPage(page, 'made-on-the-page', async (form) => {
    await form.getByLabel(text('create_key.owner.user'), { exact: true }).check();
    await form.getByLabel(text('create_key.member'), { exact: true }).selectOption({ value: user_id });
    await form.getByLabel(text('create_key.models'), { exact: true }).selectOption('choose');
    await form.getByRole('group', { name: text('create_key.models.names') }).getByLabel(named.name, { exact: true }).check();
    await form.getByLabel(text('create_key.expires'), { exact: true }).selectOption('date');
    await form.getByLabel(text('create_key.last_day'), { exact: true }).fill(lastDay);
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
  expect(Math.abs(Date.parse(String(held['expires_at'])) - Date.parse(lastDay) - 86_400_000)).toBeLessThanOrEqual(1_000);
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
      await refused(await sessionOf(other), 'PATCH', path, 403, 'forbidden', { version, body });
    }
    await refused(by, 'PATCH', path, 422, 'validation_failed', { version, body: { allowed_tags: ['never-registered'] } });
    await refused(by, 'PATCH', path, 428, 'precondition_required', { body });
    await signIn(page, who.platform_viewer);
    const panel = await openedRow(await keysPage(page), key.id);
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
  // The page says how many were changed, and takes the ticks away with it: the next are ticked after that.
  const says = (key: string, n: number) => expect(section.getByText(text(`done.${key}`).replace('{{n}}', String(n)), { exact: true })).toBeVisible();
  for (const name of ['together-one', 'together-two', 'together-out']) await pick(name).check();
  await expect(section.getByText(text('unfit.block').replace('{{names}}', 'together-out'), { exact: true })).toBeVisible();
  await expect(press('block')).toBeDisabled();
  await pick('together-out').uncheck();
  await press('block').click();
  await confirm(page);
  await expect.poll(states).toEqual(['blocked', 'blocked', 'blocked']);
  await says('block', 2);
  await pick('together-one').check();
  await pick('together-out').check();
  await press('revoke').click();
  await confirm(page);
  await expect.poll(states).toEqual(['revoked', 'blocked', 'revoked']);
  await says('revoke', 2);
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
  await refused(await sessionOf(people().member), 'POST', `${KEYS}/${id}/claim`, 403, 'forbidden');
  await act(section, 'claim', id);
  const secret = await secretShown(section);
  expect(await keyRow(id)).toMatchObject({ state: 'active', key_prefix: secret.slice(3, 11) });
  await chatIs(secret, model.name, 200);
});

proves(ACTIONS, 'nobody_acts_on_a_key_they_may_not_change', async (page) => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const key = await makeKey(by, 'left-alone');
  await unchanged('api_keys', { id: uuid(key.id) }, async () => {
    for (const other of [who.member, who.platform_viewer, who.billing_admin]) {
      const context = await sessionOf(other);
      for (const action of ['rotate', 'block', 'unblock', 'revoke']) {
        await refused(context, 'POST', `${KEYS}/${key.id}/${action}`, 403, 'forbidden');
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
      // Each key of the list is answered for, so the call itself is not refused.
      const { results } = await done(await sessionOf(other), 'POST', path, { body: { items: [item] } });
      expect(results, other.email).toEqual([{ id: key.id, ok: false, code: 'forbidden' }]);
    }
    const form = await openCreate(await keysPage(page), 'bulk_update');
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') sent.push(request.url());
    });
    await form.getByLabel('Items (JSON)', { exact: true }).fill('[{"id": ');
    await form.getByRole('button', { name: text('actions.bulk_update'), exact: true }).last().click();
    await expect(form.getByRole('alert').first()).toBeVisible();
    await expect(form.getByLabel('Items (JSON)', { exact: true })).toHaveAttribute('aria-invalid', 'true');
    expect(sent).toEqual([]);
  });
});

proves(BULK, 'whoever_may_change_a_key_may_change_it_in_a_list', async (page) => {
  const who = people();
  const own = await sessionOf(who.member);
  const mine = await makeKey(own, 'bulk-mine');
  for (const reader of [who.admin, who.team_admin, who.member]) {
    const version = Number((await keyRow(mine.id))['version']);
    const { results } = await done(await sessionOf(reader), 'POST', `${KEYS}/bulk-update`, {
      body: { items: [{ id: mine.id, version, name: `bulk-by-${reader.email}` }] },
    });
    expect(results, reader.email).toEqual([{ id: mine.id, ok: true, version: version + 1 }]);
    expect((await keyRow(mine.id))['name']).toBe(`bulk-by-${reader.email}`);
  }
  // Who may change none is not offered it.
  await signIn(page, who.platform_viewer);
  const section = await keysPage(page);
  await turnToRow(section, mine.id);
  await expect(page.getByRole('main').getByRole('button', { name: text('actions.bulk_update'), exact: true })).toHaveCount(0);
  await become(page, who.billing_admin);
  await page.goto(consoleUrl('/api-keys'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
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
  const own = await sessionOf(who.member);
  await refused(own, 'GET', path('key', key.id), 403, 'forbidden');
  const mine = await makeKey(own, 'unspent-of-mine', { limit_policy: { budget: { hard_limit: '1', period: 'month' } } });
  const model = await makeModel(await sessionOf(who.admin), 'spend-of-mine');
  await chatIs(mine.secret, model.name, 200);
  await expect.poll(async () => Number((await rows('budget_accounts', { scope_kind: 'key', scope_id: mine.id }))[0]?.['settled'])).toBe(0.0035);
  expect((await done(own, 'GET', path('key', mine.id))).items.map(({ settled: spent }: Row) => Number(spent))).toEqual([0.0035]);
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
  expect([Number(entry['amount']), entry['reason']]).toEqual([0.01, 'the provider was at fault']);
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
    // The page says what is wrong, and with which field.
    const form = formOf(await spendOf(page, key.id), 'adjust');
    await form.getByLabel('Period', { exact: true }).selectOption('month');
    await form.getByLabel('Amount', { exact: true }).fill('0');
    await form.getByLabel('Reason', { exact: true }).fill('none');
    const reply = await wrote(page, path, () => press(form, 'adjust'));
    expect([reply.status, reply.body.error.code]).toEqual([422, 'validation_failed']);
    await expect(form.getByRole('alert').getByRole('listitem')).toHaveText(/^amount\s+must be greater than zero$/);
  });
  const by: APIRequestContext = await sessionOf(who.billing_admin);
  expect((await send(by, 'POST', path, { body })).status).toBe(201);
  // Who may adjust none sees what was spent, and no form.
  await become(page, who.platform_viewer);
  const read = await spendOf(page, key.id);
  await expect(read.getByRole('table').first()).toBeVisible();
  await expect(formOf(read, 'adjust')).toHaveCount(0);
});

const GROUPS = '/admin/v1/access-groups';
const GRANTS = '/admin/v1/grants';
const TEMPLATES = '/admin/v1/limit-policy-templates';
const PROJECTS = '/admin/v1/projects';
const TAGS = '/admin/v1/tags';

/** An id that is well formed and nothing has. */
const NOBODY = '0'.repeat(26);

/** The section of `fn` on the page `id`, which `page` goes to. */
async function sectionAt(page: Page, id: string, fn: string): Promise<Locator> {
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, fn);
}

/** Sends the form of a new entry of the list at `path`; the id of what it made. */
async function madeIn(form: Locator, path: string): Promise<string> {
  const { status, body } = await wrote(form.page(), path, () => press(form, 'create'));
  expect(status, JSON.stringify(body)).toBe(201);
  return String(body.id);
}

/** The list in `section` shows row `id`, called `name`, and offers no change of it. */
async function onlyShows(section: Locator, id: string, name: string): Promise<void> {
  const panel = await openedRow(section, id);
  await expect(panel.getByText(name).first()).toBeVisible();
  await expect(panel.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  await expect(section.page().getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
}

/** Runs `attempt`, after which `table` is as it was where it holds `holding`, and nothing was written down of a `kind`. */
const untouched = (table: string, holding: Row, kind: string, attempt: () => Promise<void>): Promise<void> =>
  unchanged('audit_log', { target_kind: kind }, () => unchanged(table, holding, attempt));

/** A team of its own in the organization of `org_admin`: what `more` sets on it, no other case meets. */
async function ownTeam(as: APIRequestContext, name: string, more: Row = {}): Promise<string> {
  const { id } = await done(as, 'POST', '/admin/v1/teams', { body: { org_id: people().org_admin.org_id, name } });
  const path = `/admin/v1/teams/${id}`;
  const { version } = await done(as, 'GET', path);
  if (Object.keys(more).length > 0) await done(as, 'PATCH', path, { version, body: more });
  return id;
}

/** A key of team `team_id`. */
const teamKey = (as: APIRequestContext, team_id: string, name: string, more: Row = {}): Promise<{ id: string; secret: string }> =>
  makeKey(as, name, { team_id, owner: { user_id: people().org_admin.user_id }, ...more });

/** A model that has been given to nobody. */
async function heldBack(admin: APIRequestContext, name: string): Promise<Model> {
  const model = await makeModel(admin, name);
  const grant = await row('grants', { model_group_id: uuid(model.group) });
  await done(admin, 'DELETE', `${GRANTS}/${ulid(String(grant['id']))}`);
  return model;
}

/** What a group holds, as the gateway tells it. */
async function membersOf(as: APIRequestContext, id: string): Promise<{ models: string[]; servers: string[] }> {
  const { model_group_ids, mcp_server_ids } = await done(as, 'GET', `${GROUPS}/${id}`);
  return { models: model_group_ids, servers: mcp_server_ids };
}

const GROUP = 'access-groups/crud';

proves(GROUP, 'a_group_is_made_changed_and_deleted', async (page) => {
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  let section = await sectionAt(page, 'access-groups', 'crud');
  const form = await openCreate(section);
  await form.getByLabel('Name', { exact: true }).fill('ag-made');
  await form.getByLabel('Owning organization', { exact: true }).fill(org_id);
  await form.getByLabel('Description', { exact: true }).fill('for who reads');
  const id = await madeIn(form, GROUPS);
  const group = () => row('access_groups', { id: uuid(id) });
  const read = () => done(page.request, 'GET', `${GROUPS}/${id}`);
  const first = await group();
  expect(first).toMatchObject({ name: 'ag-made', owner_org: uuid(org_id), description: 'for who reads', version: 1 });
  expect(await read()).toMatchObject({ id, name: 'ag-made', owner_org_id: org_id, description: 'for who reads', version: 1 });

  section = await sectionAt(page, 'access-groups', 'crud');
  let edit = await editOf(section, id);
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('ag-made');
  await edit.getByLabel('Description', { exact: true }).fill('for who writes');
  expect(await save(edit)).toEqual({ description: 'for who writes' });
  expect(steady(await group())).toEqual({ ...steady(first), description: 'for who writes' });
  expect(await read()).toMatchObject({ name: 'ag-made', description: 'for who writes', version: 2 });

  section = await sectionAt(page, 'access-groups', 'crud');
  edit = await editOf(section, id);
  await expect(edit.getByLabel('Description', { exact: true })).toHaveValue('for who writes');
  await edit.getByLabel('Name', { exact: true }).fill('ag-renamed');
  expect(await save(edit)).toEqual({ name: 'ag-renamed' });
  expect(await group()).toMatchObject({ name: 'ag-renamed', description: 'for who writes', version: 3 });

  section = await sectionAt(page, 'access-groups', 'crud');
  expect((await wrote(page, `${GROUPS}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
  await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
  expect(await rows('access_groups', { id: uuid(id) })).toEqual([]);
  await refused(page.request, 'GET', `${GROUPS}/${id}`, 404, 'not_found');
});

proves(GROUP, 'a_group_that_is_used_or_named_as_another_stays_as_it_is', async (page) => {
  const { org_id, team_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  await signIn(page, people().org_admin);
  const as = page.request;
  const { id } = await done(as, 'POST', GROUPS, { body: { owner_org_id: org_id, name: 'ag-used' } });
  const other = await done(as, 'POST', GROUPS, { body: { owner_org_id: org_id, name: 'ag-other' } });
  const path = `${GROUPS}/${id}`;
  const model = await done(as, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: org_id, name: 'ag-used-model' } });
  await done(as, 'PUT', `${path}/members`, { version: 1, body: { model_group_ids: [model.id] } });
  await done(admin, 'POST', '/admin/v1/mcp-grants', { body: { access_group_id: id, team_id } });
  const section = await sectionAt(page, 'access-groups', 'crud');
  await untouched('access_groups', {}, 'access_group', () =>
    unchanged('access_group_members', { access_group_id: uuid(id) }, async () => {
      await refused(as, 'DELETE', path, 409, 'cascade_conflict');
      await refused(as, 'PATCH', path, 409, 'version_conflict', { version: 1, body: { name: 'late' } });
      await refused(as, 'PATCH', path, 428, 'precondition_required', { body: { name: 'late' } });
      await refused(as, 'PATCH', path, 409, 'conflict', { version: 2, body: { name: 'ag-other' } });
      for (const name of ['', 'x'.repeat(129)]) await refused(as, 'POST', GROUPS, 400, 'invalid_request', { body: { owner_org_id: org_id, name } });
      expect((await wrote(page, `${GROUPS}/${id}`, () => act(section, 'delete', id))).status).toBe(409);
      await saysWhy(section);

      const form = await openCreate(section);
      const sent: string[] = [];
      page.on('request', (request) => {
        if (request.method() === 'POST') sent.push(request.url());
      });
      await press(form, 'create');
      const isMissing = (input: HTMLElement | SVGElement) => (input as HTMLInputElement).validity.valueMissing;
      expect(await form.getByLabel('Name', { exact: true }).evaluate(isMissing)).toBe(true);
      expect(sent).toEqual([]);
      await form.getByLabel('Name', { exact: true }).fill('ag-other');
      expect(await wrote(page, GROUPS, () => press(form, 'create'))).toMatchObject({ status: 409, body: { error: { code: 'conflict' } } });
      await expect(form.getByLabel('Name', { exact: true })).toHaveValue('ag-other');
    }),
  );
  // The name is taken in this organization only.
  expect((await send(admin, 'POST', GROUPS, { body: { name: 'ag-other' } })).status).toBe(201);
  await done(as, 'DELETE', `${GROUPS}/${other.id}`);
});

proves(GROUP, 'a_save_over_a_later_one_is_refused', async (page) => {
  await signIn(page, people().org_admin);
  const { id } = await done(page.request, 'POST', GROUPS, { body: { owner_org_id: people().org_admin.org_id, name: 'ag-contested' } });
  const edit = await editOf(await sectionAt(page, 'access-groups', 'crud'), id);
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('ag-contested');
  await done(page.request, 'PATCH', `${GROUPS}/${id}`, { version: 1, body: { name: 'ag-by-another' } });
  await untouched('access_groups', { id: uuid(id) }, 'access_group', async () => {
    await edit.getByLabel('Name', { exact: true }).fill('ag-by-me');
    await press(edit, 'save');
    await expect(edit.getByRole('alert').filter({ hasText: text('shell.conflict') })).toBeVisible();
  });
  await edit.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('ag-by-another');
});

proves(GROUP, 'who_may_not_write_a_group_cannot', async (page) => {
  // Six people sign in one after another.
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const by = await sessionOf(who.org_admin);
  const group = async (owner_org_id: string | null, name: string): Promise<string> =>
    (await done(admin, 'POST', GROUPS, { body: { owner_org_id, name } })).id;
  const [everybodys, ours, theirs] = [
    await group(null, 'ag-everybodys'),
    await group(who.org_admin.org_id, 'ag-ours'),
    await group(who.other_org.org_id, 'ag-theirs'),
  ];
  const body = { name: 'taken' };
  await untouched('access_groups', {}, 'access_group', async () => {
    for (const owner_org_id of [null, who.other_org.org_id]) {
      await refused(by, 'POST', GROUPS, 403, 'forbidden', { body: { owner_org_id, name: 'reached' } });
    }
    for (const id of [everybodys, theirs]) {
      await refused(by, 'PATCH', `${GROUPS}/${id}`, 403, 'forbidden', { version: 1, body });
      await refused(by, 'DELETE', `${GROUPS}/${id}`, 403, 'forbidden');
    }
    await refused(by, 'GET', `${GROUPS}/${theirs}`, 404, 'not_found');
    const reader = await sessionOf(who.platform_viewer);
    expect((await done(reader, 'GET', `${GROUPS}/${theirs}`)).name).toBe('ag-theirs');
    for (const other of [reader, await sessionOf(who.member), await sessionOf(who.team_admin), await sessionOf(who.billing_admin)]) {
      await refused(other, 'POST', GROUPS, 403, 'forbidden', { body: { owner_org_id: who.org_admin.org_id, name: 'reached' } });
      await refused(other, 'PATCH', `${GROUPS}/${ours}`, 403, 'forbidden', { version: 1, body });
      await refused(other, 'DELETE', `${GROUPS}/${ours}`, 403, 'forbidden');
      if (other === reader) continue;
      await refused(other, 'GET', `${GROUPS}/${ours}`, 404, 'not_found');
      expect(await everyItem(other, GROUPS)).toEqual([]);
    }
  });
  const seen = (await everyItem(by, GROUPS)).map(({ id }) => id as string);
  expect([everybodys, ours, theirs].map((id) => seen.includes(id))).toEqual([true, true, false]);
  await signIn(page, who.platform_viewer);
  await onlyShows(await sectionAt(page, 'access-groups', 'crud'), ours, 'ag-ours');
  await shutTo(page, 'access-groups', who.org_admin, who.member, who.team_admin, who.billing_admin);
});

const GRANT = 'access-groups/grant_to_org_team_key';

/** The entries of the field `label`, each with the button that drops it. */
const entriesOf = (form: Locator, label: string): Locator =>
  form.getByRole('list', { name: text('kit.entriesOf').replace('{{name}}', label), exact: true }).getByRole('button');

/** Adds the object `id` to the entries of the field `label`, which has none yet. */
async function addId(form: Locator, label: string, id: string): Promise<void> {
  await expect(entriesOf(form, label)).toHaveCount(0);
  await form.getByRole('combobox', { name: label, exact: true }).fill(id);
  await expect(entriesOf(form, label)).toHaveCount(1);
}

/** Changes on the page what group `id` holds, in its details: what `change` does to the form there. */
async function changeGroup(page: Page, id: string, change: (form: Locator) => Promise<void>): Promise<void> {
  const form = formOf(await openRow(await sectionAt(page, 'access-groups', 'crud'), id), 'set_members');
  await change(form);
  const { status, body } = await wrote(page, `${GROUPS}/${id}/members`, () => press(form, 'set_members'));
  expect(status, JSON.stringify(body)).toBe(200);
}

/** Narrows the grants in `section` to those of team `id`: the name of the filter is shorter than that of the field. */
async function grantedTo(section: Locator, id: string): Promise<void> {
  const [bar, label] = [section.getByRole('search'), text('filters.grantee_team_id')];
  await bar.getByRole('button', { name: new RegExp(`^${label}(: .*)?$`) }).click();
  await bar.getByLabel(label, { exact: true }).fill(id);
}

proves(GRANT, 'a_model_is_called_by_the_team_it_is_granted_to_until_that_is_taken_back', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const model = await heldBack(as, 'ag-granted');
  const [given, not] = [await ownTeam(as, 'ag-given'), await ownTeam(as, 'ag-not-given')];
  const [its, others] = [await teamKey(as, given, 'ag-given'), await teamKey(as, not, 'ag-not-given')];
  await chatIs(its.secret, model.name, 404, 'model_not_found');

  const section = await sectionAt(page, 'access-groups', 'grant_to_org_team_key');
  const form = await openCreate(section);
  await form.getByLabel('Model group', { exact: true }).fill(model.group);
  await form.getByLabel('Grantee kind', { exact: true }).selectOption('team');
  await form.getByLabel('Team', { exact: true }).fill(given);
  const id = await madeIn(form, GRANTS);
  expect(await row('grants', { id: uuid(id) })).toMatchObject({
    model_group_id: uuid(model.group),
    access_group_id: null,
    team_id: uuid(given),
    org_id: null,
    project_id: null,
    created_by_user_id: (await row('users', { email: people().admin.email }))['id'],
  });
  await chatIs(its.secret, model.name, 200);
  await chatIs(others.secret, model.name, 404, 'model_not_found');

  // The panel of the new grant stands over the filters.
  await form.getByRole('button', { name: text('actions.close'), exact: true }).click();
  const ofTeam = async () => idsOf(await rows('grants', { team_id: uuid(given) }));
  expect(await everyRow(section, GRANTS, () => grantedTo(section, given))).toEqual(await ofTeam());
  expect(await everyRow(section, GRANTS, () => filterBy(section, 'resource_kind', 'model_group'))).toEqual([id]);
  expect(await everyRow(section, GRANTS, () => filterBy(section, 'resource_kind', 'mcp_server'))).toEqual([]);
  const whole = await sectionAt(page, 'access-groups', 'grant_to_org_team_key');
  expect((await wrote(page, `${GRANTS}/${id}`, () => act(whole, 'delete', id))).status).toBe(204);
  expect(await ofTeam()).toEqual([]);
  await chatIs(its.secret, model.name, 404, 'model_not_found');
});

proves(GRANT, 'a_grant_reaches_a_whole_organization_or_one_project', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const model = await heldBack(as, 'ag-reached');
  const team = await ownTeam(as, 'ag-reaching');
  const project = await done(as, 'POST', PROJECTS, { body: { team_id: team, name: 'ag-project' } });
  const [inside, beside] = [await teamKey(as, team, 'ag-inside', { project_id: project.id }), await teamKey(as, team, 'ag-beside')];
  const grants = async (kind: string, label: string, to: string): Promise<string> => {
    const form = await openCreate(await sectionAt(page, 'access-groups', 'grant_to_org_team_key'));
    await form.getByLabel('Model group', { exact: true }).fill(model.group);
    await form.getByLabel('Grantee kind', { exact: true }).selectOption(kind);
    await form.getByLabel(label, { exact: true }).fill(to);
    return madeIn(form, GRANTS);
  };
  const first = await grants('project', 'Project', project.id);
  expect(await row('grants', { id: uuid(first) })).toMatchObject({ project_id: uuid(project.id), team_id: null, org_id: null });
  await chatIs(inside.secret, model.name, 200);
  await chatIs(beside.secret, model.name, 404, 'model_not_found');
  const { org_id } = people().org_admin;
  const second = await grants('org', 'Organization', org_id);
  expect(await row('grants', { id: uuid(second) })).toMatchObject({ org_id: uuid(org_id), team_id: null, project_id: null });
  await chatIs(beside.secret, model.name, 200);
});

proves(GRANT, 'what_a_group_holds_is_there_for_whom_it_is_granted_to', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const model = await heldBack(as, 'ag-held');
  const tools = await toolServer();
  const server = await done(as, 'POST', '/admin/v1/mcp-servers', {
    body: { name: 'ag_tools', transport: 'http', url: tools.url, auth: { kind: 'none' }, default_cost_per_query: '0' },
  });
  const { id } = await done(as, 'POST', GROUPS, { body: { name: 'ag-holding' } });
  const team = await ownTeam(as, 'ag-holding');
  const key = await teamKey(as, team, 'ag-holding', { scopes: ['inference', 'mcp'] });
  const uses = async () => {
    const { status, body } = await call(key.secret, '/mcp-rest/tools/call', { name: 'ag_tools-echo', arguments: { text: 'heard' } });
    return status === 200 ? body.content[0].text : [status, body.error.code];
  };
  const unknown = [404, 'unknown_tool'];
  await done(as, 'POST', '/admin/v1/mcp-grants', { body: { access_group_id: id, team_id: team } });
  await settled();
  expect(await uses()).toEqual(unknown);

  await changeGroup(page, id, async (form) => {
    await addId(form, 'Model groups', model.group);
    await addId(form, 'MCP servers', server.id);
  });
  const held = await rows('access_group_members', { access_group_id: uuid(id) });
  const kept = (name: string) => held.flatMap((member) => (member[name] === null ? [] : [member[name]]));
  expect([kept('model_group_id'), kept('mcp_server_id')]).toEqual([[uuid(model.group)], [uuid(server.id)]]);
  expect(await membersOf(as, id)).toEqual({ models: [model.group], servers: [server.id] });
  expect((await row('access_groups', { id: uuid(id) }))['version']).toBe(2);
  await settled();
  await expect.poll(uses).toBe('heard');
  expect((await chat(key.secret, model.name)).status).toBe(200);

  // Nothing is done to the servers this time: they stay as the page read them.
  await changeGroup(page, id, async (form) => {
    await expect(entriesOf(form, 'MCP servers')).toHaveCount(1);
    await entriesOf(form, 'Model groups').click();
  });
  expect(await membersOf(as, id)).toEqual({ models: [], servers: [server.id] });
  await settled();
  expect(await uses()).toBe('heard');
  await changeGroup(page, id, (form) => entriesOf(form, 'MCP servers').click());
  expect(await membersOf(as, id)).toEqual({ models: [], servers: [] });
  await settled();
  await expect.poll(uses).toEqual(unknown);
});

proves(GRANT, 'a_group_is_granted_and_taken_back_on_the_page', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const { id } = await done(as, 'POST', GROUPS, { body: { name: 'ag-handed-out' } });
  const team = await ownTeam(as, 'ag-handed');
  const section = await sectionAt(page, 'access-groups', 'grant_to_org_team_key');
  const form = await openCreate(section);
  await expect(form.getByLabel('Model group', { exact: true })).toBeVisible();
  await lacking('D31', /element\(s\) not found/, () => expect(form.getByLabel('Access group', { exact: true })).toBeVisible({ timeout: 3_000 }));

  const grant = await done(as, 'POST', '/admin/v1/mcp-grants', { body: { access_group_id: id, team_id: team } });
  expect(await row('grants', { id: uuid(grant.id) })).toMatchObject({ access_group_id: uuid(id), team_id: uuid(team), model_group_id: null });
  const listing = await sectionAt(page, 'access-groups', 'grant_to_org_team_key');
  expect(await everyRow(listing, GRANTS, () => grantedTo(listing, team))).toEqual([grant.id]);
  const { status } = await wrote(page, `${GRANTS}/${grant.id}`, () => act(listing, 'delete', grant.id));
  await lacking('D47', /Received: +404/, () => expect(Promise.resolve(status)).resolves.toBe(204));
  await done(as, 'DELETE', `/admin/v1/mcp-grants/${grant.id}`);
  expect(await rows('grants', { id: uuid(grant.id) })).toEqual([]);
});

proves(GRANT, 'a_server_that_was_not_given_to_an_organization_is_not_reached_through_a_group_of_its_own', async () => {
  const who = people();
  const { org_id } = who.org_admin;
  const [admin, by] = [await sessionOf(who.admin), await sessionOf(who.org_admin)];
  const server = await done(admin, 'POST', '/admin/v1/mcp-servers', {
    body: {
      name: 'ag_withheld',
      transport: 'http',
      url: (await toolServer()).url,
      auth: { kind: 'none' },
      visibility: 'granted',
      default_cost_per_query: '0',
    },
  });
  const team = await ownTeam(by, 'ag-withheld');
  const key = await teamKey(by, team, 'ag-withheld', { scopes: ['inference', 'mcp'] });
  const uses = async () => {
    const { status, body } = await call(key.secret, '/mcp-rest/tools/call', { name: 'ag_withheld-echo', arguments: { text: 'heard' } });
    return status === 200 ? body.content[0].text : [status, body.error.code];
  };
  const unknown = [404, 'unknown_tool'];
  await settled();
  expect(await uses()).toEqual(unknown);
  // Nobody of the organization may give it the server.
  await refused(by, 'POST', '/admin/v1/mcp-grants', 403, 'forbidden', { body: { mcp_server_id: server.id, org_id } });

  const group = await done(by, 'POST', GROUPS, { body: { owner_org_id: org_id, name: 'ag-withheld' } });
  await refused(by, 'PUT', `${GROUPS}/${group.id}/members`, 400, 'invalid_request', { version: 1, body: { mcp_server_ids: [server.id] } });
  const grant = await done(by, 'POST', '/admin/v1/mcp-grants', { body: { access_group_id: group.id, org_id } });
  await settled();
  expect(await uses()).toEqual(unknown);

  await done(by, 'DELETE', `/admin/v1/mcp-grants/${grant.id}`);
  await settled();
  await expect.poll(uses).toEqual(unknown);
});

proves(GRANT, 'nobody_hands_out_what_is_not_theirs', async (page) => {
  const who = people();
  const { org_id, team_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const by = await sessionOf(who.org_admin);
  const model = await heldBack(admin, 'ag-not-ours');
  const group = await done(by, 'POST', GROUPS, { body: { owner_org_id: org_id, name: 'ag-not-filled' } });
  const own = await done(by, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: org_id, name: 'ag-our-own' } });
  const members = `${GROUPS}/${group.id}/members`;
  const granting = (grantee_kind: string, grantee_id: string, model_group_id: string) => ({ body: { grantee_kind, grantee_id, model_group_id } });
  await untouched('grants', {}, 'grant', async () => {
    await refused(by, 'POST', GRANTS, 403, 'forbidden', granting('org', org_id, model.group));
    await refused(by, 'POST', GRANTS, 403, 'forbidden', granting('org', who.other_org.org_id, own.id));
    await refused(admin, 'POST', GRANTS, 404, 'not_found', granting('team', NOBODY, model.group));
    await refused(by, 'POST', GRANTS, 403, 'forbidden', granting('team', NOBODY, own.id));
    // A key is given nothing of its own.
    await refused(admin, 'POST', GRANTS, 400, 'invalid_request', granting('key', NOBODY, model.group));
    for (const other of [who.platform_viewer, who.member, who.team_admin, who.billing_admin]) {
      const context = await sessionOf(other);
      await refused(context, 'POST', GRANTS, 403, 'forbidden', granting('team', team_id, own.id));
      await refused(context, 'PUT', members, 403, 'forbidden', { version: 1, body: { model_group_ids: [own.id] } });
    }
  });
  await untouched('access_group_members', { access_group_id: uuid(group.id) }, 'access_group', async () => {
    const late = await send(by, 'PUT', members, { version: 1, body: { model_group_ids: [model.group] } });
    expect([late.status, late.body.error.message]).toEqual([400, 'a model group is not one this access group may hold']);
    await refused(by, 'PUT', members, 409, 'version_conflict', { version: 7, body: { model_group_ids: [own.id] } });
    await refused(by, 'PUT', members, 428, 'precondition_required', { body: { model_group_ids: [own.id] } });
    await refused(by, 'PUT', members, 400, 'invalid_request', { version: 1, body: {} });
  });
  const grant = await done(by, 'POST', GRANTS, granting('org', org_id, own.id));
  await refused(by, 'POST', GRANTS, 409, 'conflict', granting('org', org_id, own.id));
  await signIn(page, who.platform_viewer);
  const section = await sectionAt(page, 'access-groups', 'grant_to_org_team_key');
  await turnToRow(section, grant.id);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
  const panel = await openedRow(await sectionAt(page, 'access-groups', 'crud'), group.id);
  await expect(panel.getByText('ag-not-filled').first()).toBeVisible();
  await expect(formOf(panel, 'set_members')).toHaveCount(0);
  await done(by, 'DELETE', `${GRANTS}/${grant.id}`);
});

const GROUP_BUDGET = 'access-groups/group_budget';

/** Asks for the budgets that `id`, an object of the kind `kind`, has for access groups. */
async function chooseScope(section: Locator, kind: string, label: string, id: string): Promise<void> {
  const chooser = section.getByRole('form', { name: text('kit.chooser'), exact: true });
  await chooser.getByLabel('Scope type', { exact: true }).selectOption(kind);
  await choose(section, label, id);
}

proves(GROUP_BUDGET, 'the_budget_a_team_has_for_a_group_is_shown', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const model = await makeModel(as, 'ag-budgeted');
  const { id } = await done(as, 'POST', GROUPS, { body: { name: 'ag-budgeted' } });
  const team = await ownTeam(as, 'ag-budgeted');
  const path = `/admin/v1/teams/${team}`;
  const limits = async (policy: unknown): Promise<void> => {
    const { version } = await done(as, 'GET', path);
    await done(as, 'PUT', `${path}/limit-policy`, { version, body: { policy } });
  };
  const budget = { hard_limit: '1', period: 'month' };
  await limits({ budget });
  const key = await teamKey(as, team, 'ag-budgeted');
  await chatIs(key.secret, model.name, 200);
  await lacking('D27', /: 400 .*"invalid_request"/, () => limits({ budget, resource_budgets: [[{ access_group: id }, budget]] }));

  // What the team has for everything is no budget for a group.
  const accounts = () => rows('budget_accounts', { scope_kind: 'team', scope_id: team });
  await expect.poll(async () => (await accounts()).length).toBeGreaterThan(0);
  const read = async (more: string) => (await done(as, 'GET', `/admin/v1/budget-balances?scope_type=team&scope_id=${team}${more}`)).items as Row[];
  expect(await read('')).toHaveLength((await accounts()).length);
  expect((await accounts()).filter((account) => account['resource_kind'] === 'access_group')).toEqual([]);
  expect(await read('&resource_kind=access_group')).toEqual([]);
  const section = await sectionAt(page, 'access-groups', 'group_budget');
  await chooseScope(section, 'team', 'Team', team);
  await expect(section.getByRole('table').getByRole('row')).toHaveText([text('table.empty')]);
});

proves(GROUP_BUDGET, 'nobody_reads_the_budgets_of_what_they_may_not_see', async (page) => {
  const who = people();
  const path = (type: string, id: string) => `/admin/v1/budget-balances?scope_type=${type}&scope_id=${id}&resource_kind=access_group`;
  await signIn(page, who.org_admin);
  const as = page.request;
  for (const reader of [who.org_admin, who.platform_viewer]) {
    expect((await done(await sessionOf(reader), 'GET', path('team', who.org_admin.team_id))).items, reader.email).toEqual([]);
  }
  for (const id of [who.other_org.team_id, NOBODY]) await refused(as, 'GET', path('team', id), 403, 'forbidden');
  await refused(as, 'GET', path('org', who.other_org.org_id), 403, 'forbidden');
  await refused(as, 'GET', path('team', 'no-id'), 404, 'not_found');
  await refused(as, 'GET', path('access_group', NOBODY), 422, 'validation_failed');
  await refused(await sessionOf(who.member), 'GET', path('team', who.member.team_id), 403, 'forbidden');
  const section = await sectionAt(page, 'access-groups', 'group_budget');
  await chooseScope(section, 'team', 'Team', who.other_org.team_id);
  await expect(section.getByRole('alert').filter({ hasText: text('shell.refused') })).toBeVisible();
  // There is no list of memberships to choose from: the id is typed, and asked for with a button.
  await chooseScope(section, 'membership', 'Scope ID', NOBODY);
  const asked = page.waitForResponse((reply) => new URL(reply.url()).pathname === '/admin/v1/budget-balances');
  await press(section, 'load');
  await asked;
  await expect(section.getByRole('alert').filter({ hasText: text('shell.refused') })).toBeVisible();
});

const TEMPLATE = 'budgets/template_crud';

proves(TEMPLATE, 'a_template_is_made_changed_and_deleted', async (page) => {
  const { org_id } = people().org_admin;
  await signIn(page, people().org_admin);
  let section = await sectionAt(page, 'budgets', 'template_crud');
  const form = await openCreate(section);
  await form.getByLabel('Name', { exact: true }).fill('bt-made');
  await form.getByLabel('Budget', { exact: true }).fill('12.50');
  await form.getByLabel('Warn me at', { exact: true }).fill('10');
  await form.getByLabel('Budget period', { exact: true }).selectOption('day');
  await form.getByLabel('Requests a minute', { exact: true }).fill('60');
  const id = await madeIn(form, TEMPLATES);
  const template = () => row('limit_policy_templates', { id: uuid(id) });
  const read = () => done(page.request, 'GET', `${TEMPLATES}/${id}`);
  const first = await template();
  // An administrator of one organization makes what is of that organization.
  expect(first).toMatchObject({ name: 'bt-made', owner_org: uuid(org_id), version: 1, deleted_at: null });
  const { budget, rate } = (await read()).policy;
  expect([Number(budget.hard_limit), Number(budget.soft_limit), budget.period, rate.rpm]).toEqual([12.5, 10, 'day', 60]);
  expect(await read()).toMatchObject({ id, name: 'bt-made', owner_org_id: org_id, policy: first['policy'], version: 1 });

  section = await sectionAt(page, 'budgets', 'template_crud');
  let edit = await editOf(section, id);
  await expect(edit.getByLabel('Requests a minute', { exact: true })).toHaveValue('60');
  await edit.getByLabel('Name', { exact: true }).fill('bt-renamed');
  expect(await save(edit)).toEqual({ name: 'bt-renamed' });
  expect(steady(await template())).toEqual({ ...steady(first), name: 'bt-renamed' });

  section = await sectionAt(page, 'budgets', 'template_crud');
  edit = await editOf(section, id);
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('bt-renamed');
  await edit.getByLabel('Requests a minute', { exact: true }).fill('90');
  await save(edit);
  const changed = (await read()).policy;
  expect([changed.budget, changed.rate.rpm]).toEqual([budget, 90]);
  expect(await template()).toMatchObject({ name: 'bt-renamed', policy: changed, version: 3 });

  section = await sectionAt(page, 'budgets', 'template_crud');
  expect((await wrote(page, `${TEMPLATES}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
  await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
  expect((await template())['deleted_at']).not.toBeNull();
  await refused(page.request, 'GET', `${TEMPLATES}/${id}`, 404, 'not_found');
});

proves(TEMPLATE, 'a_template_that_is_none_is_not_kept', async (page) => {
  const { org_id } = people().org_admin;
  await signIn(page, people().org_admin);
  const as = page.request;
  const policy = { budget: { hard_limit: '1', period: 'month' } };
  const { id } = await done(as, 'POST', TEMPLATES, { body: { owner_org_id: org_id, name: 'bt-kept', policy } });
  await done(as, 'PATCH', `${TEMPLATES}/${id}`, { version: 1, body: { name: 'bt-kept-on' } });
  await done(as, 'POST', TEMPLATES, { body: { owner_org_id: org_id, name: 'bt-taken', policy } });
  const crossed = { budget: { hard_limit: '1', soft_limit: '2', period: 'month' } };
  await untouched('limit_policy_templates', { owner_org: uuid(org_id) }, 'limit_template', async () => {
    const wrong = [{ name: '' }, { name: 'x'.repeat(129) }, { policy: crossed }, { policy: { budgets: [] } }];
    for (const more of wrong) {
      await refused(as, 'POST', TEMPLATES, 400, 'invalid_request', { body: { owner_org_id: org_id, name: 'bt-none', policy, ...more } });
      await refused(as, 'PATCH', `${TEMPLATES}/${id}`, 400, 'invalid_request', { version: 2, body: more });
    }
    await refused(as, 'POST', TEMPLATES, 409, 'conflict', { body: { owner_org_id: org_id, name: 'bt-taken', policy } });
    await refused(as, 'PATCH', `${TEMPLATES}/${id}`, 409, 'conflict', { version: 2, body: { name: 'bt-taken' } });
    await refused(as, 'PATCH', `${TEMPLATES}/${id}`, 409, 'version_conflict', { version: 1, body: { name: 'late' } });
    await refused(as, 'PATCH', `${TEMPLATES}/${id}`, 428, 'precondition_required', { body: { name: 'late' } });

    const form = await openCreate(await sectionAt(page, 'budgets', 'template_crud'));
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') sent.push(request.url());
    });
    await form.getByLabel('Name', { exact: true }).fill('bt-crossed');
    await form.getByLabel('Budget', { exact: true }).fill('1');
    await form.getByLabel('Warn me at', { exact: true }).fill('2');
    await press(form, 'create');
    const said = await form.getByLabel('Warn me at', { exact: true }).evaluate((input) => (input as HTMLInputElement).validationMessage);
    expect(said).toBe(text('create_key.wrong.soft_limit'));
    expect(sent).toEqual([]);
  });
});

proves(TEMPLATE, 'who_may_not_write_a_template_cannot', async (page) => {
  // Five people sign in one after another.
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const by = await sessionOf(who.org_admin);
  const policy = { rate: { rpm: 100 } };
  const template = async (owner_org_id: string | null, name: string): Promise<string> =>
    (await done(admin, 'POST', TEMPLATES, { body: { owner_org_id, name, policy } })).id;
  const [everybodys, theirs] = [await template(null, 'bt-everybodys'), await template(who.other_org.org_id, 'bt-theirs')];
  await untouched('limit_policy_templates', {}, 'limit_template', async () => {
    for (const owner_org_id of [null, who.other_org.org_id]) {
      await refused(by, 'POST', TEMPLATES, 403, 'forbidden', { body: { owner_org_id, name: 'reached', policy } });
    }
    for (const id of [everybodys, theirs]) {
      await refused(by, 'PATCH', `${TEMPLATES}/${id}`, 403, 'forbidden', { version: 1, body: { name: 'taken' } });
      await refused(by, 'DELETE', `${TEMPLATES}/${id}`, 403, 'forbidden');
    }
    await refused(by, 'GET', `${TEMPLATES}/${theirs}`, 404, 'not_found');
    for (const [other, reads] of [[who.platform_viewer, true], [who.team_admin, true], [who.member, false], [who.billing_admin, false]] as const) {
      const context = await sessionOf(other);
      await refused(context, 'POST', TEMPLATES, 403, 'forbidden', { body: { owner_org_id: who.org_admin.org_id, name: 'reached', policy } });
      await refused(context, 'PATCH', `${TEMPLATES}/${everybodys}`, 403, 'forbidden', { version: 1, body: { name: 'taken' } });
      await refused(context, 'DELETE', `${TEMPLATES}/${everybodys}`, 403, 'forbidden');
      if (reads) expect((await done(context, 'GET', `${TEMPLATES}/${everybodys}`)).name, other.email).toBe('bt-everybodys');
      else await refused(context, 'GET', `${TEMPLATES}/${everybodys}`, 404, 'not_found');
    }
  });
  await signIn(page, who.team_admin);
  await onlyShows(await sectionAt(page, 'budgets', 'template_crud'), everybodys, 'bt-everybodys');
  await shutTo(page, 'budgets', who.platform_viewer, who.member, who.billing_admin);
});

const REFERRERS = 'budgets/referrers_update_together';

proves(REFERRERS, 'a_team_takes_a_template_and_is_named_as_one_that_uses_it', async (page) => {
  await signIn(page, people().org_admin);
  const as = page.request;
  const { org_id } = people().org_admin;
  const { id } = await done(as, 'POST', TEMPLATES, { body: { owner_org_id: org_id, name: 'bt-referred', policy: { rate: { rpm: 100 } } } });
  const team = await ownTeam(as, 'bt-referring');
  const model = await makeModel(await sessionOf(people().admin), 'bt-referred-model');
  const { secret } = await teamKey(as, team, 'bt-referring');
  const { version } = await done(as, 'GET', `/admin/v1/teams/${team}`);
  await done(as, 'PUT', `/admin/v1/teams/${team}/limit-template`, { version, body: { limit_template_id: id } });
  for (let n = 0; n < 2; n += 1) await chatIs(secret, model.name, 200);

  const using = async (table: string) => idsOf(await rows(table, { limit_template_id: uuid(id) }));
  const told = await done(as, 'GET', `${TEMPLATES}/${id}/referrers`);
  const named = (kind: string) => (told[kind] as Row[]).map((one) => one['id']);
  expect(named('teams')).toEqual([team]);
  expect([named('teams'), named('keys')]).toEqual([await using('teams'), await using('api_keys')]);
  // An end user takes one by no other way than they do.
  expect(named('end_users')).toEqual([]);
  expect(told.truncated).toBe(false);
  const section = await sectionAt(page, 'budgets', 'referrers_update_together');
  await choose(section, 'Limit template', id);
  await expect(section.getByRole('table')).toHaveCount(3);
  const users = (kind: string) => section.getByRole('table', { name: kind, exact: true });
  await expect(users('Teams').getByRole('cell', { name: 'bt-referring', exact: true })).toBeVisible();
  for (const none of ['Keys', 'End users']) await expect(users(none).getByRole('row')).toHaveText([text('table.empty')]);

  // What the template is changed to holds for the team at once, and it stays as long as the team goes by it.
  await done(as, 'PATCH', `${TEMPLATES}/${id}`, { version: 1, body: { policy: { rate: { rpm: 1 } } } });
  await chatIs(secret, model.name, 429);
  await refused(as, 'DELETE', `${TEMPLATES}/${id}`, 409, 'cascade_conflict');
});

proves(REFERRERS, 'the_uses_of_a_template_one_may_not_see_are_not_told', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const policy = { rate: { rpm: 100 } };
  const theirs = (await done(admin, 'POST', TEMPLATES, { body: { owner_org_id: who.other_org.org_id, name: 'bt-uses-theirs', policy } })).id;
  const gone = (await done(admin, 'POST', TEMPLATES, { body: { owner_org_id: who.org_admin.org_id, name: 'bt-uses-gone', policy } })).id;
  await done(admin, 'DELETE', `${TEMPLATES}/${gone}`);
  const everybodys = (await done(admin, 'POST', TEMPLATES, { body: { owner_org_id: null, name: 'bt-uses-everybodys', policy } })).id;
  for (const reader of [who.platform_viewer, who.org_admin, who.team_admin]) {
    const told = await done(await sessionOf(reader), 'GET', `${TEMPLATES}/${everybodys}/referrers`);
    expect(told, reader.email).toMatchObject({ teams: [], keys: [], end_users: [], truncated: false });
  }
  await signIn(page, who.org_admin);
  for (const id of [theirs, gone, NOBODY]) await refused(page.request, 'GET', `${TEMPLATES}/${id}/referrers`, 404, 'not_found');
  for (const other of [who.member, who.billing_admin]) {
    await refused(await sessionOf(other), 'GET', `${TEMPLATES}/${theirs}/referrers`, 404, 'not_found');
  }
  const section = await sectionAt(page, 'budgets', 'referrers_update_together');
  await choose(section, 'Limit template', theirs);
  await expect(section.getByRole('alert')).toContainText('not_found');
});

const PROJECT = 'projects/crud';

/** Adds `name`, which the gateway does not list, to the entries of the field `label`. */
async function typeName(form: Locator, label: string, name: string): Promise<void> {
  const field = form.getByRole('combobox', { name: label, exact: true });
  await field.fill(name);
  await field.press('Enter');
  await expect(form.getByRole('button', { name: `Remove ${name}`, exact: true })).toBeVisible();
}

/** The form that sets the limits of project `id`, opened from the list in `section`. */
const limitsForm = async (section: Locator, id: string): Promise<Locator> =>
  formOf(await openRow(section, id), 'replace_limit_policy');

/** Gives project `id` the limits that are in `form`. */
async function replaceLimits(form: Locator, id: string): Promise<void> {
  const { status, body } = await wrote(form.page(), `${PROJECTS}/${id}/limit-policy`, () => press(form, 'replace_limit_policy'));
  expect(status, JSON.stringify(body)).toBe(200);
  await saved(form);
}

proves(PROJECT, 'a_project_is_made_changed_and_deleted', async (page) => {
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  const as = page.request;
  const model = await makeModel(as, 'pr-model');
  const team = await ownTeam(as, 'pr-made');
  let section = await sectionAt(page, 'projects', 'crud');
  const form = await openCreate(section);
  await form.getByLabel('Team', { exact: true }).fill(team);
  await form.getByLabel('Name', { exact: true }).fill('pr-made');
  const id = await madeIn(form, PROJECTS);
  const project = () => row('projects', { id: uuid(id) });
  const first = await project();
  expect(first).toMatchObject({ name: 'pr-made', team_id: uuid(team), org_id: uuid(org_id), limit_policy: null, version: 1, deleted_at: null });

  section = await sectionAt(page, 'projects', 'crud');
  let edit = await editOf(section, id);
  await addNames(edit, 'Allowed models', model.name);
  await edit.getByLabel('Priority class', { exact: true }).fill('gold');
  await typeName(edit, 'Policies', 'pr-policy');
  await typeName(edit, 'Allowed prompts', 'pr-prompt');
  await typeName(edit, 'Allowed plugins', 'pr-plugin');
  await typeName(edit, 'Allowed search tools', 'pr-tool');
  await edit.getByRole('checkbox', { name: 'Claude Code', exact: true }).check();
  const set = {
    allowed_models: [model.name],
    priority_class: 'gold',
    policies: ['pr-policy'],
    allowed_prompts: ['pr-prompt'],
    allowed_plugins: ['pr-plugin'],
    allowed_search_tools: ['pr-tool'],
    allowed_harnesses: ['claude_code'],
  };
  expect(await save(edit)).toEqual(set);
  expect(steady(await project())).toEqual({ ...steady(first), ...set });
  expect(await done(as, 'GET', `${PROJECTS}/${id}`)).toMatchObject({ id, name: 'pr-made', team_id: team, org_id, version: 2, ...set });

  section = await sectionAt(page, 'projects', 'crud');
  edit = await editOf(section, id);
  await expect(edit.getByLabel('Priority class', { exact: true })).toHaveValue('gold');
  await expect(edit.getByRole('checkbox', { name: 'Claude Code', exact: true })).toBeChecked();
  for (const name of [model.name, 'pr-policy', 'pr-prompt', 'pr-plugin', 'pr-tool']) {
    await expect(edit.getByRole('button', { name: `Remove ${name}`, exact: true })).toBeVisible();
  }
  await edit.getByLabel('Name', { exact: true }).fill('pr-renamed');
  expect(await save(edit)).toEqual({ name: 'pr-renamed' });
  expect(steady(await project())).toEqual({ ...steady(first), ...set, name: 'pr-renamed' });
  expect((await project())['version']).toBe(3);

  section = await sectionAt(page, 'projects', 'crud');
  expect((await wrote(page, `${PROJECTS}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
  await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
  expect((await project())['deleted_at']).not.toBeNull();
  await refused(as, 'GET', `${PROJECTS}/${id}`, 404, 'not_found');
});

proves(PROJECT, 'the_models_of_a_project_narrow_what_its_keys_call', async (page) => {
  await signIn(page, people().admin);
  const as = page.request;
  const [kept, dropped] = [await makeModel(as, 'pr-kept'), await makeModel(as, 'pr-dropped')];
  const team = await ownTeam(as, 'pr-narrowed');
  const { id } = await done(as, 'POST', PROJECTS, { body: { team_id: team, name: 'pr-narrowed' } });
  const [inside, beside] = [await teamKey(as, team, 'pr-inside', { project_id: id }), await teamKey(as, team, 'pr-beside')];
  await chatIs(inside.secret, dropped.name, 200);

  const edit = await editOf(await sectionAt(page, 'projects', 'crud'), id);
  await addNames(edit, 'Allowed models', kept.name);
  expect(await save(edit)).toEqual({ allowed_models: [kept.name] });
  await chatIs(inside.secret, dropped.name, 404, 'model_not_found');
  await chatIs(inside.secret, kept.name, 200);
  await chatIs(beside.secret, dropped.name, 200);

  await edit.getByRole('button', { name: `Remove ${kept.name}`, exact: true }).click();
  expect(await save(edit)).toEqual({ allowed_models: [] });
  expect((await row('projects', { id: uuid(id) }))['allowed_models']).toEqual([]);
  await chatIs(inside.secret, dropped.name, 200);
});

proves(PROJECT, 'the_rate_of_a_project_holds_until_it_is_taken_off', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'pr-rated');
  await signIn(page, people().org_admin);
  const as = page.request;
  const team = await ownTeam(as, 'pr-rated');
  const { id } = await done(as, 'POST', PROJECTS, { body: { team_id: team, name: 'pr-rated' } });
  const [inside, beside] = [await teamKey(as, team, 'pr-rated-in', { project_id: id }), await teamKey(as, team, 'pr-rated-out')];
  // A minute may end between two of them, not between three.
  const three = async (secret: string) => {
    const replies: Reply[] = [];
    for (let n = 0; n < 3; n += 1) replies.push(await chat(secret, model.name));
    return replies;
  };
  await settled();
  expect((await three(inside.secret)).map(({ status }) => status)).toEqual([200, 200, 200]);
  const before = await row('projects', { id: uuid(id) });

  const form = await limitsForm(await sectionAt(page, 'projects', 'crud'), id);
  await expect(form.getByText(text('kit.limitPolicyReplaced'), { exact: true })).toBeVisible();
  await form.getByLabel('Requests a minute', { exact: true }).fill('1');
  await replaceLimits(form, id);
  const held = await row('projects', { id: uuid(id) });
  expect((held['limit_policy'] as { rate: { rpm: number } }).rate.rpm).toBe(1);
  expect(steady({ ...held, limit_policy: null })).toEqual(steady(before));
  await settled();
  const over = (await three(inside.secret)).filter(({ status }) => status !== 200);
  expect(over.length).toBeGreaterThan(0);
  for (const { status, body } of over) expect([status, body.error.code]).toEqual([429, 'rate_limited']);
  expect((await three(beside.secret)).map(({ status }) => status)).toEqual([200, 200, 200]);

  await form.getByLabel(text('limits.removeAll'), { exact: true }).check();
  await replaceLimits(form, id);
  expect((await row('projects', { id: uuid(id) }))['limit_policy']).toBeNull();
  await settled();
  expect((await three(inside.secret)).map(({ status }) => status)).toEqual([200, 200, 200]);
});

proves(PROJECT, 'a_project_that_is_used_or_changed_by_another_stays_as_it_is', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  await signIn(page, who.org_admin);
  const as = page.request;
  const team = await ownTeam(as, 'pr-used');
  const { id } = await done(as, 'POST', PROJECTS, { body: { team_id: team, name: 'pr-used' } });
  const path = `${PROJECTS}/${id}`;
  const key = await teamKey(as, team, 'pr-used', { project_id: id });
  const section = await sectionAt(page, 'projects', 'crud');
  const edit = await editOf(section, id);
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('pr-used');
  await done(as, 'PATCH', path, { version: 1, body: { name: 'pr-by-another' } });
  await untouched('projects', { org_id: uuid(who.org_admin.org_id) }, 'project', async () => {
    await edit.getByLabel('Name', { exact: true }).fill('pr-by-me');
    await press(edit, 'save');
    await expect(edit.getByRole('alert').filter({ hasText: text('shell.conflict') })).toBeVisible();
    await expect(edit.getByRole('button', { name: text('kit.loadLatest'), exact: true })).toBeVisible();
    await refused(as, 'PATCH', path, 428, 'precondition_required', { body: { name: 'late' } });
    await refused(as, 'PATCH', path, 400, 'invalid_request', { version: 2, body: { name: '' } });
    await refused(as, 'PATCH', path, 400, 'invalid_request', { version: 2, body: { team_id: team } });
    await refused(as, 'PUT', `${path}/limit-policy`, 409, 'version_conflict', { version: 1, body: { policy: null } });
    await refused(admin, 'POST', PROJECTS, 404, 'not_found', { body: { team_id: NOBODY, name: 'nowhere' } });
    for (const team_id of [NOBODY, who.other_org.team_id]) await refused(as, 'POST', PROJECTS, 403, 'forbidden', { body: { team_id, name: 'nowhere' } });
    await refused(as, 'DELETE', path, 409, 'cascade_conflict');
  });
  const again = await sectionAt(page, 'projects', 'crud');
  expect((await wrote(page, `${PROJECTS}/${id}`, () => act(again, 'delete', id))).status).toBe(409);
  expect((await row('projects', { id: uuid(id) }))['deleted_at']).toBeNull();
  await saysWhy(again);
  // Without the key nothing holds it.
  await done(as, 'POST', `${KEYS}/${key.id}/revoke`);
  await done(as, 'DELETE', path);
});

proves(PROJECT, 'who_may_not_change_a_project_cannot', async (page) => {
  // Seven people sign in one after another.
  test.setTimeout(150_000);
  const who = people();
  const { team_id } = who.team_admin;
  const by = await sessionOf(who.org_admin);
  const { id } = await done(by, 'POST', PROJECTS, { body: { team_id, name: 'pr-watched' } });
  const path = `${PROJECTS}/${id}`;
  await untouched('projects', {}, 'project', async () => {
    for (const other of [who.platform_viewer, who.viewer, who.member, who.billing_admin]) {
      const context = await sessionOf(other);
      await refused(context, 'POST', PROJECTS, 403, 'forbidden', { body: { team_id, name: 'reached' } });
      await refused(context, 'PATCH', path, 403, 'forbidden', { version: 1, body: { name: 'taken' } });
      await refused(context, 'DELETE', path, 403, 'forbidden');
      await refused(context, 'PUT', `${path}/limit-policy`, 403, 'forbidden', { version: 1, body: { policy: null } });
    }
    const leads = await sessionOf(who.team_admin);
    await refused(leads, 'POST', PROJECTS, 403, 'forbidden', { body: { team_id: who.other_org.team_id, name: 'reached' } });
    await refused(leads, 'PUT', `${path}/limit-policy`, 403, 'forbidden', { version: 1, body: { policy: null } });
    await refused(leads, 'DELETE', path, 403, 'forbidden');
  });
  await signIn(page, who.platform_viewer);
  await onlyShows(await sectionAt(page, 'projects', 'crud'), id, 'pr-watched');

  // The administrator of a team makes and changes its projects, and does neither limit nor delete them.
  await page.context().clearCookies();
  await signIn(page, who.team_admin);
  let section = await sectionAt(page, 'projects', 'crud');
  const form = await openCreate(section);
  await form.getByLabel('Team', { exact: true }).fill(team_id);
  await form.getByLabel('Name', { exact: true }).fill('pr-of-its-team');
  const own = await madeIn(form, PROJECTS);
  section = await sectionAt(page, 'projects', 'crud');
  const edit = await editOf(section, own);
  await edit.getByLabel('Name', { exact: true }).fill('pr-renamed-by-its-team');
  await save(edit);
  expect(await row('projects', { id: uuid(own) })).toMatchObject({ name: 'pr-renamed-by-its-team', team_id: uuid(team_id), version: 2 });
  await expect(section.getByRole('form', { name: text('actions.replace_limit_policy'), exact: true })).toHaveCount(0);
  section = await sectionAt(page, 'projects', 'crud');
  await turnToRow(section, own);
  await lacking('D66', /Received: +1/, () => expect(rowButton(section, text('kit.actions'), own)).toHaveCount(0, { timeout: 3_000 }));
  expect((await wrote(page, `${PROJECTS}/${own}`, () => act(section, 'delete', own))).status).toBe(403);
  expect((await row('projects', { id: uuid(own) }))['deleted_at']).toBeNull();
  await shutTo(page, 'projects', who.viewer, who.member, who.billing_admin);
});

const PROJECT_KEYS = 'projects/project_keys';

proves(PROJECT_KEYS, 'the_keys_of_a_project_are_those_the_database_has_for_it', async (page) => {
  await signIn(page, people().org_admin);
  const as = page.request;
  const team = await ownTeam(as, 'pk-team');
  const project = async (name: string): Promise<string> => (await done(as, 'POST', PROJECTS, { body: { team_id: team, name } })).id;
  const [one, other, bare] = [await project('pk-one'), await project('pk-other'), await project('pk-bare')];
  const make = async (name: string, project_id: string): Promise<string> => (await teamKey(as, team, name, { project_id })).id;
  const [active, blocked, revoked] = [await make('pk-active', one), await make('pk-blocked', one), await make('pk-revoked', one)];
  await done(as, 'POST', `${KEYS}/${blocked}/block`);
  await done(as, 'POST', `${KEYS}/${revoked}/revoke`);
  await make('pk-elsewhere', other);
  await teamKey(as, team, 'pk-nowhere');

  // The state of each key by its id.
  const held = async (id: string): Promise<Row> =>
    Object.fromEntries((await rows('api_keys', { project_id: uuid(id) })).filter(isListedKey).map((key) => [ulid(String(key['id'])), key['state']]));
  expect(await held(one)).toEqual({ [active]: 'active', [blocked]: 'blocked', [revoked]: 'revoked' });
  const told = async (id: string): Promise<Row> =>
    Object.fromEntries((await everyItem(as, `${KEYS}?project_id=${id}`)).map((key) => [key.id, key.state]));
  expect([await told(one), await told(other), await told(bare)]).toEqual([await held(one), await held(other), {}]);

  const section = await sectionAt(page, 'projects', 'project_keys');
  const shown = section.getByRole('table').getByRole('button', { name: new RegExp(`^${text('actions.details')} `) });
  for (const id of [one, other]) {
    await choose(section, 'Project', id);
    const keys = Object.entries(await held(id));
    for (const [key, state] of keys) await expect(lineOf(section, key)).toContainText(text(`options.state.${String(state)}`));
    await expect(shown).toHaveCount(keys.length);
  }
  await choose(section, 'Project', bare);
  await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();
  await expect(shown).toHaveCount(0);
  await choose(section, 'Project', one);
  await expect((await openRow(section, blocked)).getByText('pk-blocked').first()).toBeVisible();
});

proves(PROJECT_KEYS, 'the_keys_of_a_project_one_may_not_see_are_not_listed', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const { id } = await done(admin, 'POST', PROJECTS, { body: { team_id: who.other_org.team_id, name: 'pk-theirs' } });
  await makeKey(admin, 'pk-theirs', { team_id: who.other_org.team_id, project_id: id, owner: { user_id: who.dual.user_id } });
  expect(await everyItem(admin, `${KEYS}?project_id=${id}`)).toHaveLength(1);
  const { team_id } = who.team_admin;
  const ours = await done(admin, 'POST', PROJECTS, { body: { team_id, name: 'pk-ours' } });
  const key = await teamKey(admin, team_id, 'pk-ours', { project_id: ours.id });
  for (const [reader, sees] of [[who.platform_viewer, true], [who.org_admin, true], [who.team_admin, true], [who.member, false], [who.billing_admin, false]] as const) {
    const found = await everyItem(await sessionOf(reader), `${KEYS}?project_id=${ours.id}`);
    expect(found.map((one) => one.id), reader.email).toEqual(sees ? [key.id] : []);
  }
  await signIn(page, who.org_admin);
  expect(await everyItem(page.request, `${KEYS}?project_id=${id}`)).toEqual([]);
  await refused(page.request, 'GET', `${KEYS}?project_id=no-id`, 400, 'invalid_request');
  const section = await sectionAt(page, 'projects', 'project_keys');
  // What is no whole id is a name still being typed: the page asks for no keys of it.
  const asked: (string | null)[] = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (url.pathname === KEYS) asked.push(url.searchParams.get('project_id'));
  });
  await choose(section, 'Project', 'no-id');
  await expect(section.getByText(text('kit.chooserEmpty'), { exact: true })).toBeVisible();
  await choose(section, 'Project', id);
  await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();
  expect(new Set(asked)).toEqual(new Set([id]));
});

const QUOTA = 'projects/model_quota';

proves(QUOTA, 'the_page_says_where_a_quota_is_set', async (page) => {
  await signIn(page, people().org_admin);
  const { id } = await done(page.request, 'POST', PROJECTS, { body: { team_id: people().org_admin.team_id, name: 'mq-said' } });
  const said = await sectionAt(page, 'projects', 'model_quota');
  await expect(said.getByText(text('projects.model_quota_note'), { exact: true })).toBeVisible();
  // What it says to choose is there under another name.
  const named = text('actions.set_limit_policy');
  expect(text('projects.model_quota_note')).toContain(named);
  const panel = await openRow(await sectionAt(page, 'projects', 'crud'), id);
  await expect(panel.getByRole('button', { name: text('actions.replace_limit_policy'), exact: true })).toBeVisible();
  await lacking('D91', /element\(s\) not found/, () => expect(panel.getByRole('button', { name: named, exact: true })).toBeVisible({ timeout: 3_000 }));
});

proves(QUOTA, 'a_budget_for_one_model_stops_that_model_and_no_other', async (page) => {
  const admin = await sessionOf(people().admin);
  const [limited, free] = [await makeModel(admin, 'mq-limited'), await makeModel(admin, 'mq-free')];
  await signIn(page, people().org_admin);
  const as = page.request;
  const team = await ownTeam(as, 'mq-team');
  const { id } = await done(as, 'POST', PROJECTS, { body: { team_id: team, name: 'mq-limited' } });
  const key = await teamKey(as, team, 'mq-limited', { project_id: id });
  const spends = async (model: Model) => (await chat(key.secret, model.name, { max_tokens: 100 })).status;
  await settled();
  expect([await spends(limited), await spends(free)]).toEqual([200, 200]);

  const form = await limitsForm(await sectionAt(page, 'projects', 'crud'), id);
  await form.getByRole('button', { name: text('limits.addResource'), exact: true }).click();
  const resource = form.getByRole('group', { name: text('limits.resource').replace('{{number}}', '1'), exact: true });
  await resource.getByLabel('Model group', { exact: true }).fill(limited.group);
  await resource.getByLabel('Budget', { exact: true }).fill('0.005');
  await replaceLimits(form, id);
  const { limit_policy } = await row('projects', { id: uuid(id) });
  const [[of, budget]] = (limit_policy as { resource_budgets: [[Row, Row]] }).resource_budgets;
  expect([of, Number(budget['hard_limit']), budget['period']]).toEqual([{ model_group: limited.group }, 0.005, 'month']);
  await settled();
  await expect.poll(() => spends(limited)).toBe(402);
  expect((await chat(key.secret, limited.name)).body.error.code).toBe('budget_exceeded');
  expect(await spends(free)).toBe(200);

  const account = () => row('budget_accounts', { scope_kind: 'project', scope_id: id, resource_kind: 'model_group', resource_id: uuid(limited.group) });
  await expect.poll(async () => Number((await account())['reserved'])).toBe(0);
  const { items } = await done(as, 'GET', `/admin/v1/budget-balances?scope_type=project&scope_id=${id}&resource_kind=model_group`);
  // What a budget is for is named as the database names it.
  const balance = (items as Row[]).find((item) => item['resource_id'] === uuid(limited.group));
  const kept = await account();
  for (const name of ['settled', 'reserved', 'adjustments', 'hard_limit']) expect(Number(balance?.[name]), name).toBe(Number(kept[name]));
  expect(Number(kept['settled'])).toBeGreaterThan(0);

  // The form is empty again, and what it sends takes the place of all that was set.
  await expect(resource).toHaveCount(0);
  await form.getByLabel('Requests a minute', { exact: true }).fill('1000');
  await replaceLimits(form, id);
  const { resource_budgets = [], rate } = (await row('projects', { id: uuid(id) }))['limit_policy'] as { resource_budgets?: Row[]; rate: Row };
  expect([resource_budgets, rate['rpm']]).toEqual([[], 1000]);
  await settled();
  await expect.poll(() => spends(limited)).toBe(200);
});

proves(QUOTA, 'nobody_sets_a_quota_they_may_not_set', async () => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const { id } = await done(by, 'POST', PROJECTS, { body: { team_id: who.team_admin.team_id, name: 'mq-refused' } });
  const own = await done(by, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: who.org_admin.org_id, name: 'mq-refused' } });
  const path = `${PROJECTS}/${id}/limit-policy`;
  const budget = { hard_limit: '1', period: 'month' };
  const policy = { resource_budgets: [[{ model_group: own.id }, budget]] };
  await untouched('projects', { id: uuid(id) }, 'project', async () => {
    for (const other of [who.team_admin, who.platform_viewer]) {
      await refused(await sessionOf(other), 'PUT', path, 403, 'forbidden', { version: 1, body: { policy } });
    }
    for (const wrong of [{ resource_budget: policy.resource_budgets }, { resource_budgets: [[{ model: own.id }, budget]] }]) {
      await refused(by, 'PUT', path, 400, 'invalid_request', { version: 1, body: { policy: wrong } });
    }
    await refused(by, 'PUT', path, 409, 'version_conflict', { version: 9, body: { policy } });
    await refused(by, 'PUT', path, 428, 'precondition_required', { body: { policy } });
  });
  await done(by, 'PUT', path, { version: 1, body: { policy } });
});

const TAG = 'tag-management/crud';

/** One short chat that names `tag`. */
const tagged = (secret: string, model: string, tag: string): Promise<Reply> =>
  call(secret, '/v1/chat/completions', { model, messages: [{ role: 'user', content: 'hello' }], max_tokens: 100 }, { 'x-litellm-tags': tag });

proves(TAG, 'a_tag_is_renamed_and_deleted_wherever_it_is_used', async (page) => {
  // A request that names a tag goes to the deployments that have it, and renaming one does not reach those.
  const model = await makeModel(await sessionOf(people().admin), 'tm-model', undefined, { tags: ['tm-first', 'tm-second', 'tm-other'] });
  await signIn(page, people().admin);
  const as = page.request;
  const { org_id } = people().org_admin;
  let section = await sectionAt(page, 'tag-management', 'crud');
  const form = await openCreate(section);
  await form.getByLabel('Organization', { exact: true }).fill(org_id);
  await form.getByLabel('Name', { exact: true }).fill('tm-first');
  const id = await madeIn(form, TAGS);
  const tag = () => row('tags', { id: uuid(id) });
  const first = await tag();
  expect(first).toMatchObject({ org_id: uuid(org_id), name: 'tm-first', limit_policy: null, version: 1, deleted_at: null });
  expect(await done(as, 'GET', `${TAGS}/${id}`)).toEqual({ id, name: 'tm-first', org_id, version: 1 });
  await makeTags(as, 'tm-other');
  await done(as, 'POST', TAGS, { body: { org_id: people().other_org.org_id, name: 'tm-elsewhere' } });
  const ofOrg = async () => idsOf((await rows('tags', { org_id: uuid(org_id) })).filter((one) => one['deleted_at'] === null));
  const asked = page.waitForRequest((request) => {
    const url = new URL(request.url());
    return url.pathname === TAGS && url.searchParams.get('org_id') === org_id;
  });
  const [shown, own] = [await everyRow(section, TAGS, () => filterBy(section, 'org_id', org_id)), await ofOrg()];
  await asked;
  expect(own.filter((one) => !shown.includes(one))).toEqual([]);
  expect(shown.filter((one) => !own.includes(one))).toEqual([]);

  const team = await ownTeam(as, 'tm-team', { allowed_tags: ['tm-first', 'tm-other'], default_tags: ['tm-first'] });
  const key = await teamKey(as, team, 'tm-key', { allowed_tags: ['tm-first', 'tm-other'], default_tags: ['tm-first'] });
  const lists = async () => {
    const of = [await row('teams', { id: uuid(team) }), await keyRow(key.id)];
    return of.map((one) => [[...(one['allowed_tags'] as string[])].sort(), one['default_tags']]);
  };
  const refusal = async (name: string) => {
    const { status, body } = await tagged(key.secret, model.name, name);
    return status === 200 ? 200 : [status, body.error.code];
  };
  await settled();
  expect([await refusal('tm-first'), await refusal('tm-second')]).toEqual([200, [400, 'tag_not_allowed']]);

  section = await sectionAt(page, 'tag-management', 'crud');
  const edit = await editOf(section, id);
  await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('tm-first');
  await edit.getByLabel('Name', { exact: true }).fill('tm-second');
  expect(await save(edit)).toEqual({ name: 'tm-second' });
  expect(steady(await tag())).toEqual({ ...steady(first), name: 'tm-second' });
  expect(await lists()).toEqual([[['tm-other', 'tm-second'], ['tm-second']], [['tm-other', 'tm-second'], ['tm-second']]]);
  await settled();
  expect([await refusal('tm-first'), await refusal('tm-second')]).toEqual([[400, 'tag_not_allowed'], 200]);

  section = await sectionAt(page, 'tag-management', 'crud');
  expect(await wrote(page, `${TAGS}/${id}`, () => act(section, 'delete', id))).toMatchObject({ status: 200, body: { cleaned_keys: 1, cleaned_teams: 1 } });
  await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
  expect((await tag())['deleted_at']).not.toBeNull();
  await refused(as, 'GET', `${TAGS}/${id}`, 404, 'not_found');
  expect(await lists()).toEqual([[['tm-other'], []], [['tm-other'], []]]);
  await settled();
  expect([await refusal('tm-second'), await refusal('tm-other')]).toEqual([[400, 'tag_not_allowed'], 200]);
});

proves(TAG, 'the_budget_of_a_tag_stops_what_names_it', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'tm-budgeted', undefined, { tags: ['tm-free', 'tm-paid'] });
  await signIn(page, people().org_admin);
  const as = page.request;
  await makeTags(as, 'tm-free');
  const section = await sectionAt(page, 'tag-management', 'crud');
  const form = await openCreate(section);
  // An administrator of one organization has no other to choose.
  await form.getByLabel('Name', { exact: true }).fill('tm-paid');
  await form.getByLabel('Budget', { exact: true }).fill('0.005');
  const id = await madeIn(form, TAGS);
  const held = await row('tags', { id: uuid(id) });
  const { budget } = held['limit_policy'] as { budget: Row };
  expect([held['org_id'], Number(budget['hard_limit']), budget['period']]).toEqual([uuid(people().org_admin.org_id), 0.005, 'month']);

  const team = await ownTeam(as, 'tm-budgeted', { allowed_tags: ['tm-free', 'tm-paid'] });
  const key = await teamKey(as, team, 'tm-budgeted');
  await settled();
  for (let n = 0; n < 3; n += 1) expect((await tagged(key.secret, model.name, 'tm-free')).status).toBe(200);
  expect((await tagged(key.secret, model.name, 'tm-paid')).status).toBe(200);
  await expect.poll(async () => (await tagged(key.secret, model.name, 'tm-paid')).status).toBe(402);
  expect((await tagged(key.secret, model.name, 'tm-paid')).body.error.code).toBe('budget_exceeded');
  expect((await tagged(key.secret, model.name, 'tm-free')).status).toBe(200);
  expect((await chat(key.secret, model.name)).status).toBe(200);

  const again = await sectionAt(page, 'tag-management', 'crud');
  expect((await wrote(page, `${TAGS}/${id}`, () => act(again, 'delete', id))).status).toBe(200);
  await chatIs(key.secret, model.name, 200);
});

proves(TAG, 'a_tag_that_is_none_is_not_kept', async (page) => {
  const who = people();
  const { org_id } = who.org_admin;
  await signIn(page, who.org_admin);
  const as = page.request;
  const { id } = await done(as, 'POST', TAGS, { body: { org_id, name: 'tm-held' } });
  await makeTags(as, 'tm-taken');
  const team = await ownTeam(as, 'tm-held', { allowed_tags: ['tm-held'], default_tags: ['tm-held'] });
  const path = `${TAGS}/${id}`;
  const section = await sectionAt(page, 'tag-management', 'crud');
  await untouched('tags', {}, 'tag', () =>
    unchanged('teams', { id: uuid(team) }, async () => {
      for (const name of ['', 'tm|parts']) {
        await refused(as, 'POST', TAGS, 400, 'invalid_request', { body: { org_id, name } });
        await refused(as, 'PATCH', path, 400, 'invalid_request', { version: 1, body: { name } });
      }
      await refused(as, 'POST', TAGS, 409, 'conflict', { body: { org_id, name: 'tm-taken' } });
      await refused(as, 'PATCH', path, 409, 'version_conflict', { version: 5, body: { name: 'tm-late' } });
      await refused(as, 'PATCH', path, 428, 'precondition_required', { body: { name: 'tm-late' } });
      await refused(as, 'POST', TAGS, 403, 'forbidden', { body: { org_id: who.other_org.org_id, name: 'tm-reached' } });
      const edit = await editOf(section, id);
      await expect(edit.getByLabel('Name', { exact: true })).toHaveValue('tm-held');
      await edit.getByLabel('Name', { exact: true }).fill('tm-taken');
      expect(await wrote(page, path, () => press(edit, 'save'))).toMatchObject({ status: 409, body: { error: { code: 'conflict' } } });
      await saysWhy(edit);
    }),
  );
});

proves(TAG, 'who_may_not_write_a_tag_cannot', async (page) => {
  // Five people sign in one after another.
  test.setTimeout(120_000);
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const by = await sessionOf(who.org_admin);
  const { id } = await done(by, 'POST', TAGS, { body: { org_id, name: 'tm-watched' } });
  const theirs = await done(admin, 'POST', TAGS, { body: { org_id: who.other_org.org_id, name: 'tm-theirs' } });
  await untouched('tags', {}, 'tag', async () => {
    await refused(by, 'GET', `${TAGS}/${theirs.id}`, 404, 'not_found');
    await refused(by, 'PATCH', `${TAGS}/${theirs.id}`, 403, 'forbidden', { version: 1, body: { name: 'taken' } });
    await refused(by, 'DELETE', `${TAGS}/${theirs.id}`, 403, 'forbidden');
    for (const other of [who.platform_viewer, who.team_admin, who.member, who.billing_admin]) {
      const context = await sessionOf(other);
      await refused(context, 'POST', TAGS, 403, 'forbidden', { body: { org_id, name: 'tm-reached' } });
      await refused(context, 'PATCH', `${TAGS}/${id}`, 403, 'forbidden', { version: 1, body: { name: 'taken' } });
      await refused(context, 'DELETE', `${TAGS}/${id}`, 403, 'forbidden');
      if (other === who.platform_viewer) expect((await done(context, 'GET', `${TAGS}/${id}`)).name).toBe('tm-watched');
      else await refused(context, 'GET', `${TAGS}/${id}`, 404, 'not_found');
    }
  });
  expect((await everyItem(by, TAGS)).map(({ id: one }) => one as string)).not.toContain(theirs.id);
  await signIn(page, who.platform_viewer);
  await onlyShows(await sectionAt(page, 'tag-management', 'crud'), id, 'tm-watched');
  await shutTo(page, 'tag-management', who.org_admin, who.team_admin, who.member, who.billing_admin);
});

const TAG_USAGE = 'tag-management/tag_usage';

/** What the numbers of `field` add up to. */
const total = (of: readonly Row[], field: string): number => Number(of.reduce((sum, one) => sum + Number(one[field]), 0).toFixed(10));

const today = (): string => new Date().toISOString().slice(0, 10);

proves(TAG_USAGE, 'the_use_of_each_tag_is_what_was_spent_with_it', async (page) => {
  const model = await makeModel(await sessionOf(people().admin), 'tu-model', undefined, { tags: ['tu-one', 'tu-two'] });
  await signIn(page, people().org_admin);
  const as = page.request;
  const { org_id } = people().org_admin;
  const tag = async (name: string): Promise<string> => (await done(as, 'POST', TAGS, { body: { org_id, name } })).id;
  const tags = { 'tu-one': await tag('tu-one'), 'tu-two': await tag('tu-two') };
  const team = await ownTeam(as, 'tu-team', { allowed_tags: Object.keys(tags) });
  const key = await teamKey(as, team, 'tu-key');
  await settled();
  for (const name of ['tu-one', 'tu-one', 'tu-two']) expect((await tagged(key.secret, model.name, name)).status).toBe(200);

  const day = today();
  const rolled = (id: string) => rows('spend_rollups', { scope_type: 'tag', scope_id: id, period_type: 'day' });
  await expect.poll(async () => [total(await rolled(tags['tu-one']), 'requests'), total(await rolled(tags['tu-two']), 'requests')]).toEqual([2, 1]);
  const told = async (): Promise<Row[]> => (await done(as, 'GET', `/admin/v1/analytics/tags?from=${day}&to=${today()}`)).items;
  const items = await told();
  const events = await rows('spend_events', { key_id: uuid(key.id) });
  for (const [name, id] of Object.entries(tags)) {
    const [its, kept] = [items.filter((item) => item['tag_id'] === id), await rolled(id)];
    expect(new Set(its.map((item) => item['tag_name']))).toEqual(new Set([name]));
    expect([total(its, 'requests'), total(its, 'prompt_tokens'), total(its, 'completion_tokens'), total(its, 'spend')]).toEqual(
      ['requests', 'input_tokens', 'output_tokens', 'cost'].map((field) => total(kept, field)),
    );
    expect(total(its, 'spend')).toBe(total(events.filter((event) => (event['tags'] as string[]).includes(name)), 'cost'));
  }
  expect(total(items.filter((item) => item['tag_id'] === tags['tu-one']), 'spend')).toBe(0.007);

  const section = await sectionAt(page, 'tag-management', 'tag_usage');
  const shown = async () => {
    const cells = await tableFigures(section.getByRole('table').first(), ['Tag name']);
    const of = (name: string, column: string) =>
      cells.filter((cell) => cell.row[0] === name && cell.column === column).reduce((sum, { value }) => sum + Number(value.replace(/[$,]/g, '')), 0);
    return Object.keys(tags).flatMap((name) => [of(name, 'Requests'), of(name, 'Spend')]);
  };
  await expect.poll(shown).toEqual([2, 0.007, 1, 0.0035]);
  const ranges = section.getByRole('search').getByLabel(text('kit.window'), { exact: true });
  await ranges.selectOption('month');
  await expect.poll(shown).toEqual([2, 0.007, 1, 0.0035]);

  // A tag that is gone is told of no more, though what was spent with it stays.
  await done(as, 'DELETE', `${TAGS}/${tags['tu-one']}`);
  expect((await told()).filter((item) => item['tag_id'] === tags['tu-one'])).toEqual([]);
  expect(await rolled(tags['tu-one'])).not.toEqual([]);
  await ranges.selectOption('week');
  await expect.poll(shown).toEqual([0, 0, 1, 0.0035]);
});

proves(TAG_USAGE, 'a_range_longer_than_a_year_is_not_asked_for', async (page) => {
  await signIn(page, people().org_admin);
  const section = await sectionAt(page, 'tag-management', 'tag_usage');
  await expect(section.getByRole('table').first()).toBeVisible();
  const asked: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('/admin/v1/analytics/tags')) asked.push(new URL(request.url()).search);
  });
  const bar = section.getByRole('search');
  await bar.getByLabel(text('kit.window'), { exact: true }).selectOption('dates');
  const applies = async (from: string, to: string) => {
    await bar.getByLabel('From', { exact: true }).fill(from);
    await bar.getByLabel('To', { exact: true }).fill(to);
    await press(bar, 'apply_window');
  };
  await applies('2025-01-01', '2026-01-02');
  await expect(bar.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '366'));
  expect(asked).toEqual([]);
  await applies('2025-01-01', '2026-01-01');
  await expect(bar.getByRole('alert')).toHaveCount(0);
  await expect.poll(() => asked).toEqual(['?from=2025-01-01&to=2026-01-01']);

  const path = '/admin/v1/analytics/tags';
  await refused(page.request, 'GET', `${path}?from=2025-01-01&to=2026-01-02`, 422, 'validation_failed');
  await refused(page.request, 'GET', `${path}?from=2026-01-02&to=2026-01-01`, 422, 'validation_failed');
  await refused(page.request, 'GET', `${path}?from=2026-01-01`, 400, 'invalid_request');
});

proves(TAG_USAGE, 'only_who_reads_a_whole_organization_reads_the_use_of_its_tags', async () => {
  const who = people();
  const by = await sessionOf(who.org_admin);
  const model = await makeModel(await sessionOf(who.admin), 'tu-read-model', undefined, { tags: ['tu-read'] });
  const { id: used } = await done(by, 'POST', TAGS, { body: { org_id: who.org_admin.org_id, name: 'tu-read' } });
  const key = await teamKey(by, await ownTeam(by, 'tu-read-team', { allowed_tags: ['tu-read'] }), 'tu-read-key');
  await settled();
  expect((await tagged(key.secret, model.name, 'tu-read')).status).toBe(200);
  const rolled = () => rows('spend_rollups', { scope_type: 'tag', scope_id: used, period_type: 'day' });
  await expect.poll(async () => total(await rolled(), 'requests')).toBe(1);
  const path = `/admin/v1/analytics/tags?from=${today()}&to=${today()}`;
  const live = async (org?: string) => {
    const holding = org === undefined ? {} : { org_id: uuid(org) };
    return new Set(idsOf((await rows('tags', holding)).filter((tag) => tag['deleted_at'] === null)));
  };
  // Whoever keeps the bills reads the use of every tag, though the page is not theirs to open.
  const readers = [[who.admin, undefined], [who.platform_viewer, undefined], [who.billing_admin, undefined], [who.org_admin, who.org_admin.org_id]] as const;
  for (const [reader, org] of readers) {
    const { items } = await done(await sessionOf(reader), 'GET', path);
    const mayBe = await live(org);
    expect((items as Row[]).filter((item) => !mayBe.has(String(item['tag_id']))), reader.email).toEqual([]);
    expect(total((items as Row[]).filter((item) => item['tag_id'] === used), 'requests'), reader.email).toBe(1);
  }
  // A team is less than the organization a tag is of.
  expect((await done(await sessionOf(who.team_admin), 'GET', path)).items).toEqual([]);
  await refused(await sessionOf(who.member), 'GET', path, 403, 'forbidden');
});
