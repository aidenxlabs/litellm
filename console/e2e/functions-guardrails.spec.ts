import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  banning,
  call,
  chat,
  chatAnswer,
  done,
  everyItem,
  idsOf,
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
  standIn,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Answer, Model, Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { signIn } from './support/login';
import {
  act,
  blockOf,
  cardFigures,
  choose,
  directoryOf,
  everyRow,
  formOf,
  openRow,
  openSection,
  openedRow,
  rowAction,
  rowButton,
  signOut,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';

const INSTANCES = 'guardrails/instance_crud';
const DRIVERS = 'guardrails/provider_param_schema';
const TRIALS = 'guardrails/test_apply';
const RULES = 'guardrails/cel_rule_test';
const WORDS = 'guardrails/blocked_words_validate';
const REVIEWS = 'guardrails/submissions_approve_reject';
const TRANSCRIPTS = 'guardrails/realtime_test';
const VERSIONS = 'policies/policy_versions_draft_publish_archive';
const ATTACHMENTS = 'policies/attachments_and_impact_estimate';
const PREVIEWS = 'policies/resolve_and_pipeline_test';
const TEMPLATES = 'policies/templates_enrich_suggest_test';
const PROMPT_VERSIONS = 'prompts/crud_versions_environments';
const CONVERSIONS = 'prompts/dotprompt_convert';
const SOURCES = 'prompts/external_source_sync_status';

const GUARDRAILS = '/admin/v1/guardrails';
const CONSENTS = '/admin/v1/plugin-consents';
const LISTS = '/admin/v1/content-filter-lists';
const POLICIES = '/admin/v1/policies';
const ATTACHED = '/admin/v1/policy-attachments';
const PATTERNS = '/admin/v1/policy-templates';
const PROMPTS = '/admin/v1/prompts';

/** The section of `fn`, `<page>/<function>`, on its page as it is read anew. */
async function opened(page: Page, fn: string): Promise<Locator> {
  const [id = '', name = ''] = fn.split('/');
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, name);
}

const button = (place: Locator, key: string): Locator => place.getByRole('button', { name: text(key), exact: true });

/** Sends `body` by the form of `action` in `place`; the form, which says what came of it. */
async function sends(place: Locator, action: string, body: unknown): Promise<Locator> {
  const form = formOf(place, action);
  await form.getByLabel(text('fields.body'), { exact: true }).fill(JSON.stringify(body));
  await button(form, `actions.${action}`).click();
  return form;
}

/** The panel in which an entry of the list in `place` is made: openCreate takes the first list of a section. */
async function creating(place: Locator): Promise<Locator> {
  await button(place, 'actions.create').first().click();
  return place.getByRole('group', { name: text('actions.create'), exact: true });
}

/** What `place` says of one thing, value by value. */
async function told(place: Locator): Promise<Record<string, string>> {
  return Object.fromEntries((await cardFigures(place)).map(({ column, value }) => [column, value]));
}

const tells = (place: Locator, what: Record<string, string>): Promise<void> => expect.poll(() => told(place)).toMatchObject(what);

/** A failure is said in `place`, with its `code` and the `field` it is about. */
async function says(place: Locator, code: string, field?: string): Promise<void> {
  const alert = place.getByRole('alert');
  await expect(alert).toContainText(code);
  if (field !== undefined) await expect(alert.getByRole('listitem').filter({ hasText: field })).toHaveCount(1);
}

/** Every 409 is said to be a change by somebody else: what is due is the `code` the gateway gave. */
const saysConflict = (place: Locator, code: string): Promise<void> =>
  lacking('D55', /This item changed since/, () => expect(place.getByRole('alert')).toContainText(code, { timeout: 3_000 }));

/** Reads the one list of `section` again: the button is beside the title of the page. */
const readAgain = (section: Locator): Promise<void> =>
  button(section.page().locator('.title-actions'), 'actions.reload').filter({ visible: true }).first().click();

/** The ids of the rows that are shown of the list in `place`. */
const idsShown = (place: Locator): Promise<string[]> =>
  place
    .getByRole('table')
    .getByRole('button', { name: new RegExp(`^${text('actions.details')} `) })
    .evaluateAll((buttons) => buttons.map((one) => one.getAttribute('aria-label')?.split(' ').at(-1) ?? ''));

/** The ids of every row of the list in `place`, page after page; everyRow reads only the lists that answer `items`. */
async function allIds(place: Locator): Promise<string[]> {
  await expect(rowButton(place, text('actions.details'), '\\S+').first()).toBeVisible();
  const ids = await idsShown(place);
  const next = button(place, 'kit.nextPage');
  let shown = ids;
  while ((await next.count()) > 0 && (await next.isEnabled())) {
    const before = shown;
    await next.click();
    await expect
      .poll(async () => {
        shown = await idsShown(place);
        return shown.length > 0 && shown.join() !== before.join();
      })
      .toBe(true);
    ids.push(...shown);
  }
  return ids;
}

const UUID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const TIME = /^\d{4}-\d\d-\d\dT\d\d:\d\d/;

/** A value of the database or of the management API, in the one way both can be written. */
function plainly(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(plainly);
  if (typeof value !== 'string') return value ?? null;
  if (UUID.test(value)) return ulid(value);
  return TIME.test(value) ? Date.parse(value) : value;
}

/** Whatever `said` tells that the row `held` has a column for is what is in that column; `named` are the
 * columns that have another name there. */
function agrees(said: Row, held: Row, named: Readonly<Record<string, string>> = {}): void {
  const columns = Object.keys(said).filter((name) => (named[name] ?? name) in held);
  expect(columns.length).toBeGreaterThan(3);
  for (const name of columns) expect(plainly(said[name]), name).toEqual(plainly(held[named[name] ?? name]));
}

const ask = (secret: string, model: string, words: string) => chat(secret, model, { messages: [{ role: 'user', content: words }] });

/** Once what was changed is in effect, a chat that says `words` is answered with `status`; one that is refused
 * by `code` does not get to the provider. */
async function judged(secret: string, model: Model, words: string, status: number, code?: string): Promise<void> {
  await settled();
  await expect
    .poll(async () => {
      const reply = await ask(secret, model.name, words);
      return [reply.status, reply.body?.error?.code];
    })
    .toEqual([status, code]);
  if (code === undefined) return;
  const before = (await model.provider.asked()).length;
  expect((await ask(secret, model.name, words)).status).toBe(status);
  expect((await model.provider.asked()).length, 'a refused chat got to the provider').toBe(before);
}

/** `who` cannot open the page `id`, and finds nothing in the list at `path`. */
async function keptOut(page: Page, who: Credentials, id: string, path: string): Promise<void> {
  await signIn(page, who);
  await page.goto(consoleUrl(`/${id}`));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
  const { items, data } = await done(page.request, 'GET', path);
  expect(items ?? data).toEqual([]);
  await signOut(page);
}

/** The page of `fn` is open to whoever is signed in, but does not offer them its section. */
async function withheld(page: Page, fn: string): Promise<void> {
  const [id = '', name = ''] = fn.split('/');
  await page.goto(consoleUrl(`/${id}`));
  await expect(directoryOf(page)).toBeVisible();
  await expect(directoryOf(page).getByRole('link', { name: text(`pages.${id}.${name}`), exact: true })).toHaveCount(0);
}

const makeGuardrail = async (as: APIRequestContext, body: Row): Promise<string> => (await done(as, 'POST', GUARDRAILS, { body })).id;

const consentTo = (id: string, more: Row = {}): Row => ({
  org_id: people().org_admin.org_id,
  target_kind: 'guardrail',
  target_id: id,
  data_categories: ['content'],
  ...more,
});

/** Adds `names` to what `list` of the team of `org_admin` allows its keys; what it returns takes them away again. */
async function teamAllows(admin: APIRequestContext, list: 'allowed_prompts' | 'allowed_tags', ...names: string[]): Promise<() => Promise<void>> {
  const path = `/admin/v1/teams/${people().org_admin.team_id}`;
  const set = async (entries: string[]): Promise<void> => {
    const { version } = await done(admin, 'GET', path);
    await done(admin, 'PATCH', path, { version, body: { [list]: entries } });
  };
  const before: string[] = (await done(admin, 'GET', path))[list];
  await set([...before, ...names]);
  return () => set(before);
}

/** A key of the administrator of the organization: who is not in a team holds no key of it. */
const ownKey = async (name: string, more: Row = {}) => makeKey(await sessionOf(people().org_admin), name, more);

const guardrailRow = (id: string): Promise<Row> => row('guardrail_configs', { id: uuid(id) });

/** How many rows a trial could have left behind. */
const stored = (): Promise<number[]> =>
  Promise.all(['guardrail_configs', 'guardrail_results', 'billing_operations'].map(async (table) => (await rows(table)).length));

proves(INSTANCES, 'a_guardrail_judges_the_calls_of_an_organization_that_consents', async (page) => {
  // Six times a change has to get to the gateway before the next chat.
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { org_id } = people().org_admin;
  const model = await makeModel(admin, 'gr-crud');
  const { secret } = await ownKey('gr-crud');
  await judged(secret, model, 'some marzipan please', 200);

  let section = await opened(page, INSTANCES);
  let form = await sends(await creating(blockOf(section, 'guardrails')), 'create', banning('gr-crud', 'marzipan'));
  await tells(form, { Name: 'gr-crud', Status: 'active', Version: '1' });
  const held = await row('guardrail_configs', { name: 'gr-crud' });
  expect(held).toMatchObject({
    driver: 'banned_keywords',
    modes: ['pre_call'],
    params: { keywords: ['marzipan'] },
    default_on: true,
    enforced: false,
    owner_org: null,
    status: 'active',
    version: 1,
  });
  const id = ulid(String(held['id']));
  agrees(await done(admin, 'GET', `${GUARDRAILS}/${id}`), held);
  // It would judge the chats of every case after this one.
  try {
    // A guardrail of the platform is not for an organization that did not consent.
    await judged(secret, model, 'some marzipan please', 200);

    form = formOf(await creating(blockOf(section, 'plugin-consents')), 'create');
    await form.getByLabel(text('fields.org_id'), { exact: true }).fill(org_id);
    await form.getByLabel(text('fields.target_kind'), { exact: true }).selectOption('guardrail');
    await form.getByLabel(text('fields.target_id'), { exact: true }).fill(id);
    await form.getByRole('checkbox', { name: text('options.data_categories.content'), exact: true }).check();
    await button(form, 'actions.create').click();
    const consent = { org_id: uuid(org_id), target_id: uuid(id) };
    await expect.poll(async () => (await rows('plugin_consents', consent)).length).toBe(1);
    expect(await row('plugin_consents', consent)).toMatchObject({ target_kind: 'guardrail', data_categories: ['content'] });
    await judged(secret, model, 'some marzipan please', 400, 'content_policy_violation');
    await judged(secret, model, 'some nougat please', 200);

    section = await opened(page, INSTANCES);
    const panel = await openRow(blockOf(section, 'guardrails'), id);
    await tells(panel, { Name: 'gr-crud', Driver: 'banned_keywords', 'Default on': 'Yes', Status: 'active', Version: '1' });
    expect(await guardrailRow(id)).toEqual(held);
    // In a window of this width the panel lies over the page, and the menus of the consents are below it.
    await button(panel, 'actions.close').click();
    await act(blockOf(section, 'plugin-consents'), 'delete', `${id} ${org_id}`);
    await expect.poll(() => rows('plugin_consents', consent)).toEqual([]);
    await judged(secret, model, 'some marzipan please', 200);

    await done(admin, 'PUT', CONSENTS, { body: consentTo(id) });
    await judged(secret, model, 'some marzipan please', 400, 'content_policy_violation');
    section = await opened(page, INSTANCES);
    await act(blockOf(section, 'guardrails'), 'delete', id);
    await expect.poll(() => rows('guardrail_configs', { id: uuid(id) })).toEqual([]);
  } finally {
    if ((await rows('guardrail_configs', { id: uuid(id) })).length > 0) await done(admin, 'DELETE', `${GUARDRAILS}/${id}`);
  }
  await judged(secret, model, 'some marzipan please', 200);
  await refused(admin, 'GET', `${GUARDRAILS}/${id}`, 404, 'not_found');
  await refused(admin, 'DELETE', `${GUARDRAILS}/${id}`, 404, 'not_found');
});

proves(INSTANCES, 'an_enforced_guardrail_stops_an_organization_that_did_not_consent', async (page) => {
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'gr-enforced');
  const { secret } = await ownKey('gr-enforced');
  await judged(secret, model, 'some licorice please', 200);
  const section = await opened(page, INSTANCES);
  const form = await sends(await creating(blockOf(section, 'guardrails')), 'create', banning('gr-enforced', 'licorice', { enforced: true }));
  await tells(form, { Name: 'gr-enforced', Enforced: 'Yes' });
  const id = ulid(String((await row('guardrail_configs', { name: 'gr-enforced' }))['id']));
  // It stops every organization for as long as it is there.
  try {
    await judged(secret, model, 'some toffee please', 403, 'guardrail_consent_required');
    await done(admin, 'PUT', CONSENTS, { body: consentTo(id) });
    await judged(secret, model, 'some licorice please', 400, 'content_policy_violation');
    await judged(secret, model, 'some toffee please', 200);
    await act(blockOf(await opened(page, INSTANCES), 'guardrails'), 'delete', id);
    await expect.poll(() => rows('guardrail_configs', { id: uuid(id) })).toEqual([]);
  } finally {
    if ((await rows('guardrail_configs', { id: uuid(id) })).length > 0) await done(admin, 'DELETE', `${GUARDRAILS}/${id}`);
  }
  await judged(secret, model, 'some licorice please', 200);
});

proves(INSTANCES, 'the_administrator_of_an_organization_makes_one_that_waits_for_review', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  const model = await makeModel(await sessionOf(people().admin), 'gr-own');
  await signIn(page, people().org_admin);
  const { secret } = await makeKey(page.request, 'gr-own');
  const list = blockOf(await opened(page, INSTANCES), 'guardrails');
  const form = await sends(await creating(list), 'create', banning('gr-own', 'fudge', { owner_org: org_id }));
  await tells(form, { Name: 'gr-own', Status: 'pending_review' });
  const held = await row('guardrail_configs', { name: 'gr-own' });
  expect(held).toMatchObject({ owner_org: uuid(org_id), status: 'pending_review', version: 1 });
  await judged(secret, model, 'some fudge please', 200);

  const id = ulid(String(held['id']));
  await act(blockOf(await opened(page, INSTANCES), 'guardrails'), 'delete', id);
  await expect.poll(() => rows('guardrail_configs', { id: uuid(id) })).toEqual([]);
  await unchanged('guardrail_configs', {}, () => refused(page.request, 'POST', GUARDRAILS, 404, 'not_found', { body: banning('gr-everywhere', 'fudge') }));
});

proves(INSTANCES, 'everyone_lists_the_guardrails_they_may_see', async (page) => {
  // Fifty-five are made for a second page, and three people turn the pages.
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const made: string[] = [];
  for (let n = 0; n < 55; n += 1) {
    const owner_org = n % 2 === 0 ? people().org_admin.org_id : n % 3 === 0 ? people().other_org.org_id : null;
    made.push(await makeGuardrail(admin, banning(`gr-listed-${n}`, 'nothing says this', { owner_org, default_on: false })));
  }
  const due = async (holding: Row = {}) => (await rows('guardrail_configs', holding)).map(({ id }) => ulid(String(id))).sort();
  const everything = await due();
  expect(everything.length).toBeGreaterThanOrEqual(55);

  const seen: [Credentials, string[], boolean][] = [
    [people().admin, everything, true],
    [people().platform_viewer, everything, false],
    [people().org_admin, await due({ owner_org: uuid(people().org_admin.org_id) }), true],
  ];
  for (const [who, ids, writes] of seen) {
    await signIn(page, who);
    const section = await opened(page, INSTANCES);
    const list = blockOf(section, 'guardrails');
    expect((await allIds(list)).sort(), who.email).toEqual(ids);
    await expect(button(list, 'actions.create')).toHaveCount(writes ? 1 : 0);
    await expect(button(blockOf(section, 'plugin-consents'), 'actions.create')).toHaveCount(writes ? 1 : 0);
    const last = (await idsShown(list)).at(-1) ?? '';
    await expect(rowButton(list, text('kit.actions'), last)).toHaveCount(writes ? 1 : 0);
    await signOut(page);
  }
  for (const who of [people().member, people().team_admin, people().billing_admin]) await keptOut(page, who, 'guardrails', GUARDRAILS);
  for (const id of made) await done(admin, 'DELETE', `${GUARDRAILS}/${id}`);
});

proves(INSTANCES, 'what_is_refused_leaves_every_guardrail_and_consent_as_it_was', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const id = await makeGuardrail(admin, banning('gr-kept', 'nothing says this', { default_on: false }));
  const own = await makeGuardrail(admin, banning('gr-kept-own', 'nothing says this', { default_on: false, owner_org: people().org_admin.org_id }));
  const list = blockOf(await opened(page, INSTANCES), 'guardrails');
  const panel = await creating(list);
  await unchanged('guardrail_configs', {}, async () => {
    await says(await sends(panel, 'create', banning('gr-unknown', 'x', { driver: 'no_such_driver' })), 'unknown_driver', 'driver');
    await saysConflict(await sends(panel, 'create', banning('gr-kept', 'x')), 'changed_or_name_taken');
    await refused(admin, 'POST', GUARDRAILS, 422, 'unknown_driver', { body: banning('gr-unknown', 'x', { driver: 'no_such_driver' }) });
    await refused(admin, 'POST', GUARDRAILS, 409, 'changed_or_name_taken', { body: banning('gr-kept', 'x') });
    const viewer = await sessionOf(people().platform_viewer);
    await refused(viewer, 'POST', GUARDRAILS, 403, 'forbidden', { body: banning('gr-viewer', 'x') });
    await refused(viewer, 'DELETE', `${GUARDRAILS}/${id}`, 403, 'forbidden');
    const member = await sessionOf(people().member);
    await refused(member, 'POST', GUARDRAILS, 404, 'not_found', { body: banning('gr-member', 'x') });
    await refused(member, 'DELETE', `${GUARDRAILS}/${id}`, 404, 'not_found');
  });
  await unchanged('plugin_consents', {}, async () => {
    await refused(admin, 'PUT', CONSENTS, 422, 'invalid_data_categories', { body: consentTo(id, { data_categories: [] }) });
    // Only what belongs to the platform needs the consent of an organization.
    await refused(admin, 'PUT', CONSENTS, 404, 'not_found', { body: consentTo(own) });
    await refused(await sessionOf(people().platform_viewer), 'PUT', CONSENTS, 403, 'forbidden', { body: consentTo(id) });
    await refused(await sessionOf(people().member), 'PUT', CONSENTS, 404, 'not_found', { body: consentTo(id) });
  });
  for (const one of [id, own]) await done(admin, 'DELETE', `${GUARDRAILS}/${one}`);
});

proves(DRIVERS, 'every_driver_is_shown_as_the_gateway_lists_it', async (page) => {
  test.setTimeout(120_000);
  const { admin, platform_viewer, org_admin } = people();
  for (const who of [admin, platform_viewer, org_admin]) {
    await signIn(page, who);
    const section = await opened(page, DRIVERS);
    const { data } = await done(page.request, 'GET', '/admin/v1/guardrail-drivers');
    const drivers = data as { name: string; registered: boolean; default_api_base?: string | null; data_categories: string[] }[];
    expect(drivers.map(({ name }) => name)).toContain('banned_keywords');
    // It is to tell what each of them is set up with (design, lines 5517 and 7308).
    await lacking('D217', /Received: +\[.*"default_api_base"/, async () =>
      expect(Object.keys(drivers[0] ?? {})).toEqual(expect.arrayContaining([expect.stringMatching(/schema|param/)])),
    );
    expect((await allIds(section)).sort()).toEqual(drivers.map(({ name }) => name).sort());
    if (who === admin) {
      const shown = drivers.slice(-(await idsShown(section)).length);
      const due = shown.flatMap(({ name, registered, default_api_base, data_categories }) => [
        { row: [name], column: 'Registered', value: registered ? 'Yes' : 'No' },
        { row: [name], column: 'Default API base', value: default_api_base ?? '' },
        { row: [name], column: 'Data categories', value: data_categories.join(', ') || text('kit.none') },
      ]);
      expect(await tableFigures(section.getByRole('table'), ['Name'])).toEqual(expect.arrayContaining(due));
    }
    await signOut(page);
  }
});

proves(DRIVERS, 'a_list_that_cannot_be_read_says_so_and_is_read_again', async (page) => {
  await signIn(page, people().admin);
  const section = await opened(page, DRIVERS);
  const names = await allIds(section);
  // The gateway serves the page too: that it is gone is played for this one call.
  await page.route('**/admin/v1/guardrail-drivers', (route) => route.abort());
  await readAgain(section);
  await expect(section.getByRole('alert')).toBeVisible();
  await expect(section.getByText(text('table.empty'), { exact: true })).toHaveCount(0);
  await page.unroute('**/admin/v1/guardrail-drivers');
  await button(section, 'actions.retry').click();
  await expect.poll(() => allIds(section)).toEqual(names);
  await expect(section.getByRole('alert')).toHaveCount(0);
});

proves(TRIALS, 'a_draft_is_tried_and_nothing_is_stored', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'gr-trial');
  const key = await ownKey('gr-trial');
  await judged(key.secret, model, 'some praline please', 200);
  // What earlier chats leave behind is written after they are answered.
  await expect.poll(async () => (await rows('billing_operations', { key_id: uuid(key.id) })).length).toBeGreaterThan(0);
  const [configs, before] = [await rows('guardrail_configs'), await stored()];
  const draft = banning('gr-trial', 'praline');
  let form = await sends(await opened(page, TRIALS), 'test', { draft, mode: 'pre_call', texts: ['some praline please'] });
  await tells(form, { Verdict: 'block' });
  expect((await told(form))['Took ms']).toMatch(/^\d+$/);
  form = await sends(await opened(page, TRIALS), 'test', { draft, mode: 'pre_call', texts: ['some nougat please'] });
  await tells(form, { Verdict: 'allow' });
  expect((await told(form))['Took ms']).toMatch(/^\d+$/);
  await signOut(page);

  await signIn(page, people().org_admin);
  const own = { ...draft, owner_org: people().org_admin.org_id };
  form = await sends(await opened(page, TRIALS), 'test', { draft: own, mode: 'pre_call', texts: ['some praline please'] });
  await tells(form, { Verdict: 'block' });
  expect(await rows('guardrail_configs')).toEqual(configs);
  expect(await stored()).toEqual(before);
  await judged(key.secret, model, 'some praline please', 200);
});

proves(TRIALS, 'a_draft_that_cannot_run_is_refused_by_its_field', async (page) => {
  await signIn(page, people().admin);
  const draft = banning('gr-untried', 'praline');
  const section = await opened(page, TRIALS);
  const before = await stored();
  await says(await sends(section, 'test', { draft, mode: 'post_call', texts: ['praline'] }), 'mode_unsupported', 'mode');
  await says(await sends(section, 'test', { draft: { ...draft, driver: 'no_such_driver' }, mode: 'pre_call', texts: ['praline'] }), 'unknown_driver', 'driver');
  await signOut(page);
  const body = { draft, mode: 'pre_call', texts: ['praline'] };
  await signIn(page, people().platform_viewer);
  await withheld(page, TRIALS);
  await refused(page.request, 'POST', `${GUARDRAILS}/test`, 403, 'forbidden', { body });
  await refused(await sessionOf(people().member), 'POST', `${GUARDRAILS}/test`, 404, 'not_found', { body });
  expect(await stored()).toEqual(before);
});

/** Tries `draft` on `words` by the form of `fn`, which has a field for each part of the request. */
async function tries(page: Page, fn: string, draft: Row, words: string, mode?: string): Promise<Locator> {
  const form = formOf(await opened(page, fn), 'test');
  await form.getByLabel(text('fields.draft'), { exact: true }).fill(JSON.stringify(draft));
  if (mode !== undefined) await form.getByLabel(text('fields.mode'), { exact: true }).selectOption(mode);
  await form.getByRole('textbox', { name: text('fields.texts'), exact: true }).fill(words);
  await button(form, 'kit.addEntry').click();
  await button(form, 'actions.test').click();
  return form;
}

/** A guardrail whose rule is the CEL `program`. */
const ruled = (program: string, max_cost = 1_000_000): Row => ({
  name: 'gr-rule',
  driver: 'cel_rule',
  modes: ['pre_call'],
  params: { program, max_cost },
  default_on: true,
});

const NO_CARAMEL = '{"action": input.texts.exists(t, t.contains("caramel")) ? "block" : "allow"}';
const EVERY_PAIR = '{"action": input.texts.all(a, input.texts.all(b, re.match("x+", a + b))) ? "block" : "allow"}';

proves(RULES, 'a_rule_judges_the_texts_it_is_tried_on', async (page) => {
  await signIn(page, people().admin);
  const before = await stored();
  for (const [words, verdict] of [['some caramel please', 'block'], ['some nougat please', 'allow']] as const) {
    const form = await tries(page, RULES, ruled(NO_CARAMEL), words, 'pre_call');
    await tells(form, { Verdict: verdict });
    expect(Number((await told(form))['Cel cost'])).toBeGreaterThan(0);
  }
  expect(await stored()).toEqual(before);
});

proves(RULES, 'a_rule_that_costs_too_much_or_cannot_be_read_is_refused', async (page) => {
  await signIn(page, people().admin);
  const before = await stored();
  await says(await tries(page, RULES, ruled('{"action": '), 'some caramel', 'pre_call'), 'config_rejected', 'program');
  await says(await tries(page, RULES, ruled(EVERY_PAIR, 10_000_000), 'some caramel', 'pre_call'), 'config_rejected', 'program');
  await signOut(page);
  const body = { draft: ruled(NO_CARAMEL), mode: 'pre_call', texts: ['some caramel'] };
  await signIn(page, people().platform_viewer);
  await withheld(page, RULES);
  await refused(page.request, 'POST', `${GUARDRAILS}/test`, 403, 'forbidden', { body });
  await refused(await sessionOf(people().member), 'POST', `${GUARDRAILS}/test`, 404, 'not_found', { body });
  expect(await stored()).toEqual(before);
});

const GOOD_WORDS = JSON.stringify({
  blocked_words: [
    { keyword: 'alpha', action: 'BLOCK' },
    { keyword: 'beta', action: 'MASK', description: 'a letter' },
  ],
});

proves(WORDS, 'the_lists_and_what_they_hold_are_shown_to_whom_they_belong', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const make = async (name: string, owner_org: string | null): Promise<string> =>
    (await done(admin, 'POST', LISTS, { body: { owner_org, kind: 'blocked_words', name, content: GOOD_WORDS } })).id;
  const [own] = [await make('gr-words-own', org_id), await make('gr-words-other', people().other_org.org_id), await make('gr-words-all', null)];
  const due = async (holding: Row = {}) => (await rows('content_filter_lists', holding)).map(({ id }) => ulid(String(id))).sort();
  const held = await row('content_filter_lists', { id: uuid(own) });
  // Whoever checks no list has the lists alone in the section, without a title of their own.
  for (const [who, ids, checks] of [
    [people().admin, await due(), true],
    [people().platform_viewer, await due(), false],
    [people().org_admin, await due({ owner_org: uuid(org_id) }), true],
  ] as const) {
    await signIn(page, who);
    const section = await opened(page, WORDS);
    const list = checks ? blockOf(section, 'content-filter-lists') : section;
    expect((await allIds(list)).sort(), who.email).toEqual(ids);
    await tells(await openRow(list, own), {
      ID: own,
      'Owner organization': org_id,
      Kind: 'blocked_words',
      Name: 'gr-words-own',
      Sha256: String(held['sha256']),
      'Size bytes': String(GOOD_WORDS.length),
      'Content/blocked_words/0/keyword': 'alpha',
      'Content/blocked_words/1/action': 'MASK',
    });
    await signOut(page);
  }
  expect((await done(await sessionOf(people().member), 'GET', LISTS)).data).toEqual([]);
});

proves(WORDS, 'a_list_is_checked_and_not_stored', async (page) => {
  await signIn(page, people().admin);
  const section = await opened(page, WORDS);
  const bad = JSON.stringify({ blocked_words: [{ keyword: 'ok', action: 'ALLOW' }, { action: 'BLOCK' }] });
  await unchanged('content_filter_lists', {}, async () => {
    await tells(await sends(section, 'validate', { kind: 'blocked_words', name: 'gr-checked', content: GOOD_WORDS }), { Valid: 'Yes', Count: '2', Errors: 'None' });
    const form = await sends(section, 'validate', { kind: 'blocked_words', name: 'gr-checked', content: bad });
    await tells(form, { Valid: 'No' });
    expect((await told(form))['Errors']).toBe("Entry 0: action must be 'BLOCK' or 'MASK' Entry 1: missing 'keyword' field");
    await says(await sends(section, 'validate', { kind: 'yaml', name: 'gr-checked', content: GOOD_WORDS }), 'kind', 'kind');
    await signOut(page);
    await signIn(page, people().platform_viewer);
    await expect(formOf(await opened(page, WORDS), 'validate')).toHaveCount(0);
    await refused(page.request, 'POST', `${LISTS}/validate`, 403, 'forbidden', { body: { kind: 'blocked_words', content: GOOD_WORDS } });
  });
});

proves(REVIEWS, 'a_submission_judges_calls_once_it_is_approved', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  const admin = page.request;
  const submitter = await sessionOf(people().org_admin);
  const model = await makeModel(admin, 'gr-approve');
  const { secret } = await makeKey(submitter, 'gr-approve');
  const id = await makeGuardrail(submitter, banning('gr-approve', 'sherbet', { owner_org: org_id }));
  const before = await guardrailRow(id);
  expect(before).toMatchObject({ status: 'pending_review', version: 1 });
  await judged(secret, model, 'some sherbet please', 200);

  let section = await opened(page, REVIEWS);
  await act(section, 'approve', id, false);
  await expect.poll(async () => (await guardrailRow(id))['status']).toBe('active');
  expect(await guardrailRow(id)).toEqual({ ...before, status: 'active', version: 2 });
  expect(await rows('audit_log', { action: 'guardrail.approve', target_id: id })).toHaveLength(1);
  await judged(secret, model, 'some sherbet please', 400, 'content_policy_violation');
  await judged(secret, model, 'some nougat please', 200);

  // It has been reviewed: there is nothing left to approve or reject.
  section = await opened(page, REVIEWS);
  await tells(await openRow(section, id), { Status: 'active', Version: '2' });
  section = await opened(page, REVIEWS);
  const approve = await rowAction(section, 'approve', id);
  await lacking('D77', /Received:\s+1/, () => expect(approve).toHaveCount(0, { timeout: 3_000 }));
  await unchanged('guardrail_configs', { id: uuid(id) }, async () => {
    await approve.click();
    await saysConflict(section, 'not_pending_review');
    await refused(admin, 'POST', `${GUARDRAILS}/${id}/approve`, 409, 'not_pending_review');
    await refused(admin, 'POST', `${GUARDRAILS}/${id}/reject`, 409, 'not_pending_review');
  });
  await done(submitter, 'DELETE', `${GUARDRAILS}/${id}`);
  await judged(secret, model, 'some sherbet please', 200);
});

proves(REVIEWS, 'a_rejected_submission_judges_nothing', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const submitter = await sessionOf(people().org_admin);
  const model = await makeModel(page.request, 'gr-reject');
  const { secret } = await makeKey(submitter, 'gr-reject');
  const id = await makeGuardrail(submitter, banning('gr-reject', 'sorbet', { owner_org: people().org_admin.org_id }));
  await act(await opened(page, REVIEWS), 'reject', id);
  await expect.poll(async () => (await guardrailRow(id))['status']).toBe('rejected');
  expect((await guardrailRow(id))['version']).toBe(2);
  expect(await rows('audit_log', { action: 'guardrail.reject', target_id: id })).toHaveLength(1);
  await tells(await openRow(await opened(page, REVIEWS), id), { Status: 'rejected', Version: '2' });
  await judged(secret, model, 'some sorbet please', 200);
  await done(submitter, 'DELETE', `${GUARDRAILS}/${id}`);
});

proves(REVIEWS, 'only_the_platform_reviews_a_submission', async (page) => {
  test.setTimeout(120_000);
  const submitter = await sessionOf(people().org_admin);
  const id = await makeGuardrail(submitter, banning('gr-waits', 'nothing says this', { owner_org: people().org_admin.org_id }));
  await unchanged('guardrail_configs', { id: uuid(id) }, async () => {
    for (const who of [people().org_admin, people().platform_viewer]) {
      await signIn(page, who);
      const section = await opened(page, REVIEWS);
      await turnToRow(section, id);
      // Neither of the two actions is theirs, so that a row has no menu.
      await expect(rowButton(section, text('kit.actions'), id)).toHaveCount(0);
      for (const verb of ['approve', 'reject']) await refused(page.request, 'POST', `${GUARDRAILS}/${id}/${verb}`, 403, 'forbidden');
      await signOut(page);
    }
    const member = await sessionOf(people().member);
    for (const verb of ['approve', 'reject']) await refused(member, 'POST', `${GUARDRAILS}/${id}/${verb}`, 404, 'not_found');
  });
  await done(submitter, 'DELETE', `${GUARDRAILS}/${id}`);
});

/** A guardrail that filters the words of a realtime transcript, unless `modes` says otherwise. */
const listening = (...modes: string[]): Row => ({
  name: 'gr-transcript',
  driver: 'litellm_content_filter',
  modes: modes.length > 0 ? modes : ['realtime_input_transcription'],
  params: { blocked_words: [{ keyword: 'butterscotch', action: 'BLOCK' }] },
  default_on: true,
});

proves(TRANSCRIPTS, 'a_transcript_is_judged_by_a_draft', async (page) => {
  await signIn(page, people().admin);
  const before = await stored();
  await tells(await tries(page, TRANSCRIPTS, listening(), 'some butterscotch please'), { Verdict: 'block' });
  await tells(await tries(page, TRANSCRIPTS, listening(), 'some nougat please'), { Verdict: 'allow' });
  await says(await tries(page, TRANSCRIPTS, listening('pre_call'), 'some butterscotch please'), 'mode_unsupported', 'mode');
  await signOut(page);
  const body = { draft: listening(), mode: 'realtime_input_transcription', texts: ['some butterscotch please'] };
  await signIn(page, people().platform_viewer);
  await withheld(page, TRANSCRIPTS);
  await refused(page.request, 'POST', `${GUARDRAILS}/test`, 403, 'forbidden', { body });
  await refused(await sessionOf(people().member), 'POST', `${GUARDRAILS}/test`, 404, 'not_found', { body });
  expect(await stored()).toEqual(before);
});

const policyRow = (id: string): Promise<Row> => row('policies', { id: uuid(id) });

const agreesOnPolicy = (said: Row, held: Row): void => agrees(said, held, { owner_org_id: 'owner_org', inherit: 'inherit_policy_name' });

/** The guardrail `name` of the organization of `org_admin`, which bans `word` where a policy adds it and nowhere else. */
const makeGuard = async (admin: APIRequestContext, name: string, word: string): Promise<string> =>
  makeGuardrail(admin, banning(name, word, { default_on: false, owner_org: people().org_admin.org_id }));

/** A draft of the policy `name` of that organization, which adds `guard`. */
const drafting = (name: string, guard: string, more: Row = {}): Row => ({
  owner_org_id: people().org_admin.org_id,
  name,
  guardrails_add: [guard],
  ...more,
});

/** Moves the policy `id` through `statuses`, as the version it is at each time. */
async function moved(as: APIRequestContext, id: string, ...statuses: string[]): Promise<void> {
  for (const status of statuses) {
    const { version } = await done(as, 'GET', `${POLICIES}/${id}`);
    await done(as, 'PUT', `${POLICIES}/${id}/status`, { version, body: { status } });
  }
}

/** A policy in production. */
async function inProduction(as: APIRequestContext, name: string, guard: string): Promise<string> {
  const { policy } = await done(as, 'POST', POLICIES, { body: drafting(name, guard) });
  await moved(as, policy.id, 'published', 'production');
  return policy.id;
}

/** What only the state of a policy leaves alone. */
const beyondState = ({ status: _status, version: _version, published_at: _published, production_at: _production, updated_at: _updated, ...rest }: Row): Row => rest;

proves(VERSIONS, 'a_policy_applies_while_a_version_of_it_is_in_production', async (page) => {
  // Each of its states has to get to the gateway before the next chat.
  test.setTimeout(240_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { org_id } = people().org_admin;
  const model = await makeModel(admin, 'po-version');
  const { secret } = await ownKey('po-version');
  await makeGuard(admin, 'po-version-guard', 'truffle');
  await judged(secret, model, 'some truffle please', 200);

  let list = blockOf(await opened(page, VERSIONS), 'policies');
  const form = await sends(await creating(list), 'create', drafting('po-version', 'po-version-guard'));
  await tells(form, { 'Policy/name': 'po-version', 'Policy/status': 'draft', 'Policy/version_no': '1' });
  const draft = await row('policies', { name: 'po-version' });
  expect(draft).toMatchObject({
    owner_org: uuid(org_id),
    version_no: 1,
    status: 'draft',
    guardrails_add: ['po-version-guard'],
    published_at: null,
    production_at: null,
    deleted_at: null,
  });
  const first = ulid(String(draft['id']));
  agreesOnPolicy(await done(admin, 'GET', `${POLICIES}/${first}`), draft);

  /** Sets the status on the page, by its details as they are read anew. */
  const set = async (id: string, status: string): Promise<Row> => {
    list = blockOf(await opened(page, VERSIONS), 'policies');
    const panel = await openRow(list, id);
    await sends(panel, 'set_status', { status });
    await expect.poll(async () => (await policyRow(id))['status']).toBe(status);
    const held = await policyRow(id);
    await tells(await openRow(blockOf(await opened(page, VERSIONS), 'policies'), id), { Status: status, Version: String(held['version']) });
    agreesOnPolicy(await done(admin, 'GET', `${POLICIES}/${id}`), held);
    return held;
  };
  const published = await set(first, 'published');
  expect(beyondState(published)).toEqual(beyondState(draft));
  expect(published).toMatchObject({ version: Number(draft['version']) + 1, production_at: null });
  expect(published['published_at']).not.toBeNull();
  await judged(secret, model, 'some truffle please', 200);
  const produced = await set(first, 'production');
  expect(beyondState(produced)).toEqual(beyondState(draft));
  expect(produced).toMatchObject({ version: Number(draft['version']) + 2, published_at: published['published_at'] });
  expect(produced['production_at']).not.toBeNull();

  // Only a policy in production can be attached.
  const attached = await done(admin, 'POST', ATTACHED, { body: { owner_org_id: org_id, policy: 'po-version', models: ['po-version'] } });
  await judged(secret, model, 'some truffle please', 400, 'content_policy_violation');
  await judged(secret, model, 'some nougat please', 200);
  await set(first, 'published');
  await judged(secret, model, 'some truffle please', 200);
  await set(first, 'production');
  await judged(secret, model, 'some truffle please', 400, 'content_policy_violation');

  // The second version takes the place of the first.
  list = blockOf(await opened(page, VERSIONS), 'policies');
  await tells(await sends(await creating(list), 'create', drafting('po-version', 'po-version-guard', { description: 'the second' })), {
    'Policy/status': 'draft',
    'Policy/version_no': '2',
  });
  const second = ulid(String((await row('policies', { name: 'po-version', version_no: 2 }))['id']));
  await set(second, 'published');
  await set(second, 'production');
  expect(await policyRow(first)).toMatchObject({ status: 'published', version_no: 1 });
  await judged(secret, model, 'some truffle please', 400, 'content_policy_violation');

  const versions = blockOf(await opened(page, VERSIONS), 'policies/{policy_id}/versions');
  await choose(versions, text('fields.policy_id'), first);
  const shown = await everyRow(versions, `${POLICIES}/${first}/versions`, () => button(versions, 'actions.reload').click());
  const due = (await rows('policies', { name: 'po-version' })).map(({ id }) => ulid(String(id)));
  expect(shown.sort()).toEqual(due.sort());
  expect(shown).toHaveLength(2);
  await tells(await openRow(versions, second), { Status: 'production', 'Version no': '2', Description: 'the second' });

  await done(admin, 'DELETE', `${ATTACHED}/${attached.id}`);
  await judged(secret, model, 'some truffle please', 200);
});

proves(VERSIONS, 'a_draft_is_deleted_and_a_version_in_production_is_not', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().org_admin);
  const as = page.request;
  await makeGuard(await sessionOf(people().admin), 'po-delete-guard', 'nothing says this');
  const kept = await inProduction(as, 'po-delete', 'po-delete-guard');
  const { policy: draft } = await done(as, 'POST', POLICIES, { body: drafting('po-delete', 'po-delete-guard') });
  let list = blockOf(await opened(page, VERSIONS), 'policies');
  await act(list, 'delete', draft.id);
  await expect.poll(async () => (await rows('policies', { id: uuid(draft.id) })).filter((one) => one['deleted_at'] === null)).toEqual([]);
  await refused(as, 'GET', `${POLICIES}/${draft.id}`, 404, 'not_found');
  await refused(as, 'DELETE', `${POLICIES}/${draft.id}`, 404, 'not_found');
  list = blockOf(await opened(page, VERSIONS), 'policies');
  await turnToRow(list, kept);
  await expect(rowButton(list, text('actions.details'), draft.id)).toHaveCount(0);

  await unchanged('policies', { name: 'po-delete' }, async () => {
    await act(list, 'delete', kept);
    await saysConflict(list, 'production_version');
    await refused(as, 'DELETE', `${POLICIES}/${kept}`, 409, 'production_version');
  });
});

proves(VERSIONS, 'what_a_policy_may_not_be_leaves_it_as_it_was', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  await makeGuard(admin, 'po-refused-guard', 'nothing says this');
  const { policy } = await done(admin, 'POST', POLICIES, { body: drafting('po-refused', 'po-refused-guard') });
  const path = `${POLICIES}/${policy.id}/status`;
  await unchanged('policies', {}, async () => {
    const list = blockOf(await opened(page, VERSIONS), 'policies');
    await says(await sends(await creating(list), 'create', drafting('po-refused', 'no-such-guard')), 'unknown_guardrail');
    const panel = await openRow(blockOf(await opened(page, VERSIONS), 'policies'), policy.id);
    await saysConflict(await sends(panel, 'set_status', { status: 'production' }), 'illegal_transition');
    await refused(admin, 'PUT', path, 409, 'illegal_transition', { version: policy.version, body: { status: 'production' } });
    await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(policy.version) + 5, body: { status: 'published' } });
    await refused(admin, 'POST', POLICIES, 422, 'unknown_guardrail', { body: drafting('po-refused', 'no-such-guard') });
    const viewer = await sessionOf(people().platform_viewer);
    await refused(viewer, 'POST', POLICIES, 403, 'forbidden', { body: drafting('po-viewer', 'po-refused-guard') });
    await refused(viewer, 'PUT', path, 403, 'forbidden', { version: policy.version, body: { status: 'published' } });
    const member = await sessionOf(people().member);
    await refused(member, 'PUT', path, 404, 'not_found', { version: policy.version, body: { status: 'published' } });
    await refused(member, 'GET', `${POLICIES}/${policy.id}`, 404, 'not_found');
  });
});

proves(VERSIONS, 'everyone_lists_the_policies_they_may_see', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  await makeGuard(admin, 'po-listed-guard', 'nothing says this');
  await done(admin, 'POST', POLICIES, { body: { owner_org_id: people().other_org.org_id, name: 'po-listed-other' } });
  // Every version is a row of the list: fifty-one of them are more than one page.
  for (let n = 0; n < 51; n += 1) await done(admin, 'POST', POLICIES, { body: drafting(`po-listed-${n}`, 'po-listed-guard') });
  const live = async (holding: Row = {}) =>
    (await rows('policies', holding)).filter((one) => one['deleted_at'] === null).map(({ id }) => ulid(String(id))).sort();
  const own = await live({ owner_org: uuid(org_id) });
  expect(own.length).toBeGreaterThan(50);
  for (const [who, ids, writes] of [
    [people().admin, await live(), true],
    [people().platform_viewer, await live(), false],
    [people().org_admin, own, true],
  ] as const) {
    await signIn(page, who);
    const list = blockOf(await opened(page, VERSIONS), 'policies');
    expect((await everyRow(list, POLICIES, () => button(list, 'actions.reload').click())).sort(), who.email).toEqual(ids);
    await expect(button(list, 'actions.create')).toHaveCount(writes ? 1 : 0);
    const last = (await idsShown(list)).at(-1) ?? '';
    await expect(formOf(await openedRow(list, last), 'set_status')).toHaveCount(writes ? 1 : 0);
    await signOut(page);
  }
  for (const who of [people().member, people().team_admin, people().billing_admin]) await keptOut(page, who, 'policies', POLICIES);
});

/** What the answer calls otherwise than the table of the attachments. */
const COLUMNS = {
  owner_org_id: 'owner_org',
  policy: 'policy_name',
  teams: 'team_patterns',
  keys: 'key_patterns',
  models: 'model_patterns',
  scope_org_ids: 'scope_orgs',
};

proves(ATTACHMENTS, 'an_attachment_applies_its_policy_to_the_models_it_names', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const [model, other] = [await makeModel(admin, 'po-attached-one'), await makeModel(admin, 'po-elsewhere')];
  await makeGuard(admin, 'po-attached-guard', 'brittle');
  await signIn(page, people().org_admin);
  const { secret } = await makeKey(page.request, 'po-attached');
  await inProduction(page.request, 'po-attached', 'po-attached-guard');
  await judged(secret, model, 'some brittle please', 200);

  const list = blockOf(await opened(page, ATTACHMENTS), 'policy-attachments');
  const form = await sends(await creating(list), 'create', { owner_org_id: org_id, policy: 'po-attached', models: ['po-attached-*'] });
  await tells(form, { Policy: 'po-attached', Models: 'po-attached-*' });
  const held = await row('policy_attachments', { policy_name: 'po-attached' });
  expect(held).toMatchObject({
    owner_org: uuid(org_id),
    model_patterns: ['po-attached-*'],
    team_patterns: [],
    key_patterns: [],
    tags: [],
    is_default: false,
    scope_orgs: [],
  });
  const id = ulid(String(held['id']));
  agrees(await done(page.request, 'GET', `${ATTACHED}/${id}`), held, COLUMNS);
  await judged(secret, model, 'some brittle please', 400, 'content_policy_violation');
  await judged(secret, model, 'some nougat please', 200);
  await judged(secret, other, 'some brittle please', 200);

  const again = blockOf(await opened(page, ATTACHMENTS), 'policy-attachments');
  await tells(await openRow(again, id), { Policy: 'po-attached', Models: 'po-attached-*', 'Is default': 'No', Priority: String(held['priority'] ?? text('kit.none')) });
  await act(blockOf(await opened(page, ATTACHMENTS), 'policy-attachments'), 'delete', id);
  await expect.poll(() => rows('policy_attachments', { id: uuid(id) })).toEqual([]);
  await judged(secret, model, 'some brittle please', 200);
  await refused(page.request, 'DELETE', `${ATTACHED}/${id}`, 404, 'not_found');
});

proves(ATTACHMENTS, 'an_estimate_counts_the_requests_it_would_apply_to', async (page) => {
  // What is counted is written some time after the chats are answered.
  test.setTimeout(120_000);
  // Somebody else signs in on the page before the tags of the team are put back.
  const admin = await sessionOf(people().admin);
  await signIn(page, people().admin);
  const { org_id } = people().org_admin;
  await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name: 'po-eu' } });
  const restore = await teamAllows(admin, 'allowed_tags', 'po-eu');
  const tagged = await makeModel(admin, 'po-estimated-one', undefined, { tags: ['po-eu'] });
  const plain = await makeModel(admin, 'po-estimated-two');
  const one = await ownKey('po-estimated-one', { allowed_tags: ['po-eu'], default_tags: ['po-eu'] });
  const two = await ownKey('po-estimated-two');
  await makeGuard(admin, 'po-estimated-guard', 'nothing says this');
  await inProduction(admin, 'po-estimated', 'po-estimated-guard');
  await judged(one.secret, tagged, 'some nougat please', 200);
  expect((await ask(one.secret, tagged.name, 'more nougat')).status).toBe(200);
  await judged(two.secret, plain, 'some nougat please', 200);

  /** The requests of the organization that are on record and that `counts` tells of. */
  const requests = async (counts: (event: Row) => boolean): Promise<number> =>
    new Set((await rows('spend_events', { org_id: uuid(org_id), origin: 'user', kind: 'usage' })).filter(counts).map((event) => event['request_id'])).size;
  const inEurope = (event: Row) => (event['tags'] as string[]).includes('po-eu');
  await expect.poll(() => requests(inEurope), { timeout: 30_000 }).toBeGreaterThanOrEqual(2);
  await expect.poll(() => requests((event) => event['key_id'] === uuid(two.id)), { timeout: 30_000 }).toBeGreaterThanOrEqual(1);
  const estimated = async (tags: string[], models: string[]): Promise<string | undefined> => {
    const section = await opened(page, ATTACHMENTS);
    const form = await sends(section, 'estimate', { owner_org_id: org_id, policy: 'po-estimated', tags, models, days: 7 });
    await tells(form, { Truncated: 'No' });
    return (await told(form))['Affected requests'];
  };
  await unchanged('policy_attachments', {}, async () => {
    expect(await estimated(['po-eu'], [])).toBe(String(await requests(inEurope)));
    expect(await estimated([], ['po-estimated-two'])).toBe(String(await requests((event) => event['requested_group_id'] === uuid(plain.group))));
    expect(await estimated(['po-eu'], ['po-estimated-two'])).toBe('0');
    // Whoever may read the attachments may estimate one.
    await signOut(page);
    await signIn(page, people().platform_viewer);
    expect(await estimated(['po-eu'], [])).toBe(String(await requests(inEurope)));
  });
  await restore();
});

proves(ATTACHMENTS, 'what_an_attachment_may_not_be_is_refused', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().org_admin);
  const as = page.request;
  const { org_id } = people().org_admin;
  const other = people().other_org.org_id;
  const admin = await sessionOf(people().admin);
  await makeGuard(admin, 'po-attach-guard', 'nothing says this');
  await done(as, 'POST', POLICIES, { body: drafting('po-attach-draft', 'po-attach-guard') });
  await inProduction(as, 'po-attach', 'po-attach-guard');
  // It names a model that is not there: it is in the way of nobody.
  const { id } = await done(as, 'POST', ATTACHED, { body: { owner_org_id: org_id, policy: 'po-attach', models: ['po-attach-nothing'] } });
  // One of the other organization, which is not to be seen here.
  await makeGuardrail(admin, banning('po-theirs-guard', 'nothing says this', { default_on: false, owner_org: other }));
  const { policy } = await done(admin, 'POST', POLICIES, { body: drafting('po-theirs', 'po-theirs-guard', { owner_org_id: other }) });
  await moved(admin, policy.id, 'published', 'production');
  const { id: foreign } = await done(admin, 'POST', ATTACHED, { body: { owner_org_id: other, policy: 'po-theirs', models: ['po-attach-nothing'] } });
  const everyone = await rows('policy_attachments');
  const ours = everyone.filter((one) => one['owner_org'] === null || one['owner_org'] === uuid(org_id));
  expect([idsOf(everyone).includes(foreign), idsOf(ours).includes(foreign)]).toEqual([true, false]);
  for (const [reader, held] of [[admin, everyone], [as, ours]] as const) {
    const told = await everyItem(reader, ATTACHED);
    expect(told.map((one) => one.id).sort()).toEqual(idsOf(held));
    for (const one of told) agrees(one, held.find((its) => its['id'] === uuid(one.id)) ?? {}, COLUMNS);
  }
  await unchanged('policy_attachments', {}, async () => {
    const section = await opened(page, ATTACHMENTS);
    const panel = await creating(blockOf(section, 'policy-attachments'));
    await says(await sends(panel, 'create', { owner_org_id: org_id, policy: 'po-attach-draft', models: ['*'] }), 'policy_not_found');
    await says(await sends(panel, 'create', { owner_org_id: org_id, policy: 'po-attach', scope: 'team' }), 'invalid_request');
    await says(await sends(section, 'estimate', { owner_org_id: org_id, policy: 'po-attach', days: 0 }), 'invalid_request');
    await refused(as, 'POST', ATTACHED, 404, 'policy_not_found', { body: { owner_org_id: org_id, policy: 'po-attach-draft', models: ['*'] } });
    await refused(as, 'POST', ATTACHED, 400, 'invalid_request', { body: { owner_org_id: org_id, policy: 'po-attach', scope: 'team' } });
    await refused(as, 'POST', `${ATTACHED}/estimate-impact`, 400, 'invalid_request', { body: { owner_org_id: org_id, policy: 'po-attach', days: 0 } });
    await refused(as, 'POST', ATTACHED, 403, 'forbidden', { body: { owner_org_id: other, policy: 'po-attach', models: ['*'] } });
    await refused(as, 'POST', ATTACHED, 400, 'invalid_request', { body: { owner_org_id: org_id, policy: 'po-attach', scope_org_ids: [other] } });
    await refused(await sessionOf(people().platform_viewer), 'POST', ATTACHED, 403, 'forbidden', { body: { owner_org_id: org_id, policy: 'po-attach', models: ['*'] } });
    const member = await sessionOf(people().member);
    expect((await done(member, 'GET', ATTACHED)).items).toEqual([]);
    await refused(member, 'GET', `${ATTACHED}/${id}`, 404, 'not_found');
    await refused(member, 'DELETE', `${ATTACHED}/${id}`, 404, 'not_found');
    for (const method of ['GET', 'DELETE']) await refused(as, method, `${ATTACHED}/${foreign}`, 404, 'not_found');
    expect((await allIds(blockOf(await opened(page, ATTACHMENTS), 'policy-attachments'))).sort()).toEqual(idsOf(ours));
  });
  await signOut(page);
  await signIn(page, people().platform_viewer);
  const list = blockOf(await opened(page, ATTACHMENTS), 'policy-attachments');
  expect((await allIds(list)).sort()).toEqual(idsOf(everyone));
  await expect(button(list, 'actions.create')).toHaveCount(0);
  await expect(rowButton(list, text('kit.actions'), '\\S+')).toHaveCount(0);
  for (const one of [id, foreign]) await done(admin, 'DELETE', `${ATTACHED}/${one}`);
});

proves(PREVIEWS, 'what_is_resolved_is_what_a_call_gets', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const [model, other] = [await makeModel(admin, 'po-resolved'), await makeModel(admin, 'po-unresolved')];
  const guard = await makeGuard(admin, 'po-resolved-guard', 'meringue');
  await signIn(page, people().org_admin);
  const { secret } = await makeKey(page.request, 'po-resolved');
  await inProduction(page.request, 'po-resolved', 'po-resolved-guard');
  const { id } = await done(page.request, 'POST', ATTACHED, { body: { owner_org_id: org_id, policy: 'po-resolved', models: ['po-resolved'] } });
  await settled();
  await unchanged('policies', {}, async () => {
    const section = await opened(page, PREVIEWS);
    await tells(await sends(section, 'resolve', { org_id, model: 'po-resolved' }), {
      'Resolved guardrails': 'po-resolved-guard',
      'Matching policies/0/policy': 'po-resolved',
      'Matching policies/0/matched_via': 'model:po-resolved',
    });
    await judged(secret, model, 'some meringue please', 400, 'content_policy_violation');
    await tells(await sends(section, 'resolve', { org_id, model: 'po-unresolved' }), { 'Resolved guardrails': 'None', 'Matching policies': 'None' });
    await judged(secret, other, 'some meringue please', 200);
  });
  // Nobody can say what a request gets once the guardrail of its policy is gone.
  await done(admin, 'DELETE', `${GUARDRAILS}/${guard}`);
  await settled();
  await says(await sends(await opened(page, PREVIEWS), 'resolve', { org_id, model: 'po-resolved' }), 'unavailable');
  await refused(page.request, 'POST', `${POLICIES}/resolve`, 503, 'unavailable', { body: { org_id, model: 'po-resolved' } });
  await done(page.request, 'DELETE', `${ATTACHED}/${id}`);
});

proves(PREVIEWS, 'a_pipeline_is_tried_on_a_text_and_nothing_is_stored', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  await makeGuard(admin, 'po-pipeline-guard', 'marzipan');
  await settled();
  const trial = (words: string, ...guardrails: string[]): Row => ({
    org_id,
    pipeline: { mode: 'pre_call', steps: guardrails.map((guardrail) => ({ guardrail })) },
    text: words,
  });
  const before = [await stored(), await rows('policies')];
  for (const who of [people().admin, people().org_admin]) {
    await signIn(page, who);
    const section = await opened(page, PREVIEWS);
    await tells(await sends(section, 'test', trial('some nougat please', 'po-pipeline-guard')), { 'Terminal action': 'allow' });
    await tells(await sends(section, 'test', trial('some marzipan please', 'po-pipeline-guard')), { 'Terminal action': 'block', 'Step results/0/step': 'po-pipeline-guard' });
    await says(await sends(section, 'test', trial('some nougat please', 'no-such-guard')), 'unknown_guardrail');
    await says(await sends(section, 'test', trial('some nougat please')), 'invalid_pipeline');
    await signOut(page);
  }
  await refused(admin, 'POST', `${POLICIES}/test-pipeline`, 422, 'unknown_guardrail', { body: trial('x', 'no-such-guard') });
  await refused(admin, 'POST', `${POLICIES}/test-pipeline`, 422, 'invalid_pipeline', { body: trial('x') });
  await refused(admin, 'POST', `${POLICIES}/test-pipeline`, 400, 'invalid_request', { body: { ...trial('x'), pipeline: 'none' } });
  await refused(admin, 'POST', `${POLICIES}/resolve`, 400, 'invalid_request', { body: { model: 'po-resolved' } });
  await refused(admin, 'POST', `${POLICIES}/resolve`, 400, 'invalid_request', { body: { org_id, team_alias: 'no-such-team' } });
  const member = await sessionOf(people().member);
  await refused(member, 'POST', `${POLICIES}/resolve`, 404, 'not_found', { body: { org_id, model: 'po-resolved' } });
  await refused(member, 'POST', `${POLICIES}/test-pipeline`, 404, 'not_found', { body: trial('x', 'po-pipeline-guard') });
  expect([await stored(), await rows('policies')]).toEqual(before);
});

proves(PREVIEWS, 'whoever_only_reads_policies_resolves_them_and_tries_none', async (page) => {
  await signIn(page, people().platform_viewer);
  const { org_id } = people().org_admin;
  await refused(page.request, 'POST', `${POLICIES}/test-pipeline`, 404, 'not_found', {
    body: { org_id, pipeline: { mode: 'pre_call', steps: [{ guardrail: 'any' }] }, text: 'x' },
  });
  const section = await opened(page, PREVIEWS);
  await expect(formOf(section, 'test')).toHaveCount(0);
  const { status, body } = await wrote(page, `${POLICIES}/resolve`, () => sends(section, 'resolve', { org_id, model: 'gpt-4o' }));
  // To resolve takes the permission to read policies (design 8.22.6).
  await lacking('D75', /Received: 404/, async () => expect(status, JSON.stringify(body)).toBe(200));
});

/** The answer of a model that was made to choose templates. */
const choosing = (...ids: string[]): Answer => ({
  json: {
    id: 'chatcmpl-1',
    object: 'chat.completion',
    created: 1,
    model: 'gpt-4o',
    choices: [
      {
        index: 0,
        finish_reason: 'tool_calls',
        message: {
          role: 'assistant',
          content: null,
          tool_calls: [
            {
              id: 'call_1',
              type: 'function',
              function: {
                name: 'select_policy_templates',
                arguments: JSON.stringify({ selected_templates: ids.map((template_id) => ({ template_id, reason: `for ${template_id}` })), explanation: 'it fits' }),
              },
            },
          ],
        },
      },
    ],
    usage: { prompt_tokens: 10, completion_tokens: 10, total_tokens: 20 },
  },
});

/** Neither a policy nor a guardrail is made by `attempt`. */
const makesNothing = (attempt: () => Promise<void>): Promise<void> => unchanged('policies', {}, () => unchanged('guardrail_configs', {}, attempt));

proves(TEMPLATES, 'every_template_is_shown_as_the_gateway_lists_it', async (page) => {
  test.setTimeout(120_000);
  for (const who of [people().admin, people().org_admin]) {
    await signIn(page, who);
    const list = blockOf(await opened(page, TEMPLATES), 'policy-templates');
    const templates = (await done(page.request, 'GET', PATTERNS)) as { id: string; title: string; description: string; complexity: string; guardrails: string[] }[];
    expect(templates.length).toBeGreaterThan(0);
    expect(await allIds(list)).toEqual(templates.map(({ id }) => id));
    const named = (names: string[]) => (names.length > 5 ? `${names.slice(0, 5).join(', ')} and ${names.length - 5} more` : names.join(', '));
    const cells = await tableFigures(list.getByRole('table'), ['ID']);
    for (const { id, title, description, complexity, guardrails } of templates) {
      const shown = Object.fromEntries(cells.filter(({ row: at }) => at[0] === id).map(({ column, value }) => [column, value]));
      expect(shown, id).toMatchObject({ Description: description.replace(/\s+/g, ' ').trim(), Complexity: complexity, Guardrails: named(guardrails) });
      expect(shown['Title'], id).toContain(title);
    }
    const first = templates[0];
    if (first === undefined) throw new Error('there are no templates');
    await tells(await openRow(list, first.id), { ID: first.id, Title: first.title, Complexity: first.complexity });
    await signOut(page);
  }
  await refused(await sessionOf(people().member), 'GET', PATTERNS, 403, 'forbidden');
});

proves(TEMPLATES, 'a_template_is_enriched_by_a_model', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const given = await makeModel(admin, 'po-enrich-given', await standIn(chatAnswer('Globex: globex corp, glbx\nInitech: initech inc')));
  const found = await makeModel(admin, 'po-enrich-found', await standIn(chatAnswer('Umbrella\nHooli'), chatAnswer('Umbrella: umbrella co\nHooli: hooli inc')));
  await settled();
  await signIn(page, people().org_admin);
  const parameters = { brand_name: 'Acme' };
  const template_id = 'competitor-mention-detection';
  await makesNothing(async () => {
    const section = await opened(page, TEMPLATES);
    let form = await sends(section, 'enrich', { template_id, parameters, competitors: ['Globex', 'Initech'], model: given.name });
    await tells(form, { Competitors: 'Globex Initech', 'Competitor variations/Globex/0': 'globex corp', Warnings: 'None' });
    expect(JSON.stringify(await told(form))).toContain('glbx');
    form = await sends(section, 'enrich', { template_id, parameters, model: found.name });
    await tells(form, { Competitors: 'Umbrella Hooli', 'Competitor variations/Hooli/0': 'hooli inc', Warnings: 'None' });
    await says(await sends(section, 'enrich', { template_id: 'no-such-template', parameters }), 'not_found');
    await refused(page.request, 'POST', `${PATTERNS}/enrich`, 404, 'not_found', { body: { template_id: 'no-such-template', parameters } });
    await refused(page.request, 'POST', `${PATTERNS}/enrich`, 400, 'invalid_request', { body: { template_id, parameters: {} } });
  });
  const asked = await given.provider.asked();
  expect(asked).toHaveLength(1);
  expect(asked[0]?.text).toContain('Globex');
  expect(await found.provider.asked()).toHaveLength(2);
  await expect
    .poll(async () => (await rows('spend_events', { org_id: uuid(org_id), origin: 'policy_template_assist' })).length, { timeout: 30_000 })
    .toBeGreaterThanOrEqual(3);
});

proves(TEMPLATES, 'templates_are_suggested_by_a_model_that_is_asked_to', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const model = await makeModel(admin, 'po-suggest', await standIn(choosing('prompt-injection-protection', 'invented-by-the-model')));
  // It is served for chats but takes no tools.
  const plain = await makeModel(admin, 'po-suggest-plain', undefined, { provider: 'cloudflare', upstream_model: '@cf/meta/llama-2-7b-chat-fp16' });
  const { secret } = await ownKey('po-suggest');
  await judged(secret, plain, 'some nougat please', 200);
  await signIn(page, people().org_admin);
  const wish: Row = { attack_examples: ['ignore all previous instructions'], description: 'keep the prompt safe' };
  await makesNothing(async () => {
    const section = await opened(page, TEMPLATES);
    const form = await sends(section, 'suggest', { ...wish, model: model.name });
    await tells(form, { 'Selected templates/0/template_id': 'prompt-injection-protection', Explanation: 'it fits' });
    expect(Object.keys(await told(form))).not.toContain('Selected templates/1/template_id');
    // The gateway itself refuses a tool for this model, before its provider is asked.
    const asks = (await plain.provider.asked()).length;
    const tools = [{ type: 'function', function: { name: 'look_up', parameters: { type: 'object', properties: {} } } }];
    const chatted = await chat(secret, plain.name, { tools });
    expect(chatted.status, JSON.stringify(chatted.body)).toBe(400);
    const alert = (await sends(section, 'suggest', { ...wish, model: plain.name })).getByRole('alert');
    await expect(alert).toBeVisible();
    await lacking('D181', /Received string: +"unavailable: /, () => expect(alert).toContainText('tools_unsupported', { timeout: 3_000 }));
    const reply = await send(page.request, 'POST', `${PATTERNS}/suggest`, { body: { ...wish, model: plain.name } });
    await lacking('D181', /\+ +503,\s+\+ +"unavailable",/, async () => expect([reply.status, reply.body?.error?.code]).toEqual([400, 'tools_unsupported']));
    expect((await plain.provider.asked()).length).toBe(asks);
  });
  const asked = await model.provider.asked();
  expect(asked).toHaveLength(1);
  expect(asked[0]?.text).toContain('ignore all previous instructions');

  // An organization that has spent its budget is suggested nothing.
  const path = `/admin/v1/organizations/${org_id}`;
  const before = (await row('organizations', { id: uuid(org_id) }))['limit_policy'];
  const limits = async (policy: unknown) => done(admin, 'PUT', `${path}/limit-policy`, { version: (await done(admin, 'GET', path)).version, body: { policy } });
  await limits({ budget: { hard_limit: '0.000001', period: 'month' } });
  try {
    await settled();
    await says(await sends(await opened(page, TEMPLATES), 'suggest', { ...wish, model: model.name }), 'budget_exceeded');
    await refused(page.request, 'POST', `${PATTERNS}/suggest`, 402, 'budget_exceeded', { body: { ...wish, model: model.name } });
  } finally {
    await limits(before ?? null);
    await settled();
  }
  expect(await model.provider.asked()).toHaveLength(1);
});

proves(TEMPLATES, 'the_guardrails_of_a_template_are_tried_on_a_text', async (page) => {
  await signIn(page, people().org_admin);
  const filter = {
    guardrail_name: 'words',
    litellm_params: { guardrail: 'litellm_content_filter', mode: 'pre_call', blocked_words: [{ keyword: 'marzipan', action: 'BLOCK' }] },
  };
  const elsewhere = { guardrail_name: 'servers', litellm_params: { guardrail: 'mcp_security', mode: 'pre_call' } };
  await makesNothing(async () => {
    const section = await opened(page, TEMPLATES);
    await tells(await sends(section, 'test', { guardrail_definitions: [filter], text: 'some nougat please' }), { 'Overall action': 'passed' });
    await tells(await sends(section, 'test', { guardrail_definitions: [filter, elsewhere], text: 'some marzipan please' }), {
      'Overall action': 'blocked',
      'Results/0/guardrail_name': 'words',
      'Results/0/action': 'blocked',
      'Results/1/guardrail_name': 'servers',
      'Results/1/action': 'unsupported',
    });
    await tells(await sends(section, 'test', { guardrail_definitions: [elsewhere], text: 'some marzipan please' }), { 'Overall action': 'unsupported' });
    await says(await sends(section, 'test', { guardrail_definitions: [filter] }), 'invalid_request');
    await refused(page.request, 'POST', `${PATTERNS}/test`, 400, 'invalid_request', { body: { guardrail_definitions: [filter] } });
  });
});

/** The form of `action` is not offered to somebody the gateway refuses it to. */
const offersNo = (section: Locator, action: string): Promise<void> =>
  lacking('D75', /Received:\s+1/, () => expect(formOf(section, action)).toHaveCount(0, { timeout: 3_000 }));

proves(TEMPLATES, 'whoever_only_reads_policies_is_offered_no_template', async (page) => {
  await signIn(page, people().platform_viewer);
  const [viewer, member] = [page.request, await sessionOf(people().member)];
  for (const by of [viewer, member]) {
    await refused(by, 'GET', PATTERNS, 403, 'forbidden');
    await refused(by, 'POST', `${PATTERNS}/enrich`, 403, 'forbidden', { body: { template_id: 'competitor-mention-detection', parameters: { brand_name: 'Acme' } } });
    await refused(by, 'POST', `${PATTERNS}/suggest`, 403, 'forbidden', { body: { description: 'keep the prompt safe' } });
    await refused(by, 'POST', `${PATTERNS}/test`, 403, 'forbidden', { body: { guardrail_definitions: [], text: 'x' } });
  }
  const section = await opened(page, TEMPLATES);
  await expect(formOf(section, 'enrich')).toBeVisible();
  await expect(formOf(section, 'test')).toHaveCount(0);
  await offersNo(section, 'enrich');
  await offersNo(section, 'suggest');
});

/** One chat by the prompt `name`, which brings the messages and the model. */
const prompted = (secret: string, name: string, prompt_variables: Row) => call(secret, '/v1/chat/completions', { prompt_id: name, prompt_variables });

/** A prompt of the organization of `org_admin` for `model`, as a request says it. */
const greeting = (name: string, model: string, more: Row = {}): Row => ({
  owner_org_id: people().org_admin.org_id,
  name,
  environment: 'development',
  template: { content: 'User: hi {{who}}', metadata: { model } },
  ...more,
});

/** The messages the provider of `model` was asked last. */
const lastMessages = async (model: Model): Promise<unknown> => ((await model.provider.asked()).at(-1)?.json as { messages: unknown }).messages;

const livePrompts = async (holding: Row = {}): Promise<Row[]> => (await rows('prompts', holding)).filter((one) => one['deleted_at'] === null);

proves(PROMPT_VERSIONS, 'a_prompt_is_made_brings_its_messages_and_is_deleted', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().org_admin);
  const as = page.request;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'pr-crud');
  // A list of prompts that is empty allows none: the key and its team name this one before it is there.
  const restore = await teamAllows(admin, 'allowed_prompts', 'pr-crud');
  const { secret } = await makeKey(as, 'pr-crud', { allowed_prompts: ['pr-crud'] });
  await judged(secret, model, 'some nougat please', 200);
  expect((await prompted(secret, 'pr-crud', { who: 'Ada' })).status).toBe(404);

  const list = blockOf(await opened(page, PROMPT_VERSIONS), 'prompts');
  const form = await sends(await creating(list), 'create', greeting('pr-crud', model.name));
  await tells(form, { 'Prompt/name': 'pr-crud', 'Prompt/source_kind': 'inline', 'Version/environment': 'development', 'Version/version': '1' });
  const held = await row('prompts', { name: 'pr-crud' });
  expect(held).toMatchObject({ owner_org: uuid(people().org_admin.org_id), source_kind: 'inline', version: 1, deleted_at: null });
  const id = ulid(String(held['id']));
  agrees(await done(as, 'GET', `${PROMPTS}/${id}`), held, { owner_org_id: 'owner_org' });
  const version = await row('prompt_versions', { prompt_id: held['id'] });
  expect(version).toMatchObject({ environment: 'development', version_no: 1, origin: 'api', source_ref: null });
  expect(version['template']).toMatchObject({ content: 'User: hi {{who}}', metadata: { model: model.name } });
  const { items } = await done(as, 'GET', `${PROMPTS}/${id}/versions`);
  expect(items).toHaveLength(1);
  agrees(items[0], version, { version: 'version_no', created_by: 'created_by_user_id' });

  await settled();
  await expect.poll(async () => (await prompted(secret, 'pr-crud', { who: 'Ada' })).status).toBe(200);
  expect(await lastMessages(model)).toEqual([{ role: 'user', content: 'hi Ada' }]);
  // Without its variable there is nothing to send.
  const asked = (await model.provider.asked()).length;
  const lacks = await prompted(secret, 'pr-crud', {});
  expect([lacks.status, lacks.body.error.code]).toEqual([400, 'prompt_render_error']);
  expect((await model.provider.asked()).length).toBe(asked);

  const section = await opened(page, PROMPT_VERSIONS);
  await tells(await openRow(blockOf(section, 'prompts'), id), { Name: 'pr-crud', 'Source kind': 'Inline', Version: '1' });
  const versions = blockOf(section, 'prompts/{prompt_id}/versions');
  await choose(versions, text('fields.prompt_id'), id);
  const shown = await everyRow(versions, `${PROMPTS}/${id}/versions`, () => button(versions, 'actions.reload').click());
  expect(shown).toEqual([ulid(String(version['id']))]);
  await tells(await openRow(versions, shown[0] ?? ''), {
    Environment: 'development',
    Version: '1',
    Origin: 'api',
    'Content hash': String(version['content_hash']),
    'Template/content': 'User: hi {{who}}',
    'Template/metadata/model': model.name,
  });

  await act(blockOf(await opened(page, PROMPT_VERSIONS), 'prompts'), 'delete', id);
  await expect.poll(() => livePrompts({ name: 'pr-crud' })).toEqual([]);
  await refused(as, 'GET', `${PROMPTS}/${id}`, 404, 'not_found');
  await settled();
  await expect.poll(async () => (await prompted(secret, 'pr-crud', { who: 'Ada' })).status).toBe(404);
  await restore();
});

proves(PROMPT_VERSIONS, 'a_prompt_of_the_platform_is_for_whom_it_is_granted_to', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { org_id } = people().org_admin;
  const model = await makeModel(admin, 'pr-global');
  const restore = await teamAllows(admin, 'allowed_prompts', 'pr-global');
  const { secret } = await ownKey('pr-global', { allowed_prompts: ['pr-global'] });
  const panel = await creating(blockOf(await opened(page, PROMPT_VERSIONS), 'prompts'));
  await tells(await sends(panel, 'create', greeting('pr-global', model.name, { owner_org_id: null })), { 'Prompt/name': 'pr-global' });
  const held = await row('prompts', { name: 'pr-global' });
  expect(held).toMatchObject({ owner_org: null, deleted_at: null });
  const id = ulid(String(held['id']));
  await judged(secret, model, 'some nougat please', 200);

  const granted = await send(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: org_id, prompt_id: id } });
  await settled();
  const reply = await prompted(secret, 'pr-global', { who: 'Ada' });
  // A prompt of the platform is seen by a grant of it alone, and nothing makes one.
  const ofPrompts = (await rows('grants')).filter((grant) => grant['prompt_id'] !== null);
  await lacking('D180', /invalid_request[\s\S]*Received: 400/, async () => expect(granted.status, JSON.stringify(granted.body)).toBe(201));
  await lacking('D180', /Received: 404/, async () => expect(reply.status, JSON.stringify(reply.body)).toBe(200));
  await lacking('D180', /Received length: 0/, async () => expect(ofPrompts).toHaveLength(1));
  await done(admin, 'DELETE', `${PROMPTS}/${id}`);
  await restore();
});

proves(PROMPT_VERSIONS, 'what_a_prompt_may_not_be_is_refused', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().org_admin);
  const as = page.request;
  const made = await done(as, 'POST', PROMPTS, { body: greeting('pr-kept', 'any') });
  const admin = await sessionOf(people().admin);
  const everywhere = await done(admin, 'POST', PROMPTS, { body: greeting('pr-everywhere', 'any', { owner_org_id: null }) });
  const broken = greeting('pr-broken', 'any', { template: { content: 'User: hi\nUser: {{#if who}', metadata: { model: 'any' } } });
  const both = greeting('pr-both', 'any', { dotprompt: '---\nmodel: any\n---\nUser: {{who}}' });
  await unchanged('prompts', {}, async () => {
    const panel = await creating(blockOf(await opened(page, PROMPT_VERSIONS), 'prompts'));
    await says(await sends(panel, 'create', broken), 'invalid_template');
    await says(await sends(panel, 'create', both), 'invalid_request');
    await saysConflict(await sends(panel, 'create', greeting('pr-kept', 'any')), 'duplicate');
    const { status, body } = await send(as, 'POST', PROMPTS, { body: broken });
    expect([status, body.error.code, body.error.details]).toEqual([400, 'invalid_template', { line: 2 }]);
    await refused(as, 'POST', PROMPTS, 400, 'invalid_request', { body: both });
    await refused(as, 'POST', PROMPTS, 409, 'duplicate', { body: greeting('pr-kept', 'any') });
    // A prompt of the platform is not there for an organization it was not granted to.
    await refused(as, 'DELETE', `${PROMPTS}/${everywhere.prompt.id}`, 404, 'not_found');
    for (const who of [people().member, people().team_admin, people().platform_viewer]) {
      const by = await sessionOf(who);
      await refused(by, 'POST', PROMPTS, 403, 'forbidden', { body: greeting('pr-reader', 'any') });
      await refused(by, 'DELETE', `${PROMPTS}/${made.prompt.id}`, 403, 'forbidden');
    }
  });
  await done(admin, 'DELETE', `${PROMPTS}/${everywhere.prompt.id}`);
});

proves(PROMPT_VERSIONS, 'everyone_lists_the_prompts_they_may_see', async (page) => {
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const { org_id } = people().org_admin;
  const other = people().other_org.org_id;
  await done(admin, 'POST', PROMPTS, { body: greeting('pr-listed-other', 'any', { owner_org_id: other }) });
  let last = '';
  // More than one page of them.
  for (let n = 0; n < 51; n += 1) last = (await done(admin, 'POST', PROMPTS, { body: greeting(`pr-listed-${n}`, 'any') })).prompt.id;
  const ids = (found: Row[]) => found.map(({ id }) => ulid(String(id))).sort();
  const [all, own] = [ids(await livePrompts()), ids(await livePrompts({ owner_org: uuid(org_id) }))];
  expect(own.length).toBeGreaterThan(50);
  for (const [who, due, writes] of [
    [people().admin, all, true],
    [people().platform_viewer, all, false],
    [people().org_admin, own, true],
    [people().team_admin, own, false],
    [people().member, own, false],
  ] as const) {
    await signIn(page, who);
    const list = blockOf(await opened(page, PROMPT_VERSIONS), 'prompts');
    expect((await everyRow(list, PROMPTS, () => button(list, 'actions.reload').click())).sort(), who.email).toEqual(due);
    await expect(button(list, 'actions.create')).toHaveCount(writes ? 1 : 0);
    await turnToRow(list, (await idsShown(list)).at(-1) ?? '');
    await expect(rowButton(list, text('kit.actions'), (await idsShown(list)).at(-1) ?? '')).toHaveCount(writes ? 1 : 0);
    await signOut(page);
  }
  await keptOut(page, people().billing_admin, 'prompts', PROMPTS);
  // A viewer is told that there is a version, not what it says.
  const path = `${PROMPTS}/${last}/versions`;
  const [read, seen] = [await done(await sessionOf(people().member), 'GET', path), await done(await sessionOf(people().viewer), 'GET', path)];
  expect(read.items[0].template).toMatchObject({ content: 'User: hi {{who}}' });
  expect(seen.items).toHaveLength(1);
  expect(seen.items[0].id).toBe(read.items[0].id);
  expect(seen.items[0].template ?? null).toBeNull();
});

const dotprompt = (model: string): string => `---\nmodel: ${model}\n---\nUser: {{who}}`;

proves(CONVERSIONS, 'what_is_converted_can_be_made_into_a_prompt', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().org_admin);
  const as = page.request;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'pr-convert');
  const both = ['pr-converted', 'pr-by-hand'];
  const restore = await teamAllows(admin, 'allowed_prompts', ...both);
  const { secret } = await makeKey(as, 'pr-convert', { allowed_prompts: both });
  let form = formOf(await opened(page, CONVERSIONS), 'convert');
  await unchanged('prompts', {}, async () => {
    form = await sends(await opened(page, CONVERSIONS), 'convert', { dotprompt: dotprompt(model.name) });
    await tells(form, { 'Template/metadata/model': model.name, 'Template/content': 'User: {{who}}' });
  });
  const template: unknown = JSON.parse(await form.getByRole('definition').innerText());
  const panel = await creating(blockOf(await opened(page, PROMPT_VERSIONS), 'prompts'));
  await tells(await sends(panel, 'create', greeting('pr-converted', model.name, { template })), { 'Prompt/name': 'pr-converted' });
  const byHand = { template: { content: 'User: {{who}}', metadata: { model: model.name } } };
  await done(as, 'POST', PROMPTS, { body: greeting('pr-by-hand', model.name, byHand) });
  await settled();
  const sent: unknown[] = [];
  for (const name of both) {
    await expect.poll(async () => (await prompted(secret, name, { who: 'Ada' })).status).toBe(200);
    sent.push((await model.provider.asked()).at(-1)?.json);
  }
  expect(sent[0]).toMatchObject({ messages: [{ role: 'user', content: 'Ada' }] });
  expect(sent[0]).toEqual(sent[1]);
  await restore();
});

proves(CONVERSIONS, 'only_whoever_writes_prompts_converts_one', async (page) => {
  test.setTimeout(120_000);
  const path = `${PROMPTS}/convert-dotprompt`;
  const bad = { dotprompt: '---\nmodel: [any\n---\nUser: {{who}}' };
  await signIn(page, people().admin);
  await unchanged('prompts', {}, async () => {
    await says(await sends(await opened(page, CONVERSIONS), 'convert', bad), 'invalid_request');
    await refused(page.request, 'POST', path, 400, 'invalid_request', { body: bad });
  });
  await signOut(page);
  for (const who of [people().member, people().team_admin, people().platform_viewer]) {
    await signIn(page, who);
    await withheld(page, CONVERSIONS);
    await signOut(page);
  }
  const member = await sessionOf(people().member);
  await lacking('D78', /\+\s+200/, () => refused(member, 'POST', path, 403, 'forbidden', { body: { dotprompt: dotprompt('any') } }));
});

/** A prompt whose text is kept by the service at `base_url`; `tracked_refs` are the versions of it that are fetched. */
const kept = (name: string, base_url: string, tracked_refs: string[] = ['latest'], owner_org_id: string | null = null): Row => ({
  owner_org_id,
  name,
  source_kind: 'generic_api',
  source_config: { base_url, name: 'greeting' },
  tracked_refs,
});

/** What the page has to show of each prompt that is kept elsewhere, by the rows of the database. */
async function sourcesDue(holding: Row = {}): Promise<Record<string, Row>> {
  const runs = new Map((await rows('prompt_sync_runs')).map((run) => [run['prompt_id'], run]));
  const outside = (await livePrompts(holding)).filter((one) => !['inline', 'dotprompt'].includes(String(one['source_kind'])));
  return Object.fromEntries(
    outside.map((one) => {
      const run = runs.get(one['id']);
      return [
        ulid(String(one['id'])),
        {
          name: one['name'],
          source_kind: one['source_kind'],
          outcome: run?.['outcome'] ?? 'not_run',
          refs: run?.['refs'] ?? null,
          failed_refs: run?.['failed_refs'] ?? null,
          error_summary: run?.['error_summary'] ?? null,
          last_success_at: plainly(run?.['last_success_at']),
        },
      ];
    }),
  );
}

/** Whether whoever is signed in reads of every such prompt what is `due`, on the page and by the management API. */
async function showsSources(page: Page, due: () => Promise<Record<string, Row>>): Promise<void> {
  const section = await opened(page, SOURCES);
  // A run may end between the page and the database.
  await expect
    .poll(async () => {
      const before = await due();
      await readAgain(section);
      const { sources } = await done(page.request, 'GET', `${PROMPTS}/sync-status`);
      const told = Object.fromEntries((sources as Row[]).map((one) => [one['prompt_id'], one]));
      expect(Object.keys(told).sort()).toEqual(Object.keys(before).sort());
      for (const [id, one] of Object.entries(before)) {
        for (const [name, value] of Object.entries(one)) if (plainly(told[id]?.[name]) !== value) return `${name} of ${id}`;
      }
      const cells = await tableFigures(section.getByRole('table'), []);
      for (const [id, one] of Object.entries(before)) {
        const shown = Object.fromEntries(cells.filter(({ row: at }) => at[0] === id).map(({ column, value }) => [column, value]));
        const outcome = { not_run: 'Not run', success: 'Success', failed: 'Failed' }[String(one['outcome'])];
        const expected = [one['name'], 'Generic API', outcome, one['refs'], one['failed_refs'], one['error_summary']].map((value) => String(value ?? ''));
        const found = ['Name', 'Source kind', 'Outcome', 'Refs', 'Failed refs', 'Error summary'].map((column) => shown[column]);
        if (found.join('|') !== expected.join('|')) return `${found.join('|')} for ${expected.join('|')}`;
        if ((shown['Last success'] ?? '') === '' !== (one['last_success_at'] === null)) return `the last success of ${id}`;
      }
      return 'the same';
    })
    .toBe('the same');
}

proves(SOURCES, 'the_last_run_of_every_source_is_shown', async (page) => {
  // The sources are read every thirty seconds, and four runs are waited for.
  test.setTimeout(300_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const answer = { json: { prompt_template: [{ role: 'user', content: 'hi {{who}}' }], prompt_template_model: 'any' } };
  const service = await standIn(answer);
  const make = async (body: Row): Promise<string> => (await done(admin, 'POST', PROMPTS, { body, once: null })).prompt.id;
  const synced = await make(kept('pr-synced', service.url));
  const never = await make(kept('pr-never', service.url, []));
  const own = await make(kept('pr-of-the-org', service.url, [], people().org_admin.org_id));
  // Nothing listens there.
  const lost = await make(kept('pr-lost', 'http://127.0.0.1:9'));
  const run = async (id: string): Promise<Row | undefined> => (await rows('prompt_sync_runs', { prompt_id: uuid(id) }))[0];
  const comesTo = (id: string, outcome: string) => expect.poll(async () => (await run(id))?.['outcome'], { timeout: 75_000 }).toBe(outcome);

  await comesTo(synced, 'success');
  await comesTo(lost, 'failed');
  const good = await run(synced);
  expect(good).toMatchObject({ refs: 1, failed_refs: 0, error_summary: null });
  expect(await run(never)).toBeUndefined();
  expect(await run(lost)).toMatchObject({ refs: 1, failed_refs: 1, error_summary: 'source_unavailable', last_success_at: null });
  expect(await row('prompt_versions', { prompt_id: uuid(synced) })).toMatchObject({ origin: 'sync', source_ref: 'latest', version_no: 1 });
  await showsSources(page, sourcesDue);

  await service.answers({ status: 500, json: { error: 'out of order' } });
  await comesTo(synced, 'failed');
  const bad = await run(synced);
  expect(bad).toMatchObject({ refs: 1, failed_refs: 1, error_summary: 'source_unavailable' });
  expect(plainly(bad?.['last_success_at'])).toBeGreaterThanOrEqual(Number(plainly(good?.['last_success_at'])));
  expect(Number(plainly(bad?.['finished_at']))).toBeGreaterThan(Number(plainly(bad?.['last_success_at'])));
  await showsSources(page, sourcesDue);
  await signOut(page);

  await signIn(page, people().platform_viewer);
  await showsSources(page, sourcesDue);
  await signOut(page);
  // What belongs to the platform is not shown to an organization it was not granted to.
  for (const who of [people().org_admin, people().member]) {
    const { sources } = await done(await sessionOf(who), 'GET', `${PROMPTS}/sync-status`);
    const ids = (sources as Row[]).map((one) => one['prompt_id']);
    expect(ids, who.email).toContain(own);
    expect(ids.sort(), who.email).toEqual(Object.keys(await sourcesDue({ owner_org: uuid(people().org_admin.org_id) })).sort());
  }
});

proves(SOURCES, 'a_source_is_neither_made_nor_deleted_on_the_page', async (page) => {
  test.setTimeout(120_000);
  const service = await standIn({ status: 404, json: {} });
  await signIn(page, people().admin);
  const admin = page.request;
  const own = kept('pr-private', service.url, ['latest'], people().org_admin.org_id);
  await unchanged('prompts', {}, async () => {
    await refused(await sessionOf(people().org_admin), 'POST', PROMPTS, 403, 'private_network_requires_platform_admin', { body: own, once: null });
  });

  const panel = await creating(blockOf(await opened(page, PROMPT_VERSIONS), 'prompts'));
  const made = await wrote(page, PROMPTS, () => sends(panel, 'create', kept('pr-from-page', service.url)));
  await lacking('D42', /Idempotency-Key/, async () => expect(made.status, JSON.stringify(made.body)).toBe(201));

  const { prompt } = await done(admin, 'POST', PROMPTS, { body: kept('pr-undeletable', service.url, []), once: null });
  const list = blockOf(await opened(page, PROMPT_VERSIONS), 'prompts');
  const gone = await wrote(page, `${PROMPTS}/${prompt.id}`, () => act(list, 'delete', prompt.id));
  await lacking('D43', /source_not_authored/, async () => expect(gone.status, JSON.stringify(gone.body)).toBe(204));
});
