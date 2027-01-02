import { randomUUID } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { gunzipSync } from 'node:zlib';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page, Request } from '@playwright/test';

import {
  call,
  chat,
  chatAnswer,
  chatIs,
  dayIn,
  done,
  idsOf,
  instantIn,
  keyRow,
  lacking,
  makeKey,
  makeModel,
  momentIn,
  people,
  proves,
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
import type { Reply, Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  addNames,
  asked,
  blockOf,
  cardFigures,
  choose,
  dates,
  fieldOf,
  filterBy,
  formOf,
  idsIn,
  lineOf,
  openCreate,
  openFresh,
  openRow,
  openSection,
  press,
  rowAction,
  rowButton,
  saved,
  sentTo,
  text,
  turnToRow,
  under,
  wrote,
} from './support/pages';

const SPEND = '/admin/v1/spend';
const EXPORTS = '/admin/v1/spend/exports';
const ANALYTICS = '/admin/v1/analytics';
const ACCOUNTS = '/admin/v1/subscription-accounts';

const sum = (of: readonly Row[], column: string): number => of.reduce((all, one) => all + Number(one[column]), 0);

/** `place` refuses a range of more than `days` days itself, and asks the gateway for nothing. */
async function refusesLonger(place: Locator, path: string, days: number): Promise<void> {
  const sent = await sentTo(place.page(), path, async () => {
    await dates(place, dayIn(-days), dayIn(0));
    await expect(place.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', String(days)));
  });
  expect(sent).toEqual([]);
}

/** Waits until `requests` of key `id` are in the figures of spend; what is booked for it, a row for each day,
 * model and provider. */
async function booked(id: string, requests: number): Promise<Row[]> {
  const holding = { scope_type: 'key', scope_id: id, period_type: 'day' };
  await expect.poll(async () => sum(await rows('spend_rollups', holding), 'requests'), { timeout: 30_000 }).toBe(requests);
  return rows('spend_rollups', holding);
}

/** Waits until `requests` with key `id` are in the daily counts; their rows. */
async function counted(id: string, requests: number): Promise<Row[]> {
  const holding = { key_id: uuid(id) };
  await expect.poll(async () => sum(await rows('request_rollups', holding), 'requests'), { timeout: 30_000 }).toBe(requests);
  return rows('request_rollups', holding);
}

/** Calls `model` `times` times, once it can be called. */
async function chats(secret: string, model: string, times: number, more: Row = {}): Promise<void> {
  await settled();
  for (let n = 0; n < times; n += 1) {
    await expect.poll(async () => (await chat(secret, model, more)).status).toBe(200);
  }
}

/** A key that `org_admin` holds unless told otherwise: only who is in a team may hold one of its keys, and the
 * platform administrator is in none. */
const newKey = (admin: APIRequestContext, name: string, more: Row = {}): Promise<{ id: string; secret: string }> =>
  makeKey(admin, name, { owner: { user_id: people().org_admin.user_id }, ...more });

/** A team of the organization of `org_admin` that nothing was spent for yet, whose calls may have the tags `tags`; its id. */
async function makeTeam(admin: APIRequestContext, name: string, tags: string[] = []): Promise<string> {
  const { id } = await done(admin, 'POST', '/admin/v1/teams', { body: { org_id: people().org_admin.org_id, name } });
  if (tags.length > 0) await done(admin, 'PATCH', `/admin/v1/teams/${id}`, { version: 1, body: { allowed_tags: tags } });
  return id;
}

// usage

const TABS = 'usage/cost_models_keys_users_mcp_endpoints_errors_tabs';
const ENTITIES = 'usage/entity_views_team_org_tag_customer_agent';
const AGENTS = 'usage/user_agent_analytics';
const SUBSCRIBED = 'usage/subscription_accounts';
const EXPORT = 'usage/export_with_progress';

const TABS_FN = 'cost_models_keys_users_mcp_endpoints_errors_tabs';
const SPEND_LIST = 'spend?scope_type&scope_id';

/** The kinds of scope that are chosen out of a list; of the others the id is typed. */
const LISTED = ['user', 'team', 'org', 'key', 'project', 'agent', 'tag'];

/** Chooses whose spend the list in `place` shows. */
async function ofScope(place: Locator, type: string, id: string): Promise<void> {
  const chooser = place.getByRole('form', { name: text('kit.chooser'), exact: true });
  await fieldOf(chooser, 'scope_type').selectOption(type);
  if (LISTED.includes(type)) {
    await chooser.getByLabel(text(`objects.${type}`), { exact: true }).fill(id);
    return;
  }
  await fieldOf(chooser, 'scope_id').fill(id);
  await press(chooser, 'load');
}

const AMOUNTS = ['cost', 'metered_only_cost', 'input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens', 'requests'];

/** The figures of a row of spend, whatever it is grouped by. */
const amountsOf = (of: Row): number[] => AMOUNTS.map((name) => Number(of[name]));

/** The figures of all rows of spend in `of` together. */
const amountsIn = (of: readonly Row[]): number[] => AMOUNTS.map((name) => Number(sum(of, name).toFixed(8)));

proves(TABS, 'each_filter_of_the_spend_list_asks_for_it_and_lists_what_was_booked', async (page) => {
  // The calls are in the figures only after the job that adds them up has run.
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const [often, seldom] = [await makeModel(admin, 'usage-often'), await makeModel(admin, 'usage-seldom')];
  const key = await newKey(admin, 'usage-filtered');
  await chats(key.secret, often.name, 2);
  await chats(key.secret, seldom.name, 1);
  const held = await booked(key.id, 3);
  expect(held.map((one) => [one['resource_id'], Number(one['requests'])]).sort()).toEqual(
    [
      [uuid(often.group), 2],
      [uuid(seldom.group), 1],
    ].sort(),
  );
  const of = { scope_type: 'key', scope_id: key.id };
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'usage', TABS_FN), SPEND_LIST);

  // Without a grouping: the last 30 days, a row for each model.
  const last30 = { from: dayIn(-29), to: dayIn(1) };
  const opened = await asked(page, SPEND, { ...of, ...last30, group_by: undefined, granularity: undefined }, () => ofScope(place, 'key', key.id));
  const figures = (one: Row) => [one['resource_id'], ...amountsOf(one)];
  expect(opened.body.items.map(figures).sort()).toEqual(held.map(figures).sort());
  await expect
    .poll(() => under(place.getByRole('table'), text('columns.requests')))
    .toEqual(opened.body.items.map(({ requests }: { requests: number }) => String(requests)));

  const grouped = await asked(page, SPEND, { ...of, ...last30, group_by: 'provider' }, () => filterBy(place, 'group_by', 'provider'));
  expect(grouped.body.items.map((one: Row) => [one['provider'], one['resource_id'], ...amountsOf(one)])).toEqual([['openai', null, ...amountsIn(held)]]);
  await expect.poll(() => under(place.getByRole('table'), text('columns.requests'))).toEqual(['3']);

  // A month is one of the range when its first day is.
  const first = `${dayIn(0).slice(0, 7)}-01`;
  await asked(page, SPEND, { ...of, group_by: 'provider', granularity: 'month' }, () => filterBy(place, 'granularity', 'month'));
  const monthly = await asked(page, SPEND, { ...of, granularity: 'month', from: first, to: dayIn(1) }, () => dates(place, first, dayIn(0)));
  expect(monthly.body.items.map((one: Row) => [one['period_start'], Number(one['requests'])])).toEqual([[first, 3]]);

  // The address keeps what was set: whoever opens it asks for the same.
  const kept = new URL(page.url()).searchParams;
  expect([kept.get('group_by'), kept.get('granularity')]).toEqual(['provider', 'month']);
  await page.reload();
  await asked(page, SPEND, { ...of, group_by: 'provider', granularity: 'month' }, () => ofScope(place, 'key', key.id));
  await asked(page, SPEND, { ...of, group_by: undefined, granularity: undefined }, () =>
    place.getByRole('button', { name: text('kit.clearFilters'), exact: true }).click(),
  );

  // Two days before today, both of them: the gateway leaves the last one it is told out.
  const before = await asked(page, SPEND, { ...of, from: dayIn(-2), to: dayIn(0) }, () => dates(place, dayIn(-2), dayIn(-1)));
  expect(before.body.items).toEqual([]);
  await expect(place.getByText(text('kit.emptyWindow'), { exact: true })).toBeVisible();
  await refusesLonger(place, SPEND, 366);
  const whose = `${SPEND}?scope_type=key&scope_id=${key.id}`;
  await refused(admin, 'GET', `${whose}&from=${dayIn(-366)}&to=${dayIn(1)}`, 422, 'validation_failed');
  await refused(admin, 'GET', `${whose}&from=${dayIn(0)}&to=${dayIn(0)}`, 422, 'validation_failed');
});

proves(TABS, 'a_scope_is_offered_only_the_groupings_the_gateway_has_for_it', async (page) => {
  const { org_id, team_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const key = await newKey(admin, 'usage-groupings');
  const tag = await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name: 'usage-groupings' } });
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'usage', TABS_FN), SPEND_LIST);
  const scopes: [string, string, string[]][] = [
    ['key', key.id, ['resource', 'provider']],
    ['team', team_id, ['resource', 'provider', 'user']],
    ['tag', tag.id, ['resource', 'provider', 'tag']],
    ['org', org_id, ['resource', 'provider']],
  ];
  for (const [type, id, groupings] of scopes) {
    await asked(page, SPEND, { scope_type: type, scope_id: id }, () => ofScope(place, type, id));
    await place.getByRole('search').getByRole('button', { name: text('fields.group_by'), exact: true }).click();
    const offered = place.getByRole('menuitemradio').filter({ hasNotText: new RegExp(`^${text('kit.any')}$`) });
    await expect(offered, type).toHaveText(groupings.map((one) => text(`options.group_by.${one}`)));
    await page.keyboard.press('Escape');
    // The gateway is of the same mind.
    for (const grouping of ['resource', 'provider', 'user', 'tag']) {
      const path = `${SPEND}?scope_type=${type}&scope_id=${id}&from=${dayIn(0)}&to=${dayIn(1)}&group_by=${grouping}`;
      if (groupings.includes(grouping)) await done(admin, 'GET', path);
      else await refused(admin, 'GET', path, 422, 'validation_failed');
    }
  }
});

proves(TABS, 'a_long_list_of_spend_is_turned_page_by_page', async (page) => {
  // A page has 50 rows, so that there have to be as many models.
  test.setTimeout(300_000);
  const admin = await sessionOf(people().admin);
  const provider = (await makeModel(admin, 'usage-paged')).provider;
  const names = ['usage-paged'];
  for (let n = 1; n <= 50; n += 1) names.push((await makeModel(admin, `usage-paged-${n}`, provider)).name);
  const key = await newKey(admin, 'usage-paged');
  for (const name of names.toReversed()) await chats(key.secret, name, 1);
  const held = await booked(key.id, 51);
  const of = { scope_type: 'key', scope_id: key.id };
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'usage', TABS_FN), SPEND_LIST);
  const first = await asked(page, SPEND, { ...of, cursor: undefined }, () => ofScope(place, 'key', key.id));
  expect(first.body.items).toHaveLength(50);
  const next = place.getByRole('button', { name: text('kit.nextPage'), exact: true });
  const second = await asked(page, SPEND, { ...of, cursor: first.body.next_cursor }, () => next.click());
  const resources = (of: Row[]) => of.map((one) => one['resource_id']);
  expect(resources([...first.body.items, ...second.body.items]).sort()).toEqual(resources(held).sort());
  await expect(place.getByRole('table').locator('tbody tr')).toHaveCount(1);
  await expect(next).toBeDisabled();
  await place.getByRole('button', { name: text('kit.previousPage'), exact: true }).click();
  await expect(place.getByRole('table').locator('tbody tr')).toHaveCount(50);
  const whole = await asked(page, SPEND, { ...of, limit: '100' }, () => place.getByLabel(text('kit.pageSize'), { exact: true }).selectOption('100'));
  expect(whole.body.next_cursor).toBeNull();
  await expect(place.getByRole('table').locator('tbody tr')).toHaveCount(51);
});

proves(TABS, 'the_overview_sums_up_the_team_period_and_split_that_are_chosen', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const team = await makeTeam(admin, 'usage-overview');
  const model = await makeModel(admin, 'usage-overview');
  const key = await newKey(admin, 'usage-overview', { team_id: team });
  await chats(key.secret, model.name, 1);
  await booked(key.id, 1);
  await signIn(page, people().admin);
  const section = await openFresh(page, 'usage', TABS_FN);
  const overview = section.getByRole('group', { name: text('widgets.spend_overview'), exact: true });
  await fieldOf(overview, 'org_id').selectOption(org_id);
  const of = { scope_type: 'team', scope_id: team };
  const to = dayIn(1);
  await asked(page, SPEND, { ...of, from: `${dayIn(0).slice(0, 8)}01`, to, group_by: 'provider' }, () => fieldOf(overview, 'team_id').selectOption(team));
  const requests = async () => (await cardFigures(overview)).find(({ column }) => column === text('spend.requests'))?.value;
  await expect.poll(requests).toBe('1');
  await asked(page, SPEND, { ...of, from: dayIn(-6), to }, () => fieldOf(overview, 'period').selectOption('week'));
  await asked(page, SPEND, { ...of, from: dayIn(-29), to }, () => fieldOf(overview, 'period').selectOption('days30'));
  const split = overview.getByLabel(text('spend.splitBy'), { exact: true });
  await asked(page, SPEND, { ...of, group_by: 'user' }, () => split.selectOption('member'));
  await split.selectOption('provider');
  await overview.getByRole('button', { name: text('chart.table'), exact: true }).click();
  await expect(overview.getByRole('table')).toContainText('openai');

  // What was spent since is there after the page has read again, and not before.
  await chats(key.secret, model.name, 1);
  await booked(key.id, 2);
  expect(await requests()).toBe('1');
  await press(page.getByRole('main'), 'reload');
  await expect.poll(requests).toBe('2');

  // Days without a call have nothing.
  await fieldOf(overview, 'period').selectOption('dates');
  await fieldOf(overview, 'from').fill(dayIn(-3));
  await asked(page, SPEND, { ...of, from: dayIn(-3), to: dayIn(0) }, () => fieldOf(overview, 'to').fill(dayIn(-1)));
  await expect(overview.getByText(text('spend.nothing'), { exact: true })).toBeVisible();

  // The way to a file of the same figures.
  await section.getByRole('link', { name: text('actions.export'), exact: true }).click();
  await expect(formOf(page.getByRole('region', { name: text('pages.usage.export_with_progress'), exact: true }), 'export')).toBeVisible();
});

proves(TABS, 'the_reports_of_requests_errors_and_tools_ask_for_the_days_and_groups_chosen', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'usage-reported');
  const key = await newKey(admin, 'usage-reported');
  await chats(key.secret, model.name, 1);
  for (let n = 0; n < 3; n += 1) await chatIs(key.secret, 'usage-reported-not-there', 404, 'model_not_found');
  await counted(key.id, 4);
  await signIn(page, people().admin);
  const week = { from: dayIn(-6), to: dayIn(0) };
  const today = async (path: string, more: Row = {}): Promise<Row[]> =>
    (await done(admin, 'GET', `${path}?${new URLSearchParams({ from: dayIn(0), to: dayIn(0), ...more }).toString()}`)).items;

  const requests = `${ANALYTICS}/requests`;
  const opened = await asked(page, requests, { ...week, group_by: undefined }, () => openFresh(page, 'usage', TABS_FN));
  const section = await openSection(page, 'usage', TABS_FN);
  const place = blockOf(section, 'analytics/requests');
  const dayOf = (one: Row) => one['day'] === dayIn(0);
  expect(sum(opened.body.items.filter(dayOf), 'requests')).toBe(sum((await rows('request_rollups')).filter(dayOf), 'requests'));
  const byStatus = await asked(page, requests, { ...week, group_by: 'status' }, () => filterBy(place, 'group_by', 'status'));
  const statuses = (await rows('request_rollups')).filter(dayOf);
  for (const status of [200, 404]) {
    const shown = byStatus.body.items.filter((one: Row) => dayOf(one) && one['group'] === String(status));
    expect(sum(shown, 'requests'), String(status)).toBe(sum(statuses.filter((one) => one['http_status'] === status), 'requests'));
  }
  const byRoute = await asked(page, requests, { ...week, group_by: 'route_family' }, () => filterBy(place, 'group_by', 'route_family'));
  await expect
    .poll(() => under(place.getByRole('table'), text('columns.requests')))
    .toEqual(byRoute.body.items.map((one: Row) => String(one['requests'])));
  const routed = (await rows('request_rollups')).filter(dayOf);
  const families = [...new Set(routed.map((one) => one['route_family']))];
  expect(families.length).toBeGreaterThan(0);
  for (const family of families) {
    const shown = byRoute.body.items.filter((one: Row) => dayOf(one) && one['group'] === family);
    expect(sum(shown, 'requests'), String(family)).toBe(sum(routed.filter((one) => one['route_family'] === family), 'requests'));
  }
  const earlier = await asked(page, requests, { from: dayIn(-9), to: dayIn(-8), group_by: 'route_family' }, () => dates(place, dayIn(-9), dayIn(-8)));
  expect(earlier.body.items).toEqual([]);
  await expect(place.getByRole('table')).toContainText(text('table.empty'));
  await refusesLonger(place, requests, 366);
  expect(sum(await today(requests), 'requests')).toBe(sum(opened.body.items.filter(dayOf), 'requests'));

  const errors = `${ANALYTICS}/errors`;
  const failed = blockOf(section, 'analytics/errors');
  const days = await asked(page, errors, { from: dayIn(-1), to: dayIn(0) }, () => dates(failed, dayIn(-1), dayIn(0)));
  expect(days.body.top_keys.items.find((one: Row) => one['id'] === key.id)).toMatchObject({ requests: 4, errors: 3 });
  const none = await asked(page, errors, { from: dayIn(-9), to: dayIn(-8) }, () => dates(failed, dayIn(-9), dayIn(-8)));
  expect(none.body.top_keys.items).toEqual([]);

  const tools = blockOf(section, 'analytics/tools');
  await asked(page, `${ANALYTICS}/tools`, { from: dayIn(-29), to: dayIn(0) }, () => tools.getByLabel(text('kit.window'), { exact: true }).selectOption('month'));
  for (const report of [requests, errors, `${ANALYTICS}/tools`]) {
    await refused(admin, 'GET', `${report}?from=${dayIn(-366)}&to=${dayIn(0)}`, 422, 'validation_failed');
  }
});

proves(TABS, 'members_and_viewers_see_their_own_spend_and_no_reports', async (page) => {
  const { member, viewer, admin } = people();
  await signIn(page, admin);
  let section = await openFresh(page, 'usage', TABS_FN);
  for (const block of ['requests', 'errors', 'tools']) await expect(blockOf(section, `analytics/${block}`)).toBeVisible();
  for (const who of [member, viewer]) {
    await become(page, who);
    section = await openFresh(page, 'usage', TABS_FN);
    await expect(blockOf(section, SPEND_LIST)).toBeVisible();
    for (const block of ['requests', 'errors', 'tools']) {
      await expect(blockOf(section, `analytics/${block}`)).toHaveCount(0);
      const path = `${ANALYTICS}/${block}?from=${dayIn(0)}&to=${dayIn(0)}`;
      await refused(page.request, 'GET', path, 403, 'forbidden');
    }
  }
  await become(page, member);
  await asked(page, SPEND, { scope_type: 'user', scope_id: 'me' }, () => openFresh(page, 'usage', TABS_FN));
  await expect(page.getByRole('heading', { name: text('spend.yours'), exact: true })).toBeVisible();
});

proves(TABS, 'spend_of_another_organization_is_not_found', async (page) => {
  const { org_admin, other_org } = people();
  await signIn(page, org_admin);
  const place = blockOf(await openFresh(page, 'usage', TABS_FN), SPEND_LIST);
  const days = `from=${dayIn(0)}&to=${dayIn(1)}`;
  for (const [type, id] of [
    ['team', other_org.team_id],
    ['org', other_org.org_id],
    ['key', '0'.repeat(26)],
  ] as const) {
    const answer = await asked(page, SPEND, { scope_type: type, scope_id: id }, () => ofScope(place, type, id));
    expect([answer.status, answer.body.error.code]).toEqual([404, 'not_found']);
    await expect(place.getByRole('alert')).toContainText('not_found');
    await refused(page.request, 'GET', `${SPEND}?scope_type=${type}&scope_id=${id}&${days}`, 404, 'not_found');
  }
});

proves(ENTITIES, 'each_kind_of_entity_lists_its_own_spend', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const name = 'usage-entity';
  const tag = await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name } });
  const team = await makeTeam(admin, name, [name]);
  const model = await makeModel(admin, name, undefined, { tags: [name] });
  const key = await newKey(admin, name, { team_id: team });
  const planner = await standIn({
    json: { jsonrpc: '2.0', id: 1, result: { kind: 'message', messageId: 'a1', role: 'agent', parts: [{ kind: 'text', text: 'done' }] } },
  });
  const agent = await done(admin, 'POST', '/admin/v1/agents', {
    body: {
      name,
      backend_kind: 'a2a',
      backend_url: planner.url,
      card: { name, url: planner.url, protocolVersion: '0.3' },
      card_version: '0.3',
      price: { cost_per_query: '0.02' },
    },
  });
  await done(admin, 'POST', `/admin/v1/agents/${agent.id}/grants`, { body: { kind: 'org', id: org_id } });
  await chats(key.secret, model.name, 2, { user: 'usage-customer', litellm: { tags: [name] } });
  const message = { role: 'user', messageId: 'm1', parts: [{ kind: 'text', text: 'plan' }] };
  const rpc = { jsonrpc: '2.0', id: 1, method: 'message/send', params: { message } };
  await expect.poll(async () => (await call(key.secret, `/a2a/${name}`, rpc)).status).toBe(200);
  await booked(key.id, 3);
  const customers = (await done(admin, 'GET', '/admin/v1/end-users?limit=200')).items;
  const customer = customers.find((one: Row) => one['external_id'] === 'usage-customer' && one['org_id'] === org_id);

  await signIn(page, people().admin);
  const section = await openFresh(page, 'usage', 'entity_views_team_org_tag_customer_agent');
  const place = blockOf(section, SPEND_LIST);
  const ofOrg = await rows('spend_rollups', { scope_type: 'org', scope_id: org_id, period_type: 'day' });
  const entities: [string, string, number, number][] = [
    ['team', team, 3, 2 * 0.0035 + 0.02],
    ['tag', tag.id, 2, 2 * 0.0035],
    ['end_user', customer.id, 2, 2 * 0.0035],
    ['agent', agent.id, 1, 0.02],
    ['org', org_id, sum(ofOrg, 'requests'), sum(ofOrg, 'cost')],
  ];
  const next = place.getByRole('button', { name: text('kit.nextPage'), exact: true });
  for (const [type, id, requests, cost] of entities) {
    const of = { scope_type: type, scope_id: id };
    const listed: Row[] = [];
    let { body } = await asked(page, SPEND, { ...of, cursor: undefined }, () => ofScope(place, type, id));
    for (;;) {
      const items: Row[] = body.items;
      listed.push(...items);
      await expect
        .poll(async () => (await under(place.getByRole('table'), text('columns.requests'))).map(Number), type)
        .toEqual(items.map((one) => one['requests']));
      if (body.next_cursor === null) break;
      ({ body } = await asked(page, SPEND, { ...of, cursor: body.next_cursor }, () => next.click()));
    }
    expect(sum(listed, 'requests'), type).toBe(requests);
    expect(sum(listed, 'cost'), type).toBeCloseTo(cost, 6);
  }
  // One agent is no scope that can be grouped any further.
  await ofScope(place, 'agent', agent.id);
  await expect(place.getByRole('table')).toBeVisible();
  await expect(place.getByRole('search').getByRole('button', { name: text('fields.group_by'), exact: true })).toHaveCount(0);
  await expect(section.getByText(text('usage.agent_spend_note'), { exact: true })).toBeVisible();

  const tags = blockOf(section, 'analytics/tags');
  const path = `${ANALYTICS}/tags`;
  const listed = await asked(page, path, { from: dayIn(-1), to: dayIn(0) }, () => dates(tags, dayIn(-1), dayIn(0)));
  const mine = (items: Row[]) => items.filter((one) => one['tag_id'] === tag.id);
  expect(mine(listed.body.items)).toHaveLength(1);
  expect(mine(listed.body.items)[0]).toMatchObject({ day: dayIn(0), tag_name: name, requests: 2 });
  expect(Number(mine(listed.body.items)[0]?.['spend'])).toBeCloseTo(0.007, 6);
  await expect(tags.getByRole('table').getByRole('row').filter({ hasText: name })).toHaveCount(1);
  const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8) }, () => dates(tags, dayIn(-9), dayIn(-8)));
  expect(mine(earlier.body.items)).toEqual([]);
  await refusesLonger(tags, path, 366);
});

proves(ENTITIES, 'an_entity_without_a_call_has_nothing_in_the_time_range', async (page) => {
  const admin = await sessionOf(people().admin);
  const team = await makeTeam(admin, 'usage-entity-idle');
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'usage', 'entity_views_team_org_tag_customer_agent'), SPEND_LIST);
  const { status, body } = await asked(page, SPEND, { scope_type: 'team', scope_id: team }, () => ofScope(place, 'team', team));
  expect([status, body]).toEqual([200, { items: [], next_cursor: null }]);
  await expect(place.getByText(text('kit.emptyWindow'), { exact: true })).toBeVisible();
});

proves(ENTITIES, 'entities_of_others_are_not_found_and_tags_are_not_for_members', async (page) => {
  const { org_admin, other_org, member, viewer } = people();
  const fn = 'entity_views_team_org_tag_customer_agent';
  await signIn(page, org_admin);
  let section = await openFresh(page, 'usage', fn);
  await expect(blockOf(section, 'analytics/tags')).toBeVisible();
  const place = blockOf(section, SPEND_LIST);
  for (const [type, id] of [
    ['org', other_org.org_id],
    ['team', other_org.team_id],
    ['tag', '0'.repeat(26)],
    ['agent', '0'.repeat(26)],
  ] as const) {
    const answer = await asked(page, SPEND, { scope_type: type, scope_id: id }, () => ofScope(place, type, id));
    expect([answer.status, answer.body.error.code], type).toEqual([404, 'not_found']);
    await expect(place.getByRole('alert')).toContainText('not_found');
  }
  for (const who of [member, viewer]) {
    await become(page, who);
    section = await openFresh(page, 'usage', fn);
    await expect(section.getByRole('form', { name: text('kit.chooser'), exact: true })).toBeVisible();
    await expect(blockOf(section, 'analytics/tags')).toHaveCount(0);
    await refused(page.request, 'GET', `${ANALYTICS}/tags?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
  }
});

proves(AGENTS, 'two_programs_are_counted_apart_on_the_days_they_called', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { user_id } = people().member;
  const model = await makeModel(admin, 'usage-programs');
  const key = await newKey(admin, 'usage-programs', { owner: { user_id } });
  await chats(key.secret, model.name, 1);
  const body = { model: model.name, messages: [{ role: 'user', content: 'hello' }] };
  for (const program of ['codex_cli_rs/1.2', 'codex_cli_rs/1.2', 'Cursor/3.1']) {
    expect((await call(key.secret, '/v1/chat/completions', body, { 'user-agent': program })).status).toBe(200);
  }
  await counted(key.id, 4);
  await signIn(page, people().admin);
  const path = `${ANALYTICS}/user-agents`;
  const opened = await asked(page, path, { from: dayIn(-6), to: dayIn(0) }, () => openFresh(page, 'usage', 'user_agent_analytics'));
  const section = await openSection(page, 'usage', 'user_agent_analytics');
  const used = (reply: Reply['body'], kind: string) => reply.users.items.filter((one: Row) => one['user_id'] === user_id && one['client_kind'] === kind);
  const kinds = { codex: 'codex_cli_rs/1.2', cursor: 'Cursor/3.1' };
  for (const [kind, user_agent] of Object.entries(kinds)) {
    const calls = await rows('request_logs', { user_id: uuid(user_id), user_agent });
    expect(calls).toHaveLength(kind === 'codex' ? 2 : 1);
    expect(used(opened.body, kind), kind).toEqual([{ client_kind: kind, user_id, requests: calls.length }]);
    expect(opened.body.activity.items.find((one: Row) => one['client_kind'] === kind), kind).toMatchObject({ dau: 1, wau: 1, mau: 1 });
    const table = section.getByRole('table', { name: 'Users', exact: true });
    await expect(table.getByRole('row').filter({ hasText: kind }).filter({ hasText: String(calls.length) }).first()).toBeVisible();
  }
  const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8) }, () => dates(section, dayIn(-9), dayIn(-8)));
  expect(earlier.body.users.items).toEqual([]);
  await expect(section.getByRole('table', { name: 'Users', exact: true })).toContainText(text('table.empty'));
  await refusesLonger(section, path, 366);
  await refused(admin, 'GET', `${path}?from=${dayIn(-366)}&to=${dayIn(0)}`, 422, 'validation_failed');
});

proves(AGENTS, 'members_and_viewers_have_no_such_section', async (page) => {
  const { member, viewer } = people();
  const name = text('pages.usage.user_agent_analytics');
  for (const who of [member, viewer]) {
    await become(page, who);
    await openFresh(page, 'usage', TABS_FN);
    await expect(page.getByRole('link', { name, exact: true })).toHaveCount(0);
    await refused(page.request, 'GET', `${ANALYTICS}/user-agents?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
  }
});

/** The section of the accounts, opened by whoever is signed in; its list. */
const accountsOf = async (page: Page): Promise<Locator> => blockOf(await openFresh(page, 'usage', 'subscription_accounts'), 'subscription-accounts');

/** Fills in a new account in `section` and sends it. */
async function addAccount(section: Locator, values: Readonly<Record<string, string>>): Promise<Locator> {
  const form = formOf(await openCreate(section), 'create');
  await fieldOf(form, 'provider').selectOption('chatgpt');
  for (const [name, value] of Object.entries(values)) await fieldOf(form, name).fill(value);
  await press(form, 'create');
  return form;
}

const makeAccount = (admin: APIRequestContext, name: string, more: Row = {}): Promise<Reply['body']> =>
  done(admin, 'POST', ACCOUNTS, {
    body: { name, provider: 'chatgpt', account_id: `account-of-${name}`, monthly_fee: '30', billing_period_start: `${dayIn(0).slice(0, 8)}01`, ...more },
  });

proves(SUBSCRIBED, 'an_account_is_added_changed_and_removed_and_its_fee_is_counted', async (page) => {
  await signIn(page, people().admin);
  const start = `${dayIn(0).slice(0, 8)}01`;
  let place = await accountsOf(page);
  await addAccount(place, { name: 'usage-seat', account_id: 'usage-seat-1', label: 'Research', monthly_fee: '200.5', billing_period_start: start });
  await expect.poll(async () => (await rows('subscription_accounts', { name: 'usage-seat' })).length).toBe(1);
  const made = await row('subscription_accounts', { name: 'usage-seat' });
  expect(made).toMatchObject({
    owner_org: null,
    provider: 'chatgpt',
    account_id: 'usage-seat-1',
    label: 'Research',
    currency: 'USD',
    billing_period_start: start,
    version: 1,
    deleted_at: null,
  });
  expect(Number(made['monthly_fee'])).toBe(200.5);
  const id = ulid(String(made['id']));

  // The fixed cost of the account, as the page shows it for the period it has just begun.
  const report = async (): Promise<Row> => {
    const { body } = await asked(page, `${ACCOUNTS}/usage`, { start_date: dayIn(-29), end_date: dayIn(0) }, () => openFresh(page, 'usage', 'subscription_accounts'));
    const found = body.accounts.find(({ account }: { account: Row }) => account['id'] === id);
    expect(found).toBeDefined();
    return found;
  };
  const periods = (of: Row): number => (of['billing_periods'] as unknown[]).length;
  const before = await report();
  expect(Number(before['fixed_cost'])).toBeCloseTo(200.5 * periods(before), 6);
  await expect(blockOf(page.getByRole('main'), 'subscription-accounts/usage')).toContainText('usage-seat');

  place = await accountsOf(page);
  const form = formOf(await openRow(place, id), 'save');
  await expect(fieldOf(form, 'label')).toHaveValue('Research');
  await fieldOf(form, 'monthly_fee').fill('300');
  await press(form, 'save');
  await saved(form);
  const changed = await row('subscription_accounts', { id: made['id'] });
  expect([Number(changed['monthly_fee']), changed['version']]).toEqual([300, 2]);
  expect({ ...steady(changed), monthly_fee: null }).toEqual({ ...steady(made), monthly_fee: null });
  await page.reload();
  await expect(fieldOf(formOf(await openRow(place, id), 'save'), 'monthly_fee')).toHaveValue('300');
  const after = await report();
  expect(Number(after['fixed_cost'])).toBeCloseTo(300 * periods(after), 6);

  place = await accountsOf(page);
  await act(place, 'delete', id);
  await expect(rowButton(place, text('actions.details'), id)).toHaveCount(0);
  expect((await row('subscription_accounts', { id: made['id'] }))['deleted_at']).not.toBeNull();
  await refused(page.request, 'GET', `${ACCOUNTS}/${id}`, 404, 'not_found');
});

proves(SUBSCRIBED, 'a_double_a_bad_fee_and_an_old_version_are_refused', async (page) => {
  const admin = await sessionOf(people().admin);
  const account = await makeAccount(admin, 'usage-double');
  await signIn(page, people().admin);
  const place = await accountsOf(page);
  const values = { name: 'usage-double-2', account_id: 'account-of-usage-double', monthly_fee: '20', billing_period_start: dayIn(0) };
  await unchanged('subscription_accounts', {}, async () => {
    const form = await addAccount(place, values);
    await expect(form.getByRole('alert').first()).toBeVisible();
    await lacking('D55', /Received: +[1-9]/, () =>
      expect(form.getByRole('alert').filter({ hasText: text('shell.conflict') })).toHaveCount(0, { timeout: 3_000 }),
    );
    await fieldOf(form, 'account_id').fill('usage-double-3');
    await fieldOf(form, 'monthly_fee').fill('a lot');
    await press(form, 'create');
    await expect(form.getByRole('alert').first()).toContainText('monthly_fee');
    const body = { name: 'usage-double-4', provider: 'chatgpt', account_id: 'usage-double-4', monthly_fee: '20', billing_period_start: dayIn(0) };
    await refused(admin, 'POST', ACCOUNTS, 409, 'conflict', { body: { ...body, account_id: values.account_id } });
    await refused(admin, 'POST', ACCOUNTS, 422, 'validation_failed', { body: { ...body, monthly_fee: '-1' } });
    await refused(admin, 'POST', ACCOUNTS, 422, 'validation_failed', { body: { ...body, provider: 'openai' } });
  });

  // Somebody else is faster: what they wrote stays.
  const fresh = await accountsOf(page);
  const form = formOf(await openRow(fresh, account.id), 'save');
  await expect(fieldOf(form, 'monthly_fee')).toHaveValue('30');
  await done(admin, 'PATCH', `${ACCOUNTS}/${account.id}`, { version: account.version, body: { label: 'faster' } });
  await unchanged('subscription_accounts', { id: uuid(account.id) }, async () => {
    await fieldOf(form, 'label').fill('slower');
    await press(form, 'save');
    await expect(form.getByRole('alert').first()).toContainText(text('shell.conflict'));
    await refused(admin, 'PATCH', `${ACCOUNTS}/${account.id}`, 409, 'version_conflict', { version: account.version, body: { label: 'slower' } });
  });
});

proves(SUBSCRIBED, 'an_organization_keeps_its_own_accounts_and_others_have_no_such_section', async (page) => {
  const { org_admin, platform_viewer, billing_admin, team_admin, member, viewer } = people();
  const admin = await sessionOf(people().admin);
  const shared = await makeAccount(admin, 'usage-of-the-platform');
  await signIn(page, org_admin);
  const place = await accountsOf(page);
  // The form starts with the organization of its reader.
  await addAccount(place, { name: 'usage-of-org', account_id: 'usage-of-org', monthly_fee: '10', billing_period_start: dayIn(0) });
  await expect.poll(async () => (await rows('subscription_accounts', { name: 'usage-of-org' })).length).toBe(1);
  const own = await row('subscription_accounts', { name: 'usage-of-org' });
  expect(own['owner_org']).toBe(uuid(org_admin.org_id));
  await expect(rowButton(place, text('actions.details'), ulid(String(own['id'])))).toBeVisible();
  await expect(rowButton(place, text('actions.details'), shared.id)).toHaveCount(0);
  const body = { name: 'usage-refused', provider: 'chatgpt', account_id: 'usage-refused', monthly_fee: '1', billing_period_start: dayIn(0) };
  await unchanged('subscription_accounts', {}, async () => {
    await refused(page.request, 'POST', ACCOUNTS, 403, 'forbidden', { body });
    await become(page, platform_viewer);
    const seen = await accountsOf(page);
    await expect(rowButton(seen, text('actions.details'), shared.id)).toBeVisible();
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
    await expect(rowButton(seen, text('kit.actions'), shared.id)).toHaveCount(0);
    await refused(page.request, 'POST', ACCOUNTS, 403, 'forbidden', { body });
    for (const who of [billing_admin, team_admin, member, viewer]) {
      await become(page, who);
      await openFresh(page, 'usage', TABS_FN);
      await expect(page.getByRole('link', { name: text('pages.usage.subscription_accounts'), exact: true })).toHaveCount(0);
      await refused(page.request, 'GET', ACCOUNTS, 403, 'forbidden');
      await refused(page.request, 'POST', ACCOUNTS, 403, 'forbidden', { body });
    }
  });
});

/** The form that asks for a file, opened by whoever is signed in. */
const exportForm = async (page: Page): Promise<Locator> => formOf(await openFresh(page, 'usage', 'export_with_progress'), 'export');

/** Asks for the days `from` to `to` of organization `org` as a `format`, and waits for the file; what the page
 * says of it, and what is in it. */
async function exported(page: Page, org: string, format: string, from: string, to: string): Promise<{ id: string; said: Record<string, string>; name: string; bytes: Buffer }> {
  const form = await exportForm(page);
  await fieldOf(form, 'org_id').fill(org);
  await fieldOf(form, 'format').selectOption(format);
  await fieldOf(form, 'from').fill(from);
  await fieldOf(form, 'to').fill(to);
  const sent = page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === EXPORTS);
  await press(form, 'export');
  expect((await sent).postDataJSON()).toEqual({ org_id: org, format, from, to: new Date(Date.parse(to) + 86_400_000).toISOString().slice(0, 10) });
  const progress = page.getByRole('status', { name: text('widgets.export_progress'), exact: true });
  const ready = progress.getByRole('button', { name: text('actions.download'), exact: true });
  await expect(ready).toBeVisible({ timeout: 60_000 });
  const said = Object.fromEntries((await cardFigures(progress)).map(({ column, value }) => [column, value]));
  const [file] = await Promise.all([page.waitForEvent('download'), ready.click()]);
  return { id: said[text('fields.id')] ?? '', said, name: file.suggestedFilename(), bytes: await readFile(await file.path()) };
}

proves(EXPORT, 'a_file_holds_every_row_of_the_days_chosen', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'usage-exported');
  const key = await newKey(admin, 'usage-exported');
  await chats(key.secret, model.name, 2);
  await booked(key.id, 2);
  await signIn(page, people().admin);
  const { id, said, name, bytes } = await exported(page, org_id, 'csv', dayIn(-1), dayIn(0));
  expect(name).toBe(`spend-export-${id}.csv.gz`);
  const [head = '', ...lines] = gunzipSync(bytes).toString().trim().split(/\r?\n/);
  const held = (await rows('spend_rollups', { scope_type: 'org_team', period_type: 'day' })).filter(
    ({ scope_id, period_start }) => String(scope_id).startsWith(`${org_id}:`) && String(period_start) >= dayIn(-1),
  );
  expect(lines).toHaveLength(held.length);
  const requests = head.split(',').findIndex((one) => /requests/i.test(one));
  expect(requests).toBeGreaterThan(-1);
  // The counts come last, behind every text that could hold a comma.
  const behind = head.split(',').length - requests;
  expect(lines.reduce((all, line) => all + Number(line.split(',').at(-behind)), 0)).toBe(sum(held, 'requests'));
  const job = await row('spend_exports', { id: uuid(id) });
  expect(job).toMatchObject({ org_id: uuid(org_id), format: 'csv', state: 'succeeded', row_count: held.length });
  expect(said).toMatchObject({
    [text('fields.state')]: 'succeeded',
    [text('fields.row_count')]: String(held.length),
    [text('fields.byte_count')]: String(job['byte_count']),
  });
  expect(bytes.length).toBe(job['byte_count']);

  // Of days without a call there is a file too: its head and no line.
  const empty = await exported(page, org_id, 'csv', dayIn(-9), dayIn(-8));
  expect(gunzipSync(empty.bytes).toString().trim()).toBe(head);
  const parquet = await exported(page, org_id, 'parquet', dayIn(-1), dayIn(0));
  expect(parquet.name).toBe(`spend-export-${parquet.id}.parquet.gz`);
  const whole = gunzipSync(parquet.bytes);
  expect([whole.subarray(0, 4).toString(), whole.subarray(-4).toString()]).toEqual(['PAR1', 'PAR1']);
  expect(parquet.said[text('fields.row_count')]).toBe(String(held.length));
});

proves(EXPORT, 'a_range_the_wrong_way_round_or_too_long_is_refused', async (page) => {
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  const form = await exportForm(page);
  await fieldOf(form, 'org_id').fill(org_id);
  await unchanged('spend_exports', {}, async () => {
    const sent = await sentTo(page, EXPORTS, async () => {
      await fieldOf(form, 'from').fill(dayIn(0));
      await fieldOf(form, 'to').fill(dayIn(-1));
      await press(form, 'export');
      await expect(form.getByRole('alert')).toHaveText(text('kit.windowOrder'));
      await fieldOf(form, 'from').fill(dayIn(-366));
      await fieldOf(form, 'to').fill(dayIn(0));
      await press(form, 'export');
      await expect(form.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '366'));
    });
    expect(sent).toEqual([]);
    const body = { org_id, format: 'csv', from: dayIn(0), to: dayIn(-1) };
    await refused(page.request, 'POST', EXPORTS, 422, 'validation_failed', { body });
    await refused(page.request, 'POST', EXPORTS, 422, 'validation_failed', { body: { ...body, to: dayIn(1), format: 'xlsx' } });
  });
});

proves(EXPORT, 'a_file_is_not_for_others_and_not_there_before_it_is_ready', async (page) => {
  // Files are written every ten seconds: once for the first, once for the two after it.
  test.setTimeout(120_000);
  const { org_admin, other_org, admin } = people();
  await signIn(page, admin);
  const context = page.request;
  const from = dayIn(-1);
  const to = dayIn(1);
  const body = { org_id: org_admin.org_id, format: 'csv', from, to };
  const finished = (one: string) =>
    expect.poll(async () => (await done(context, 'GET', `${EXPORTS}/${one}`)).state, { timeout: 60_000 }).toBe('succeeded');
  const form = await exportForm(page);
  await fieldOf(form, 'org_id').fill(org_admin.org_id);
  await fieldOf(form, 'format').selectOption('csv');
  await fieldOf(form, 'from').fill(dayIn(-1));
  await fieldOf(form, 'to').fill(dayIn(0));
  const { id } = await done(context, 'POST', EXPORTS, { body });
  await finished(id);
  // The next look is ten seconds away: until then these two wait, and a third one is too many.
  const waiting = [await done(context, 'POST', EXPORTS, { body }), await done(context, 'POST', EXPORTS, { body })];
  await refused(context, 'GET', `${EXPORTS}/${waiting[0].id}/download`, 409, 'state_conflict');
  const before = await rows('spend_exports', { org_id: uuid(org_admin.org_id) });
  expect((await wrote(page, EXPORTS, () => press(form, 'export'))).status).toBe(429);
  const seconds = text('shell.rateLimited').split('{{seconds}}');
  await expect(page.getByRole('region', { name: text('pages.usage.export_with_progress'), exact: true }).getByRole('alert')).toHaveText(new RegExp(`${seconds[0] ?? ''}\\d+${seconds[1] ?? ''}`));
  expect(idsOf(await rows('spend_exports', { org_id: uuid(org_admin.org_id) }))).toEqual(idsOf(before));
  for (const one of waiting) await finished(one.id);
  const own = await sessionOf(org_admin);
  await done(own, 'GET', `${EXPORTS}/${id}`);
  const elsewhere = { ...body, org_id: other_org.org_id };
  await unchanged('spend_exports', {}, async () => {
    await refused(own, 'POST', EXPORTS, 404, 'not_found', { body: elsewhere });
  });
  for (const who of [people().viewer, people().member, people().team_admin]) {
    const session = await sessionOf(who);
    await refused(session, 'GET', `${EXPORTS}/${id}`, 404, 'not_found');
    await refused(session, 'GET', `${EXPORTS}/${id}/download`, 404, 'not_found');
  }
});

proves(EXPORT, 'who_may_not_export_is_not_offered_it', async (page) => {
  const { team_admin, member, viewer } = people();
  for (const who of [team_admin, member, viewer]) {
    await become(page, who);
    const form = await exportForm(page);
    const body = { org_id: people().org_admin.org_id, format: 'csv', from: dayIn(0), to: dayIn(1) };
    await unchanged('spend_exports', {}, () => refused(page.request, 'POST', EXPORTS, 404, 'not_found', { body }));
    await lacking('D73', /Received: +1/, () => expect(form).toHaveCount(0, { timeout: 3_000 }));
  }
});

// model-insights

const INSIGHTS = 'model-insights/daily_weekly_share_and_change';

/** The first day, a Monday, of the UTC week that `day` is in. */
function weekOf(day: string): string {
  const at = new Date(day);
  return new Date(at.getTime() - ((at.getUTCDay() + 6) % 7) * 86_400_000).toISOString().slice(0, 10);
}

proves(INSIGHTS, 'days_or_weeks_are_asked_for_and_agree_with_what_was_booked', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'insights-model');
  const key = await newKey(admin, 'insights-model');
  await chats(key.secret, model.name, 3);
  await booked(key.id, 3);
  await counted(key.id, 3);
  await signIn(page, people().admin);
  const path = `${ANALYTICS}/model-insights`;
  const last30 = { from: dayIn(-29), to: dayIn(0) };
  const mine = (body: Reply['body']): Row[] => body.items.filter((one: Row) => one['model_group_id'] === model.group);
  const opened = await asked(page, path, { ...last30, granularity: undefined }, () => page.goto(consoleUrl('/model-insights')));
  const figures = { provider: 'openai', requests: 3, successful_requests: 3, failed_requests: 0, prompt_tokens: 3000, completion_tokens: 300 };
  expect(mine(opened.body)).toHaveLength(1);
  expect(mine(opened.body)[0]).toMatchObject({ period: dayIn(0), ...figures });
  expect(Number(mine(opened.body)[0]?.['spend'])).toBeCloseTo(3 * 0.0035, 6);

  const section = await openSection(page, 'model-insights', 'daily_weekly_share_and_change');
  const weekly = await asked(page, path, { ...last30, granularity: 'week' }, () => filterBy(section, 'granularity', 'week'));
  expect(mine(weekly.body)).toHaveLength(1);
  expect(mine(weekly.body)[0]).toMatchObject({ period: weekOf(dayIn(0)), ...figures });
  const line = section.getByRole('table').getByRole('row').filter({ hasText: model.name });
  await expect(line).toHaveCount(1);
  await expect(line).toContainText(weekOf(dayIn(0)));
  // Every week together has what was booked for the organizations in these days.
  const held = await rows('spend_rollups', { scope_type: 'org', period_type: 'day', resource_kind: 'model_group' });
  expect(sum(weekly.body.items, 'spend')).toBeCloseTo(sum(held.filter(({ period_start }) => String(period_start) >= last30.from), 'cost'), 6);
  await asked(page, path, { ...last30, granularity: 'day' }, () => filterBy(section, 'granularity', 'day'));

  const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8), granularity: 'day' }, () => dates(section, dayIn(-9), dayIn(-8)));
  expect(earlier.body.items).toEqual([]);
  await expect(section.getByRole('table')).toContainText(text('table.empty'));
  await refusesLonger(section, path, 366);
  await refused(admin, 'GET', `${path}?from=${dayIn(-366)}&to=${dayIn(0)}`, 422, 'validation_failed');
  await refused(admin, 'GET', `${path}?from=${dayIn(0)}&to=${dayIn(0)}&granularity=year`, 400, 'invalid_request');
});

proves(INSIGHTS, 'the_share_of_each_model_is_shown', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'insights-share');
  const key = await newKey(admin, 'insights-share');
  await chats(key.secret, model.name, 1);
  await counted(key.id, 1);
  await signIn(page, people().admin);
  const section = await openFresh(page, 'model-insights', 'daily_weekly_share_and_change');
  await expect(section.getByRole('table').getByRole('row').filter({ hasText: model.name })).toHaveCount(1);
  for (const column of [/share/i, /change/i]) {
    await lacking('D160', /element\(s\) not found/, () =>
      expect(section.getByRole('columnheader', { name: column }).first()).toBeVisible({ timeout: 3_000 }),
    );
  }
});

proves(INSIGHTS, 'each_reader_sees_the_models_of_its_own_scope', async (page) => {
  test.setTimeout(120_000);
  const { platform_viewer, billing_admin, org_admin, team_admin, member, viewer } = people();
  const admin = await sessionOf(people().admin);
  const [near, far] = [await makeModel(admin, 'insights-near'), await makeModel(admin, 'insights-far')];
  const inside = await newKey(admin, 'insights-near');
  const outside = await newKey(admin, 'insights-far', { team_id: await makeTeam(admin, 'insights-far') });
  await chats(inside.secret, near.name, 1);
  await chats(outside.secret, far.name, 1);
  await counted(inside.id, 1);
  await counted(outside.id, 1);
  const path = `${ANALYTICS}/model-insights?from=${dayIn(0)}&to=${dayIn(0)}`;
  for (const [who, sees] of [
    [platform_viewer, true],
    [billing_admin, true],
    [org_admin, true],
    [team_admin, false],
  ] as const) {
    const groups = (await done(await sessionOf(who), 'GET', path)).items.map((one: Row) => one['model_group_id']);
    expect([groups.includes(near.group), groups.includes(far.group)], who.email).toEqual([true, sees]);
  }
  for (const who of [member, viewer]) {
    await become(page, who);
    await page.goto(consoleUrl('/model-insights'));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
    await refused(page.request, 'GET', path, 403, 'forbidden');
  }
});

// logs

const REQUESTS = 'logs/request_logs_filter_detail_session_body_permission';
const AUDIT = 'logs/audit_logs';
const DELETED_KEYS = 'logs/deleted_keys';
const DELETED_TEAMS = 'logs/deleted_teams';
const SAMPLED = 'logs/sampled_data_notice';

const REQUESTS_FN = 'request_logs_filter_detail_session_body_permission';
const REQUEST_LOGS = '/admin/v1/request-logs';
const AUDIT_LOGS = '/admin/v1/audit-logs';
const LOGGING = '/admin/v1/settings/request-logging';
const KEYS = '/admin/v1/keys';
const TEAMS = '/admin/v1/teams';

/** The filters that have a name of their own as filters. */
const NAMED = ['api_key_id', 'model_group_id', 'http_status', 'session_id', 'request_id_prefix', 'trace_id', 'guardrail_id', 'actor_id', 'target_id'];
/** The filters of a text, which are taken once the reader says so. */
const TYPED = ['actor_id', 'target_kind', 'target_id', 'action', 'name', 'start_date', 'end_date'];

/** Narrows the list in `place` by its filter `name`, wherever it offers it. */
async function narrow(place: Locator, name: string, value: string): Promise<void> {
  if (name === 'outcome') return filterBy(place, name, value);
  const bar = place.getByRole('search');
  const label = text(`${NAMED.includes(name) ? 'filters' : 'fields'}.${name}`);
  const own = bar.getByRole('button', { name: label, exact: true });
  await expect(bar.getByRole('button').first()).toBeVisible();
  if ((await own.count()) > 0) {
    await own.click();
    const input = bar.getByLabel(label, { exact: true });
    await input.fill(value);
    if (TYPED.includes(name)) await input.press('Enter');
    return;
  }
  const more = text('kit.moreFilters');
  await bar.getByRole('button', { name: more, exact: true }).click();
  const form = bar.getByRole('form', { name: more, exact: true });
  await form.getByLabel(label, { exact: true }).fill(value);
  await press(form, 'filter');
}

/** Takes all filters away; once that is done they have their own names again. */
async function clearFilters(place: Locator): Promise<void> {
  const clear = place.getByRole('button', { name: text('kit.clearFilters'), exact: true });
  await clear.click();
  await expect(clear).toHaveCount(0);
}

/** Every row of the list at `path` in `place`, page after page, once `asks` has it read with `query`. Each page
 * shows what the gateway answered it with. */
async function everyEntry(
  place: Locator,
  path: string,
  query: Readonly<Record<string, string | undefined>>,
  asks: () => Promise<unknown>,
  id = 'id',
): Promise<Row[]> {
  const page = place.page();
  const next = place.getByRole('button', { name: text('kit.nextPage'), exact: true });
  const entries: Row[] = [];
  let { body } = await asked(page, path, { ...query, cursor: undefined }, asks);
  for (;;) {
    await expect.poll(() => idsIn(place)).toEqual(body.items.map((one: Row) => one[id]));
    entries.push(...body.items);
    if (body.next_cursor === null) return entries;
    ({ body } = await asked(page, path, { ...query, cursor: body.next_cursor }, () => next.click()));
  }
}

/** The ids of `entries` as a list of the management API has them, in order. */
const listedIn = (entries: readonly Row[], id = 'id'): string[] => entries.map((one) => String(one[id])).sort();

/** Calls until the answer has a status like `status`; the id it says the request has. */
async function answered(status: string, calls: () => Promise<Reply>): Promise<string> {
  let last: Reply | undefined;
  await expect
    .poll(async () => {
      last = await calls();
      return String(last.status);
    })
    .toMatch(new RegExp(`^${status}$`));
  const id = last?.headers['x-request-id'];
  if (id === undefined) throw new Error('the answer names no request');
  return id;
}

/** Calls tool `tool` of server `server` until it answers; the id its request is recorded under, since the answer does
 * not name it (D162). `key` has not called the tool before. */
async function toolLogged({ id, secret }: { id: string; secret: string }, server: string, tool: string): Promise<string> {
  await expect.poll(async () => (await callTool(secret, `${server}-${tool}`)).status).toBe(200);
  let made: Row[] = [];
  await expect
    .poll(async () => {
      const held = await rows('request_logs', { key_id: uuid(id) });
      made = held.filter((one) => one['http_status'] === 200 && String(one['tool_name']).endsWith(tool));
      return made.length;
    }, { timeout: 30_000 })
    .toBe(1);
  return String(made[0]?.['request_id']);
}

/** What is recorded of request `id`, once it is. */
async function logged(id: string): Promise<Row> {
  await expect.poll(async () => (await rows('request_logs', { request_id: id })).length, { timeout: 30_000 }).toBe(1);
  return row('request_logs', { request_id: id });
}

/** Has requests recorded as `policy` says while `does` runs, and as before after it. */
async function recording(admin: APIRequestContext, policy: Row, does: () => Promise<void>): Promise<void> {
  const write = async (value: Row): Promise<Row | null | undefined> => {
    const { body, headers } = await send(admin, 'GET', LOGGING);
    const { etag } = headers;
    await done(admin, 'PUT', LOGGING, { body: value, ...(etag === undefined ? {} : { headers: { 'if-match': etag } }) });
    await settled();
    return body.value;
  };
  const before = await write(policy);
  try {
    await does();
  } finally {
    await write(before ?? {});
  }
}

/** A server of the tools `echo` and `whoami`, which every key that may use tools may use. */
async function makeServer(admin: APIRequestContext, name: string, price = '0'): Promise<{ id: string; asked: () => Promise<unknown[]> }> {
  const { url, asked: heard } = await toolServer();
  const body = { owner_org: null, name, transport: 'http', url, auth: { kind: 'none' }, default_cost_per_query: price, visibility: 'all_keys' };
  return { id: (await done(admin, 'POST', '/admin/v1/mcp-servers', { body })).id, asked: heard };
}

const callTool = (secret: string, name: string): Promise<Reply> =>
  call(secret, '/mcp-rest/tools/call', { name, arguments: { text: 'hello' } });

/** A guardrail of the organization of `org_admin` that lets no chat pass that says `word`; its id. */
const makeGuardrail = async (admin: APIRequestContext, name: string, word: string): Promise<string> =>
  (
    await done(admin, 'POST', '/admin/v1/guardrails', {
      body: {
        owner_org: people().org_admin.org_id,
        name,
        driver: 'banned_keywords',
        modes: ['pre_call'],
        params: { keywords: [word] },
        default_on: true,
      },
    })
  ).id;

const says = (content: string): Row => ({ messages: [{ role: 'user', content }] });

proves(REQUESTS, 'each_filter_lists_the_requests_the_database_has_for_it', async (page) => {
  // Seven kinds of requests have to be made and recorded before the first of the filters.
  test.setTimeout(300_000);
  const { org_id } = people().org_admin;
  const { user_id } = people().member;
  const admin = await sessionOf(people().admin);
  const name = 'logs-filters';
  await done(admin, 'POST', '/admin/v1/tags', { body: { org_id, name } });
  const team = await makeTeam(admin, name, [name]);
  const tagged = await makeModel(admin, name, undefined, { tags: [name] });
  const slow = await makeModel(admin, 'logs-slow', await standIn({ ...chatAnswer(), delay_ms: 1_200 }));
  const broken = await makeModel(admin, 'logs-broken', await standIn({ status: 500, json: { error: { message: 'out of order' } } }));
  await makeServer(admin, 'logs_filters');
  const { id, secret } = await newKey(admin, name, { team_id: team, scopes: ['inference', 'mcp'] });
  const owned = await newKey(admin, 'logs-owned', { owner: { user_id } });
  const guardrail = await makeGuardrail(admin, name, 'logs-marzipan');
  try {
    await settled();
    const trace = randomUUID().replaceAll('-', '');
    const body = { model: tagged.name, ...says('hello'), litellm: { tags: [name], session_id: 'logs-filters-session' } };
    const traceparent = `00-${trace}-${trace.slice(0, 16)}-01`;
    const whole = await answered('200', () => call(secret, '/v1/chat/completions', body, { traceparent }));
    const ids = [
      whole,
      await answered('200', () => chat(secret, slow.name)),
      await answered('200', () => chat(owned.secret, slow.name)),
      await answered('5..', () => chat(secret, broken.name)),
      await answered('404', () => chat(secret, 'logs-not-there')),
      await answered('400', () => chat(secret, slow.name, says('some logs-marzipan'))),
      await toolLogged({ id, secret }, 'logs_filters', 'echo'),
    ];
    for (const one of ids) await logged(one);
    const { route_family } = await logged(whole);
    const tool = String((await rows('request_logs', { key_id: uuid(id) })).find((one) => one['tool_name'] !== null)?.['tool_name']);

    const filters: [string, string, (of: Row) => boolean][] = [
      ['team_id', team, (of) => of['team_id'] === uuid(team)],
      ['key_id', id, (of) => of['key_id'] === uuid(id)],
      ['model_group_id', slow.group, (of) => of['served_group_id'] === uuid(slow.group)],
      ['outcome', 'upstream_error', (of) => of['outcome'] === 'upstream_error'],
      ['org_id', org_id, (of) => of['org_id'] === uuid(org_id)],
      ['user_id', user_id, (of) => of['user_id'] === uuid(user_id)],
      ['provider', 'openai', (of) => of['provider'] === 'openai'],
      ['route_family', String(route_family), (of) => of['route_family'] === route_family],
      ['http_status', '404', (of) => of['http_status'] === 404],
      ['min_duration_ms', '1000', (of) => Number(of['duration_ms']) >= 1000],
      ['session_id', 'logs-filters-session', (of) => of['session_id'] === 'logs-filters-session'],
      ['request_id_prefix', whole.slice(0, -2), (of) => String(of['request_id']).startsWith(whole.slice(0, -2))],
      ['trace_id', trace, (of) => of['trace_id'] === trace],
      ['tag', name, (of) => (of['tags'] as string[]).includes(name)],
      ['guardrail_id', guardrail, (of) => ((of['guardrail_ids'] ?? []) as string[]).includes(uuid(guardrail))],
      ['tool', tool, (of) => of['tool_name'] === tool],
    ];
    await signIn(page, people().admin);
    const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
    await expect(place.getByRole('table')).toBeVisible();
    for (const [filter, value, holds] of filters) {
      const entries = await everyEntry(place, REQUEST_LOGS, { [filter]: value }, () => narrow(place, filter, value), 'request_id');
      expect(entries.length, filter).toBeGreaterThan(0);
      expect(listedIn(entries, 'request_id'), filter).toEqual(listedIn((await rows('request_logs')).filter(holds), 'request_id'));
      const times = entries.map((one) => Date.parse(String(one['started_at'])));
      expect(times, filter).toEqual(times.toSorted((a, b) => b - a));
      expect(new URL(page.url()).searchParams.get(filter)).toBe(value);
      await clearFilters(place);
    }
    // Two of them together are both asked for.
    await narrow(place, 'key_id', id);
    const both = await everyEntry(place, REQUEST_LOGS, { key_id: id, outcome: 'success' }, () => narrow(place, 'outcome', 'success'), 'request_id');
    const held = (await rows('request_logs', { key_id: uuid(id) })).filter((one) => one['outcome'] === 'success');
    expect(listedIn(both, 'request_id')).toEqual(listedIn(held, 'request_id'));
  } finally {
    await done(admin, 'DELETE', `/admin/v1/guardrails/${guardrail}`);
  }
});

proves(REQUESTS, 'a_shortcut_is_the_filter_it_stands_for', async (page) => {
  const refusedKey = await answered('401', () => chat(`sk-${randomUUID()}`, 'logs-nobody'));
  await logged(refusedKey);
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
  const shortcuts = place.getByRole('group', { name: text('kit.shortcuts'), exact: true });
  const button = (key: string) => shortcuts.getByRole('button', { name: text(`shortcuts.${key}`), exact: true });
  await expect(button('all')).toHaveAttribute('aria-pressed', 'true');
  const kinds: [string, string, string, (of: Row) => boolean][] = [
    ['key_refused', 'outcome', 'rejected_auth', (of) => of['outcome'] === 'rejected_auth'],
    ['too_many', 'outcome', 'rejected_rate_limit', (of) => of['outcome'] === 'rejected_rate_limit'],
    ['provider_error', 'outcome', 'upstream_error', (of) => of['outcome'] === 'upstream_error'],
    ['blocked', 'outcome', 'blocked_by_guardrail', (of) => of['outcome'] === 'blocked_by_guardrail'],
    ['slow', 'min_duration_ms', '10000', (of) => Number(of['duration_ms']) >= 10_000],
  ];
  for (const [key, filter, value, holds] of kinds) {
    const other = filter === 'outcome' ? 'min_duration_ms' : 'outcome';
    const entries = await everyEntry(place, REQUEST_LOGS, { [filter]: value, [other]: undefined }, () => button(key).click(), 'request_id');
    expect(listedIn(entries, 'request_id'), key).toEqual(listedIn((await rows('request_logs')).filter(holds), 'request_id'));
    if (key === 'key_refused') expect(listedIn(entries, 'request_id')).toContain(refusedKey);
    await expect(button(key)).toHaveAttribute('aria-pressed', 'true');
    await expect(button('all')).toHaveAttribute('aria-pressed', 'false');
  }
  await asked(page, REQUEST_LOGS, { outcome: undefined, min_duration_ms: undefined }, () => button('all').click());
  await expect(button('all')).toHaveAttribute('aria-pressed', 'true');
});

proves(REQUESTS, 'more_requests_than_a_page_are_turned_without_gaps_or_repeats', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'logs-paged');
  const key = await newKey(admin, 'logs-paged');
  await chats(key.secret, model.name, 104);
  await expect
    .poll(async () => (await rows('request_logs', { key_id: uuid(key.id) })).filter((one) => one['http_status'] === 200).length, { timeout: 30_000 })
    .toBe(104);
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
  await expect(place.getByRole('table')).toBeVisible();
  const entries = await everyEntry(place, REQUEST_LOGS, { key_id: key.id }, () => narrow(place, 'key_id', key.id), 'request_id');
  expect(entries.length).toBeGreaterThan(100);
  expect(listedIn(entries, 'request_id')).toEqual(listedIn(await rows('request_logs', { key_id: uuid(key.id) }), 'request_id'));
  const back = place.getByRole('button', { name: text('kit.previousPage'), exact: true });
  await back.click();
  await expect.poll(() => idsIn(place)).toEqual(entries.slice(50, 100).map((one) => one['request_id']));
});

proves(REQUESTS, 'a_request_opens_with_its_body_and_reading_it_is_audited', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'logs-body', await standIn(chatAnswer('the answer about nougat')));
  const key = await newKey(admin, 'logs-body');
  await settled();
  const bare = await answered('200', () => chat(key.secret, model.name));
  expect((await logged(bare))['body_stored']).toBe(false);
  await recording(admin, { body_mode: 'all' }, async () => {
    let id = '';
    await expect
      .poll(async () => {
        id = await answered('200', () => chat(key.secret, model.name, says('a question about nougat')));
        return (await logged(id))['body_stored'];
      }, { timeout: 60_000 })
      .toBe(true);
    const held = await logged(id);
    await signIn(page, people().admin);
    const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
    await expect(place.getByRole('table')).toBeVisible();
    await asked(page, REQUEST_LOGS, { key_id: key.id }, () => narrow(place, 'key_id', key.id));
    const read = await asked(page, `${REQUEST_LOGS}/${id}`, {}, () => openRow(place, id));
    expect(read.body).toMatchObject({ request_id: id, key_id: key.id, served_group_id: model.group, http_status: 200, outcome: 'success', provider: 'openai' });
    expect([read.body.duration_ms, read.body.route_family, read.body.trace_id]).toEqual([held['duration_ms'], held['route_family'], held['trace_id']]);
    const panel = place.getByRole('group', { name: new RegExp(`^${text('logs.request_at').replace('{{time}}', '')}`) });
    const facts = Object.fromEntries((await cardFigures(panel)).map(({ column, value }) => [column, value]));
    expect(facts[text('logs.fact.model')]).toContain(model.name);
    expect(facts[text('logs.fact.status')]).toContain('200');
    expect(await panel.innerText()).toContain(id);

    const reads = async () => (await rows('audit_log', { action: 'request_logs.read_body' })).filter((one) => one['target_id'] === id);
    expect(await reads()).toEqual([]);
    await press(panel, 'view_body');
    const body = panel.locator('pre').last();
    await expect(body).toContainText('a question about nougat');
    await expect(body).toContainText('the answer about nougat');
    await expect.poll(async () => (await reads()).length).toBe(1);
    expect((await reads())[0]).toMatchObject({ actor_kind: 'user', target_kind: 'request_log', org_id: uuid(people().org_admin.org_id) });

    // Of a request whose body was not kept there is nothing to read, and the page says so.
    const without = await openRow(place, bare);
    await press(without, 'view_body');
    await expect(without.getByRole('alert')).toContainText('not_found');
    await refused(page.request, 'GET', `${REQUEST_LOGS}/${bare}/body`, 404, 'not_found');
  });
});

proves(REQUESTS, 'a_session_lists_its_requests_and_no_others', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'logs-session');
  const key = await newKey(admin, 'logs-session');
  await settled();
  const within = (session_id: string) => answered('200', () => chat(key.secret, model.name, { litellm: { session_id } }));
  const mine = [await within('logs-one-session'), await within('logs-one-session'), await within('logs-one-session')];
  const other = await within('logs-other-session');
  for (const id of [...mine, other]) await logged(id);
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'sessions/{session_id}/request-logs');
  const chooser = place.getByRole('form', { name: text('kit.chooser'), exact: true });
  const load = async (session: string) => {
    await fieldOf(chooser, 'session_id').fill(session);
    await press(chooser, 'load');
  };
  const entries = await everyEntry(place, '/admin/v1/sessions/logs-one-session/request-logs', {}, () => load('logs-one-session'), 'request_id');
  const held = await rows('request_logs', { session_id: 'logs-one-session' });
  expect(listedIn(entries, 'request_id')).toEqual(listedIn(held, 'request_id'));
  expect(listedIn(entries, 'request_id')).toEqual([...mine].sort());
  const times = entries.map((one) => Date.parse(String(one['started_at'])));
  expect([times.toSorted((a, b) => a - b), times.toSorted((a, b) => b - a)]).toContainEqual(times);
  const none = await asked(page, '/admin/v1/sessions/logs-no-session/request-logs', {}, () => load('logs-no-session'));
  expect(none.body.items).toEqual([]);
  await expect(place.getByRole('table')).toContainText(text('table.empty'));
});

proves(REQUESTS, 'a_long_range_has_to_be_narrowed_and_a_longer_one_is_refused', async (page) => {
  const admin = await sessionOf(people().admin);
  const key = await newKey(admin, 'logs-range');
  await signIn(page, people().admin);
  const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
  await expect(place.getByRole('table').or(place.getByText(text('kit.emptyWindow'))).first()).toBeVisible();
  const wide = text('kit.windowTooWide').split('{{names}}')[0]?.replace('{{days}}', '7') ?? '';
  let sent = await sentTo(page, REQUEST_LOGS, async () => {
    await dates(place, momentIn(-8), momentIn(0));
    await expect(place.getByRole('alert')).toContainText(wide);
  });
  expect(sent).toEqual([]);
  await page.reload();
  await asked(page, REQUEST_LOGS, { key_id: key.id }, () => narrow(place, 'key_id', key.id));
  const { query } = await asked(page, REQUEST_LOGS, { key_id: key.id }, () => dates(place, momentIn(-8), momentIn(0)));
  expect(Math.round((Date.parse(query['to'] ?? '') - Date.parse(query['from'] ?? '')) / 86_400_000)).toBe(8);
  sent = await sentTo(page, REQUEST_LOGS, async () => {
    await dates(place, momentIn(-32), momentIn(0));
    await expect(place.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '31'));
  });
  expect(sent).toEqual([]);
  await refused(admin, 'GET', `${REQUEST_LOGS}?from=${instantIn(-8)}&to=${instantIn(0)}`, 422, 'validation_failed');
  await refused(admin, 'GET', `${REQUEST_LOGS}?from=${instantIn(-32)}&to=${instantIn(0)}&key_id=${key.id}`, 422, 'validation_failed');
});

proves(REQUESTS, 'each_reader_sees_the_requests_of_its_scope_and_only_the_platform_a_body', async (page) => {
  test.setTimeout(180_000);
  const { admin, platform_viewer, billing_admin, org_admin, team_admin, member, viewer, other_org } = people();
  const by = await sessionOf(admin);
  const own = await newKey(by, 'logs-of-member', { owner: { user_id: member.user_id } });
  const team = await newKey(by, 'logs-of-team');
  const org = await newKey(by, 'logs-of-org', { team_id: await makeTeam(by, 'logs-of-org') });
  const foreign = await newKey(by, 'logs-of-others', { team_id: other_org.team_id, owner: { user_id: people().dual.user_id } });
  await settled();
  const requests: string[] = [];
  for (const { secret } of [own, team, org, foreign]) requests.push(await answered('404', () => chat(secret, 'logs-not-there')));
  for (const id of requests) await logged(id);
  for (const [who, sees] of [
    [platform_viewer, 4],
    [billing_admin, 4],
    [org_admin, 3],
    [team_admin, 2],
    [member, 1],
  ] as const) {
    await become(page, who);
    const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
    const [mine = ''] = requests;
    const panel = await openRow(place, mine);
    await expect(panel.getByText(mine).first()).toBeVisible();
    await expect(panel.getByRole('button', { name: text('actions.view_body'), exact: true })).toHaveCount(0);
    await refused(page.request, 'GET', `${REQUEST_LOGS}/${mine}/body`, 403, 'forbidden');
    for (const [n, id] of requests.entries()) {
      if (n < sees) expect((await done(page.request, 'GET', `${REQUEST_LOGS}/${id}`)).request_id).toBe(id);
      else await refused(page.request, 'GET', `${REQUEST_LOGS}/${id}`, 404, 'not_found');
    }
  }
  await become(page, viewer);
  await page.goto(consoleUrl('/logs'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
});

/** The rows of the audit log at least as old as the page that is open. */
const audited = async (): Promise<Row[]> => rows('audit_log');

proves(AUDIT, 'what_was_done_to_an_object_is_listed_with_who_did_it', async (page) => {
  await signIn(page, people().admin);
  const admin = page.request;
  const { id } = await done(admin, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: null, name: 'logs-audited' } });
  const { version } = await done(admin, 'GET', `/admin/v1/model-groups/${id}`);
  await done(admin, 'PATCH', `/admin/v1/model-groups/${id}`, { version, body: { name: 'logs-audited-2' } });
  await done(admin, 'DELETE', `/admin/v1/model-groups/${id}`, { version: Number(version) + 1 });
  const section = await openFresh(page, 'logs', 'audit_logs');
  await expect(section.getByRole('table')).toBeVisible();
  const entries = await everyEntry(section, AUDIT_LOGS, { target_id: id }, () => narrow(section, 'target_id', id));
  const held = (await audited()).filter((one) => one['target_id'] === id);
  expect(held).toHaveLength(3);
  expect(listedIn(entries)).toEqual(idsOf(held));
  expect(entries.map((one) => one['action']).toSorted()).toEqual(['model_group.create', 'model_group.delete', 'model_group.update']);
  const { user_id } = await done(admin, 'GET', '/admin/v1/me');
  for (const entry of entries) {
    const at = held.find((one) => ulid(String(one['id'])) === entry['id']);
    expect(entry).toMatchObject({ action: at?.['action'], target_kind: at?.['target_kind'], target_id: id, actor_kind: 'user', actor_id: user_id });
    const read = await asked(page, `${AUDIT_LOGS}/${String(entry['id'])}`, {}, () => openRow(section, String(entry['id'])));
    expect(read.body).toMatchObject(entry);
  }
});

proves(AUDIT, 'each_filter_lists_the_rows_the_database_has_for_it', async (page) => {
  test.setTimeout(180_000);
  const { org_admin } = people();
  const own = await sessionOf(org_admin);
  // More than a page of one kind, all by one person in one organization.
  for (let n = 0; n < 55; n += 1) await done(own, 'POST', '/admin/v1/tags', { body: { org_id: org_admin.org_id, name: `logs-audit-${n}` } });
  const [last] = (await rows('audit_log', { actor_id: org_admin.user_id })).filter((one) => one['target_kind'] === 'tag');
  expect(last).toBeDefined();
  const { action, target_kind, target_id } = last as { action: string; target_kind: string; target_id: string };
  await signIn(page, people().admin);
  const section = await openFresh(page, 'logs', 'audit_logs');
  await expect(section.getByRole('table')).toBeVisible();
  const filters: [string, string, (of: Row) => boolean][] = [
    ['org_id', org_admin.org_id, (of) => of['org_id'] === uuid(org_admin.org_id)],
    ['actor_id', org_admin.user_id, (of) => of['actor_id'] === org_admin.user_id],
    ['target_kind', target_kind, (of) => of['target_kind'] === target_kind],
    ['target_id', target_id, (of) => of['target_id'] === target_id],
    ['action', action, (of) => of['action'] === action],
  ];
  for (const [filter, value, holds] of filters) {
    const entries = await everyEntry(section, AUDIT_LOGS, { [filter]: value }, () => narrow(section, filter, value));
    const held = (await audited()).filter(holds);
    expect(held.length, filter).toBeGreaterThan(filter === 'target_id' ? 0 : 50);
    expect(listedIn(entries), filter).toEqual(idsOf(held));
    await asked(page, AUDIT_LOGS, { [filter]: undefined }, () => clearFilters(section));
  }
  const sent = await sentTo(page, AUDIT_LOGS, async () => {
    await dates(section, momentIn(-32), momentIn(0));
    await expect(section.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '31'));
  });
  expect(sent).toEqual([]);
  await refused(page.request, 'GET', `${AUDIT_LOGS}?from=${instantIn(-32)}&to=${instantIn(0)}`, 422, 'validation_failed');
});

proves(AUDIT, 'an_organization_reads_its_own_rows_and_others_have_no_such_section', async (page) => {
  const { admin, platform_viewer, org_admin, billing_admin, team_admin, member, other_org } = people();
  const by = await sessionOf(admin);
  const [here, there] = [
    await done(by, 'POST', '/admin/v1/tags', { body: { org_id: org_admin.org_id, name: 'logs-audit-here' } }),
    await done(by, 'POST', '/admin/v1/tags', { body: { org_id: other_org.org_id, name: 'logs-audit-there' } }),
  ];
  const entryOf = async (id: string): Promise<string> => ulid(String((await row('audit_log', { target_id: id }))['id']));
  const [near, far] = [await entryOf(here.id), await entryOf(there.id)];
  await signIn(page, org_admin);
  const section = await openFresh(page, 'logs', 'audit_logs');
  await expect(section.getByRole('table')).toBeVisible();
  const seen = await asked(page, AUDIT_LOGS, { target_id: here.id }, () => narrow(section, 'target_id', here.id));
  expect(seen.body.items.map((one: Row) => one['id'])).toEqual([near]);
  await clearFilters(section);
  const unseen = await asked(page, AUDIT_LOGS, { target_id: there.id }, () => narrow(section, 'target_id', there.id));
  expect(unseen.body.items).toEqual([]);
  await done(page.request, 'GET', `${AUDIT_LOGS}/${near}`);
  await refused(page.request, 'GET', `${AUDIT_LOGS}/${far}`, 404, 'not_found');
  const all = await sessionOf(platform_viewer);
  for (const id of [near, far]) await done(all, 'GET', `${AUDIT_LOGS}/${id}`);
  for (const who of [billing_admin, team_admin, member]) {
    await become(page, who);
    await openFresh(page, 'logs', REQUESTS_FN);
    await expect(page.getByRole('link', { name: text('pages.logs.audit_logs'), exact: true })).toHaveCount(0);
    await refused(page.request, 'GET', `${AUDIT_LOGS}?from=${instantIn(-1)}&to=${instantIn(0)}`, 403, 'forbidden');
  }
});

/** While the gateway does not answer, the list at `path` in section `fn` says so; it is read again when asked to. */
async function saysWhenAway(page: Page, fn: string, path: string): Promise<void> {
  const away = (url: URL) => url.pathname === path;
  await page.route(away, (route) => route.abort());
  const section = await openFresh(page, 'logs', fn);
  await expect(section.getByRole('alert')).toContainText(text('shell.failed'));
  await page.unroute(away);
  const { status } = await asked(page, path, { state: 'deleted' }, () => press(section, 'retry'));
  expect(status).toBe(200);
  await expect(section.getByRole('table')).toBeVisible();
  await expect(section.getByRole('alert')).toHaveCount(0);
}

proves(DELETED_KEYS, 'the_list_is_that_of_the_deleted_keys_of_the_database', async (page) => {
  const { admin, org_admin, billing_admin } = people();
  const by = await sessionOf(admin);
  const model = await makeModel(by, 'logs-gone-key');
  const [gone, kept] = [await newKey(by, 'logs-gone-key'), await newKey(by, 'logs-kept-key')];
  await chatIs(gone.secret, model.name, 200);
  await signIn(page, admin);
  await act(await openFresh(page, 'api-keys', 'list_filter_search'), 'revoke', gone.id);
  await expect.poll(async () => (await keyRow(gone.id))['state']).toBe('revoked');
  await chatIs(gone.secret, model.name, 401);
  await chatIs(kept.secret, model.name, 200);
  let entries: Row[] = [];
  const { body } = await asked(page, KEYS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_keys'));
  entries = body.items;
  const held = (await rows('api_keys')).filter((one) => one['deleted_at'] !== null);
  expect(listedIn(entries)).toEqual(idsOf(held));
  expect(listedIn(entries)).not.toContain(kept.id);
  const section = await openSection(page, 'logs', 'deleted_keys');
  await lacking('D161', /Received: +0/, () => expect(rowButton(section, text('actions.details'), gone.id)).toHaveCount(1, { timeout: 3_000 }));

  await refused(page.request, 'GET', `${KEYS}?state=deleted&limit=0`, 400, 'invalid_request');
  await saysWhenAway(page, 'deleted_keys', KEYS);
  for (const who of [org_admin, billing_admin]) {
    const { items } = await done(await sessionOf(who), 'GET', `${KEYS}?state=deleted`);
    expect(items.every((one: Row) => one['id'] !== kept.id)).toBe(true);
  }
  await become(page, billing_admin);
  const none = await asked(page, KEYS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_keys'));
  expect([none.status, none.body.items]).toEqual([200, []]);
});

proves(DELETED_TEAMS, 'the_list_is_that_of_the_deleted_teams_of_the_database', async (page) => {
  const { admin, platform_viewer, org_admin, member, billing_admin, other_org } = people();
  const by = await sessionOf(admin);
  const [gone, kept] = [await makeTeam(by, 'logs-gone-team'), await makeTeam(by, 'logs-kept-team')];
  const foreign = (await done(by, 'POST', TEAMS, { body: { org_id: other_org.org_id, name: 'logs-gone-foreign' } })).id;
  for (const id of [gone, foreign]) {
    await done(by, 'DELETE', `${TEAMS}/${id}`, { version: (await done(by, 'GET', `${TEAMS}/${id}`)).version });
  }
  const deleted = async (org?: string): Promise<string[]> =>
    idsOf((await rows('teams', org === undefined ? {} : { org_id: uuid(org) })).filter((one) => one['deleted_at'] !== null));
  await signIn(page, admin);
  const section = page.getByRole('region', { name: text('pages.logs.deleted_teams'), exact: true });
  const every = await everyEntry(section, TEAMS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_teams'));
  expect(listedIn(every)).toEqual(await deleted());
  expect(listedIn(every)).toEqual(expect.arrayContaining([gone, foreign]));
  expect(listedIn(every)).not.toContain(kept);
  await expect(rowButton(section, text('actions.details'), gone)).toBeVisible();
  await expect(section.getByRole('table')).toContainText('logs-gone-team');
  await saysWhenAway(page, 'deleted_teams', TEAMS);

  await become(page, platform_viewer);
  expect(listedIn(await everyEntry(section, TEAMS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_teams')))).toEqual(await deleted());
  await become(page, org_admin);
  const own = await everyEntry(section, TEAMS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_teams'));
  expect(listedIn(own)).toEqual(await deleted(org_admin.org_id));
  expect(listedIn(own)).not.toContain(foreign);
  for (const who of [member, billing_admin]) {
    await become(page, who);
    const none = await asked(page, TEAMS, { state: 'deleted' }, () => openFresh(page, 'logs', 'deleted_teams'));
    expect([none.status, none.body.items]).toEqual([200, []]);
  }
  await refused(page.request, 'GET', `${TEAMS}?state=unheard-of`, 400, 'invalid_request');
});

proves(SAMPLED, 'a_sample_of_the_good_requests_is_kept_and_every_failed_one', async (page) => {
  // The policy has to reach the calls twice, and enough of them have to be made for a sample.
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'logs-sampled');
  const key = (name: string) => newKey(admin, `logs-sampled-${name}`);
  const [first, many, last] = [await key('first'), await key('many'), await key('last')];
  await chats(first.secret, model.name, 1);
  /** Calls until a request is recorded with `weight`: from then on the policy is in effect. */
  const weighs = (secret: string, id: string, weight: number) =>
    expect
      .poll(async () => {
        await chat(secret, model.name);
        return (await rows('request_logs', { key_id: uuid(id) })).some((one) => Number(one['sample_weight']) === weight);
      }, { timeout: 60_000, intervals: [100] })
      .toBe(true);
  const kept = async (id: string, status: number) =>
    (await rows('request_logs', { key_id: uuid(id) })).filter((one) => one['http_status'] === status);
  await recording(admin, { success_sample_rate: 0.1 }, async () => {
    await weighs(first.secret, first.id, 10);
    for (let n = 0; n < 80; n += 1) expect((await chat(many.secret, model.name)).status).toBe(200);
    for (let n = 0; n < 10; n += 1) expect((await chat(many.secret, 'logs-not-there')).status).toBe(404);
    // Every failed request is there; they were sent last.
    await expect.poll(async () => (await kept(many.id, 404)).length, { timeout: 30_000 }).toBe(10);
    const good = await kept(many.id, 200);
    expect(good.length).toBeGreaterThan(0);
    expect(good.length).toBeLessThan(40);
    expect(good.map((one) => Number(one['sample_weight']))).toEqual(good.map(() => 10));
    expect((await kept(many.id, 404)).map((one) => Number(one['sample_weight']))).toEqual(Array.from({ length: 10 }, () => 1));

    // The row says for how many requests it stands, and the page what that means.
    await signIn(page, people().admin);
    await expect(await openFresh(page, 'logs', 'sampled_data_notice')).toBeVisible();
    const place = blockOf(await openFresh(page, 'logs', REQUESTS_FN), 'request-logs');
    const { body } = await asked(page, REQUEST_LOGS, { key_id: many.id }, () => narrow(place, 'key_id', many.id));
    const sampled = body.items.filter((one: Row) => one['http_status'] === 200);
    expect(sampled.map((one: Row) => [one['sampled'], Number(one['sample_weight'])])).toEqual(good.map(() => [true, 10]));
    await expect(place.getByText(text('logs.sampled_notice'), { exact: true }).first()).toBeVisible();
  });
  await weighs(last.secret, last.id, 1);
  for (let n = 0; n < 5; n += 1) {
    const id = await answered('200', () => chat(last.secret, model.name));
    expect(Number((await logged(id))['sample_weight'])).toBe(1);
  }
});

// cost-optimization

const USAGE_TAB = 'cost-optimization/usage_tab';
const CACHING = 'cost-optimization/prompt_caching_leaks';
const COMPRESSION = 'cost-optimization/prompt_compression';
const BENCHMARKS = 'cost-optimization/router_benchmarks';
const SHADOW = 'cost-optimization/shadow_eval';

const COSTS = 'cost-optimization';
const PLUGINS = '/admin/v1/plugins';
const PROFILES = '/admin/v1/router-profiles';
const SHADOW_EVALS = '/admin/v1/shadow-evals';

/** Who may open the page of costs and may not read `path`, which section `fn` needs, is offered the section all the
 * same. */
async function offeredInVain(page: Page, fn: string, path: string): Promise<void> {
  const { billing_admin, team_admin, member, viewer } = people();
  for (const who of [billing_admin, team_admin]) {
    await become(page, who);
    await openFresh(page, COSTS, 'usage_tab');
    await refused(page.request, 'GET', path, 403, 'forbidden');
    await lacking('D69', /Received: +[1-9]/, () =>
      expect(page.getByRole('link', { name: text(`pages.${COSTS}.${fn}`), exact: true })).toHaveCount(0, { timeout: 3_000 }),
    );
  }
  for (const who of [member, viewer]) await refused(await sessionOf(who), 'GET', path, 403, 'forbidden');
}

proves(USAGE_TAB, 'the_figures_are_those_of_the_page_of_models_for_the_days_chosen', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'costs-usage');
  const key = await newKey(admin, 'costs-usage');
  await chats(key.secret, model.name, 2);
  await booked(key.id, 2);
  await counted(key.id, 2);
  await signIn(page, people().admin);
  const path = `${ANALYTICS}/model-insights`;
  const last30 = { from: dayIn(-29), to: dayIn(0) };
  const elsewhere = await asked(page, path, last30, () => page.goto(consoleUrl('/model-insights')));
  const opened = await asked(page, path, last30, () => page.goto(consoleUrl(`/${COSTS}`)));
  expect(opened.body.items).toEqual(elsewhere.body.items);
  expect(opened.body.items.find((one: Row) => one['model_group_id'] === model.group)).toMatchObject({ requests: 2, successful_requests: 2 });
  const section = await openSection(page, COSTS, 'usage_tab');
  await expect(section.getByRole('table').getByRole('row').filter({ hasText: model.name })).toHaveCount(1);
  const today = await asked(page, path, { from: dayIn(-1), to: dayIn(0) }, () => dates(section, dayIn(-1), dayIn(0)));
  expect(today.body.items.find((one: Row) => one['model_group_id'] === model.group)).toMatchObject({ requests: 2 });
  const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8) }, () => dates(section, dayIn(-9), dayIn(-8)));
  expect(earlier.body.items).toEqual([]);
  await expect(section.getByRole('table')).toContainText(text('table.empty'));
  await refusesLonger(section, path, 366);
});

proves(USAGE_TAB, 'the_page_is_for_those_who_read_the_figures', async (page) => {
  const { platform_viewer, billing_admin, org_admin, team_admin, member, viewer } = people();
  for (const who of [platform_viewer, billing_admin, org_admin, team_admin]) {
    await become(page, who);
    const { status } = await asked(page, `${ANALYTICS}/model-insights`, {}, () => page.goto(consoleUrl(`/${COSTS}`)));
    expect(status, who.email).toBe(200);
  }
  for (const who of [member, viewer]) {
    await become(page, who);
    await page.goto(consoleUrl(`/${COSTS}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
    await refused(page.request, 'GET', `${ANALYTICS}/model-insights?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
  }
});

/** The answer of a provider that keeps prompts: `written` tokens of this one were put away, and `read` found. */
const cachedAnswer = (written: number, read: number) => ({
  json: {
    id: 'msg_1',
    type: 'message',
    role: 'assistant',
    model: 'claude-haiku-4-5',
    content: [{ type: 'text', text: 'hello' }],
    stop_reason: 'end_turn',
    usage: {
      input_tokens: 10,
      output_tokens: 5,
      cache_creation_input_tokens: written,
      cache_read_input_tokens: read,
      cache_creation: { ephemeral_5m_input_tokens: written, ephemeral_1h_input_tokens: 0 },
    },
  },
});

proves(CACHING, 'a_key_that_only_fills_the_cache_is_listed_and_one_that_uses_it_is_not', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const anthropic = async (name: string, ...answers: ReturnType<typeof cachedAnswer>[]) => {
    const provider = await standIn(...answers);
    const endpoint = { kind: 'url', base_url: provider.url };
    return makeModel(admin, name, provider, { provider: 'anthropic', upstream_model: 'claude-haiku-4-5', endpoint });
  };
  const leaks = await anthropic('costs-leaks', cachedAnswer(2_000, 0));
  const hits = await anthropic('costs-hits', cachedAnswer(2_000, 0), cachedAnswer(0, 2_000));
  const [leaky, healthy] = [await newKey(admin, 'costs-leaky'), await newKey(admin, 'costs-healthy')];
  const ask = (secret: string, model: string) =>
    call(secret, '/v1/messages', { model, max_tokens: 50, messages: [{ role: 'user', content: 'a long prompt that stays the same' }] });
  await settled();
  for (let n = 0; n < 3; n += 1) {
    await logged(await answered('200', () => ask(leaky.secret, leaks.name)));
    await logged(await answered('200', () => ask(healthy.secret, hits.name)));
  }
  await counted(leaky.id, 3);
  await counted(healthy.id, 3);
  await signIn(page, people().admin);
  const [use, missed] = [`${ANALYTICS}/prompt-caching`, `${ANALYTICS}/prompt-caching/leaky-keys`];
  const last7 = { from: dayIn(-6), to: dayIn(0) };
  const place = () => openFresh(page, COSTS, 'prompt_caching_leaks');
  const listed = await asked(page, missed, last7, place);
  const keys = listed.body.items.map((one: Row) => one['key_id']);
  expect([keys.includes(leaky.id), keys.includes(healthy.id)]).toEqual([true, false]);
  expect(listed.body.items.find((one: Row) => one['key_id'] === leaky.id)).toMatchObject({ cache_write_tokens: 6_000, requests: 3 });
  const cached = await asked(page, use, last7, place);
  const today = cached.body.items.find((one: Row) => one['day'] === dayIn(0));
  expect([Number(today.cache_write_tokens) >= 8_000, Number(today.cache_read_tokens) >= 4_000]).toEqual([true, true]);

  const section = await openSection(page, COSTS, 'prompt_caching_leaks');
  const [upper, lower] = [blockOf(section, 'analytics/prompt-caching'), blockOf(section, 'analytics/prompt-caching/leaky-keys')];
  await expect(lower.getByRole('table')).toContainText('costs-leaky');
  await expect(lower.getByRole('table')).not.toContainText('costs-healthy');
  for (const [block, path] of [
    [upper, use],
    [lower, missed],
  ] as const) {
    const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8) }, () => dates(block, dayIn(-9), dayIn(-8)));
    expect(earlier.body.items).toEqual([]);
    await refusesLonger(block, path, 31);
    await refused(admin, 'GET', `${path}?from=${dayIn(-31)}&to=${dayIn(0)}`, 422, 'validation_failed');
    for (const who of [people().member, people().viewer]) {
      await refused(await sessionOf(who), 'GET', `${path}?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
    }
  }
});

proves(COMPRESSION, 'a_plugin_is_kept_as_it_was_typed_and_should_shorten_the_prompts', async (page) => {
  test.setTimeout(120_000);
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'costs-compressed');
  const key = await newKey(admin, 'costs-compressed');
  const long = Array.from({ length: 400 }, (_, n) => `Line ${n % 5}: the same words again and again.`).join('\n');
  /** How long the prompt is that gets to the provider. */
  const heard = async (): Promise<number> => {
    await answered('200', () => chat(key.secret, model.name, says(long)));
    const { messages } = (await model.provider.asked()).at(-1)?.json as { messages: { content: string }[] };
    return messages.map(({ content }) => content).join('').length;
  };
  await settled();
  expect(await heard()).toBe(long.length);
  let section = await openFresh(page, COSTS, 'prompt_compression');
  const form = formOf(await openCreate(section), 'create');
  await fieldOf(form, 'kind').fill('compression');
  await fieldOf(form, 'position').fill('7');
  await fieldOf(form, 'params').fill('{"level": "strong"}');
  await fieldOf(form, 'owner_org').fill(org_id);
  const { status, body } = await wrote(page, PLUGINS, () => press(form, 'create'));
  expect([status, body.kind]).toEqual([201, 'compression']);
  const held = await row('plugins', { id: uuid(body.id) });
  expect(held).toMatchObject({
    owner_org: uuid(org_id),
    kind: 'compression',
    enabled: true,
    position: 7,
    params: { level: 'strong' },
    credential_id: null,
    version: 1,
  });
  section = await openFresh(page, COSTS, 'prompt_compression');
  const read = await asked(page, `${PLUGINS}/${body.id}`, {}, () => openRow(section, body.id));
  expect(read.body).toMatchObject({ id: body.id, kind: 'compression', position: 7, params: { level: 'strong' }, owner_org: org_id });
  await settled();
  await lacking('D38', /toBeLessThan[\s\S]*Received: +\d+/, async () => expect(await heard()).toBeLessThan(long.length));

  section = await openFresh(page, COSTS, 'prompt_compression');
  await act(section, 'delete', body.id);
  await expect.poll(() => rows('plugins', { id: uuid(body.id) })).toEqual([]);
  await expect(rowButton(section, text('actions.details'), body.id)).toHaveCount(0);
  await settled();
  expect(await heard()).toBe(long.length);
});

proves(COMPRESSION, 'a_plugin_that_cannot_be_is_refused_and_its_secret_is_not_repeated', async (page) => {
  const { org_admin, platform_viewer, member } = people();
  const admin = await sessionOf(people().admin);
  const elsewhere = await done(admin, 'POST', '/admin/v1/credentials', {
    body: { owner_org_id: null, name: 'costs-elsewhere', kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  const kept = await done(admin, 'POST', PLUGINS, { body: { kind: 'compression', position: 1, params: {} } });
  const secret = randomUUID();
  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, 'prompt_compression');
  await unchanged('plugins', {}, async () => {
    const form = formOf(await openCreate(section), 'create');
    await fieldOf(form, 'kind').fill('compression');
    await fieldOf(form, 'position').fill('1');
    await fieldOf(form, 'params').fill(JSON.stringify({ api_key: secret }));
    const refusal = await wrote(page, PLUGINS, () => press(form, 'create'));
    expect([refusal.status, refusal.body.error.code]).toEqual([422, 'validation_failed']);
    expect(JSON.stringify(refusal.body)).not.toContain(secret);
    await expect(form.getByRole('alert').first()).toContainText('params');
    const body = { kind: 'compression', position: 1, params: {} };
    await refused(admin, 'POST', PLUGINS, 422, 'validation_failed', { body: { ...body, kind: 'Not A Kind' } });
    await refused(admin, 'POST', PLUGINS, 422, 'validation_failed', { body: { ...body, params: { deep: { client_secret: secret } } } });
    const own = { ...body, owner_org: org_admin.org_id, credential_id: elsewhere.id };
    await refused(admin, 'POST', PLUGINS, 422, 'validation_failed', { body: own });
    await refused(admin, 'DELETE', `${PLUGINS}/${kept.id}`, 409, 'version_conflict', { version: 99 });
    // What belongs to the platform is not for an organization, and no reader writes.
    await refused(await sessionOf(org_admin), 'POST', PLUGINS, 403, 'forbidden', { body });
    for (const who of [platform_viewer, member]) await refused(await sessionOf(who), 'POST', PLUGINS, 403, 'forbidden', { body });
  });
  await become(page, org_admin);
  const mine = await openFresh(page, COSTS, 'prompt_compression');
  const own = formOf(await openCreate(mine), 'create');
  await fieldOf(own, 'kind').fill('compression');
  await fieldOf(own, 'position').fill('2');
  await fieldOf(own, 'params').fill('{}');
  // The form starts with the organization of its reader.
  const { name } = await done(admin, 'GET', `/admin/v1/organizations/${org_admin.org_id}`);
  await expect(fieldOf(own, 'owner_org')).toHaveValue(name);
  const made = await wrote(page, PLUGINS, () => press(own, 'create'));
  expect(made.status).toBe(201);
  expect(await row('plugins', { id: uuid(made.body.id) })).toMatchObject({ owner_org: uuid(org_admin.org_id), position: 2 });
  await done(page.request, 'DELETE', `${PLUGINS}/${made.body.id}`, { version: 1 });
  await become(page, platform_viewer);
  const seen = await openFresh(page, COSTS, 'prompt_compression');
  await turnToRow(seen, kept.id);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(rowButton(seen, text('kit.actions'), kept.id)).toHaveCount(0);
  await offeredInVain(page, 'prompt_compression', PLUGINS);
});

/** Lets the organization of `org_admin` call the model group `id`. */
const grant = (admin: APIRequestContext, id: string): Promise<Reply['body']> =>
  done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: people().org_admin.org_id, model_group_id: id } });

/** A router `name` that sends everything to model `target`, which the organization of `org_admin` may call. */
async function makeRouter(admin: APIRequestContext, name: string, target: string): Promise<{ profile: string; group: string }> {
  const tiers = { SIMPLE: target, MEDIUM: target, COMPLEX: target, REASONING: target };
  const profile = await done(admin, 'POST', PROFILES, { body: { name, kind: 'complexity', config: { tiers } } });
  const group = await routerGroup(name, profile.id);
  await grant(admin, group.id);
  return { profile: profile.id, group: group.id };
}

proves(BENCHMARKS, 'the_turns_of_a_router_are_narrowed_to_a_key_a_user_and_days', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { user_id } = people().member;
  const model = await makeModel(admin, 'costs-routed');
  const { profile } = await makeRouter(admin, 'costs-router', model.name);
  const other = await makeRouter(admin, 'costs-router-idle', model.name);
  const [owned, loose] = [await newKey(admin, 'costs-routed', { owner: { user_id } }), await newKey(admin, 'costs-routed-2')];
  await chats(owned.secret, 'costs-router', 2);
  await chats(loose.secret, 'costs-router', 3);
  const path = `${PROFILES}/${profile}/benchmarks`;
  await expect.poll(async () => sum((await done(admin, 'GET', path)).routers, 'turns'), { timeout: 60_000 }).toBe(5);
  const bookedFor = async (id: string) => (await rows('spend_events', { key_id: uuid(id), role: 'primary', kind: 'usage' })).length;
  await expect.poll(async () => [await bookedFor(owned.id), await bookedFor(loose.id)], { timeout: 30_000 }).toEqual([2, 3]);

  await signIn(page, people().admin);
  const section = await openFresh(page, COSTS, 'router_benchmarks');
  const counts = (body: Reply['body']): [string, number][] => body.routers.map((one: Row) => [one['router'], one['turns']]);
  const opened = await asked(page, path, { start_date: undefined, end_date: undefined }, () =>
    choose(section, text('objects.router_profile'), profile),
  );
  expect([opened.body.start_date, opened.body.end_date]).toEqual([dayIn(-29), dayIn(0)]);
  expect(counts(opened.body)).toEqual([['costs-router', 5]]);
  await expect(section.getByRole('table').getByRole('row').filter({ hasText: 'costs-router' })).toHaveCount(1);
  const byKey = await asked(page, path, { api_key_id: loose.id }, () => narrow(section, 'api_key_id', loose.id));
  expect(counts(byKey.body)).toEqual([['costs-router', 3]]);
  await clearFilters(section);
  const byUser = await asked(page, path, { api_key_id: undefined, user_id }, () => narrow(section, 'user_id', user_id));
  expect(counts(byUser.body)).toEqual([['costs-router', 2]]);
  await clearFilters(section);
  await asked(page, path, { end_date: dayIn(-1) }, () => narrow(section, 'end_date', dayIn(-1)));
  const earlier = await asked(page, path, { start_date: dayIn(-3), end_date: dayIn(-1) }, () => narrow(section, 'start_date', dayIn(-3)));
  expect(sum(earlier.body.routers, 'turns')).toBe(0);
  await clearFilters(section);

  // The wrong way round: the page says which of the two is wrong.
  await narrow(section, 'end_date', dayIn(-5));
  await asked(page, path, { start_date: dayIn(-1), end_date: dayIn(-5) }, () => narrow(section, 'start_date', dayIn(-1)));
  await expect(section.getByRole('alert')).toContainText('end_date');
  await refused(admin, 'GET', `${path}?start_date=${dayIn(-1)}&end_date=${dayIn(-5)}`, 422, 'validation_failed');
  await clearFilters(section);

  const idle = await asked(page, `${PROFILES}/${other.profile}/benchmarks`, {}, () => choose(section, text('objects.router_profile'), other.profile));
  expect(sum(idle.body.routers, 'turns')).toBe(0);
  await refused(admin, 'GET', `${PROFILES}/${'0'.repeat(26)}/benchmarks`, 404, 'not_found');
  // It is of the platform: an organization has no such profile, and reads those of its own.
  const { org_admin } = people();
  const session = await sessionOf(org_admin);
  await refused(session, 'GET', path, 404, 'not_found');
  const tiers = { SIMPLE: model.name, MEDIUM: model.name, COMPLEX: model.name, REASONING: model.name };
  const theirs = await done(admin, 'POST', PROFILES, {
    body: { org_id: org_admin.org_id, name: 'costs-router-own', kind: 'complexity', config: { tiers } },
  });
  expect((await done(session, 'GET', `${PROFILES}/${theirs.id}/benchmarks`)).profile_id).toBe(theirs.id);
  // Without the right to read profiles there are none to choose from, and one that is named is not there.
  const { billing_admin, team_admin, member, viewer } = people();
  for (const who of [billing_admin, team_admin, member, viewer]) await refused(await sessionOf(who), 'GET', path, 404, 'not_found');
  await offeredInVain(page, 'router_benchmarks', PROFILES);
});

/** Adds the object `id` to the entries of the field `label`, which takes a whole id as soon as it is there. */
async function addId(form: Locator, label: string, id: string): Promise<void> {
  await form.getByRole('combobox', { name: label, exact: true }).fill(id);
  const added = form.getByRole('list', { name: text('kit.entriesOf').replace('{{name}}', label), exact: true });
  await expect(added.getByRole('listitem')).toHaveCount(1);
}

const verdict = chatAnswer('{"preference":"tie","confidence":0.9}');

proves(SHADOW, 'a_job_judges_the_calls_of_a_team_until_it_is_stopped', async (page) => {
  // The gateway reads which jobs there are every ten seconds, after the start and after the stop.
  test.setTimeout(300_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const real = await makeModel(admin, 'shadow-real', await standIn(chatAnswer('the real answer')));
  const cheap = await makeModel(admin, 'shadow-cheap', await standIn(chatAnswer('the shadow answer')));
  const judge = await makeModel(admin, 'shadow-judge', await standIn(verdict));
  const router = await makeRouter(admin, 'shadow-router', cheap.name);
  const team = await makeTeam(admin, 'shadow-team');
  const key = await newKey(admin, 'shadow-team', { team_id: team });
  await settled();
  const answer = async (): Promise<string> => {
    let said = '';
    await expect
      .poll(async () => {
        const reply = await chat(key.secret, real.name);
        said = reply.body?.choices?.[0]?.message?.content ?? '';
        return reply.status;
      })
      .toBe(200);
    return said;
  };
  expect(await answer()).toBe('the real answer');
  expect(await judge.provider.asked()).toEqual([]);

  const section = await openFresh(page, COSTS, 'shadow_eval');
  const form = formOf(await openCreate(section), 'create');
  await addNames(form, text('fields.router_names'), 'shadow-router');
  await fieldOf(form, 'shadow_percentage').fill('100');
  await fieldOf(form, 'direction').selectOption('forward');
  await addId(form, text('fields.team_ids'), team);
  await fieldOf(form, 'judge_model').fill('shadow-judge');
  await fieldOf(form, 'duration_days').fill('2');
  await fieldOf(form, 'max_budget').fill('5');
  const { sent, status, body } = await wrote(page, SHADOW_EVALS, () => press(form, 'create'));
  expect(sent).toMatchObject({ router_names: ['shadow-router'], shadow_percentage: '100', direction: 'forward', team_ids: [team], judge_model: 'shadow-judge' });
  expect([status, body.active]).toEqual([201, true]);
  const [leg] = await rows('shadow_eval_jobs', { group_id: uuid(body.id) });
  expect(leg).toMatchObject({
    owner_org: null,
    target_type: 'team',
    target_id: uuid(team),
    router_group_ids: [uuid(router.group)],
    direction: 'forward',
    baseline_model: null,
    judge_model: 'shadow-judge',
    stopped_at: null,
  });
  expect([Number(leg?.['shadow_percentage']), Number(leg?.['max_budget'])]).toEqual([100, 5]);
  expect(Math.round((Date.parse(String(leg?.['ends_at'])) - Date.now()) / 86_400_000)).toBe(2);
  expect(await done(admin, 'GET', `${SHADOW_EVALS}/${body.id}`)).toMatchObject({ id: body.id, direction: 'forward', judge_model: 'shadow-judge', active: true });

  // Who calls is answered as before, and what the router would have said is judged beside it.
  const attempts = () => rows('shadow_eval_attempts', { job_id: leg?.['id'] });
  await expect
    .poll(async () => {
      expect(await answer()).toBe('the real answer');
      return (await attempts()).length;
    }, { timeout: 90_000, intervals: [2_000] })
    .toBeGreaterThan(0);
  expect((await attempts())[0]).toMatchObject({ outcome: 'tie', router_group_id: uuid(router.group), error: null });
  expect((await judge.provider.asked()).length).toBeGreaterThan(0);

  // While it runs, the team is taken: another job for it is refused, and the page has to say why.
  const again = formOf(await openCreate(section), 'create');
  await addNames(again, text('fields.router_names'), 'shadow-router');
  await fieldOf(again, 'shadow_percentage').fill('100');
  await addId(again, text('fields.team_ids'), team);
  await fieldOf(again, 'judge_model').fill('shadow-judge');
  await unchanged('shadow_eval_jobs', {}, async () => {
    expect((await wrote(page, SHADOW_EVALS, () => press(again, 'create'))).status).toBe(409);
    await expect(again.getByRole('alert').first()).toBeVisible();
  });
  await lacking('D55', /Received: +[1-9]/, () =>
    expect(again.getByRole('alert').filter({ hasText: text('shell.conflict') })).toHaveCount(0, { timeout: 3_000 }),
  );

  const list = await openFresh(page, COSTS, 'shadow_eval');
  await act(list, 'stop', body.id);
  await expect.poll(async () => (await row('shadow_eval_jobs', { id: leg?.['id'] }))['stopped_at']).not.toBeNull();
  expect((await done(admin, 'GET', `${SHADOW_EVALS}/${body.id}`)).active).toBe(false);
  // Twice in a row a call is no longer judged by the time of the next look.
  let [last, quiet] = [-1, 0];
  await expect
    .poll(async () => {
      const now = (await attempts()).length;
      quiet = now === last ? quiet + 1 : 0;
      last = now;
      expect(await answer()).toBe('the real answer');
      return quiet;
    }, { timeout: 60_000, intervals: [4_000] })
    .toBeGreaterThanOrEqual(2);
});

proves(SHADOW, 'a_job_that_cannot_be_is_refused_and_writes_nothing', async (page) => {
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'shadow-refused');
  await makeRouter(admin, 'shadow-refused-router', model.name);
  const { name: judge } = await makeModel(admin, 'shadow-refused-judge');
  const team = await makeTeam(admin, 'shadow-refused');
  const section = await openFresh(page, COSTS, 'shadow_eval');
  await unchanged('shadow_eval_jobs', {}, async () => {
    const form = formOf(await openCreate(section), 'create');
    await addNames(form, text('fields.router_names'), 'shadow-refused-router');
    await fieldOf(form, 'shadow_percentage').fill('0');
    await addId(form, text('fields.team_ids'), team);
    await fieldOf(form, 'judge_model').fill(judge);
    const refusal = await wrote(page, SHADOW_EVALS, () => press(form, 'create'));
    expect([refusal.status, refusal.body.error.code]).toEqual([422, 'validation_failed']);
    await expect(form.getByRole('alert').first()).toContainText('shadow_percentage');
    const body = { router_names: ['shadow-refused-router'], shadow_percentage: '10', team_ids: [team], judge_model: judge };
    for (const wrong of [
      { shadow_percentage: '10.123' },
      { duration_days: 31 },
      { direction: 'reverse' },
      { judge_model: 'shadow-refused-router' },
      { judge_model: model.name },
      { team_ids: [] },
    ]) {
      await refused(admin, 'POST', SHADOW_EVALS, 422, 'validation_failed', { body: { ...body, ...wrong } });
    }
    for (const who of [people().platform_viewer, people().member, people().team_admin]) {
      await refused(await sessionOf(who), 'POST', SHADOW_EVALS, 403, 'forbidden', { body });
    }
  });
});

proves(SHADOW, 'who_may_not_start_or_stop_a_job_is_not_offered_it', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'shadow-seen');
  await makeRouter(admin, 'shadow-seen-router', model.name);
  const { name: judge_model } = await makeModel(admin, 'shadow-seen-judge');
  const body = { router_names: ['shadow-seen-router'], shadow_percentage: '1', team_ids: [await makeTeam(admin, 'shadow-seen')], judge_model };
  const job = await done(admin, 'POST', SHADOW_EVALS, { body });
  await signIn(page, people().platform_viewer);
  const section = await openFresh(page, COSTS, 'shadow_eval');
  await turnToRow(section, job.id);
  await unchanged('shadow_eval_jobs', {}, () => refused(page.request, 'POST', `${SHADOW_EVALS}/${job.id}/stop`, 403, 'forbidden'));
  await lacking('D74', /Received: +[1-9]/, () =>
    expect(page.getByRole('button', { name: text('actions.create'), exact: true }).filter({ visible: true })).toHaveCount(0, { timeout: 3_000 }),
  );
  const stop = await rowAction(section, 'stop', job.id);
  await lacking('D74', /Received: +1/, () => expect(stop).toHaveCount(0, { timeout: 3_000 }));
  await page.keyboard.press('Escape');
  await offeredInVain(page, 'shadow_eval', SHADOW_EVALS);
  await done(admin, 'POST', `${SHADOW_EVALS}/${job.id}/stop`);
});

// guardrails-monitor

const OVERVIEW = 'guardrails-monitor/overview';
const DISTRIBUTION = 'guardrails-monitor/detail_and_distribution';
const DRILLDOWN = 'guardrails-monitor/log_drilldown';
const EVALUATION = 'guardrails-monitor/evaluation_settings';
const COMPLIANCE = 'guardrails-monitor/compliance_checks';

const MONITOR = 'guardrails-monitor';
const GUARDRAILS = '/admin/v1/analytics/guardrails';
const COMPLIES = '/admin/v1/compliance';

/** Has the chats of the organization of `org_admin` watched by a guardrail `name` against `word` while `does` runs. */
async function watched(admin: APIRequestContext, name: string, word: string, does: (id: string) => Promise<void>): Promise<void> {
  const id = await makeGuardrail(admin, name, word);
  try {
    await does(id);
  } finally {
    await done(admin, 'DELETE', `/admin/v1/guardrails/${id}`);
  }
}

/** How often each guardrail has decided, by `items` of a report. */
const decided = (items: Row[], guardrail: string): number => sum(items.filter((one) => one['guardrail_id'] === guardrail), 'count');

/** Waits until every decision of guardrail `id` that is recorded is counted too; how many they are. */
async function tallied(admin: APIRequestContext, id: string, atLeast: number): Promise<number> {
  let results = 0;
  await expect
    .poll(async () => {
      results = (await rows('guardrail_results', { guardrail_id: uuid(id) })).length;
      const { items } = await done(admin, 'GET', `${GUARDRAILS}?from=${dayIn(0)}&to=${dayIn(0)}`);
      return results >= atLeast && decided(items, id) === results;
    }, { timeout: 30_000 })
    .toBe(true);
  return results;
}

proves(OVERVIEW, 'the_decisions_of_each_guardrail_are_counted_for_the_days_chosen', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'monitor-overview');
  const key = await newKey(admin, 'monitor-overview');
  await watched(admin, 'monitor-one', 'monitor-licorice', (one) =>
    watched(admin, 'monitor-two', 'monitor-toffee', async (two) => {
      await answered('400', () => chat(key.secret, model.name, says('some monitor-licorice')));
      await answered('400', () => chat(key.secret, model.name, says('some monitor-toffee')));
      await answered('200', () => chat(key.secret, model.name, says('some nougat')));
      const [ones, twos] = [await tallied(admin, one, 2), await tallied(admin, two, 2)];
      await signIn(page, people().admin);
      const opened = await asked(page, GUARDRAILS, { from: dayIn(-6), to: dayIn(0) }, () => page.goto(consoleUrl(`/${MONITOR}`)));
      const { items } = opened.body as { items: Row[] };
      expect([decided(items, one), decided(items, two)]).toEqual([ones, twos]);
      expect(new Set(items.filter((of) => of['guardrail_id'] === one).map((of) => of['decision'])).size).toBeGreaterThan(1);
      const section = await openSection(page, MONITOR, 'overview');
      const lines = section.getByRole('table').getByRole('row').filter({ hasText: 'monitor-one' });
      await expect(lines).toHaveCount(items.filter((of) => of['guardrail_id'] === one).length);
      const earlier = await asked(page, GUARDRAILS, { from: dayIn(-9), to: dayIn(-8) }, () => dates(section, dayIn(-9), dayIn(-8)));
      expect(earlier.body.items).toEqual([]);
      await expect(section.getByRole('table')).toContainText(text('table.empty'));
      await refusesLonger(section, GUARDRAILS, 366);
      await refused(admin, 'GET', `${GUARDRAILS}?from=${dayIn(-366)}&to=${dayIn(0)}`, 422, 'validation_failed');
    }),
  );
});

proves(OVERVIEW, 'the_page_is_for_those_who_read_the_figures', async (page) => {
  const { platform_viewer, billing_admin, org_admin, team_admin, member, viewer } = people();
  for (const who of [platform_viewer, billing_admin, org_admin, team_admin]) {
    await become(page, who);
    const { status } = await asked(page, GUARDRAILS, {}, () => page.goto(consoleUrl(`/${MONITOR}`)));
    expect(status, who.email).toBe(200);
  }
  for (const who of [member, viewer]) {
    await become(page, who);
    await page.goto(consoleUrl(`/${MONITOR}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
    await refused(page.request, 'GET', `${GUARDRAILS}?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
  }
});

proves(DISTRIBUTION, 'only_the_decisions_of_the_guardrail_that_is_chosen_are_shown', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'monitor-detail');
  const key = await newKey(admin, 'monitor-detail');
  await watched(admin, 'monitor-first', 'monitor-caramel', (first) =>
    watched(admin, 'monitor-second', 'monitor-fudge', async (second) => {
      await answered('400', () => chat(key.secret, model.name, says('some monitor-caramel')));
      await answered('400', () => chat(key.secret, model.name, says('some monitor-fudge')));
      await answered('200', () => chat(key.secret, model.name, says('some nougat')));
      const counts = [await tallied(admin, first, 2), await tallied(admin, second, 2)];
      await signIn(page, people().admin);
      const section = await openFresh(page, MONITOR, 'detail_and_distribution');
      for (const [n, id] of [first, second].entries()) {
        const { query, body } = await asked(page, `${GUARDRAILS}/${id}`, {}, () => choose(section, text('objects.guardrail'), id));
        expect([query['from'], query['to']]).toEqual([dayIn(-6), dayIn(0)]);
        expect(new Set(body.items.map((one: Row) => one['guardrail_id']))).toEqual(new Set([id]));
        expect(sum(body.items, 'count')).toBe(counts[n]);
        const shown = async () => (await under(section.getByRole('table'), text('columns.count'))).reduce((all, one) => all + Number(one), 0);
        await expect.poll(shown).toBe(counts[n]);
      }
      const path = `${GUARDRAILS}/${second}`;
      const earlier = await asked(page, path, { from: dayIn(-9), to: dayIn(-8) }, () => dates(section, dayIn(-9), dayIn(-8)));
      expect(earlier.body.items).toEqual([]);
      await refusesLonger(section, path, 366);
      // Of one that is not there nothing is shown, and nothing of another one.
      const nobody = '0'.repeat(26);
      const none = await asked(page, `${GUARDRAILS}/${nobody}`, {}, () => choose(section, text('objects.guardrail'), nobody));
      expect([none.status, none.body.items]).toEqual([200, []]);
      await expect(section.getByRole('table')).toContainText(text('table.empty'));
      for (const who of [people().member, people().viewer]) {
        await refused(await sessionOf(who), 'GET', `${path}?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
      }
    }),
  );
});

proves(DRILLDOWN, 'the_requests_a_guardrail_judged_are_listed_page_by_page', async (page) => {
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'monitor-logs');
  const key = await newKey(admin, 'monitor-logs');
  await watched(admin, 'monitor-logs', 'monitor-praline', async (guardrail) => {
    const blocked = await answered('400', () => chat(key.secret, model.name, says('some monitor-praline')));
    await chats(key.secret, model.name, 51, says('some nougat'));
    await logged(blocked);
    const judged = async () => (await rows('request_logs')).filter((one) => ((one['guardrail_ids'] ?? []) as string[]).includes(uuid(guardrail)));
    await expect.poll(async () => (await judged()).length, { timeout: 30_000 }).toBeGreaterThan(51);
    await signIn(page, people().admin);
    const section = await openFresh(page, MONITOR, 'log_drilldown');
    const label = text('objects.guardrail');
    const entries = await everyEntry(section, REQUEST_LOGS, { guardrail_id: guardrail }, () => choose(section, label, guardrail), 'request_id');
    expect(listedIn(entries, 'request_id')).toEqual(listedIn(await judged(), 'request_id'));
    // The blocked one is the oldest: it is on the page that is open now.
    const read = await asked(page, `${REQUEST_LOGS}/${blocked}`, {}, () => openRow(section, blocked));
    expect(read.body).toMatchObject({ request_id: blocked, outcome: 'blocked_by_guardrail', http_status: 400 });
    expect(JSON.stringify(read.body.guardrail_summary)).toContain(guardrail);
    await expect(lineOf(section, blocked)).toContainText(text('happened.blocked_by_guardrail'));

    const other = await done(admin, 'POST', '/admin/v1/guardrails', {
      body: { owner_org: people().org_admin.org_id, name: 'monitor-idle', driver: 'banned_keywords', modes: ['pre_call'], params: { keywords: ['idle'] } },
    });
    const none = await asked(page, REQUEST_LOGS, { guardrail_id: other.id }, () => choose(section, label, other.id));
    expect(none.body.items).toEqual([]);
    const sent = await sentTo(page, REQUEST_LOGS, async () => {
      await dates(section, momentIn(-8), momentIn(0));
      await expect(section.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '7'));
    });
    expect(sent).toEqual([]);
    await refused(admin, 'GET', `${REQUEST_LOGS}?guardrail_id=${guardrail}&from=${instantIn(-8)}&to=${instantIn(0)}`, 422, 'validation_failed');
    // Each reader has the requests of its scope there; the one who reads none is refused.
    const path = `${REQUEST_LOGS}?guardrail_id=${guardrail}&from=${instantIn(-1)}&to=${instantIn(0)}`;
    for (const who of [people().platform_viewer, people().billing_admin, people().org_admin, people().team_admin]) {
      expect((await done(await sessionOf(who), 'GET', path)).items, who.email).toHaveLength(50);
    }
    expect((await done(await sessionOf(people().member), 'GET', path)).items).toEqual([]);
    await refused(await sessionOf(people().viewer), 'GET', path, 403, 'forbidden');
  });
});

proves(EVALUATION, 'the_settings_stay_in_this_browser_and_with_one_user', async (page) => {
  const { admin, org_admin } = people();
  const label = (name: string) => text(`widgets.evaluation_settings${name}`);
  const form = async () => openFresh(page, MONITOR, 'evaluation_settings');
  const prompt = (place: Locator) => place.getByLabel(label('_prompt'), { exact: true });
  const schema = (place: Locator) => place.getByLabel(label('_schema'), { exact: true });
  const judge = (place: Locator) => place.getByLabel(label('_model'), { exact: true });
  await signIn(page, admin);
  let place = await form();
  const offered = [await prompt(place).inputValue(), await schema(place).inputValue(), await judge(place).inputValue()];
  expect(offered[0]).not.toBe('');

  // What is saved is for the browser alone.
  const sent: string[] = [];
  const note = (request: Request) => sent.push(`${request.method()} ${request.url()}`);
  page.on('request', note);
  await prompt(place).fill('Say whether the text is kind.');
  await schema(place).fill('{"type":"object"}');
  await judge(place).fill('a-judge');
  await press(place, 'save');
  await expect(place.getByRole('status')).toHaveText(label('_saved'));
  page.off('request', note);
  expect(sent).toEqual([]);

  const holds = async (values: string[]) => {
    place = await form();
    await expect(prompt(place)).toHaveValue(values[0] ?? '');
    await expect(schema(place)).toHaveValue(values[1] ?? '');
    await expect(judge(place)).toHaveValue(values[2] ?? '');
  };
  const typed = ['Say whether the text is kind.', '{"type":"object"}', 'a-judge'];
  await page.reload();
  await holds(typed);
  await become(page, org_admin);
  await holds(offered);
  await become(page, admin);
  await holds(typed);
  await place.getByRole('button', { name: label('_reset_prompt'), exact: true }).click();
  await expect(prompt(place)).toHaveValue(offered[0] ?? '');
  await press(place, 'save');
  await expect(place.getByRole('status')).toHaveText(label('_saved'));
  await holds([offered[0] ?? '', '{"type":"object"}', 'a-judge']);
});

proves(EVALUATION, 'a_browser_that_keeps_nothing_says_so', async (page) => {
  await signIn(page, people().admin);
  const place = await openFresh(page, MONITOR, 'evaluation_settings');
  await page.evaluate(() => {
    Storage.prototype.setItem = () => {
      throw new DOMException('no room', 'QuotaExceededError');
    };
  });
  await place.getByLabel(text('widgets.evaluation_settings_model'), { exact: true }).fill('not-kept');
  await press(place, 'save');
  await expect(place.getByRole('alert')).toHaveText(text('widgets.evaluation_settings_refused'));
  const again = await openFresh(page, MONITOR, 'evaluation_settings');
  await expect(again.getByLabel(text('widgets.evaluation_settings_model'), { exact: true })).not.toHaveValue('not-kept');
});

proves(COMPLIANCE, 'a_request_is_checked_by_the_guardrails_that_judged_it', async (page) => {
  test.setTimeout(180_000);
  const { org_admin, team_admin, member, billing_admin, bare, other_org } = people();
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'monitor-checked');
  const key = await newKey(admin, 'monitor-checked', { owner: { user_id: member.user_id } });
  await settled();
  const unguarded = await answered('200', () => chat(key.secret, model.name));
  let guarded = '';
  await watched(admin, 'monitor-checked', 'monitor-sherbet', async () => {
    await answered('400', () => chat(key.secret, model.name, says('some monitor-sherbet')));
    guarded = await answered('200', () => chat(key.secret, model.name));
  });
  const report = (regulation: string, id: string) => `${COMPLIES}/${regulation}?request_id=${encodeURIComponent(id)}`;
  // A request can be checked once it is booked and what judged it is stored.
  await expect
    .poll(async () => {
      const said = await send(admin, 'GET', report('eu-ai-act', guarded));
      return said.body?.compliant;
    }, { timeout: 30_000 })
    .toBe(true);
  await expect.poll(async () => (await send(admin, 'GET', report('eu-ai-act', unguarded))).status, { timeout: 30_000 }).toBe(200);

  await signIn(page, people().admin);
  const section = await openFresh(page, MONITOR, 'compliance_checks');
  const chooser = section.getByRole('form', { name: text('kit.chooser'), exact: true });
  const check = (regulation: string, id: string) =>
    asked(page, `${COMPLIES}/${regulation}`, { request_id: id }, async () => {
      await fieldOf(chooser, 'regulation').selectOption(regulation);
      await fieldOf(chooser, 'request_id').fill(id);
      await press(chooser, 'load');
    });
  const passed = (body: Reply['body']) => body.checks.map((one: Row) => [one['check_name'], one['passed']]);
  const eu = ['Guardrails applied', 'Content screened before LLM', 'Audit record complete'];
  const gdpr = ['Data protection applied', 'Sensitive data protected', 'Audit record complete'];
  const all = (names: string[]) => names.map((name) => [name, true]);
  const good = await check('eu-ai-act', guarded);
  expect([good.body.regulation, good.body.compliant, passed(good.body)]).toEqual(['EU AI Act', true, all(eu)]);
  for (const name of eu) await expect(section.getByRole('table').getByRole('row').filter({ hasText: name })).toHaveCount(1);
  const data = await check('gdpr', guarded);
  expect([data.body.regulation, data.body.compliant, passed(data.body)]).toEqual(['GDPR', true, all(gdpr)]);
  const told = (name: string, as: 'kit.yes' | 'kit.no') =>
    expect(section.getByRole('table').getByRole('row').filter({ hasText: name }).getByRole('cell', { name: text(as), exact: true })).toHaveCount(1);
  for (const name of gdpr) await told(name, 'kit.yes');
  const open = await check('gdpr', unguarded);
  expect([open.body.compliant, passed(open.body)]).toEqual([
    false,
    // Without the verdict of a guardrail the record is not complete either (design, lines 6702 and 6706).
    gdpr.map((name) => [name, false]),
  ]);
  await told('Data protection applied', 'kit.no');
  const bad = await check('eu-ai-act', unguarded);
  expect(bad.body.compliant).toBe(false);
  expect(passed(bad.body)).toContainEqual(['Guardrails applied', false]);
  await told('Guardrails applied', 'kit.no');
  expect(await rows('guardrail_results', { request_id: uuid(unguarded.replace(/^req_/, '')) })).toEqual([]);
  expect((await rows('guardrail_results', { request_id: uuid(guarded.replace(/^req_/, '')) })).length).toBeGreaterThan(0);

  const nobody = `req_${'0'.repeat(26)}`;
  const none = await check('eu-ai-act', nobody);
  expect([none.status, none.body.error.code]).toEqual([404, 'not_found']);
  await expect(section.getByRole('alert')).toContainText('not_found');

  // Whoever sees the spend of a request may check it.
  const foreign = await newKey(admin, 'monitor-foreign', { team_id: other_org.team_id, owner: { user_id: people().dual.user_id } });
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: other_org.org_id, model_group_id: model.group } });
  await settled();
  const theirs = await answered('200', () => chat(foreign.secret, model.name));
  await expect.poll(async () => (await send(admin, 'GET', report('gdpr', theirs))).status, { timeout: 30_000 }).toBe(200);
  await done(await sessionOf(billing_admin), 'GET', report('gdpr', theirs));
  for (const who of [org_admin, team_admin, member]) {
    const session = await sessionOf(who);
    await done(session, 'GET', report('gdpr', guarded));
    await refused(session, 'GET', report('gdpr', theirs), 404, 'not_found');
  }
  await refused(await sessionOf(bare), 'GET', report('gdpr', guarded), 403, 'forbidden');
});

// tool-policies

const REGISTRY = 'tool-policies/registry_and_default_policy';
const OVERRIDES = 'tool-policies/per_key_team_overrides';
const TOOL_LOGS = 'tool-policies/detail_logs_and_spend';

const POLICIES = 'tool-policies';
const TOOLS = '/admin/v1/tools';
const REGISTRY_FN = 'registry_and_default_policy';

/** A key of the team of `org_admin` that may use tools. */
const toolKey = (admin: APIRequestContext, name: string, more: Row = {}): Promise<{ id: string; secret: string }> =>
  newKey(admin, name, { scopes: ['inference', 'mcp'], ...more });

/** The names of the tools of server `prefix` that `secret` may use. */
async function toolsOf(secret: string, prefix: string): Promise<string[]> {
  const names: string[] = [];
  for (let cursor = ''; ; ) {
    const { status, body } = await call(secret, `/mcp-rest/tools/list${cursor === '' ? '' : `?cursor=${encodeURIComponent(cursor)}`}`);
    expect(status, JSON.stringify(body)).toBe(200);
    names.push(...body.tools.map(({ name }: { name: string }) => name));
    if (typeof body.nextCursor !== 'string') return names.filter((name) => name.startsWith(`${prefix}-`)).sort();
    cursor = body.nextCursor;
  }
}

/** The id of tool `name` of server `server`, once a key has seen it. */
async function toolIn(admin: APIRequestContext, secret: string, server: { id: string }, prefix: string, name: string): Promise<string> {
  await settled();
  await expect.poll(() => toolsOf(secret, prefix)).toContain(`${prefix}-${name}`);
  let id: string | undefined;
  await expect
    .poll(async () => {
      const { items } = await done(admin, 'GET', `${TOOLS}?limit=200&name=${name}`);
      id = items.find((one: Row) => one['server_id'] === server.id)?.id;
      return id;
    })
    .toBeDefined();
  return id ?? '';
}

/** Once what was changed is in effect, a call of `tool` is answered with `status`, and refused by `code`. */
async function toolAnswers(secret: string, tool: string, status: number, code?: string): Promise<void> {
  await settled();
  await expect
    .poll(async () => {
      const reply = await callTool(secret, tool);
      return [reply.status, reply.body?.error?.code];
    })
    .toEqual([status, code]);
}

/** A tool `<server>-look` of the organization of `org_admin`; its id. */
async function makeOwnTool(
  admin: APIRequestContext,
  name: string,
  owner_org = people().org_admin.org_id,
  holder: Row = {},
): Promise<string> {
  const content = JSON.stringify({
    openapi: '3.0.0',
    info: { title: name, version: '1' },
    paths: { '/look': { get: { operationId: 'look', summary: 'Look', responses: { 200: { description: 'What is there' } } } } },
  });
  const spec = await done(admin, 'POST', '/admin/v1/mcp-openapi-specs', { body: { owner_org, name, content } });
  const server = await done(admin, 'POST', '/admin/v1/mcp-servers', {
    body: {
      owner_org,
      name,
      transport: 'openapi',
      url: 'https://api.example.org',
      openapi_spec_id: spec.id,
      auth: { kind: 'none' },
      default_cost_per_query: '0',
      visibility: 'all_keys',
    },
  });
  const key = await toolKey(admin, name, holder);
  return toolIn(admin, key.secret, server, name, 'look');
}

const policyOf = (tool: string): Promise<Row> => row('tool_policies', { tool_id: uuid(tool) });

proves(REGISTRY, 'the_policy_of_a_tool_decides_whether_it_is_called', async (page) => {
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const server = await makeServer(admin, 'pol_registry');
  const { secret } = await toolKey(admin, 'pol-registry');
  const id = await toolIn(admin, secret, server, 'pol_registry', 'echo');
  await toolAnswers(secret, 'pol_registry-echo', 200);
  const calls = async () => (await server.asked()).length;

  const place = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
  await expect(place.getByRole('table')).toBeVisible();
  const entries = await everyEntry(place, TOOLS, { name: 'echo' }, () => narrow(place, 'name', 'echo'));
  expect(listedIn(entries)).toEqual(idsOf(await rows('tools', { name: 'echo' })));
  expect(entries.every((one) => one['name'] === 'echo')).toBe(true);
  expect(listedIn(entries)).toContain(id);

  const sets = async (action: string, policy: string, version: number): Promise<void> => {
    const form = formOf(await openRow(place, id), action);
    await fieldOf(form, 'policy').selectOption(policy);
    const { sent, status } = await wrote(page, `${TOOLS}/${id}/policy`, () => press(form, action));
    expect(status).toBeLessThan(300);
    expect(sent).toEqual({ policy });
    expect(await policyOf(id)).toMatchObject({ policy, version });
    await page.reload();
    const again = await asked(page, `${TOOLS}/${id}`, {}, () => openRow(place, id));
    expect(again.body.policy).toMatchObject({ policy, version });
    await expect(fieldOf(formOf(place, 'replace_policy'), 'policy')).toHaveValue(policy);
  };
  await sets('set_policy', 'deny', 1);
  await toolAnswers(secret, 'pol_registry-echo', 403, 'tool_denied');
  expect(await toolsOf(secret, 'pol_registry')).toEqual(['pol_registry-whoami']);
  const heard = await calls();
  expect((await callTool(secret, 'pol_registry-echo')).status).toBe(403);
  expect(await calls()).toBe(heard);
  await sets('replace_policy', 'allow', 2);
  await toolAnswers(secret, 'pol_registry-echo', 200);
  expect(await calls()).toBeGreaterThan(heard);
  expect(await toolsOf(secret, 'pol_registry')).toEqual(['pol_registry-echo', 'pol_registry-whoami']);
  await sets('replace_policy', 'require_approval', 3);
  await toolAnswers(secret, 'pol_registry-echo', 403, 'approval_required');

  const options = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools/policy-options');
  await expect(options.getByRole('listitem')).toHaveText(['allow', 'deny', 'require_approval']);
});

proves(REGISTRY, 'a_policy_somebody_else_wrote_first_stays', async (page) => {
  await signIn(page, people().admin);
  const admin = page.request;
  const server = await makeServer(admin, 'pol_raced');
  const { secret } = await toolKey(admin, 'pol-raced');
  const id = await toolIn(admin, secret, server, 'pol_raced', 'whoami');
  const path = `${TOOLS}/${id}/policy`;
  const place = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
  const form = formOf(await openRow(place, id), 'set_policy');
  await fieldOf(form, 'policy').selectOption('allow');
  await done(admin, 'PUT', path, { body: { policy: 'deny' } });
  await unchanged('tool_policies', { tool_id: uuid(id) }, async () => {
    const { status, body } = await wrote(page, path, () => press(form, 'set_policy'));
    expect([status, body.error.code]).toEqual([409, 'already_exists']);
  });
  const again = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
  const replace = formOf(await openRow(again, id), 'replace_policy');
  await expect(fieldOf(replace, 'policy')).toHaveValue('deny');
  await fieldOf(replace, 'policy').selectOption('allow');
  await done(admin, 'PUT', path, { version: 1, body: { policy: 'require_approval' } });
  await unchanged('tool_policies', { tool_id: uuid(id) }, async () => {
    const { status, body } = await wrote(page, path, () => press(replace, 'replace_policy'));
    expect([status, body.error.code]).toEqual([409, 'version_conflict']);
    await expect(replace.getByRole('alert').first()).toContainText(text('shell.conflict'));
    await refused(admin, 'PUT', path, 400, 'invalid_request', { version: 2, body: { policy: 'perhaps' } });
  });
  const fresh = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
  await expect(fieldOf(formOf(await openRow(fresh, id), 'replace_policy'), 'policy')).toHaveValue('require_approval');
});

proves(REGISTRY, 'each_reader_sees_the_tools_of_its_scope_and_only_their_owner_decides', async (page) => {
  test.setTimeout(120_000);
  const { platform_viewer, org_admin, team_admin, billing_admin, member, viewer } = people();
  const admin = await sessionOf(people().admin);
  const server = await makeServer(admin, 'pol_seen');
  const { secret } = await toolKey(admin, 'pol-seen');
  const shared = await toolIn(admin, secret, server, 'pol_seen', 'echo');
  const own = await makeOwnTool(admin, 'pol_own');
  const body = { policy: 'deny' };
  await unchanged('tool_policies', {}, async () => {
    await become(page, platform_viewer);
    const place = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
    await expect((await openRow(place, shared)).getByRole('definition').first()).toBeVisible();
    await expect(page.getByRole('form', { name: text('actions.set_policy'), exact: true })).toHaveCount(0);
    for (const id of [shared, own]) await refused(page.request, 'PUT', `${TOOLS}/${id}/policy`, 403, 'forbidden', { body });
    // A tool of the platform is not there for an organization.
    const session = await sessionOf(org_admin);
    await refused(session, 'GET', `${TOOLS}/${shared}`, 404, 'not_found');
    await refused(session, 'PUT', `${TOOLS}/${shared}/policy`, 404, 'not_found', { body });
    for (const who of [billing_admin, member, viewer]) {
      await become(page, who);
      await page.goto(consoleUrl(`/${POLICIES}`));
      await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
      await refused(page.request, 'PUT', `${TOOLS}/${own}/policy`, 404, 'not_found', { body });
    }
    await become(page, team_admin);
    const seen = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
    const panel = await openRow(seen, own);
    await expect(panel.getByRole('definition').first()).toBeVisible();
    await refused(page.request, 'PUT', `${TOOLS}/${own}/policy`, 404, 'not_found', { body });
    await lacking('D72', /Received: +1/, () => expect(formOf(panel, 'set_policy')).toHaveCount(0, { timeout: 3_000 }));
  });
  await become(page, org_admin);
  const mine = blockOf(await openFresh(page, POLICIES, REGISTRY_FN), 'tools');
  const form = formOf(await openRow(mine, own), 'set_policy');
  await fieldOf(form, 'policy').selectOption('deny');
  expect((await wrote(page, `${TOOLS}/${own}/policy`, () => press(form, 'set_policy'))).status).toBeLessThan(300);
  expect(await policyOf(own)).toMatchObject({ policy: 'deny', version: 1 });
});

/** The overrides of tool `id`, opened by whoever is signed in. */
async function overridesOf(page: Page, id: string): Promise<Locator> {
  const section = await openFresh(page, POLICIES, 'per_key_team_overrides');
  await asked(page, `${TOOLS}/${id}/overrides`, {}, () => choose(section, text('objects.tool'), id));
  return section;
}

/** Adds an override on the page; its id. */
async function overrides(section: Locator, tool: string, target: 'key_id' | 'team_id', id: string, policy: string): Promise<string> {
  const form = formOf(await openCreate(section), 'create');
  await fieldOf(form, target).fill(id);
  await fieldOf(form, 'policy').selectOption(policy);
  const { sent, status, body } = await wrote(section.page(), `${TOOLS}/${tool}/overrides`, () => press(form, 'create'));
  expect(sent).toEqual({ [target]: id, policy });
  expect(status).toBe(201);
  const other = target === 'key_id' ? 'team_id' : 'key_id';
  expect(await row('tool_policy_overrides', { id: body.id })).toMatchObject({ tool_id: uuid(tool), [target]: uuid(id), [other]: null, policy, version: 1 });
  return body.id;
}

proves(OVERRIDES, 'an_override_is_for_one_key_or_team_and_a_key_goes_before_its_team', async (page) => {
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const server = await makeServer(admin, 'pol_overridden');
  const team = await makeTeam(admin, 'pol-overridden');
  const one = await toolKey(admin, 'pol-one', { team_id: team });
  const two = await toolKey(admin, 'pol-two', { team_id: team });
  const name = 'pol_overridden-echo';
  const id = await toolIn(admin, one.secret, server, 'pol_overridden', 'echo');
  for (const { secret } of [one, two]) await toolAnswers(secret, name, 200);

  const section = await overridesOf(page, id);
  const denied = await overrides(section, id, 'key_id', one.id, 'deny');
  await toolAnswers(one.secret, name, 403, 'tool_denied');
  await toolAnswers(two.secret, name, 200);
  expect(await toolsOf(one.secret, 'pol_overridden')).toEqual(['pol_overridden-whoami']);
  const listed = (await done(admin, 'GET', `${TOOLS}/${id}/overrides`)).items;
  expect(listed.map((of: Row) => [of['id'], of['policy'], of['version']])).toEqual([[denied, 'deny', 1]]);
  const again = await overridesOf(page, id);
  await act(again, 'delete', denied);
  await expect.poll(() => rows('tool_policy_overrides', { tool_id: uuid(id) })).toEqual([]);
  await toolAnswers(one.secret, name, 200);

  await overrides(again, id, 'team_id', team, 'deny');
  await toolAnswers(one.secret, name, 403, 'tool_denied');
  await overrides(again, id, 'key_id', one.id, 'allow');
  await toolAnswers(one.secret, name, 200);
  await toolAnswers(two.secret, name, 403, 'tool_denied');
});

proves(OVERRIDES, 'an_override_of_nobody_of_two_or_of_strangers_is_refused', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, team_admin, second_team, other_org, platform_viewer, member, billing_admin, viewer } = people();
  const admin = await sessionOf(people().admin);
  const server = await makeServer(admin, 'pol_refused');
  const key = await toolKey(admin, 'pol-refused');
  const shared = await toolIn(admin, key.secret, server, 'pol_refused', 'echo');
  const own = await makeOwnTool(admin, 'pol_refused_own');
  const abroad = { team_id: other_org.team_id, owner: { user_id: people().dual.user_id } };
  const foreign = await newKey(admin, 'pol-foreign', abroad);
  const theirs = await makeOwnTool(admin, 'pol_refused_theirs', other_org.org_id, abroad);
  const second = await newKey(admin, 'pol-second', { team_id: second_team });
  const path = (tool: string) => `${TOOLS}/${tool}/overrides`;
  const policy = 'deny';
  await signIn(page, people().admin);
  const section = await overridesOf(page, shared);
  await unchanged('tool_policy_overrides', {}, async () => {
    const form = formOf(await openCreate(section), 'create');
    await fieldOf(form, 'policy').selectOption(policy);
    const none = await wrote(page, path(shared), () => press(form, 'create'));
    expect([none.status, none.body.error.code]).toEqual([400, 'invalid_request']);
    await expect(form.getByRole('alert').first()).toContainText('name exactly one of `key_id`, `team_id`');
    await fieldOf(form, 'key_id').fill(key.id);
    await fieldOf(form, 'team_id').fill(org_admin.team_id);
    const both = await wrote(page, path(shared), () => press(form, 'create'));
    expect([both.status, both.body.error.code]).toEqual([400, 'invalid_request']);
    await refused(admin, 'POST', path(own), 422, 'out_of_scope', { body: { key_id: foreign.id, policy } });
    await refused(admin, 'POST', path(own), 422, 'out_of_scope', { body: { team_id: other_org.team_id, policy } });
    await refused(await sessionOf(platform_viewer), 'POST', path(own), 403, 'forbidden', { body: { key_id: key.id, policy } });
    await refused(await sessionOf(team_admin), 'POST', path(own), 403, 'forbidden', { body: { team_id: second_team, policy } });
    await refused(await sessionOf(team_admin), 'POST', path(own), 403, 'forbidden', { body: { key_id: second.id, policy } });
    await refused(await sessionOf(org_admin), 'POST', path(theirs), 404, 'not_found', { body: { key_id: foreign.id, policy } });
    for (const who of [member, billing_admin, viewer]) {
      const session = await sessionOf(who);
      await refused(session, 'POST', path(own), 404, 'not_found', { body: { key_id: key.id, policy } });
      await refused(session, 'POST', path(shared), 403, 'forbidden', { body: { key_id: key.id, policy } });
    }
  });
  // The administrator of an organization decides for its tools, and that of a team for that team, on the page as well.
  await become(page, org_admin);
  await overrides(await overridesOf(page, own), own, 'key_id', key.id, 'deny');
  await become(page, team_admin);
  await overrides(await overridesOf(page, own), own, 'team_id', team_admin.team_id, 'require_approval');
  await become(page, platform_viewer);
  await overridesOf(page, own);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
});

proves(TOOL_LOGS, 'the_calls_of_a_tool_are_listed_and_counted', async (page) => {
  test.setTimeout(240_000);
  const { platform_viewer, org_admin, team_admin, billing_admin, member } = people();
  const admin = await sessionOf(people().admin);
  // A call without a price is counted in the reports and is no spend.
  const server = await makeServer(admin, 'pol_logged', '0.01');
  const { id: key, secret } = await toolKey(admin, 'pol-logged');
  const tool = await toolIn(admin, secret, server, 'pol_logged', 'echo');
  await toolAnswers(secret, 'pol_logged-echo', 200);
  for (let n = 0; n < 53; n += 1) expect((await callTool(secret, 'pol_logged-echo')).status).toBe(200);
  const whoami = await toolLogged({ id: key, secret }, 'pol_logged', 'whoami');
  // Whoever called has nothing to find the request by: the answer does not name it.
  const { headers } = await callTool(secret, 'pol_logged-echo');
  await lacking('D162', /Expected value: +"x-request-id"/, async () => expect(Object.keys(headers)).toContain('x-request-id'));
  const other = String((await logged(whoami))['tool_name']);
  const called = async (name: string) => rows('request_logs', { key_id: uuid(key), tool_name: name });
  const echo = String((await rows('request_logs', { key_id: uuid(key) })).map((one) => one['tool_name']).find((one) => one !== null && one !== other));
  await expect.poll(async () => (await called(echo)).length, { timeout: 30_000 }).toBe(55);

  await signIn(page, people().admin);
  const section = await openFresh(page, POLICIES, 'detail_logs_and_spend');
  const [use, logs] = [blockOf(section, 'analytics/tools'), blockOf(section, 'request-logs?tool')];
  const report = `${ANALYTICS}/tools`;
  const counts = async () => {
    const { items } = await done(admin, 'GET', `${report}?from=${dayIn(0)}&to=${dayIn(0)}`);
    return items.filter((one: Row) => one['mcp_server_id'] === server.id).map((one: Row) => [one['tool_name'], one['calls'], one['errors']]);
  };
  await expect.poll(counts, { timeout: 30_000 }).toEqual([
    [echo, 55, 0],
    [other, 1, 0],
  ]);
  const today = await asked(page, report, { from: dayIn(-1), to: dayIn(0) }, () => dates(use, dayIn(-1), dayIn(0)));
  expect(sum(today.body.items.filter((one: Row) => one['mcp_server_id'] === server.id), 'calls')).toBe(56);
  const earlier = await asked(page, report, { from: dayIn(-9), to: dayIn(-8) }, () => dates(use, dayIn(-9), dayIn(-8)));
  expect(earlier.body.items).toEqual([]);
  await refusesLonger(use, report, 366);

  const chooser = logs.getByRole('form', { name: text('kit.chooser'), exact: true });
  const load = async (name: string) => {
    await fieldOf(chooser, 'tool').fill(name);
    await press(chooser, 'load');
  };
  for (const name of [echo, other]) {
    const entries = await everyEntry(logs, REQUEST_LOGS, { tool: name }, () => load(name), 'request_id');
    expect(listedIn(entries, 'request_id')).toEqual(listedIn(await rows('request_logs', { tool_name: name }), 'request_id'));
    expect(entries.length).toBeGreaterThan(name === echo ? 50 : 0);
  }
  const sent = await sentTo(page, REQUEST_LOGS, async () => {
    await dates(logs, momentIn(-32), momentIn(0));
    await expect(logs.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '31'));
  });
  expect(sent).toEqual([]);
  const days = (from: number) => `from=${instantIn(from)}&to=${instantIn(0)}`;
  await refused(admin, 'GET', `${REQUEST_LOGS}?tool=${echo}&${days(-32)}`, 422, 'validation_failed');
  await asked(page, REQUEST_LOGS, { tool: other }, () => dates(logs, momentIn(-1), momentIn(1)));
  const read = await asked(page, `${REQUEST_LOGS}/${whoami}`, {}, () => openRow(logs, whoami));
  expect(read.body).toMatchObject({ request_id: whoami, tool_name: other, mcp_server_id: server.id });

  // What the calls cost is known to the gateway and shown nowhere on the page.
  const spent = await done(admin, 'GET', `${TOOLS}/${tool}/spend`);
  expect([spent.requests, Number(spent.cost)]).toEqual([55, 0.55]);
  await lacking('D87', /element\(s\) not found/, () =>
    expect(section.getByRole('columnheader', { name: text('columns.cost'), exact: true })).toBeVisible({ timeout: 3_000 }),
  );

  for (const who of [platform_viewer, org_admin, team_admin, billing_admin]) {
    const session = await sessionOf(who);
    expect((await done(session, 'GET', `${REQUEST_LOGS}?tool=${other}&${days(-1)}`)).items.map((one: Row) => one['request_id']), who.email).toContain(whoami);
    await done(session, 'GET', `${report}?from=${dayIn(0)}&to=${dayIn(0)}`);
  }
  await refused(await sessionOf(member), 'GET', `${report}?from=${dayIn(0)}&to=${dayIn(0)}`, 403, 'forbidden');
  await refused(await sessionOf(org_admin), 'GET', `${TOOLS}/${tool}/logs?${days(-1)}`, 404, 'not_found');
});
