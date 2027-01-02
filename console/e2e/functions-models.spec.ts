import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  chat,
  chatAnswer,
  chatIs,
  done,
  everyItem,
  idsOf,
  lacking,
  makeKey,
  makeModel,
  people,
  proves,
  redisKeys,
  refused,
  routerGroup,
  row,
  rows,
  send,
  sessionOf,
  settled,
  standIn,
  steady,
  toolServer,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Call, Reply, Row, StandIn } from './support/desk';
import { consoleUrl } from './support/gateway';
import { openMenu, signIn } from './support/login';
import {
  act,
  asked,
  blockOf,
  cardFigures,
  choose,
  directoryOf,
  everyRow,
  filterBy,
  formOf,
  idsIn,
  openCreate,
  openedRow,
  openFresh,
  openRow,
  rowButton,
  tableFigures,
  text,
  turnToRow,
} from './support/pages';

const MODELS = 'models-and-endpoints';

const GROUPS = '/admin/v1/model-groups';
const DEPLOYMENTS = '/admin/v1/deployments';
const CREDENTIALS = '/admin/v1/credentials';
const GRANTS = '/admin/v1/grants';

/** Everybody a page of models is closed to. */
const OUTSIDERS = ['billing_admin', 'team_admin', 'member', 'viewer'] as const;
type Who = (typeof OUTSIDERS)[number] | 'org_admin' | 'platform_viewer';

/** Signs `who` in on `page`, whoever was before. */
async function enter(page: Page, who: Who | 'admin'): Promise<void> {
  await page.context().clearCookies();
  await signIn(page, people()[who]);
}

/** The page `id` is refused to `whom`, and the menu does not name it. */
async function closedTo(page: Page, id: string, whom: readonly Who[]): Promise<void> {
  for (const who of whom) {
    await enter(page, who);
    await page.goto(consoleUrl(`/${id}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), who).toBeVisible();
    const menu = await openMenu(page);
    await expect(menu.getByRole('link').first()).toBeVisible();
    await expect(menu.getByRole('link', { name: text(`nav.${id}`), exact: true }), who).toHaveCount(0);
  }
}

/** The directory of the page `id` does not name the section of `fn`. */
async function noSection(page: Page, id: string, fn: string): Promise<void> {
  await page.goto(consoleUrl(`/${id}`));
  await expect(directoryOf(page).getByRole('link').first()).toBeVisible();
  await expect(directoryOf(page).getByRole('link', { name: text(`pages.${id}.${fn}`), exact: true })).toHaveCount(0);
}

type Try = readonly [method: string, path: string, call?: Call];

/** Each of `tries` is refused to each of `whom`, with `status` and `code`. */
async function denied(whom: readonly Who[], tries: readonly Try[], status = 403, code = 'forbidden'): Promise<void> {
  for (const who of whom) {
    const context = await sessionOf(people()[who]);
    for (const [method, path, more] of tries) {
      const reply = await send(context, method, path, more);
      expect([who, method, path, reply.status, reply.body?.error?.code]).toEqual([who, method, path, status, code]);
    }
    await context.dispose();
  }
}

interface Written {
  sent: Reply['body'];
  status: number;
  body: Reply['body'];
  headers: Readonly<Record<string, string>>;
}

/** What `asks` has the page write, and what the gateway said to it. */
async function written(page: Page, asks: () => Promise<unknown>): Promise<Written> {
  const [reply] = await Promise.all([
    page.waitForResponse((one) => one.request().method() !== 'GET' && new URL(one.url()).pathname.startsWith('/admin/')),
    asks(),
  ]);
  const said = reply.status() === 204 ? '' : await reply.text();
  return {
    sent: reply.request().postDataJSON(),
    status: reply.status(),
    body: said === '' ? null : JSON.parse(said),
    headers: reply.headers(),
  };
}

/** Presses the button of action `key` in `place`, which writes. */
const press = (place: Locator, key: string): Promise<Written> =>
  written(place.page(), () => place.getByRole('button', { name: text(`actions.${key}`), exact: true }).click());

/** The same, which succeeds; the document it was answered with. */
async function pressed(place: Locator, key: string): Promise<Reply['body']> {
  const { status, body } = await press(place, key);
  expect(status, JSON.stringify(body)).toBeLessThan(300);
  return body;
}

/** The action `key` of row `id`, which succeeds. */
async function acted(block: Locator, key: string, id: string, asks = true): Promise<void> {
  const { status, body } = await written(block.page(), () => act(block, key, id, asks));
  expect(status, JSON.stringify(body)).toBeLessThan(300);
}

/** Saves `form` by its button `key`; the body that was sent. */
async function saved(form: Locator, key = 'save'): Promise<Reply['body']> {
  const { sent, status, body } = await press(form, key);
  expect(status, JSON.stringify(body)).toBeLessThan(300);
  await expect(form.getByRole('status').filter({ hasText: text('kit.saved') })).toBeVisible();
  return sent;
}

/** The form `key` in the details of row `id`. */
const formIn = async (block: Locator, id: string, key = 'save'): Promise<Locator> => formOf(await openRow(block, id), key);

/** The panel of a new entry of `block`, whose button is its own: the title of the page has that of the first list. */
async function newIn(block: Locator, key = 'create'): Promise<Locator> {
  const name = text(`actions.${key}`);
  await block.getByRole('button', { name, exact: true }).first().click();
  return block.getByRole('group', { name, exact: true });
}

const field = (form: Locator, label: string): Locator => form.getByLabel(label, { exact: true });

/** Adds `values` to the entries of the field `label`, which takes any text. */
async function addFree(form: Locator, label: string, ...values: string[]): Promise<void> {
  for (const value of values) {
    await field(form, label).fill(value);
    await field(form, label).press('Enter');
    await expect(form.getByRole('button', { name: `Remove ${value}`, exact: true })).toBeVisible();
  }
}

/** Fills in that OpenAI is answered for at `url`. */
async function fillAddress(form: Locator, url: string): Promise<void> {
  await form.getByRole('combobox', { name: 'Provider', exact: true }).fill('openai');
  await form.page().getByRole('option', { name: /^OpenAI openai\b/ }).click();
  await form.getByRole('textbox', { name: 'Address', exact: true }).fill(url);
}

/** The same, for one of its models. */
async function fillUpstream(form: Locator, url: string, model = 'gpt-4o'): Promise<void> {
  await fillAddress(form, url);
  await form.getByRole('combobox', { name: text('fields.upstream_model'), exact: true }).fill(model);
  await form.page().getByRole('option', { name: model, exact: true }).click();
}

/** Row `id` of the list in `block`, whose page is turned to, shows all of `values`. */
async function rowShows(block: Locator, id: string, ...values: (string | RegExp)[]): Promise<void> {
  await turnToRow(block, id);
  const details = block.page().getByRole('button', { name: new RegExp(`^${text('actions.details')} (.* )?${id}$`) });
  for (const value of values) await expect(block.getByRole('row').filter({ has: details })).toContainText(value);
}

/** What row `id` of the list in `block` shows, by the heads of its columns. */
async function cellsOf(block: Locator, id: string): Promise<Record<string, string>> {
  const cells = await tableFigures(block.getByRole('table'), []);
  return Object.fromEntries(cells.filter(({ row: at }) => at[0] === id).map(({ column, value }) => [column, value]));
}

/** The list in `block`, which has been read, has no row `id`. */
async function noRow(block: Locator, id: string): Promise<void> {
  await expect(block.getByRole('row').first()).toBeVisible();
  await expect(rowButton(block, text('actions.details'), id)).toHaveCount(0);
}

/** `place` says of a refusal all of `words`. */
async function saysWhy(place: Locator | Page, ...words: (string | RegExp)[]): Promise<void> {
  for (const word of words) await expect(place.getByRole('alert').first()).toContainText(word);
}

/** What a reply to a refused document says of its fields. */
const fieldsOf = (body: Reply['body']): string[] =>
  (body.error.details.fields as { path: string }[]).map(({ path }) => path);

const live = (some: readonly Row[]): Row[] => some.filter((one) => one['deleted_at'] === null);

/** The id of the request that `reply` answered. */
function requestOf({ headers }: Reply): string {
  const id = headers['x-request-id'];
  if (id === undefined) throw new Error('the answer names no request');
  return id.replace(/^req_/, '');
}

/** The one row that `read` finds, once it is there. */
async function onceThere(read: () => Promise<Row[]>): Promise<Row> {
  let found: Row[] = [];
  await expect
    .poll(async () => {
      found = await read();
      return found.length;
    })
    .toBe(1);
  const [only] = found;
  if (only === undefined) throw new Error('nothing was found');
  return only;
}

/** What the request that `reply` answered was billed. */
const billed = (reply: Reply): Promise<Row> => onceThere(() => rows('spend_events', { request_id: uuid(requestOf(reply)) }));

const costOf = async (reply: Reply): Promise<number> => Number((await billed(reply))['cost']);

/** The log of the request that `reply` answered, with whichever spelling of its id. */
const logged = (reply: Reply): Promise<Row> =>
  onceThere(async () => {
    const id = requestOf(reply);
    return [...(await rows('request_logs', { request_id: id })), ...(await rows('request_logs', { request_id: `req_${id}` }))];
  });

/** How often `provider` was asked so far. */
const timesAsked = async (provider: Pick<StandIn, 'asked'>): Promise<number> => (await provider.asked()).length;

const asAdmin = (): Promise<APIRequestContext> => sessionOf(people().admin);
const asOrgAdmin = (): Promise<APIRequestContext> => sessionOf(people().org_admin);

/** A model group of the whole gateway without a deployment. */
const makeGroup = async (as: APIRequestContext, name: string, more: Row = {}): Promise<string> =>
  (await done(as, 'POST', GROUPS, { body: { owner_org_id: null, name, ...more } })).id;

/** Lets the organization of `org_admin` call `group`. */
const grant = (admin: APIRequestContext, group: string): Promise<Reply['body']> =>
  done(admin, 'POST', GRANTS, {
    body: { grantee_kind: 'org', grantee_id: people().org_admin.org_id, model_group_id: group },
  });

const FAILS = { status: 500, json: { error: { message: 'out of order', type: 'server_error' } } };

const CRUD = 'models-and-endpoints/group_and_deployment_crud_enable_disable';
const CRUD_FN = 'group_and_deployment_crud_enable_disable';

proves(CRUD, 'a_model_made_on_the_page_answers_until_it_is_disabled_or_deleted', async (page) => {
  // Eight changes, each of which has to reach the gateway before the request that shows it.
  test.setTimeout(240_000);
  const provider = await standIn(chatAnswer());
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'crud-key');
  const api_key = randomUUID();
  const credential = await done(admin, 'POST', CREDENTIALS, {
    body: { owner_org_id: null, name: 'crud-credential', kind: 'api_key', payload: { api_key } },
  });
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, CRUD_FN);
  const [groups, deployments] = [blockOf(section, 'model-groups'), blockOf(section, 'deployments')];
  await chatIs(secret, 'crud-model', 404, 'model_not_found');

  const form = await openCreate(section);
  await field(form, 'Name').fill('crud-model');
  await addFree(form, 'Aliases', 'crud-alias');
  await field(form, 'Kind').selectOption('exact');
  await field(form, 'Visibility').selectOption('public');
  const { id: group } = await pressed(form, 'create');
  const groupRow = () => row('model_groups', { id: uuid(group) });
  expect(await groupRow()).toMatchObject({
    name: 'crud-model',
    aliases: ['crud-alias'],
    kind: 'exact',
    public: true,
    owner_org: null,
    deleted_at: null,
  });
  const { id: given } = await grant(admin, group);

  const target = await newIn(deployments);
  await field(target, 'Model group').fill(group);
  await fillUpstream(target, `${provider.url}/v1`);
  await field(target, text('fields.credential_id')).fill(credential.id);
  const { id: deployment } = await pressed(target, 'create');
  const deploymentRow = () => row('deployments', { id: uuid(deployment) });
  expect(await deploymentRow()).toMatchObject({
    model_group_id: uuid(group),
    provider: 'openai',
    upstream_model: 'gpt-4o',
    endpoint: { kind: 'url', base_url: `${provider.url}/v1` },
    credential_id: uuid(credential.id),
    owner_org: null,
    admin_state: 'enabled',
    deleted_at: null,
  });
  await chatIs(secret, 'crud-model', 200);
  const [first, ...more] = await provider.asked();
  expect(more).toEqual([]);
  expect(first).toMatchObject({ method: 'POST', path: '/v1/chat/completions', json: { model: 'gpt-4o' } });
  expect(first?.headers['authorization'] === `Bearer ${api_key}`, 'the provider got the credential').toBe(true);

  // What was made stays open beside the list, over the menus of its rows.
  await openFresh(page, MODELS, CRUD_FN);
  const enabled = await deploymentRow();
  await acted(deployments, 'disable', deployment, false);
  const disabled = await deploymentRow();
  expect(steady(disabled)).toEqual({ ...steady(enabled), admin_state: 'disabled' });
  expect(Number(disabled['version'])).toBe(Number(enabled['version']) + 1);
  await settled();
  const capped = await chat(secret, 'crud-model', { max_tokens: 16 });
  expect([capped.status, capped.body.error.code]).toEqual([503, 'no_deployment_available']);
  // The same request without a limit of its output.
  const open = await chat(secret, 'crud-model');
  await lacking('D155', /\+\s+402,\s+\+\s+"cost_unbounded"/, async () =>
    expect([open.status, open.body.error.code]).toEqual([503, 'no_deployment_available']),
  );
  expect(await timesAsked(provider)).toBe(1);
  await openFresh(page, MODELS, CRUD_FN);
  await rowShows(deployments, deployment, /disabled/i, 'gpt-4o');
  await acted(deployments, 'enable', deployment, false);
  expect(steady(await deploymentRow())).toEqual(steady(enabled));
  await chatIs(secret, 'crud-model', 200);

  await chatIs(secret, 'crud-alias', 200);
  expect((await provider.asked()).at(-1)?.json).toMatchObject({ model: 'gpt-4o' });
  await openFresh(page, MODELS, CRUD_FN);
  await rowShows(groups, group, 'crud-model', 'crud-alias');
  const aliases = await formIn(groups, group, 'set_aliases');
  const aliased = await groupRow();
  await aliases.getByRole('button', { name: 'Remove crud-alias', exact: true }).click();
  expect(await saved(aliases, 'set_aliases')).toEqual({ aliases: [] });
  const bare = await groupRow();
  expect(steady(bare)).toEqual({ ...steady(aliased), aliases: [] });
  expect(Number(bare['version'])).toBe(Number(aliased['version']) + 1);
  await chatIs(secret, 'crud-alias', 404, 'model_not_found');
  await chatIs(secret, 'crud-model', 200);
  await addFree(aliases, 'Aliases', 'crud-alias', 'crud-second');
  expect(await saved(aliases, 'set_aliases')).toEqual({ aliases: ['crud-alias', 'crud-second'] });
  expect(steady(await groupRow())).toEqual({ ...steady(aliased), aliases: ['crud-alias', 'crud-second'] });
  await chatIs(secret, 'crud-second', 200);

  await openFresh(page, MODELS, CRUD_FN);
  // What somebody has been given is not deleted: the grant has to go first.
  const whole = await groupRow();
  const kept = await written(page, () => act(groups, 'delete', group));
  expect([kept.status, kept.body.error.code]).toEqual([409, 'cascade_conflict']);
  expect(await groupRow()).toEqual(whole);
  await chatIs(secret, 'crud-second', 200);
  await done(admin, 'DELETE', `${GRANTS}/${given}`);
  await openFresh(page, MODELS, CRUD_FN);
  await acted(groups, 'delete', group);
  expect((await groupRow())['deleted_at']).not.toBeNull();
  const before = await timesAsked(provider);
  await chatIs(secret, 'crud-model', 404, 'model_not_found');
  await chatIs(secret, 'crud-alias', 404, 'model_not_found');
  expect(await timesAsked(provider)).toBe(before);
  await refused(admin, 'GET', `${GROUPS}/${group}`, 404, 'not_found');
  expect((await everyItem(admin, GROUPS)).map(({ id }) => id)).not.toContain(group);
});

proves(CRUD, 'a_deployment_is_stored_as_typed_and_one_change_leaves_the_rest', async (page) => {
  test.setTimeout(120_000);
  const provider = await standIn(chatAnswer());
  const admin = await asAdmin();
  const [group, elsewhere] = [await makeGroup(admin, 'crud-fields'), await makeGroup(admin, 'crud-elsewhere')];
  const other = (group_id: string) =>
    done(admin, 'POST', DEPLOYMENTS, {
      body: { group_id, provider: 'openai', upstream_model: 'gpt-4o', endpoint: { kind: 'url', base_url: `${provider.url}/v1` } },
    });
  const second = await other(group);
  await other(elsewhere);
  await signIn(page, people().admin);
  const deployments = blockOf(await openFresh(page, MODELS, CRUD_FN), 'deployments');
  const form = await newIn(deployments);
  await field(form, 'Model group').fill(group);
  await fillUpstream(form, `${provider.url}/v1`, 'gpt-4o-mini');
  await field(form, 'Weight').fill('7');
  await field(form, 'Region').fill('eu-west-1');
  await addFree(form, 'Tags', 'crud-one', 'crud-two');
  await field(form, 'Requests per minute').fill('120');
  await field(form, 'Tokens per minute').fill('90000');
  const { id } = await pressed(form, 'create');
  const stored = () => row('deployments', { id: uuid(id) });
  expect(await stored()).toMatchObject({
    model_group_id: uuid(group),
    provider: 'openai',
    upstream_model: 'gpt-4o-mini',
    credential_id: null,
    weight: 7,
    region: 'eu-west-1',
    tags: ['crud-one', 'crud-two'],
    rpm: 120,
    tpm: 90000,
  });

  await openFresh(page, MODELS, CRUD_FN);
  const listed = await everyRow(deployments, DEPLOYMENTS, () => filterBy(deployments, 'group_id', group));
  expect([...listed].sort()).toEqual([id, second.id].sort());
  expect([...listed].sort()).toEqual(idsOf(live(await rows('deployments', { model_group_id: uuid(group) }))));

  const before = await stored();
  const edit = await formIn(deployments, id);
  await expect(field(edit, 'Region')).toHaveValue('eu-west-1');
  await expect(field(edit, 'Requests per minute')).toHaveValue('120');
  await field(edit, 'Weight').fill('9');
  expect(await saved(edit)).toEqual({ weight: 9 });
  const after = await stored();
  expect(steady(after)).toEqual({ ...steady(before), weight: 9 });
  expect(Number(after['version'])).toBe(Number(before['version']) + 1);

  // Somebody else is faster: what they wrote stays, and what was typed goes with the reading of it.
  await done(admin, 'PATCH', `${DEPLOYMENTS}/${id}`, { version: after['version'], body: { weight: 11 } });
  await field(edit, 'Weight').fill('12');
  const late = await press(edit, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(edit, text('shell.conflict'));
  expect((await stored())['weight']).toBe(11);
  await edit.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(field(edit, 'Weight')).toHaveValue('11');
  await field(edit, 'Weight').fill('12');
  expect(await saved(edit)).toEqual({ weight: 12 });
  expect(steady(await stored())).toEqual({ ...steady(before), weight: 12 });

  await openFresh(page, MODELS, CRUD_FN);
  await acted(deployments, 'delete', id);
  expect((await stored())['deleted_at']).not.toBeNull();
  await refused(admin, 'GET', `${DEPLOYMENTS}/${id}`, 404, 'not_found');
});

proves(CRUD, 'what_would_break_a_model_is_refused_and_changes_nothing', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const [main, spare] = [await makeGroup(admin, 'crud-main'), await makeGroup(admin, 'crud-spare')];
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, CRUD_FN);
  const groups = blockOf(section, 'model-groups');
  const form = await openCreate(section);
  await unchanged('model_groups', {}, async () => {
    await field(form, 'Name').fill('crud-main');
    const { status, body } = await press(form, 'create');
    expect([status, body.error.code, fieldsOf(body)]).toEqual([422, 'validation_failed', ['name']]);
    await saysWhy(form, 'name', body.error.details.fields[0].reason);
  });

  // A wildcard group is offered; the policy it needs is not asked for.
  await field(form, 'Name').fill('crud-wild-*');
  await field(form, 'Kind').selectOption('wildcard');
  const { status } = await press(form, 'create');
  await lacking('D151', /Received:\s+422/, async () => expect(status).toBeLessThan(300));

  const { version } = await done(admin, 'GET', `${GROUPS}/${main}/fallbacks`);
  await done(admin, 'PUT', `${GROUPS}/${main}/fallbacks`, {
    version,
    body: { general: [spare], context_window: [], content_policy: [], budget: [] },
  });
  await openFresh(page, MODELS, CRUD_FN);
  await unchanged('model_groups', {}, async () => {
    const reply = await written(page, () => act(groups, 'delete', spare));
    expect([reply.status, reply.body.error.code]).toEqual([409, 'cascade_conflict']);
    const alert = page.getByRole('alert').first();
    await expect(alert).toBeVisible();
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(alert).toContainText(reply.body.error.message, { timeout: 3_000 }),
    );
  });

  await openFresh(page, MODELS, CRUD_FN);
  const details = await openRow(groups, main);
  await expect(formOf(details, 'set_aliases')).toBeVisible();
  await lacking('D89', /element\(s\) not found/, () => expect(field(details, 'Name')).toBeVisible({ timeout: 3_000 }));
  await lacking('D89', /element\(s\) not found/, () => expect(field(details, 'Visibility')).toBeVisible({ timeout: 3_000 }));
});

proves(CRUD, 'only_who_may_write_models_does_and_an_organization_only_its_own', async (page) => {
  // Six people sign in one after the other.
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const model = await makeModel(admin, 'crud-guarded');
  const { org_id } = people().org_admin;
  const endpoint = { kind: 'url', base_url: 'https://api.openai.com/v1' };
  const writes: Try[] = [
    ['POST', GROUPS, { body: { owner_org_id: null, name: 'crud-refused' } }],
    ['PUT', `${GROUPS}/${model.group}/aliases`, { version: 1, body: { aliases: ['crud-refused'] } }],
    ['DELETE', `${GROUPS}/${model.group}`],
    ['POST', DEPLOYMENTS, { body: { group_id: model.group, provider: 'openai', upstream_model: 'gpt-4o', endpoint } }],
    ['PATCH', `${DEPLOYMENTS}/${model.deployment}`, { version: 1, body: { weight: 2 } }],
    ['POST', `${DEPLOYMENTS}/${model.deployment}/disable`, { version: 1 }],
    ['DELETE', `${DEPLOYMENTS}/${model.deployment}`, { version: 1 }],
  ];
  await unchanged('model_groups', {}, () =>
    unchanged('deployments', {}, () => denied([...OUTSIDERS, 'org_admin', 'platform_viewer'], writes)),
  );
  for (const who of OUTSIDERS) {
    const context = await sessionOf(people()[who]);
    expect([who, await everyItem(context, GROUPS)]).toEqual([who, []]);
    expect([who, await everyItem(context, DEPLOYMENTS)]).toEqual([who, []]);
    await refused(context, 'GET', `${GROUPS}/${model.group}`, 404, 'not_found');
    await context.dispose();
  }

  await signIn(page, people().org_admin);
  const form = await openCreate(await openFresh(page, MODELS, CRUD_FN));
  await field(form, 'Name').fill('crud-of-the-org');
  await field(form, 'Visibility').selectOption('private');
  const { id } = await pressed(form, 'create');
  expect(await row('model_groups', { id: uuid(id) })).toMatchObject({
    name: 'crud-of-the-org',
    owner_org: uuid(org_id),
    public: false,
  });

  await enter(page, 'platform_viewer');
  const section = await openFresh(page, MODELS, CRUD_FN);
  await turnToRow(blockOf(section, 'model-groups'), model.group);
  await turnToRow(blockOf(section, 'deployments'), model.deployment);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), model.group)).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), model.deployment)).toHaveCount(0);
  const details = await openRow(blockOf(section, 'deployments'), model.deployment);
  await expect(details).toContainText('gpt-4o');
  await expect(details.getByRole('form')).toHaveCount(0);
  await closedTo(page, MODELS, OUTSIDERS);
});

const SECRETS = 'models-and-endpoints/credentials_without_payload_readback';
const SECRETS_FN = 'credentials_without_payload_readback';

/** `secret` is in nothing that `page` shows or keeps. */
async function keepsQuiet(page: Page, ...secrets: string[]): Promise<void> {
  const kept = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  const shown = `${await page.content()}${kept}`;
  for (const secret of secrets) expect(shown.includes(secret), 'a secret is on the page').toBe(false);
}

proves(SECRETS, 'the_provider_gets_what_was_typed_last_and_nobody_reads_it_back', async (page) => {
  test.setTimeout(150_000);
  const [first, second] = [`sk-${randomUUID()}`, `sk-${randomUUID()}`];
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'secrets-key');
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, SECRETS_FN);
  const [credentials, usage] = [blockOf(section, 'credentials'), blockOf(section, 'credentials/{id}/usage')];
  const form = await openCreate(section);
  // Without a provider it is a key for something else that the gateway calls.
  await form.getByRole('radio', { name: text('options.kind.api_key'), exact: true }).check();
  await form.getByRole('textbox', { name: 'API key', exact: true }).fill(first);
  await field(form, 'Name').fill('secrets-made');
  const made = await pressed(form, 'create');
  const stored = () => row('credentials', { id: uuid(made.id) });
  const sealed = await stored();
  expect(sealed).toMatchObject({ name: 'secrets-made', credential_kind: 'api_key', owner_org: null, allowed_provider: null });
  const inRow = JSON.stringify([made, sealed]);
  expect(inRow.includes(first) || inRow.includes(Buffer.from(first).toString('hex')), 'the secret is stored as it is').toBe(false);

  const model = await makeModel(admin, 'secrets-model', undefined, { credential_id: made.id });
  const heard = async (due: string, what: string) => {
    await settled();
    await expect
      .poll(async () => {
        expect((await chat(secret, model.name)).status).toBe(200);
        return (await model.provider.asked()).at(-1)?.headers['authorization'] === `Bearer ${due}`;
      }, what)
      .toBe(true);
  };
  await chatIs(secret, model.name, 200);
  await heard(first, 'the first secret');

  await openFresh(page, MODELS, SECRETS_FN);
  await choose(usage, text('objects.credential'), made.id);
  await rowShows(usage, model.deployment);
  await expect(usage.getByRole('table').getByRole('button', { name: new RegExp(`^${text('actions.details')} `) })).toHaveCount(
    live(await rows('deployments', { credential_id: uuid(made.id) })).length,
  );

  const rename = await formIn(credentials, made.id, 'rename');
  await field(rename, 'Name').fill('secrets-renamed');
  expect(await saved(rename, 'rename')).toEqual({ name: 'secrets-renamed' });
  const renamed = await stored();
  expect(steady(renamed)).toEqual({ ...steady(sealed), name: 'secrets-renamed' });

  const replace = async (due: string) => {
    const before = await stored();
    await openFresh(page, MODELS, SECRETS_FN);
    const payload = await formIn(credentials, made.id, 'replace_payload');
    await payload.getByRole('textbox', { name: 'API key', exact: true }).fill(due);
    await saved(payload, 'replace_payload');
    const after = await stored();
    expect(after['ciphertext']).not.toEqual(before['ciphertext']);
    expect(after).toMatchObject({ name: 'secrets-renamed', credential_kind: 'api_key', owner_org: null, allowed_provider: null });
    expect(Number(after['version'])).toBe(Number(before['version']) + 1);
    await keepsQuiet(page, first, second);
  };
  await replace(second);
  await heard(second, 'the second secret');
  await replace(first);
  await heard(first, 'the first secret again');

  await openFresh(page, MODELS, SECRETS_FN);
  await rowShows(credentials, made.id, 'secrets-renamed');
  await openRow(credentials, made.id);
  await keepsQuiet(page, first, second);
  const read = JSON.stringify([await done(admin, 'GET', `${CREDENTIALS}/${made.id}`), await everyItem(admin, CREDENTIALS)]);
  for (const typed of [first, second]) expect(read.includes(typed), 'the gateway gives a secret back').toBe(false);
});

proves(SECRETS, 'a_credential_in_use_or_named_twice_or_empty_is_refused', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const used = await makeModel(admin, 'secrets-used');
  const free = await done(admin, 'POST', CREDENTIALS, {
    body: { owner_org_id: null, name: 'secrets-free', kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, SECRETS_FN);
  const credentials = blockOf(section, 'credentials');
  const form = await openCreate(section);
  await unchanged('credentials', {}, async () => {
    await form.getByRole('radio', { name: text('options.kind.api_key'), exact: true }).check();
    await field(form, 'Name').fill('secrets-free');
    // Without a secret nothing is sent.
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') sent.push(request.url());
    });
    await form.getByRole('button', { name: text('actions.create'), exact: true }).click();
    await form.getByRole('textbox', { name: 'API key', exact: true }).fill(randomUUID());
    expect(sent).toEqual([]);
    const { status, body } = await press(form, 'create');
    expect([status, fieldsOf(body)]).toEqual([422, ['name']]);
    await saysWhy(form, 'name', body.error.details.fields[0].reason);
    const empty = await send(admin, 'POST', CREDENTIALS, {
      body: { owner_org_id: null, name: 'secrets-empty', kind: 'api_key', payload: { api_key: '' } },
    });
    expect([empty.status, fieldsOf(empty.body)]).toEqual([422, ['payload.api_key']]);

    await openFresh(page, MODELS, SECRETS_FN);
    const kept = await written(page, () => act(credentials, 'delete', used.credential));
    expect([kept.status, kept.body.error.code]).toEqual([409, 'cascade_conflict']);
    const alert = page.getByRole('alert').first();
    await expect(alert).toBeVisible();
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(alert).toContainText(kept.body.error.message, { timeout: 3_000 }),
    );
  });

  await openFresh(page, MODELS, SECRETS_FN);
  const rename = await formIn(credentials, free.id, 'rename');
  const { version } = await done(admin, 'GET', `${CREDENTIALS}/${free.id}`);
  await done(admin, 'PATCH', `${CREDENTIALS}/${free.id}`, { version, body: { name: 'secrets-theirs' } });
  await field(rename, 'Name').fill('secrets-mine');
  const late = await press(rename, 'rename');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(rename, text('shell.conflict'));
  expect((await row('credentials', { id: uuid(free.id) }))['name']).toBe('secrets-theirs');

  await openFresh(page, MODELS, SECRETS_FN);
  await acted(credentials, 'delete', free.id);
  await refused(admin, 'GET', `${CREDENTIALS}/${free.id}`, 404, 'not_found');
  expect((await everyItem(admin, CREDENTIALS)).map(({ id }) => id)).not.toContain(free.id);
});

proves(SECRETS, 'nobody_else_writes_a_credential', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const { credential } = await makeModel(admin, 'secrets-guarded');
  const body = { owner_org_id: null, name: 'secrets-refused', kind: 'api_key', payload: { api_key: randomUUID() } };
  await unchanged('credentials', {}, () =>
    denied(
      [...OUTSIDERS, 'org_admin', 'platform_viewer'],
      [
        ['POST', CREDENTIALS, { body }],
        ['PATCH', `${CREDENTIALS}/${credential}`, { version: 1, body: { name: 'secrets-refused' } }],
        ['DELETE', `${CREDENTIALS}/${credential}`, { version: 1 }],
      ],
    ),
  );
  await signIn(page, people().platform_viewer);
  const credentials = blockOf(await openFresh(page, MODELS, SECRETS_FN), 'credentials');
  await turnToRow(credentials, credential);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(credentials, text('kit.actions'), credential)).toHaveCount(0);
  await expect((await openedRow(credentials, credential)).getByRole('form')).toHaveCount(0);
});

const HEALTH = 'models-and-endpoints/health_manual_latest_history';
const HEALTH_FN = 'health_manual_latest_history';

/** The checks of `deployment`, the newest first. */
const checksOf = async (deployment: string): Promise<Row[]> =>
  (await rows('deployment_health_checks', { deployment_id: uuid(deployment) })).sort(
    (one, other) => Date.parse(String(other['checked_at'])) - Date.parse(String(one['checked_at'])),
  );

proves(HEALTH, 'a_check_asks_the_provider_once_and_is_shown_as_it_is_kept', async (page) => {
  // A deployment is checked at most once a minute, and the page checks what was checked before.
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const well = await makeModel(admin, 'health-well');
  const ill = await makeModel(admin, 'health-ill', await standIn(FAILS));
  await settled();
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, HEALTH_FN);
  const [latest, history] = [blockOf(section, 'health/latest'), blockOf(section, 'deployments/{id}/health-checks')];
  await expect(latest.getByRole('row').first()).toBeVisible();
  await lacking('D150', /element\(s\) not found/, () =>
    expect(rowButton(latest, text('actions.details'), well.deployment)).toBeVisible({ timeout: 3_000 }),
  );
  await done(admin, 'POST', `${DEPLOYMENTS}/${well.deployment}/health-checks`);
  await done(admin, 'POST', `${DEPLOYMENTS}/${ill.deployment}/health-checks`);
  const manual = async (deployment: string) => (await checksOf(deployment)).filter((one) => one['source'] === 'manual');
  expect(await manual(well.deployment)).toMatchObject([{ status: 'healthy', error_class: null, model_group_id: uuid(well.group) }]);
  expect(await manual(ill.deployment)).toMatchObject([{ status: 'unhealthy', error_class: 'server' }]);
  expect([await timesAsked(well.provider), await timesAsked(ill.provider)]).toEqual([1, 1]);

  await openFresh(page, MODELS, HEALTH_FN);
  await rowShows(latest, well.deployment, /healthy/i);
  const early = await written(page, () => act(latest, 'check', well.deployment, false));
  const seconds = Number(early.headers['retry-after']);
  expect([early.status, early.body.error.code]).toEqual([429, 'rate_limited']);
  expect(seconds).toBeGreaterThan(0);
  expect(seconds).toBeLessThanOrEqual(60);
  await saysWhy(page, text('shell.rateLimited').replace('{{seconds}}', String(seconds)));
  expect(await manual(well.deployment)).toHaveLength(1);
  expect(await timesAsked(well.provider)).toBe(1);

  const free = Date.now() + (seconds + 3) * 1_000;
  await expect.poll(() => Date.now() >= free, { timeout: 90_000 }).toBe(true);
  await well.provider.answers(FAILS);
  await ill.provider.answers(chatAnswer());
  await openFresh(page, MODELS, HEALTH_FN);
  for (const { deployment } of [well, ill]) await acted(latest, 'check', deployment, false);
  expect([await timesAsked(well.provider), await timesAsked(ill.provider)]).toEqual([2, 2]);
  expect(await manual(well.deployment)).toMatchObject([{ status: 'unhealthy', error_class: 'server' }, { status: 'healthy' }]);
  expect(await manual(ill.deployment)).toMatchObject([{ status: 'healthy', error_class: null }, { status: 'unhealthy' }]);
  await openFresh(page, MODELS, HEALTH_FN);
  for (const { deployment } of [well, ill]) {
    const [newest] = await checksOf(deployment);
    await turnToRow(latest, deployment);
    const cells = await cellsOf(latest, deployment);
    expect(cells['Status']?.toLowerCase()).toBe(newest?.['status']);
    expect(cells['Latency ms']?.replace(/\D/g, '')).toBe(String(newest?.['latency_ms'] ?? ''));
    expect(cells['Error class']?.toLowerCase().includes(String(newest?.['error_class'] ?? ''))).toBe(true);
    const told = (await rows('audit_log', { action: 'deployment.health_check' })).filter(({ target_id }) =>
      [deployment, uuid(deployment)].includes(String(target_id)),
    );
    expect(told).toHaveLength((await manual(deployment)).length);
  }

  await choose(history, text('objects.deployment'), well.deployment);
  const due = async (fits: (check: Row) => boolean) =>
    (await checksOf(well.deployment)).filter(fits).map((check) => String(check['check_id']));
  await expect.poll(async () => (await idsIn(history)).join()).toBe((await due(() => true)).join());
  for (const source of ['manual', 'probe']) {
    await filterBy(history, 'source', source);
    const ids = await due((check) => check['source'] === source);
    await expect.poll(async () => (await idsIn(history)).join(), source).toBe(ids.join());
  }
  const path = `${DEPLOYMENTS}/${well.deployment}/health-checks?source=manual&limit=1`;
  const one = await done(admin, 'GET', path);
  const two = await done(admin, 'GET', `${path}&cursor=${one.next_cursor}`);
  expect([one, two].flatMap(({ items }) => items.map(({ check_id }: { check_id: string }) => check_id))).toEqual(
    await due((check) => check['source'] === 'manual'),
  );
});

proves(HEALTH, 'who_only_reads_may_not_check_and_what_is_gone_is_not_checked', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const [model, gone] = [await makeModel(admin, 'health-guarded'), await makeModel(admin, 'health-gone')];
  await done(admin, 'POST', `${DEPLOYMENTS}/${model.deployment}/health-checks`);
  const { version } = await done(admin, 'GET', `${DEPLOYMENTS}/${gone.deployment}`);
  await done(admin, 'DELETE', `${DEPLOYMENTS}/${gone.deployment}`, { version });
  await unchanged('deployment_health_checks', { source: 'manual' }, async () => {
    await refused(admin, 'POST', `${DEPLOYMENTS}/${gone.deployment}/health-checks`, 404, 'not_found');
    await denied(
      [...OUTSIDERS, 'platform_viewer'],
      [['POST', `${DEPLOYMENTS}/${model.deployment}/health-checks`]],
    );
  });
  await denied(['billing_admin', 'team_admin', 'member'], [['GET', '/admin/v1/health/latest']]);
  expect(await timesAsked(model.provider)).toBe(1);
  await signIn(page, people().platform_viewer);
  const latest = blockOf(await openFresh(page, MODELS, HEALTH_FN), 'health/latest');
  await rowShows(latest, model.deployment, /healthy/i);
  await expect(rowButton(latest, text('kit.actions'), model.deployment)).toHaveCount(0);
});

const PROBE = 'models-and-endpoints/test_connection';
const PROBE_FN = 'test_connection';
const PROBE_DRAFT = '/admin/v1/deployments:test-connection';

/** What `place` shows of the last answer, by its names. */
async function shownIn(place: Locator): Promise<Record<string, string>> {
  await expect(place.locator('dl').first()).toBeVisible();
  return Object.fromEntries((await cardFigures(place)).map(({ column, value }) => [column, value]));
}

proves(PROBE, 'a_stored_and_a_drafted_address_are_asked_once_and_nothing_is_kept', async (page) => {
  const admin = await asAdmin();
  const model = await makeModel(admin, 'probe-stored', await standIn({ json: { data: [] } }));
  const drafted = await standIn({ status: 401, json: { error: { message: 'who is it' } } });
  const secret = `sk-${randomUUID()}`;
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PROBE_FN);
  await unchanged('credentials', {}, () =>
    unchanged('deployments', {}, async () => {
      const stored = formOf(section, 'test');
      await field(stored, text('objects.deployment')).fill(model.deployment);
      const told = await pressed(stored, 'test');
      expect(told).toMatchObject({ reachable: true, status: 200 });
      expect(told.latency_ms).toBeGreaterThanOrEqual(0);
      expect(await shownIn(stored)).toMatchObject({ Reachable: text('kit.yes'), Status: '200' });
      const [first, ...more] = await model.provider.asked();
      expect([first?.method, first?.headers['authorization'], more]).toEqual(['GET', undefined, []]);

      const draft = formOf(section, 'test_draft');
      await fillAddress(draft, `${drafted.url}/v1`);
      await field(draft, text('fields.credential_secret')).fill(secret);
      expect(await pressed(draft, 'test_draft')).toMatchObject({ reachable: true, status: 401 });
      expect(await shownIn(draft)).toMatchObject({ Reachable: text('kit.yes'), Status: '401' });
      const asked = await drafted.asked();
      expect(asked.map(({ method }) => method)).toEqual(['GET', 'GET']);
      await keepsQuiet(page, secret);
      // The secret is asked for to be tried.
      await lacking('D40', /the typed secret is tried/, async () =>
        expect(JSON.stringify(asked).includes(secret), 'the typed secret is tried').toBe(true),
      );
    }),
  );
});

proves(PROBE, 'an_address_that_may_not_or_cannot_be_asked_is_named', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const inside = await standIn({ json: {} });
  const group = await makeGroup(admin, 'probe-odd');
  const at = async (endpoint: Row): Promise<string> =>
    (await done(admin, 'POST', DEPLOYMENTS, { body: { group_id: group, provider: 'openai', upstream_model: 'gpt-4o', endpoint } })).id;
  const cluster = await at({
    kind: 'k8s_service',
    scheme: 'http',
    service_host: 'probe.default.svc.cluster.local',
    port: 8000,
    allowed_cidrs: ['10.0.0.0/8'],
  });
  // Nothing listens on the first port of this machine.
  const silent = await at({ kind: 'url', base_url: 'http://127.0.0.1:1/v1' });
  await signIn(page, people().admin);
  const stored = formOf(await openFresh(page, MODELS, PROBE_FN), 'test');
  await field(stored, text('objects.deployment')).fill(cluster);
  const none = await press(stored, 'test');
  expect([none.status, fieldsOf(none.body)]).toEqual([422, ['endpoint']]);
  await saysWhy(stored, 'endpoint', none.body.error.details.fields[0].reason);
  await field(stored, text('objects.deployment')).fill(silent);
  const dead = await press(stored, 'test');
  expect(dead.status).toBeGreaterThanOrEqual(400);
  await lacking('D56', /persistence_unavailable/, async () => expect(dead.body.error.code).not.toBe('persistence_unavailable'));

  await enter(page, 'org_admin');
  const draft = formOf(await openFresh(page, MODELS, PROBE_FN), 'test_draft');
  await fillAddress(draft, `${inside.url}/v1`);
  const internal = await press(draft, 'test_draft');
  expect([internal.status, fieldsOf(internal.body)]).toEqual([422, ['endpoint']]);
  await saysWhy(draft, 'endpoint', internal.body.error.details.fields[0].reason);
  expect(await timesAsked(inside)).toBe(0);
});

proves(PROBE, 'who_may_not_write_models_has_no_address_asked', async (page) => {
  test.setTimeout(120_000);
  const model = await makeModel(await asAdmin(), 'probe-guarded');
  const body = { provider: 'openai', endpoint: { kind: 'url', base_url: `${model.provider.url}/v1` } };
  await denied(
    ['platform_viewer', ...OUTSIDERS],
    [
      ['POST', `${DEPLOYMENTS}/${model.deployment}/test-connection`],
      ['POST', PROBE_DRAFT, { body }],
    ],
  );
  expect(await timesAsked(model.provider)).toBe(0);
  // The section is nothing but the two tests, so who may not run them is not offered it.
  await signIn(page, people().platform_viewer);
  await noSection(page, MODELS, PROBE_FN);
});

const ROUTING = 'models-and-endpoints/per_group_routing_policy_and_fallbacks';
const ROUTING_FN = 'per_group_routing_policy_and_fallbacks';
const NO_CHAINS = { general: [], context_window: [], content_policy: [], budget: [] };

/** `chains` as the database has them, which calls the one for any other error the generic one. */
const storedAs = ({ general, ...others }: Row): Row => ({ generic: general, ...others });

/** The two documents of `group`, chosen on the page: how it routes, and what stands in for it. */
async function routingOf(page: Page, group: string): Promise<{ policy: Locator; chains: Locator }> {
  const section = await openFresh(page, MODELS, ROUTING_FN);
  await choose(section, text('objects.model_group'), group);
  const [policy, chains] = [
    formOf(blockOf(section, 'model-groups/{id}/routing-policy'), 'save'),
    formOf(blockOf(section, 'model-groups/{id}/fallbacks'), 'save'),
  ];
  await expect(policy).toBeVisible();
  await expect(chains).toBeVisible();
  return { policy, chains };
}

const policyOf = async (as: APIRequestContext, group: string): Promise<Reply['body']> =>
  (await done(as, 'GET', `${GROUPS}/${group}/routing-policy`)).routing_policy;

const storedPolicy = async (group: string): Promise<Reply['body']> =>
  (await row('model_groups', { id: uuid(group) }))['routing_policy'];

/** Has the group of a deployment that fails be asked again at once: nothing is retried, and nothing rests. */
async function restless(admin: APIRequestContext, group: string): Promise<void> {
  const path = `${GROUPS}/${group}/routing-policy`;
  const { version } = await done(admin, 'GET', path);
  const { defaults } = (await done(admin, 'GET', '/admin/v1/meta/routing-fields')).routing_policy;
  await done(admin, 'PUT', path, {
    version,
    body: { ...defaults, retry: { ...defaults.retry, per_class: {} }, cooldown: { ...defaults.cooldown, cooldown_ms: 1 } },
  });
}

proves(ROUTING, 'what_stands_in_for_a_model_answers_until_it_is_taken_off', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'fallback-key');
  const main = await makeModel(admin, 'fallback-main', await standIn(FAILS));
  const spare = await makeModel(admin, 'fallback-spare');
  await restless(admin, main.group);
  await chatIs(secret, main.name, 502, 'upstream_server');
  await signIn(page, people().admin);
  const { chains } = await routingOf(page, main.group);
  const before = await storedPolicy(main.group);
  await field(chains, text('settings.fallbacks.general')).fill(spare.group);
  expect(await saved(chains)).toEqual({ ...NO_CHAINS, general: [spare.group] });
  expect(await storedPolicy(main.group)).toEqual({ ...before, fallbacks: storedAs({ ...NO_CHAINS, general: [spare.group] }) });
  const answered = await chatIs(secret, main.name, 200);
  expect(await timesAsked(spare.provider)).toBe(1);
  expect(await logged(answered)).toMatchObject({
    requested_group_id: uuid(main.group),
    served_group_id: uuid(spare.group),
    deployment_id: uuid(spare.deployment),
    fallback_used: true,
  });

  // The same where nobody is left to ask: every deployment of the model is switched off.
  await done(admin, 'POST', `${DEPLOYMENTS}/${main.deployment}/disable`);
  await settled();
  const capped = await chat(secret, main.name, { max_tokens: 16 });
  expect([capped.status, (await logged(capped))['served_group_id']]).toEqual([200, uuid(spare.group)]);
  // Most requests name no limit of their output.
  const open = await chat(secret, main.name);
  await lacking('D155', /\+\s+402,\s+\+\s+"cost_unbounded"/, async () =>
    expect([open.status, open.body.error?.code]).toEqual([200, undefined]),
  );
  await done(admin, 'POST', `${DEPLOYMENTS}/${main.deployment}/enable`);
  const stoodIn = await timesAsked(spare.provider);

  const again = await routingOf(page, main.group);
  await expect(field(again.chains, text('settings.fallbacks.general'))).toHaveValue(spare.group);
  await field(again.chains, text('settings.fallbacks.general')).fill('');
  expect(await saved(again.chains)).toEqual(NO_CHAINS);
  expect((await storedPolicy(main.group)).fallbacks).toEqual(storedAs(NO_CHAINS));
  await chatIs(secret, main.name, 502, 'upstream_server');
  expect(await timesAsked(spare.provider)).toBe(stoodIn);
});

proves(ROUTING, 'each_chain_is_for_the_error_it_names', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'chains-key');
  const provider = await standIn(FAILS);
  // Azure documents how it refuses a request for what is in it.
  const main = await makeModel(admin, 'chains-main', provider, {
    provider: 'azure',
    endpoint: { kind: 'url', base_url: provider.url },
  });
  const stands = {
    general: await makeModel(admin, 'chains-general'),
    context_window: await makeModel(admin, 'chains-long'),
    content_policy: await makeModel(admin, 'chains-refused'),
    budget: await makeModel(admin, 'chains-budget'),
  };
  await restless(admin, main.group);
  await signIn(page, people().admin);
  const { chains } = await routingOf(page, main.group);
  const due = Object.fromEntries(Object.entries(stands).map(([chain, { group }]) => [chain, [group]]));
  for (const [chain, { group }] of Object.entries(stands)) await field(chains, text(`settings.fallbacks.${chain}`)).fill(group);
  expect(await saved(chains)).toEqual(due);
  expect((await storedPolicy(main.group)).fallbacks).toEqual(storedAs(due));

  const served = async () => (await logged(await chatIs(secret, main.name, 200)))['served_group_id'];
  expect(await served()).toBe(uuid(stands.general.group));
  const invalid = (code: string, message: string) => ({
    status: 400,
    json: { error: { message, type: 'invalid_request_error', param: 'messages', code } },
  });
  await provider.answers(
    invalid('context_length_exceeded', "This model's maximum context length is 128000 tokens. However, your messages resulted in 200000 tokens."),
  );
  expect(await served()).toBe(uuid(stands.context_window.group));
  await provider.answers(
    invalid('content_filter', "The response was filtered due to the prompt triggering Azure OpenAI's content management policy."),
  );
  expect(await served()).toBe(uuid(stands.content_policy.group));
  expect(await timesAsked(stands.budget.provider)).toBe(0);
});

proves(ROUTING, 'a_request_is_tried_again_as_often_as_the_policy_says', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'retry-key');
  const model = await makeModel(admin, 'retry-model');
  await chatIs(secret, model.name, 200);
  await signIn(page, people().admin);
  const { policy } = await routingOf(page, model.group);
  const before = await policyOf(admin, model.group);
  const retries = async (times: number) => {
    await field(policy, text('settings.routing_policy.retry.per_class')).fill(JSON.stringify({ server: times }));
    await field(policy, text('settings.routing_policy.cooldown.cooldown_ms')).fill('1');
    await saved(policy);
    // Nothing but these two has changed.
    expect(await storedPolicy(model.group)).toEqual({
      ...before,
      retry: { ...before.retry, per_class: { server: times } },
      cooldown: { ...before.cooldown, cooldown_ms: 1 },
    });
    await settled();
  };
  /** One request, of whose attempts the first fails: its status, and how often the provider was asked. */
  const tried = async () => {
    const asked = await timesAsked(model.provider);
    await model.provider.answers(FAILS, chatAnswer());
    const reply = await chat(secret, model.name);
    const times = (await timesAsked(model.provider)) - asked;
    // What was not asked for would be the answer to the next request.
    if (times === 1) expect((await chat(secret, model.name)).status).toBe(200);
    return { reply, times };
  };
  await retries(0);
  const none = await tried();
  expect([none.reply.status, none.reply.body.error.code, none.times]).toEqual([502, 'upstream_server', 1]);
  await retries(1);
  const alone = await tried();
  // The policy allows a second attempt, and the only deployment is not asked for it.
  await lacking('D154', /\+\s+502,\s+\+\s+1,/, async () => expect([alone.reply.status, alone.times]).toEqual([200, 2]));
  // Where there is another deployment, here of the same provider, the same policy goes.
  await done(admin, 'POST', DEPLOYMENTS, {
    body: {
      group_id: model.group,
      provider: 'openai',
      upstream_model: 'gpt-4o',
      endpoint: { kind: 'url', base_url: `${model.provider.url}/v1` },
      credential_id: model.credential,
    },
  });
  await settled();
  const once = await tried();
  expect([once.reply.status, once.times]).toEqual([200, 2]);
  expect((await logged(once.reply))['attempts']).toBe(2);
  await routingOf(page, model.group);
  await retries(0);
  const back = await tried();
  expect([back.reply.status, back.times]).toEqual([502, 1]);
});

proves(ROUTING, 'the_strategy_chooses_the_deployment', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'strategy-key');
  const dear = await makeModel(admin, 'strategy-model');
  const cheap = await standIn(chatAnswer());
  await done(admin, 'POST', DEPLOYMENTS, {
    body: {
      group_id: dear.group,
      provider: 'openai',
      upstream_model: 'gpt-4o-mini',
      endpoint: { kind: 'url', base_url: `${cheap.url}/v1` },
      credential_id: dear.credential,
    },
  });
  await signIn(page, people().admin);
  const { policy } = await routingOf(page, dear.group);
  const strategy = field(policy, text('settings.routing_policy.strategy'));
  const before = await policyOf(admin, dear.group);
  /** How many of twenty requests went to the dear and to the cheap deployment. */
  const shares = async () => {
    await settled();
    const asked = [await timesAsked(dear.provider), await timesAsked(cheap)] as const;
    for (let n = 0; n < 20; n += 1) expect((await chat(secret, dear.name)).status).toBe(200);
    return [(await timesAsked(dear.provider)) - asked[0], (await timesAsked(cheap)) - asked[1]] as const;
  };
  await chatIs(secret, dear.name, 200);
  await expect(strategy).toHaveValue('weighted_random');
  // By their equal weights one of them is left out of twenty requests once in half a million times.
  expect(Math.min(...(await shares()))).toBeGreaterThan(0);
  await strategy.selectOption('lowest_cost');
  await saved(policy);
  expect(await storedPolicy(dear.group)).toEqual({ ...before, strategy: 'lowest_cost' });
  expect(await shares()).toEqual([0, 20]);
  await strategy.selectOption('weighted_random');
  await saved(policy);
  expect(await storedPolicy(dear.group)).toEqual(before);
  expect(Math.min(...(await shares()))).toBeGreaterThan(0);
});

proves(ROUTING, 'a_chain_that_leads_nowhere_is_refused_and_a_late_one_is_kept_as_typed', async (page) => {
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const [main, behind] = [await makeGroup(admin, 'loop-main'), await makeGroup(admin, 'loop-behind')];
  const own = await makeGroup(admin, 'loop-of-the-org', { owner_org_id: people().org_admin.org_id, visibility: 'private' });
  const many: string[] = [];
  for (let n = 0; n < 6; n += 1) many.push(await makeGroup(admin, `loop-many-${n}`));
  const path = `${GROUPS}/${main}/fallbacks`;
  const { version } = await done(admin, 'GET', `${GROUPS}/${behind}/fallbacks`);
  await done(admin, 'PUT', `${GROUPS}/${behind}/fallbacks`, { version, body: { ...NO_CHAINS, general: [main] } });
  await signIn(page, people().admin);
  const { chains } = await routingOf(page, main);
  const general = field(chains, text('settings.fallbacks.general'));
  await unchanged('model_groups', {}, async () => {
    const wrong: [what: string, chain: string[], path: string][] = [
      ['itself', [main], 'fallbacks'],
      ['a loop', [behind], 'fallbacks'],
      ['nobody', ['loop-unheard-of'], 'fallbacks'],
      ['of an organization', [own], 'fallbacks'],
      // The chain that is too long is named itself.
      ['more than five', many, 'general'],
    ];
    for (const [what, chain, at] of wrong) {
      await general.fill(chain.join('\n'));
      const { status, body } = await press(chains, 'save');
      expect([what, status, fieldsOf(body)]).toEqual([what, 422, [at]]);
      await expect(chains, what).toContainText(body.error.details.fields[0].reason);
    }
  });
  const read = await done(admin, 'GET', path);
  await done(admin, 'PUT', path, { version: read.version, body: { ...NO_CHAINS, general: [many[0]] } });
  await general.fill(many[1] ?? '');
  const late = await press(chains, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(chains, text('shell.conflict'));
  await expect(general).toHaveValue(many[1] ?? '');
  expect((await storedPolicy(main)).fallbacks).toEqual(storedAs({ ...NO_CHAINS, general: [many[0]] }));
  await chains.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(general).toHaveValue(many[0] ?? '');
});

proves(ROUTING, 'only_who_may_write_routing_changes_it', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const group = await makeGroup(admin, 'routing-guarded');
  const body = await policyOf(admin, group);
  await unchanged('model_groups', {}, () =>
    denied(
      [...OUTSIDERS, 'org_admin', 'platform_viewer'],
      [
        ['PUT', `${GROUPS}/${group}/routing-policy`, { version: 1, body }],
        ['PUT', `${GROUPS}/${group}/fallbacks`, { version: 1, body: NO_CHAINS }],
      ],
    ),
  );
  await signIn(page, people().platform_viewer);
  const { policy, chains } = await routingOf(page, group);
  await expect(field(policy, text('settings.routing_policy.strategy'))).toBeDisabled();
  await expect(field(chains, text('settings.fallbacks.general'))).toBeDisabled();
  for (const form of [policy, chains]) {
    await expect(form.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  }
});

const PROFILES = '/admin/v1/router-profiles';
const SMART = 'models-and-endpoints/smart_router_config_test_validate';
const SMART_FN = 'smart_router_config_test_validate';

/** A configuration that sends every request to the model `name`, however hard it is. */
const allTo = (name: string) => ({ tiers: { SIMPLE: name, MEDIUM: name, COMPLEX: name, REASONING: name } });

proves(SMART, 'a_router_sends_requests_where_its_page_says', async (page) => {
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const { team_id } = people().org_admin;
  const { secret } = await makeKey(await asOrgAdmin(), 'smart-key');
  const [one, other] = [await makeModel(admin, 'smart-one'), await makeModel(admin, 'smart-other')];
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, SMART_FN);
  const profiles = blockOf(section, 'router-profiles');
  const form = await openCreate(section);
  await field(form, 'Name').fill('smart-profile');
  await field(form, 'Kind').selectOption('complexity');
  await field(form, text('fields.config')).fill(JSON.stringify(allTo(one.name)));
  await addFree(form, 'Tags', 'smart-tag');
  const { id } = await pressed(form, 'create');
  const stored = () => row('router_profiles', { id: uuid(id) });
  const made = await stored();
  expect(made).toMatchObject({
    name: 'smart-profile',
    kind: 'complexity',
    config: allTo(one.name),
    default_target: null,
    tags: ['smart-tag'],
    owner_org: null,
    deleted_at: null,
  });
  // What was made has no name that a request could call it by.
  await lacking('D39', /Received:\s+0/, async () =>
    expect((await rows('model_groups', { router_profile_id: uuid(id) })).length).toBeGreaterThan(0),
  );
  const router = await routerGroup('smart-router', id);
  await grant(admin, router.id);
  const counts = async () => [await timesAsked(one.provider), await timesAsked(other.provider)];
  await billed(await chatIs(secret, 'smart-router', 200));
  expect(await counts()).toEqual([1, 0]);

  const routesTo = async (name: string) => {
    await openFresh(page, MODELS, SMART_FN);
    const edit = await formIn(profiles, id);
    await field(edit, text('fields.config')).fill(JSON.stringify(allTo(name)));
    expect(await saved(edit)).toEqual({ config: allTo(name) });
    // The settings that were not named are kept with what they are by default.
    expect(steady(await stored())).toEqual({ ...steady(made), config: { ...(made['config'] as Row), ...allTo(name) } });
    await settled();
    await billed(await chat(secret, 'smart-router'));
  };
  await routesTo(other.name);
  expect(await counts()).toEqual([1, 1]);

  // Where a request would go is told without sending it.
  const test_routing = formOf(blockOf(section, 'test_routing.router-profiles/test-routing'), 'test_routing');
  await unchanged('spend_events', { team_id: uuid(team_id) }, async () => {
    await field(test_routing, 'Model').fill('smart-router');
    await page.getByRole('option', { name: 'smart-router', exact: true }).click();
    await field(test_routing, 'Team').fill(team_id);
    await field(test_routing, text('fields.prompt')).fill('hello');
    const told = await pressed(test_routing, 'test_routing');
    expect(told).toMatchObject({ router: 'smart-router', routed_model: other.name });
    expect(await shownIn(test_routing)).toMatchObject({ 'Routed model': other.name });
    expect(await counts()).toEqual([1, 1]);
  });
  await routesTo(one.name);
  expect(await counts()).toEqual([2, 1]);

  // It is called by a model group: it cannot go.
  await openFresh(page, MODELS, SMART_FN);
  await unchanged('router_profiles', { id: uuid(id) }, async () => {
    const kept = await written(page, () => act(profiles, 'delete', id));
    expect([kept.status, kept.body.error.code]).toEqual([409, 'cascade_conflict']);
    const alert = page.getByRole('alert').first();
    await expect(alert).toBeVisible();
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(alert).toContainText(kept.body.error.message, { timeout: 3_000 }),
    );
  });
});

proves(SMART, 'a_configuration_is_judged_before_and_when_it_is_saved', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  await makeGroup(admin, 'judged-target');
  const taken = await done(admin, 'POST', PROFILES, {
    body: { name: 'judged-taken', kind: 'complexity', config: allTo('judged-target') },
  });
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, SMART_FN);
  const profiles = blockOf(section, 'router-profiles');
  const validate = formOf(blockOf(section, 'validate.router-profiles/validate'), 'validate');
  await unchanged('router_profiles', {}, async () => {
    const judged = async (config: unknown) => {
      await field(validate, 'Kind').selectOption('complexity');
      await field(validate, text('fields.config')).fill(JSON.stringify(config));
      const said = await pressed(validate, 'validate');
      return { said, shown: await shownIn(validate) };
    };
    const good = await judged(allTo('judged-target'));
    expect(good.said).toEqual({ valid: true, issues: [] });
    expect(good.shown).toMatchObject({ Valid: text('kit.yes') });
    const nobody = { tiers: { ...allTo('judged-target').tiers, COMPLEX: 'judged-nobody', REASONING: 'judged-no-one' } };
    for (const [config, due] of [
      // What a document may not hold is said alone: the rest of it cannot be read.
      [{ ...allTo('judged-target'), unheard_of: true }, ['unknown_field']],
      [nobody, ['unknown_group', 'unknown_group']],
    ] as const) {
      const bad = await judged(config);
      expect(bad.said.valid).toBe(false);
      expect((bad.said.issues as { code: string }[]).map(({ code }) => code)).toEqual(due);
      expect(bad.shown).toMatchObject({ Valid: text('kit.no') });
      for (const { code, path } of bad.said.issues) await expect(validate).toContainText(new RegExp(`${code}[\\s\\S]*${path}|${path}[\\s\\S]*${code}`));
    }

    const form = await openCreate(section);
    await field(form, 'Name').fill('judged-never');
    await field(form, 'Kind').selectOption('complexity');
    await field(form, text('fields.config')).fill(JSON.stringify(nobody));
    const wrong = await press(form, 'create');
    expect([wrong.status, wrong.body.error.code]).toEqual([422, 'validation_failed']);
    expect(wrong.body.error.details.fields).toEqual([
      { path: 'tiers.COMPLEX', reason: 'unknown_group' },
      { path: 'tiers.REASONING', reason: 'unknown_group' },
    ]);
    await saysWhy(form, 'validation_failed', ...fieldsOf(wrong.body));
    await field(form, 'Name').fill('judged-taken');
    await field(form, text('fields.config')).fill(JSON.stringify(allTo('judged-target')));
    const twice = await press(form, 'create');
    expect([twice.status, twice.body.error.code]).toEqual([409, 'conflict']);
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(form.getByRole('alert').first()).toContainText(twice.body.error.message, { timeout: 3_000 }),
    );
  });

  await openFresh(page, MODELS, SMART_FN);
  const edit = await formIn(profiles, taken.id);
  const path = `${PROFILES}/${taken.id}`;
  await done(admin, 'PATCH', path, { version: (await done(admin, 'GET', path)).version, body: { name: 'judged-theirs' } });
  await field(edit, 'Name').fill('judged-mine');
  const late = await press(edit, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(edit, text('shell.conflict'));
  expect((await row('router_profiles', { id: uuid(taken.id) }))['name']).toBe('judged-theirs');
  await edit.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(field(edit, 'Name')).toHaveValue('judged-theirs');

  await done(admin, 'DELETE', `/admin/v1/model-groups/${taken.model_group_id}`);
  await openFresh(page, MODELS, SMART_FN);
  await acted(profiles, 'delete', taken.id);
  expect((await row('router_profiles', { id: uuid(taken.id) }))['deleted_at']).not.toBeNull();
  await refused(admin, 'GET', path, 404, 'not_found');
});

proves(SMART, 'who_reads_who_writes_and_who_tests_a_router', async (page) => {
  test.setTimeout(180_000);
  const who = people();
  const admin = await asAdmin();
  const model = await makeModel(admin, 'judge-model');
  const profile = await done(admin, 'POST', PROFILES, {
    body: { name: 'judge-profile', kind: 'complexity', config: allTo(model.name) },
  });
  const router = await routerGroup('judge-router', profile.id);
  await grant(admin, router.id);
  await settled();
  const config = allTo(model.name);
  await unchanged('router_profiles', {}, async () => {
    await denied(['billing_admin', 'team_admin', 'member'], [['GET', PROFILES]]);
    await denied(
      ['platform_viewer', 'org_admin', ...OUTSIDERS],
      [
        ['POST', PROFILES, { body: { name: 'judge-never', kind: 'complexity', config } }],
        ['PATCH', `${PROFILES}/${profile.id}`, { version: 1, body: { name: 'judge-never' } }],
        ['DELETE', `${PROFILES}/${profile.id}`, { version: 1 }],
      ],
    );
    await denied(['platform_viewer', ...OUTSIDERS], [['POST', `${PROFILES}/validate`, { body: { kind: 'complexity', config } }]]);
  });
  const asks = (team_id: string) => ({ body: { model: 'judge-router', team_id, prompt: 'hello' } });
  for (const [name, team_id] of [
    ['admin', who.org_admin.team_id],
    ['org_admin', who.org_admin.team_id],
    ['team_admin', who.team_admin.team_id],
  ] as const) {
    const told = await done(await sessionOf(who[name]), 'POST', `${PROFILES}/test-routing`, asks(team_id));
    expect([name, told.routed_model]).toEqual([name, model.name]);
  }
  await denied(['member'], [['POST', `${PROFILES}/test-routing`, asks(who.member.team_id)]]);
  expect(await timesAsked(model.provider)).toBe(0);

  await signIn(page, who.platform_viewer);
  const section = await openFresh(page, MODELS, SMART_FN);
  const profiles = blockOf(section, 'router-profiles');
  await rowShows(profiles, profile.id, 'judge-profile');
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(profiles, text('kit.actions'), profile.id)).toHaveCount(0);
  await expect(section.getByRole('button', { name: text('actions.validate'), exact: true })).toHaveCount(0);
});

const PASSTHROUGH = '/admin/v1/passthrough-endpoints';
const KEYS = '/admin/v1/keys';
const PASS = 'models-and-endpoints/passthrough_endpoints';
const PASS_FN = 'passthrough_endpoints';

/** What the requests with `secret` to `path` are answered with, once what was changed is in effect: the routes
 * are read again at the latest every half a minute. */
async function passes(secret: string, path: string, status: number): Promise<Reply> {
  await settled();
  let last: Reply | undefined;
  await expect
    .poll(
      async () => {
        last = await call(secret, path, undefined, { 'x-topic': 'rain', 'x-other': 'no' });
        return last.status;
      },
      { timeout: 45_000 },
    )
    .toBe(status);
  if (last === undefined) throw new Error('no request was sent');
  return last;
}

/** A pass-through endpoint of the whole gateway at `path`. */
const makePass = async (admin: APIRequestContext, path: string, target: string, more: Row = {}): Promise<string> =>
  (await done(admin, 'POST', PASSTHROUGH, { body: { path, target, cost_per_request: '0', ...more } })).id;

proves(PASS, 'a_route_passes_requests_on_with_its_credential_and_its_price', async (page) => {
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'pass-key');
  const api_key = randomUUID();
  const credential = await done(admin, 'POST', CREDENTIALS, {
    body: { owner_org_id: null, name: 'pass-credential', kind: 'api_key', payload: { api_key } },
  });
  const service = await standIn({ json: { weather: 'rain' } });
  await passes(secret, '/pt/weather', 404);
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PASS_FN);
  const endpoints = blockOf(section, 'passthrough-endpoints');
  const form = await openCreate(section);
  await field(form, 'Path').fill('/pt/weather');
  await field(form, 'Target').fill(`${service.url}/today`);
  await field(form, text('fields.credential_id')).fill(credential.id);
  await field(form, 'Auth').selectOption('required');
  await field(form, 'Cost per request').fill('0.02');
  await field(form, 'Max cost per request').fill('0.05');
  for (const method of ['GET', 'POST']) await field(form, method).check();
  await addFree(form, 'Allowed headers', 'x-topic');
  const { id } = await pressed(form, 'create');
  const stored = () => row('passthrough_endpoints', { id: uuid(id) });
  const made = await stored();
  expect(made).toMatchObject({
    path: '/pt/weather',
    target: `${service.url}/today`,
    inject_credential_id: uuid(credential.id),
    auth: 'required',
    methods: ['GET', 'POST'],
    allowed_headers: ['x-topic'],
    org_id: null,
    deleted_at: null,
  });
  expect([Number(made['cost_per_request']), Number(made['max_cost_per_request'])]).toEqual([0.02, 0.05]);

  const passed = await passes(secret, '/pt/weather', 200);
  expect(passed.body).toEqual({ weather: 'rain' });
  const [asked, ...more] = await service.asked();
  expect(more).toEqual([]);
  expect([asked?.method, asked?.path, asked?.headers['x-topic'], asked?.headers['x-other']]).toEqual(['GET', '/today', 'rain', undefined]);
  expect(asked?.headers['authorization'] === `Bearer ${api_key}`, 'the service got the credential').toBe(true);
  expect(JSON.stringify(asked).includes(secret), 'the service got the key of the client').toBe(false);
  const paid = await billed(passed);
  expect([paid['resource_kind'], Number(paid['cost'])]).toEqual(['passthrough', 0.02]);

  await openFresh(page, MODELS, PASS_FN);
  await rowShows(endpoints, id, '/pt/weather', `${service.url}/today`);
  const edit = await formIn(endpoints, id);
  await field(edit, 'Cost per request').fill('0.03');
  expect(await saved(edit)).toEqual({ cost_per_request: '0.03' });
  const { cost_per_request: price, ...rest } = steady(await stored());
  const { cost_per_request: _price, ...before } = steady(made);
  expect([Number(price), rest]).toEqual([0.03, before]);
  await settled();
  await expect.poll(async () => costOf(await passes(secret, '/pt/weather', 200)), { timeout: 45_000 }).toBe(0.03);

  const version = (await stored())['version'];
  await done(admin, 'PATCH', `${PASSTHROUGH}/${id}`, { version, body: { max_cost_per_request: '0.06' } });
  await field(edit, 'Cost per request').fill('0.04');
  const late = await press(edit, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(edit, text('shell.conflict'));
  expect(Number((await stored())['cost_per_request'])).toBe(0.03);

  await openFresh(page, MODELS, PASS_FN);
  await acted(endpoints, 'delete', id);
  expect((await stored())['deleted_at']).not.toBeNull();
  await passes(secret, '/pt/weather', 404);
  await refused(admin, 'GET', `${PASSTHROUGH}/${id}`, 404, 'not_found');
});

proves(PASS, 'a_key_uses_the_routes_it_is_left', async (page) => {
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const key = await makeKey(await asOrgAdmin(), 'routes-key');
  const service = await standIn({ json: {} });
  await makePass(admin, '/pt/routes-one', `${service.url}/one`);
  await makePass(admin, '/pt/routes-two', `${service.url}/two`);
  await passes(key.secret, '/pt/routes-one', 200);
  await passes(key.secret, '/pt/routes-two', 200);
  const stored = async () => {
    const { allowed_passthrough_routes: allowed, denied_passthrough_routes: barred, last_used_at: _used, ...rest } = steady(
      await row('api_keys', { id: uuid(key.id) }),
    );
    return { allowed, barred, rest };
  };
  const clear = async (list: string) => {
    const path = `${KEYS}/${key.id}`;
    await done(admin, 'PATCH', path, { version: (await done(admin, 'GET', path)).version, body: { [list]: [] } });
  };
  const before = await stored();
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PASS_FN);
  await choose(section, text('objects.key'), key.id);
  const deny = formOf(blockOf(section, 'deny_routes.keys/{id}'), 'deny_routes');
  const allow = formOf(blockOf(section, 'allow_routes.keys/{id}'), 'allow_routes');
  await addFree(deny, text('fields.denied_passthrough_routes'), '/pt/routes-one');
  await pressed(deny, 'deny_routes');
  expect(await stored()).toEqual({ ...before, barred: ['/pt/routes-one'] });
  await passes(key.secret, '/pt/routes-one', 403);
  await passes(key.secret, '/pt/routes-two', 200);

  // The page takes a list, but not that there is none.
  const sent: string[] = [];
  page.on('request', (request) => {
    if (request.method() === 'PATCH') sent.push(request.url());
  });
  await deny.getByRole('button', { name: text('actions.deny_routes'), exact: true }).click();
  await lacking('D152', /Received:\s+0/, () => expect.poll(() => sent.length, { timeout: 3_000 }).toBe(1));
  await clear('denied_passthrough_routes');
  await passes(key.secret, '/pt/routes-one', 200);

  await openFresh(page, MODELS, PASS_FN);
  await choose(section, text('objects.key'), key.id);
  await addFree(allow, text('fields.allowed_passthrough_routes'), '/pt/routes-two');
  await pressed(allow, 'allow_routes');
  // A list without an entry is no limit, as is none.
  expect(await stored()).toEqual({ ...before, allowed: ['/pt/routes-two'], barred: [] });
  await passes(key.secret, '/pt/routes-one', 403);
  await passes(key.secret, '/pt/routes-two', 200);
  await clear('allowed_passthrough_routes');
  await passes(key.secret, '/pt/routes-one', 200);
  expect(await stored()).toEqual({ ...before, allowed: [], barred: [] });
});

proves(PASS, 'a_route_that_may_not_be_is_refused', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const service = await standIn({ json: {} });
  const id = await makePass(admin, '/pt/guarded', `${service.url}/guarded`);
  const outside = 'https://api.openai.com/v1/models';
  const tries: [who: APIRequestContext, body: Row, path: string][] = [
    [admin, { path: '/pt/free', target: service.url }, 'cost_per_request'],
    [by, { org_id, path: '/pt/open', target: outside, auth: 'none', cost_per_request: '0' }, 'auth'],
    [by, { org_id, path: '/pt/inside', target: `${service.url}/inside`, cost_per_request: '0' }, 'target'],
  ];
  await unchanged('passthrough_endpoints', {}, async () => {
    await signIn(page, people().admin);
    const form = await openCreate(await openFresh(page, MODELS, PASS_FN));
    await field(form, 'Path').fill('/v1/chat/completions');
    await field(form, 'Target').fill(service.url);
    await field(form, 'Cost per request').fill('0');
    const taken = await press(form, 'create');
    expect([taken.status, fieldsOf(taken.body)]).toEqual([422, ['path']]);
    await saysWhy(form, 'path', taken.body.error.details.fields[0].reason);
    for (const [context, body, at] of tries) {
      const reply = await send(context, 'POST', PASSTHROUGH, { body });
      expect([body['path'], reply.status, fieldsOf(reply.body)]).toEqual([body['path'], 422, [at]]);
    }
    await denied(
      ['platform_viewer', 'org_admin', ...OUTSIDERS],
      [
        ['POST', PASSTHROUGH, { body: { path: '/pt/never', target: outside, cost_per_request: '0' } }],
        ['PATCH', `${PASSTHROUGH}/${id}`, { version: 1, body: { cost_per_request: '1' } }],
        ['DELETE', `${PASSTHROUGH}/${id}`, { version: 1 }],
      ],
    );
  });
  await enter(page, 'platform_viewer');
  // To who only reads, the section is the list alone.
  const endpoints = await openFresh(page, MODELS, PASS_FN);
  await rowShows(endpoints, id, '/pt/guarded');
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(endpoints, text('kit.actions'), id)).toHaveCount(0);
});

const TEAMS = '/admin/v1/teams';
const NICKNAMES = 'models-and-endpoints/team_model_aliases';
const NICKNAMES_FN = 'team_model_aliases';

/** Gives `team` its `model_aliases` and no others. */
async function nickname(as: APIRequestContext, team: string, model_aliases: Row): Promise<void> {
  const path = `${TEAMS}/${team}`;
  await done(as, 'PATCH', path, { version: (await done(as, 'GET', path)).version, body: { model_aliases } });
}

proves(NICKNAMES, 'a_team_calls_a_model_by_the_name_it_gave_it', async (page) => {
  test.setTimeout(180_000);
  const { team_id, user_id } = people().org_admin;
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const model = await makeModel(admin, 'nick-model');
  const [own, others] = [
    await makeKey(by, 'nick-key'),
    await makeKey(by, 'nick-other', { team_id: people().second_team, owner: { user_id } }),
  ];
  const stored = () => row('teams', { id: uuid(team_id) });
  const before = await stored();
  await signIn(page, people().admin);
  const name = async (model_aliases: Row) => {
    const form = formOf(await openFresh(page, MODELS, NICKNAMES_FN), 'save');
    await field(form, text('objects.team')).fill(team_id);
    await field(form, text('fields.model_aliases')).fill(JSON.stringify(model_aliases));
    const { sent, status, body } = await press(form, 'save');
    expect(status, JSON.stringify(body)).toBe(200);
    expect(sent).toEqual({ model_aliases });
    expect(steady(await stored())).toEqual({ ...steady(before), model_aliases });
  };
  await chatIs(own.secret, 'nick-fast', 404, 'model_not_found');
  await name({ 'nick-fast': model.name });
  await chatIs(own.secret, 'nick-fast', 200);
  expect((await model.provider.asked()).at(-1)?.json).toMatchObject({ model: 'gpt-4o' });
  await chatIs(others.secret, 'nick-fast', 404, 'model_not_found');
  await chatIs(others.secret, model.name, 200);
  await name({});
  await chatIs(own.secret, 'nick-fast', 404, 'model_not_found');
  await chatIs(own.secret, model.name, 200);
  await nickname(admin, team_id, before['model_aliases'] as Row);
});

proves(NICKNAMES, 'a_name_for_nothing_or_no_document_or_an_old_version_is_refused', async (page) => {
  test.setTimeout(120_000);
  const { team_id } = people().org_admin;
  const admin = await asAdmin();
  const model = await makeModel(admin, 'nick-late');
  const { secret } = await makeKey(await asOrgAdmin(), 'nick-late-key');
  // A model of the gateway that the organization was not given.
  await makeGroup(admin, 'nick-kept-away');
  await signIn(page, people().admin);
  const form = formOf(await openFresh(page, MODELS, NICKNAMES_FN), 'save');
  const aliases = field(form, text('fields.model_aliases'));
  const stored = async () => (await row('teams', { id: uuid(team_id) }))['model_aliases'];
  const before = (await stored()) as Row;
  const named = async (target: string) => {
    await field(form, text('objects.team')).fill(team_id);
    await aliases.fill(JSON.stringify({ 'nick-nothing': target }));
    return press(form, 'save');
  };
  await unchanged('teams', { id: uuid(team_id) }, async () => {
    const { status, body } = await named('nick-unheard-of');
    expect([status, body.error.code]).toEqual([400, 'invalid_request']);
    expect(body.error.message).toContain('model_aliases.nick-nothing');
    await saysWhy(form, body.error.message);
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PATCH') sent.push(request.url());
    });
    await aliases.fill('{"nick-nothing": ');
    await form.getByRole('button', { name: text('actions.save'), exact: true }).click();
    await expect(form).toContainText(/Line 1, column \d+/);
    expect(sent).toEqual([]);
  });

  // What the organization was not given it cannot use either, and the name for it leads nowhere.
  const away = await named('nick-kept-away');
  await lacking('D156', /Received:\s+200/, async () => expect(away.status).toBe(400));
  await chatIs(secret, 'nick-nothing', 404, 'model_not_found');
  await nickname(admin, team_id, before);

  await openFresh(page, MODELS, NICKNAMES_FN);
  await field(form, text('objects.team')).fill(team_id);
  await aliases.fill(JSON.stringify({ 'nick-mine': model.name }));
  await nickname(admin, team_id, { 'nick-theirs': model.name });
  const late = await press(form, 'save');
  await lacking('D153', /Received:\s+200/, async () => expect(late.status).toBe(409));
  await nickname(admin, team_id, before);
  expect(await stored()).toEqual(before);
});

proves(NICKNAMES, 'nobody_else_names_the_models_of_a_team', async () => {
  const who = people();
  const body = { model_aliases: {} };
  await unchanged('teams', {}, async () => {
    for (const [name, team] of [
      ['platform_viewer', who.org_admin.team_id],
      ['billing_admin', who.org_admin.team_id],
      ['team_admin', who.team_admin.team_id],
      ['member', who.member.team_id],
      ['viewer', who.viewer.team_id],
    ] as const) {
      await denied([name], [['PATCH', `${TEAMS}/${team}`, { version: 1, body }]]);
    }
  });
});

const ACCESS_GROUPS = '/admin/v1/access-groups';
const MEMBERS = 'models-and-endpoints/access_group_assignment';
const MEMBERS_FN = 'access_group_assignment';

/** A model of the gateway that nobody was given. */
async function heldBack(admin: APIRequestContext, name: string): Promise<{ group: string; provider: StandIn }> {
  const provider = await standIn(chatAnswer());
  const group = await makeGroup(admin, name);
  await done(admin, 'POST', DEPLOYMENTS, {
    body: { group_id: group, provider: 'openai', upstream_model: 'gpt-4o', endpoint: { kind: 'url', base_url: `${provider.url}/v1` } },
  });
  return { group, provider };
}

/** The entries of the field `label` that were chosen. */
const chosenIn = (form: Locator, label: string): Locator =>
  form.getByRole('list', { name: text('kit.entriesOf').replace('{{name}}', label), exact: true }).getByRole('button', { name: /^Remove / });

/** Adds the object `id` to the entries of the field `label`: a whole id is taken at once. */
async function addId(form: Locator, label: string, id: string): Promise<void> {
  const before = await chosenIn(form, label).count();
  await form.getByRole('combobox', { name: label, exact: true }).fill(id);
  await expect(chosenIn(form, label)).toHaveCount(before + 1);
}

proves(MEMBERS, 'what_is_put_into_a_group_is_there_for_whom_the_group_is_granted_to', async (page) => {
  test.setTimeout(240_000);
  const { org_id } = people().org_admin;
  const admin = await asAdmin();
  const model = await heldBack(admin, 'members-model');
  const tools = await toolServer();
  const server = await done(admin, 'POST', '/admin/v1/mcp-servers', {
    body: { owner_org: null, name: 'members_tools', transport: 'http', url: tools.url, auth: { kind: 'none' }, default_cost_per_query: '0', visibility: 'granted' },
  });
  const { id } = await done(admin, 'POST', ACCESS_GROUPS, { body: { name: 'members-group' } });
  await done(admin, 'POST', '/admin/v1/mcp-grants', { body: { access_group_id: id, org_id } });
  const { secret } = await makeKey(await asOrgAdmin(), 'members-key', { scopes: ['inference', 'mcp'] });
  const tool = async () => (await call(secret, '/mcp-rest/tools/call', { name: 'members_tools-echo', arguments: { text: 'heard' } })).status;
  const members = async () => {
    const held = await rows('access_group_members', { access_group_id: uuid(id) });
    const kept = (name: string) => held.flatMap((one) => (one[name] === null ? [] : [one[name]]));
    return { models: kept('model_group_id'), servers: kept('mcp_server_id') };
  };
  await chatIs(secret, 'members-model', 404, 'model_not_found');
  expect(await tool()).toBe(404);

  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, MEMBERS_FN);
  const form = await formIn(section, id, 'set_members');
  await addId(form, text('fields.model_group_ids'), model.group);
  await addId(form, text('fields.mcp_server_ids'), server.id);
  expect(await saved(form, 'set_members')).toEqual({ model_group_ids: [model.group], mcp_server_ids: [server.id] });
  expect(await members()).toEqual({ models: [uuid(model.group)], servers: [uuid(server.id)] });
  await settled();
  await expect.poll(tool).toBe(200);
  await lacking('D32', /Received:\s+404/, async () => expect((await chat(secret, 'members-model')).status).toBe(200));

  // Only the models are changed: the servers stay as the page read them.
  await openFresh(page, MODELS, MEMBERS_FN);
  const again = await formIn(section, id, 'set_members');
  await expect(chosenIn(again, text('fields.mcp_server_ids'))).toHaveCount(1);
  await chosenIn(again, text('fields.model_group_ids')).click();
  await saved(again, 'set_members');
  expect(await members()).toEqual({ models: [], servers: [uuid(server.id)] });
  await settled();
  expect(await tool()).toBe(200);
  await chosenIn(again, text('fields.mcp_server_ids')).click();
  await saved(again, 'set_members');
  expect(await members()).toEqual({ models: [], servers: [] });
  await settled();
  await expect.poll(tool).toBe(404);
  await chatIs(secret, 'members-model', 404, 'model_not_found');
  expect(await timesAsked(model.provider)).toBe(0);
});

proves(MEMBERS, 'a_group_takes_nothing_of_another_organization_and_no_late_write', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await asAdmin();
  const { id } = await done(admin, 'POST', ACCESS_GROUPS, { body: { owner_org_id: org_id, name: 'members-own' } });
  const mine = await makeGroup(admin, 'members-mine', { owner_org_id: org_id, visibility: 'private' });
  const theirs = await makeGroup(admin, 'members-theirs', { owner_org_id: who.other_org.org_id, visibility: 'private' });
  const path = `${ACCESS_GROUPS}/${id}/members`;
  const holding = { access_group_id: uuid(id) };
  await signIn(page, who.admin);
  const section = await openFresh(page, MODELS, MEMBERS_FN);
  const form = await formIn(section, id, 'set_members');
  await unchanged('access_group_members', holding, async () => {
    await addId(form, text('fields.model_group_ids'), theirs);
    const { status, body } = await press(form, 'set_members');
    expect([status, body.error.code]).toEqual([400, 'invalid_request']);
    await saysWhy(form, body.error.message);
    await denied(
      ['platform_viewer', ...OUTSIDERS],
      [['PUT', path, { version: 1, body: { model_group_ids: [mine], mcp_server_ids: [] } }]],
    );
  });

  await openFresh(page, MODELS, MEMBERS_FN);
  await formIn(section, id, 'set_members');
  const { version } = await done(admin, 'GET', `${ACCESS_GROUPS}/${id}`);
  await done(admin, 'PUT', path, { version, body: { model_group_ids: [mine], mcp_server_ids: [] } });
  await unchanged('access_group_members', holding, async () => {
    const late = await press(form, 'set_members');
    expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
    await saysWhy(form, text('shell.conflict'));
  });
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(chosenIn(form, text('fields.model_group_ids'))).toHaveCount(1);

  await done(admin, 'DELETE', `${ACCESS_GROUPS}/${id}`, { version: (await done(admin, 'GET', `${ACCESS_GROUPS}/${id}`)).version });
  await refused(admin, 'PUT', path, 404, 'not_found', { version: 1, body: { model_group_ids: [mine], mcp_server_ids: [] } });
  await openFresh(page, MODELS, MEMBERS_FN);
  await noRow(section, id);
});

const PODS = 'models-and-endpoints/k8s_pods_poll_every_10s';
const PODS_FN = 'k8s_pods_poll_every_10s';

proves(PODS, 'the_pods_are_asked_for_every_ten_seconds_until_the_page_is_left', async (page) => {
  // Three turns of ten seconds, and one more in which nothing may be asked.
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const plain = await makeModel(admin, 'pods-plain');
  const group = await makeGroup(admin, 'pods-cluster');
  const endpoint = {
    kind: 'k8s_service',
    scheme: 'http',
    // No name of a host has so long a part, so that looking it up fails wherever it is done.
    service_host: `${'p'.repeat(64)}.default.svc.cluster.local`,
    port: 8000,
    allowed_cidrs: ['10.0.0.0/8'],
  };
  const { id } = await done(admin, 'POST', DEPLOYMENTS, {
    body: { group_id: group, provider: 'openai', upstream_model: 'gpt-4o', endpoint },
  });
  const told = await done(admin, 'GET', `${DEPLOYMENTS}/${id}/k8s-pods`);
  // That it cannot be looked up is said, and is no failure of the request.
  expect(told).toMatchObject({ deployment_id: id, service_host: endpoint.service_host, port: 8000, pod_count: 0, pod_ips: [] });
  expect(told.error).toEqual(expect.any(String));
  await refused(admin, 'GET', `${DEPLOYMENTS}/${plain.deployment}/k8s-pods`, 400, 'not_k8s_service');

  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PODS_FN);
  const at: number[] = [];
  page.on('request', (request) => {
    if (new URL(request.url()).pathname === `${DEPLOYMENTS}/${id}/k8s-pods`) at.push(Date.now());
  });
  await choose(section, text('objects.deployment'), id);
  await expect(section).toContainText(endpoint.service_host);
  await expect(section).toContainText(told.error);
  await expect.poll(() => at.length, { timeout: 45_000 }).toBe(4);
  const waits = at.slice(1).map((time, n) => time - (at[n] ?? 0));
  for (const wait of waits) {
    expect(wait).toBeGreaterThan(8_000);
    expect(wait).toBeLessThan(14_000);
  }
  await (await openMenu(page)).getByRole('link', { name: text(`nav.${ROUTER}`), exact: true }).click();
  await expect(section).toHaveCount(0);
  const [asked, until] = [at.length, Date.now() + 14_000];
  await expect.poll(() => Date.now() >= until, { timeout: 30_000 }).toBe(true);
  expect(at.length).toBe(asked);
});

proves(PODS, 'the_addresses_behind_a_name_are_listed_and_none_is_no_failure', async (page) => {
  const admin = await asAdmin();
  const group = await makeGroup(admin, 'pods-named');
  const behind = async (service_host: string): Promise<string> => {
    const endpoint = { kind: 'k8s_service', scheme: 'http', service_host, port: 8000, allowed_cidrs: ['10.0.0.0/8'] };
    return (await done(admin, 'POST', DEPLOYMENTS, { body: { group_id: group, provider: 'openai', upstream_model: 'gpt-4o', endpoint } })).id;
  };
  // Two names that are looked up without a cluster and without a network: this machine, and one that is nobody's.
  const [some, none] = [await behind('localhost'), await behind('pods.invalid')];
  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PODS_FN);
  const found = await asked(page, `${DEPLOYMENTS}/${some}/k8s-pods`, {}, () => choose(section, text('objects.deployment'), some));
  expect(found.body).toMatchObject({ deployment_id: some, service_host: 'localhost', port: 8000, error: null });
  expect(found.body.pod_ips).toContain('127.0.0.1');
  expect(found.body.pod_count).toBe(found.body.pod_ips.length);
  for (const address of found.body.pod_ips) await expect(section).toContainText(address);
  const empty = await asked(page, `${DEPLOYMENTS}/${none}/k8s-pods`, {}, () => choose(section, text('objects.deployment'), none));
  expect(empty.body).toMatchObject({ deployment_id: none, service_host: 'pods.invalid', pod_count: 0, pod_ips: [], error: null });
  await expect(section).toContainText('pods.invalid');
  await expect(section).not.toContainText('127.0.0.1');
});

proves(PODS, 'who_may_see_the_pods_of_a_deployment', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const { deployment } = await makeModel(admin, 'pods-guarded');
  await denied(OUTSIDERS, [['GET', `${DEPLOYMENTS}/${deployment}/k8s-pods`]]);
  await denied(['platform_viewer'], [['GET', `${DEPLOYMENTS}/${deployment}/k8s-pods`]], 400, 'not_k8s_service');
  const { org_id } = people().org_admin;
  const group = await makeGroup(by, 'pods-of-the-org', { owner_org_id: org_id, visibility: 'private' });
  const own = await done(by, 'POST', DEPLOYMENTS, {
    body: { group_id: group, provider: 'openai', upstream_model: 'gpt-4o', endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' } },
  });
  // Only the roles of the platform ask for pods, so nobody else is offered to, not even for a deployment of their own.
  await denied(['org_admin'], [['GET', `${DEPLOYMENTS}/${own.id}/k8s-pods`]]);
  await signIn(page, people().org_admin);
  await openFresh(page, MODELS, HEALTH_FN);
  const entry = directoryOf(page).getByRole('link', { name: text(`pages.${MODELS}.${PODS_FN}`), exact: true });
  await lacking('D71', /Received:\s+1/, () => expect(entry).toHaveCount(0));
});

const SPEND = '/admin/v1/spend';
const PER_MODEL = 'models-and-endpoints/per_model_spend';
const PER_MODEL_FN = 'per_model_spend';

const dayOf = (at: Date): string => at.toISOString().slice(0, 10);
const daysFromNow = (days: number): string => dayOf(new Date(Date.now() + days * 86_400_000));

/** Has the list or report in `section` show the days from `from` to `to`; the query it is asked for with. */
async function applyDates(section: Locator, path: string, from: string, to: string): Promise<URLSearchParams> {
  await field(section, text('kit.window')).selectOption('dates');
  await field(section, 'From').fill(from);
  await field(section, 'To').fill(to);
  const [reply] = await Promise.all([
    section.page().waitForResponse((one) => {
      const url = new URL(one.url());
      return url.pathname === path && url.searchParams.get('from')?.startsWith(from) === true;
    }),
    section.getByRole('button', { name: text('actions.apply_window'), exact: true }).click(),
  ]);
  // What was shown before is gone since the request was sent.
  await expect(section.getByRole('status').filter({ hasText: text('shell.loading') })).toHaveCount(0);
  return new URL(reply.url()).searchParams;
}

/** The dates that are too far apart are refused on the page, which asks for nothing. */
async function tooLong(section: Locator, path: string): Promise<void> {
  const asked: string[] = [];
  section.page().on('request', (request) => {
    if (new URL(request.url()).pathname === path) asked.push(request.url());
  });
  await field(section, text('kit.window')).selectOption('dates');
  await field(section, 'From').fill(daysFromNow(-400));
  await field(section, 'To').fill(daysFromNow(0));
  await section.getByRole('button', { name: text('actions.apply_window'), exact: true }).click();
  await expect(section.getByRole('alert')).toContainText(text('kit.windowTooLong').replace('{{days}}', '366'));
  expect(asked).toEqual([]);
}

proves(PER_MODEL, 'the_models_of_one_scope_are_listed_as_the_rollups_have_them', async (page) => {
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const key = await makeKey(await asOrgAdmin(), 'spent-key');
  const [dear, cheap] = [await makeModel(admin, 'spent-dear'), await makeModel(admin, 'spent-cheap', undefined, { upstream_model: 'gpt-4o-mini' })];
  await billed(await chatIs(key.secret, dear.name, 200));
  await billed(await chat(key.secret, dear.name));
  await billed(await chatIs(key.secret, cheap.name, 200));
  const today = `scope_type=key&scope_id=${key.id}&group_by=resource&from=${daysFromNow(-1)}&to=${daysFromNow(2)}`;
  await expect
    .poll(async () => (await everyItem(admin, `${SPEND}?${today}`)).reduce((sum, { requests }) => sum + Number(requests), 0))
    .toBe(3);
  const kept = (await rows('spend_rollups', { scope_type: 'key', period_type: 'day' })).filter(({ scope_id }) =>
    [key.id, uuid(key.id)].includes(String(scope_id)),
  );
  expect(kept.map((one) => [one['resource_id'], Number(one['requests']), Number(one['input_tokens'])]).sort()).toEqual(
    [
      [uuid(dear.group), 2, 2000],
      [uuid(cheap.group), 1, 1000],
    ].sort(),
  );

  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, PER_MODEL_FN);
  const chooser = section.getByRole('form', { name: text('kit.chooser'), exact: true });
  await field(chooser, text('fields.scope_type')).selectOption('key');
  const [first] = await Promise.all([
    page.waitForRequest((request) => new URL(request.url()).pathname === SPEND),
    choose(section, text('objects.key'), key.id),
  ]);
  const query = new URL(first.url()).searchParams;
  expect(['scope_type', 'scope_id', 'group_by'].map((name) => query.get(name))).toEqual(['key', key.id, 'resource']);
  const dates = await applyDates(section, SPEND, daysFromNow(-1), daysFromNow(1));
  expect(['scope_type', 'scope_id', 'group_by'].map((name) => dates.get(name))).toEqual(['key', key.id, 'resource']);
  expect([dates.get('from')?.slice(0, 10), dates.get('to')?.slice(0, 10)]).toEqual([daysFromNow(-1), daysFromNow(2)]);
  await expect.poll(async () => (await idsIn(section)).sort()).toEqual([uuid(dear.group), uuid(cheap.group)].sort());
  for (const [group, requests, tokens] of [
    [dear.group, '2', '2000'],
    [cheap.group, '1', '1000'],
  ] as const) {
    const cells = await cellsOf(section, uuid(group));
    expect([cells['Requests'], cells['Input tokens']?.replace(/\D/g, '')]).toEqual([requests, tokens]);
  }
  // Who keeps the organization of the key and who reads the whole gateway are told the same.
  const told = await everyItem(admin, `${SPEND}?${today}`);
  for (const reader of [people().platform_viewer, people().org_admin]) {
    expect(await everyItem(await sessionOf(reader), `${SPEND}?${today}`), reader.email).toEqual(told);
  }
  // Nothing was spent before the key was there.
  await applyDates(section, SPEND, daysFromNow(-40), daysFromNow(-30));
  await expect.poll(() => idsIn(section)).toEqual([]);
  await tooLong(section, SPEND);
});

proves(PER_MODEL, 'what_a_reader_may_not_see_or_asks_wrongly_is_refused', async () => {
  const { other_org: other } = people();
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const window = `from=${daysFromNow(-1)}&to=${daysFromNow(1)}`;
  await refused(by, 'GET', `${SPEND}?scope_type=team&scope_id=${other.team_id}&group_by=resource&${window}`, 404, 'not_found');
  await refused(by, 'GET', `${SPEND}?scope_type=org&scope_id=${other.org_id}&group_by=resource&${window}`, 404, 'not_found');
  const long = await send(admin, 'GET', `${SPEND}?scope_type=team&scope_id=${other.team_id}&group_by=resource&from=${daysFromNow(-400)}&to=${daysFromNow(0)}`);
  expect([long.status, long.body.error.code]).toEqual([422, 'validation_failed']);
});

const ROUTER = 'router-settings';
const DEFAULTS = '/admin/v1/routing-defaults';
const ROUTING_FIELDS = '/admin/v1/meta/routing-fields';
const GLOBAL = 'router-settings/global_defaults';
const GLOBAL_FN = 'global_defaults';

const storedDefaults = async (): Promise<Reply['body']> => {
  const [only, ...more] = await rows('settings', { namespace: 'routing-defaults' });
  expect(more).toEqual([]);
  return only;
};

/** The form of the defaults; saved once, so that there is a document that can be changed and put back. */
async function defaultsForm(page: Page): Promise<Locator> {
  const form = formOf(await openFresh(page, ROUTER, GLOBAL_FN), 'save');
  await expect(form).toBeVisible();
  if ((await storedDefaults()) === undefined) {
    await expect(form).toContainText(text('kit.notSavedYet'));
    await saved(form);
  }
  return form;
}

/** Puts the defaults back to `value`. */
async function putDefaults(admin: APIRequestContext, value: unknown): Promise<void> {
  const { version } = await done(admin, 'GET', DEFAULTS);
  await done(admin, 'PUT', DEFAULTS, { version, body: value });
}

proves(GLOBAL, 'the_defaults_are_kept_as_typed_and_go_for_every_model', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'defaults-key');
  const main = await makeModel(admin, 'defaults-main', await standIn(FAILS));
  const spare = await makeModel(admin, 'defaults-spare');
  // The model has no policy of its own: it is tried again, and rests after that.
  const status = async () => {
    await settled();
    return (await chat(secret, main.name)).status;
  };
  await chatIs(secret, spare.name, 200);
  expect([429, 502, 503]).toContain(await status());

  await signIn(page, people().admin);
  const form = await defaultsForm(page);
  const generic = field(form, text('settings.routing_defaults.fallbacks.generic'));
  const cooldown = field(form, text('settings.routing_policy.cooldown.cooldown_ms'));
  const before = await storedDefaults();
  expect(before).toMatchObject({ owner_org: null, owner_team: null });
  await cooldown.fill('7000');
  expect(await saved(form)).toEqual({ ...before.value, cooldown: { ...before.value.cooldown, cooldown_ms: 7000 } });
  const slower = await storedDefaults();
  expect(steady(slower)).toEqual({
    ...steady(before),
    value: { ...before.value, cooldown: { ...before.value.cooldown, cooldown_ms: 7000 } },
  });
  expect(slower.version).toBe(before.version + 1);
  await cooldown.fill(String(before.value.cooldown.cooldown_ms));
  await generic.fill(spare.group);
  await saved(form);
  expect((await storedDefaults()).value).toEqual({
    ...before.value,
    fallbacks: { ...before.value.fallbacks, generic: [spare.group] },
  });
  await openFresh(page, ROUTER, GLOBAL_FN);
  await expect(generic).toHaveValue(spare.group);

  const answered = await status();
  await lacking('D37', /Received:\s+(429|502|503)/, async () => expect(answered).toBe(200));
  await generic.fill('');
  await saved(form);
  expect((await storedDefaults()).value).toEqual(before.value);
  expect([429, 502, 503]).toContain(await status());
});

proves(GLOBAL, 'a_default_that_cannot_be_is_refused_and_a_late_one_is_kept_as_typed', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  const admin = await asAdmin();
  const own = await makeGroup(admin, 'defaults-of-the-org', { owner_org_id: org_id, visibility: 'private' });
  await signIn(page, people().admin);
  const form = await defaultsForm(page);
  const generic = field(form, text('settings.routing_defaults.fallbacks.generic'));
  const cooldown = field(form, text('settings.routing_policy.cooldown.cooldown_ms'));
  const { value: before } = await storedDefaults();
  await unchanged('settings', { namespace: 'routing-defaults' }, async () => {
    // A default names a model by its id.
    await generic.fill('defaults-unheard-of');
    const unread = await press(form, 'save');
    expect([unread.status, unread.body.error.code]).toEqual([422, 'validation_failed']);
    await expect(form).toContainText(unread.body.error.details.fields[0].reason);
    for (const nobody of [ulid(randomUUID()), own]) {
      await generic.fill(nobody);
      const { status, body } = await press(form, 'save');
      expect([nobody, status, fieldsOf(body)]).toEqual([nobody, 422, ['fallbacks']]);
      await expect(form).toContainText(body.error.details.fields[0].reason);
    }
    await generic.fill('');
    await cooldown.fill('0');
    const none = await press(form, 'save');
    expect([none.sent.cooldown.cooldown_ms, none.status, none.body.error.code]).toEqual([0, 422, 'validation_failed']);
    await expect(form).toContainText(none.body.error.details.fields[0].reason);
    // What is no number is not sent.
    await cooldown.fill('soon');
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PUT') sent.push(request.url());
    });
    await form.getByRole('button', { name: text('actions.save'), exact: true }).click();
    await expect(form.getByRole('alert').filter({ hasText: text('kit.invalidValue') })).toBeVisible();
    expect(sent).toEqual([]);
  });

  await openFresh(page, ROUTER, GLOBAL_FN);
  await cooldown.fill('6000');
  const theirs = { ...before, cooldown: { ...before.cooldown, cooldown_ms: 8000 } };
  await putDefaults(admin, theirs);
  const late = await press(form, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(form, text('shell.conflict'));
  await expect(cooldown).toHaveValue('6000');
  expect((await storedDefaults()).value).toEqual(theirs);
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(cooldown).toHaveValue('8000');
  await putDefaults(admin, before);
  expect((await storedDefaults()).value).toEqual(before);
});

proves(GLOBAL, 'the_defaults_are_of_the_whole_gateway', async (page) => {
  test.setTimeout(240_000);
  const admin = await asAdmin();
  await signIn(page, people().admin);
  await defaultsForm(page);
  const { value } = await done(admin, 'GET', DEFAULTS);
  await unchanged('settings', {}, async () => {
    await denied(['platform_viewer'], [['PUT', DEFAULTS, { version: 1, body: value }]]);
    await denied(
      ['org_admin', ...OUTSIDERS],
      [
        ['GET', DEFAULTS],
        ['PUT', DEFAULTS, { version: 1, body: value }],
      ],
    );
  });
  await enter(page, 'platform_viewer');
  const form = formOf(await openFresh(page, ROUTER, GLOBAL_FN), 'save');
  await expect(field(form, text('settings.routing_policy.cooldown.cooldown_ms'))).toBeDisabled();
  await expect(form.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  await enter(page, 'org_admin');
  await page.goto(consoleUrl(`/${ROUTER}`));
  await expect(page.getByRole('heading', { level: 1, name: text(`nav.${ROUTER}`), exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: text(`pages.${ROUTER}.fields_schema`), exact: true }).first()).toBeVisible();
  await expect(page.getByRole('link', { name: text(`pages.${ROUTER}.${GLOBAL_FN}`), exact: true })).toHaveCount(0);
  await closedTo(page, ROUTER, OUTSIDERS);
});

const REFERENCE = 'router-settings/fields_schema';
const REFERENCE_FN = 'fields_schema';

/** The plain values in `value`, each with the way to it. */
const valuesOf = (value: unknown, way: string): [string, string][] =>
  typeof value !== 'object' || value === null
    ? [[way, String(value)]]
    : Object.entries(value).flatMap(([name, held]) => valuesOf(held, `${way}/${name}`));

proves(REFERENCE, 'the_reference_shows_what_the_gateway_says_of_its_fields', async (page) => {
  await signIn(page, people().admin);
  const said = await done(page.request, 'GET', ROUTING_FIELDS);
  const section = await openFresh(page, ROUTER, REFERENCE_FN);
  await expect(section.locator('dl').first()).toBeVisible();
  const words = (name: string) => `${name.charAt(0).toUpperCase()}${name.slice(1).replaceAll('_', ' ')}`;
  const due = Object.entries(said).flatMap(([name, value]) => valuesOf(value, words(name)));
  const shown = (await cardFigures(section)).map(({ column, value }) => [column, value]);
  expect(due.length).toBeGreaterThan(20);
  expect(shown).toEqual(due);
  expect(said.fallbacks.chains).toEqual(expect.arrayContaining(['general', 'context_window', 'content_policy']));
  // The form of a model has a fourth chain.
  await lacking('D85', /"budget"/, async () => expect(said.fallbacks.chains).toContain('budget'));
});

proves(REFERENCE, 'whoever_is_signed_in_may_read_it_and_a_lost_gateway_is_said', async (page) => {
  const member = await sessionOf(people().member);
  expect((await send(member, 'GET', ROUTING_FIELDS)).status).toBe(200);
  expect((await fetch(`${people().base_url}${ROUTING_FIELDS}`)).status).toBe(401);
  await signIn(page, people().admin);
  const path = `**${ROUTING_FIELDS}`;
  await page.route(path, (route) => route.abort());
  const section = await openFresh(page, ROUTER, REFERENCE_FN);
  await saysWhy(section, text('shell.failed'));
  await expect(section.locator('dl')).toHaveCount(0);
  await page.unroute(path);
  await section.getByRole('button', { name: text('actions.retry'), exact: true }).click();
  await expect(section.locator('dl').first()).toBeVisible();
  await expect(section.getByRole('alert')).toHaveCount(0);
});

const COSTS = 'cost-tracking';
const ADJUSTMENTS = '/admin/v1/cost-adjustments';
const OVERRIDES = '/admin/v1/price-overrides';
const ESTIMATE = '/admin/v1/pricing/estimate';

/** What a request of `chatAnswer` costs at the prices of gpt-4o: 1000 tokens read and 100 written. */
const LIST_PRICE = 1000 * 0.0000025 + 100 * 0.00001;
const ONE_CHAT = { input_uncached: 1000, output_text: 100 };

/** An instant as the fields of the page take it: to the minute, in the time zone of the browser, which is this one's. */
const typedTime = (at: Date): string => new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
const minutesFromNow = (minutes: number): Date => new Date(Date.now() + minutes * 60_000);

/** What the next request with `secret` to `model` is billed, once what was changed is in effect. */
async function priced(secret: string, model: string): Promise<Row> {
  await settled();
  const reply = await chat(secret, model);
  expect(reply.status, JSON.stringify(reply.body)).toBe(200);
  return billed(reply);
}

/** Gives the organization of `org_admin` a deployment of `upstream_model` of its own, which nobody calls: what an
 * organization has may not stand on this machine. */
async function ownDeployment(admin: APIRequestContext, name: string, upstream_model: string): Promise<void> {
  const group_id = await makeGroup(admin, name, { owner_org_id: people().org_admin.org_id, visibility: 'private' });
  const endpoint = { kind: 'url', base_url: 'https://api.openai.com/v1' };
  await done(admin, 'POST', DEPLOYMENTS, { body: { group_id, provider: 'openai', upstream_model, endpoint } });
}

const MARGIN = 'cost-tracking/margin_and_discount';
const MARGIN_FN = 'margin_and_discount';

proves(MARGIN, 'a_margin_is_added_while_it_is_there', async (page) => {
  // Six changes of a price, each followed by a request that is billed.
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const key = await makeKey(await asOrgAdmin(), 'margin-key');
  const model = await makeModel(admin, 'margin-model');
  await chatIs(key.secret, model.name, 200);
  const listed = await priced(key.secret, model.name);
  expect(Number(listed['cost'])).toBeCloseTo(LIST_PRICE, 10);

  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, MARGIN_FN);
  const make = async (fill: (form: Locator) => Promise<void>, from: Date): Promise<string> => {
    const form = await openCreate(section);
    await field(form, 'Model group').fill(model.group);
    await fill(form);
    await field(form, 'Effective from').fill(typedTime(from));
    return (await pressed(form, 'create')).id;
  };
  const from = new Date();
  const id = await make((form) => field(form, 'Margin').fill('0.10'), from);
  const stored = async () => {
    // Each write of a price is a revision of all of them.
    const { overrides_revision: revision, ...rest } = steady(await row('cost_adjustments', { id: uuid(id) }));
    return { revision: Number(revision), rest };
  };
  const made = await stored();
  expect(made.rest).toMatchObject({ provider: null, model_group_id: uuid(model.group), effective_to: null, deleted_at: null });
  expect([Number(made.rest['margin']), Number(made.rest['discount'])]).toEqual([0.1, 0]);
  expect(Date.parse(String(made.rest['effective_from']))).toBe(Math.floor(from.getTime() / 60_000) * 60_000);
  const dearer = await priced(key.secret, model.name);
  expect(Number(dearer['cost'])).toBeCloseTo(LIST_PRICE * 1.1, 10);
  const [operation] = await rows('billing_operations', { request_id: String(dearer['request_id']) });
  expect(Number(operation?.['settled_amount'])).toBeCloseTo(LIST_PRICE * 1.1, 10);

  await openFresh(page, COSTS, MARGIN_FN);
  await rowShows(section, id, '0.1');
  const edit = await formIn(section, id);
  await field(edit, 'Margin').fill('0.20');
  expect(await saved(edit)).toEqual({ margin: '0.20' });
  const { margin, ...others } = (await stored()).rest;
  const { margin: _margin, ...before } = made.rest;
  expect([Number(margin), others]).toEqual([0.2, before]);
  expect(Number((await priced(key.secret, model.name))['cost'])).toBeCloseTo(LIST_PRICE * 1.2, 10);

  await openFresh(page, COSTS, MARGIN_FN);
  await acted(section, 'delete', id);
  expect((await row('cost_adjustments', { id: uuid(id) }))['deleted_at']).not.toBeNull();
  await openFresh(page, COSTS, MARGIN_FN);
  await expect.poll(() => idsIn(section)).not.toContain(id);
  expect((await everyItem(admin, ADJUSTMENTS)).map((one) => one['id'])).not.toContain(id);
  expect(Number((await priced(key.secret, model.name))['cost'])).toBeCloseTo(LIST_PRICE, 10);

  // One that begins tomorrow says nothing of today, and a discount takes off.
  const later = await make((form) => field(form, 'Discount').fill('0.25'), minutesFromNow(24 * 60));
  expect(Number((await priced(key.secret, model.name))['cost'])).toBeCloseTo(LIST_PRICE, 10);
  await openFresh(page, COSTS, MARGIN_FN);
  await acted(section, 'delete', later);
  const now = await make((form) => field(form, 'Discount').fill('0.25'), new Date());
  const cheaper = await priced(key.secret, model.name);
  expect(Number(cheaper['cost'])).toBeCloseTo(LIST_PRICE * 0.75, 10);
  await openFresh(page, COSTS, MARGIN_FN);
  await acted(section, 'delete', now);

  // What was billed stays as it was, and the sums are made of it.
  expect(await row('spend_events', { event_id: String(listed['event_id']) })).toEqual(listed);
  expect(await row('spend_events', { event_id: String(dearer['event_id']) })).toEqual(dearer);
  const all = (await rows('spend_events', { key_id: uuid(key.id) })).reduce((sum, one) => sum + Number(one['cost']), 0);
  await expect
    .poll(async () => {
      const sums = (await rows('spend_rollups', { scope_type: 'key', period_type: 'day' })).filter(({ scope_id }) =>
        [key.id, uuid(key.id)].includes(String(scope_id)),
      );
      return Math.abs(sums.reduce((sum, one) => sum + Number(one['cost']), 0) - all) < 1e-9;
    })
    .toBe(true);
});

proves(MARGIN, 'an_adjustment_that_cannot_be_is_refused', async (page) => {
  test.setTimeout(120_000);
  const admin = await asAdmin();
  const group = await makeGroup(admin, 'margin-refused');
  const effective_from = minutesFromNow(-5).toISOString();
  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, MARGIN_FN);
  await unchanged('cost_adjustments', {}, async () => {
    const form = await openCreate(section);
    await field(form, 'Margin').fill('0.10');
    await field(form, 'Effective from').fill(typedTime(new Date()));
    const neither = await press(form, 'create');
    expect([neither.status, neither.body.error.code]).toEqual([422, 'validation_failed']);
    await saysWhy(form, neither.body.error.details.fields[0].reason);
    await field(form, 'Model group').fill(group);
    await field(form, 'Margin').fill('');
    await field(form, 'Discount').fill('1');
    const whole = await press(form, 'create');
    expect([whole.status, fieldsOf(whole.body)]).toEqual([422, ['discount']]);
    await saysWhy(form, 'discount', whole.body.error.details.fields[0].reason);
    await field(form, 'Discount').fill('0.1');
    await field(form, 'Effective to').fill(typedTime(minutesFromNow(-60)));
    const backwards = await press(form, 'create');
    expect([backwards.status, fieldsOf(backwards.body)]).toEqual([422, ['effective_to']]);
    await saysWhy(form, 'effective_to', backwards.body.error.details.fields[0].reason);
    const both = await send(admin, 'POST', ADJUSTMENTS, {
      body: { provider: 'openai', model_group_id: group, margin: '0.1', effective_from },
    });
    expect([both.status, both.body.error.code]).toEqual([422, 'validation_failed']);
  });

  const made = await done(admin, 'POST', ADJUSTMENTS, { body: { model_group_id: group, margin: '0.1', effective_from } });
  const path = `${ADJUSTMENTS}/${made.id}`;
  await openFresh(page, COSTS, MARGIN_FN);
  const edit = await formIn(section, made.id);
  await done(admin, 'PATCH', path, { version: made.version, body: { margin: '0.3' } });
  await field(edit, 'Margin').fill('0.4');
  const late = await press(edit, 'save');
  expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(edit, text('shell.conflict'));
  expect(Number((await row('cost_adjustments', { id: uuid(made.id) }))['margin'])).toBe(0.3);

  await unchanged('cost_adjustments', {}, async () => {
    const writes: Try[] = [
      ['POST', ADJUSTMENTS, { body: { model_group_id: group, margin: '0.5', effective_from } }],
      ['PATCH', path, { version: 1, body: { margin: '0.5' } }],
      ['DELETE', path, { version: 1 }],
    ];
    await denied(['platform_viewer'], writes);
    await denied(['org_admin', ...OUTSIDERS], [['GET', ADJUSTMENTS], ...writes]);
  });
  await enter(page, 'platform_viewer');
  await rowShows(await openFresh(page, COSTS, MARGIN_FN), made.id, '0.3');
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), made.id)).toHaveCount(0);
  await enter(page, 'org_admin');
  await noSection(page, COSTS, MARGIN_FN);
  const { version } = await done(admin, 'GET', path);
  await done(admin, 'DELETE', path, { version });
});

const ESTIMATOR = 'cost-tracking/cost_estimator';
const ESTIMATOR_FN = 'cost_estimator';

proves(ESTIMATOR, 'an_estimate_is_what_a_request_is_billed_and_bills_nothing', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'estimate-key');
  const model = await makeModel(admin, 'estimate-model');
  await chatIs(secret, model.name, 200);
  const real = Number((await priced(secret, model.name))['cost']);
  await signIn(page, people().admin);
  const estimated = async (fill: (form: Locator) => Promise<void>): Promise<{ total: number; form: Locator }> => {
    const form = formOf(await openFresh(page, COSTS, ESTIMATOR_FN), 'estimate_cost');
    await field(form, text('fields.usage')).fill(JSON.stringify(ONE_CHAT));
    await fill(form);
    const { total } = await pressed(form, 'estimate_cost');
    return { total: Number(total), form };
  };
  const named = async (form: Locator, name: string) => {
    await form.getByRole('combobox', { name: 'Model', exact: true }).fill(name);
    await page.getByRole('option', { name, exact: true }).click();
  };
  const override = { key: 'gpt-4.1-mini', org_id, price: { input_cost_per_token: 0.000001, output_cost_per_token: 0.000002 } };
  await ownDeployment(admin, 'estimate-own', override.key);
  await done(admin, 'POST', OVERRIDES, { body: override });
  const { id } = await done(admin, 'POST', ADJUSTMENTS, {
    body: { model_group_id: model.group, margin: '0.5', effective_from: minutesFromNow(-60).toISOString() },
  });
  await settled();
  await unchanged('spend_events', {}, () =>
    unchanged('billing_operations', {}, async () => {
      const plain = await estimated((form) => named(form, 'gpt-4o'));
      expect(plain.total).toBeCloseTo(real, 10);
      expect(Number((await shownIn(plain.form))['Total']?.replace(/[^\d.]/g, ''))).toBeCloseTo(real, 4);

      const listed = 1000 * 0.0000004 + 100 * 0.0000016;
      expect((await estimated((form) => named(form, 'gpt-4.1-mini'))).total).toBeCloseTo(listed, 10);
      const theirs = await estimated(async (form) => {
        await named(form, 'gpt-4.1-mini');
        await field(form, 'Organization').fill(org_id);
      });
      expect(theirs.total).toBeCloseTo(1000 * 0.000001 + 100 * 0.000002, 10);

      const at = (time: Date) =>
        estimated(async (form) => {
          await named(form, 'gpt-4o');
          await field(form, 'Model group').fill(model.group);
          await field(form, 'At').fill(typedTime(time));
        });
      expect((await at(minutesFromNow(-120))).total).toBeCloseTo(LIST_PRICE, 10);
      expect((await at(minutesFromNow(-10))).total).toBeCloseTo(LIST_PRICE * 1.5, 10);
    }),
  );
  await done(admin, 'DELETE', `${ADJUSTMENTS}/${id}`, { version: (await done(admin, 'GET', `${ADJUSTMENTS}/${id}`)).version });
  await done(admin, 'DELETE', `${OVERRIDES}/gpt-4.1-mini?org_id=${org_id}`);
});

proves(ESTIMATOR, 'what_has_no_price_or_no_usage_is_said', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await asAdmin();
  const theirs = await makeGroup(admin, 'estimate-theirs', { owner_org_id: who.other_org.org_id, visibility: 'private' });
  await signIn(page, who.admin);
  const form = formOf(await openFresh(page, COSTS, ESTIMATOR_FN), 'estimate_cost');
  await field(form, 'Model').fill('estimate-unheard-of');
  await field(form, text('fields.usage')).fill(JSON.stringify(ONE_CHAT));
  const none = await press(form, 'estimate_cost');
  expect([none.status, fieldsOf(none.body)]).toEqual([422, ['model']]);
  await saysWhy(form, 'model', 'the model is not priced');
  const sent: string[] = [];
  page.on('request', (request) => {
    if (request.method() === 'POST') sent.push(request.url());
  });
  await field(form, text('fields.usage')).fill('{"input_uncached": ');
  await form.getByRole('button', { name: text('actions.estimate_cost'), exact: true }).click();
  await expect(form).toContainText(/Line 1, column \d+/);
  expect(sent).toEqual([]);

  const body = { model: 'gpt-4o', usage: ONE_CHAT };
  await refused(await asOrgAdmin(), 'POST', ESTIMATE, 404, 'not_found', { body: { ...body, model_group_id: theirs } });
  await refused(await asOrgAdmin(), 'POST', ESTIMATE, 404, 'not_found', { body: { ...body, org_id: who.other_org.org_id } });
  await refused(admin, 'POST', ESTIMATE, 400, 'invalid_request', { body: { model: 'gpt-4o', usage: { tokens: 5 } } });
  for (const name of [...OUTSIDERS, 'platform_viewer', 'org_admin'] as const) {
    const context = await sessionOf(who[name]);
    expect([name, Number((await done(context, 'POST', ESTIMATE, { body })).total)]).toEqual([name, expect.closeTo(LIST_PRICE, 10)]);
    await context.dispose();
  }
  await closedTo(page, COSTS, OUTSIDERS);
});

const PRICES = 'cost-tracking/price_overrides';
const PRICES_FN = 'price_overrides';

/** What stands below `key` anywhere in `content`. */
const heldBelow = (content: unknown, key: string): unknown[] =>
  typeof content !== 'object' || content === null
    ? []
    : Object.entries(content).flatMap(([name, value]) => (name === key ? [value] : heldBelow(value, key)));

/** The newest version of the prices that were set here, and how many there are. */
async function newestPrices(): Promise<{ revision: number; content: unknown; versions: number }> {
  const all = (await rows('price_override_versions')).sort((one, other) => Number(other['revision']) - Number(one['revision']));
  return { revision: Number(all[0]?.['revision']), content: all[0]?.['content'], versions: all.length };
}

proves(PRICES, 'a_price_of_the_gateway_goes_for_the_next_request_until_it_is_removed', async (page) => {
  test.setTimeout(240_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'price-key');
  const model = await makeModel(admin, 'price-model', undefined, { upstream_model: 'gpt-4.1' });
  const listed = 1000 * 0.000002 + 100 * 0.000008;
  await chatIs(secret, model.name, 200);
  expect(Number((await priced(secret, model.name))['cost'])).toBeCloseTo(listed, 10);
  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, PRICES_FN);
  const start = await newestPrices();
  /** After write `n` there is one version more, which holds `price`, and a request costs `cost`. */
  const goes = async (n: number, price: Row | undefined, cost: number) => {
    const { revision, content, versions } = await newestPrices();
    expect(versions).toBe(start.versions + n);
    expect(heldBelow(content, 'gpt-4.1')).toEqual(price === undefined ? [] : [price]);
    const event = await priced(secret, model.name);
    expect(Number(event['cost'])).toBeCloseTo(cost, 10);
    expect(Number(event['overrides_revision'])).toBe(revision);
  };
  const form = await openCreate(section);
  const price = { input_cost_per_token: 0.00001, output_cost_per_token: 0.00002 };
  await field(form, 'Model name').fill('gpt-4.1');
  await field(form, text('fields.price')).fill(JSON.stringify(price));
  await pressed(form, 'create');
  await goes(1, price, 1000 * 0.00001 + 100 * 0.00002);

  await openFresh(page, COSTS, PRICES_FN);
  const edit = await formIn(section, 'gpt-4.1', 'edit');
  // Somebody else changes the other price meanwhile: a write says only what it changes.
  await done(admin, 'PATCH', `${OVERRIDES}/gpt-4.1`, { body: { price: { input_cost_per_token: 0.00004 } } });
  await field(edit, text('fields.price')).fill('{"output_cost_per_token": 0.00003}');
  await saved(edit, 'edit');
  await goes(3, { input_cost_per_token: 0.00004, output_cost_per_token: 0.00003 }, 1000 * 0.00004 + 100 * 0.00003);
  // A price that is taken out is the one of the catalog again.
  await field(edit, text('fields.price')).fill('{"output_cost_per_token": null}');
  await saved(edit, 'edit');
  await goes(4, { input_cost_per_token: 0.00004 }, 1000 * 0.00004 + 100 * 0.000008);

  await openFresh(page, COSTS, PRICES_FN);
  await expect(await openRow(section, 'gpt-4.1')).toContainText('0.00004');
  await openFresh(page, COSTS, PRICES_FN);
  await acted(section, 'remove', 'gpt-4.1');
  await goes(5, undefined, listed);
});

proves(PRICES, 'the_price_of_an_organization_is_for_its_own_models_alone', async (page) => {
  test.setTimeout(240_000);
  const { org_admin: ours, other_org: theirs } = people();
  const admin = await asAdmin();
  const upstream = 'gpt-4.1-nano';
  const model = await makeModel(admin, 'price-shared', undefined, { upstream_model: upstream });
  await ownDeployment(admin, 'price-own', upstream);
  const { secret } = await makeKey(await asOrgAdmin(), 'price-own-key');
  const listed = 1000 * 0.0000001 + 100 * 0.0000004;
  await chatIs(secret, model.name, 200);
  const estimate = async (org_id?: string) =>
    Number((await done(admin, 'POST', ESTIMATE, { body: { model: upstream, usage: ONE_CHAT, org_id } })).total);
  /** Its own models cost the organization `cost`; those of the gateway cost it what they cost everybody. */
  const costs = async (cost: number) => {
    expect([await estimate(ours.org_id), await estimate(theirs.org_id), await estimate()]).toEqual([
      expect.closeTo(cost, 10),
      expect.closeTo(listed, 10),
      expect.closeTo(listed, 10),
    ]);
    expect(Number((await priced(secret, model.name))['cost'])).toBeCloseTo(listed, 10);
  };
  await costs(listed);

  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, PRICES_FN);
  const form = await openCreate(section);
  const price = { input_cost_per_token: 0.000001, output_cost_per_token: 0.000001 };
  await field(form, 'Model name').fill(upstream);
  await field(form, text('fields.price')).fill(JSON.stringify(price));
  await field(form, 'Organization').fill(ours.org_id);
  await pressed(form, 'create');
  expect(heldBelow((await newestPrices()).content, upstream)).toEqual([price]);
  await costs(0.0011);

  await openFresh(page, COSTS, PRICES_FN);
  await noRow(section, upstream);
  await filterBy(section, 'org_id', ours.org_id);
  const details = await openRow(section, upstream);
  await expect(details).toContainText('0.000001');
  const edit = formOf(details, 'edit_org');
  await field(edit, text('fields.price')).fill('{"input_cost_per_token": 0.000002}');
  await saved(edit, 'edit_org');
  expect((await done(admin, 'GET', `${OVERRIDES}?org_id=${ours.org_id}`)).items).toEqual([
    expect.objectContaining({ key: upstream, price: { ...price, input_cost_per_token: 0.000002 } }),
  ]);
  await costs(0.0021);
  await openFresh(page, COSTS, PRICES_FN);
  await filterBy(section, 'org_id', ours.org_id);
  await acted(section, 'remove_org', upstream);
  expect(heldBelow((await newestPrices()).content, upstream)).toEqual([]);
  await costs(listed);
});

proves(PRICES, 'a_price_twice_or_without_a_field_or_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const { org_admin: ours, other_org: theirs } = people();
  const admin = await asAdmin();
  const price = { input_cost_per_token: 0.000001 };
  await done(admin, 'POST', OVERRIDES, { body: { key: 'price-taken', price } });
  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, PRICES_FN);
  await unchanged('price_override_versions', {}, async () => {
    const form = await openCreate(section);
    await field(form, 'Model name').fill('price-taken');
    await field(form, text('fields.price')).fill(JSON.stringify(price));
    const twice = await press(form, 'create');
    expect([twice.status, fieldsOf(twice.body)]).toEqual([422, ['key']]);
    await saysWhy(form, 'key', 'an entry of this key exists already');
    await openFresh(page, COSTS, PRICES_FN);
    const edit = await formIn(section, 'price-taken', 'edit');
    await field(edit, text('fields.price')).fill('{}');
    const nothing = await press(edit, 'edit');
    expect([nothing.status, fieldsOf(nothing.body)]).toEqual([422, ['price']]);
    await saysWhy(edit, 'price', 'names no field to change');

    // An organization prices what it has a deployment for, and no more.
    const unserved = await send(await asOrgAdmin(), 'POST', OVERRIDES, { body: { key: 'price-unserved', org_id: ours.org_id, price } });
    expect([unserved.status, fieldsOf(unserved.body)]).toEqual([422, ['key']]);
    const writes = (org_id?: string): Try[] => {
      const of = org_id === undefined ? '' : `?org_id=${org_id}`;
      return [
        ['POST', OVERRIDES, { body: { key: 'price-never', price, ...(org_id === undefined ? {} : { org_id }) } }],
        ['PATCH', `${OVERRIDES}/price-taken${of}`, { body: { price } }],
        ['DELETE', `${OVERRIDES}/price-taken${of}`],
      ];
    };
    await denied(['platform_viewer', 'org_admin', ...OUTSIDERS], writes());
    await denied(['org_admin'], writes(theirs.org_id), 404, 'not_found');
    await denied(OUTSIDERS, writes(theirs.org_id), 404, 'not_found');
  });
  await enter(page, 'platform_viewer');
  await openFresh(page, COSTS, PRICES_FN);
  await turnToRow(section, 'price-taken');
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(section, text('kit.actions'), 'price-taken')).toHaveCount(0);
  await done(admin, 'DELETE', `${OVERRIDES}/price-taken`);
});

const CACHING = 'caching';
const CACHE_ANALYTICS = '/admin/v1/analytics/cache';
const FLUSH = '/admin/v1/cache/flush';
const CACHE = 'caching/per_group_ttl_and_switch';
const CACHE_FN = 'per_group_ttl_and_switch';

/** The form of what is kept of the replies of `group`, chosen on the page. */
async function cacheForm(page: Page, group: string): Promise<Locator> {
  const section = await openFresh(page, CACHING, CACHE_FN);
  await choose(section, text('objects.model_group'), group);
  const form = formOf(section, 'save');
  await expect(form).toBeVisible();
  return form;
}

const cacheOf = async (as: APIRequestContext, group: string): Promise<Reply['body']> =>
  done(as, 'GET', `${GROUPS}/${group}/cache-policy`);

const storedCache = async (group: string): Promise<unknown> => (await row('model_groups', { id: uuid(group) }))['cache_policy'];

/** Changes `more` of what is kept of the replies of `group`. */
async function keepReplies(admin: APIRequestContext, group: string, more: Row): Promise<void> {
  const { version, cache_policy } = await cacheOf(admin, group);
  await done(admin, 'PUT', `${GROUPS}/${group}/cache-policy`, { version, body: { ...cache_policy, ...more } });
}

/** The request of `asks` reaches `provider` `times` more times, though it is the same as before. */
async function keepsAsking(provider: StandIn, asks: () => Promise<Reply>, times: number): Promise<void> {
  const before = await timesAsked(provider);
  await expect
    .poll(async () => {
      expect((await asks()).status).toBe(200);
      return (await timesAsked(provider)) - before;
    })
    .toBeGreaterThanOrEqual(times);
}

/** The first answer to `asks` that `provider` did not give: a reply is kept a moment after it was sent. */
async function fromCache(provider: StandIn, asks: () => Promise<Reply>): Promise<Reply> {
  let last: Reply | undefined;
  await expect
    .poll(async () => {
      const before = await timesAsked(provider);
      last = await asks();
      expect(last.status, JSON.stringify(last.body)).toBe(200);
      return (await timesAsked(provider)) - before;
    })
    .toBe(0);
  if (last === undefined) throw new Error('nothing was asked');
  return last;
}

proves(CACHE, 'a_reply_is_kept_while_the_page_says_so_and_costs_nothing', async (page) => {
  test.setTimeout(180_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'cache-key');
  const model = await makeModel(admin, 'cache-model');
  await chatIs(secret, model.name, 200);
  /** How often the provider is asked for the same request sent twice. */
  const twice = async (): Promise<number> => {
    await settled();
    const before = await timesAsked(model.provider);
    for (const reply of [await chat(secret, model.name), await chat(secret, model.name)]) expect(reply.status).toBe(200);
    return (await timesAsked(model.provider)) - before;
  };
  expect(await twice()).toBe(2);
  await signIn(page, people().admin);
  const form = await cacheForm(page, model.group);
  const { cache_policy: before } = await cacheOf(admin, model.group);
  expect(before.enabled).toBe(false);
  await field(form, text('settings.cache_policy.enabled')).check();
  await saved(form);
  expect(await storedCache(model.group)).toEqual({ ...before, enabled: true });
  await settled();
  const start = await timesAsked(model.provider);
  const kept = await fromCache(model.provider, () => chat(secret, model.name));
  expect(await timesAsked(model.provider)).toBeGreaterThan(start);
  expect((await logged(kept))['cache_hit']).toBe(true);
  const event = await billed(kept);
  expect([event['cache_hit'], Number(event['cost'])]).toEqual([true, 0]);
  expect(await twice()).toBe(0);

  const again = await cacheForm(page, model.group);
  await expect(field(again, text('settings.cache_policy.enabled'))).toBeChecked();
  await field(again, text('settings.cache_policy.ttl_s')).fill('1');
  await saved(again);
  expect(await storedCache(model.group)).toEqual({ ...before, enabled: true, ttl_s: 1 });
  await settled();
  // What is kept for a second is asked for again after it. The request is another one: the reply to the one
  // before is still kept for the ten minutes it was to be.
  const other = () => chat(secret, model.name, { messages: [{ role: 'user', content: 'for a second' }] });
  await fromCache(model.provider, other);
  await keepsAsking(model.provider, other, 1);

  await field(again, text('settings.cache_policy.enabled')).uncheck();
  await field(again, text('settings.cache_policy.ttl_s')).fill(String(before.ttl_s));
  await saved(again);
  expect(await storedCache(model.group)).toEqual(before);
  expect(await twice()).toBe(2);
});

proves(CACHE, 'a_prompt_is_marked_and_ordered_for_the_cache_of_the_provider', async (page) => {
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'marks-key');
  const claude = await standIn({
    json: {
      id: 'msg_1',
      type: 'message',
      role: 'assistant',
      model: 'claude-haiku-4-5',
      content: [{ type: 'text', text: 'hello' }],
      stop_reason: 'end_turn',
      stop_sequence: null,
      usage: { input_tokens: 10, output_tokens: 5 },
    },
  });
  const marked = await makeModel(admin, 'marks-model', claude, {
    provider: 'anthropic',
    upstream_model: 'claude-haiku-4-5',
    endpoint: { kind: 'url', base_url: claude.url },
  });
  const ordered = await makeModel(admin, 'order-model');
  const messages = [
    { role: 'user', content: 'first' },
    { role: 'system', content: 'be brief' },
    { role: 'user', content: 'second' },
  ];
  /** What the provider of `model` was sent for one request. */
  const heard = async ({ name, provider }: { name: string; provider: StandIn }): Promise<Reply['body']> => {
    await chatIs(secret, name, 200);
    const reply = await chat(secret, name, { messages });
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    return (await provider.asked()).at(-1)?.json;
  };
  const roles = (body: Reply['body']) => (body.messages as { role: string }[]).map(({ role }) => role);
  expect(JSON.stringify(await heard(marked))).not.toContain('cache_control');
  expect(roles(await heard(ordered))).toEqual(['user', 'system', 'user']);
  await signIn(page, people().admin);
  const turned = async (group: string, name: string, on: boolean) => {
    const form = await cacheForm(page, group);
    const { cache_policy: before } = await cacheOf(admin, group);
    await field(form, text(`settings.cache_policy.${name}`)).setChecked(on);
    await saved(form);
    expect(await storedCache(group)).toEqual({ ...before, [name]: on });
  };
  await turned(marked.group, 'auto_cache_control', true);
  expect(JSON.stringify(await heard(marked))).toContain('"cache_control":{"type":"ephemeral"}');
  await turned(marked.group, 'auto_cache_control', false);
  expect(JSON.stringify(await heard(marked))).not.toContain('cache_control');
  await turned(ordered.group, 'system_messages_first', true);
  expect(roles(await heard(ordered))).toEqual(['system', 'user', 'user']);
  await turned(ordered.group, 'system_messages_first', false);
  expect(roles(await heard(ordered))).toEqual(['user', 'system', 'user']);
});

proves(CACHE, 'a_policy_out_of_range_or_late_or_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const group = await makeGroup(admin, 'cache-refused');
  const path = `${GROUPS}/${group}/cache-policy`;
  await signIn(page, people().admin);
  const form = await cacheForm(page, group);
  const { cache_policy: before } = await cacheOf(admin, group);
  await unchanged('model_groups', {}, async () => {
    await field(form, text('settings.cache_policy.semantic')).check();
    const threshold = field(form, text('settings.cache_policy.semantic.threshold_milli'));
    await expect(form).toContainText(text('kit.range.between').replace('{{min}}', '1').replace('{{max}}', '1000'));
    await field(form, text('settings.cache_policy.semantic.embedding_group')).fill(group);
    for (const outside of ['0', '1001']) {
      await threshold.fill(outside);
      const { sent, status, body } = await press(form, 'save');
      expect(sent).toEqual({ ...before, semantic: { threshold_milli: Number(outside), embedding_group: group } });
      expect([outside, status, fieldsOf(body)]).toEqual([outside, 422, ['cache_policy']]);
      await saysWhy(form, 'cache_policy', body.error.details.fields[0].reason);
    }
    await denied(['platform_viewer', 'org_admin', ...OUTSIDERS], [['PUT', path, { version: 1, body: before }]]);
  });

  const late = await cacheForm(page, group);
  await field(late, text('settings.cache_policy.ttl_s')).fill('30');
  await keepReplies(admin, group, { ttl_s: 40 });
  const { status, body } = await press(late, 'save');
  expect([status, body.error.code]).toEqual([409, 'version_conflict']);
  await saysWhy(late, text('shell.conflict'));
  await expect(field(late, text('settings.cache_policy.ttl_s'))).toHaveValue('30');
  expect(await storedCache(group)).toEqual({ ...before, ttl_s: 40 });
  await late.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(field(late, text('settings.cache_policy.ttl_s'))).toHaveValue('40');

  // The administrator of an organization decides for its groups.
  const by = await asOrgAdmin();
  const own = await makeGroup(by, 'cache-of-the-org', { owner_org_id: people().org_admin.org_id, visibility: 'private' });
  const { cache_policy: theirs } = await cacheOf(by, own);
  await enter(page, 'org_admin');
  const decided = await cacheForm(page, own);
  await field(decided, text('settings.cache_policy.ttl_s')).fill('50');
  expect((await press(decided, 'save')).status).toBe(200);
  expect(await storedCache(own)).toEqual({ ...theirs, ttl_s: 50 });

  await enter(page, 'platform_viewer');
  const read = await cacheForm(page, group);
  await expect(field(read, text('settings.cache_policy.enabled'))).toBeDisabled();
  await expect(read.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  await closedTo(page, CACHING, OUTSIDERS);
});

const HITS = 'caching/hit_rate';
const HITS_FN = 'hit_rate';

/** The rows of a report, whatever they are listed below. */
function linesOf(report: object): Row[] {
  return Object.values(report).flatMap((held) => (Array.isArray(held) ? (held as Row[]) : []));
}

proves(HITS, 'the_dates_on_the_page_are_the_ones_the_hits_are_counted_for', async (page) => {
  // The sums of a day are written a while after the requests.
  test.setTimeout(240_000);
  const { org_admin: ours, other_org: theirs, dual } = people();
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const own = await makeKey(by, 'hits-own');
  const other = await makeKey(await sessionOf(dual), 'hits-other', { team_id: theirs.team_id, owner: { user_id: dual.user_id } });
  const model = await makeModel(admin, 'hits-model');
  await done(admin, 'POST', GRANTS, { body: { grantee_kind: 'org', grantee_id: theirs.org_id, model_group_id: model.group } });
  await keepReplies(admin, model.group, { enabled: true });
  await settled();
  // The last of these is the one that the provider did not answer.
  let sent = 0;
  await fromCache(model.provider, () => {
    sent += 1;
    return chat(own.secret, model.name);
  });
  const ofOurs = await timesAsked(model.provider);
  expect(ofOurs).toBe(sent - 1);
  expect((await chat(other.secret, model.name)).status).toBe(200);
  expect(await timesAsked(model.provider)).toBe(ofOurs + 1);

  const counted = async (as: APIRequestContext, from: number, to: number) => {
    const said = await done(as, 'GET', `${CACHE_ANALYTICS}?from=${daysFromNow(from)}&to=${daysFromNow(to)}`);
    const lines = linesOf(said).filter((one) => one['model_group_id'] === model.group);
    return lines.reduce<[number, number]>(
      ([requests, hits], one) => [requests + Number(one['requests']), hits + Number(one['cache_hits'])],
      [0, 0],
    );
  };
  await expect.poll(() => counted(admin, -1, 1), { timeout: 90_000 }).toEqual([sent + 1, 1]);
  expect(await counted(by, -1, 1)).toEqual([sent, 1]);
  expect(await counted(admin, -40, -30)).toEqual([0, 0]);

  await signIn(page, ours);
  const section = await openFresh(page, CACHING, HITS_FN);
  const query = await applyDates(section, CACHE_ANALYTICS, daysFromNow(-1), daysFromNow(1));
  // The last day is one of them.
  expect([query.get('from'), query.get('to')]).toEqual([daysFromNow(-1), daysFromNow(1)]);
  const figures = async (dates: URLSearchParams) => {
    const table = section.getByRole('table', { name: `${CACHE_ANALYTICS}?${dates}`, exact: true });
    await expect(table).toBeVisible();
    const cells = await tableFigures(table, ['Model group']);
    return cells.filter(({ row: [name] }) => name === model.name || name === model.group).map(({ column, value }) => [column, value]);
  };
  expect(await figures(query)).toEqual([
    ['Cache hits', '1'],
    ['Requests', String(sent)],
  ]);
  expect(await figures(await applyDates(section, CACHE_ANALYTICS, daysFromNow(-40), daysFromNow(-30)))).toEqual([]);
  await tooLong(section, CACHE_ANALYTICS);
});

proves(HITS, 'who_may_read_how_often_the_cache_was_hit', async () => {
  const window = `from=${daysFromNow(-1)}&to=${daysFromNow(0)}`;
  for (const who of ['admin', 'platform_viewer', 'org_admin', 'billing_admin', 'team_admin'] as const) {
    const context = await sessionOf(people()[who]);
    expect([who, (await send(context, 'GET', `${CACHE_ANALYTICS}?${window}`)).status]).toEqual([who, 200]);
    await context.dispose();
  }
  await denied(['member', 'viewer'], [['GET', `${CACHE_ANALYTICS}?${window}`]]);
  const long = await send(await asAdmin(), 'GET', `${CACHE_ANALYTICS}?from=${daysFromNow(-400)}&to=${daysFromNow(0)}`);
  expect([long.status, long.body.error.code]).toEqual([422, 'validation_failed']);
});

const EMPTY = 'caching/flush_namespace';
const EMPTY_FN = 'flush_namespace';

proves(EMPTY, 'the_replies_of_one_team_are_forgotten_and_no_others', async (page) => {
  test.setTimeout(180_000);
  const { team_id, user_id } = people().org_admin;
  const admin = await asAdmin();
  const by = await asOrgAdmin();
  const own = await makeKey(by, 'flush-own');
  const other = await makeKey(by, 'flush-other', { team_id: people().second_team, owner: { user_id } });
  const model = await makeModel(admin, 'flush-model');
  await keepReplies(admin, model.group, { enabled: true });
  const long = await makeModel(admin, 'flush-long', await standIn(chatAnswer('x'.repeat(300_000))));
  await keepReplies(admin, long.group, { enabled: true });
  await settled();
  let longer = 0;
  /** The gateway holds one MiB of replies in its own memory, which a flush leaves until they expire. After
   * these of the other team those before them are kept in Redis alone. */
  const pushedOut = async () => {
    for (let n = 0; n < 6; n += 1) {
      longer += 1;
      const asks = { model: long.name, messages: [{ role: 'user', content: `long ${longer}` }] };
      expect((await call(other.secret, '/v1/chat/completions', asks)).status).toBe(200);
    }
  };
  /** Whether the request with `secret` was answered from the cache. */
  const hits = async (secret: string): Promise<boolean> => {
    const before = await timesAsked(model.provider);
    const reply = await chat(secret, model.name);
    expect(reply.status).toBe(200);
    const asked = (await timesAsked(model.provider)) - before;
    expect((await logged(reply))['cache_hit']).toBe(asked === 0);
    return asked === 0;
  };
  for (const { secret } of [own, other]) {
    expect(await hits(secret)).toBe(false);
    await fromCache(model.provider, () => chat(secret, model.name));
    expect(await hits(secret)).toBe(true);
  }

  await signIn(page, people().admin);
  const section = await openFresh(page, CACHING, EMPTY_FN);
  const form = formOf(section, 'flush');
  const flushed = async () =>
    (await rows('audit_log', { action: 'cache.namespace_flushed' })).filter(({ target_id }) =>
      [team_id, uuid(team_id)].includes(String(target_id)),
    ).length;
  const before = await flushed();
  await field(form, text('fields.namespace')).fill('no-team');
  const wrong = await press(form, 'flush');
  expect([wrong.status, wrong.body.error.code]).toEqual([400, 'invalid_request']);
  await saysWhy(form, wrong.body.error.message);
  expect(await hits(own.secret)).toBe(true);
  expect(await flushed()).toBe(before);

  // Redis alone answers both teams still, so that it is the flush which one of them is asked again after.
  await pushedOut();
  for (const { secret } of [own, other]) expect(await hits(secret)).toBe(true);
  await pushedOut();
  await field(form, text('fields.namespace')).fill(team_id);
  const said = await pressed(form, 'flush');
  expect(said).toMatchObject({ namespace: team_id, replayed: false });
  expect(said.removed).toBeGreaterThan(0);
  expect(await shownIn(form)).toMatchObject({ Removed: String(said.removed), Replayed: text('kit.no') });
  expect(await flushed()).toBe(before + 1);
  expect(await hits(other.secret)).toBe(true);
  expect(await hits(own.secret)).toBe(false);
  await fromCache(model.provider, () => chat(own.secret, model.name));

  await denied(['platform_viewer', 'org_admin', ...OUTSIDERS], [['POST', FLUSH, { body: { namespace: team_id } }]]);
  expect(await hits(own.secret)).toBe(true);
  for (const who of ['platform_viewer', 'org_admin'] as const) {
    await enter(page, who);
    await noSection(page, CACHING, EMPTY_FN);
  }
});

const REDIS = 'caching/redis_status';
const REDIS_FN = 'redis_status';

proves(REDIS, 'the_state_and_the_contents_are_what_the_gateway_says', async (page) => {
  const digits = (value: string | undefined) => value?.replace(/\D/g, '');
  const shows = async () => {
    const answered = (path: string) => page.waitForResponse((reply) => new URL(reply.url()).pathname === path);
    const [ping, info, section] = await Promise.all([
      answered('/admin/v1/cache/ping'),
      answered('/admin/v1/cache/info'),
      openFresh(page, CACHING, REDIS_FN),
    ]);
    const [state, contents] = [await ping.json(), await info.json()];
    const connection = await shownIn(blockOf(section, 'cache/ping'));
    expect(connection['Status']?.toLowerCase()).toBe(state.status);
    expect(digits(connection['Latency (µs)'])).toBe(String(state.latency_us));
    const held = await shownIn(blockOf(section, 'cache/info'));
    for (const [label, name] of [
      ['Keyspace keys', 'keyspace_keys'],
      ['Used memory bytes', 'used_memory_bytes'],
      ['Keyspace hits', 'keyspace_hits'],
      ['Keyspace misses', 'keyspace_misses'],
    ] as const) {
      expect([label, digits(held[label])]).toEqual([label, String(contents[name])]);
    }
    return contents;
  };
  await signIn(page, people().admin);
  const before = await shows();
  expect(before.used_memory_bytes).toBeGreaterThan(0);
  // Redis itself counts as many keys, when none comes or goes between the two looks.
  await expect
    .poll(async () => {
      const [keys, told] = [await redisKeys(), await done(page.request, 'GET', '/admin/v1/cache/info')];
      return keys > 0 && told.keyspace_keys === keys;
    })
    .toBe(true);
  // The gateway itself reads there, so the counts go on.
  await settled();
  const after = await shows();
  expect(after.keyspace_hits + after.keyspace_misses).toBeGreaterThanOrEqual(before.keyspace_hits + before.keyspace_misses);
  await enter(page, 'platform_viewer');
  await shows();
});

proves(REDIS, 'only_the_whole_gateway_reads_the_state_of_its_cache', async (page) => {
  test.setTimeout(120_000);
  await denied(
    ['org_admin', ...OUTSIDERS],
    [
      ['GET', '/admin/v1/cache/ping'],
      ['GET', '/admin/v1/cache/info'],
    ],
  );
  await signIn(page, people().org_admin);
  await noSection(page, CACHING, REDIS_FN);
});

// The versions of the catalog come last: while another one is active, every request is priced by it.
const CATALOG = '/admin/v1/catalog-versions';
const REFRESH = `${CATALOG}:refresh`;
const VERSIONS = 'cost-tracking/catalog_versions_activate_rollback';
const VERSIONS_FN = 'catalog_versions_activate_rollback';
const SOURCE = 'models-and-endpoints/catalog_source_and_reload';
const SOURCE_FN = 'catalog_source_and_reload';

const PRICED = 'gpt-4o-mini';
/** What a request of `chatAnswer` for it costs by the catalog the gateway comes with. */
const PRICED_FIRST = 1000 * 0.00000015 + 100 * 0.0000006;

/** The versions of the catalog as they are stored, without the documents themselves. */
const storedVersions = async (holding: Row = {}): Promise<Row[]> =>
  (await rows('catalog_versions', holding))
    .map(({ content_gz: _document, load_report: _report, ...rest }) => rest)
    .sort((one, other) => String(one['id']).localeCompare(String(other['id'])));

/** The one version that requests are priced by. */
async function activePrices(): Promise<Row> {
  const [only, ...more] = await storedVersions({ doc_kind: 'price_catalog', is_active: true });
  expect(more).toEqual([]);
  if (only === undefined) throw new Error('no version of the prices is active');
  return only;
}

/** Where the gateway fetches its catalog. It was asked once, when the gateway started, and had none to give. */
function catalogSource(): { url: string } & Pick<StandIn, 'asked' | 'answers'> {
  const { desk, catalog_source: source } = people() as ReturnType<typeof people> & { catalog_source: { id: number; url: string } };
  const tell = async (what: string, body: unknown) => {
    const reply = await fetch(`${desk}/stand-ins/${source.id}/${what}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    });
    if (!reply.ok) throw new Error(`the source of the catalog: ${reply.status} ${await reply.text()}`);
    return reply.json();
  };
  return { url: source.url, asked: () => tell('asked', {}), answers: (...answers) => tell('answers', answers) };
}

/** What of the catalog the gateway does not price by, which is most of it. */
const NO_PRICE = /^(source|supports_|supported_|comment|metadata|tpm|rpm)/;

/** The catalog the gateway comes with, in which a token `PRICED` reads costs `input`. */
function catalogWith(input: number): Record<string, Row> {
  const file = new URL('../../crates/infra-catalog/data/model_prices_and_context_window.json', import.meta.url);
  const all = JSON.parse(readFileSync(file, 'utf8')) as Record<string, Row>;
  const entries = Object.entries(all).map(([name, entry]): [string, Row] => [
    name,
    Object.fromEntries(Object.entries(entry).filter(([key]) => !NO_PRICE.test(key))),
  ]);
  return { ...Object.fromEntries(entries), [PRICED]: { ...all[PRICED], input_cost_per_token: input } };
}

/** Whether the list in `block` says that row `id` is the active one. */
async function saysActive(block: Locator, id: string): Promise<string | undefined> {
  await turnToRow(block, id);
  return Object.entries(await cellsOf(block, id)).find(([head]) => /\bactive$/i.test(head))?.[1];
}

proves(VERSIONS, 'a_version_with_none_before_it_cannot_be_rolled_back', async (page) => {
  test.setTimeout(150_000);
  const admin = await asAdmin();
  const first = await activePrices();
  const id = ulid(String(first['id']));
  expect(await storedVersions({ doc_kind: 'price_catalog' })).toEqual([first]);
  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, VERSIONS_FN);
  const list = blockOf(section, 'catalog-versions');
  const refusal = await written(page, () => act(list, 'rollback', id));
  expect([refusal.status, refusal.sent]).toEqual([409, { doc_kind: 'price_catalog' }]);
  const alert = section.getByRole('alert').first();
  await expect(alert).toBeVisible();
  // Nothing has changed: there was no version before this one.
  await lacking('D55', /This item changed since you opened it/, () =>
    expect(alert).not.toContainText(text('shell.conflict'), { timeout: 3_000 }),
  );

  const body = { doc_kind: 'price_catalog' };
  const unknown = `${CATALOG}/${ulid(randomUUID())}`;
  await refused(admin, 'GET', unknown, 404, 'not_found');
  await refused(admin, 'POST', `${unknown}/activate`, 404, 'not_found', { body });
  await refused(admin, 'POST', `${CATALOG}/${id}/activate`, 400, 'invalid_request', { body: { doc_kind: 'prices' } });
  const mistaken = await send(admin, 'POST', `${CATALOG}/${id}/activate`, { body: { doc_kind: 'beta_headers' } });
  expect([mistaken.status, fieldsOf(mistaken.body)]).toEqual([422, ['doc_kind']]);
  const writes: Try[] = [
    ['POST', `${CATALOG}/${id}/activate`, { body }],
    ['POST', `${CATALOG}/${id}/rollback`, { body }],
    ['POST', REFRESH],
  ];
  await denied(['platform_viewer'], writes);
  await denied(['org_admin', ...OUTSIDERS], [['GET', CATALOG], ['GET', `${CATALOG}/${id}`], ...writes]);
  expect(await storedVersions({ doc_kind: 'price_catalog' })).toEqual([first]);

  await enter(page, 'platform_viewer');
  for (const [at, fn] of [
    [COSTS, VERSIONS_FN],
    [MODELS, SOURCE_FN],
  ] as const) {
    // To who only reads, the section is the list alone.
    const read = await openFresh(page, at, fn);
    await turnToRow(read, id);
    await expect(rowButton(read, text('kit.actions'), id)).toHaveCount(0);
    await expect(read.getByRole('button', { name: text('actions.refresh'), exact: true })).toHaveCount(0);
  }
  await enter(page, 'org_admin');
  await noSection(page, COSTS, VERSIONS_FN);
  await noSection(page, MODELS, SOURCE_FN);
});

proves(SOURCE, 'a_catalog_that_is_fetched_prices_the_next_request_and_a_failure_changes_nothing', async (page) => {
  // The whole catalog is fetched, stored and read again, for each of two prices.
  test.setTimeout(300_000);
  const source = catalogSource();
  const { secret } = await makeKey(await asOrgAdmin(), 'catalog-key');
  const model = await makeModel(await asAdmin(), 'catalog-model', undefined, { upstream_model: PRICED });
  await chatIs(secret, model.name, 200);
  const first = await activePrices();
  const cheap = await priced(secret, model.name);
  expect([cheap['catalog_version_id'], Number(cheap['cost'])]).toEqual([first['id'], expect.closeTo(PRICED_FIRST, 10)]);

  await signIn(page, people().admin);
  const section = await openFresh(page, MODELS, SOURCE_FN);
  const list = blockOf(section, 'catalog-versions');
  const refresh = blockOf(section, 'refresh.catalog-versions/refresh');
  /** The button is pressed; how often the source was asked for it. */
  const fetched = async (): Promise<Written & { asked: number }> => {
    const before = await timesAsked(source);
    const said = await press(refresh, 'refresh');
    return { ...said, asked: (await timesAsked(source)) - before };
  };
  const fails = async () => {
    const before = await storedVersions();
    const { status, body, asked } = await fetched();
    expect([status, body.error.code, asked]).toEqual([502, 'upstream_unavailable', 1]);
    await saysWhy(refresh, body.error.message);
    expect(await storedVersions()).toEqual(before);
  };
  await source.answers({ status: 404, text: 'nothing here' });
  await fails();

  await source.answers({ json: catalogWith(0.00001) });
  const { status, body, asked } = await fetched();
  expect([status, body.outcome, asked]).toEqual([200, 'activated', 1]);
  await expect(refresh).toContainText(/activated/i);
  const second = await activePrices();
  expect(second).toMatchObject({ id: uuid(body.id), source: 'remote', source_url: new URL(source.url).href });
  expect(second['content_sha256']).not.toBe(first['content_sha256']);
  expect(await storedVersions({ id: String(first['id']) })).toEqual([{ ...first, is_active: false }]);
  const dear = await priced(secret, model.name);
  expect([dear['catalog_version_id'], Number(dear['cost'])]).toEqual([second['id'], expect.closeTo(1000 * 0.00001 + 100 * 0.0000006, 10)]);
  expect(await row('spend_events', { event_id: String(cheap['event_id']) })).toEqual(cheap);

  // The same document once more is no version, and one that is none is refused.
  const before = await storedVersions();
  const same = await fetched();
  expect([same.status, same.body, same.asked]).toEqual([200, { outcome: 'unchanged', id: null }, 1]);
  await expect(refresh).toContainText(/unchanged/i);
  expect(await storedVersions()).toEqual(before);
  await source.answers({ json: { [PRICED]: catalogWith(0)[PRICED] } });
  await fails();
  expect((await priced(secret, model.name))['catalog_version_id']).toBe(second['id']);

  await openFresh(page, MODELS, SOURCE_FN);
  for (const kind of ['beta_headers', 'price_catalog']) {
    const listed = await everyRow(list, CATALOG, () => filterBy(list, 'doc_kind', kind));
    expect([kind, listed.sort()]).toEqual([kind, idsOf(await storedVersions({ doc_kind: kind }))]);
  }
  await rowShows(list, body.id, 'remote', source.url, String(second['entry_count']));
  expect(await saysActive(list, body.id)).toBe(text('kit.yes'));
  expect(await saysActive(list, ulid(String(first['id'])))).toBe(text('kit.no'));

  const section2 = await openFresh(page, COSTS, VERSIONS_FN);
  await acted(blockOf(section2, 'catalog-versions'), 'rollback', body.id);
  expect((await activePrices())['id']).toBe(first['id']);
  const again = await priced(secret, model.name);
  expect([again['catalog_version_id'], Number(again['cost'])]).toEqual([first['id'], expect.closeTo(PRICED_FIRST, 10)]);
});

proves(VERSIONS, 'the_version_that_is_active_prices_requests', async (page) => {
  // A catalog is fetched, and each of three changes of the active one is followed by a request.
  test.setTimeout(300_000);
  const admin = await asAdmin();
  const { secret } = await makeKey(await asOrgAdmin(), 'versions-key');
  const model = await makeModel(admin, 'versions-model', undefined, { upstream_model: PRICED });
  await chatIs(secret, model.name, 200);
  const first = String((await activePrices())['id']);
  await catalogSource().answers({ json: catalogWith(0.00002) });
  const { id: newest } = await done(admin, 'POST', REFRESH);
  /** Requests are priced by `version` from now on, and it alone is active. */
  const goesBy = async (version: string, cost: number) => {
    expect((await activePrices())['id']).toBe(version);
    const event = await priced(secret, model.name);
    expect([event['catalog_version_id'], Number(event['cost'])]).toEqual([version, expect.closeTo(cost, 10)]);
  };
  const dear = 1000 * 0.00002 + 100 * 0.0000006;
  await goesBy(uuid(newest), dear);

  await signIn(page, people().admin);
  const list = blockOf(await openFresh(page, COSTS, VERSIONS_FN), 'catalog-versions');
  const since = Date.now();
  await acted(list, 'activate', ulid(first), false);
  expect(Date.parse(String((await activePrices())['activated_at']))).toBeGreaterThan(since - 60_000);
  await goesBy(first, PRICED_FIRST);
  await openFresh(page, COSTS, VERSIONS_FN);
  expect([await saysActive(list, ulid(first)), await saysActive(list, newest)]).toEqual([text('kit.yes'), text('kit.no')]);
  await acted(list, 'activate', newest, false);
  await goesBy(uuid(newest), dear);
  await openFresh(page, COSTS, VERSIONS_FN);
  await acted(list, 'rollback', newest);
  await goesBy(first, PRICED_FIRST);

  // Only the version that is active can be rolled back.
  await openFresh(page, COSTS, VERSIONS_FN);
  await turnToRow(list, newest);
  await rowButton(list, text('kit.actions'), newest).click();
  await expect(list.getByRole('menuitem', { name: new RegExp(`^${text('actions.activate')} `) })).toBeVisible();
  await lacking('D86', /Received:\s+1/, () =>
    expect(list.getByRole('menuitem', { name: new RegExp(`^${text('actions.rollback')} `) })).toHaveCount(0, { timeout: 3_000 }),
  );
  const before = await storedVersions();
  await refused(admin, 'POST', `${CATALOG}/${newest}/rollback`, 409, 'version_conflict', { body: { doc_kind: 'price_catalog' } });
  expect(await storedVersions()).toEqual(before);
});
