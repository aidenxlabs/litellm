import { randomBytes, randomUUID } from 'node:crypto';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname } from 'node:path';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page, Request } from '@playwright/test';

import {
  banning,
  call,
  chat,
  chatAnswer,
  chatIs,
  dayIn,
  done,
  everyItem,
  idsOf,
  instantIn,
  isListedKey,
  isPast,
  KEY_STATES,
  keyRow,
  lacking,
  makeKey,
  makeModel,
  momentIn,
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
  toolServer,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Answer, Asked, Reply, Row, StandIn } from './support/desk';
import { consoleUrl, seed } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  asked,
  blockOf,
  cardFigures,
  choose,
  dates,
  everyRow,
  fieldOf,
  filterBy,
  formOf,
  idsIn,
  lineOf,
  openedRow,
  openRow,
  openSection,
  press,
  rowButton,
  saved,
  secretShown,
  sentTo,
  tableFigures,
  text,
  turnToRow,
  under,
  wrote,
} from './support/pages';

const KEYS = '/admin/v1/keys';
const TEAMS = '/admin/v1/teams';
const MCP_SERVERS = '/admin/v1/mcp-servers';
const MINTS = '/admin/v1/me/playground-keys';
const LOGS = '/admin/v1/request-logs';

type Who = 'admin' | 'platform_viewer' | 'billing_admin' | 'org_admin' | 'team_admin' | 'dual' | 'member' | 'viewer' | 'bare';

const as = (who: Who): Promise<APIRequestContext> => sessionOf(people()[who]);

/** Has each of `names` ask beside the page; a failure says whose it is. */
async function each(names: readonly Who[], asks: (context: APIRequestContext) => Promise<unknown>): Promise<void> {
  for (const name of names) await test.step(name, async () => asks(await as(name)));
}

/** Has `who` read the page from here on. */
const changeTo = (page: Page, who: Who): Promise<void> => become(page, people()[who]);

/** How a check says that what it looked for is not on the page, and that what should have it is. */
const ABSENT = /element\(s\) not found/;
const WITHOUT_IT = /Received string:/;

const sum = (some: readonly Row[], column: string): number => some.reduce((all, one) => all + Number(one[column]), 0);

/** Money as it adds up: what a sum of floats is off by is not a difference. */
const money = (value: unknown): number => Number(Number(value).toFixed(9));

const makeTeam = async (admin: APIRequestContext, name: string, more: Row = {}): Promise<string> =>
  (await done(admin, 'POST', TEAMS, { body: { org_id: people().org_admin.org_id, name, ...more } })).id;

/** Changes `more` of `team`. */
async function changeTeam(admin: APIRequestContext, team: string, more: Row): Promise<void> {
  const { version } = await done(admin, 'GET', `${TEAMS}/${team}`);
  await done(admin, 'PATCH', `${TEAMS}/${team}`, { version, body: more });
}

/** Makes `user` a member of `team`; what takes them out of it again. */
async function joined(admin: APIRequestContext, team: string, user: string): Promise<() => Promise<void>> {
  const { id } = await done(admin, 'POST', `${TEAMS}/${team}/members`, { body: { user_id: user, role: 'member' } });
  return async () => {
    await done(admin, 'DELETE', `${TEAMS}/${team}/members/${id}`);
  };
}

/** The usage of 1000 tokens read and 100 written: at the prices of gpt-4o 0.0025 + 0.001 = 0.0035 USD. */
const USAGE = { prompt_tokens: 1000, completion_tokens: 100, total_tokens: 1100 };
const CHAT_COSTS = 0.0035;

const chunk = (more: Row): string =>
  JSON.stringify({ id: 'chatcmpl-1', object: 'chat.completion.chunk', created: 1, model: 'gpt-4o', ...more });
const piece = (delta: Row, finish_reason: string | null = null): string =>
  chunk({ choices: [{ index: 0, delta, finish_reason }] });

/** An answer that comes in `pieces`, with the usage of `chatAnswer`. */
const streamed = (...pieces: string[]): Answer => ({
  events: [
    piece({ role: 'assistant', content: '' }),
    ...pieces.map((content) => piece({ content })),
    piece({}, 'stop'),
    chunk({ choices: [], usage: USAGE }),
    '[DONE]',
  ],
});

/** An answer that has `tool` called with `said`. */
const asksFor = (tool: string, said: string): Answer => ({
  json: {
    id: 'chatcmpl-1',
    object: 'chat.completion',
    created: 1,
    model: 'gpt-4o',
    choices: [
      {
        index: 0,
        message: {
          role: 'assistant',
          content: null,
          tool_calls: [{ id: 'call_1', type: 'function', function: { name: tool, arguments: JSON.stringify({ text: said }) } }],
        },
        finish_reason: 'tool_calls',
      },
    ],
    usage: USAGE,
  },
});

const FAILS: Answer = { status: 500, json: { error: { message: 'the provider fell over', type: 'server_error', code: null } } };

/** How often a provider that fails is asked for one request: once, and twice more by a policy nobody changed (design §8.3). */
const TRIES = 3;

/** Lets a deployment of `group` that failed be asked again at once. */
async function forgives(admin: APIRequestContext, group: string): Promise<void> {
  const path = `/admin/v1/model-groups/${group}/routing-policy`;
  const { version, routing_policy: policy } = await done(admin, 'GET', path);
  await done(admin, 'PUT', path, { version, body: { ...policy, cooldown: { ...policy.cooldown, cooldown_ms: 1 } } });
}

/** An MCP server of the platform with the tools `<name>-echo` and `<name>-whoami`. */
async function makeServer(admin: APIRequestContext, name: string): Promise<{ id: string; asked: () => Promise<unknown[]> }> {
  const { url, asked } = await toolServer();
  const body = { owner_org: null, name, transport: 'http', url, auth: { kind: 'none' }, default_cost_per_query: '0', visibility: 'all_keys' };
  return { id: (await done(admin, 'POST', MCP_SERVERS, { body })).id, asked };
}

const documentOf = (one: Asked | undefined): Row => (one?.json ?? {}) as Row;
const messagesOf = (one: Asked | undefined): Row[] => (documentOf(one)['messages'] ?? []) as Row[];

/** The entries `key` has in the log for requests of `family`, oldest first, once there are `due`. */
async function logsOf(key: string, family: string, due: number): Promise<Row[]> {
  const holding = { key_id: uuid(key), route_family: family };
  await expect.poll(async () => (await rows('request_logs', holding)).length, { timeout: 30_000 }).toBe(due);
  return (await rows('request_logs', holding)).sort((a, b) => String(a['started_at']).localeCompare(String(b['started_at'])));
}

/** What `key` has spent by the day, once `requests` are counted. */
async function booked(key: string, requests: number): Promise<Row[]> {
  const holding = { scope_type: 'key', scope_id: key, period_type: 'day' };
  await expect.poll(async () => sum(await rows('spend_rollups', holding), 'requests'), { timeout: 30_000 }).toBe(requests);
  return rows('spend_rollups', holding);
}

/**
 * `failures` of a provider of gpt-4o are all that `key` pays for: what was sent, as the gateway counted it, and no answer.
 * No provider says that its own faults are free (design, lines 961 and 2311).
 */
async function paysForFailures(key: string, failures: number): Promise<void> {
  const paid = async () => (await rows('spend_events', { key_id: uuid(key) })).filter(({ cost }) => money(cost) > 0);
  await expect.poll(async () => (await paid()).length, { timeout: 30_000 }).toBe(failures);
  for (const { cost, settlement_basis, detail } of await paid()) {
    const { usage } = (detail as { llm: { usage: Record<string, number> } }).llm;
    expect([settlement_basis, usage['output_text']]).toEqual(['partial_evidence', 0]);
    expect(usage['input_uncached']).toBeGreaterThan(0);
    // A token that is read is 0.0000025.
    expect(money(cost)).toBe(money(Number(usage['input_uncached']) * 0.0000025));
  }
}

/** The short-lived key the page is given by what `asks` does. */
async function keyOfPage(page: Page, asks: () => Promise<unknown>): Promise<{ id: string; secret: string }> {
  const { status, body } = await wrote(page, MINTS, asks);
  expect(status).toBe(201);
  return { id: body.key_id, secret: body.secret };
}

const chatPane = (page: Page): Locator => page.getByRole('group', { name: text('nav.chat'), exact: true });

/** The key the page at `path` is given when it is opened anew. */
async function keyOfOpened(page: Page, path: string): Promise<{ id: string; secret: string }> {
  // Members land on the chat: the key that was asked for then is not the one that is waited for.
  await page.goto('about:blank');
  return keyOfPage(page, () => page.goto(consoleUrl(path)));
}

/** The chat, opened anew, and the key it has been given. */
async function openChat(page: Page): Promise<{ pane: Locator; key: { id: string; secret: string } }> {
  const key = await keyOfOpened(page, '/chat');
  const pane = chatPane(page);
  await expect(pane).toBeVisible();
  return { pane, key };
}

/** Has the page work for `team`. */
async function workFor(page: Page, team: string): Promise<void> {
  const field = page.getByRole('combobox', { name: text('fields.team_id'), exact: true });
  const turn = page.getByRole('button', { name: new RegExp(`^${text('team.current').replace('{{name}}', '')}`) });
  await expect(field.or(turn).first()).toBeVisible();
  if (!(await field.isVisible())) await turn.click();
  await field.fill(team);
  // What it was chosen in goes away once it is.
  await expect(field).toHaveCount(0);
}

/** The chat for `team`, whichever team it is opened with. */
async function openChatIn(page: Page, team: string): Promise<{ pane: Locator; key: { id: string; secret: string } }> {
  const opened = await openChat(page);
  if ((await keyRow(opened.key.id))['team_id'] === uuid(team)) return opened;
  return { pane: opened.pane, key: await keyOfPage(page, () => workFor(page, team)) };
}

const modelsIn = (pane: Locator): Promise<string[]> =>
  fieldOf(pane, 'model')
    .locator('option')
    .evaluateAll((options) => options.map((option) => option.getAttribute('value') ?? ''));

/** The models a client of the gateway is told of. */
const modelsFor = async (secret: string): Promise<string[]> =>
  ((await call(secret, '/v1/models')).body.data as { id: string }[]).map(({ id }) => id).sort();

async function say(pane: Locator, words: string): Promise<void> {
  const form = formOf(pane, 'send');
  await fieldOf(form, 'message').fill(words);
  await press(form, 'send');
}

/** The lines of the conversation, each behind who said it. */
const turnsOf = (pane: Locator): Promise<string[]> =>
  pane
    .getByRole('list', { name: text('pages.chat.transcript'), exact: true })
    .getByRole('listitem')
    .evaluateAll((lines) => lines.map((line) => (line.textContent ?? '').replace(/\s+/g, ' ').trim()));

const hears = (pane: Locator, ...due: string[]): Promise<void> => expect.poll(() => turnsOf(pane)).toEqual(due);

const MODEL_SELECT = 'chat/model_select';

proves(MODEL_SELECT, 'each_message_goes_to_the_model_that_is_chosen', async (page) => {
  const admin = await as('admin');
  const { team_id } = people().member;
  const [one, two] = [
    await makeModel(admin, 'picked-one', await standIn(streamed('from one'))),
    await makeModel(admin, 'picked-two', await standIn(streamed('from two')), { upstream_model: 'gpt-4.1-mini' }),
  ];
  const { secret } = await makeKey(await as('org_admin'), 'picked-key');
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  const offered = await modelsIn(pane);
  expect(offered).toEqual(expect.arrayContaining([one.name, two.name]));
  expect(offered.sort()).toEqual(await modelsFor(secret));

  const heard: string[] = [];
  for (const [n, model] of [one, two, one].entries()) {
    await fieldOf(pane, 'model').selectOption(model.name);
    await say(pane, `question ${n}`);
    heard.push(`You question ${n}`, model === one ? 'Model from one' : 'Model from two');
    await hears(pane, ...heard);
  }
  const askedFor = async (provider: StandIn) => (await provider.asked()).map((asked) => documentOf(asked)['model']);
  expect(await askedFor(one.provider)).toEqual(['gpt-4o', 'gpt-4o']);
  expect(await askedFor(two.provider)).toEqual(['gpt-4.1-mini']);
  const logs = await logsOf(key.id, 'chat', 3);
  expect(logs.map((log) => [log['requested_model'], log['requested_group_id'], log['http_status']])).toEqual([
    [one.name, uuid(one.group), 200],
    [two.name, uuid(two.group), 200],
    [one.name, uuid(one.group), 200],
  ]);

  // A model the team may no longer call is not there to choose.
  await changeTeam(admin, team_id, { allowed_models: [one.name] });
  await settled();
  expect(await modelsIn((await openChat(page)).pane)).toEqual([one.name]);
  await changeTeam(admin, team_id, { allowed_models: [] });
  await settled();
  expect((await modelsIn((await openChat(page)).pane)).sort()).toEqual(offered);
});

proves(MODEL_SELECT, 'an_administrator_of_the_platform_chats_as_a_member_of_a_team', async (page) => {
  const admin = await as('admin');
  const model = await makeModel(admin, 'picked-by-the-admin', await standIn(streamed('for the team')));
  const team = await makeTeam(admin, 'picked-team', { allowed_models: [model.name] });
  const me = (await done(admin, 'GET', '/admin/v1/me')).user_id;
  const membership = { team_id: uuid(team), user_id: uuid(me) };
  await settled();
  await refused(admin, 'POST', MINTS, 403, 'forbidden', { body: { team_id: team } });

  await signIn(page, people().admin);
  await page.goto(consoleUrl('/chat'));
  await expect(page.getByRole('region', { name: text('team.choose'), exact: true })).toBeVisible();
  await expect(chatPane(page)).toHaveCount(0);
  expect(await rows('memberships', membership)).toEqual([]);
  const key = await keyOfPage(page, () => workFor(page, team));
  const joins = await row('memberships', membership);
  expect(joins['role']).toBe('member');

  const pane = chatPane(page);
  expect(await modelsIn(pane)).toEqual([model.name]);
  await say(pane, 'hello');
  await hears(pane, 'You hello', 'Model for the team');
  const [log] = await logsOf(key.id, 'chat', 1);
  expect(log).toMatchObject({ team_id: uuid(team), user_id: uuid(me), requested_model: model.name, http_status: 200 });
  await done(admin, 'DELETE', `${TEAMS}/${team}/members/${ulid(String(joins['id']))}`);
});

proves(MODEL_SELECT, 'a_team_without_a_model_is_told_so_and_sends_nothing', async (page) => {
  const { dual, other_org } = people();
  await signIn(page, dual);
  const { pane, key } = await openChat(page);
  expect((await keyRow(key.id))['team_id']).toBe(uuid(other_org.team_id));
  await expect(pane.getByText(text('pages.chat.no_models'), { exact: true })).toBeVisible();
  await expect(fieldOf(pane, 'model')).toHaveCount(0);
  const sent: string[] = [];
  page.on('request', (request) => sent.push(`${request.method()} ${request.url()}`));
  const form = formOf(pane, 'send');
  await fieldOf(form, 'message').fill('is anybody there?');
  await expect(form.getByRole('button', { name: text('actions.send'), exact: true })).toBeDisabled();
  await fieldOf(form, 'message').press('Enter');
  // Requests are written down in turn: once this one is, one before it would be too.
  const only = await logged(await chat(key.secret, 'nobody-is-there'));
  expect(sent.filter((request) => request.includes('/v1/chat/'))).toEqual([]);
  expect(requestIds(await rows('request_logs', { key_id: uuid(key.id), route_family: 'chat' }))).toEqual(requestIds([only]));
});

proves(MODEL_SELECT, 'who_is_in_no_team_is_told_whom_to_ask', async (page) => {
  const bare = await as('bare');
  const me = (await done(bare, 'GET', '/admin/v1/me')).user_id;
  await signIn(page, people().bare);
  await page.goto(consoleUrl('/chat'));
  const notice = page.getByRole('alert').filter({ hasText: text('team.none') });
  await expect(notice).toBeVisible();
  await expect(notice).toContainText(text('team.your_id'));
  await expect(notice.locator('code')).toHaveText(me);
  await expect(chatPane(page)).toHaveCount(0);
  await unchanged('api_keys', { origin: 'playground' }, () =>
    refused(bare, 'POST', MINTS, 403, 'forbidden', { body: { team_id: people().member.team_id } }),
  );
});

const MULTI_TURN = 'chat/multi_turn_stream';

proves(MULTI_TURN, 'the_conversation_so_far_goes_with_each_message', async (page) => {
  const model = await makeModel(await as('admin'), 'talks', await standIn(streamed('Hel', 'lo.'), streamed('Still ', 'here.')));
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'first question');
  await hears(pane, 'You first question', 'Model Hello.');
  await say(pane, 'second question');
  await hears(pane, 'You first question', 'Model Hello.', 'You second question', 'Model Still here.');

  const asked = await model.provider.asked();
  expect(asked.map((one) => [one.path, documentOf(one)['stream']])).toEqual([
    ['/v1/chat/completions', true],
    ['/v1/chat/completions', true],
  ]);
  const first = { role: 'user', content: 'first question' };
  expect(asked.map(messagesOf)).toEqual([
    [first],
    [first, { role: 'assistant', content: 'Hello.' }, { role: 'user', content: 'second question' }],
  ]);

  const logs = await logsOf(key.id, 'chat', 2);
  for (const log of logs) {
    expect(log).toMatchObject({
      http_status: 200,
      outcome: 'success',
      surface: 'inference',
      stream: true,
      key_id: uuid(key.id),
      // The prefix is only noted of a key that was not let in.
      key_prefix: null,
      user_id: uuid(people().member.user_id),
      team_id: uuid(people().member.team_id),
      requested_model: model.name,
    });
    expect(money(log['cost_display'])).toBe(CHAT_COSTS);
  }
  const events = await rows('spend_events', { key_id: uuid(key.id) });
  expect(events.map(({ cost }) => money(cost))).toEqual([CHAT_COSTS, CHAT_COSTS]);
  const spent = await booked(key.id, 2);
  expect([money(sum(spent, 'cost')), sum(spent, 'input_tokens'), sum(spent, 'output_tokens')]).toEqual([0.007, 2000, 200]);

  // It is on this page only.
  const again = await openChat(page);
  await expect(again.pane.getByText(text('pages.chat.empty'), { exact: true })).toBeVisible();
});

proves(MULTI_TURN, 'another_team_starts_another_conversation', async (page) => {
  const { member, second_team } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'talks-to-two', await standIn(streamed('noted')));
  const leaves = await joined(admin, second_team, member.user_id);
  await settled();
  await signIn(page, member);
  const { pane, key: first } = await openChatIn(page, second_team);
  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'for the second team');
  await hears(pane, 'You for the second team', 'Model noted');

  const second = await keyOfPage(page, () => workFor(page, member.team_id));
  await expect(pane.getByText(text('pages.chat.empty'), { exact: true })).toBeVisible();
  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'for the first team');
  await hears(pane, 'You for the first team', 'Model noted');
  expect((await model.provider.asked()).map(messagesOf)).toEqual([
    [{ role: 'user', content: 'for the second team' }],
    [{ role: 'user', content: 'for the first team' }],
  ]);
  expect((await logsOf(first.id, 'chat', 1))[0]?.['team_id']).toBe(uuid(second_team));
  expect((await logsOf(second.id, 'chat', 1))[0]?.['team_id']).toBe(uuid(member.team_id));
  await leaves();
});

proves(MULTI_TURN, 'an_answer_that_fails_is_told_and_the_next_one_comes', async (page) => {
  const admin = await as('admin');
  const model = await makeModel(admin, 'talks-again', await standIn(FAILS));
  await forgives(admin, model.group);
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'are you there?');
  await expect(pane.getByRole('alert')).toBeVisible();
  const [failed] = await logsOf(key.id, 'chat', 1);
  expect(failed?.['outcome']).toBe('upstream_error');
  expect(failed).toMatchObject({ upstream_status: 500 });
  await expect(pane.getByRole('alert')).toContainText(String(failed?.['error_code']));
  await paysForFailures(key.id, TRIES);

  await model.provider.answers(streamed('now I am'));
  await say(pane, 'and now?');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model now I am');
  await expect(pane.getByRole('alert')).toHaveCount(0);
  const logs = await logsOf(key.id, 'chat', 2);
  expect(logs[1]).toMatchObject({ outcome: 'success', http_status: 200 });
  const messages = messagesOf((await model.provider.asked()).at(-1));
  expect(messages.at(-1)).toEqual({ role: 'user', content: 'and now?' });
  // What was never said is no part of the conversation.
  await lacking('D23', /"content": ""/, async () => {
    expect(messages.filter(({ role }) => role === 'assistant')).toEqual([]);
  });
});

proves(MULTI_TURN, 'an_answer_that_breaks_off_is_not_shown_as_a_whole_one', async (page) => {
  const admin = await as('admin');
  const cut: Answer = { events: [piece({ role: 'assistant', content: '' }), piece({ content: 'half an ans' })] };
  const model = await makeModel(admin, 'talks-in-halves', await standIn(cut));
  await forgives(admin, model.group);
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'tell me all of it');
  await hears(pane, 'You tell me all of it', 'Model half an ans');
  const [log] = await logsOf(key.id, 'chat', 1);
  expect(log?.['outcome']).toBe('upstream_error');
  await lacking('D110', /element\(s\) not found/, () => expect(pane.getByRole('alert')).toBeVisible({ timeout: 3_000 }));
  await model.provider.answers(streamed('all of it'));
  await say(pane, 'again');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model all of it');
});

const MCP_ATTACH = 'chat/mcp_attach';

const serverButton = (place: Locator): Locator =>
  place.getByRole('button', { name: new RegExp(`^${text('pages.chat.mcp_attach')}( \\(\\d+\\))?$`) });

/** The box that offers the model the tools of the server `name`. */
const serverBox = (place: Locator, name: string): Locator =>
  place.getByRole('group', { name: text('pages.chat.mcp_servers'), exact: true }).getByLabel(name, { exact: true });

/** The names of the servers that can be attached. */
const serversIn = (place: Locator): Promise<string[]> =>
  place
    .getByRole('group', { name: text('pages.chat.mcp_servers'), exact: true })
    .locator('label')
    .evaluateAll((labels) => labels.map((label) => (label.textContent ?? '').trim()));

const toolsOf = (one: Asked | undefined): string[] =>
  ((documentOf(one)['tools'] ?? []) as { function: { name: string } }[]).map((tool) => tool.function.name).sort();

proves(MCP_ATTACH, 'the_tools_of_a_server_are_offered_and_called_while_it_is_attached', async (page) => {
  const { member } = people();
  const admin = await as('admin');
  const [used, idle] = [await makeServer(admin, 'chat_used'), await makeServer(admin, 'chat_idle')];
  const model = await makeModel(
    admin,
    'uses-tools',
    await standIn(streamed('without tools'), asksFor('chat_used-echo', 'from the page'), chatAnswer('with a tool'), streamed('without again')),
  );
  await settled();
  await signIn(page, member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  const routes: Request[] = [];
  page.on('request', (request) => {
    if (new URL(request.url()).pathname.startsWith('/mcp-rest/')) routes.push(request);
  });

  await say(pane, 'one');
  await hears(pane, 'You one', 'Model without tools');
  expect(documentOf((await model.provider.asked())[0])).not.toHaveProperty('tools');
  expect(routes).toEqual([]);

  await expect(serverButton(pane)).toHaveText(text('pages.chat.mcp_attach'));
  await serverButton(pane).click();
  const { items } = await done(page.request, 'GET', `/admin/v1/me/mcp-servers?team_id=${member.team_id}`);
  await expect.poll(() => serversIn(pane)).toEqual((items as { name: string }[]).map(({ name }) => name));
  expect(await serversIn(pane)).toEqual(expect.arrayContaining(['chat_used', 'chat_idle']));
  await serverBox(pane, 'chat_used').check();
  await expect(serverButton(pane)).toHaveText(text('pages.chat.mcp_chosen').replace('{{n}}', '1'));
  await say(pane, 'two');
  await hears(pane, 'You one', 'Model without tools', 'You two', 'Tool chat_used-echo: from the page', 'Model with a tool');
  expect(routes.map((request) => `${request.method()} ${new URL(request.url()).pathname}`)).toEqual([
    'GET /mcp-rest/tools/list',
    'POST /mcp-rest/tools/call',
  ]);
  for (const request of routes) expect(request.headers()['x-mcp-servers']).toBe('chat_used');
  expect(routes[1]?.postDataJSON()).toEqual({ name: 'chat_used-echo', arguments: { text: 'from the page' } });
  const asked = await model.provider.asked();
  expect(asked).toHaveLength(3);
  expect(toolsOf(asked[1])).toEqual(['chat_used-echo', 'chat_used-whoami']);
  expect(messagesOf(asked[2]).at(-1)).toMatchObject({ role: 'tool', tool_call_id: 'call_1', content: 'from the page' });
  expect((await used.asked()).length).toBeGreaterThan(0);
  const uses = async () => (await rows('request_logs', { key_id: uuid(key.id) })).filter((log) => log['tool_name'] !== null);
  await expect.poll(async () => (await uses()).length, { timeout: 30_000 }).toBe(1);
  const [log] = await uses();
  expect(log).toMatchObject({ http_status: 200, outcome: 'success', mcp_server_id: uuid(used.id) });
  expect(String(log?.['tool_name'])).toContain('echo');

  await serverBox(pane, 'chat_used').uncheck();
  await expect(serverButton(pane)).toHaveText(text('pages.chat.mcp_attach'));
  await say(pane, 'three');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model without again');
  const last = (await model.provider.asked()).at(-1);
  expect(documentOf(last)).not.toHaveProperty('tools');
  expect(documentOf(last)['stream']).toBe(true);
  expect(routes).toHaveLength(2);
  for (const { id: server } of [used, idle]) await done(admin, 'DELETE', `${MCP_SERVERS}/${server}`);
});

proves(MCP_ATTACH, 'a_tool_that_fails_is_a_line_and_the_conversation_goes_on', async (page) => {
  const admin = await as('admin');
  const server = await makeServer(admin, 'chat_failing');
  const model = await makeModel(
    admin,
    'uses-a-missing-tool',
    await standIn(asksFor('chat_failing-missing', 'x'), chatAnswer('without it then'), chatAnswer('still talking')),
  );
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  await serverButton(pane).click();
  await serverBox(pane, 'chat_failing').check();
  await say(pane, 'use it');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model without it then');
  const refusal = await call(key.secret, '/mcp-rest/tools/call', { name: 'chat_failing-missing', arguments: { text: 'x' } });
  expect([refusal.status, refusal.body.error.code]).toEqual([404, 'unknown_tool']);
  expect((await turnsOf(pane))[1]).toContain('Tool chat_failing-missing: unknown_tool');
  expect(messagesOf((await model.provider.asked())[1]).at(-1)).toMatchObject({ role: 'tool', tool_call_id: 'call_1' });
  await say(pane, 'and now?');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model still talking');
  await expect(pane.getByRole('alert')).toHaveCount(0);
  await done(admin, 'DELETE', `${MCP_SERVERS}/${server.id}`);
});

proves(MCP_ATTACH, 'who_has_no_server_to_attach_is_told_so', async (page) => {
  const admin = await as('admin');
  for (const { id } of await everyItem(admin, MCP_SERVERS)) await done(admin, 'DELETE', `${MCP_SERVERS}/${id}`);
  await settled();
  await signIn(page, people().member);
  const { pane } = await openChat(page);
  await serverButton(pane).click();
  await expect(pane.getByText(text('pages.chat.mcp_none'), { exact: true })).toBeVisible();
  // Who is in no organization is in no team either, so the page of the chat is not theirs to open.
  await refused(await as('bare'), 'GET', '/admin/v1/me/mcp-servers', 403, 'forbidden');
});

const ATTACHMENTS = 'chat/attachments';

const IMAGE = Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), randomBytes(256)]);

const attach = (pane: Locator, file: string | { name: string; mimeType: string; buffer: Buffer }): Promise<void> =>
  pane.locator('input[type="file"]').setInputFiles(file);

proves(ATTACHMENTS, 'an_image_goes_with_the_one_message_it_was_chosen_for', async (page) => {
  const model = await makeModel(await as('admin'), 'sees', await standIn(streamed('a dot')));
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  const remove = pane.getByRole('button', { name: `${text('actions.remove')} dot.png`, exact: true });
  await attach(pane, { name: 'dot.png', mimeType: 'image/png', buffer: IMAGE });
  await expect(remove).toBeVisible();
  await say(pane, 'what is this?');
  await hears(pane, 'You what is this?', 'Model a dot');
  await expect(remove).toHaveCount(0);
  const sent = messagesOf((await model.provider.asked())[0]).at(-1);
  const parts = sent?.['content'] as { type: string; text?: string; image_url?: { url: string } }[];
  expect(parts.map(({ type }) => type)).toEqual(['text', 'image_url']);
  expect(parts[0]?.text).toBe('what is this?');
  const [head, data = ''] = (parts[1]?.image_url?.url ?? '').split(',');
  expect(head).toBe('data:image/png;base64');
  expect(Buffer.from(data, 'base64').equals(IMAGE)).toBe(true);

  await say(pane, 'and what else?');
  await expect.poll(() => turnsOf(pane)).toHaveLength(4);
  await attach(pane, { name: 'dot.png', mimeType: 'image/png', buffer: IMAGE });
  await remove.click();
  await expect(remove).toHaveCount(0);
  await say(pane, 'nothing now');
  await expect.poll(() => turnsOf(pane)).toHaveLength(6);
  await expect.poll(async () => (await model.provider.asked()).length).toBe(3);
  for (const later of (await model.provider.asked()).slice(1)) expect(later.text).not.toContain('image_url');
  expect((await logsOf(key.id, 'chat', 3)).map((log) => log['http_status'])).toEqual([200, 200, 200]);
});

proves(ATTACHMENTS, 'a_model_that_takes_no_image_says_why', async (page) => {
  const refuses: Answer = {
    status: 400,
    json: { error: { message: 'image input is not supported', type: 'invalid_request_error', param: 'messages', code: null } },
  };
  const admin = await as('admin');
  const model = await makeModel(admin, 'sees-nothing', await standIn(refuses));
  await forgives(admin, model.group);
  await settled();
  await signIn(page, people().member);
  const { pane, key } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  await attach(pane, { name: 'dot.png', mimeType: 'image/png', buffer: IMAGE });
  await say(pane, 'what is this?');
  await expect(pane.getByRole('alert')).toBeVisible();
  const [log] = await logsOf(key.id, 'chat', 1);
  expect(log?.['outcome']).not.toBe('success');
  expect(log?.['http_status']).toBe(400);
  // The reason is the one any client of the gateway gets.
  const direct = await chat(key.secret, model.name);
  expect(direct.status).toBe(400);
  await expect(pane.getByRole('alert')).toContainText(direct.body.error.message);
  await model.provider.answers(streamed('words I read'));
  await say(pane, 'only words');
  await expect.poll(async () => (await turnsOf(pane)).at(-1)).toBe('Model words I read');
});

proves(ATTACHMENTS, 'a_file_that_is_gone_does_not_hold_up_the_conversation', async (page) => {
  const model = await makeModel(await as('admin'), 'sees-no-file', await standIn(streamed('go on')));
  await settled();
  await signIn(page, people().member);
  const { pane } = await openChat(page);
  await fieldOf(pane, 'model').selectOption(model.name);
  const file = test.info().outputPath('gone.png');
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, IMAGE);
  await attach(pane, file);
  rmSync(file);
  await say(pane, 'what is this?');
  const form = formOf(pane, 'send');
  // The file fails a moment after the message is sent: what is typed before that says nothing yet.
  await lacking('D23', /disabled/, () =>
    expect(async () => {
      await fieldOf(form, 'message').fill('never mind the file');
      await expect(form.getByRole('button', { name: text('actions.send'), exact: true })).toBeEnabled({ timeout: 500 });
    }).toPass({ timeout: 3_000 }),
  );
  expect(await model.provider.asked()).toEqual([]);
});

const KEY_IN_MEMORY = 'chat/playground_key_in_memory_only';

proves(KEY_IN_MEMORY, 'the_key_lives_an_hour_and_in_the_page_alone', async (page) => {
  const { member } = people();
  const model = await makeModel(await as('admin'), 'called-with-the-page-key', await standIn(streamed('yes')));
  await settled();
  await signIn(page, member);
  // Members land on the chat: what was asked with the key of then is not looked at.
  await page.goto('about:blank');
  const calls: Request[] = [];
  page.on('request', (request) => {
    if (/^\/(v1|mcp-rest)\//.test(new URL(request.url()).pathname)) calls.push(request);
  });
  const { pane, key } = await openChat(page);
  const held = await keyRow(key.id);
  expect(held).toMatchObject({
    origin: 'playground',
    state: 'active',
    owner_user_id: uuid(member.user_id),
    owner_service_account_id: null,
    team_id: uuid(member.team_id),
    key_prefix: key.secret.slice(3, 11),
  });
  expect((held['scopes'] as string[]).sort()).toEqual(['inference', 'mcp']);
  expect(Math.abs(Date.parse(String(held['expires_at'])) - Date.now() - 3_600_000)).toBeLessThan(60_000);
  await expect(page.getByText(text('pages.chat.key_note'), { exact: true })).toBeVisible();

  await fieldOf(pane, 'model').selectOption(model.name);
  await say(pane, 'hello');
  await hears(pane, 'You hello', 'Model yes');
  const kept = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie, location.href]));
  expect(kept.includes(key.secret)).toBe(false);
  expect(JSON.stringify(await page.context().cookies()).includes(key.secret)).toBe(false);
  expect(calls.length).toBeGreaterThanOrEqual(2);
  for (const request of calls) {
    const headers = await request.allHeaders();
    expect(headers['authorization'] === `Bearer ${key.secret}`, request.url()).toBe(true);
    expect(Object.keys(headers), request.url()).not.toContain('cookie');
    expect(request.url().includes(key.secret)).toBe(false);
  }

  const ask = (secret: string) => chat(secret, model.name, { stream: true });
  expect((await ask(key.secret)).status).toBe(200);
  const next = await openChat(page);
  expect(next.key.id).not.toBe(key.id);
  expect((await keyRow(key.id))['state']).toBe('revoked');
  expect((await keyRow(next.key.id))['state']).toBe('active');
  await settled();
  await expect.poll(async () => (await ask(key.secret)).status).toBe(401);
  expect((await ask(key.secret)).body.error.code).toBe('unauthenticated');
  expect((await ask(next.key.secret)).status).toBe(200);
});

proves(KEY_IN_MEMORY, 'a_key_is_only_for_a_team_of_whoever_is_signed_in', async (page) => {
  const { member, org_admin, second_team, other_org } = people();
  const admin = await as('admin');
  await signIn(page, member);
  const { secret } = await makeKey(await as('org_admin'), 'asks-for-a-key', { scopes: ['inference', 'admin:read', 'admin:write'] });
  await settled();
  await unchanged('api_keys', { origin: 'playground' }, async () => {
    const headers = { 'idempotency-key': randomUUID() };
    const byKey = await call(secret, MINTS, { team_id: org_admin.team_id }, headers);
    expect([byKey.status, byKey.body.error.code]).toEqual([403, 'forbidden']);
    for (const team_id of [second_team, other_org.team_id, ulid(randomUUID())]) {
      await refused(page.request, 'POST', MINTS, 403, 'forbidden', { body: { team_id } });
    }
  });

  // A team one was taken out of while the page was open.
  const leaves = await joined(admin, second_team, member.user_id);
  await openChatIn(page, member.team_id);
  await leaves();
  await unchanged('api_keys', { origin: 'playground', team_id: uuid(second_team) }, async () => {
    await workFor(page, second_team);
    await expect(page.getByRole('alert').filter({ hasText: text('team.refused') })).toBeVisible();
  });
  await keyOfPage(page, () => workFor(page, member.team_id));
  await expect(chatPane(page)).toBeVisible();
});

const OWN_LIST = 'chat-api-keys/list';

/** The keys of whoever is signed in, listed anew. */
async function ownKeys(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/chat/api-keys'));
  return openSection(page, 'chat-api-keys', 'list');
}

/** The pages that ask for a permission say to each of `names` that they are not for them. */
async function closedTo(page: Page, path: string, ...names: Who[]): Promise<void> {
  for (const name of names) {
    await changeTo(page, name);
    await page.goto(consoleUrl(path));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), name).toBeVisible();
  }
}

/** What stands in the row `id` of `table`, by the heads of its columns. */
const cellsOf = async (table: Locator, id: string): Promise<Record<string, string>> =>
  Object.fromEntries((await tableFigures(table, [])).filter(({ row: at }) => at[0] === id).map(({ column, value }) => [column, value]));

/** The figure in a cell, whatever currency it is written in. */
const figureOf = (cell: string | undefined): number => Number((cell ?? '').replace(/[^\d.-]/g, '') || NaN);

proves(OWN_LIST, 'each_state_lists_the_keys_of_the_reader_and_nobody_elses', async (page) => {
  test.setTimeout(240_000);
  const { member } = people();
  const by = await as('org_admin');
  await signIn(page, member);
  const own = page.request;
  const made: { id: string; secret: string }[] = [];
  for (let n = 0; n < 52; n += 1) {
    made.push(await makeKey(own, `mine-${n}`, n < 2 ? { expires_at: new Date(Date.now() + 5_000).toISOString() } : {}));
  }
  for (const { id } of made.slice(2, 4)) await done(by, 'POST', `${KEYS}/${id}/block`);
  for (const { id } of made.slice(4, 6)) await done(own, 'POST', `${KEYS}/${id}/revoke`);
  for (const { id } of made.slice(6, 8)) await done(own, 'POST', `${KEYS}/${id}/rotate`);
  const others = await makeKey(by, 'not-mine');
  const ends = made[1];
  if (ends === undefined) throw new Error('no key was made');
  await expect.poll(async () => isPast((await keyRow(ends.id))['expires_at'])).toBe(true);

  let section = await ownKeys(page);
  // Those of the team they are in: what is left of a team they were taken out of is not theirs to read.
  const held = { owner_user_id: uuid(member.user_id), team_id: uuid(member.team_id) };
  const due = async (fits: (key: Row) => boolean) => idsOf((await rows('api_keys', held)).filter((key) => isListedKey(key) && fits(key)));
  const shown = await everyRow(section, KEYS, () => page.reload());
  expect(new Set(shown).size, 'a key is listed twice').toBe(shown.length);
  expect(shown.toSorted()).toEqual(await due(() => true));
  expect(shown.length).toBeGreaterThan(50);
  expect(shown).not.toContain(others.id);
  // The page has no filter: each row says the state of its key, an end that has passed before the gateway writes it down.
  const told = ['expired', 'blocked', 'revoked', 'rotating', 'active']
    .flatMap((state, n) => made.slice(2 * n, 2 * n + 2).map(({ id }) => ({ id, state })))
    .toSorted((a, b) => shown.indexOf(a.id) - shown.indexOf(b.id));
  expect(told).toHaveLength(10);
  section = await ownKeys(page);
  for (const { id, state } of told) {
    await turnToRow(section, id);
    expect((await cellsOf(section.getByRole('table'), id))[text('columns.status')], state).toBe(text(`states.${state}`));
  }
  for (const [state, fits] of Object.entries(KEY_STATES)) {
    const ids = (await everyItem(own, `${KEYS}?owner=me&state=${state}`)).map(({ id }) => String(id));
    expect(ids.toSorted(), state).toEqual(await due(fits));
    expect(ids.length, state).toBeGreaterThanOrEqual(2);
  }
  await refused(own, 'GET', `${KEYS}?owner=me&state=unheard-of`, 400, 'invalid_request');
  await refused(own, 'GET', `${KEYS}/${others.id}`, 404, 'not_found');
  await refused(own, 'GET', `${KEYS}/${ulid(randomUUID())}`, 404, 'not_found');
});

proves(OWN_LIST, 'a_row_tells_what_the_key_spent_and_its_details_are_those_of_the_key', async (page) => {
  test.setTimeout(120_000);
  const { member } = people();
  // The list has whole cents: a million tokens read and 100000 written are 2.5 + 1 USD.
  const spent = 3.5;
  const model = await makeModel(await as('admin'), 'own-key-used', await standIn(chatAnswer('hello', 1_000_000, 100_000)));
  await signIn(page, member);
  const [used, idle] = [await makeKey(page.request, 'used-once', { allowed_models: [model.name] }), await makeKey(page.request, 'never-used')];
  await chatIs(used.secret, model.name, 200);
  await booked(used.id, 1);
  const [log] = await logsOf(used.id, 'chat', 1);

  const usage = (await done(page.request, 'GET', `${KEYS}/usage?ids=${used.id},${idle.id}`)).items as Row[];
  const [ofUsed, ofIdle] = [used, idle].map(({ id }) => usage.find((one) => one['key_id'] === id));
  expect(money(ofUsed?.['spend_month'])).toBe(spent);
  expect(Date.parse(String(ofUsed?.['last_used_at']))).toBe(Date.parse(String(log?.['started_at'])));
  expect([money(ofIdle?.['spend_month']), ofIdle?.['last_used_at'] ?? null]).toEqual([0, null]);

  const section = await ownKeys(page);
  await turnToRow(section, used.id);
  const spends = async (id: string) => figureOf((await cellsOf(section.getByRole('table'), id))[text('columns.spend_this_month')]);
  await expect.poll(() => spends(used.id)).toBe(spent);
  const cells = await cellsOf(section.getByRole('table'), used.id);
  expect(cells[text('columns.name')]).toContain('used-once');
  expect(cells[text('columns.key')]).toContain(used.secret.slice(3, 11));
  expect(cells[text('columns.status')]).toContain(text('options.state.active'));
  await expect(lineOf(section, used.id).locator(`time[datetime="${String(ofUsed?.['last_used_at'])}"]`)).toHaveCount(1);
  expect(Object.keys(cells)).toContain(text('columns.last_used'));

  const answered = page.waitForResponse((reply) => new URL(reply.url()).pathname === `${KEYS}/${used.id}`);
  const detail = await openRow(section, used.id);
  const read = (await (await answered).json()) as Row;
  const held = await keyRow(used.id);
  for (const name of ['name', 'scopes', 'allowed_models', 'allowed_tags', 'default_tags', 'state', 'origin', 'version']) {
    expect(read[name], name).toEqual(held[name]);
  }
  expect([read['prefix'], uuid(String(read['team_id'])), uuid(String(read['owner_user_id']))]).toEqual([
    held['key_prefix'],
    held['team_id'],
    held['owner_user_id'],
  ]);
  await expect(detail).toContainText('used-once');
  await expect(detail).toContainText(model.name);
  expect((await detail.innerText()).includes(used.secret)).toBe(false);
});

proves(OWN_LIST, 'who_has_no_key_to_read_has_no_page_and_an_empty_list', async (page) => {
  test.setTimeout(120_000);
  await each(['billing_admin', 'bare'], async (context) => {
    expect((await done(context, 'GET', `${KEYS}?owner=me`)).items).toEqual([]);
  });
  // Whoever reads the keys of everyone still sees their own here.
  for (const name of ['admin', 'platform_viewer', 'org_admin', 'team_admin', 'viewer'] as const) {
    await test.step(name, async () => {
      const context = await as(name);
      const me = (await done(context, 'GET', '/admin/v1/me')).user_id;
      const due = idsOf((await rows('api_keys', { owner_user_id: uuid(me) })).filter(isListedKey));
      expect((await everyItem(context, `${KEYS}?owner=me`)).map(({ id }) => id as string).sort()).toEqual(due);
    });
  }
  await closedTo(page, '/chat/api-keys', 'billing_admin', 'bare');
});

const OWN_CREATE = 'chat-api-keys/create';

/** The page a key of one's own is made on. */
async function ownKeyForm(page: Page): Promise<Locator> {
  await ownKeys(page);
  await page.getByRole('link', { name: text('actions.create_key'), exact: true }).click();
  return page.getByRole('form', { name: text('create_key.title'), exact: true });
}

/** What of a new key is as nobody asked for it. */
const BY_DEFAULT: Row = {
  state: 'active',
  owner_service_account_id: null,
  project_id: null,
  agent_id: null,
  allowed_models: [],
  allowed_tags: [],
  default_tags: [],
  limit_policy: null,
  allowed_cidrs: null,
  allowed_routes: null,
  policies: [],
  allowed_prompts: [],
  allowed_search_tools: [],
  rotation_interval_s: null,
};

proves(OWN_CREATE, 'a_key_of_ones_own_is_what_was_filled_in_and_calls_what_it_may', async (page) => {
  test.setTimeout(120_000);
  const { member, org_admin } = people();
  const admin = await as('admin');
  const [named, other] = [await makeModel(admin, 'own-named'), await makeModel(admin, 'own-other')];
  for (const name of ['own-one', 'own-two']) await done(admin, 'POST', '/admin/v1/tags', { body: { org_id: org_admin.org_id, name } });
  await changeTeam(admin, member.team_id, { allowed_tags: ['own-one', 'own-two'] });
  const lastDay = dayIn(90);
  await signIn(page, member);
  const form = await ownKeyForm(page);
  await form.getByLabel(text('fields.name'), { exact: true }).fill('of-my-own');
  await form.getByLabel(text('fields.team_id'), { exact: true }).selectOption(member.team_id);
  await form.getByLabel(text('create_key.models'), { exact: true }).selectOption('choose');
  // A member may not read the list of the groups: the names are typed.
  await form.getByLabel(text('create_key.models.names'), { exact: true }).fill(named.name);
  await form.getByLabel(text('create_key.expires'), { exact: true }).selectOption('date');
  await form.getByLabel(text('create_key.last_day'), { exact: true }).fill(lastDay);
  await form.locator('summary').filter({ hasText: text('create_key.limits.none') }).click();
  await form.getByLabel(text('create_key.limits.hard_limit'), { exact: true }).fill('5');
  await form.getByLabel(text('create_key.limits.period'), { exact: true }).selectOption('month');
  await form.getByLabel(text('create_key.limits.rpm'), { exact: true }).fill('1000');
  await form.locator('summary').filter({ hasText: text('create_key.tags.none') }).click();
  await form.getByLabel(text('fields.allowed_tags'), { exact: true }).fill('own-one\nown-two');
  await form.getByLabel(text('fields.default_tags'), { exact: true }).fill('own-one');
  const { status, body } = await wrote(page, KEYS, () => press(form, 'create'));
  expect(status).toBe(201);
  const tries = page.getByRole('main').locator('pre');
  await expect(tries).toBeVisible();
  const command = await tries.innerText();
  const secret = await secretShown(page);
  await expect.poll(() => new URL(page.url()).searchParams.get('open')).toBe(body.key_id);
  const held = await keyRow(body.key_id);
  expect(held).toMatchObject({
    ...BY_DEFAULT,
    name: 'of-my-own',
    team_id: uuid(member.team_id),
    owner_user_id: uuid(member.user_id),
    origin: 'manual',
    scopes: ['inference'],
    allowed_models: [named.name],
    allowed_tags: ['own-one', 'own-two'],
    default_tags: ['own-one'],
    limit_policy: expect.anything(),
    key_prefix: secret.slice(3, 11),
  });
  // It works until the end of its last day, in UTC.
  expect(Math.abs(Date.parse(String(held['expires_at'])) - Date.parse(lastDay) - 86_400_000)).toBeLessThanOrEqual(1_000);
  const limits = held['limit_policy'] as { budget: Row; rate: Row };
  expect([Number(limits.budget['hard_limit']), limits.budget['period'], limits.rate['rpm']]).toEqual([5, 'month', 1000]);

  // The request the page gives to try it with, once the key is in the place that is kept for it.
  const [, url = '', holder = ''] = /^curl (\S+) \\\n {2}-H "Authorization: Bearer ([^"]+)"$/.exec(command) ?? [];
  expect([url, secret.includes(holder)], command).toEqual([new URL('/v1/models', seed().base_url).href, false]);
  const tried = await fetch(url, { headers: { authorization: `Bearer ${secret}` } });
  expect(tried.status).toBe(200);
  expect(((await tried.json()) as { data: { id: string }[] }).data.map(({ id }) => id)).toEqual([named.name]);

  // The secret was shown this once.
  await page.reload();
  await expect(page.getByRole('main')).toBeVisible();
  const detail = await openedRow(await ownKeys(page), body.key_id);
  await expect(detail).toContainText('of-my-own');
  expect((await page.getByRole('main').innerText()).includes(secret)).toBe(false);
  expect(JSON.stringify(await done(page.request, 'GET', `${KEYS}/${body.key_id}`)).includes(secret)).toBe(false);

  await chatIs(secret, named.name, 200);
  await chatIs(secret, other.name, 404, 'model_not_found');
  expect(await other.provider.asked()).toEqual([]);
  await done(page.request, 'POST', `${KEYS}/${body.key_id}/revoke`);
  await chatIs(secret, named.name, 401, 'unauthenticated');
  await changeTeam(admin, member.team_id, { allowed_tags: [] });
});

proves(OWN_CREATE, 'a_key_that_may_not_be_is_not_made', async (page) => {
  test.setTimeout(180_000);
  const { member, org_admin, second_team } = people();
  const own = await as('member');
  const mine = { team_id: member.team_id, name: 'never-mine', scopes: ['inference'] };
  const once = randomUUID();
  await done(own, 'POST', KEYS, { body: { ...mine, name: 'mine-once' }, once });
  // The page still takes them for a member of the team they were taken out of meanwhile.
  const leaves = await joined(await as('admin'), second_team, member.user_id);
  await signIn(page, member);
  const form = await ownKeyForm(page);
  await leaves();
  await unchanged('api_keys', { org_id: uuid(org_admin.org_id) }, async () => {
    const sent = await sentTo(page, KEYS, async () => {
      await form.getByLabel(text('fields.team_id'), { exact: true }).selectOption(member.team_id);
      await press(form, 'create');
      await expect(form.getByText(text('create_key.wrong.name'), { exact: true })).toBeVisible();
    });
    expect(sent.filter((request) => request.startsWith('POST'))).toEqual([]);
    await form.getByLabel(text('fields.name'), { exact: true }).fill('in-another-team');
    await form.getByLabel(text('fields.team_id'), { exact: true }).selectOption(second_team);
    expect((await wrote(page, KEYS, () => press(form, 'create'))).status).toBe(403);
    await expect(form.getByText(text('create_key.refused'))).toBeVisible();

    await refused(own, 'POST', KEYS, 422, 'validation_failed', { body: { ...mine, name: '' } });
    await refused(own, 'POST', KEYS, 409, 'secret_already_issued', { body: { ...mine, name: 'mine-once' }, once });
    await refused(own, 'POST', KEYS, 403, 'forbidden', { body: { ...mine, owner: { user_id: org_admin.user_id } } });
    await refused(own, 'POST', KEYS, 403, 'forbidden', { body: { ...mine, team_id: second_team } });
    await each(['viewer', 'platform_viewer', 'billing_admin', 'bare'], (context) =>
      refused(context, 'POST', KEYS, 403, 'forbidden', { body: mine }),
    );
  });
  for (const name of ['viewer', 'platform_viewer'] as const) {
    await changeTo(page, name);
    const section = await ownKeys(page);
    await expect(section.getByRole('row').first()).toBeVisible();
    await expect(page.getByRole('link', { name: text('actions.create_key'), exact: true }), name).toHaveCount(0);
  }
});

const OWN_REVOKE = 'chat-api-keys/revoke';

proves(OWN_REVOKE, 'a_revoked_key_stops_calling_and_no_other_does', async (page) => {
  test.setTimeout(120_000);
  const model = await makeModel(await as('admin'), 'own-revoked');
  await signIn(page, people().member);
  const [gone, kept] = [await makeKey(page.request, 'to-be-revoked'), await makeKey(page.request, 'to-be-kept')];
  for (const { secret } of [gone, kept]) await chatIs(secret, model.name, 200);
  const before = await keyRow(gone.id);
  const other = await keyRow(kept.id);

  let section = await ownKeys(page);
  const asked = await sentTo(page, `${KEYS}/${gone.id}/revoke`, async () => {
    await act(section, 'revoke', gone.id, false);
    await page.getByRole('button', { name: text('dialog.cancel'), exact: true }).click();
  });
  expect(asked).toEqual([]);
  expect(await keyRow(gone.id)).toEqual(before);
  await chatIs(gone.secret, model.name, 200);

  const { status } = await wrote(page, `${KEYS}/${gone.id}/revoke`, () => act(section, 'revoke', gone.id));
  expect(status).toBe(204);
  expect(steady(await keyRow(gone.id))).toEqual({ ...steady(before), state: 'revoked' });
  expect(await keyRow(kept.id)).toEqual(other);
  await chatIs(gone.secret, model.name, 401, 'unauthenticated');
  await chatIs(kept.secret, model.name, 200);

  section = await ownKeys(page);
  await turnToRow(section, gone.id);
  expect((await cellsOf(section.getByRole('table'), gone.id))[text('columns.status')]).toContain(text('options.state.revoked'));
  await expect(rowButton(section, text('kit.actions'), gone.id)).toHaveCount(0);
  await refused(await as('org_admin'), 'POST', `${KEYS}/${gone.id}/block`, 409, 'invalid_transition');

  // There is no way back but another key.
  const next = await makeKey(page.request, 'in-its-place');
  await chatIs(next.secret, model.name, 200);
});

proves(OWN_REVOKE, 'nobody_revokes_the_key_of_somebody_above_or_beside_them', async () => {
  const theirs = await makeKey(await as('org_admin'), 'not-yours-to-revoke');
  await unchanged('api_keys', { id: uuid(theirs.id) }, async () => {
    await each(['member', 'platform_viewer', 'billing_admin', 'viewer', 'bare'], (context) =>
      refused(context, 'POST', `${KEYS}/${theirs.id}/revoke`, 403, 'forbidden'),
    );
    const nowhere = `${KEYS}/${ulid(randomUUID())}/revoke`;
    await refused(await as('admin'), 'POST', nowhere, 404, 'not_found');
    await refused(await as('member'), 'POST', nowhere, 403, 'forbidden');
  });
});

const MY_USAGE = 'chat-usage/my_usage';
const SPEND = '/admin/v1/spend';

const AMOUNTS = ['cost', 'metered_only_cost', 'requests', 'input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens'];

/** The figures of rows of spend by `key`, added up. */
function spentBy(some: readonly Row[], key: string): Record<string, number[]> {
  const all: Record<string, number[]> = {};
  for (const one of some) {
    const at = String(one[key]);
    all[at] = AMOUNTS.map((name, n) => money((all[at]?.[n] ?? 0) + Number(one[name])));
  }
  return all;
}

proves(MY_USAGE, 'the_spend_is_that_of_the_reader_by_model_and_provider_by_day_and_month', async (page) => {
  test.setTimeout(180_000);
  const { member } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'my-usage');
  await signIn(page, member);
  const mine = await makeKey(page.request, 'my-usage');
  const theirs = await makeKey(await as('org_admin'), 'their-usage');
  const own = (await rows('memberships', { user_id: uuid(member.user_id) })).map(({ id }) => ulid(String(id)));
  expect(own).toHaveLength(1);
  const held = (period_type: string) => rows('spend_rollups', { scope_type: 'membership', scope_id: own[0], period_type });

  const of = { scope_type: 'user', scope_id: 'me' };
  const read = async (more: Readonly<Record<string, string | undefined>>, asks: () => Promise<unknown>) => {
    const { body } = await asked(page, SPEND, { ...of, ...more }, asks);
    return body.items as Row[];
  };
  const open = () => page.goto(consoleUrl('/chat/usage'));
  const before = await read({ group_by: undefined, granularity: undefined }, open);
  expect(spentBy(before, 'resource_id')[uuid(model.group)]).toBeUndefined();
  expect(spentBy(before, 'resource_id')).toEqual(spentBy(await held('day'), 'resource_id'));

  await chatIs(mine.secret, model.name, 200);
  await chatIs(theirs.secret, model.name, 200);
  await booked(mine.id, 1);
  await booked(theirs.id, 1);
  const { body, query } = await asked(page, SPEND, { ...of, group_by: undefined, granularity: undefined }, open);
  expect([query['from'], query['to']]).toEqual([dayIn(-29), dayIn(1)]);
  const after = spentBy(body.items as Row[], 'resource_id');
  // One request of the reader: 1000 tokens read, 100 written; the other one is of somebody else.
  expect(after[uuid(model.group)]).toEqual([CHAT_COSTS, 0, 1, 1000, 100, 0, 0]);
  expect(after).toEqual({ ...spentBy(before, 'resource_id'), [uuid(model.group)]: [CHAT_COSTS, 0, 1, 1000, 100, 0, 0] });
  expect(after).toEqual(spentBy(await held('day'), 'resource_id'));

  const section = await openSection(page, 'chat-usage', 'my_usage');
  const table = section.getByRole('table');
  const requests = (some: readonly Row[]) => some.map((one) => String(one['requests']));
  await expect.poll(() => under(table, text('columns.requests'))).toEqual(requests(body.items as Row[]));
  const costs = (await under(table, text('columns.cost'))).map(figureOf);
  expect(costs).toContain(CHAT_COSTS);

  const byProvider = await read({ group_by: 'provider', granularity: undefined }, () => filterBy(section, 'group_by', 'provider'));
  expect(spentBy(byProvider, 'provider')).toEqual(spentBy(await held('day'), 'provider'));
  await expect.poll(() => under(table, text('columns.requests'))).toEqual(requests(byProvider));
  // A month is there when the range has its first day.
  const first = `${dayIn(0).slice(0, 8)}01`;
  await read({ group_by: 'provider', from: first }, () => dates(section, first, dayIn(0)));
  const byMonth = await read({ group_by: 'provider', granularity: 'month', from: first }, () => filterBy(section, 'granularity', 'month'));
  expect(new Set(byMonth.map((one) => one['period_start']))).toEqual(new Set((await held('month')).map((one) => String(one['period_start']).slice(0, 10))));
  expect(spentBy(byMonth, 'provider')).toEqual(spentBy(await held('month'), 'provider'));

  const none = await read({ from: dayIn(-3), to: dayIn(-1) }, () => dates(section, dayIn(-3), dayIn(-2)));
  expect(none).toEqual([]);
  await expect(section.getByText(text('kit.emptyFiltered'), { exact: true })).toBeVisible();
  const longer = await sentTo(page, SPEND, async () => {
    await dates(section, dayIn(-366), dayIn(0));
    await expect(section.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '366'));
  });
  expect(longer).toEqual([]);
  await refused(page.request, 'GET', `${SPEND}?scope_type=user&scope_id=me&from=${dayIn(-366)}&to=${dayIn(1)}`, 422, 'validation_failed');
});

proves(MY_USAGE, 'who_is_in_no_team_or_has_no_role_is_told_so', async (page) => {
  test.setTimeout(120_000);
  const path = `${SPEND}?scope_type=user&scope_id=me&from=${dayIn(-1)}&to=${dayIn(1)}`;
  // The administrator is not among them: what is left of a team they have been in is theirs to read.
  await each(['platform_viewer', 'billing_admin'], (context) => refused(context, 'GET', path, 404, 'not_found'));
  await refused(await as('bare'), 'GET', path, 403, 'forbidden');
  for (const name of ['platform_viewer', 'billing_admin'] as const) {
    await changeTo(page, name);
    await page.goto(consoleUrl('/chat/usage'));
    const section = await openSection(page, 'chat-usage', 'my_usage');
    await expect(section.getByText(text('usage.no_team'), { exact: true }), name).toBeVisible();
  }
  await changeTo(page, 'bare');
  await page.goto(consoleUrl('/chat/usage'));
  const notice = (await openSection(page, 'chat-usage', 'my_usage')).getByRole('alert');
  await expect(notice).toBeVisible();
  await lacking('D62', /You do not have permission for this/, () =>
    expect(notice).not.toContainText(text('shell.refused'), { timeout: 3_000 }),
  );
});

const BUDGET = 'chat-usage/budget_remaining';
const BALANCES = '/admin/v1/budget-balances';

proves(BUDGET, 'what_is_left_goes_down_with_each_call_until_none_is_answered', async (page) => {
  test.setTimeout(180_000);
  const { team_admin } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'my-budget');
  await signIn(page, team_admin);
  const open = async () => {
    const { body } = await asked(page, BALANCES, { scope: 'me' }, async () => {
      await page.goto(consoleUrl('/chat/usage'));
      await openSection(page, 'chat-usage', 'budget_remaining');
    });
    return body.items as Row[];
  };
  const section = page.getByRole('region', { name: text('pages.chat-usage.budget_remaining'), exact: true });
  expect(await open()).toEqual([]);
  await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();

  const key = await makeKey(page.request, 'my-budget');
  const own = await row('memberships', { user_id: uuid(team_admin.user_id) });
  const membership = ulid(String(own['id']));
  /** Gives the member limits of their own, or takes them back. */
  const limits = async (policy: Row | null) => {
    const { version } = await row('memberships', { id: own['id'] });
    await done(admin, 'PUT', `${TEAMS}/${team_admin.team_id}/members/${membership}/limit-policy`, { version, body: { policy } });
  };
  await limits({ budget: { hard_limit: '0.005', soft_limit: '0.004', period: 'month' } });
  await settled();
  const spends = () => chat(key.secret, model.name, { max_tokens: 100 });
  const account = { scope_kind: 'membership', scope_id: membership };
  /** The one row of the page, which is the one of the database; what of it is used. */
  const shows = async (settledDue: number) => {
    await expect
      .poll(async () => (await rows('budget_accounts', account)).map((one) => [money(one['settled']), Number(one['reserved'])]))
      .toEqual([[settledDue, 0]]);
    const held = await row('budget_accounts', account);
    const items = await open();
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ scope_type: 'membership', scope_id: membership, period: 'month' });
    for (const name of ['hard_limit', 'soft_limit', 'settled', 'reserved']) expect(Number(items[0]?.[name]), name).toBe(Number(held[name]));
    const cells = Object.fromEntries((await tableFigures(section.getByRole('table'), [])).map(({ column, value }) => [column, value]));
    expect([text('columns.hard_limit'), text('columns.soft_limit'), 'Settled', 'Reserved'].map((column) => figureOf(cells[column]))).toEqual([
      0.005,
      0.004,
      settledDue,
      0,
    ]);
  };
  // A call costs 0.0035 and may cost 0.001 and a few tokens more before it is made: two of them fit.
  expect((await spends()).status).toBe(200);
  await shows(CHAT_COSTS);
  expect((await spends()).status).toBe(200);
  await shows(0.007);
  const over = await spends();
  expect([over.status, over.body.error.code]).toEqual([402, 'budget_exceeded']);
  await shows(0.007);
  expect(await model.provider.asked()).toHaveLength(2);

  const more = { scope_type: 'membership', scope_id: membership, period: 'month', amount: '0.01', reason: 'more for me' };
  await done(admin, 'POST', '/admin/v1/budget-adjustments', { body: more });
  await settled();
  await expect.poll(async () => (await spends()).status).toBe(200);
  await shows(0.0105);

  // It is nobody else's, and nobody else's is shown.
  const others = (await done(await as('member'), 'GET', `${BALANCES}?scope=me`)).items as Row[];
  expect(others.filter((one) => one['scope_type'] === 'membership')).toEqual([]);
  // The other cases call as the same member.
  await limits(null);
});

proves(BUDGET, 'who_has_no_role_is_told_so', async (page) => {
  await refused(await as('bare'), 'GET', `${BALANCES}?scope=me`, 403, 'forbidden');
  await signIn(page, people().bare);
  await page.goto(consoleUrl('/chat/usage'));
  const notice = (await openSection(page, 'chat-usage', 'budget_remaining')).getByRole('alert');
  await expect(notice).toBeVisible();
  await lacking('D62', /You do not have permission for this/, () =>
    expect(notice).not.toContainText(text('shell.refused'), { timeout: 3_000 }),
  );
});

const OWN_MODELS = 'chat-models/models_with_price_and_context';

/** The models of the team, listed anew. */
async function ownModels(page: Page): Promise<Locator> {
  await keyOfOpened(page, '/chat/models');
  return page.getByRole('region', { name: text(`pages.${OWN_MODELS.replace('/', '.')}`), exact: true });
}

proves(OWN_MODELS, 'the_list_is_what_the_team_may_call_and_changes_with_it', async (page) => {
  test.setTimeout(120_000);
  const { member } = people();
  const admin = await as('admin');
  const [stays, goes] = [await makeModel(admin, 'listed-stays'), await makeModel(admin, 'listed-goes')];
  const { secret } = await makeKey(await as('org_admin'), 'lists-models');
  const names = (section: Locator) => section.getByRole('listitem').allInnerTexts();
  await chatIs(secret, goes.name, 200);
  await signIn(page, member);
  const all = await modelsFor(secret);
  expect(all).toEqual(expect.arrayContaining([stays.name, goes.name]));
  let section = await ownModels(page);
  await expect.poll(async () => (await names(section)).sort()).toEqual(all);

  await changeTeam(admin, member.team_id, { allowed_models: [stays.name] });
  await chatIs(secret, goes.name, 404, 'model_not_found');
  await chatIs(secret, stays.name, 200);
  section = await ownModels(page);
  await expect.poll(() => names(section)).toEqual([stays.name]);
  expect(await modelsFor(secret)).toEqual([stays.name]);

  await changeTeam(admin, member.team_id, { allowed_models: [] });
  await chatIs(secret, goes.name, 200);
  section = await ownModels(page);
  await expect.poll(async () => (await names(section)).sort()).toEqual(all);
  await lacking('D83', WITHOUT_IT, async () => {
    await expect(section).toContainText(/price|\$/i, { timeout: 3_000 });
    await expect(section).toContainText(/context/i, { timeout: 3_000 });
  });
});

proves(OWN_MODELS, 'a_team_without_models_and_one_that_refuses_are_told_apart', async (page) => {
  const { member, second_team } = people();
  const admin = await as('admin');
  await signIn(page, people().dual);
  const section = await ownModels(page);
  await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();
  await expect(section.getByRole('listitem')).toHaveCount(0);

  await changeTo(page, 'member');
  const leaves = await joined(admin, second_team, member.user_id);
  await ownModels(page);
  await leaves();
  await workFor(page, member.team_id);
  await workFor(page, second_team);
  await expect(page.getByRole('alert').filter({ hasText: text('team.refused') })).toBeVisible();
  await expect(section.getByRole('listitem')).toHaveCount(0);
});

const SETUP = 'chat-integrations/setup_instructions';
const ONE_CLICK = 'chat-integrations/one_click_key_with_integration_prefix';

/** The form for the key of a tool, opened anew. */
async function toolKeyForm(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/chat/integrations'));
  return formOf(await openSection(page, 'chat-integrations', 'one_click_key_with_integration_prefix'), 'create');
}

proves(SETUP, 'the_instructions_are_there_and_lead_to_a_key_that_works', async (page) => {
  const { member } = people();
  await signIn(page, member);
  await page.goto(consoleUrl('/chat/integrations'));
  const section = await openSection(page, 'chat-integrations', 'setup_instructions');
  await expect(section.getByText(text('pages.chat-integrations.setup_text'), { exact: true })).toBeVisible();
  // It is to tell how each of them is connected, and where the gateway is (design, line 7279).
  for (const due of ['Claude Code', 'Codex', 'VS Code', 'CLI', new URL(seed().base_url).host]) {
    await lacking('D215', WITHOUT_IT, () => expect(section).toContainText(due, { timeout: 3_000 }));
  }
  // As the text says it: a key made on the section it names, and the address of this gateway.
  const form = await toolKeyForm(page);
  await fieldOf(form, 'name').fill('by-the-book');
  await fieldOf(form, 'team_id').fill(member.team_id);
  await form.getByLabel(text('create_key.scope.inference'), { exact: true }).check();
  await press(form, 'create');
  const secret = await secretShown(page);
  await settled();
  await expect.poll(async () => (await call(secret, '/v1/models')).status).toBe(200);
  for (const name of ['admin', 'org_admin', 'team_admin'] as const) {
    await changeTo(page, name);
    await page.goto(consoleUrl('/chat/integrations'));
    await expect(await openSection(page, 'chat-integrations', 'setup_instructions'), name).toBeVisible();
  }
  await closedTo(page, '/chat/integrations', 'viewer', 'platform_viewer', 'billing_admin', 'bare');
});

proves(ONE_CLICK, 'a_key_for_a_tool_is_named_for_it_and_does_what_was_ticked', async (page) => {
  test.setTimeout(120_000);
  const { member } = people();
  const model = await makeModel(await as('admin'), 'for-a-tool');
  await signIn(page, member);
  const form = await toolKeyForm(page);
  await fieldOf(form, 'name').fill('editor');
  await fieldOf(form, 'team_id').fill(member.team_id);
  await form.getByLabel(text('create_key.scope.inference'), { exact: true }).check();
  const { sent, status, body } = await wrote(page, KEYS, () => press(form, 'create'));
  expect([sent, status]).toEqual([{ name: 'integration-editor', team_id: member.team_id, scopes: ['inference'] }, 201]);
  await lacking('D115', /Received: +"integration-editor"/, async () =>
    expect((await keyRow(body.key_id))['name']).toBe('integration:editor'),
  );
  const secret = await secretShown(page);
  expect(secret).toBe(body.secret);
  expect(await keyRow(body.key_id)).toMatchObject({
    ...BY_DEFAULT,
    name: 'integration-editor',
    team_id: uuid(member.team_id),
    owner_user_id: uuid(member.user_id),
    origin: 'manual',
    scopes: ['inference'],
    expires_at: null,
    key_prefix: secret.slice(3, 11),
  });
  await expect(await toolKeyForm(page)).toBeVisible();
  await page.waitForLoadState('networkidle');
  expect((await page.getByRole('main').innerText()).includes(secret)).toBe(false);
  const section = await ownKeys(page);
  await turnToRow(section, body.key_id);
  expect((await cellsOf(section.getByRole('table'), body.key_id))[text('columns.name')]).toContain('integration-editor');

  await chatIs(secret, model.name, 200);
  const tools = await call(secret, '/mcp-rest/tools/list');
  expect([tools.status, tools.body]).toEqual([403, { error: 'forbidden' }]);
  await act(section, 'revoke', body.key_id);
  await chatIs(secret, model.name, 401, 'unauthenticated');
});

proves(ONE_CLICK, 'a_key_for_a_tool_may_do_no_more_than_its_owner', async (page) => {
  test.setTimeout(120_000);
  const { member, org_admin, second_team } = people();
  await signIn(page, member);
  const form = await toolKeyForm(page);
  const fill = async (name: string, team: string, ...scopes: string[]) => {
    await fieldOf(form, 'name').fill(name);
    await fieldOf(form, 'team_id').fill(team);
    for (const scope of scopes) await form.getByLabel(text(`create_key.scope.${scope}`), { exact: true }).check();
  };
  await unchanged('api_keys', { org_id: uuid(org_admin.org_id) }, async () => {
    // Without a name or anything it may do, it is not sent: the browser leads to what is missing.
    for (const [name, missing] of [
      ['', fieldOf(form, 'name')],
      ['of-no-use', form.getByLabel(text('create_key.scope.inference'), { exact: true })],
    ] as const) {
      await fill(name, member.team_id);
      const sent = await sentTo(page, KEYS, async () => {
        await press(form, 'create');
        await expect(missing).toBeFocused();
      });
      expect(sent.filter((request) => request.startsWith('POST'))).toEqual([]);
    }
    await fill('elsewhere', second_team, 'inference');
    const { status } = await wrote(page, KEYS, () => press(form, 'create'));
    expect(status).toBe(403);
    await expect(page.getByRole('alert').filter({ hasText: text('shell.refused') })).toBeVisible();
    await each(['viewer', 'platform_viewer', 'billing_admin', 'bare'], (context) =>
      refused(context, 'POST', KEYS, 403, 'forbidden', { body: { name: 'integration-no', team_id: member.team_id, scopes: ['inference'] } }),
    );
  });

  await toolKeyForm(page);
  await fill('reaches-far', member.team_id, 'admin_read', 'admin_write');
  await press(form, 'create');
  const secret = await secretShown(page);
  await settled();
  const seen = await call(secret, `${KEYS}?limit=200`);
  expect(seen.status).toBe(200);
  expect(new Set((seen.body.items as Row[]).map((key) => key['owner_user_id']))).toEqual(new Set([member.user_id]));
  await unchanged('teams', { org_id: uuid(org_admin.org_id) }, async () => {
    const made = await call(secret, TEAMS, { org_id: org_admin.org_id, name: 'by-a-tool' }, { 'idempotency-key': randomUUID() });
    expect([made.status, made.body.error.code]).toEqual([403, 'forbidden']);
  });
});

const MY_LOGS = 'chat-logs/my_request_logs';

/** Every row of the list at `path` in `place`, page after page, once `asks` has it read with `query`. Each page
 * shows what the gateway answered it with. */
async function everyEntry(
  place: Locator,
  path: string,
  query: Readonly<Record<string, string | undefined>>,
  asks: () => Promise<unknown>,
): Promise<Row[]> {
  const page = place.page();
  const next = place.getByRole('button', { name: text('kit.nextPage'), exact: true });
  const entries: Row[] = [];
  let { body } = await asked(page, path, { ...query, cursor: undefined }, asks);
  for (;;) {
    await expect.poll(() => idsIn(place)).toEqual(body.items.map((one: Row) => one['request_id']));
    entries.push(...body.items);
    if ((body.next_cursor ?? null) === null) return entries;
    ({ body } = await asked(page, path, { ...query, cursor: body.next_cursor }, () => next.click()));
  }
}

const requestIds = (some: readonly Row[]): string[] => some.map((one) => String(one['request_id'])).sort();

/** The line of `log` in `section` shows when it came in, as the list `entries` has it. */
async function saysWhen(section: Locator, log: Row, entries: readonly Row[]): Promise<void> {
  const id = String(log['request_id']);
  const at = String(entries.find((one) => one['request_id'] === id)?.['started_at']);
  expect(Date.parse(at)).toBe(Date.parse(String(log['started_at'])));
  await expect(lineOf(section, id).locator(`time[datetime="${at}"]`)).toHaveCount(1);
}

/** The entry of the log for the request `reply` answers. */
async function logged(reply: Reply): Promise<Row> {
  const holding = { request_id: reply.headers['x-request-id'] };
  await expect.poll(async () => (await rows('request_logs', holding)).length, { timeout: 30_000 }).toBe(1);
  return row('request_logs', holding);
}

proves(MY_LOGS, 'every_request_of_the_reader_is_there_the_latest_first_and_no_other', async (page) => {
  test.setTimeout(240_000);
  const { member } = people();
  const admin = await as('admin');
  const works = await makeModel(admin, 'my-logs');
  const fails = await makeModel(admin, 'my-logs-failing', await standIn(FAILS));
  await signIn(page, member);
  const mine = await makeKey(page.request, 'my-logs');
  const theirs = await makeKey(await as('org_admin'), 'their-logs');
  await settled();
  const missing: Reply[] = [];
  for (let n = 0; n < 50; n += 1) missing.push(await chat(mine.secret, 'my-logs-not-there'));
  expect(new Set(missing.map(({ status }) => status))).toEqual(new Set([404]));
  const success = await logged(await chatIs(mine.secret, works.name, 200));
  const failure = await logged(await chat(mine.secret, fails.name));
  const other = await logged(await chatIs(theirs.secret, works.name, 200));
  for (const reply of missing) await logged(reply);

  await page.goto(consoleUrl('/chat/logs'));
  const section = await openSection(page, 'chat-logs', 'my_request_logs');
  await expect(section.getByRole('table')).toBeVisible();
  const entries = await everyEntry(section, LOGS, { user_id: 'me' }, () => page.reload());
  expect(entries.length).toBeGreaterThan(51);
  // Those of the team they are in: what is left of a team they were taken out of is not theirs to read.
  expect(requestIds(entries)).toEqual(requestIds(await rows('request_logs', { user_id: uuid(member.user_id), team_id: uuid(member.team_id) })));
  expect(requestIds(entries)).not.toContain(other['request_id']);
  const times = entries.map((one) => Date.parse(String(one['started_at'])));
  expect(times).toEqual(times.toSorted((a, b) => b - a));

  await asked(page, LOGS, { user_id: 'me', cursor: undefined }, () => page.reload());
  const table = section.getByRole('table');
  for (const [log, result, happened, model] of [
    [success, 'ok', 'success', works.name],
    [failure, 'danger', 'upstream_error', fails.name],
  ] as const) {
    const id = String(log['request_id']);
    await turnToRow(section, id);
    const cells = await cellsOf(table, id);
    expect(cells[text('columns.result')]).toBe(text(`result.${result}`));
    expect(cells['What happened']).toBe(text(`happened.${happened}`));
    expect(cells[text('columns.model')]).toContain(model);
    expect(cells[text('columns.status')]).toContain(String(log['http_status']));
    expect(cells[text('columns.key')]).toBe('my-logs');
    const took = Number(log['duration_ms']);
    expect(cells[text('columns.took')]).toBe(took < 1000 ? `${took} ms` : `${Number((took / 1000).toFixed(1))} sec`);
    expect(Object.keys(cells)).toContain(text('columns.time'));
    await saysWhen(section, log, entries);
  }
  expect([success['http_status'], failure['outcome']]).toEqual([200, 'upstream_error']);

  const id = String(success['request_id']);
  await turnToRow(section, id);
  const { body } = await asked(page, `${LOGS}/${id}`, {}, () => openRow(section, id));
  expect(body).toMatchObject({ request_id: id, key_id: mine.id, requested_model: works.name, provider: 'openai' });
  for (const name of ['http_status', 'outcome', 'duration_ms', 'route_family', 'trace_id']) expect(body[name], name).toEqual(success[name]);
  const panel = section.getByRole('group', { name: new RegExp(`^${text('logs.request_at').replace('{{time}}', '')}`) });
  await expect(panel).toContainText(works.name);
  await expect(panel).toContainText(id);
});

proves(MY_LOGS, 'a_range_no_day_of_which_has_a_request_is_empty_and_one_too_long_is_not_asked_for', async (page) => {
  await signIn(page, people().member);
  await page.goto(consoleUrl('/chat/logs'));
  const section = await openSection(page, 'chat-logs', 'my_request_logs');
  await expect(section.getByRole('table')).toBeVisible();
  const { body } = await asked(page, LOGS, { user_id: 'me' }, () => dates(section, momentIn(-3), momentIn(-2)));
  expect(body.items).toEqual([]);
  await expect(section.getByText(text('kit.emptyWindow'), { exact: true })).toBeVisible();
  const sent = await sentTo(page, LOGS, async () => {
    await dates(section, momentIn(-32), momentIn(0));
    await expect(section.getByRole('alert')).toHaveText(text('kit.windowTooLong').replace('{{days}}', '31'));
  });
  expect(sent).toEqual([]);
  const read = (query: string) => `${LOGS}?user_id=me${query}`;
  const range = `&from=${instantIn(-1)}&to=${instantIn(0)}`;
  await refused(page.request, 'GET', read(`&from=${instantIn(-32)}&to=${instantIn(0)}`), 422, 'validation_failed');
  for (const query of ['', `&from=${instantIn(-1)}`, `&to=${instantIn(0)}`]) {
    expect((await send(page.request, 'GET', read(query))).status, query).toBe(400);
  }
  for (const limit of [0, 201]) await refused(page.request, 'GET', read(`${range}&limit=${limit}`), 422, 'validation_failed');
});

proves(MY_LOGS, 'a_reader_of_more_sees_only_their_own_here_and_nobody_reads_what_is_not_theirs', async (page) => {
  test.setTimeout(120_000);
  const model = await makeModel(await as('admin'), 'whose-logs');
  const theirs = await makeKey(await as('org_admin'), 'whose-logs');
  const log = await logged(await chatIs(theirs.secret, model.name, 200));
  const id = String(log['request_id']);
  const mine = await makeKey(await as('member'), 'whose-own-logs');
  const own = String((await logged(await chatIs(mine.secret, model.name, 200)))['request_id']);
  const led = await makeKey(await as('team_admin'), 'whose-led-logs');
  const leads = String((await logged(await chatIs(led.secret, model.name, 200)))['request_id']);
  const range = `&from=${instantIn(-6)}&to=${instantIn(0.01)}`;
  await each(['admin', 'platform_viewer', 'billing_admin', 'org_admin', 'team_admin'], async (context) => {
    const me = (await done(context, 'GET', '/admin/v1/me')).user_id;
    const items = (await done(context, 'GET', `${LOGS}?user_id=me&limit=200${range}`)).items as Row[];
    expect(items.map((one) => one['user_id'])).toEqual(items.map(() => me));
  });
  for (const [who, due] of [['org_admin', id], ['team_admin', leads]] as const) {
    expect(requestIds((await done(await as(who), 'GET', `${LOGS}?user_id=me&limit=200${range}`)).items), who).toContain(due);
  }
  expect((await done(await as('org_admin'), 'GET', `${LOGS}/${id}`)).request_id).toBe(id);
  for (const path of [id, `${id}/body`]) await refused(await as('member'), 'GET', `${LOGS}/${path}`, 404, 'not_found');
  // What was said in a request is for who may read bodies, not for whoever sees the request.
  await each(['member', 'org_admin'], async (context) => {
    expect((await done(context, 'GET', `${LOGS}/${own}`)).request_id).toBe(own);
    await refused(context, 'GET', `${LOGS}/${own}/body`, 403, 'forbidden');
  });
  await each(['viewer', 'bare'], (context) => refused(context, 'GET', `${LOGS}?user_id=me${range}`, 403, 'forbidden'));
  await closedTo(page, '/chat/logs', 'viewer', 'bare');
});

const CONNECTIONS = 'chat-credentials/list_connections';
const OWN_CONNECTIONS = '/admin/v1/me/provider-connections';

proves(CONNECTIONS, 'a_credential_each_user_connects_for_themselves_can_be_made_and_is_listed', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  await makeModel(admin, 'connects-with-a-key');
  const personal = {
    owner_org_id: null,
    name: 'personal-of-all',
    kind: 'oauth_device',
    allowed_provider: 'github_copilot',
    payload: { client_id: 'console-client', token_endpoint: 'https://github.com/login/oauth/access_token', scopes: ['read:user'] },
  };
  // It holds the settings the connection of each user is made with: without it there is nothing to connect.
  await lacking('D111', /\/admin\/v1\/credentials: 422 .*this kind of credential is not created here/, async () => {
    await done(admin, 'POST', '/admin/v1/credentials', { body: personal });
  });
  // Only such a credential asks each user to connect, and nothing else makes one.
  expect((await rows('credentials')).filter((one) => one['per_user_oauth'] === true)).toEqual([]);
  // A credential that is the same for everyone is no connection of theirs.
  for (const name of ['member', 'admin', 'viewer', 'bare'] as const) {
    await changeTo(page, name);
    const { status, body } = await asked(page, OWN_CONNECTIONS, {}, () => page.goto(consoleUrl('/chat/credentials')));
    expect([status, body.items], name).toEqual([200, []]);
    const section = await openSection(page, 'chat-credentials', 'list_connections');
    await expect(section.getByRole('table').getByText(text('table.empty'), { exact: true })).toBeVisible();
    await expect(section.getByRole('button')).toHaveCount(0);
  }
});

proves(CONNECTIONS, 'what_is_not_to_be_connected_is_refused_and_leaves_nothing', async () => {
  const member = await as('member');
  const { secret } = await makeKey(await as('org_admin'), 'connects', { scopes: ['inference', 'admin:read', 'admin:write'] });
  const { name: shared } = await makeModel(await as('admin'), 'connected-for-all');
  await settled();
  await unchanged('user_provider_connections', {}, async () => {
    for (const name of [shared, 'personal-nowhere']) {
      await refused(member, 'POST', `${OWN_CONNECTIONS}/${name}/start`, 404, 'not_found');
      await refused(member, 'DELETE', `${OWN_CONNECTIONS}/${name}`, 404, 'not_found');
    }
    const byKey = await call(secret, OWN_CONNECTIONS);
    expect([byKey.status, byKey.body.error.code]).toEqual([403, 'forbidden']);
  });
});

const CARDS = 'home/overview_cards';
const RECENT = 'home/recent_requests';
const NOTES = 'home/bundled_release_notes_without_network';
const OVERVIEW = '/admin/v1/analytics/overview';

/** What the cards of the page count. */
interface Counts {
  requests: number;
  errors: number;
  /** The requests that failed, by the status they were answered with. */
  statuses: Record<string, number>;
  hits: number;
}

function added(entries: readonly (readonly [unknown, unknown])[]): Record<string, number> {
  const totals: Record<string, number> = {};
  for (const [name, count] of entries) if (Number(count) > 0) totals[String(name)] = (totals[String(name)] ?? 0) + Number(count);
  return totals;
}

/** What the day sums have of the last week for the requests of `holding`. */
async function weekOf(holding: Row): Promise<Counts> {
  const week = (await rows('request_rollups', holding)).filter(({ day }) => String(day) >= dayIn(-6) && String(day) <= dayIn(0));
  return {
    requests: sum(week, 'requests'),
    errors: sum(week, 'errors'),
    statuses: added(week.map((one) => [one['http_status'], one['errors']])),
    hits: sum(week.filter((one) => one['cache_hit'] === true), 'requests'),
  };
}

/** The same out of what the gateway answers. */
const saidOf = (body: Reply['body']): Counts => ({
  requests: sum(body.requests.items, 'requests'),
  errors: sum(body.requests.items, 'errors'),
  statuses: added(body.errors_by_status.items.map((one: Row) => [one['http_status'], one['requests']])),
  hits: sum(body.cache.items, 'cache_hits'),
});

/** The table of the card `title`; the page makes these titles of the names in the reply. */
const cardOf = (section: Locator, title: 'Requests' | 'Errors by status' | 'Cache'): Locator =>
  section
    .getByRole('region', { name: title, exact: true })
    .or(section.getByRole('group', { name: title, exact: true }))
    .first()
    .getByRole('table');

/** The same out of what the page shows. */
async function shownIn(section: Locator): Promise<Counts> {
  const total = async (table: Locator, column: string) =>
    (await under(table, column)).reduce((all, value) => all + figureOf(value), 0);
  const requests = cardOf(section, 'Requests');
  await expect(requests).toBeVisible();
  const statuses = (await tableFigures(cardOf(section, 'Errors by status'), [])).filter(({ column }) => column !== '');
  const inOrder = (column: string) => statuses.filter((cell) => cell.column === column).map(({ value }) => value);
  const counts = inOrder(text('columns.requests'));
  return {
    requests: await total(requests, text('columns.requests')),
    errors: await total(requests, 'Errors'),
    statuses: added(inOrder(text('columns.http_status')).map((name, n) => [name, figureOf(counts[n])])),
    hits: await total(cardOf(section, 'Cache'), 'Cache hits'),
  };
}

/** Waits until the day sums have every request that is in the log. */
const allSummed = (): Promise<void> =>
  expect
    .poll(async () => sum(await rows('request_logs'), 'sample_weight') - sum(await rows('request_rollups'), 'requests'), { timeout: 60_000 })
    .toBe(0);

/** The home page opened anew, and what the gateway said to it. */
async function openHome(page: Page): Promise<{ section: Locator; said: Counts }> {
  // Whoever signs in lands here: what was asked for then is not what is waited for.
  await page.goto('about:blank');
  const { query, status, body } = await asked(page, OVERVIEW, {}, () => page.goto(consoleUrl('/home')));
  expect([status, query['from'], query['to']]).toEqual([200, dayIn(-6), dayIn(0)]);
  return { section: await openSection(page, 'home', 'overview_cards'), said: saidOf(body) };
}

proves(CARDS, 'each_request_adds_one_to_the_counts_of_the_last_week', async (page) => {
  // The sums of a day are written a while after the requests.
  test.setTimeout(300_000);
  const admin = await as('admin');
  const model = await makeModel(admin, 'home-counted');
  const policy = `/admin/v1/model-groups/${model.group}/cache-policy`;
  const { version, cache_policy } = await done(admin, 'GET', policy);
  await done(admin, 'PUT', policy, { version, body: { ...cache_policy, enabled: true } });
  const { id: key, secret } = await makeKey(await as('org_admin'), 'home-counted');
  await settled();
  await allSummed();

  await signIn(page, people().admin);
  const before = await openHome(page);
  expect(before.said).toEqual(await weekOf({}));
  await expect.poll(() => shownIn(before.section)).toEqual(before.said);

  // A reply is kept a moment after it was given: the last of these is the one no provider was asked for.
  let sent = 0;
  await expect
    .poll(async () => {
      const answered = (await model.provider.asked()).length;
      const reply = await chat(secret, model.name);
      expect(reply.status, JSON.stringify(reply.body)).toBe(200);
      sent += 1;
      return (await model.provider.asked()).length - answered;
    })
    .toBe(0);
  expect((await chat(secret, 'home-not-there')).status).toBe(404);
  sent += 1;
  await expect.poll(async () => sum(await rows('request_rollups', { key_id: uuid(key) }), 'requests'), { timeout: 60_000 }).toBe(sent);
  expect(await weekOf({ key_id: uuid(key) })).toEqual({ requests: sent, errors: 1, statuses: { '404': 1 }, hits: 1 });

  const after = await openHome(page);
  expect(after.said).toEqual({
    requests: before.said.requests + sent,
    errors: before.said.errors + 1,
    statuses: { ...before.said.statuses, '404': (before.said.statuses['404'] ?? 0) + 1 },
    hits: before.said.hits + 1,
  });
  await expect.poll(() => shownIn(after.section)).toEqual(after.said);
  // It is to tell as well what was spent and what is left of the budget, and how many keys and teams there are (design,
  // line 7297).
  // What the cards and their columns are called says what they tell: the name of a model in them may have such a word.
  const told = (await after.section.locator('caption, th, dt').allInnerTexts()).join('\n');
  expect(told).toContain('Cache');
  for (const due of [/spen[dt]/i, /budget/i, /\bkeys\b/i, /\bteams\b/i]) {
    await lacking('D216', WITHOUT_IT, async () => expect(told).toMatch(due));
  }
  const line = (await tableFigures(cardOf(after.section, 'Cache'), ['Model group'])).filter(({ row: [name = ''] }) => name.startsWith(model.name));
  expect(Object.fromEntries(line.map(({ column, value }) => [column, figureOf(value)]))).toEqual({
    [text('columns.requests')]: sent - 1,
    'Cache hits': 1,
  });
});

proves(CARDS, 'each_reader_has_the_counts_of_what_they_may_read', async (page) => {
  test.setTimeout(300_000);
  const { org_admin, team_admin, other_org, dual } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'home-elsewhere');
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: other_org.org_id, model_group_id: model.group } });
  const theirs = await makeKey(await as('dual'), 'home-elsewhere', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
  const beside = await makeKey(await as('org_admin'), 'home-beside', { team_id: people().second_team });
  await settled();
  for (const { secret } of [theirs, beside]) await logged(await chatIs(secret, model.name, 200));
  await allSummed();
  const whole = await weekOf({});
  for (const [who, holding] of [
    ['admin', {}],
    ['platform_viewer', {}],
    ['billing_admin', {}],
    ['org_admin', { org_id: uuid(org_admin.org_id) }],
    ['team_admin', { team_id: uuid(team_admin.team_id) }],
  ] as const) {
    await changeTo(page, who);
    const { section, said } = await openHome(page);
    expect(said, who).toEqual(await weekOf(holding));
    await expect.poll(() => shownIn(section), who).toEqual(said);
    if (Object.keys(holding).length > 0) expect(said.requests, who).toBeLessThan(whole.requests);
  }
  await closedTo(page, '/home', 'member', 'viewer', 'bare');
  const week = `from=${dayIn(-6)}&to=${dayIn(0)}`;
  await each(['member', 'viewer', 'bare'], (context) => refused(context, 'GET', `${OVERVIEW}?${week}`, 403, 'forbidden'));
  await refused(admin, 'GET', `${OVERVIEW}?from=${dayIn(-366)}&to=${dayIn(0)}`, 422, 'validation_failed');
  // The longest that is answered.
  await done(admin, 'GET', `${OVERVIEW}?from=${dayIn(-365)}&to=${dayIn(0)}`);
});

proves(CARDS, 'counts_that_cannot_be_read_are_said_to_be_and_leave_the_rest_of_the_page', async (page) => {
  await signIn(page, people().admin);
  const error = { code: 'unavailable', message: 'the counts are away', request_id: null, details: {} };
  const away = (url: URL) => url.pathname === OVERVIEW;
  await page.route(away, (route) => route.fulfill({ status: 503, json: { error } }));
  await page.goto(consoleUrl('/home'));
  const section = await openSection(page, 'home', 'overview_cards');
  const alert = section.getByRole('alert').filter({ hasText: error.message });
  await expect(alert).toContainText(error.code);
  await expect((await openSection(page, 'home', 'recent_requests')).getByRole('table')).toBeVisible();
  await expect(await openSection(page, 'home', 'bundled_release_notes_without_network')).toBeVisible();
  await openSection(page, 'home', 'overview_cards');
  await page.unroute(away);
  await alert.getByRole('button', { name: text('actions.retry'), exact: true }).click();
  await expect(cardOf(section, 'Requests')).toBeVisible();
  await expect(alert).toHaveCount(0);
});

proves(RECENT, 'the_last_ten_requests_are_there_and_the_one_just_sent_is_the_first', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  const model = await makeModel(admin, 'home-recent');
  const { id: key, secret } = await makeKey(await as('org_admin'), 'home-recent');
  await chatIs(secret, model.name, 200);
  for (let n = 0; n < 9; n += 1) await logged(await chat(secret, model.name));
  const refusal = await logged(await chat(secret, 'home-recent-not-there'));
  const last = await logged(await chat(secret, model.name));

  await signIn(page, people().admin);
  await page.goto(consoleUrl('/home'));
  const { query, body } = await asked(page, LOGS, { limit: '10' }, () => openSection(page, 'home', 'recent_requests'));
  // The last six days, whatever the time zone of the reader.
  const span = Date.parse(query['to'] ?? '') - Date.parse(query['from'] ?? '');
  expect(Math.round(span / 86_400_000)).toBe(6);
  const latest = (await rows('request_logs'))
    .toSorted((a, b) => String(b['started_at']).localeCompare(String(a['started_at'])))
    .slice(0, 10);
  const due = latest.map((one) => one['request_id']);
  expect(due.slice(0, 2)).toEqual([last['request_id'], refusal['request_id']]);
  expect(body.items.map((one: Row) => one['request_id'])).toEqual(due);

  const section = await openSection(page, 'home', 'recent_requests');
  await expect.poll(() => idsIn(section)).toEqual(due);
  const table = section.getByRole('table');
  for (const log of [last, refusal]) {
    const cells = await cellsOf(table, String(log['request_id']));
    expect(cells['Requested model']).toBe(log['requested_model']);
    expect(cells[text('columns.http_status')]).toBe(String(log['http_status']));
    expect(cells[text('columns.outcome')]).toBe(text(`options.outcome.${String(log['outcome'])}`));
    const provider = (cells[text('columns.provider')] ?? '').toLowerCase();
    if (log['provider'] === null) expect(provider).toBe('');
    else expect(provider).toContain(String(log['provider']));
    expect(figureOf(cells[text('columns.duration_ms')])).toBe(log['duration_ms']);
    expect(Object.keys(cells)).toContain('Started');
    await saysWhen(section, log, body.items);
  }
  expect([last['http_status'], refusal['http_status'], last['provider']]).toEqual([200, 404, 'openai']);

  const id = String(last['request_id']);
  const opened = await asked(page, `${LOGS}/${id}`, {}, () => openRow(section, id));
  expect(opened.body).toEqual(await done(admin, 'GET', `${LOGS}/${id}`));
  expect(opened.body).toMatchObject({ request_id: id, key_id: key, requested_model: model.name, http_status: 200, outcome: 'success' });
  expect(money(opened.body.cost_display)).toBe(CHAT_COSTS);
  await expect(section.getByRole('group').filter({ hasText: id }).first()).toContainText(model.name);
});

proves(RECENT, 'each_reader_has_the_last_requests_of_what_they_may_read', async (page) => {
  test.setTimeout(180_000);
  const { org_admin, team_admin, member, other_org, dual } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'home-recent-of');
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: other_org.org_id, model_group_id: model.group } });
  const theirs = await makeKey(await as('dual'), 'home-recent-theirs', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
  const mine = await makeKey(await as('member'), 'home-recent-mine');
  await settled();
  const own = await logged(await chatIs(mine.secret, model.name, 200));
  const other = await logged(await chatIs(theirs.secret, model.name, 200));
  const latest = async (holding: Row) =>
    (await rows('request_logs', holding))
      .toSorted((a, b) => String(b['started_at']).localeCompare(String(a['started_at'])))
      .slice(0, 10)
      .map((one) => one['request_id']);
  for (const [who, holding] of [
    ['platform_viewer', {}],
    ['billing_admin', {}],
    ['org_admin', { org_id: uuid(org_admin.org_id) }],
    ['team_admin', { team_id: uuid(team_admin.team_id) }],
  ] as const) {
    await changeTo(page, who);
    await page.goto(consoleUrl('/home'));
    const section = await openSection(page, 'home', 'recent_requests');
    const due = await latest(holding);
    await expect.poll(() => idsIn(section), who).toEqual(due);
    expect(due.includes(other['request_id']), who).toBe(Object.keys(holding).length === 0);
  }
  await refused(await as('org_admin'), 'GET', `${LOGS}/${String(other['request_id'])}`, 404, 'not_found');
  await refused(await as('team_admin'), 'GET', `${LOGS}/${String(other['request_id'])}`, 404, 'not_found');
  // Who has no way to the page has their own requests and no others.
  const { items } = await done(await as('member'), 'GET', `${LOGS}?limit=10&from=${instantIn(-6)}&to=${instantIn(1 / 24)}`);
  expect(items.map((one: Row) => one['request_id'])).toEqual(await latest({ user_id: uuid(member.user_id), team_id: uuid(member.team_id) }));
  expect(items[0].request_id).toBe(own['request_id']);
});

proves(NOTES, 'the_notes_of_the_build_are_there_without_asking_for_anything', async (page) => {
  const { entries } = JSON.parse(readFileSync(new URL('../src/pages/widgets/releaseNotes.json', import.meta.url), 'utf8')) as {
    entries: { version: string; date: string; items: string[] }[];
  };
  await signIn(page, people().team_admin);
  await page.goto(consoleUrl('/home'));
  await expect(cardOf(await openSection(page, 'home', 'overview_cards'), 'Requests')).toBeVisible();
  const holds = async (section: Locator) => {
    if (entries.length === 0) {
      await expect(section.getByText(text('widgets.release_notes_empty'), { exact: true })).toBeVisible();
      return;
    }
    await expect(section.locator('li strong')).toHaveText(entries.map(({ version, date }) => `${version} (${date})`));
    await expect(section.locator('li li')).toHaveText(entries.flatMap(({ items }) => items));
  };
  const sent: string[] = [];
  page.on('request', (request) => sent.push(request.url()));
  await holds(await openSection(page, 'home', 'bundled_release_notes_without_network'));
  expect(sent).toEqual([]);
  await page.context().setOffline(true);
  await openSection(page, 'home', 'overview_cards');
  await holds(await openSection(page, 'home', 'bundled_release_notes_without_network'));
  await page.context().setOffline(false);
});

const TRACES = 'lens/basic_trace_browser_by_trace_id_and_session';
const LINKS = 'lens/jump_to_own_otel_backend_via_template';
const TRACE_SETTINGS = '/admin/v1/settings/observability';
/** Nobody answers there: what a browser asks of it is answered by the case. */
const TRACES_AT = 'https://traces.example.test';

const newTrace = (): string => randomBytes(16).toString('hex');

const sessionPath = (session: string): string => `/admin/v1/sessions/${session}/request-logs`;

/** A chat that says what trace and what session it belongs to. */
async function within(secret: string, model: string, trace: string, session?: string): Promise<string> {
  const body = {
    model,
    messages: [{ role: 'user', content: 'hello' }],
    ...(session === undefined ? {} : { litellm: { session_id: session } }),
  };
  const reply = await call(secret, '/v1/chat/completions', body, {
    traceparent: `00-${trace}-${randomBytes(8).toString('hex')}-01`,
  });
  expect(reply.status, JSON.stringify(reply.body)).toBe(200);
  return String(reply.headers['x-request-id']);
}

/** Fills in what the requests in `place` have in common, and asks for them. */
async function loads(place: Locator, name: 'trace_id' | 'session_id', value: string): Promise<void> {
  const chooser = place.getByRole('form', { name: text('kit.chooser'), exact: true });
  await fieldOf(chooser, name).fill(value);
  await press(chooser, 'load');
}

const openLens = async (page: Page, fn: string): Promise<Locator> => {
  await page.goto(consoleUrl('/lens'));
  return openSection(page, 'lens', fn.split('/')[1] ?? '');
};

proves(TRACES, 'a_trace_and_a_session_have_their_requests_page_by_page_and_no_others', async (page) => {
  test.setTimeout(240_000);
  const { org_admin, second_team, other_org, dual } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'lens-traced');
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: other_org.org_id, model_group_id: model.group } });
  const ours = await makeKey(await as('org_admin'), 'lens-ours');
  const beside = await makeKey(await as('org_admin'), 'lens-beside', { team_id: second_team });
  const mine = await makeKey(await as('member'), 'lens-mine');
  const theirs = await makeKey(await as('dual'), 'lens-theirs', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
  await settled();
  const [trace, another] = [newTrace(), newTrace()];
  const [session, other] = ['lens-session', 'lens-other-session'];
  const together: string[] = [];
  for (let n = 0; n < 51; n += 1) together.push(await within(ours.secret, model.name, trace, session));
  const alone = await within(ours.secret, model.name, trace);
  const second = await within(beside.secret, model.name, trace);
  const member = await within(mine.secret, model.name, trace, session);
  const foreign = await within(theirs.secret, model.name, trace, session);
  const elsewhere = await within(ours.secret, model.name, another, other);
  await expect.poll(async () => (await rows('request_logs', { trace_id: trace })).length, { timeout: 30_000 }).toBe(55);
  await expect.poll(async () => (await rows('request_logs', { trace_id: another })).length, { timeout: 30_000 }).toBe(1);

  await signIn(page, org_admin);
  const section = await openLens(page, TRACES);
  const traced = blockOf(section, 'request-logs?trace_id');
  const inSession = blockOf(section, 'sessions/{session_id}/request-logs');
  // Without a trace nothing is asked for.
  const sent = await sentTo(page, LOGS, async () => {
    await press(traced, 'load');
    await expect(traced.getByText(text('kit.chooserEmpty'), { exact: true })).toBeVisible();
  });
  expect(sent).toEqual([]);

  const ofTrace = await everyEntry(traced, LOGS, { trace_id: trace }, () => loads(traced, 'trace_id', trace));
  expect(requestIds(ofTrace)).toEqual([...together, alone, second, member].sort());
  const held = await rows('request_logs', { trace_id: trace, org_id: uuid(org_admin.org_id) });
  expect(requestIds(ofTrace)).toEqual(requestIds(held));
  const times = ofTrace.map((one) => Date.parse(String(one['started_at'])));
  expect(times).toEqual(times.toSorted((a, b) => b - a));
  const ofSession = await everyEntry(inSession, sessionPath(session), {}, () => loads(inSession, 'session_id', session));
  expect(requestIds(ofSession)).toEqual([...together, member].sort());
  // It has no more than the last seven days of a session (design, line 7462), which a reader is to know.
  await lacking('D52', WITHOUT_IT, () => expect(inSession).toContainText(/(7|seven) days/i, { timeout: 3_000 }));

  const single = await everyEntry(traced, LOGS, { trace_id: another }, () => loads(traced, 'trace_id', another));
  expect(requestIds(single)).toEqual([elsewhere]);
  const none = await asked(page, LOGS, { trace_id: '0'.repeat(32) }, () => loads(traced, 'trace_id', '0'.repeat(32)));
  expect(none.body.items).toEqual([]);
  // That list is one of a time range, which that of a session is not.
  await expect(traced.getByText(text('kit.emptyWindow'), { exact: true })).toBeVisible();
  expect(await idsIn(traced)).toEqual([]);
  const nobody = await asked(page, sessionPath('lens-no-session'), {}, () => loads(inSession, 'session_id', 'lens-no-session'));
  expect(nobody.body.items).toEqual([]);
  await expect(inSession.getByText(text('table.empty'), { exact: true })).toBeVisible();
  expect(await idsIn(inSession)).toEqual([]);

  // Of the same trace each reader has what they may read.
  const range = `&from=${instantIn(-1)}&to=${instantIn(1 / 24)}`;
  const team = [...together, alone, member];
  for (const [who, due] of [
    ['admin', [...team, second, foreign]],
    ['platform_viewer', [...team, second, foreign]],
    ['billing_admin', [...team, second, foreign]],
    ['org_admin', [...team, second]],
    ['team_admin', team],
    ['member', [member]],
  ] as const) {
    const context = await as(who);
    expect(requestIds(await everyItem(context, `${LOGS}?trace_id=${trace}${range}`)), who).toEqual([...due].sort());
    const both = due.filter((id) => id !== alone && id !== second);
    expect(requestIds(await everyItem(context, sessionPath(session))), who).toEqual([...both].sort());
  }
  await changeTo(page, 'member');
  const own = blockOf(await openLens(page, TRACES), 'request-logs?trace_id');
  expect(requestIds(await everyEntry(own, LOGS, { trace_id: trace }, () => loads(own, 'trace_id', trace)))).toEqual([member]);
  await closedTo(page, '/lens', 'viewer', 'bare');
  await each(['viewer', 'bare'], async (context) => {
    await refused(context, 'GET', `${LOGS}?trace_id=${trace}${range}`, 403, 'forbidden');
    await refused(context, 'GET', sessionPath(session), 403, 'forbidden');
  });
  const long = `&from=${instantIn(-32)}&to=${instantIn(0)}`;
  await refused(admin, 'GET', `${LOGS}?trace_id=${trace}${long}`, 422, 'validation_failed');
});

proves(TRACES, 'a_request_of_a_trace_tells_its_operation_its_cost_and_what_judged_it', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  const model = await makeModel(admin, 'lens-details');
  const key = await makeKey(await as('org_admin'), 'lens-details');
  const guardrail = await done(admin, 'POST', '/admin/v1/guardrails', {
    body: {
      owner_org: people().org_admin.org_id,
      name: 'lens-details',
      driver: 'banned_keywords',
      modes: ['pre_call'],
      params: { keywords: ['lens-praline'] },
      default_on: true,
    },
  });
  const trace = newTrace();
  try {
    await settled();
    const id = await within(key.secret, model.name, trace, 'lens-details');
    const holding = { request_id: uuid(id.replace(/^req_/, '')) };
    await expect.poll(async () => (await rows('request_logs', { request_id: id })).length, { timeout: 30_000 }).toBe(1);
    await expect.poll(async () => (await rows('spend_events', holding)).length, { timeout: 30_000 }).toBeGreaterThan(0);
    await signIn(page, people().team_admin);
    const place = blockOf(await openLens(page, TRACES), 'request-logs?trace_id');
    await loads(place, 'trace_id', trace);
    const { body } = await asked(page, `${LOGS}/${id}`, {}, () => openRow(place, id));
    const log = await row('request_logs', { request_id: id });
    for (const name of ['trace_id', 'session_id', 'http_status', 'outcome', 'duration_ms', 'requested_model', 'provider'] as const) {
      expect(body[name], name).toEqual(log[name]);
    }
    expect([body.trace_id, body.session_id, body.key_id]).toEqual([trace, 'lens-details', key.id]);
    const told = (kind: string): Row[] => body.ledger.filter((one: Row) => one['kind'] === kind);
    const operations = await rows('billing_operations', holding);
    expect(told('operation').map((one) => one['id']).sort()).toEqual(operations.map((one) => ulid(String(one['id']))).sort());
    const events = await rows('spend_events', holding);
    expect(told('spend_event').map((one) => one['id']).sort()).toEqual(events.map((one) => ulid(String(one['event_id']))).sort());
    expect(money(sum(told('spend_event'), 'cost'))).toBe(CHAT_COSTS);
    expect(money(body.cost_display)).toBe(CHAT_COSTS);
    expect(body.guardrail_summary).toEqual(log['guardrail_summary']);
    expect(JSON.stringify(body.guardrail_summary)).toContain(guardrail.id);
    const panel = place.getByRole('group').filter({ hasText: id }).first();
    await panel.getByText(text('logs.all_fields'), { exact: true }).click();
    await expect(panel).toContainText(trace);
    await expect(panel).toContainText(guardrail.id);
  } finally {
    await done(admin, 'DELETE', `/admin/v1/guardrails/${guardrail.id}`);
  }
});

/** The setting the links are made of. One that was never written is not there (design, line 3186), and its first version is 1. */
async function traceSetting(context: APIRequestContext): Promise<{ value: Row; version: number }> {
  const { status, body } = await send(context, 'GET', TRACE_SETTINGS);
  if (status === 404) return { value: {}, version: 0 };
  expect(status, JSON.stringify(body)).toBe(200);
  return { value: body.value, version: body.version };
}

/** The two blocks of the section with links: the form that makes them, and the setting they are made of. */
async function openLinks(page: Page): Promise<{ opener: Locator; setting: Locator; template: Locator }> {
  const section = await openLens(page, LINKS);
  const setting = formOf(blockOf(section, 'settings/observability'), 'save');
  const template = setting.getByLabel(text('settings.observability.trace_url_template'), { exact: true });
  await expect(template).toBeVisible();
  return { opener: blockOf(section, 'trace_link'), setting, template };
}

proves(LINKS, 'a_template_makes_the_links_to_traces_until_it_is_taken_away', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  const model = await makeModel(admin, 'lens-linked');
  const { secret } = await makeKey(await as('org_admin'), 'lens-linked');
  await settled();
  const trace = newTrace();
  const request = await within(secret, model.name, trace);
  await expect.poll(async () => (await rows('request_logs', { request_id: request })).length, { timeout: 30_000 }).toBe(1);

  await signIn(page, people().admin);
  let { opener, setting, template } = await openLinks(page);
  await expect(opener.getByText(text('widgets.trace_link_unset'), { exact: true })).toBeVisible();
  await expect(opener.getByRole('form')).toHaveCount(0);
  const before = await traceSetting(admin);
  const others = (await rows('settings')).filter((one) => one['namespace'] !== 'observability');
  await template.fill(`${TRACES_AT}/t/{trace_id}`);
  const { status, body } = await wrote(page, TRACE_SETTINGS, () => press(setting, 'save'));
  expect([status, body]).toEqual([
    200,
    { namespace: 'observability', value: { ...before.value, trace_url_template: `${TRACES_AT}/t/{trace_id}` }, version: before.version + 1 },
  ]);
  await saved(setting);
  const held = await row('settings', { namespace: 'observability' });
  expect(held).toMatchObject({ owner_org: null, owner_team: null, value: body.value, version: body.version });
  expect((await rows('settings')).filter((one) => one['namespace'] !== 'observability')).toEqual(others);

  const makes = async (id: string, due: string) => {
    const form = formOf(opener, 'open_trace');
    await fieldOf(form, 'trace_id').fill(id);
    await press(form, 'open_trace');
    const link = opener.getByRole('link', { name: due, exact: true });
    await expect(link).toHaveAttribute('href', due);
    await expect(link).toHaveAttribute('target', '_blank');
    await expect(link).toHaveAttribute('rel', 'noreferrer noopener');
    return link;
  };
  await makes('an id/with ?', `${TRACES_AT}/t/an%20id%2Fwith%20%3F`);
  const link = await makes(trace, `${TRACES_AT}/t/${trace}`);
  const came: (string | undefined)[] = [];
  await page.context().route(`${TRACES_AT}/**`, async (route) => {
    came.push(route.request().headers()['referer']);
    await route.fulfill({ contentType: 'text/plain', body: 'a trace' });
  });
  const [tab] = await Promise.all([page.context().waitForEvent('page'), link.click()]);
  await expect.poll(() => tab.url()).toBe(`${TRACES_AT}/t/${trace}`);
  expect(came).toEqual([undefined]);
  await tab.close();

  // The same after the page is opened anew, and for who may only read it.
  ({ opener, setting, template } = await openLinks(page));
  await expect(template).toHaveValue(`${TRACES_AT}/t/{trace_id}`);
  await makes(trace, `${TRACES_AT}/t/${trace}`);
  const traced = blockOf(await openLens(page, TRACES), 'request-logs?trace_id');
  await loads(traced, 'trace_id', trace);
  const detail = await openRow(traced, request);
  await expect(detail).toContainText(request);
  await lacking('D112', /Received: +0/, () =>
    expect(detail.locator(`a[href="${TRACES_AT}/t/${trace}"]`)).toHaveCount(1, { timeout: 3_000 }),
  );

  ({ opener, setting, template } = await openLinks(page));
  await template.fill('');
  const cleared = await wrote(page, TRACE_SETTINGS, () => press(setting, 'save'));
  expect([cleared.status, cleared.body.value.trace_url_template ?? null]).toEqual([200, null]);
  await saved(setting);
  await expect(opener.getByText(text('widgets.trace_link_unset'), { exact: true })).toBeVisible();
  const after = await row('settings', { namespace: 'observability' });
  expect([(after['value'] as Row)['trace_url_template'] ?? null, after['version']]).toEqual([null, body.version + 1]);
  ({ opener } = await openLinks(page));
  await expect(opener.getByText(text('widgets.trace_link_unset'), { exact: true })).toBeVisible();
});

proves(LINKS, 'a_template_that_makes_no_link_and_one_of_an_older_version_are_not_kept', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  // Only what was written has a version somebody else can be faster with.
  let held = await traceSetting(admin);
  if (held.version === 0) held = await done(admin, 'PUT', TRACE_SETTINGS, { body: { trace_url_template: null } });
  const { value, version } = held;
  await signIn(page, people().admin);
  const { opener, setting, template } = await openLinks(page);
  await unchanged('settings', {}, async () => {
    for (const wrong of ['http://traces.example.test/{trace_id}', `${TRACES_AT}/t`]) {
      await template.fill(wrong);
      expect((await wrote(page, TRACE_SETTINGS, () => press(setting, 'save'))).status, wrong).toBe(422);
      await expect(setting.getByText('must be an https URL containing {trace_id}').first()).toBeVisible();
      await expect(opener.getByText(text('widgets.trace_link_unset'), { exact: true })).toBeVisible();
    }
  });

  // Somebody else was faster.
  const faster = { ...value, trace_url_template: `${TRACES_AT}/faster/{trace_id}` };
  const now = await done(admin, 'PUT', TRACE_SETTINGS, { version, body: faster });
  await template.fill(`${TRACES_AT}/slower/{trace_id}`);
  await unchanged('settings', {}, async () => {
    const late = await wrote(page, TRACE_SETTINGS, () => press(setting, 'save'));
    expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
    await expect(setting.getByRole('alert').filter({ hasText: text('shell.conflict') })).toBeVisible();
    await setting.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
    await expect(template).toHaveValue(faster.trace_url_template);
    await refused(admin, 'PUT', TRACE_SETTINGS, 409, 'version_conflict', { version, body: value });
    await refused(admin, 'PUT', TRACE_SETTINGS, 428, 'precondition_required', { body: value });
  });

  // Only the administrator writes it, whoever else reads it.
  await unchanged('settings', {}, () =>
    each(['platform_viewer', 'org_admin', 'team_admin', 'billing_admin', 'member', 'viewer', 'bare'], (context) =>
      refused(context, 'PUT', TRACE_SETTINGS, 403, 'forbidden', { version: now.version, body: value }),
    ),
  );
  await changeTo(page, 'platform_viewer');
  const read = await openLinks(page);
  await expect(read.template).toHaveValue(faster.trace_url_template);
  await expect(read.template).toBeDisabled();
  await expect(read.setting.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  await expect(formOf(read.opener, 'open_trace')).toBeVisible();
  for (const who of ['org_admin', 'team_admin', 'billing_admin', 'member'] as const) {
    await changeTo(page, who);
    await openLens(page, TRACES);
    const title = text('pages.lens.jump_to_own_otel_backend_via_template');
    await expect(page.getByRole('link', { name: title, exact: true }), who).toHaveCount(0);
  }

  await done(admin, 'PUT', TRACE_SETTINGS, { version: now.version, body: value });
});

const MEMORY = 'memory/list_edit_delete_by_user_and_team';
const MEMORIES = '/admin/v1/memories';

/** Keeps `value` under the name `key` for whoever `secret` is of; the id of the memory. */
async function remembers(secret: string, key: string, value: string, more: Row = {}): Promise<string> {
  const { status, body } = await call(secret, '/v1/memory', { key, value, ...more });
  expect(status, JSON.stringify(body)).toBe(200);
  return body.memory_id;
}

const recalled = async (secret: string, key: string): Promise<[number, unknown]> => {
  const { status, body } = await call(secret, `/v1/memory/${key}`);
  return [status, status === 200 ? body.value : body.error.code];
};

async function openMemories(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/memory'));
  const section = await openSection(page, 'memory', 'list_edit_delete_by_user_and_team');
  await expect(section.getByRole('table')).toBeVisible();
  return section;
}

/** The ids of what the gateway lists, in the order of `idsOf`. */
const idsOfItems = (items: readonly Row[]): string[] => items.map((one) => String(one['id'])).sort();

/** Where a document that is typed is no JSON, and why. */
const JSON_FAULT = new RegExp(text('json.at').replace('{{line}}', '\\d+').replace('{{column}}', '\\d+').replace('{{what}}', '.+'));

const memoryRow = (id: string): Promise<Row> => row('memories', { id: uuid(id) });

/** What of a memory an edit of its value leaves alone. */
const kept = ({ value_ciphertext: _value, ...rest }: Row): Row => steady(rest);

proves(MEMORY, 'the_list_has_the_memories_of_whom_it_is_narrowed_to_and_no_values', async (page) => {
  test.setTimeout(180_000);
  const { org_admin, member, second_team, other_org, dual } = people();
  const mine = await makeKey(await as('member'), 'memories-mine');
  const theirs = await makeKey(await as('org_admin'), 'memories-theirs');
  const foreign = await makeKey(await as('dual'), 'memories-foreign', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
  await settled();
  for (let n = 0; n < 51; n += 1) await remembers(mine.secret, `memories-mine-${n}`, 'a value nobody is to see');
  const beside = await remembers(theirs.secret, 'memories-beside', 'a value nobody is to see', { team_id: second_team });
  await remembers(theirs.secret, 'memories-theirs', 'a value nobody is to see', { user_id: org_admin.user_id });
  const elsewhere = await remembers(foreign.secret, 'memories-foreign', 'a value nobody is to see');

  await signIn(page, people().admin);
  for (const [name, id] of [
    ['org_id', org_admin.org_id],
    ['org_id', other_org.org_id],
    ['user_id', member.user_id],
    ['user_id', org_admin.user_id],
    ['team_id', member.team_id],
    ['team_id', second_team],
  ] as const) {
    const section = await openMemories(page);
    const shown = await everyRow(section, MEMORIES, () => filterBy(section, name, id));
    const due = idsOf(await rows('memories', { [name]: uuid(id) }));
    expect(due.length, name).toBeGreaterThan(0);
    // Each of them once, on whichever page.
    expect(shown.toSorted(), `${name} ${id}`).toEqual(due);
  }
  const section = await openMemories(page);
  const { body } = await asked(page, MEMORIES, {}, () => page.reload());
  expect(new Set(body.items.map((one: Row) => one['value'] ?? null))).toEqual(new Set([null]));
  await expect(section.getByRole('table')).toBeVisible();
  expect(await page.getByRole('main').innerText()).not.toContain('a value nobody is to see');
  const all = await everyItem(await as('admin'), MEMORIES);
  expect(idsOfItems(all)).toEqual(idsOf(await rows('memories')));
  expect(new Set(all.map((one) => one.value ?? null))).toEqual(new Set([null]));

  await turnToRow(section, beside);
  const cells = await cellsOf(section.getByRole('table'), beside);
  expect(cells[text('columns.key')]).toBe('memories-beside');

  // An organization has its own, whoever they are of.
  await changeTo(page, 'org_admin');
  const own = await openMemories(page);
  const seen = await everyRow(own, MEMORIES, () => page.reload());
  expect(seen.toSorted()).toEqual(idsOf(await rows('memories', { org_id: uuid(org_admin.org_id) })));
  expect(seen).not.toContain(elsewhere);
});

proves(MEMORY, 'a_memory_that_is_changed_or_deleted_is_so_for_who_recalls_it', async (page) => {
  test.setTimeout(120_000);
  const { member } = people();
  const { secret } = await makeKey(await as('member'), 'memories-changed');
  await settled();
  const id = await remembers(secret, 'memories-changed', 'the old value', { metadata: { about: 'colours' } });
  const other = await remembers(secret, 'memories-untouched', 'another value');
  expect(await recalled(secret, 'memories-changed')).toEqual([200, 'the old value']);
  const before = await memoryRow(id);
  expect(before).toMatchObject({ key: 'memories-changed', user_id: uuid(member.user_id), team_id: uuid(member.team_id), metadata: { about: 'colours' }, version: 1 });
  expect(JSON.stringify(before)).not.toContain('the old value');

  await signIn(page, people().admin);
  let section = await openMemories(page);
  await unchanged('memories', { id: uuid(other) }, async () => {
    for (const [n, value] of ['the new value', 'the old value'].entries()) {
      const held = await memoryRow(id);
      const panel = await openRow(section, id);
      const form = formOf(panel, 'save');
      await fieldOf(form, 'body').fill(JSON.stringify({ value }));
      const { sent, status, body } = await wrote(page, `${MEMORIES}/${id}`, () => press(form, 'save'));
      expect([sent, status, body.value, body.version]).toEqual([{ value }, 200, value, n + 2]);
      const now = await memoryRow(id);
      expect(kept(now)).toEqual(kept(held));
      expect([now['version'], now['value_ciphertext'] === held['value_ciphertext']]).toEqual([n + 2, false]);
      expect(Date.parse(String(now['updated_at']))).toBeGreaterThan(Date.parse(String(held['updated_at'])));
      expect(await recalled(secret, 'memories-changed')).toEqual([200, value]);
      section = await openMemories(page);
      await expect(await openRow(section, id)).toContainText(value);
      section = await openMemories(page);
    }

    await act(section, 'delete', id);
    await expect.poll(async () => (await rows('memories', { id: uuid(id) })).length).toBe(0);
    await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
    expect(await recalled(secret, 'memories-changed')).toEqual([404, 'not_found']);
    expect(await recalled(secret, 'memories-untouched')).toEqual([200, 'another value']);
    await refused(page.request, 'GET', `${MEMORIES}/${id}`, 404, 'not_found');
  });
  const again = await remembers(secret, 'memories-changed', 'kept once more');
  expect(again).not.toBe(id);
  expect(await recalled(secret, 'memories-changed')).toEqual([200, 'kept once more']);
});

proves(MEMORY, 'a_change_that_may_not_be_leaves_the_memory_as_it_was', async (page) => {
  test.setTimeout(180_000);
  const { other_org, dual } = people();
  const admin = await as('admin');
  const { secret } = await makeKey(await as('member'), 'memories-refused');
  const theirs = await makeKey(await as('dual'), 'memories-refused-foreign', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
  await settled();
  const id = await remembers(secret, 'memories-refused', 'as it was');
  const foreign = await remembers(theirs.secret, 'memories-refused-foreign', 'as it was');
  const path = `${MEMORIES}/${id}`;

  // Somebody else was faster.
  await signIn(page, people().org_admin);
  const section = await openMemories(page);
  const form = formOf(await openRow(section, id), 'save');
  await done(admin, 'PUT', path, { version: 1, body: { value: 'by somebody faster' } });
  await fieldOf(form, 'body').fill('{"value":"too late"}');
  await unchanged('memories', {}, async () => {
    const late = await wrote(page, path, () => press(form, 'save'));
    expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
    await expect(section.getByRole('alert').filter({ hasText: text('shell.conflict') }).first()).toBeVisible();
    const sent = await sentTo(page, path, async () => {
      await fieldOf(form, 'body').fill('{"value":');
      await press(form, 'save');
      await expect(form.getByText(JSON_FAULT).first()).toBeVisible();
    });
    expect(sent).toEqual([]);

    const own = page.request;
    await refused(own, 'PUT', path, 409, 'version_conflict', { version: 1, body: { value: 'too late' } });
    await refused(own, 'PUT', path, 428, 'precondition_required', { body: { value: 'of no version' } });
    await refused(own, 'PUT', path, 400, 'invalid_request', { version: 2, body: {} });
    await refused(own, 'PUT', path, 413, 'memory_too_large', { version: 2, body: { metadata: { long: 'x'.repeat(64 * 1024) } } });
    await refused(own, 'PUT', path, 413, 'memory_too_large', { version: 2, body: { value: 'x'.repeat(1024 * 1024 + 1) } });
    for (const [method, call] of [
      ['GET', {}],
      ['PUT', { version: 1, body: { value: 'of another organization' } }],
      ['DELETE', {}],
    ] as const) {
      await refused(own, method, `${MEMORIES}/${foreign}`, 404, 'not_found', call);
      await each(['team_admin', 'member', 'viewer', 'billing_admin', 'bare'], (context) =>
        refused(context, method, path, 404, 'not_found', 'body' in call ? { ...call, version: 2 } : call),
      );
    }
    const viewer = await as('platform_viewer');
    await refused(viewer, 'PUT', path, 403, 'forbidden', { version: 2, body: { value: 'by who only reads' } });
    await refused(viewer, 'DELETE', path, 403, 'forbidden');
    // Who may not change a memory is not told what is in it either.
    expect((await done(viewer, 'GET', path)).value ?? null).toBeNull();
    await each(['team_admin', 'member', 'viewer', 'billing_admin', 'bare'], (context) => refused(context, 'GET', MEMORIES, 403, 'forbidden'));
  });
  expect(await recalled(secret, 'memories-refused')).toEqual([200, 'by somebody faster']);

  await changeTo(page, 'platform_viewer');
  const read = await openMemories(page);
  const panel = await openRow(read, id);
  await expect(panel).toContainText('memories-refused');
  await expect(formOf(panel, 'save')).toHaveCount(0);
  await expect(rowButton(read, text('kit.actions'), id)).toHaveCount(0);
  await closedTo(page, '/memory', 'team_admin', 'member', 'viewer', 'billing_admin', 'bare');

  // One that is as long as any may be is kept.
  const longest = 'x'.repeat(1024 * 1024);
  await done(admin, 'PUT', path, { version: 2, body: { value: longest } });
  expect(await recalled(secret, 'memories-refused')).toEqual([200, longest]);
});

const WORKFLOWS = 'workflows/runs_list_detail_events_messages';
const RUNS = '/admin/v1/workflows/runs';

/** Asks the gateway with `secret` to change what is at `path`. */
async function patched(secret: string, path: string, body: Row): Promise<Reply['body']> {
  const reply = await fetch(`${people().base_url}${path}`, {
    method: 'PATCH',
    headers: { authorization: `Bearer ${secret}`, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const said: Reply['body'] = await reply.json();
  expect(reply.status, JSON.stringify(said)).toBe(200);
  return said;
}

/** What the gateway answers to `body` at `path`, which it has to take. */
async function taken(secret: string, path: string, body: Row): Promise<Reply['body']> {
  const reply = await call(secret, path, body);
  expect(reply.status, JSON.stringify(reply.body)).toBe(200);
  return reply.body;
}

const recordRun = async (secret: string, workflow_type: string, more: Row = {}): Promise<string> =>
  (await taken(secret, '/v1/workflows/runs', { workflow_type, ...more })).run_id;

/** The runs the database has for `holding`, the latest first. */
const runsOf = async (holding: Row): Promise<string[]> =>
  (await rows('workflow_runs', holding))
    .toSorted((a, b) => String(b['created_at']).localeCompare(String(a['created_at'])))
    .map((one) => ulid(String(one['id'])));

async function openRuns(page: Page): Promise<{ section: Locator; runs: Locator }> {
  await page.goto(consoleUrl('/workflows'));
  const section = await openSection(page, 'workflows', 'runs_list_detail_events_messages');
  return { section, runs: blockOf(section, 'workflows/runs') };
}

/** Narrows the runs to those of one type. */
async function ofType(runs: Locator, type: string): Promise<void> {
  await filterBy(runs, 'workflow_type', type);
  await runs.getByRole('search').getByLabel(text('fields.workflow_type'), { exact: true }).press('Enter');
}

const FLOWS = { scopes: ['inference', 'workflows:write'] };

proves(WORKFLOWS, 'a_run_is_followed_from_its_start_to_its_end', async (page) => {
  test.setTimeout(180_000);
  const { org_admin } = people();
  const { secret } = await makeKey(await as('org_admin'), 'flows-followed', FLOWS);
  await settled();
  const made: Record<string, string> = {};
  for (const state of ['pending', 'running', 'paused', 'completed', 'failed']) {
    const id = await recordRun(secret, 'flows-followed', { input: { ticket: state }, metadata: { of: 'the desk' } });
    made[state] = id;
    if (state === 'paused') await taken(secret, `/v1/workflows/runs/${id}/events`, { event_type: 'hook.waiting', step_name: 'approve', data: { by: 'who approves' } });
    else if (state !== 'pending') await patched(secret, `/v1/workflows/runs/${id}`, { status: state, ...(state === 'completed' ? { output: { answer: 'all is well' } } : {}) });
  }
  const other = await recordRun(secret, 'flows-other');

  await signIn(page, people().admin);
  let { runs } = await openRuns(page);
  await expect.poll(() => idsIn(runs)).toEqual((await runsOf({})).slice(0, 50));
  await ofType(runs, 'flows-followed');
  await expect.poll(() => idsIn(runs)).toEqual(await runsOf({ workflow_type: 'flows-followed' }));
  expect(await idsIn(runs)).not.toContain(other);
  for (const [state, id] of Object.entries(made)) {
    ({ runs } = await openRuns(page));
    await filterBy(runs, 'status', state);
    const due = await runsOf({ status: state });
    expect(due).toContain(id);
    await expect.poll(() => idsIn(runs), state).toEqual(due);
    const cells = await cellsOf(runs.getByRole('table'), id);
    expect(cells[text('columns.status')], state).toBe(text(`options.status.${state}`));
    expect(Object.values(cells), state).toContain('flows-followed');
  }

  const completed = made['completed'] ?? '';
  ({ runs } = await openRuns(page));
  const { body } = await asked(page, `${RUNS}/${completed}`, {}, () => openRow(runs, completed));
  const held = await row('workflow_runs', { id: uuid(completed) });
  expect(held).toMatchObject({
    org_id: uuid(org_admin.org_id),
    team_id: uuid(org_admin.team_id),
    status: 'completed',
    input: { ticket: 'completed' },
    output: { answer: 'all is well' },
    metadata: { of: 'the desk' },
  });
  for (const name of ['workflow_type', 'status', 'input', 'output', 'metadata', 'session_id'] as const) expect(body[name], name).toEqual(held[name]);
  expect([body.created_by, body.team_id]).toEqual([held['owner_principal'], org_admin.team_id]);
  await expect(runs.getByRole('group').filter({ hasText: 'all is well' }).first()).toContainText('the desk');

  // What moves on is so on the page once it is read again.
  const moving = made['pending'] ?? '';
  await patched(secret, `/v1/workflows/runs/${moving}`, { status: 'running' });
  ({ runs } = await openRuns(page));
  await turnToRow(runs, moving);
  expect((await cellsOf(runs.getByRole('table'), moving))[text('columns.status')]).toBe(text('options.status.running'));
  // Runs are recorded by who works with them, and only read here.
  await expect(runs.getByRole('button', { name: new RegExp(`^${text('kit.actions')}`) })).toHaveCount(0);
});

proves(WORKFLOWS, 'the_events_and_the_messages_of_one_run_are_there_in_their_order', async (page) => {
  test.setTimeout(120_000);
  const { secret } = await makeKey(await as('org_admin'), 'flows-told', FLOWS);
  await settled();
  const [run, other] = [await recordRun(secret, 'flows-told'), await recordRun(secret, 'flows-told')];
  for (const [n, event_type] of ['step.started', 'step.completed', 'hook.waiting'].entries()) {
    await taken(secret, `/v1/workflows/runs/${run}/events`, { event_type, step_name: `step-${n}`, data: { n } });
  }
  for (const [role, content] of [['user', 'where is it?'], ['assistant', 'on its way'], ['user', 'thank you']] as const) {
    await taken(secret, `/v1/workflows/runs/${run}/messages`, { role, content, session_id: 'flows-session' });
  }
  await taken(secret, `/v1/workflows/runs/${other}/events`, { event_type: 'step.started', step_name: 'of-another-run' });
  await taken(secret, `/v1/workflows/runs/${other}/messages`, { role: 'user', content: 'of another run' });

  await signIn(page, people().admin);
  const { section } = await openRuns(page);
  // One choice shows both.
  const [events, messages] = await Promise.all([
    asked(page, `${RUNS}/${run}/events`, {}, () => choose(section, text('objects.workflow_run'), run)),
    asked(page, `${RUNS}/${run}/messages`, {}, () => Promise.resolve()),
  ]);
  const worded: Record<string, string> = { user: 'User', assistant: 'Assistant' };
  for (const [table, name, body, columns] of [
    ['workflow_events', 'events', events.body, ['event_type', 'step_name']],
    ['workflow_messages', 'messages', messages.body, ['role', 'content']],
  ] as const) {
    const held = (await rows(table, { run_id: uuid(run) })).toSorted((a, b) => Number(a['sequence_number']) - Number(b['sequence_number']));
    expect(held, name).toHaveLength(3);
    const block = blockOf(section, `workflows/runs/{id}/${name}`);
    const id = name === 'events' ? 'event_id' : 'message_id';
    expect(body.data.map((one: Row) => [one[id], one['sequence_number'], ...columns.map((column) => one[column])])).toEqual(
      held.map((one) => [ulid(String(one['id'])), one['sequence_number'], ...columns.map((column) => one[column])]),
    );
    const shown = async () => {
      const cells = await tableFigures(block.getByRole('table'), []);
      const lines: string[][] = [];
      // As many cells for each row as the table has columns.
      const wide = new Set(cells.map(({ column }) => column)).size;
      for (let at = 0; at < cells.length; at += wide) lines.push(cells.slice(at, at + wide).map(({ value }) => value));
      return lines;
    };
    await expect.poll(async () => (await shown()).length).toBe(3);
    for (const [n, line] of (await shown()).entries()) {
      const due = columns.map((column) => (column === 'role' ? worded[String(held[n]?.[column])] : String(held[n]?.[column])));
      expect(line, name).toEqual(expect.arrayContaining([String(held[n]?.['sequence_number']), ...due]));
    }
    await expect(block).not.toContainText('another run');
    await expect(block).not.toContainText('of-another-run');
  }
});

proves(WORKFLOWS, 'each_reader_has_the_runs_of_what_they_may_read', async (page) => {
  test.setTimeout(240_000);
  const { org_admin, team_admin, second_team, other_org } = people();
  const admin = await as('admin');
  const ours = await makeKey(await as('org_admin'), 'flows-ours', FLOWS);
  const beside = await makeKey(await as('org_admin'), 'flows-beside', { team_id: second_team, ...FLOWS });
  // Nobody here administers the other organization: a service account of it records the run.
  const account = await done(admin, 'POST', '/admin/v1/service-accounts', { body: { team_id: other_org.team_id, name: 'flows-theirs', role: 'member' } });
  const theirs = await makeKey(admin, 'flows-theirs', { team_id: other_org.team_id, owner: { service_account_id: account.id }, ...FLOWS });
  const reads = await makeKey(await as('member'), 'flows-member');
  await settled();
  const [own, second, foreign] = [
    await recordRun(ours.secret, 'flows-ours'),
    await recordRun(beside.secret, 'flows-beside'),
    await recordRun(theirs.secret, 'flows-theirs'),
  ];
  for (const [who, holding] of [
    ['admin', {}],
    ['platform_viewer', {}],
    ['org_admin', { org_id: uuid(org_admin.org_id) }],
    ['team_admin', { team_id: uuid(team_admin.team_id) }],
  ] as const) {
    await changeTo(page, who);
    const { runs } = await openRuns(page);
    await expect.poll(() => idsIn(runs), who).toEqual((await runsOf(holding)).slice(0, 50));
    const seen = await idsIn(runs);
    expect([seen.includes(own), seen.includes(second), seen.includes(foreign)], who).toEqual([true, who !== 'team_admin', !('org_id' in holding || 'team_id' in holding)]);
  }
  // A member recorded none of them.
  await changeTo(page, 'member');
  const { runs } = await openRuns(page);
  await expect(runs.getByRole('table')).toContainText(text('table.empty'));
  await each(['member'], (context) => refused(context, 'GET', `${RUNS}/${own}`, 404, 'not_found'));
  await each(['org_admin'], async (context) => {
    for (const path of ['', '/events', '/messages']) await refused(context, 'GET', `${RUNS}/${foreign}${path}`, 404, 'not_found');
    await refused(context, 'GET', `${RUNS}?limit=0`, 400, 'invalid_request');
    await refused(context, 'GET', `${RUNS}?limit=251`, 400, 'invalid_request');
    await done(context, 'GET', `${RUNS}?limit=250`);
  });
  await each(['viewer', 'billing_admin', 'bare'], async (context) => {
    for (const path of ['', `/${own}`]) await refused(context, 'GET', `${RUNS}${path}`, 403, 'forbidden');
  });
  await unchanged('workflow_runs', {}, async () => {
    const unscoped = await makeKey(await as('org_admin'), 'flows-unscoped');
    await settled();
    for (const { secret } of [reads, unscoped]) {
      const reply = await call(secret, '/v1/workflows/runs', { workflow_type: 'flows-refused' });
      expect([reply.status, reply.body.error.code]).toEqual([403, 'forbidden']);
    }
  });
  for (const who of ['viewer', 'billing_admin', 'bare'] as const) {
    await changeTo(page, who);
    await page.goto(consoleUrl('/workflows'));
    await expect(page.getByRole('main').getByRole('alert').first()).toBeVisible();
    await lacking('D60', ABSENT, () =>
      expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible({ timeout: 3_000 }),
    );
  }
});

proves(WORKFLOWS, 'the_runs_and_events_beyond_the_first_page_can_be_reached', async (page) => {
  test.setTimeout(240_000);
  const { secret } = await makeKey(await as('org_admin'), 'flows-many', FLOWS);
  await settled();
  let run = '';
  for (let n = 0; n < 51; n += 1) run = await recordRun(secret, 'flows-many');
  for (let n = 0; n < 101; n += 1) await taken(secret, `/v1/workflows/runs/${run}/events`, { event_type: 'step.started', step_name: `step-${n}` });
  expect(await rows('workflow_runs', { workflow_type: 'flows-many' })).toHaveLength(51);
  expect(await rows('workflow_events', { run_id: uuid(run) })).toHaveLength(101);
  await signIn(page, people().admin);
  const { section, runs } = await openRuns(page);
  await ofType(runs, 'flows-many');
  await expect.poll(async () => (await idsIn(runs))[0]).toBe(run);
  const events = blockOf(section, 'workflows/runs/{id}/events');
  await choose(section, text('objects.workflow_run'), run);
  await expect(events.getByRole('table')).toContainText('step-0');
  for (const place of [runs, events]) {
    const next = place.getByRole('button', { name: text('kit.nextPage'), exact: true });
    await lacking('D82', /Received: +disabled/, () => expect(next).toBeEnabled({ timeout: 3_000 }));
  }
});

const COMPARE = 'playground/chat_compare_agent_builder_compliance_systemone';

const partOf = (section: Locator, name: string): Locator =>
  section.getByRole('region', { name: text(`pages.playground.${name}`), exact: true });

/** The conversation on one side of the comparison. */
const sideOf = (section: Locator, side: 'left' | 'right'): Locator =>
  section.getByRole('group', { name: text(`pages.playground.${side}`), exact: true });

/** The section of the playground that `fn` is, opened anew, and the key the page has been given. */
async function openPlayground(page: Page, fn: string): Promise<{ section: Locator; key: { id: string; secret: string } }> {
  const key = await keyOfOpened(page, '/playground');
  return { section: await openSection(page, 'playground', fn.replace('playground/', '')), key };
}

/** Sends `body` to `path` with the form of `part`. */
async function asksWith(part: Locator, path: string, body: string): Promise<Locator> {
  const form = formOf(part, 'send');
  await fieldOf(form, 'endpoint').selectOption(path);
  await fieldOf(form, 'body').fill(body);
  await press(form, 'send');
  return form;
}

/** The reply the page shows to `body`. */
async function replyTo(part: Locator, path: string, body: Row): Promise<Row> {
  const shown = (await asksWith(part, path, JSON.stringify(body))).locator('pre.json:not([aria-hidden])');
  await expect(shown).toBeVisible({ timeout: 30_000 });
  return JSON.parse(await shown.innerText()) as Row;
}

/** Puts a price of its own on a model no catalog knows; what takes it back. */
async function priced(admin: APIRequestContext, name: string, price: Row): Promise<() => Promise<void>> {
  const key = `openai/${name}`;
  await done(admin, 'POST', '/admin/v1/price-overrides', { body: { key, price } });
  return async () => {
    await done(admin, 'DELETE', `/admin/v1/price-overrides/${encodeURIComponent(key)}`);
  };
}

/** What `key` has paid for all it did. */
const paidBy = async (key: string): Promise<number> => money(sum(await rows('spend_events', { key_id: uuid(key) }), 'cost'));

proves(COMPARE, 'each_conversation_goes_to_its_own_model_and_knows_nothing_of_the_other', async (page) => {
  const admin = await as('admin');
  const [one, two] = [
    await makeModel(admin, 'compared-left', await standIn(streamed('left one'), streamed('left two'))),
    await makeModel(admin, 'compared-right', await standIn(streamed('right one')), { upstream_model: 'gpt-4.1-mini' }),
  ];
  await settled();
  await signIn(page, people().org_admin);
  const { section, key } = await openPlayground(page, COMPARE);
  const [left, right] = [sideOf(section, 'left'), sideOf(section, 'right')];
  await fieldOf(left, 'model').selectOption(one.name);
  await fieldOf(right, 'model').selectOption(two.name);
  await say(left, 'the same question');
  await say(right, 'the same question');
  await hears(left, 'You the same question', 'Model left one');
  await hears(right, 'You the same question', 'Model right one');
  await say(left, 'and then?');
  await hears(left, 'You the same question', 'Model left one', 'You and then?', 'Model left two');
  await hears(right, 'You the same question', 'Model right one');

  const first = { role: 'user', content: 'the same question' };
  const heard = async (provider: StandIn) => (await provider.asked()).map((asked) => [documentOf(asked)['model'], messagesOf(asked)]);
  expect(await heard(one.provider)).toEqual([
    ['gpt-4o', [first]],
    ['gpt-4o', [first, { role: 'assistant', content: 'left one' }, { role: 'user', content: 'and then?' }]],
  ]);
  expect(await heard(two.provider)).toEqual([['gpt-4.1-mini', [first]]]);
  const logs = await logsOf(key.id, 'chat', 3);
  expect(logs.map((log) => [log['requested_model'], log['http_status']]).sort()).toEqual([
    [one.name, 200],
    [one.name, 200],
    [two.name, 200],
  ]);
  // 1000 tokens read and 100 written: twice 0.0035 for gpt-4o, once 0.0004 + 0.00016 for gpt-4.1-mini.
  expect(money(sum(await booked(key.id, 3), 'cost'))).toBe(0.00756);
});

proves(COMPARE, 'decisions_are_those_of_the_model_and_the_checks_go_by_what_they_are_told', async (page) => {
  const admin = await as('admin');
  const name = 'decides';
  const model = await makeModel(
    admin,
    name,
    await standIn({
      json: {
        model: name,
        answers: [{ type: 'predicate', name: 'urgent', probability: 0.25 }],
        usage: { input_tokens: 1000, output_tokens: 10, total_tokens: 1010 },
      },
    }),
    { upstream_model: name },
  );
  const free = await priced(admin, name, { input_cost_per_token: 0.000002, output_cost_per_token: 0 });
  const read = { model: 'clairic', answers: { total: { type: 'number', value: 12.5 } }, truncated: false, usage: { input_tokens: 1000, output_tokens: 6 } };
  const extracts = await standIn({ json: { result: read, success: true, errors: [], messages: [] } });
  const reader = await madeFor(admin, 'reads-forms', extracts, 'clairic', 'cloudflare');
  await settled();
  await signIn(page, people().org_admin);
  const { section, key } = await openPlayground(page, COMPARE);
  const part = partOf(section, 'decisions');
  const instructions = 'Is it urgent?';
  const decisions = { model: name, input: 'the ticket', questions: [{ type: 'predicate', name: 'urgent', instructions }] };
  const systemone = { model: name, state: 'the ticket', questions: { urgent: { type: 'noul', instructions } } };
  // Both are answered in the words they were asked in, by a provider that knows the first of them alone.
  for (const [path, body, answers] of [
    ['/v1/decisions', decisions, [{ type: 'predicate', name: 'urgent', probability: 0.25 }]],
    ['/v1/systemone', systemone, { urgent: { type: 'noul', noul: 0.25 } }],
  ] as const) {
    expect(await replyTo(part, path, body), path).toMatchObject({ answers });
  }
  const decided = await model.provider.asked();
  expect(decided.map((one) => `${one.method} ${one.path}`)).toEqual(['POST /v1/decisions', 'POST /v1/decisions']);
  for (const one of decided) expect(documentOf(one)).toMatchObject({ model: name, questions: [{ type: 'predicate', instructions }] });
  // The page has no form for the third route, which reads the fields of a document.
  const fields = { total: { type: 'number' } };
  const extracted = await call(key.secret, '/v1/extraction', { model: reader.name, state: 'invoice total 12.5', fields });
  expect([extracted.status, extracted.body.answers]).toEqual([200, { total: { type: 'number', value: 12.5 } }]);
  expect((await reader.provider.asked()).map((one) => one.path)).toEqual([expect.stringMatching(/\/clairic$/)]);
  // 1000 tokens read: twice at 0.000002, once at 0.0000001.
  expect(money(sum(await booked(key.id, 3), 'cost'))).toBe(0.0041);

  const told = {
    request_id: 'req-1',
    user_id: 'user-1',
    model: 'gpt-4o',
    timestamp: '2026-12-01T10:00:00Z',
    guardrail_information: [
      { guardrail_name: 'names', guardrail_mode: 'pre_call', guardrail_status: 'success' },
      { guardrail_name: 'words', guardrail_mode: 'post_call', guardrail_status: 'success' },
      { guardrail_name: 'idle', guardrail_mode: 'pre_call', guardrail_status: 'not_run' },
    ],
  };
  const bare = { request_id: 'req-2' };
  const checks: [path: string, body: Row, regulation: string, compliant: boolean, details: string[]][] = [
    [
      '/compliance/eu-ai-act',
      told,
      'EU AI Act',
      true,
      ['2 guardrail(s) applied', '1 pre-call guardrail(s) screened content', 'All required audit fields present'],
    ],
    [
      '/compliance/eu-ai-act',
      bare,
      'EU AI Act',
      false,
      ['No guardrails applied', 'No pre-call screening applied', 'Missing: user_id, model, timestamp, guardrail_results'],
    ],
    [
      '/compliance/gdpr',
      told,
      'GDPR',
      true,
      ['1 pre-call guardrail(s) protect data', 'No sensitive data detected', 'All required audit fields present'],
    ],
  ];
  for (const [path, body, regulation, compliant, details] of checks) {
    const report = await replyTo(part, path, body);
    expect(report).toMatchObject({ regulation, compliant });
    expect((report['checks'] as Row[]).map(({ detail }) => detail)).toEqual(details);
    const direct = await call(key.secret, path, body);
    expect([direct.status, direct.body]).toEqual([200, report]);
  }

  // What is no request is refused, and what the page says is what the gateway answers.
  const sent: string[] = [];
  page.on('request', (request) => sent.push(new URL(request.url()).pathname));
  const broken = await asksWith(part, '/v1/decisions', '{"model": }');
  await expect(broken.getByText(JSON_FAULT)).toBeVisible();
  await expect(broken.locator('pre.json:not([aria-hidden])')).toHaveCount(0);
  expect(sent).not.toContain('/v1/decisions');
  const unheard: [path: string, body: Row, status: number][] = [
    ['/v1/decisions', { ...decisions, questions: [] }, 400],
    ['/v1/systemone', { ...systemone, model: 'no-such-model' }, 404],
  ];
  for (const [path, body, status] of unheard) expect((await call(key.secret, path, body)).status, path).toBe(status);
  const refusal = await call(key.secret, '/compliance/gdpr', {});
  expect(refusal.status).toBe(400);
  await expect((await asksWith(part, '/compliance/gdpr', '{}')).getByRole('alert')).toContainText(refusal.body.error.code);
  expect(await model.provider.asked()).toEqual(decided);
  expect(await paidBy(key.id)).toBe(0.0041);
  await free();
});

const AGENTS = '/admin/v1/agents';
const NOTHING = '0'.repeat(26);

/** Fills in the form that builds an agent and saves it. */
async function builds(page: Page, part: Locator, name: string, model: string, prompt: string, ...servers: string[]): Promise<{ status: number; body: Row }> {
  const form = formOf(part, 'save');
  await fieldOf(form, 'name').fill(name);
  await fieldOf(form, 'model').selectOption(model);
  await fieldOf(form, 'system_prompt').fill(prompt);
  for (const server of servers) await serverBox(form, server).check();
  const { status, body } = await wrote(page, AGENTS, () => press(form, 'save'));
  return { status, body };
}

/** Says `words` to the agent that was built last. */
async function tellsAgent(part: Locator, words: string): Promise<void> {
  const form = formOf(part, 'send');
  await fieldOf(form, 'message').fill(words);
  await press(form, 'send');
}

const askAgent = (secret: string, name: string): Promise<Reply> =>
  call(secret, '/v1/chat/completions', { model: `a2a/${name}`, messages: [{ role: 'user', content: 'hello' }] });

proves(COMPARE, 'an_agent_answers_from_when_it_is_built_until_it_is_switched_off_or_deleted', async (page) => {
  test.setTimeout(180_000);
  const { org_admin } = people();
  const admin = await as('admin');
  const server = await makeServer(admin, 'built_with');
  const model = await makeModel(admin, 'thinks-for-agents', await standIn(chatAnswer('pleased to meet you')));
  await settled();
  await signIn(page, org_admin);
  const { section, key } = await openPlayground(page, COMPARE);
  const part = partOf(section, 'agent_builder');
  expect((await askAgent(key.secret, 'built-here')).status).toBe(404);
  expect(await model.provider.asked()).toEqual([]);

  const { status, body } = await builds(page, part, 'built-here', model.name, 'Answer in one line.', 'built_with');
  expect(status).toBe(201);
  const id = String(body['id']);
  expect(await row('agents', { id: uuid(id) })).toMatchObject({
    name: 'built-here',
    backend_kind: 'model_group',
    model_group_id: uuid(model.group),
    system_prompt: 'Answer in one line.',
    mcp_tools: [{ server_id: server.id, auto_execute: true }],
    owner_org: uuid(org_admin.org_id),
    owner_team: uuid(org_admin.team_id),
    owner_user: uuid(org_admin.user_id),
    enabled: true,
    deleted_at: null,
  });
  await expect(part.getByRole('status')).toContainText(text('pages.playground.agent_saved').replace('{{model}}', 'a2a/built-here'));
  await settled();

  const reply = part.locator('pre');
  await tellsAgent(part, 'who are you?');
  await expect(reply).toHaveText('pleased to meet you');
  const [met] = await model.provider.asked();
  expect(messagesOf(met)).toEqual([
    { role: 'system', content: 'Answer in one line.' },
    { role: 'user', content: 'who are you?' },
  ]);
  const offered = toolsOf(met);
  expect(offered).toHaveLength(2);
  const echo = offered.find((tool) => tool.endsWith('echo')) ?? '';
  expect(echo).not.toBe('');
  // The gateway runs the tool itself: the page only sees what the model makes of it.
  const before = (await server.asked()).length;
  await model.provider.answers(asksFor(echo, 'from the agent'), chatAnswer('done with the tool'));
  await tellsAgent(part, 'use what you have');
  await expect(reply).toHaveText('done with the tool');
  expect((await server.asked()).length).toBeGreaterThan(before);
  const used = messagesOf((await model.provider.asked()).at(-1)).at(-1);
  expect(used).toMatchObject({ role: 'tool', tool_call_id: 'call_1' });
  expect(JSON.stringify(used?.['content'])).toContain('from the agent');
  // Three answers of the model, each 0.0035, are paid for by whoever talks to the agent.
  await expect.poll(() => paidBy(key.id), { timeout: 30_000 }).toBe(0.0105);

  const path = `${AGENTS}/${id}`;
  for (const [enabled, due] of [
    [false, 404],
    [true, 200],
  ] as const) {
    const { version, name, card, backend_kind, definition } = await done(page.request, 'GET', path);
    await done(page.request, 'PUT', path, { version, body: { name, card, backend_kind, definition, enabled } });
    expect((await row('agents', { id: uuid(id) }))['enabled']).toBe(enabled);
    await settled();
    await expect.poll(async () => (await askAgent(key.secret, 'built-here')).status, { timeout: 30_000 }).toBe(due);
  }
  await done(page.request, 'DELETE', path);
  expect((await row('agents', { id: uuid(id) }))['deleted_at']).not.toBeNull();
  await settled();
  await expect.poll(async () => (await askAgent(key.secret, 'built-here')).status, { timeout: 30_000 }).toBe(404);
  const { code } = (await askAgent(key.secret, 'built-here')).body.error;
  const asked = (await model.provider.asked()).length;
  await tellsAgent(part, 'still there?');
  await expect(part.getByRole('alert')).toContainText(code);
  await expect(reply).toHaveCount(0);
  expect(await model.provider.asked()).toHaveLength(asked);
  await done(admin, 'DELETE', `${MCP_SERVERS}/${server.id}`);
});

proves(COMPARE, 'an_agent_that_may_not_be_is_refused_and_a_member_builds_only_their_own', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, member, other_org } = people();
  const admin = await as('admin');
  const model = await makeModel(admin, 'thinks-for-few', await standIn(chatAnswer('only for you')));
  await settled();
  const definition = { model_group: model.name, owner_team_id: org_admin.team_id };
  const agent = (name: string, more: Row): Row => ({
    name,
    card: { name, description: name },
    backend_kind: 'model_group',
    definition: { ...definition, ...more },
  });
  const own = await as('org_admin');
  await done(own, 'POST', AGENTS, { body: agent('built-once', { owner_user_id: org_admin.user_id }) });

  await signIn(page, org_admin);
  const { section } = await openPlayground(page, COMPARE);
  const part = partOf(section, 'agent_builder');
  await unchanged('agents', {}, async () => {
    const again = await builds(page, part, 'built-once', model.name, '');
    expect([again.status, (again.body['error'] as Row)['code']]).toEqual([409, 'duplicate']);
    // The name is taken; nothing was changed by somebody else meanwhile.
    await expect(part.getByRole('alert')).toBeVisible();
    await lacking('D55', /Received: +[1-9]/, () =>
      expect(part.getByRole('alert').filter({ hasText: text('shell.conflict') })).toHaveCount(0, { timeout: 3_000 }),
    );
    await expect(part.getByRole('status')).toHaveCount(0);
    await fieldOf(formOf(part, 'save'), 'name').fill(' ');
    await expect(formOf(part, 'save').getByRole('button', { name: text('actions.save'), exact: true })).toBeDisabled();

    await refused(own, 'POST', AGENTS, 422, 'invalid_reference', { body: agent('built-of-nothing', { model_group: 'no-such-model' }) });
    await refused(own, 'POST', AGENTS, 422, 'invalid_reference', { body: agent('built-with-nothing', { mcp_tools: [{ server_id: NOTHING }] }) });
    await refused(admin, 'POST', AGENTS, 422, 'invalid_reference', {
      body: { ...agent('built-for-others', { owner_team_id: other_org.team_id }), owner_org_id: org_admin.org_id },
    });
    await refused(own, 'POST', AGENTS, 400, 'invalid_request', { body: agent('built-badly', { model_group: undefined }) });
    // Nobody builds one in the name of somebody else, and a member builds none for the whole team.
    await refused(own, 'POST', AGENTS, 403, 'forbidden', { body: agent('built-as-another', { owner_user_id: member.user_id }) });
    await each(['member', 'viewer', 'platform_viewer', 'billing_admin', 'bare'], (context) =>
      refused(context, 'POST', AGENTS, 403, 'forbidden', { body: agent('built-by-nobody', {}) }),
    );
  });

  await changeTo(page, 'member');
  const opened = await openPlayground(page, COMPARE);
  const mine = partOf(opened.section, 'agent_builder');
  const { status, body } = await builds(page, mine, 'built-by-a-member', model.name, '');
  expect(status).toBe(201);
  expect(await row('agents', { id: uuid(String(body['id'])) })).toMatchObject({
    system_prompt: null,
    mcp_tools: [],
    owner_team: uuid(member.team_id),
    owner_user: uuid(member.user_id),
  });
  await settled();
  await tellsAgent(mine, 'hello');
  await expect(mine.locator('pre')).toHaveText('only for you');
  expect(messagesOf((await model.provider.asked())[0])).toEqual([{ role: 'user', content: 'hello' }]);
  // It is nobody else's, not even in the same team.
  const beside = await makeKey(own, 'built-beside');
  await settled();
  expect((await askAgent(beside.secret, 'built-by-a-member')).status).toBe(404);
  expect(await model.provider.asked()).toHaveLength(1);
});

const MATRIX = 'playground/endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime';

/** A reply without what each call is given anew: ids and times. */
const plain = (reply: unknown): unknown =>
  JSON.parse(JSON.stringify(reply, (name, held: unknown) => (['id', 'created', 'created_at', 'completed_at'].includes(name) ? undefined : held)));

/** The endpoints of the page: what is sent beside the model, what the provider answers, and what one request costs. */
interface Endpoint {
  path: string;
  family: string;
  upstream: string;
  provider?: string;
  sent: Row;
  answer: Answer;
  holds: Row;
  cost: number;
}

const SAID = 'a few words';
const SOUND = 'not much of a sound';
const ANTHROPIC_ANSWER: Answer = {
  json: {
    id: 'msg_1',
    type: 'message',
    role: 'assistant',
    model: 'claude-haiku-4-5',
    content: [{ type: 'text', text: 'from the messages' }],
    stop_reason: 'end_turn',
    stop_sequence: null,
    usage: { input_tokens: 1000, output_tokens: 100 },
  },
};
const ENDPOINTS: Endpoint[] = [
  {
    path: '/v1/chat/completions',
    family: 'chat',
    upstream: 'gpt-4o',
    sent: { messages: [{ role: 'user', content: SAID }] },
    answer: chatAnswer('from the chat'),
    holds: { choices: [{ message: { role: 'assistant', content: 'from the chat' }, finish_reason: 'stop' }], usage: USAGE },
    cost: CHAT_COSTS,
  },
  {
    path: '/v1/responses',
    family: 'responses',
    upstream: 'gpt-4o',
    sent: { input: SAID },
    answer: {
      json: {
        id: 'resp_1',
        object: 'response',
        created_at: 1,
        status: 'completed',
        model: 'gpt-4o',
        output: [
          {
            type: 'message',
            id: 'msg_1',
            status: 'completed',
            role: 'assistant',
            content: [{ type: 'output_text', text: 'from the responses', annotations: [] }],
          },
        ],
        parallel_tool_calls: true,
        tool_choice: 'auto',
        tools: [],
        usage: {
          input_tokens: 1000,
          input_tokens_details: { cached_tokens: 0 },
          output_tokens: 100,
          output_tokens_details: { reasoning_tokens: 0 },
          total_tokens: 1100,
        },
      },
    },
    holds: { status: 'completed', output: [{ content: [{ type: 'output_text', text: 'from the responses' }] }] },
    cost: CHAT_COSTS,
  },
  {
    path: '/v1/messages',
    family: 'messages',
    upstream: 'claude-haiku-4-5',
    provider: 'anthropic',
    sent: { max_tokens: 64, messages: [{ role: 'user', content: SAID }] },
    answer: ANTHROPIC_ANSWER,
    holds: { type: 'message', content: [{ type: 'text', text: 'from the messages' }], usage: { input_tokens: 1000, output_tokens: 100 } },
    // 1000 at 0.000001 and 100 at 0.000005.
    cost: 0.0015,
  },
  {
    path: '/v1/embeddings',
    family: 'embeddings',
    upstream: 'text-embedding-3-small',
    sent: { input: SAID },
    answer: {
      json: {
        object: 'list',
        data: [{ object: 'embedding', index: 0, embedding: [0.5, -0.25] }],
        model: 'text-embedding-3-small',
        usage: { prompt_tokens: 1000, total_tokens: 1000 },
      },
    },
    holds: { data: [{ index: 0, embedding: [0.5, -0.25] }] },
    // 1000 at 0.00000002.
    cost: 0.00002,
  },
  {
    path: '/v1/images/generations',
    // The log has no family of its own for pictures and speech.
    family: 'other',
    upstream: 'endpoint-paints',
    sent: { prompt: SAID },
    answer: { json: { created: 1, data: [{ b64_json: 'cGljdHVyZQ==' }] } },
    holds: { data: [{ b64_json: 'cGljdHVyZQ==' }] },
    // One picture at the price the case gives it.
    cost: 0.04,
  },
  {
    path: '/v1/audio/speech',
    family: 'other',
    upstream: 'tts-1-1106',
    sent: { input: SAID, voice: 'alloy' },
    answer: { text: SOUND, content_type: 'audio/mpeg' },
    holds: {},
    // 11 characters at 0.000015.
    cost: 0.000165,
  },
];

const madeFor = (admin: APIRequestContext, name: string, provider: StandIn, upstream_model: string, kind?: string): ReturnType<typeof makeModel> =>
  makeModel(admin, name, provider, {
    upstream_model,
    ...(kind === undefined ? {} : { provider: kind, endpoint: { kind: 'url', base_url: provider.url } }),
  });

proves(MATRIX, 'each_endpoint_reaches_its_provider_and_is_paid_for_at_its_price', async (page) => {
  test.setTimeout(240_000);
  const admin = await as('admin');
  const models: Awaited<ReturnType<typeof makeModel>>[] = [];
  for (const [n, { answer, upstream, provider }] of ENDPOINTS.entries()) {
    models.push(await madeFor(admin, `endpoint-${n}`, await standIn(answer), upstream, provider));
  }
  const free = await priced(admin, 'endpoint-paints', { output_cost_per_image: 0.04 });
  const byToken = await makeModel(admin, 'endpoint-by-the-token', await standIn(), { upstream_model: 'gpt-image-2' });
  await settled();
  await signIn(page, people().org_admin);
  const { section, key } = await openPlayground(page, MATRIX);
  const part = partOf(section, 'endpoint');
  const offered = fieldOf(formOf(part, 'send'), 'endpoint').locator('option');
  expect(await offered.evaluateAll((options) => options.map((option) => option.textContent))).toEqual(ENDPOINTS.map(({ path }) => path));

  let requests = 0;
  let due = 0;
  for (const [n, { path, family, upstream, sent, holds, cost }] of ENDPOINTS.entries()) {
    const model = models[n];
    if (model === undefined) throw new Error(`no model for ${path}`);
    await test.step(path, async () => {
      const body = { model: model.name, ...sent };
      const speaks = path === '/v1/audio/speech';
      if (speaks) {
        const form = await asksWith(part, path, JSON.stringify(body));
        const said = text('pages.playground.endpoint_binary').replace('{{type}}', 'audio/mpeg').replace('{{bytes}}', String(SOUND.length));
        await expect(form.getByRole('status')).toHaveText(said);
      } else {
        const shown = await replyTo(part, path, body);
        expect(shown).toMatchObject(holds);
        expect(await model.provider.asked()).toHaveLength(1);
        const direct = await call(key.secret, path, body);
        expect(direct.status).toBe(200);
        expect(plain(shown)).toEqual(plain(direct.body));
      }
      const times = speaks ? 1 : 2;
      const asked = await model.provider.asked();
      expect(asked.map((one) => `${one.method} ${one.path}`)).toEqual(Array.from({ length: times }, () => `POST ${path}`));
      expect(documentOf(asked[0])['model']).toBe(upstream);
      expect(asked[0]?.text).toContain(SAID);
      const holding = { key_id: uuid(key.id), requested_model: model.name };
      await expect.poll(async () => (await rows('request_logs', holding)).length, { timeout: 30_000 }).toBe(times);
      const logs = await rows('request_logs', holding);
      for (const log of logs) expect(log).toMatchObject({ route_family: family, http_status: 200, outcome: 'success' });
      const ids = logs.map((log) => uuid(String(log['request_id']).replace('req_', '')));
      const costs = async () => (await rows('spend_events', { key_id: uuid(key.id) })).filter((one) => ids.includes(String(one['request_id']))).map((one) => money(one['cost']));
      await expect.poll(costs, { timeout: 30_000 }).toEqual(Array.from({ length: times }, () => cost));
      requests += times;
      due += times * cost;
    });
  }
  expect(money(sum(await booked(key.id, requests), 'cost'))).toBe(money(due));
  // The catalog has a price for what this one paints, by the token: 50 read at 0.000005, 1000 painted at 0.00003.
  await byToken.provider.answers({
    json: {
      created: 1,
      data: [{ b64_json: 'cGljdHVyZQ==' }],
      usage: { input_tokens: 50, input_tokens_details: { text_tokens: 50, image_tokens: 0 }, output_tokens: 1000, total_tokens: 1050 },
    },
  });
  const painted = await call(key.secret, '/v1/images/generations', { model: byToken.name, prompt: SAID });
  expect([painted.status, painted.body.error?.code]).toEqual([200, undefined]);
  expect(money(sum(await booked(key.id, requests + 1), 'cost'))).toBe(money(due + 0.03025));
  await free();
});

proves(MATRIX, 'a_request_that_goes_wrong_is_told_and_no_answer_is_paid_for', async (page) => {
  const admin = await as('admin');
  const failing = await makeModel(admin, 'endpoint-failing', await standIn(FAILS));
  await forgives(admin, failing.group);
  const other = await madeFor(admin, 'endpoint-of-another-kind', await standIn(ANTHROPIC_ANSWER), 'claude-haiku-4-5', 'anthropic');
  await settled();
  await signIn(page, people().org_admin);
  const { section, key } = await openPlayground(page, MATRIX);
  const part = partOf(section, 'endpoint');
  const sent: string[] = [];
  page.on('request', (request) => sent.push(new URL(request.url()).pathname));
  const broken = await asksWith(part, '/v1/chat/completions', '{"model": }');
  await expect(broken.getByText(JSON_FAULT)).toBeVisible();
  expect(sent.filter((path) => path.startsWith('/v1/'))).toEqual([]);

  const messages = [{ role: 'user', content: SAID }];
  const wrong: [path: string, body: Row][] = [
    ['/v1/chat/completions', { model: failing.name, messages }],
    ['/v1/embeddings', { model: other.name, input: SAID }],
    ['/v1/chat/completions', { model: 'no-such-model', messages }],
    ['/v1/chat/completions', { model: failing.name }],
  ];
  for (const [path, body] of wrong) {
    const refusal = await call(key.secret, path, body);
    expect(refusal.status, `${path} ${String(body['model'])}`).toBeGreaterThanOrEqual(400);
    const form = await asksWith(part, path, JSON.stringify(body));
    await expect(form.getByRole('alert')).toContainText(refusal.body.error.code);
    await expect(form.getByRole('alert')).toContainText(refusal.body.error.message);
    await expect(form.locator('pre.json:not([aria-hidden])')).toHaveCount(0);
  }
  expect((await call(key.secret, '/v1/chat/completions', { model: 'no-such-model', messages })).status).toBe(404);
  // Neither the kind of model that has no embeddings nor a chat without messages reached a provider.
  expect(await other.provider.asked()).toEqual([]);
  const asked = await failing.provider.asked();
  // One request of the test and one of the page.
  const requests = 2;
  expect(asked.map(messagesOf)).toEqual(Array.from({ length: requests * TRIES }, () => messages));
  // The log is written a while after the answer.
  const holding = { key_id: uuid(key.id), requested_model: failing.name, outcome: 'upstream_error' };
  await expect.poll(async () => (await rows('request_logs', holding)).length, { timeout: 30_000 }).toBe(requests);
  const [failed] = await rows('request_logs', holding);
  expect(failed?.['route_family']).toBe('chat');
  expect(failed).toMatchObject({ upstream_status: 500 });
  await paysForFailures(key.id, asked.length);
  const { org_admin } = people();
  await each(['bare'], (context) => refused(context, 'POST', MINTS, 403, 'forbidden', { body: { team_id: org_admin.team_id } }));
});

proves(MATRIX, 'a_realtime_session_is_opened_and_closed_and_its_key_is_not_in_the_address', async (page) => {
  test.setTimeout(120_000);
  const admin = await as('admin');
  // The page is connected while the provider has not answered yet; that it then refuses ends the session.
  const late: Answer = { ...FAILS, delay_ms: 4_000 };
  // Without a limit of its own for one answer no session is admitted (design, line 4076).
  const speaks = { upstream_model: 'gpt-realtime', params: { max_response_output_tokens: 1000 } };
  const [refusing, left] = [
    await makeModel(admin, 'realtime-refusing', await standIn(late), speaks),
    await makeModel(admin, 'realtime-left', await standIn(late), speaks),
  ];
  await settled();
  const addresses: string[] = [];
  const frames: string[] = [];
  page.on('websocket', (socket) => {
    if (new URL(socket.url()).pathname !== '/v1/realtime') return;
    addresses.push(socket.url());
    socket.on('framesent', ({ payload }) => frames.push(String(payload)));
  });
  await signIn(page, people().org_admin);
  const { section, key } = await openPlayground(page, MATRIX);
  const part = partOf(section, 'realtime');
  const status = part.getByRole('status');
  const form = part.getByRole('form', { name: text('pages.playground.realtime_send'), exact: true });
  const button = (name: string): Locator => part.getByRole('button', { name: text(`actions.${name}`), exact: true });
  await expect(status).toHaveText(text('pages.playground.realtime_idle'));
  await expect(button('disconnect')).toBeDisabled();
  await expect(button('send')).toBeDisabled();

  await fieldOf(part, 'model').selectOption(refusing.name);
  await button('connect').click();
  await expect(status).toHaveText(text('pages.playground.realtime_open'));
  await fieldOf(form, 'body').fill('{"type": }');
  await button('send').click();
  await expect(form.getByText(JSON_FAULT)).toBeVisible();
  expect(frames).toEqual([]);
  const event = JSON.stringify({ type: 'session.update', session: {} });
  await fieldOf(form, 'body').fill(event);
  await button('send').click();
  await expect.poll(() => frames).toEqual([event]);
  await expect(status).toHaveText(text('pages.playground.realtime_closed'), { timeout: 30_000 });
  await expect(button('send')).toBeDisabled();
  const asked = await refusing.provider.asked();
  expect(asked.length).toBeGreaterThan(0);
  for (const one of asked) {
    expect(`${one.method} ${one.path}`).toBe('GET /v1/realtime');
    expect(new URLSearchParams(one.query ?? '').get('model')).toBe('gpt-realtime');
    expect(JSON.stringify([one.query, one.headers])).not.toContain(key.secret);
  }

  await fieldOf(part, 'model').selectOption(left.name);
  await button('connect').click();
  await expect(status).toHaveText(text('pages.playground.realtime_open'));
  await button('disconnect').click();
  await expect(status).toHaveText(text('pages.playground.realtime_closed'), { timeout: 30_000 });

  expect(addresses.map((address) => new URL(address).searchParams.get('model'))).toEqual([refusing.name, left.name]);
  for (const address of addresses) expect(address).not.toContain(key.secret);
  const [first] = await logsOf(key.id, 'realtime', 2);
  expect(first?.['outcome']).not.toBe('success');
  expect(await paidBy(key.id)).toBe(0);
});

const ATTACH = 'playground/attach_mcp_vector_guardrail_policy';

/** What goes with the conversations of the playground, whether or not the page has a team to work for. */
async function openAttach(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/playground'));
  return openSection(page, 'playground', 'attach_mcp_vector_guardrail_policy');
}

const serversOf = (section: Locator): Locator => section.getByRole('region', { name: text('pages.chat.mcp_attach'), exact: true });

proves(ATTACH, 'a_server_that_is_attached_is_there_for_both_conversations_until_it_is_taken_away', async (page) => {
  test.setTimeout(120_000);
  const { org_admin } = people();
  const admin = await as('admin');
  const server = await makeServer(admin, 'pg_shared');
  const [one, two] = [
    await makeModel(
      admin,
      'attached-left',
      await standIn(streamed('left before'), asksFor('pg_shared-echo', 'from the left'), chatAnswer('left with a tool'), streamed('left after')),
    ),
    await makeModel(admin, 'attached-right', await standIn(streamed('right before'), chatAnswer('right with tools'), streamed('right after'))),
  ];
  await settled();
  await signIn(page, org_admin);
  const { section } = await openPlayground(page, COMPARE);
  const sides = [
    { pane: sideOf(section, 'left'), model: one, name: 'left', due: 'left with a tool' },
    { pane: sideOf(section, 'right'), model: two, name: 'right', due: 'right with tools' },
  ];
  const last = (pane: Locator) => async () => (await turnsOf(pane)).at(-1);
  for (const { pane, model, name } of sides) {
    await fieldOf(pane, 'model').selectOption(model.name);
    await say(pane, 'before');
    await expect.poll(last(pane)).toBe(`Model ${name} before`);
    expect(documentOf((await model.provider.asked())[0])).not.toHaveProperty('tools');
  }

  const beside = serversOf(await openSection(page, 'playground', 'attach_mcp_vector_guardrail_policy'));
  const { items } = await done(page.request, 'GET', `/admin/v1/me/mcp-servers?team_id=${org_admin.team_id}`);
  await expect.poll(() => serversIn(beside)).toEqual((items as { name: string }[]).map(({ name }) => name));
  await serverBox(beside, 'pg_shared').check();
  await openSection(page, 'playground', 'chat_compare_agent_builder_compliance_systemone');
  const before = (await server.asked()).length;
  for (const { pane, model, due } of sides) {
    await expect(pane.getByRole('button', { name: text('pages.chat.mcp_chosen').replace('{{n}}', '1'), exact: true })).toBeVisible();
    await say(pane, 'with it');
    await expect.poll(last(pane)).toBe(`Model ${due}`);
    expect(toolsOf((await model.provider.asked())[1])).toEqual(['pg_shared-echo', 'pg_shared-whoami']);
  }
  expect((await turnsOf(sideOf(section, 'left'))).at(-2)).toBe('Tool pg_shared-echo: from the left');
  expect((await server.asked()).length).toBeGreaterThan(before);

  const again = serversOf(await openSection(page, 'playground', 'attach_mcp_vector_guardrail_policy'));
  await expect(serverBox(again, 'pg_shared')).toBeChecked();
  await serverBox(again, 'pg_shared').uncheck();
  await openSection(page, 'playground', 'chat_compare_agent_builder_compliance_systemone');
  for (const { pane, model, name } of sides) {
    await say(pane, 'after');
    await expect.poll(last(pane)).toBe(`Model ${name} after`);
    expect(documentOf((await model.provider.asked()).at(-1))).not.toHaveProperty('tools');
  }
  await done(admin, 'DELETE', `${MCP_SERVERS}/${server.id}`);
});

const STORES = '/admin/v1/vector-stores';
const DATA_STORES = '/v1/vector_stores';
const SEARCHES = 'search.vector-stores/{id}/search';

/** Makes a store through the gateway with `secret`; its id. */
async function makeStore(secret: string, model: { name: string; provider: StandIn }, name: string): Promise<string> {
  await model.provider.answers({
    json: {
      id: `vs_${name}`,
      object: 'vector_store',
      created_at: 1,
      name,
      status: 'completed',
      usage_bytes: 0,
      file_counts: { in_progress: 0, completed: 0, failed: 0, cancelled: 0, total: 0 },
    },
  });
  const { status, body } = await call(secret, DATA_STORES, { name }, { 'x-litellm-model': model.name });
  expect(status, JSON.stringify(body)).toBe(200);
  expect(body.id).toMatch(/^vs-lgw_[0-9A-Z]{26}$/);
  return body.id;
}

/** Has `secret`, whose store `id` is, put a file in it that the provider calls `upstream`; the id the gateway gives it. */
async function ingest(secret: string, model: { provider: StandIn }, id: string, store: string, upstream: string): Promise<string> {
  await model.provider.answers(
    { json: { id: upstream, object: 'file', bytes: 12, created_at: 1, filename: 'notes.txt', purpose: 'assistants', status: 'processed' } },
    { json: { id: upstream, object: 'vector_store.file', created_at: 1, vector_store_id: store, status: 'completed', usage_bytes: 12, last_error: null } },
  );
  const file = { filename: 'notes.txt', content: Buffer.from('a few notes').toString('base64'), content_type: 'text/plain' };
  const { status, body } = await call(secret, '/v1/rag/ingest', { ingest_options: { vector_store: { vector_store_id: id } }, file });
  expect(status, JSON.stringify(body)).toBe(200);
  return body.file_id;
}

proves(ATTACH, 'the_stores_a_reader_may_see_are_listed_and_a_search_finds_what_the_provider_finds', async (page) => {
  test.setTimeout(240_000);
  const who = people();
  const { org_admin, team_admin, other_org, second_team } = who;
  const admin = await as('admin');
  const model = await makeModel(admin, 'pg-stores', await standIn(), { upstream_model: 'pg-stores' });
  const free = await priced(admin, 'pg-stores', { input_cost_per_token: 0, output_cost_per_token: 0, input_cost_per_query: 0.01 });
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: other_org.org_id, model_group_id: model.group } });
  const own = await as('org_admin');
  const keys = [
    await makeKey(own, 'pg-stores-own'),
    await makeKey(own, 'pg-stores-beside', { team_id: second_team }),
    await makeKey(await as('dual'), 'pg-stores-theirs', { team_id: other_org.team_id }),
  ];
  await settled();
  const made: string[] = [];
  for (const [n, { secret }] of keys.entries()) made.push(await makeStore(secret, model, `pg_store_${n}`));
  const [first = '', beside = '', theirs = ''] = made;
  const held = await row('managed_resources', { id: first });
  expect(held).toMatchObject({ kind: 'vector_store', state: 'active', team_id: uuid(org_admin.team_id) });

  const teams = new Set((await rows('teams', { org_id: uuid(org_admin.org_id) })).map(({ id }) => id));
  const readers: [name: Who, reads: (store: Row) => boolean, searches: boolean][] = [
    ['admin', () => true, true],
    ['platform_viewer', () => true, false],
    ['org_admin', (store) => teams.has(store['team_id']), true],
    ['team_admin', (store) => store['team_id'] === uuid(team_admin.team_id), true],
  ];
  for (const [name, reads, searches] of readers) {
    await changeTo(page, name);
    const section = await openAttach(page);
    const list = blockOf(section, 'vector-stores');
    const due = (await rows('managed_resources', { kind: 'vector_store' })).filter((store) => store['state'] !== 'deleted' && reads(store));
    await expect.poll(async () => (await idsIn(list)).sort(), name).toEqual(due.map(({ id }) => String(id)).sort());
    const cells = Object.fromEntries((await tableFigures(list.getByRole('table'), [])).filter(({ row: at }) => at[0] === first).map(({ column, value }) => [column, value]));
    expect(cells, name).toMatchObject({ Name: 'pg_store_0', State: 'Active' });
    await expect(formOf(blockOf(section, SEARCHES), 'search')).toHaveCount(searches ? 1 : 0);
  }

  const file = await ingest(keys[0]?.secret ?? '', model, first, 'vs_pg_store_0', 'file-near');
  await changeTo(page, 'org_admin');
  const form = formOf(blockOf(await openAttach(page), SEARCHES), 'search');
  await form.getByLabel(text('objects.vector_store'), { exact: true }).fill(first);
  await fieldOf(form, 'query').fill('what is near?');
  await fieldOf(form, 'max_num_results').fill('2');
  await press(form, 'search');
  const wrong = form.getByRole('alert').filter({ hasText: text('kit.invalidField').replace('{{field}}', text('objects.vector_store')) });
  await expect(form.getByRole('alert').or(form.page().locator('dl')).first()).toBeVisible();
  await lacking('D190', /Received: +[1-9]/, () => expect(wrong).toHaveCount(0, { timeout: 3_000 }));

  // The route behind the form finds what the provider does, and says no word of what is in the file.
  const secret = randomUUID();
  await model.provider.answers({
    json: {
      object: 'vector_store.search_results.page',
      search_query: ['what is near?'],
      data: [{ file_id: 'file-near', filename: 'near.txt', score: 0.5, attributes: {}, content: [{ type: 'text', text: secret }] }],
      has_more: false,
      next_page: null,
    },
  });
  const path = (id: string): string => `${STORES}/${id}/search`;
  const body = { query: 'what is near?', max_num_results: 2 };
  expect(await done(own, 'POST', path(first), { body })).toEqual({ has_more: false, hits: [{ file_id: file, filename: 'near.txt', score: 0.5 }] });
  expect((await model.provider.asked()).at(-1)?.json).toMatchObject(body);
  const asked = (await model.provider.asked()).length;
  // A store that is not there or not theirs to write is a 403 here (design, line 3303, 2); only for a key it is a 404 (line 4266).
  for (const id of [theirs, `vs-lgw_${NOTHING}`]) await refused(own, 'POST', path(id), 403, 'forbidden', { body });
  await refused(await as('team_admin'), 'POST', path(beside), 403, 'forbidden', { body });
  await refused(own, 'GET', `${STORES}/${theirs}`, 404, 'not_found');
  // The list is cut to what is theirs to read (design, line 3301, 2): who reads none has an empty one.
  await each(['member', 'viewer', 'billing_admin', 'bare'], async (context) => {
    expect((await done(context, 'GET', STORES)).items).toEqual([]);
    await refused(context, 'GET', `${STORES}/${first}`, 404, 'not_found');
  });
  await refused(own, 'POST', path(first), 400, 'invalid_request', { body: { max_num_results: 2 } });
  await each(['platform_viewer', 'member', 'viewer', 'billing_admin', 'bare'], (context) =>
    refused(context, 'POST', path(first), 403, 'forbidden', { body }),
  );
  expect(await model.provider.asked()).toHaveLength(asked);
  await free();
});

const GUARDRAILS = '/admin/v1/guardrails';
const PIPELINES = '/admin/v1/policies/test-pipeline';
const TRIES_A_GUARDRAIL = 'test.guardrails/test';
const TRIES_A_PIPELINE = 'test.policies/test-pipeline';

/** Tries `body` with the form of the block `key`; what comes of it stands in the form. */
async function tries(section: Locator, key: string, body: Row): Promise<Locator> {
  const form = formOf(blockOf(section, key), 'test');
  await fieldOf(form, 'body').fill(JSON.stringify(body));
  await press(form, 'test');
  return form;
}

const comesTo = (form: Locator, due: Record<string, string>): Promise<void> =>
  expect.poll(async () => Object.fromEntries((await cardFigures(form)).map(({ column, value }) => [column, value]))).toMatchObject(due);

proves(ATTACH, 'a_guardrail_and_a_pipeline_are_tried_on_a_text_and_nothing_comes_into_force', async (page) => {
  test.setTimeout(180_000);
  const { org_admin, other_org } = people();
  const { org_id } = org_admin;
  const admin = await as('admin');
  const own = await as('org_admin');
  const model = await makeModel(admin, 'pg-tried');
  const guards = [];
  for (const [name, word] of [
    ['pg-first', 'marzipan'],
    ['pg-second', 'nougat'],
  ] as const) {
    // Made by the platform: one of the organization itself would wait for its approval.
    guards.push(await done(admin, 'POST', GUARDRAILS, { body: banning(name, word, { owner_org: org_id, default_on: false }) }));
  }
  await settled();
  const kept = async () => [await rows('guardrail_configs'), await rows('policies'), await rows('guardrail_results')];
  const before = await kept();
  const trial = (words: string, more: Row = {}): Row => ({
    org_id,
    pipeline: { mode: 'pre_call', steps: [{ guardrail: 'pg-first', on_pass: 'next' }, { guardrail: 'pg-second' }] },
    text: words,
    ...more,
  });

  // A guardrail that is a service of somebody else is sent the text and has the last word.
  await signIn(page, people().admin);
  let section = await openAttach(page);
  const service = await standIn({ json: { action: 'BLOCKED', blocked_reason: 'no praline' } }, { json: { action: 'NONE' } });
  const asking = { name: 'pg-service', driver: 'generic_guardrail_api', modes: ['pre_call'], params: { api_base: service.url, allow_insecure_http: true } };
  await comesTo(await tries(section, TRIES_A_GUARDRAIL, { draft: asking, mode: 'pre_call', texts: ['some praline please'] }), { Verdict: 'block' });
  await comesTo(await tries(section, TRIES_A_GUARDRAIL, { draft: asking, mode: 'pre_call', texts: ['some fudge please'] }), { Verdict: 'allow' });
  expect((await service.asked()).map((one) => documentOf(one)['texts'])).toEqual([['some praline please'], ['some fudge please']]);
  await comesTo(await tries(section, TRIES_A_PIPELINE, trial('some fudge please')), { 'Terminal action': 'allow' });
  // The platform has no organization of its own to try a pipeline for.
  const nobody = await tries(section, TRIES_A_PIPELINE, trial('some fudge please', { org_id: undefined }));
  await expect(nobody.getByRole('alert')).toContainText('org_id');
  await refused(admin, 'POST', PIPELINES, 400, 'invalid_request', { body: trial('some fudge please', { org_id: undefined }) });

  await changeTo(page, 'org_admin');
  section = await openAttach(page);
  const draft = banning('pg-draft', 'praline', { owner_org: org_id });
  await comesTo(await tries(section, TRIES_A_GUARDRAIL, { draft, mode: 'pre_call', texts: ['some praline please'] }), { Verdict: 'block' });
  await comesTo(await tries(section, TRIES_A_GUARDRAIL, { draft, mode: 'pre_call', texts: ['some fudge please'] }), { Verdict: 'allow' });
  await comesTo(await tries(section, TRIES_A_PIPELINE, trial('some fudge please')), {
    'Terminal action': 'allow',
    'Step results/0/step': 'pg-first',
    'Step results/1/step': 'pg-second',
  });
  await comesTo(await tries(section, TRIES_A_PIPELINE, trial('some nougat please')), {
    'Terminal action': 'block',
    'Step results/0/step': 'pg-first',
    'Step results/1/step': 'pg-second',
  });
  const wrong: [more: Row, status: number, code: string][] = [
    [{ pipeline: { mode: 'pre_call', steps: [{ guardrail: 'no-such-guard' }] } }, 422, 'unknown_guardrail'],
    [{ pipeline: { mode: 'pre_call', steps: [] } }, 422, 'invalid_pipeline'],
    [{ pipeline: 'none' }, 400, 'invalid_request'],
    [{ org_id: other_org.org_id }, 404, 'not_found'],
  ];
  for (const [more, status, code] of wrong) {
    await refused(own, 'POST', PIPELINES, status, code, { body: trial('some fudge please', more) });
    await expect((await tries(section, TRIES_A_PIPELINE, trial('some fudge please', more))).getByRole('alert')).toContainText(code);
  }

  expect(await kept()).toEqual(before);
  const { secret } = await makeKey(own, 'pg-tried');
  await settled();
  for (const word of ['praline', 'marzipan', 'nougat']) {
    const messages = [{ role: 'user', content: `some ${word} please` }];
    expect((await call(secret, '/v1/chat/completions', { model: model.name, messages })).status, word).toBe(200);
  }
  for (const { id } of guards) await done(admin, 'DELETE', `${GUARDRAILS}/${id}`);
});

proves(ATTACH, 'whoever_may_not_search_or_try_is_offered_neither', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  const all = ['vector-stores', SEARCHES, TRIES_A_GUARDRAIL, TRIES_A_PIPELINE];
  const offers: [name: Who, blocks: string[]][] = [
    ['org_admin', all],
    ['team_admin', ['vector-stores', SEARCHES]],
    ['platform_viewer', ['vector-stores']],
    ['member', []],
    ['viewer', []],
    ['billing_admin', []],
    ['bare', []],
  ];
  for (const [name, blocks] of offers) {
    await changeTo(page, name);
    const section = await openAttach(page);
    await expect(serversOf(section)).toBeVisible();
    for (const block of all) await expect(blockOf(section, block), `${name}: ${block}`).toHaveCount(blocks.includes(block) ? 1 : 0);
  }
  const before = await rows('guardrail_results');
  const draft = banning('pg-refused', 'praline', { owner_org: org_id });
  const pipeline = { mode: 'pre_call', steps: [{ guardrail: 'any' }] };
  // Whoever may read guardrails is told that they may not try one, everybody else that there is none. An
  // organization in which one may try no pipeline is as absent as one that never was (design 8.23.2).
  const answers: Record<string, string[]> = {};
  for (const name of ['team_admin', 'platform_viewer', 'member', 'viewer', 'billing_admin', 'bare'] as const) {
    const context = await as(name);
    const guardrail = await send(context, 'POST', `${GUARDRAILS}/test`, { body: { draft, mode: 'pre_call', texts: ['some praline please'] } });
    const policy = await send(context, 'POST', PIPELINES, { body: { org_id, pipeline, text: 'x' } });
    answers[name] = [guardrail, policy].map(({ status, body }) => `${status} ${body.error.code}`);
  }
  expect(answers).toEqual({
    team_admin: ['404 not_found', '404 not_found'],
    platform_viewer: ['403 forbidden', '404 not_found'],
    member: ['404 not_found', '404 not_found'],
    viewer: ['404 not_found', '404 not_found'],
    billing_admin: ['404 not_found', '404 not_found'],
    bare: ['404 not_found', '404 not_found'],
  });
  expect(await rows('guardrail_results')).toEqual(before);
});
