import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  chatAnswer,
  chatIs,
  CLOSED_HUB,
  dayIn,
  done,
  everyItem,
  HUB,
  hubIs,
  idsOf,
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
  standIn,
  steady,
  unchanged,
  uuid,
} from './support/desk';
import type { Answer, Asked, Reply, Row, StandIn } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  blockOf,
  cardFigures,
  choose,
  directoryOf,
  everyRow,
  fieldOf,
  filterBy,
  formOf,
  idsIn,
  openCreate,
  openedRow,
  openRow,
  openSection,
  press,
  rowButton,
  saved,
  saysOf,
  saysWhy,
  secretShown,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';
import type { Written } from './support/pages';

type Who = 'admin' | 'org_admin' | 'member' | 'platform_viewer' | 'billing_admin' | 'team_admin';

const AGENTS = '/admin/v1/agents';
const AGENT = text('objects.agent');
/** An id that nothing has. */
const NOBODY = '0'.repeat(26);
/** Where an agent of an organization is said to be: nothing that is on this machine may be. */
const AWAY = 'https://ag-away.invalid/agent';

/** The section of `fn`, `<page>/<function>`, read anew. */
async function opened(page: Page, fn: string): Promise<Locator> {
  const [id = '', name = ''] = fn.split('/');
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, name);
}

/** The page of `fn` is there for whoever is signed in, and does not offer them `fn`. */
async function isNotOffered(page: Page, fn: string): Promise<void> {
  const [id = '', name = ''] = fn.split('/');
  await page.goto(consoleUrl(`/${id}`));
  await expect(directoryOf(page)).toBeVisible();
  await expect(directoryOf(page).getByRole('link', { name: text(`pages.${id}.${name}`), exact: true })).toHaveCount(0);
}

/** The page of `fn` is refused to `who`. */
async function isClosedTo(page: Page, fn: string, who: Credentials): Promise<void> {
  await become(page, who);
  await page.goto(consoleUrl(`/${fn.split('/')[0] ?? ''}`));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
}

/** `place` says what the gateway refused with. */
const says = (place: Locator, words: string): Promise<void> =>
  expect(place.getByRole('alert').filter({ hasText: words }).first()).toBeVisible();

/** The list in `place` has agent `id` and whether it is on. The gateway tells its name to whoever reads the list,
 * which is due in the first column: it is what a row is opened by. */
async function isListed(place: Locator, id: string, name: string, enabled: string): Promise<void> {
  const told = await everyItem(place.page().request, AGENTS);
  expect(told.filter((one) => one.id === id)).toEqual([expect.objectContaining({ name })]);
  const said = await saysOf(place, id);
  expect(said).toMatchObject({ Enabled: enabled });
  await lacking('D202', /"Backend kind"/, async () => expect(Object.entries(said)[0]).toEqual(['Name', name]));
}

/** What `place` says term by term. */
const termsOf = async (place: Locator): Promise<Record<string, string>> =>
  Object.fromEntries((await cardFigures(place)).map(({ column, value }) => [column, value]));

const total = (some: readonly Row[], field: string): number =>
  some.reduce((sum, one) => sum + Math.round(Number(one[field]) * 1e9), 0) / 1e9;

/** What an agent answers a message with. */
const answerOf = (said: string): Answer => ({
  json: { jsonrpc: '2.0', id: '1', result: { kind: 'message', role: 'agent', messageId: 'm-1', parts: [{ kind: 'text', text: said }] } },
});

const cardOf = (name: string, url: string): Row => ({
  name,
  description: `What ${name} does`,
  url,
  version: '1.2.0',
  protocolVersion: '0.3',
});

/** An agent at `url` that costs nothing. */
const agentBody = (name: string, url: string, more: Row = {}): Row => ({
  name,
  backend_kind: 'a2a',
  backend_url: url,
  card: cardOf(name, url),
  card_version: '0.3',
  price: { cost_per_query: '0' },
  ...more,
});

/** An agent that is a model with something it is told before every message. */
const definitionBody = (name: string, group: string, org: string, owner: Row = {}): Row => ({
  name,
  owner_org_id: org,
  backend_kind: 'model_group',
  card: { name, description: `What ${name} does`, version: '1.0.0' },
  definition: { model_group: group, system_prompt: 'Be brief.', ...owner },
});

/** Lets the organization of `org_admin` call an agent of the whole gateway. */
const grantTo = (admin: APIRequestContext, id: string): Promise<Reply['body']> =>
  done(admin, 'POST', `${AGENTS}/${id}/grants`, { body: { kind: 'org', id: people().org_admin.org_id } });

/** A key of the team of `org_admin`, held by them: `admin` belongs to no team and can hold none. */
const newKey = (admin: APIRequestContext, name: string): ReturnType<typeof makeKey> =>
  makeKey(admin, name, { owner: { user_id: people().org_admin.user_id } });

/** A key of the other organization, held by somebody of it. */
const foreignKey = (admin: APIRequestContext, name: string): ReturnType<typeof makeKey> =>
  makeKey(admin, name, { team_id: people().other_org.team_id, owner: { user_id: people().dual.user_id } });

interface Agent {
  id: string;
  name: string;
  /** What it was made of: a change sends all of it again. */
  body: Row;
}

/** An agent that `back` answers for. What stands on this machine belongs to the platform: `admin` makes it, and
 * lets the organization of `org_admin` call it. */
async function makeAgent(admin: APIRequestContext, name: string, back: StandIn, more: Row = {}): Promise<Agent> {
  const body = agentBody(name, `${back.url}/agent`, more);
  const { id } = await done(admin, 'POST', AGENTS, { body });
  await grantTo(admin, id);
  return { id, name, body };
}

/** Writes `agent` again with `more` in the place of what it has. */
async function rewrite(admin: APIRequestContext, agent: Agent, more: Row): Promise<void> {
  const path = `${AGENTS}/${agent.id}`;
  const { version } = await done(admin, 'GET', path);
  await done(admin, 'PUT', path, { version, body: { ...agent.body, ...more } });
}

const agentRow = (id: string): Promise<Row> => row('agents', { id: uuid(id) });

/** One message to `agent`, as a client of the gateway sends it. */
const say = (secret: string, agent: string, words = 'hello', headers: Record<string, string> = {}): Promise<Reply> =>
  call(
    secret,
    `/a2a/${agent}`,
    {
      jsonrpc: '2.0',
      id: '1',
      method: 'message/send',
      params: { message: { role: 'user', messageId: randomUUID(), kind: 'message', parts: [{ kind: 'text', text: words }] } },
    },
    headers,
  );

/** What a message to `agent` is answered with, once what was changed is in effect. */
async function sayIs(secret: string, agent: string, status: number): Promise<Reply> {
  await settled();
  let last: Reply | undefined;
  await expect
    .poll(async () => {
      last = await say(secret, agent);
      return last.status;
    })
    .toBe(status);
  if (last === undefined) throw new Error('no message was sent');
  return last;
}

/** For whoever holds `secret` there is no `agent`, and nothing of what they say gets to `back`. */
async function isNotThere(secret: string, agent: string, back: Pick<StandIn, 'asked'>): Promise<void> {
  const { body } = await sayIs(secret, agent, 404);
  expect(body).toMatchObject({ jsonrpc: '2.0', error: { code: -32000 } });
  const heard = (await back.asked()).length;
  expect((await say(secret, agent)).status).toBe(404);
  expect((await back.asked()).length).toBe(heard);
}

/** The last thing `back` was asked. */
async function lastOf(back: Pick<StandIn, 'asked'>): Promise<Asked> {
  const last = (await back.asked()).at(-1);
  if (last === undefined) throw new Error('nothing was asked');
  return last;
}

const REGISTRY = 'agents/registry_crud';

/** Makes an agent of `body` on the page; the panel it was typed in, and what the gateway said. */
async function creates(page: Page, body: Row): Promise<Written & { panel: Locator }> {
  const panel = await openCreate(await opened(page, REGISTRY));
  await fieldOf(panel, 'body').fill(JSON.stringify(body));
  return { panel, ...(await wrote(page, AGENTS, () => press(panel, 'create'))) };
}

proves(REGISTRY, 'an_agent_answers_from_when_it_is_made_until_it_is_deleted', async (page) => {
  // The gateway has to go by four changes before the next message.
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { secret } = await newKey(admin, 'ag-caller');
  const back = await standIn(answerOf('at your service'));
  const token = randomUUID();
  const url = `${back.url}/agent`;
  const body = agentBody('ag-helper', url, { static_headers: { 'x-ag-token': token } });
  await isNotThere(secret, 'ag-helper', back);

  const { sent, status, body: made } = await creates(page, body);
  expect([sent, status]).toEqual([body, 201]);
  const id: string = made.id;
  const held = await agentRow(id);
  expect(held).toMatchObject({
    name: 'ag-helper',
    owner_org: null,
    card: cardOf('ag-helper', url),
    card_version: '0.3',
    backend_kind: 'a2a',
    backend_url: url,
    price: { cost_per_query: '0' },
    enabled: true,
    visibility: 'private',
    public: false,
    identity_managed: false,
    version: 1,
    deleted_at: null,
  });
  const read = await done(admin, 'GET', `${AGENTS}/${id}`);
  expect(read).toMatchObject({ id, name: 'ag-helper', backend_url: url, enabled: true, visibility: 'private', version: 1 });
  expect(Object.keys(read.static_headers)).toEqual(['x-ag-token']);
  for (const told of [held, made, read]) expect(JSON.stringify(told)).not.toContain(token);

  // An agent of the whole gateway is for the organizations it was granted to.
  await isNotThere(secret, 'ag-helper', back);
  await grantTo(admin, id);
  const { body: answer } = await sayIs(secret, 'ag-helper', 200);
  expect(answer.result.parts).toEqual([{ kind: 'text', text: 'at your service' }]);
  const heard = await lastOf(back);
  expect(heard).toMatchObject({
    method: 'POST',
    path: '/agent',
    json: { jsonrpc: '2.0', method: 'message/send', params: { message: { role: 'user', parts: [{ kind: 'text', text: 'hello' }] } } },
  });
  // It is told what the platform has for it, and not who called.
  expect(heard.headers['x-ag-token']).toBe(token);
  expect(JSON.stringify(heard.headers)).not.toContain(secret);
  expect((await say(secret, id)).status).toBe(200);

  const section = await opened(page, REGISTRY);
  await isListed(section, id, 'ag-helper', text('kit.yes'));
  const panel = await openRow(section, id);
  await expect(panel).toContainText(url);
  await expect(panel).not.toContainText(token);

  const again = await opened(page, REGISTRY);
  expect((await wrote(page, `${AGENTS}/${id}`, () => act(again, 'delete', id))).status).toBe(204);
  const gone = await agentRow(id);
  expect(gone['deleted_at']).not.toBeNull();
  expect(gone['version']).toBe(2);
  expect(steady(gone)).toEqual({ ...steady(held), enabled: false, deleted_at: gone['deleted_at'] });
  expect(await rows('grants', { agent_id: uuid(id) })).toEqual([]);
  await isNotThere(secret, 'ag-helper', back);
  await isNotThere(secret, id, back);
  await refused(admin, 'GET', `${AGENTS}/${id}`, 404, 'not_found');
  const left = await everyRow(await opened(page, REGISTRY), AGENTS, () => opened(page, REGISTRY));
  expect(left).not.toContain(id);
});

proves(REGISTRY, 'an_administrator_keeps_an_agent_of_their_organization', async (page) => {
  test.setTimeout(120_000);
  const { admin: root, org_admin } = people();
  const admin = await sessionOf(root);
  const model = await makeModel(admin, 'ag-brain', await standIn(chatAnswer('said by the model')));
  const ours = await newKey(admin, 'ag-ours');
  const theirs = await foreignKey(admin, 'ag-theirs');
  // An agent can only be made of a model that the gateway goes by already.
  await settled();
  await signIn(page, org_admin);
  const body = definitionBody('ag-secretary', model.name, org_admin.org_id);
  await isNotThere(ours.secret, 'ag-secretary', model.provider);
  const { sent, status, body: made } = await creates(page, body);
  expect([sent, status]).toEqual([body, 201]);
  const id: string = made.id;
  expect(await agentRow(id)).toMatchObject({
    name: 'ag-secretary',
    owner_org: uuid(org_admin.org_id),
    backend_kind: 'model_group',
    backend_url: null,
    model_group_id: uuid(model.group),
    system_prompt: 'Be brief.',
    enabled: true,
    version: 1,
  });

  const { body: answer } = await sayIs(ours.secret, 'ag-secretary', 200);
  expect(answer.result.parts).toEqual([{ kind: 'text', text: 'said by the model' }]);
  const { messages } = (await lastOf(model.provider)).json as { messages: Row[] };
  expect(messages.map(({ role }) => role)).toEqual(['system', 'user']);
  expect(messages[0]?.['content']).toBe('Be brief.');
  expect(JSON.stringify(messages[1])).toContain('hello');
  await isNotThere(theirs.secret, id, model.provider);

  const section = await opened(page, REGISTRY);
  expect((await wrote(page, `${AGENTS}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
  expect((await agentRow(id))['deleted_at']).not.toBeNull();
  await isNotThere(ours.secret, 'ag-secretary', model.provider);
});

proves(REGISTRY, 'what_an_agent_is_held_to_is_asked_of_every_message', async (page) => {
  // Six agents, each of which the gateway has to know before it is called.
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { secret } = await newKey(admin, 'ag-held');
  /** What messages to `agent` with these headers are answered with, one after the other. */
  const statuses = async (agent: Agent, ...each: Record<string, string>[]): Promise<number[]> => {
    const found: number[] = [];
    for (const headers of each) found.push((await say(secret, agent.name, 'hello', headers)).status);
    return found;
  };
  const during = (session: string): Record<string, string> => ({ 'x-litellm-session-id': session });

  const patient = await standIn(answerOf('go on'));
  const turns = await makeAgent(admin, 'ag-turns', patient, { limit_policy: { max_iterations: 2 } });
  await sayIs(secret, turns.name, 200);
  expect(await statuses(turns, during('ag-t1'), during('ag-t1'), during('ag-t1'), during('ag-t2'), {})).toEqual([200, 200, 429, 200, 200]);
  expect(await patient.asked()).toHaveLength(5);

  const costly = await standIn(answerOf('that will be all'));
  const purse = await makeAgent(admin, 'ag-purse', costly, {
    price: { cost_per_query: '0.4' },
    limit_policy: { max_budget_per_session: '0.5' },
  });
  await sayIs(secret, purse.name, 200);
  expect(await statuses(purse, during('ag-p1'))).toEqual([200]);
  const spent = await say(secret, purse.name, 'hello', during('ag-p1'));
  expect(spent.status).toBe(402);
  expect(JSON.stringify(spent.body)).toContain('session_budget_exceeded');
  expect(await statuses(purse, during('ag-p2'))).toEqual([200]);
  expect(await costly.asked()).toHaveLength(3);

  const guarded = await standIn(answerOf('of course'));
  await done(admin, 'POST', '/admin/v1/guardrails', {
    body: { name: 'ag-no-marzipan', driver: 'banned_keywords', modes: ['pre_call'], params: { keywords: ['marzipan'] }, default_on: false },
  });
  const careful = await makeAgent(admin, 'ag-careful', guarded, { guardrails: ['ag-no-marzipan'] });
  await sayIs(secret, careful.name, 200);
  const before = (await guarded.asked()).length;
  expect((await say(secret, careful.name, 'some marzipan please')).status).toBe(400);
  expect(await guarded.asked()).toHaveLength(before);
  expect((await say(secret, careful.name, 'some nougat please')).status).toBe(200);

  const traced = await makeAgent(admin, 'ag-traced', await standIn(answerOf('noted')), { require_trace_id: true });
  await sayIs(secret, traced.name, 400);
  expect(await statuses(traced, { 'x-litellm-trace-id': randomUUID() }, {})).toEqual([200, 400]);

  // The page offers no change of an agent: the management API has one.
  const resting = await standIn(answerOf('back again'));
  const shift = await makeAgent(admin, 'ag-shift', resting);
  await sayIs(secret, shift.name, 200);
  await rewrite(admin, shift, { enabled: false });
  await isNotThere(secret, shift.name, resting);
  await isListed(await opened(page, REGISTRY), shift.id, shift.name, text('kit.no'));
  await rewrite(admin, shift, { enabled: true });
  await sayIs(secret, shift.name, 200);
});

proves(REGISTRY, 'an_agent_that_does_not_fit_is_refused_and_not_kept', async (page) => {
  test.setTimeout(120_000);
  const { admin: root, org_admin, other_org } = people();
  await signIn(page, root);
  const admin = page.request;
  const there = await done(admin, 'POST', AGENTS, { body: agentBody('ag-taken', AWAY) });
  const own = await sessionOf(org_admin);
  const { org_id } = org_admin;
  const credential = await done(admin, 'POST', '/admin/v1/credentials', {
    body: { owner_org_id: org_id, name: 'ag-foreign', kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  await unchanged('agents', {}, async () => {
    const unpriced = await creates(page, agentBody('ag-unpriced', AWAY, { price: undefined }));
    expect([unpriced.status, unpriced.body.error.code]).toEqual([422, 'validation_failed']);
    await says(unpriced.panel, 'price');
    const twice = await creates(page, agentBody('ag-taken', AWAY));
    expect([twice.status, twice.body.error.code]).toEqual([409, 'duplicate']);
    await saysWhy(twice.panel);
    // What belongs to an organization is not for an agent of the whole gateway.
    const unarmed = await creates(page, agentBody('ag-unarmed', AWAY, { credential_id: credential.id }));
    expect([unarmed.status, unarmed.body.error.code]).toEqual([422, 'credential_unavailable']);
    await says(unarmed.panel, 'credential_unavailable');

    expect((await send(admin, 'POST', AGENTS, { body: agentBody('ag-odd', AWAY, { surprise: 1 }) })).status).toBe(400);
    const path = `${AGENTS}/${there.id}`;
    const body = agentBody('ag-renamed', AWAY);
    await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(there.version) + 1, body });
    await refused(admin, 'PUT', path, 428, 'precondition_required', { body });
    await refused(admin, 'DELETE', `${AGENTS}/${NOBODY}`, 404, 'not_found');

    const inside = agentBody('ag-inside', 'http://127.0.0.1:9/agent', { owner_org_id: org_id });
    await refused(own, 'POST', AGENTS, 403, 'private_network_requires_platform_admin', { body: inside });
    await refused(own, 'POST', AGENTS, 403, 'forbidden', { body: agentBody('ag-global', AWAY) });
    await refused(own, 'POST', AGENTS, 403, 'forbidden', { body: agentBody('ag-beyond', AWAY, { owner_org_id: other_org.org_id }) });
    // Whoever may not even read it is told that there is none.
    await refused(own, 'DELETE', path, 404, 'not_found');
    for (const reader of ['platform_viewer', 'team_admin', 'member', 'billing_admin'] as const) {
      const as = await sessionOf(people()[reader]);
      await refused(as, 'POST', AGENTS, 403, 'forbidden', { body: agentBody('ag-denied', AWAY, { owner_org_id: org_id }) });
      if (reader === 'platform_viewer') await refused(as, 'DELETE', path, 403, 'forbidden');
      else await refused(as, 'DELETE', path, 404, 'not_found');
    }
  });

  // Whoever only reads is offered nothing that writes.
  await become(page, people().platform_viewer);
  const section = await opened(page, REGISTRY);
  await turnToRow(section, there.id);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
});

proves(REGISTRY, 'everybody_is_listed_the_agents_they_may_read', async (page) => {
  // The list is opened by five people, one after the other.
  test.setTimeout(180_000);
  const who = people();
  const { org_admin, team_admin, member, other_org } = who;
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'ag-listed-brain');
  await settled();
  const make = async (as: APIRequestContext, body: Row): Promise<string> => (await done(as, 'POST', AGENTS, { body })).id;
  const granted = await make(admin, agentBody('ag-list-granted', AWAY));
  await grantTo(admin, granted);
  const hidden = await make(admin, agentBody('ag-list-hidden', AWAY));
  const ours = await make(await sessionOf(org_admin), agentBody('ag-list-ours', AWAY, { owner_org_id: org_admin.org_id }));
  const foreign = await make(admin, agentBody('ag-list-foreign', AWAY, { owner_org_id: other_org.org_id }));
  const team = await make(
    await sessionOf(team_admin),
    definitionBody('ag-list-team', model.name, team_admin.org_id, { owner_team_id: team_admin.team_id }),
  );
  const own = await make(
    await sessionOf(member),
    definitionBody('ag-list-own', model.name, org_admin.org_id, { owner_team_id: member.team_id, owner_user_id: member.user_id }),
  );
  await settled();

  const all = [granted, hidden, ours, foreign, team, own];
  const due: Readonly<Record<Exclude<Who, 'billing_admin'>, string[]>> = {
    admin: all,
    platform_viewer: all,
    org_admin: [granted, ours, team, own],
    // The administrator of a team reads what its members keep in it.
    team_admin: member.team_id === team_admin.team_id ? [team, own] : [team],
    member: [own],
  };
  for (const [reader, readable] of Object.entries(due) as [keyof typeof due, string[]][]) {
    await become(page, who[reader]);
    const shown = await everyRow(await opened(page, REGISTRY), AGENTS, () => opened(page, REGISTRY));
    expect(new Set(shown).size, reader).toBe(shown.length);
    expect(shown.filter((id) => all.includes(id)).sort(), reader).toEqual([...readable].sort());
    expect((await everyItem(page.request, AGENTS)).map(({ id }) => id).sort(), reader).toEqual([...shown].sort());
    if (reader === 'admin') expect([...shown].sort()).toEqual(idsOf(await rows('agents', { deleted_at: null })));
    for (const id of all) {
      const { status } = await send(page.request, 'GET', `${AGENTS}/${id}`);
      expect(status, `${reader} ${id}`).toBe(readable.includes(id) ? 200 : 404);
    }
  }
  // Whoever may read no agent is told of none, and does not get the page.
  expect(await everyItem(await sessionOf(who.billing_admin), AGENTS)).toEqual([]);
  await isClosedTo(page, REGISTRY, who.billing_admin);
});

const DISCOVERY = 'agents/agent_card_discovery';
const DISCOVER = `${AGENTS}/discover`;

/** Asks on the page for the card at an address; the form, and what the gateway said. */
async function discovers(page: Page, asked: Row): Promise<Written & { form: Locator }> {
  const form = formOf(await opened(page, DISCOVERY), 'discover');
  await fieldOf(form, 'body').fill(JSON.stringify(asked));
  return { form, ...(await wrote(page, DISCOVER, () => press(form, 'discover'))) };
}

const discoveries = (): Promise<Row[]> => rows('audit_log', { action: 'agent.discover' });

proves(DISCOVERY, 'the_card_at_an_address_is_shown_and_makes_an_agent', async (page) => {
  await signIn(page, people().admin);
  const admin = page.request;
  const back = await standIn(answerOf('found at last'));
  const card: Row = { ...cardOf('ag-found', `${back.url}/agent`), version: '3.1.4', skills: [], capabilities: {} };
  const shelf = await standIn({ json: card });
  const before = (await discoveries()).length;
  await unchanged('agents', {}, async () => {
    const asked = { url: shelf.url, discovery_mode: 'well_known_fallback', allow_private_network: true };
    const { form, sent, status, body } = await discovers(page, asked);
    expect([sent, status]).toEqual([asked, 200]);
    expect(body.agent_card).toEqual(card);
    const shown = async () => Object.values(await termsOf(form));
    await expect.poll(shown).toEqual(expect.arrayContaining(['ag-found', 'What ag-found does', `${back.url}/agent`, '3.1.4']));
  });
  expect(await shelf.asked()).toHaveLength(1);
  const asked = await lastOf(shelf);
  expect([asked.method, asked.path]).toEqual(['GET', '/.well-known/agent-card.json']);
  expect(asked.headers['authorization']).toBeUndefined();
  expect(await discoveries()).toHaveLength(before + 1);
  expect(await row('audit_log', { action: 'agent.discover', target_id: shelf.url })).toMatchObject({ target_kind: 'agent_card' });

  // A card that is where it was before is found as well.
  const attic = await standIn({ status: 404, json: {} }, { json: card });
  const found = await done(admin, 'POST', DISCOVER, { body: { url: attic.url, allow_private_network: true } });
  expect(found.agent_card).toEqual(card);
  expect((await attic.asked()).map(({ path }) => path)).toEqual(['/.well-known/agent-card.json', '/.well-known/agent.json']);

  const { secret } = await newKey(admin, 'ag-finder');
  const made = await creates(page, { ...agentBody('ag-found', `${back.url}/agent`), card: found.agent_card });
  expect(made.status).toBe(201);
  expect((await agentRow(made.body.id))['card']).toEqual(card);
  await grantTo(admin, made.body.id);
  const { body: answer } = await sayIs(secret, 'ag-found', 200);
  expect(answer.result.parts).toEqual([{ kind: 'text', text: 'found at last' }]);
});

proves(DISCOVERY, 'an_address_without_a_card_or_out_of_reach_makes_nothing', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_id } = who.org_admin;
  await signIn(page, who.admin);
  const admin = page.request;
  const bare = await standIn({ status: 404, json: {} });
  const shelf = await standIn({ json: cardOf('ag-shelved', AWAY) });
  const before = (await discoveries()).length;
  await unchanged('agents', {}, async () => {
    const none = await discovers(page, { url: bare.url, allow_private_network: true });
    expect([none.status, none.body.error.code]).toEqual([502, 'discover_failed']);
    await says(none.form, 'discover_failed');
    expect(await bare.asked()).toHaveLength(3);

    expect((await send(admin, 'POST', DISCOVER, { body: { url: shelf.url, surprise: 1 } })).status).toBe(400);
    // Without a word that a private address is meant, not even the platform reads one.
    await refused(admin, 'POST', DISCOVER, 502, 'discover_failed', { body: { url: shelf.url } });

    const own = await sessionOf(who.org_admin);
    const inside = { url: shelf.url, org_id };
    await refused(own, 'POST', DISCOVER, 403, 'private_network_requires_platform_admin', { body: inside });
    await refused(own, 'POST', DISCOVER, 403, 'private_network_requires_platform_admin', { body: { ...inside, allow_private_network: true } });
    await refused(own, 'POST', DISCOVER, 403, 'forbidden', { body: { url: AWAY } });
    await refused(own, 'POST', DISCOVER, 403, 'forbidden', { body: { url: AWAY, org_id: who.other_org.org_id } });
    for (const reader of ['platform_viewer', 'billing_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'POST', DISCOVER, 403, 'forbidden', { body: { url: AWAY, org_id } });
    }
    for (const reader of ['team_admin', 'member'] as const) {
      await become(page, who[reader]);
      const { form, status, body } = await discovers(page, { url: AWAY, org_id });
      expect([status, body.error.code], reader).toEqual([403, 'forbidden']);
      await says(form, text('shell.refused'));
      // They are offered what they are always refused.
      await lacking('D79', /Received: +[1-9]/, () => expect(form).toHaveCount(0, { timeout: 3_000 }));
    }
  });
  expect(await shelf.asked()).toEqual([]);
  expect(await discoveries()).toHaveLength(before);
  await become(page, who.platform_viewer);
  await isNotOffered(page, DISCOVERY);
});

const IDENTITY = 'agents/identity_providers';
const PROVIDERS = '/admin/v1/identity-providers';
const ISSUERS = `${AGENTS}/identity-providers`;

interface Trusted {
  provider_id: string;
  issuer: string;
  audience: string;
}

/** Has `owner`, an organization or the platform, trust the tokens of an issuer that nobody ever asks. */
async function trusts(admin: APIRequestContext, owner: string | null, name: string): Promise<Trusted> {
  const [issuer, audience] = [`https://${name}.invalid/issuer`, `${name}-gateway`];
  const { id } = await done(admin, 'POST', PROVIDERS, {
    body: {
      owner_org: owner,
      name,
      kind: 'jwt',
      max_role: 'member',
      config: { issuer, audience, jwks_uri: `https://${name}.invalid/keys` },
    },
  });
  return { provider_id: id, issuer, audience };
}

const byIssuer = (some: readonly Trusted[]): Trusted[] => [...some].sort((one, two) => one.issuer.localeCompare(two.issuer));

/** The issuers the table in `place` has, each with its audience. */
async function issuersIn(place: Locator): Promise<string[][]> {
  const cells = await tableFigures(place.getByRole('table'), ['Issuer']);
  return cells.filter(({ column }) => column === 'Audience').map(({ row: [issuer = ''], value }) => [issuer, value]).sort();
}

const pairsOf = (some: readonly Trusted[]): string[][] => some.map(({ issuer, audience }) => [issuer, audience]).sort();

/** The ids of the providers in the database that `owner` trusts the tokens of. */
const trustedBy = async (owner: string | null): Promise<string[]> =>
  idsOf(await rows('identity_providers', { owner_org: owner === null ? null : uuid(owner), kind: 'jwt', enabled: true }));

proves(IDENTITY, 'the_issuers_and_the_identity_of_an_agent_are_what_is_registered', async (page) => {
  test.setTimeout(180_000);
  const { org_id } = people().org_admin;
  await signIn(page, people().admin);
  const admin = page.request;
  const [platform, theirs] = [await trusts(admin, null, 'ag-platform'), await trusts(admin, org_id, 'ag-organization')];
  try {
    await settled();
    const read = async (query = ''): Promise<Trusted[]> => byIssuer((await done(admin, 'GET', `${ISSUERS}${query}`)).items);
    await expect.poll(() => read()).toContainEqual(platform);
    await expect.poll(() => read(`?org_id=${org_id}`)).toContainEqual(theirs);
    const [global, own] = [await read(), await read(`?org_id=${org_id}`)];
    // Neither trusts what only the other one does.
    expect(global.map(({ issuer }) => issuer)).not.toContain(theirs.issuer);
    expect(own.map(({ issuer }) => issuer)).not.toContain(platform.issuer);
    expect(global.map(({ provider_id }) => provider_id).sort()).toEqual(await trustedBy(null));
    expect(own.map(({ provider_id }) => provider_id).sort()).toEqual(await trustedBy(org_id));

    const issuers = blockOf(await opened(page, IDENTITY), 'agents/identity-providers');
    await expect.poll(() => issuersIn(issuers)).toEqual(pairsOf(global));
    await filterBy(issuers, 'org_id', org_id);
    await expect.poll(() => issuersIn(issuers)).toEqual(pairsOf(own));

    const { secret } = await newKey(admin, 'ag-bound');
    const back = await standIn(answerOf('it is me'));
    const agent = await makeAgent(admin, 'ag-bound', back);
    await sayIs(secret, agent.name, 200);
    const path = `${AGENTS}/${agent.id}/identity`;
    const [yes, no] = [text('kit.yes'), text('kit.no')];
    /** The page says of the agent what the gateway does, read anew. */
    const isShown = async (due: Record<string, string>) => {
      const block = blockOf(await opened(page, IDENTITY), 'agents/{id}/identity');
      await choose(block, AGENT, agent.id);
      await expect.poll(() => termsOf(block)).toMatchObject(due);
      return termsOf(block);
    };
    const free = await isShown({ 'Identity managed': no, Enabled: yes, 'Execution mode': 'autonomous' });
    expect(Object.keys(free).filter((name) => name.startsWith('Binding/'))).toEqual([]);
    expect(await done(admin, 'GET', path)).toMatchObject({ identity_managed: false, enabled: true, execution_mode: 'autonomous' });

    const binding = {
      issuer: platform.issuer,
      tenant_id: 'ag-tenant',
      client_id: randomUUID(),
      service_principal_id: randomUUID(),
      required_roles: ['Agent.Call'],
      required_scopes: ['agent.read'],
    };
    const before = await agentRow(agent.id);
    await unchanged('agent_identities', {}, async () => {
      // An agent of the whole gateway trusts what the platform does, and nobody else's issuer.
      const { status, body } = await send(admin, 'PUT', path, { body: { provider: 'entra', ...binding, issuer: theirs.issuer } });
      expect([status, body.error.code]).toEqual([422, 'validation_failed']);
      expect(JSON.stringify(body)).toContain('issuer');
    });
    expect((await done(admin, 'PUT', path, { body: { provider: 'entra', ...binding } })).binding).toEqual({ ...binding, active: true, revision: 1 });
    const bound = { agent_id: uuid(agent.id) };
    expect(await row('agent_identities', bound)).toMatchObject({ ...binding, provider: 'entra', active: true, revision: 1 });
    expect(steady(await agentRow(agent.id))).toEqual({ ...steady(before), identity_managed: true });
    await isShown({
      'Identity managed': yes,
      Enabled: yes,
      'Binding/issuer': platform.issuer,
      'Binding/tenant_id': 'ag-tenant',
      'Binding/client_id': binding.client_id,
      'Binding/service_principal_id': binding.service_principal_id,
      'Binding/active': 'true',
      'Binding/revision': '1',
    });
    // From now on it is called with a token of the issuer: a key does not do.
    await isNotThere(secret, agent.name, back);

    expect((await send(admin, 'DELETE', path)).status).toBe(204);
    expect(await row('agent_identities', bound)).toMatchObject({ ...binding, active: false, revision: 2 });
    expect(steady(await agentRow(agent.id))).toEqual({ ...steady(before), identity_managed: true, enabled: false });
    await isShown({ Enabled: no, 'Binding/active': 'false', 'Binding/revision': '2' });
    await isNotThere(secret, agent.name, back);
    for (const action of ['agent.identity.bind', 'agent.identity.unbind']) {
      expect(await rows('audit_log', { action, target_id: agent.id }), action).toHaveLength(1);
    }
  } finally {
    for (const { provider_id } of [platform, theirs]) await done(admin, 'DELETE', `${PROVIDERS}/${provider_id}`);
  }
});

proves(IDENTITY, 'whose_identities_somebody_may_not_read_are_not_found', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const theirs = await trusts(admin, org_id, 'ag-readers');
  try {
    await settled();
    const own = `${ISSUERS}?org_id=${org_id}`;
    await expect.poll(async () => (await done(admin, 'GET', own)).items).toContainEqual(theirs);
    const { id } = await done(admin, 'POST', AGENTS, { body: agentBody('ag-unread', AWAY) });

    await signIn(page, who.org_admin);
    const section = await opened(page, IDENTITY);
    // Who is of one organization is shown what that one trusts, without asking for it.
    await expect.poll(() => issuersIn(blockOf(section, 'agents/identity-providers'))).toEqual(pairsOf((await done(page.request, 'GET', own)).items));
    await refused(page.request, 'GET', ISSUERS, 404, 'not_found');
    await refused(page.request, 'GET', `${ISSUERS}?org_id=${who.other_org.org_id}`, 404, 'not_found');
    await refused(page.request, 'GET', `${AGENTS}/${id}/identity`, 404, 'not_found');

    const viewer = await sessionOf(who.platform_viewer);
    expect((await done(viewer, 'GET', own)).items).toContainEqual(theirs);
    const binding = { provider: 'entra', issuer: theirs.issuer, tenant_id: 't', client_id: 'c', service_principal_id: 's' };
    await unchanged('agent_identities', {}, async () => {
      await refused(viewer, 'PUT', `${AGENTS}/${id}/identity`, 403, 'forbidden', { body: binding });
      await refused(viewer, 'DELETE', `${AGENTS}/${id}/identity`, 403, 'forbidden');
      await refused(page.request, 'PUT', `${AGENTS}/${id}/identity`, 404, 'not_found', { body: binding });
    });

    for (const reader of ['member', 'team_admin'] as const) {
      await become(page, who[reader]);
      const theirPage = await opened(page, IDENTITY);
      await expect(theirPage.getByRole('form', { name: text('kit.chooser'), exact: true })).toBeVisible();
      await expect(blockOf(theirPage, 'agents/identity-providers'), reader).toHaveCount(0);
      await expect(theirPage.getByRole('table'), reader).toHaveCount(0);
      for (const path of [ISSUERS, own, `${AGENTS}/${id}/identity`]) await refused(page.request, 'GET', path, 404, 'not_found');
    }

    await become(page, who.admin);
    const block = blockOf(await opened(page, IDENTITY), 'agents/{id}/identity');
    await choose(block, AGENT, NOBODY);
    await says(block, 'not_found');
    await refused(admin, 'GET', `${AGENTS}/${NOBODY}/identity`, 404, 'not_found');
  } finally {
    await done(admin, 'DELETE', `${PROVIDERS}/${theirs.provider_id}`);
  }
});

const SWITCH = 'agents/kill_switch';

/** Switches agent `id` off on the page; the form, and what the gateway said. */
async function fires(page: Page, id: string): Promise<Written & { form: Locator }> {
  const form = formOf(await opened(page, SWITCH), 'kill_switch');
  await form.getByLabel(AGENT, { exact: true }).fill(id);
  return { form, ...(await wrote(page, `${AGENTS}/${id}/kill-switch`, () => press(form, 'kill_switch'))) };
}

const fired = (id: string): Promise<Row[]> => rows('audit_log', { action: 'agent.kill_switch_fired', target_id: id });

proves(SWITCH, 'switching_an_agent_off_tells_its_address_and_ends_its_calls', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { secret } = await newKey(admin, 'ag-switched');
  const back = await standIn(answerOf('still here'));
  const bell = await standIn({ json: { ok: true } });
  const word = randomUUID();
  const agent = await makeAgent(admin, 'ag-switched', back, {
    kill_switch: {
      url: `${bell.url}/off`,
      method: 'POST',
      headers: { 'x-ag-word': word },
      query_params: { why: 'drill' },
      body: { agent: 'ag-switched', off: true },
      disable_on_fire: true,
    },
  });
  await sayIs(secret, agent.name, 200);
  expect(await bell.asked()).toEqual([]);
  const held = await agentRow(agent.id);
  // What the address is sent is as secret as a password.
  for (const told of [held, await done(admin, 'GET', `${AGENTS}/${agent.id}`)]) expect(JSON.stringify(told)).not.toContain(word);

  const { form, status, body } = await fires(page, agent.id);
  expect(status).toBe(200);
  expect(body).toMatchObject({ agent_id: agent.id, method: 'POST', status_code: 200 });
  await expect.poll(async () => Object.values(await termsOf(form))).toContain('200');
  expect(await bell.asked()).toHaveLength(1);
  const rung = await lastOf(bell);
  expect(rung).toMatchObject({ method: 'POST', path: '/off', query: 'why=drill', json: { agent: 'ag-switched', off: true } });
  expect(rung.headers['x-ag-word']).toBe(word);

  const off = await agentRow(agent.id);
  expect(steady(off)).toEqual({ ...steady(held), enabled: false });
  expect(off['version']).toBe(Number(held['version']) + 1);
  const [entry, ...more] = await fired(agent.id);
  expect(more).toEqual([]);
  expect(entry?.['details']).toMatchObject({ method: 'POST', status: 200, disable_on_fire: true });
  await isNotThere(secret, agent.name, back);

  // Nothing on the page takes it back: the management API does.
  await rewrite(admin, agent, { enabled: true });
  await sayIs(secret, agent.name, 200);
  expect(await bell.asked()).toHaveLength(1);
});

proves(SWITCH, 'an_agent_stays_or_goes_as_its_switch_says_whatever_the_address_answers', async (page) => {
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const { secret } = await newKey(admin, 'ag-switches');
  const back = await standIn(answerOf('still here'));

  const bell = await standIn({ json: { ok: true } });
  const told = await makeAgent(admin, 'ag-only-told', back, { kill_switch: { url: bell.url, disable_on_fire: false } });
  await sayIs(secret, told.name, 200);
  await unchanged('agents', { id: uuid(told.id) }, async () => {
    expect((await fires(page, told.id)).status).toBe(200);
  });
  expect(await bell.asked()).toHaveLength(1);
  expect(await fired(told.id)).toHaveLength(1);
  await sayIs(secret, told.name, 200);

  // It has to stop, and it does, even when its address does not play along.
  const broken = await standIn({ status: 500, json: { why: 'busy' } });
  const stubborn = await makeAgent(admin, 'ag-stubborn', back, { kill_switch: { url: broken.url, disable_on_fire: true } });
  await sayIs(secret, stubborn.name, 200);
  const { form, status, body } = await fires(page, stubborn.id);
  expect([status, body.status_code]).toEqual([502, 500]);
  expect(await broken.asked()).toHaveLength(1);
  expect((await agentRow(stubborn.id))['enabled']).toBe(false);
  await isNotThere(secret, stubborn.name, back);
  const alert = form.getByRole('alert').first();
  await expect(alert).toBeVisible();
  await lacking('D59', /http_error/, () => expect(alert).not.toContainText('http_error', { timeout: 3_000 }));

  const lost = await makeAgent(admin, 'ag-lost', back, { kill_switch: { url: 'http://127.0.0.1:1/off', disable_on_fire: true } });
  const unheard = await send(admin, 'POST', `${AGENTS}/${lost.id}/kill-switch`);
  expect([unheard.status, unheard.body.status_code ?? null]).toEqual([502, null]);
  expect((await agentRow(lost.id))['enabled']).toBe(false);

  const plain = await makeAgent(admin, 'ag-unswitched', back);
  await unchanged('agents', { id: uuid(plain.id) }, async () => {
    const none = await fires(page, plain.id);
    expect([none.status, none.body.error.code]).toEqual([400, 'kill_switch_not_configured']);
    await says(none.form, 'kill_switch_not_configured');
  });
  expect(await fired(plain.id)).toEqual([]);
  await sayIs(secret, plain.name, 200);
});

proves(SWITCH, 'nobody_switches_off_what_is_not_theirs', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const { org_admin, member } = who;
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'ag-switch-brain');
  await settled();
  const bell = await standIn({ json: { ok: true } });
  const kill_switch = { url: bell.url, disable_on_fire: true };
  const agent = await makeAgent(admin, 'ag-kept-on', await standIn(answerOf('still here')), { kill_switch });
  const own = await sessionOf(member);
  const mine = await done(own, 'POST', AGENTS, {
    body: definitionBody('ag-mine', model.name, org_admin.org_id, { owner_team_id: member.team_id, owner_user_id: member.user_id }),
  });
  await unchanged('agents', {}, async () => {
    const path = `${AGENTS}/${agent.id}/kill-switch`;
    for (const reader of ['platform_viewer', 'org_admin'] as const) await refused(await sessionOf(who[reader]), 'POST', path, 403, 'forbidden');
    // Whoever may not even read it is told that there is none.
    for (const reader of ['team_admin', 'member', 'billing_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'POST', path, 404, 'not_found');
    }
    await refused(admin, 'POST', `${AGENTS}/${NOBODY}/kill-switch`, 404, 'not_found');
    await signIn(page, member);
    const none = await fires(page, mine.id);
    expect([none.status, none.body.error.code]).toEqual([400, 'kill_switch_not_configured']);
  });
  expect(await bell.asked()).toEqual([]);
  expect(await fired(agent.id)).toEqual([]);
  await become(page, who.platform_viewer);
  await isNotOffered(page, SWITCH);
});
const HUB_ROW: Row = { namespace: 'hub' };
const AGENT_HUB = '/public/agent_hub';
const MODEL_HUB = '/public/model_hub';

/** What somebody without a name is told at `path`. An address asks no more than sixty times in a minute: who has
 * asked too often waits for the next one. */
async function anybody(path: string): Promise<{ status: number; said: string }> {
  const ask = async () => {
    const reply = await fetch(`${people().base_url}${path}`);
    return { status: reply.status, said: await reply.text() };
  };
  let last = await ask();
  const isTold = async () => last.status !== 429 || (last = await ask()).status !== 429;
  await expect.poll(isTold, { timeout: 75_000, intervals: [5_000] }).toBe(true);
  return last;
}

/** The entry of the list at `path` that `is` picks, as anybody reads it; `undefined` when there is none. */
async function publicEntry(path: string, is: (entry: Row) => boolean): Promise<Row | undefined> {
  const { status, said } = await anybody(path);
  expect(status, said).toBe(200);
  return (JSON.parse(said) as { items: Row[] }).items.find(is);
}

/** What `path` is answered with once the gateway goes by what was changed. */
const isAnswered = (path: string, status: number): Promise<void> =>
  expect.poll(async () => (await anybody(path)).status, { timeout: 80_000 }).toBe(status);

/** Shows `see` the catalog in a browser that nobody is signed in with, and that remembers no answer of before. */
async function stranger(page: Page, see: (its: Page) => Promise<void>): Promise<void> {
  const browser = page.context().browser();
  if (browser === null) throw new Error('the page is of no browser');
  const context = await browser.newContext({ locale: 'en-US' });
  try {
    const its = await context.newPage();
    its.setDefaultTimeout(15_000);
    let late = 0;
    its.on('response', (reply) => {
      if (reply.status() === 429) late += 1;
    });
    await expect(async () => {
      late = 0;
      await its.goto(consoleUrl('/model_hub'), { waitUntil: 'networkidle' });
      expect(late).toBe(0);
    }).toPass({ timeout: 80_000, intervals: [10_000] });
    await see(its);
  } finally {
    await context.close();
  }
}

/** The list of the catalog that is read from `path`. */
const catalogOf = async (its: Page, path: string): Promise<Locator> =>
  (await openSection(its, 'model_hub', 'public_catalog_cards')).getByRole('group', { name: path, exact: true });

const PUBLISH = 'agents/make_public';

/** Says on the page who sees agent `id`; the form, and what the gateway said. */
async function shows(page: Page, id: string, visibility: 'public' | 'private'): Promise<Written & { form: Locator }> {
  const form = formOf(await opened(page, PUBLISH), 'set_visibility');
  await form.getByLabel(AGENT, { exact: true }).fill(id);
  await fieldOf(form, 'visibility').selectOption(visibility);
  return { form, ...(await wrote(page, `${AGENTS}/${id}/visibility`, () => press(form, 'set_visibility'))) };
}

proves(PUBLISH, 'a_published_agent_is_found_by_a_stranger_while_it_is_on', async (page) => {
  // A stranger who asked too often waits for the next minute, once or twice.
  test.setTimeout(420_000);
  const admin = await sessionOf(people().admin);
  const back = await standIn(answerOf('pleased to meet you'));
  const { secret } = await newKey(admin, 'ag-known');
  const agent = await makeAgent(admin, 'ag-known', back);
  const listed = () => publicEntry(AGENT_HUB, ({ name }) => name === agent.name);
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await isAnswered(AGENT_HUB, 200);
    expect(await listed()).toBeUndefined();
    const held = await agentRow(agent.id);

    await signIn(page, people().admin);
    const becomes = async (visibility: 'public' | 'private') => {
      const { sent, status, body } = await shows(page, agent.id, visibility);
      expect([sent, status, body.visibility]).toEqual([{ visibility }, 200, visibility]);
    };
    await becomes('public');
    const open = await agentRow(agent.id);
    expect(steady(open)).toEqual({ ...steady(held), visibility: 'public', public: true });
    expect(open['version']).toBe(Number(held['version']) + 1);
    expect(await rows('audit_log', { action: 'agent.set_visibility', target_id: agent.id })).toHaveLength(1);

    await expect.poll(async () => (await listed())?.['name'], { timeout: 80_000 }).toBe(agent.name);
    const entry = await listed();
    expect(new URL(String(entry?.['url'])).pathname).toBe(`/a2a/${agent.id}`);
    expect(JSON.stringify(entry)).not.toContain(back.url);
    await stranger(page, async (its) => {
      const list = await catalogOf(its, AGENT_HUB);
      await expect(rowButton(list, text('actions.details'), agent.name)).toBeVisible();
      await expect(list).not.toContainText(back.url);
    });
    // The address that is told is one that whoever has a key can call.
    const path = new URL(String(entry?.['url'])).pathname;
    expect((await sayIs(secret, path.slice('/a2a/'.length), 200)).body.result.parts[0].text).toBe('pleased to meet you');

    await rewrite(admin, agent, { enabled: false });
    await expect.poll(listed, { timeout: 80_000 }).toBeUndefined();
    await rewrite(admin, agent, { enabled: true });
    await expect.poll(async () => (await listed())?.['name'], { timeout: 80_000 }).toBe(agent.name);
    await becomes('private');
    await expect.poll(listed, { timeout: 80_000 }).toBeUndefined();
    await becomes('public');
    await expect.poll(async () => (await listed())?.['name'], { timeout: 80_000 }).toBe(agent.name);
    await done(admin, 'DELETE', `${AGENTS}/${agent.id}`);
    await expect.poll(listed, { timeout: 80_000 }).toBeUndefined();
    await stranger(page, async (its) => {
      const section = await openSection(its, 'model_hub', 'public_catalog_cards');
      await expect(section.getByRole('group', { name: MODEL_HUB, exact: true })).toBeVisible();
      await expect(section.getByText(text('hub.agents_off'), { exact: true })).toHaveCount(0);
      await expect(section.getByText(agent.name, { exact: true })).toHaveCount(0);
    });
    await hubIs(admin, CLOSED_HUB);
    await isAnswered(AGENT_HUB, 404);
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(PUBLISH, 'only_the_platform_publishes_and_only_what_is_its_own', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  await signIn(page, who.admin);
  const admin = page.request;
  const theirs = await done(admin, 'POST', AGENTS, { body: agentBody('ag-private', AWAY, { owner_org_id: who.org_admin.org_id }) });
  const ours = await done(admin, 'POST', AGENTS, { body: agentBody('ag-unpublished', AWAY) });
  await grantTo(admin, ours.id);
  await unchanged('agents', {}, async () => {
    const { form, status, body } = await shows(page, theirs.id, 'public');
    expect([status, body.error.code]).toEqual([409, 'not_global']);
    await saysWhy(form);
    const visibilityOf = (id: string) => `${AGENTS}/${id}/visibility`;
    const path = visibilityOf(ours.id);
    const { version } = ours;
    const asked = { visibility: 'public' };
    await refused(admin, 'PUT', path, 428, 'precondition_required', { body: asked });
    await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(version) + 1, body: asked });
    await refused(admin, 'PUT', visibilityOf(NOBODY), 404, 'not_found', { version: 1, body: asked });
    for (const reader of ['platform_viewer', 'org_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'PUT', path, 403, 'forbidden', { version, body: asked });
    }
    // Whoever may not even read it is told that there is none.
    for (const reader of ['team_admin', 'member', 'billing_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'PUT', path, 404, 'not_found', { version, body: asked });
    }
  });
  for (const reader of ['platform_viewer', 'org_admin', 'team_admin', 'member'] as const) {
    await become(page, who[reader]);
    await isNotOffered(page, PUBLISH);
  }
});

const AGENT_KEYS = 'agents/agent_keys';
const KEYS = '/admin/v1/keys';

/** The keys of agent `id` on the page, and the form that makes one more. */
async function keysOf(page: Page, id: string): Promise<{ list: Locator; form: Locator }> {
  const section = await opened(page, AGENT_KEYS);
  await choose(section, AGENT, id);
  return { list: blockOf(section, 'keys?agent_id'), form: formOf(section, 'create_agent_key') };
}

/** How the control of an instant has `at`: by the clock of whoever fills it in. */
const clockOf = (at: Date): string => new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);

proves(AGENT_KEYS, 'a_key_of_an_agent_is_made_and_works_until_it_is_ended', async (page) => {
  test.setTimeout(120_000);
  const { team_id, user_id, org_id } = people().org_admin;
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'ag-key-model');
  const agent = await makeAgent(admin, 'ag-keyed', await standIn(answerOf('hello')));
  const project = await done(admin, 'POST', '/admin/v1/projects', { body: { team_id, name: 'ag-project' } });
  const path = `${AGENTS}/${agent.id}/keys`;
  expect((await call(`sk-${randomUUID()}`, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: 'hello' }] })).status).toBe(401);

  const { form } = await keysOf(page, agent.id);
  const ends = new Date(Math.ceil(Date.now() / 60_000) * 60_000 + 86_400_000);
  await fieldOf(form, 'name').fill('ag-of-the-agent');
  await fieldOf(form, 'team_id').fill(team_id);
  await form.getByRole('checkbox', { name: text('create_key.scope.inference'), exact: true }).check();
  await form.getByRole('checkbox', { name: text('create_key.scope.mcp'), exact: true }).check();
  await fieldOf(form, 'project_id').fill(project.id);
  await fieldOf(form, 'expires_at').fill(clockOf(ends));
  await fieldOf(form, 'owner').fill(JSON.stringify({ user_id }));
  const { sent, status, body } = await wrote(page, path, () => press(form, 'create_agent_key'));
  expect(status).toBe(201);
  expect(sent).toMatchObject({ name: 'ag-of-the-agent', team_id, project_id: project.id, owner: { user_id } });
  const secret = await secretShown(page);
  const id: string = body.key_id;
  const held = await keyRow(id);
  expect(held).toMatchObject({
    name: 'ag-of-the-agent',
    agent_id: uuid(agent.id),
    org_id: uuid(org_id),
    team_id: uuid(team_id),
    project_id: uuid(project.id),
    owner_user_id: uuid(user_id),
    key_prefix: secret.slice(3, 11),
    state: 'active',
  });
  expect((held['scopes'] as string[]).sort()).toEqual(['inference', 'mcp']);
  expect(Date.parse(String(held['expires_at']))).toBe(ends.getTime());
  expect(JSON.stringify(held)).not.toContain(secret);

  const other = await done(admin, 'POST', path, { body: { team_id, name: 'ag-another', scopes: ['inference'], owner: { user_id } } });
  await newKey(admin, 'ag-of-nobody');
  const { list } = await keysOf(page, agent.id);
  await expect.poll(async () => (await idsIn(list)).sort()).toEqual([id, other.key_id].sort());
  expect(idsOf(await rows('api_keys', { agent_id: uuid(agent.id) }))).toEqual([id, other.key_id].sort());
  expect((await everyItem(admin, `${KEYS}?agent_id=${agent.id}`)).map((key) => key.id).sort()).toEqual([id, other.key_id].sort());
  expect(await saysOf(list, id)).toMatchObject({ Name: expect.stringContaining('ag-of-the-agent') });
  await expect(page.getByRole('main')).not.toContainText(secret);

  await chatIs(secret, model.name, 200);
  await expect.poll(async () => (await rows('spend_events', { key_id: uuid(id) })).length, { timeout: 30_000 }).toBeGreaterThan(0);
  // What it asks for is put down to the agent it is of.
  for (const event of await rows('spend_events', { key_id: uuid(id) })) {
    expect(event).toMatchObject({ agent_actor_id: uuid(agent.id), agent_billing_id: uuid(agent.id), agent_target_id: null });
  }
  await done(admin, 'POST', `${KEYS}/${id}/block`);
  await chatIs(secret, model.name, 401);
  await done(admin, 'POST', `${KEYS}/${id}/unblock`);
  await chatIs(secret, model.name, 200);
  await done(admin, 'POST', `${KEYS}/${id}/revoke`);
  await chatIs(secret, model.name, 401);
});

proves(AGENT_KEYS, 'nobody_makes_a_key_of_an_agent_that_is_not_theirs', async (page) => {
  test.setTimeout(180_000);
  const who = people();
  const { org_admin, other_org } = who;
  const { team_id, org_id, user_id } = org_admin;
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'ag-key-brain');
  await settled();
  const global = await done(admin, 'POST', AGENTS, { body: agentBody('ag-key-global', AWAY) });
  await grantTo(admin, global.id);
  await signIn(page, org_admin);
  const own = await done(page.request, 'POST', AGENTS, { body: definitionBody('ag-key-own', model.name, org_id) });
  const keyBody = { team_id, name: 'ag-never', scopes: ['inference'] };
  const at = (id: string) => `${AGENTS}/${id}/keys`;

  // An organization makes the keys of the agents it has.
  const { form } = await keysOf(page, own.id);
  await fieldOf(form, 'name').fill('ag-own-key');
  await fieldOf(form, 'team_id').fill(team_id);
  await form.getByRole('checkbox', { name: text('create_key.scope.inference'), exact: true }).check();
  expect((await wrote(page, at(own.id), () => press(form, 'create_agent_key'))).status).toBe(201);
  const secret = await secretShown(page);
  expect(await row('api_keys', { name: 'ag-own-key' })).toMatchObject({ agent_id: uuid(own.id), org_id: uuid(org_id) });
  await chatIs(secret, model.name, 200);

  await unchanged('api_keys', { name: 'ag-never' }, async () => {
    const { form: empty } = await keysOf(page, own.id);
    const asked: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST') asked.push(request.url());
    });
    await fieldOf(empty, 'name').fill('ag-never');
    await fieldOf(empty, 'team_id').fill(team_id);
    await press(empty, 'create_agent_key');
    // What the key may do has to be said: the browser keeps the form until it is.
    const first = empty.getByRole('checkbox', { name: text('create_key.scope.inference'), exact: true });
    await expect.poll(() => first.evaluate((box: HTMLInputElement) => box.validationMessage)).toBe(text('kit.atLeastOne'));
    expect(asked).toEqual([]);

    await refused(page.request, 'POST', at(global.id), 403, 'forbidden', { body: keyBody });
    await refused(page.request, 'POST', at(NOBODY), 403, 'forbidden', { body: keyBody });
    await refused(admin, 'POST', at(NOBODY), 404, 'not_found', { body: keyBody });
    // Not even the platform has the key of one organization act as the agent of another.
    const foreign = { ...keyBody, team_id: other_org.team_id, owner: { user_id: who.dual.user_id } };
    await refused(admin, 'POST', at(own.id), 403, 'forbidden', { body: foreign });
    for (const reader of ['platform_viewer', 'team_admin', 'member', 'billing_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'POST', at(own.id), 403, 'forbidden', { body: { ...keyBody, owner: { user_id } } });
    }
    for (const reader of ['team_admin', 'member'] as const) {
      await become(page, who[reader]);
      const offered = (await keysOf(page, own.id)).form;
      await expect(offered).toBeVisible();
      // They are offered what they are always refused.
      await lacking('D79', /Received: +[1-9]/, () => expect(offered).toHaveCount(0, { timeout: 3_000 }));
    }
  });
  await become(page, who.platform_viewer);
  const section = await opened(page, AGENT_KEYS);
  await choose(section, AGENT, own.id);
  await expect(section.getByRole('table')).toBeVisible();
  await expect(formOf(section, 'create_agent_key')).toHaveCount(0);
});

const SPEND = 'agents/agent_spend';

/** The spend of agent `id` in the thirty days that the page opens with. */
const spendPath = (id: string): string => `/admin/v1/spend?scope_type=agent&scope_id=${id}&from=${dayIn(-29)}&to=${dayIn(1)}`;

/** How many calls the table in `section` counts, and what they cost. */
async function figuresIn(section: Locator): Promise<number[]> {
  const cells = await tableFigures(section.getByRole('table').first(), []);
  const of = (column: string) =>
    cells.filter((cell) => cell.column === text(`columns.${column}`)).reduce((sum, { value }) => sum + Math.round(Number(value.replace(/[^\d.]/g, '')) * 1e9), 0) / 1e9;
  return [of('requests'), of('cost')];
}

/** The spend of agent `id`, read anew. */
async function spendOf(page: Page, id: string): Promise<Locator> {
  const section = await opened(page, SPEND);
  await choose(section, AGENT, id);
  return section;
}

proves(SPEND, 'what_an_agent_cost_is_what_it_was_called_for', async (page) => {
  test.setTimeout(180_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'ag-spend-model');
  const agent = await makeAgent(admin, 'ag-paid', await standIn(answerOf('that will be a quarter')), { price: { cost_per_query: '0.25' } });
  const idle = await makeAgent(admin, 'ag-idle', await standIn(answerOf('nobody asks')), { price: { cost_per_query: '0.25' } });
  const key = await newKey(admin, 'ag-payer');
  const events = () => rows('spend_events', { agent_target_id: uuid(agent.id) });
  const rolled = () => rows('spend_rollups', { resource_kind: 'agent', resource_id: uuid(agent.id), scope_type: 'org_team', period_type: 'day' });
  /** The events, their sums, the management API and the page all say that there were `requests` for `cost`. */
  const isBooked = async (requests: number, cost: number) => {
    await expect.poll(async () => total(await rolled(), 'requests'), { timeout: 30_000 }).toBe(requests);
    expect(total(await rolled(), 'cost')).toBe(cost);
    const booked = await events();
    expect([booked.length, total(booked, 'cost')]).toEqual([requests, cost]);
    for (const event of booked) expect(event).toMatchObject({ key_id: uuid(key.id), agent_actor_id: null, agent_billing_id: uuid(agent.id) });
    const { items } = await done(admin, 'GET', spendPath(agent.id));
    expect([total(items, 'requests'), total(items, 'cost')]).toEqual([requests, cost]);
    const section = await spendOf(page, agent.id);
    await expect.poll(() => figuresIn(section)).toEqual([requests, cost]);
  };
  await sayIs(key.secret, agent.name, 200);
  expect((await say(key.secret, agent.name)).status).toBe(200);
  await isBooked(2, 0.5);
  expect((await say(key.secret, agent.name)).status).toBe(200);
  await isBooked(3, 0.75);

  // What an agent asks of a model with a key of its own is not a call of the agent.
  const acting = await done(admin, 'POST', `${AGENTS}/${agent.id}/keys`, {
    body: { team_id: people().org_admin.team_id, name: 'ag-acting', scopes: ['inference'], owner: { user_id: people().org_admin.user_id } },
  });
  await chatIs(acting.secret, model.name, 200);
  await expect.poll(async () => (await rows('spend_events', { key_id: uuid(acting.key_id) })).length, { timeout: 30_000 }).toBeGreaterThan(0);
  await isBooked(3, 0.75);

  expect((await done(admin, 'GET', spendPath(idle.id))).items).toEqual([]);
  const section = await spendOf(page, idle.id);
  const nothing = section.getByText(text('table.empty'), { exact: true }).or(section.getByText(text('kit.emptyWindow'), { exact: true }));
  await expect(nothing.first()).toBeVisible();
  await expect(section.getByRole('alert')).toHaveCount(0);
});

proves(SPEND, 'the_spend_of_an_agent_is_for_whoever_may_read_it', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const agent = await makeAgent(admin, 'ag-paid-quietly', await standIn(answerOf('hush')), { price: { cost_per_query: '0.25' } });
  const key = await newKey(admin, 'ag-quiet');
  await sayIs(key.secret, agent.name, 200);
  const cost = async (as: APIRequestContext) => total((await done(as, 'GET', spendPath(agent.id))).items, 'cost');
  await expect.poll(() => cost(admin), { timeout: 30_000 }).toBe(0.25);
  for (const reader of ['platform_viewer', 'billing_admin'] as const) expect(await cost(await sessionOf(who[reader])), reader).toBe(0.25);

  const model = await makeModel(admin, 'ag-spend-brain');
  await settled();
  await signIn(page, who.org_admin);
  const own = await done(page.request, 'POST', AGENTS, { body: definitionBody('ag-spend-own', model.name, who.org_admin.org_id) });
  // Whoever has an agent reads what it cost; what the platform has is not theirs, however often they call it.
  const { items } = await done(page.request, 'GET', spendPath(own.id));
  const section = await spendOf(page, own.id);
  await expect(section.getByRole('table').or(section.getByText(text('kit.emptyWindow'), { exact: true })).first()).toBeVisible();
  await expect(section.getByRole('alert')).toHaveCount(0);
  expect(items).toEqual([]);
  await refused(page.request, 'GET', spendPath(agent.id), 404, 'not_found');
  await refused(page.request, 'GET', spendPath(NOBODY), 404, 'not_found');
  await says(await spendOf(page, NOBODY), 'not_found');
  for (const reader of ['member', 'team_admin'] as const) {
    await refused(await sessionOf(who[reader]), 'GET', spendPath(agent.id), 404, 'not_found');
  }
});

const TOGGLES = 'model-hub-table/visibility_toggles_for_groups_agents_servers';
const GROUPS = '/admin/v1/model-groups';

/** The control of the setting `path` of the catalog. */
const control = (form: Locator, role: 'textbox' | 'checkbox', path: string): Locator =>
  form.getByRole(role, { name: text(`settings.hub.${path}`), exact: true });

const saveHub = (form: Locator): Promise<Written> => wrote(form.page(), HUB, () => press(form, 'save'));

const visibilityPath = (group: string): string => `${GROUPS}/${group}/visibility`;

/** Opens group `id` in the list of the page; the form that says who sees it. */
async function markOf(page: Page, id: string): Promise<Locator> {
  const list = blockOf(await opened(page, TOGGLES), 'model-groups');
  return formOf(await openRow(list, id), 'set_visibility');
}

/** Says in `form` who sees its group; what was sent, and what the gateway said. */
async function marks(form: Locator, id: string, visibility: 'public' | 'private'): Promise<Written> {
  await fieldOf(form, 'visibility').selectOption(visibility);
  return wrote(form.page(), visibilityPath(id), () => press(form, 'set_visibility'));
}

/** `form` says that somebody else was faster, and takes the latest version when it is told to. */
async function loadsLatest(form: Locator, { status, body }: Written): Promise<void> {
  expect([status, body.error.code]).toEqual([409, 'version_conflict']);
  await expect(form.getByRole('alert').filter({ hasText: text('shell.conflict') })).toBeVisible();
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(form.getByRole('alert')).toHaveCount(0);
}

proves(TOGGLES, 'a_model_is_shown_to_strangers_while_it_and_the_catalog_are_public', async (page) => {
  // A stranger who asked too often waits for the next minute, once or twice.
  test.setTimeout(300_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'ag-shown');
  const { secret } = await newKey(admin, 'ag-shown');
  const kept = { introduction: `Welcome, ${randomUUID()}`, useful_links: ['https://guide.invalid/start'] };
  const listed = () => publicEntry(MODEL_HUB, ({ model_group }) => model_group === model.name);
  const switches = async () => formOf(blockOf(await opened(page, TOGGLES), 'hub-settings'), 'save');
  /** Turns the catalog on or off on the page, which leaves the words of it alone. */
  const turns = async (on: boolean) => {
    const before = await row('settings', HUB_ROW);
    const form = await switches();
    const box = control(form, 'checkbox', 'public_catalog');
    await expect(box).toBeChecked({ checked: !on });
    await box.setChecked(on);
    const { sent, status } = await saveHub(form);
    expect([sent, status]).toEqual([{ public_catalog: on, ...kept }, 200]);
    await saved(form);
    const now = await row('settings', HUB_ROW);
    expect([now['value'], now['version']]).toEqual([sent, Number(before['version']) + 1]);
    await expect(control(await switches(), 'checkbox', 'public_catalog')).toBeChecked({ checked: on });
  };
  /** Says on the page who sees the model, which is all that changes of it. */
  const shows = async (visibility: 'public' | 'private') => {
    const before = await row('model_groups', { id: uuid(model.group) });
    const form = await markOf(page, model.group);
    const { sent, status } = await marks(form, model.group, visibility);
    expect([sent, status]).toEqual([{ visibility }, 200]);
    await saved(form);
    const now = await row('model_groups', { id: uuid(model.group) });
    expect(steady(now)).toEqual({ ...steady(before), public: visibility === 'public' });
    expect(now['version']).toBe(Number(before['version']) + 1);
    const list = blockOf(await opened(page, TOGGLES), 'model-groups');
    expect((await saysOf(list, model.group))[text('columns.visibility')]?.toLowerCase()).toBe(visibility);
  };
  try {
    await hubIs(admin, { ...CLOSED_HUB, ...kept });
    await isAnswered(MODEL_HUB, 404);
    await signIn(page, people().admin);
    await turns(true);
    await isAnswered(MODEL_HUB, 200);
    expect(await listed()).toBeUndefined();

    await shows('public');
    await expect.poll(listed, { timeout: 80_000 }).toMatchObject({ model_group: model.name, providers: ['openai'] });
    await stranger(page, async (its) => {
      await expect(rowButton(await catalogOf(its, MODEL_HUB), text('actions.details'), model.name)).toBeVisible();
    });
    // Who may read of a model and who may call it are two things.
    await chatIs(secret, model.name, 200);
    await shows('private');
    await expect.poll(listed, { timeout: 80_000 }).toBeUndefined();
    await chatIs(secret, model.name, 200);

    await shows('public');
    await expect.poll(async () => (await listed())?.['model_group'], { timeout: 80_000 }).toBe(model.name);
    await turns(false);
    await isAnswered(MODEL_HUB, 404);
    await stranger(page, async (its) => {
      const section = await openSection(its, 'model_hub', 'public_catalog_cards');
      await expect(section.getByText(text('hub.off'), { exact: true })).toBeVisible();
      await expect(section.getByText(model.name, { exact: true })).toHaveCount(0);
    });
    await shows('private');
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(TOGGLES, 'nobody_shows_to_strangers_what_is_not_theirs', async (page) => {
  test.setTimeout(240_000);
  const who = people();
  const { org_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const model = await makeModel(admin, 'ag-unshown');
  const path = visibilityPath(model.group);
  const kept = { ...CLOSED_HUB, public_catalog: true };
  try {
    await hubIs(admin, kept);
    const { version: hub } = await done(admin, 'GET', HUB);
    const { version } = await done(admin, 'GET', `${GROUPS}/${model.group}`);
    await unchanged('settings', HUB_ROW, async () => {
      await unchanged('model_groups', {}, async () => {
        await refused(admin, 'PUT', path, 400, 'invalid_request', { version, body: { visibility: 'everybody' } });
        await refused(admin, 'PUT', path, 409, 'version_conflict', { version: Number(version) + 1, body: { visibility: 'public' } });
        await refused(admin, 'PUT', visibilityPath(NOBODY), 404, 'not_found', { version: 1, body: { visibility: 'public' } });
        await refused(admin, 'PUT', HUB, 409, 'version_conflict', { version: Number(hub) + 1, body: CLOSED_HUB });
        for (const reader of ['platform_viewer', 'org_admin', 'team_admin', 'member', 'billing_admin'] as const) {
          const as = await sessionOf(who[reader]);
          await refused(as, 'PUT', HUB, 403, 'forbidden', { version: hub, body: CLOSED_HUB });
          await refused(as, 'PUT', path, 403, 'forbidden', { version, body: { visibility: 'public' } });
        }
      });
    });

    await signIn(page, who.platform_viewer);
    const form = formOf(blockOf(await opened(page, TOGGLES), 'hub-settings'), 'save');
    await expect(control(form, 'checkbox', 'public_catalog')).toBeChecked();
    await expect(control(form, 'checkbox', 'public_catalog')).toBeDisabled();
    await expect(form.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
    const panel = await openedRow(blockOf(await opened(page, TOGGLES), 'model-groups'), model.group);
    await expect(panel.getByRole('button', { name: text('actions.set_visibility'), exact: true })).toHaveCount(0);

    // What an organization has is not for everybody, not even when its administrator says so.
    await become(page, who.org_admin);
    const own = await done(page.request, 'POST', GROUPS, { body: { owner_org_id: org_id, name: 'ag-of-one-organization' } });
    const section = await opened(page, TOGGLES);
    await expect(section.getByRole('table')).toBeVisible();
    await expect(blockOf(section, 'hub-settings')).toHaveCount(0);
    await unchanged('model_groups', { id: uuid(own.id) }, async () => {
      const mark = formOf(await openRow(section, own.id), 'set_visibility');
      const { status, body } = await marks(mark, own.id, 'public');
      expect([status, body.error.code, body.error.details.fields[0].path]).toEqual([422, 'validation_failed', 'public']);
      await says(mark, 'validation_failed');
    });
    await settled();
    expect(await publicEntry(MODEL_HUB, ({ model_group }) => model_group === 'ag-of-one-organization')).toBeUndefined();

    for (const reader of ['team_admin', 'member', 'billing_admin'] as const) await isClosedTo(page, TOGGLES, who[reader]);
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(TOGGLES, 'what_somebody_else_changed_meanwhile_is_not_undone', async (page) => {
  test.setTimeout(120_000);
  await signIn(page, people().admin);
  const admin = page.request;
  const model = await makeModel(admin, 'ag-contested');
  try {
    await hubIs(admin, CLOSED_HUB);
    const form = formOf(blockOf(await opened(page, TOGGLES), 'hub-settings'), 'save');
    await control(form, 'checkbox', 'public_catalog').check();
    const faster = { ...CLOSED_HUB, introduction: `Faster, ${randomUUID()}` };
    await hubIs(admin, faster);
    await unchanged('settings', HUB_ROW, async () => loadsLatest(form, await saveHub(form)));
    await control(form, 'checkbox', 'public_catalog').check();
    expect(await saveHub(form)).toMatchObject({ sent: { ...faster, public_catalog: true }, status: 200 });

    const mark = await markOf(page, model.group);
    await expect(fieldOf(mark, 'visibility')).toBeVisible();
    const { version } = await done(admin, 'GET', `${GROUPS}/${model.group}`);
    await done(admin, 'PUT', visibilityPath(model.group), { version, body: { visibility: 'public' } });
    await unchanged('model_groups', { id: uuid(model.group) }, async () => {
      const { status, body } = await marks(mark, model.group, 'private');
      expect([status, body.error.code]).toEqual([409, 'version_conflict']);
      await says(mark, text('shell.conflict'));
    });
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(TOGGLES, 'every_model_is_on_some_page_of_the_list', async (page) => {
  // The list has more than one page only once there are more than fifty.
  test.setTimeout(180_000);
  const { admin: root, org_admin, other_org } = people();
  const admin = await sessionOf(root);
  const { org_id } = org_admin;
  for (let n = 0; n < 51; n += 1) await done(admin, 'POST', GROUPS, { body: { owner_org_id: org_id, name: `ag-many-${n}` } });
  const foreign = await done(admin, 'POST', GROUPS, { body: { owner_org_id: other_org.org_id, name: 'ag-many-elsewhere' } });
  const shownTo = async (): Promise<string[]> => {
    const place = async () => {
      const section = await opened(page, TOGGLES);
      const block = blockOf(section, 'model-groups');
      // Whoever has no settings here is shown the list alone, without a title of its own.
      await expect(section.getByRole('table')).toBeVisible();
      return (await block.count()) > 0 ? block : section;
    };
    const shown = await everyRow(await place(), GROUPS, place);
    expect(new Set(shown).size).toBe(shown.length);
    return [...shown].sort();
  };
  await signIn(page, root);
  expect(await shownTo()).toEqual(idsOf(await rows('model_groups', { deleted_at: null })));
  await become(page, org_admin);
  const theirs = await shownTo();
  expect(theirs).toEqual(expect.arrayContaining(idsOf(await rows('model_groups', { owner_org: uuid(org_id), deleted_at: null }))));
  expect(theirs).not.toContain(foreign.id);
  expect(theirs).toEqual((await everyItem(page.request, GROUPS)).map(({ id }) => id).sort());
});

proves(TOGGLES, 'agents_and_servers_have_a_place_beside_the_models', async (page) => {
  await signIn(page, people().admin);
  await makeModel(page.request, 'ag-beside');
  const asked: string[] = [];
  page.on('request', (request) => {
    asked.push(new URL(request.url()).pathname);
  });
  const section = await opened(page, TOGGLES);
  await expect(blockOf(section, 'model-groups').getByRole('table')).toBeVisible();
  expect(asked).toContain(GROUPS);
  // Whatever way it shows whether they are public, it has to read them first.
  await lacking('D200', new RegExp(`Received: .*"${GROUPS}"`), () =>
    expect.poll(() => asked, { timeout: 3_000 }).toEqual(expect.arrayContaining([AGENTS, '/admin/v1/mcp-servers'])),
  );
});

const WORDS = 'model-hub-table/useful_links_and_intro';
const HUB_INFO = `${MODEL_HUB}/info`;

/** The form of the words of the catalog, read anew. */
const wordsOf = async (page: Page): Promise<Locator> => formOf(await opened(page, WORDS), 'save');

proves(WORDS, 'what_is_written_is_read_by_strangers_until_it_is_emptied', async (page) => {
  // A stranger who asked too often waits for the next minute, once or twice.
  test.setTimeout(300_000);
  const admin = await sessionOf(people().admin);
  const introduction = `Welcome to our models, ${randomUUID()}`;
  const links = ['https://guide.invalid/start', 'https://help.invalid/ask?of=models'];
  const told = async () => {
    const { introduction: words, useful_links } = JSON.parse((await anybody(HUB_INFO)).said) as Row;
    return { introduction: words ?? null, useful_links };
  };
  /** Writes the words on the page and saves them; the settings are what was typed. */
  const writes = async (words: string, some: readonly string[]) => {
    const form = await wordsOf(page);
    await control(form, 'textbox', 'introduction').fill(words);
    await control(form, 'textbox', 'useful_links').fill(some.join('\n'));
    const { sent, status } = await saveHub(form);
    expect([sent, status]).toEqual([{ public_catalog: true, introduction: words === '' ? null : words, useful_links: some }, 200]);
    await saved(form);
    expect((await row('settings', HUB_ROW))['value']).toEqual(sent);
    const again = await wordsOf(page);
    await expect(control(again, 'textbox', 'introduction')).toHaveValue(words);
    await expect(control(again, 'textbox', 'useful_links')).toHaveValue(some.join('\n'));
  };
  /** A stranger reads the words, or none of them. */
  const isRead = (due: boolean) =>
    stranger(page, async (its) => {
      const section = await openSection(its, 'model_hub', 'works_without_login_when_enabled');
      const places = [introduction, ...links].map((words) => section.getByText(words, { exact: true }));
      if (!due) await expect(await catalogOf(its, MODEL_HUB)).toBeVisible();
      for (const place of places) await expect(place).toHaveCount(due ? 1 : 0);
    });
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await isAnswered(HUB_INFO, 200);
    expect(await told()).toEqual({ introduction: null, useful_links: [] });
    await signIn(page, people().admin);
    await writes(introduction, links);
    await expect.poll(told, { timeout: 80_000 }).toEqual({ introduction, useful_links: links });
    await isRead(true);
    await writes('', []);
    await expect.poll(told, { timeout: 80_000 }).toEqual({ introduction: null, useful_links: [] });
    await isRead(false);
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(WORDS, 'what_is_no_address_and_whoever_may_not_write_changes_nothing', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  await signIn(page, who.admin);
  // The page is somebody else's at the end, when the settings are put back.
  const admin = await sessionOf(who.admin);
  const kept = { public_catalog: false, introduction: `Kept, ${randomUUID()}`, useful_links: ['https://guide.invalid/kept'] };
  const many = (count: number) => Array.from({ length: count }, (_, n) => `https://guide.invalid/${n}`);
  try {
    // A hundred links are as many as there may be.
    await hubIs(admin, { ...kept, useful_links: many(100) });
    await hubIs(admin, kept);
    const { version } = await done(admin, 'GET', HUB);
    await unchanged('settings', HUB_ROW, async () => {
      const form = await wordsOf(page);
      const links = control(form, 'textbox', 'useful_links');
      await links.fill('http://guide.invalid/plain');
      await press(form, 'save');
      // What is wrong is said of the links, and of nothing else.
      await expect(links).toHaveAttribute('aria-invalid', 'true');
      await expect(links).toHaveAccessibleDescription(/must be at most 100 https URLs/);
      await expect(control(form, 'textbox', 'introduction')).toHaveAttribute('aria-invalid', 'false');
      const { status, body } = await send(admin, 'PUT', HUB, { version, body: { ...kept, useful_links: many(101) } });
      expect([status, body.error.code, body.error.details.fields[0].path]).toEqual([422, 'validation_failed', 'useful_links']);

      for (const reader of ['platform_viewer', 'org_admin', 'team_admin', 'member', 'billing_admin'] as const) {
        await refused(await sessionOf(who[reader]), 'PUT', HUB, 403, 'forbidden', { version, body: CLOSED_HUB });
      }
      const nobody = await fetch(`${who.base_url}${HUB}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json', 'if-match': `"${String(version)}"` },
        body: JSON.stringify(CLOSED_HUB),
      });
      expect(nobody.status).toBe(401);
    });

    const form = await wordsOf(page);
    await control(form, 'textbox', 'introduction').fill('Too late');
    const faster = { ...kept, introduction: `Faster, ${randomUUID()}` };
    await hubIs(admin, faster);
    await unchanged('settings', HUB_ROW, async () => loadsLatest(form, await saveHub(form)));
    await expect(control(form, 'textbox', 'introduction')).toHaveValue(faster.introduction);

    await become(page, who.platform_viewer);
    const shown = await wordsOf(page);
    await expect(control(shown, 'textbox', 'introduction')).toHaveValue(faster.introduction);
    for (const path of ['introduction', 'useful_links']) await expect(control(shown, 'textbox', path)).toBeDisabled();
    await expect(shown.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
    await become(page, who.org_admin);
    await isNotOffered(page, WORDS);
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

const PLUGIN = 'model-hub-table/claude_code_plugin_toggle';
const PLUGINS = '/admin/v1/claude-code-plugins';
const MARKETPLACE = '/claude-code/marketplace.json';
const SKILL_HUB = '/public/skill_hub';

const pluginBody = (name: string, more: Row = {}): Row => ({
  name,
  plugin_version: '1.0.0',
  description: `What ${name} does`,
  manifest: { source: { source: 'github', repo: `console-tests/${name}` } },
  enabled: true,
  ...more,
});

/** Whether plugin `name` is offered at `path` to `secret`, or to somebody without a key. */
async function isOffered(name: string, path: string, secret?: string): Promise<boolean> {
  const { status, body } =
    secret === undefined ? await anybody(path).then(({ status: code, said }) => ({ status: code, body: JSON.parse(said) })) : await call(secret, path);
  expect(status).toBe(200);
  return (body.plugins as Row[]).some((plugin) => plugin['name'] === name);
}

/** Turns plugin `id` on or off on the page, which is all that changes of it. */
async function turnsPlugin(page: Page, id: string, to: 'enable' | 'disable'): Promise<void> {
  const before = await row('claude_code_plugins', { id: uuid(id) });
  const section = await opened(page, PLUGIN);
  const { status } = await wrote(page, `${PLUGINS}/${id}/${to}`, () => act(section, to, id, false));
  expect(status).toBe(200);
  const now = await row('claude_code_plugins', { id: uuid(id) });
  expect(now['version']).toBe(Number(before['version']) + 1);
  expect(steady(now)).toEqual({ ...steady(before), enabled: to === 'enable' });
  const word = text(to === 'enable' ? 'kit.yes' : 'kit.no');
  expect(await saysOf(await opened(page, PLUGIN), id)).toMatchObject({ Name: String(before['name']), Enabled: word });
}

proves(PLUGIN, 'a_plugin_is_offered_while_it_is_on', async (page) => {
  // A stranger who asked too often waits for the next minute, once or twice.
  test.setTimeout(300_000);
  const { admin: root, org_admin } = people();
  const admin = await sessionOf(root);
  const ours = await newKey(admin, 'ag-plugin-ours');
  const theirs = await foreignKey(admin, 'ag-plugin-theirs');
  const plugin = await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin') });
  await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin-beside') });
  const own = await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin-own', { owner_org_id: org_admin.org_id }) });
  const offered = async (due: boolean) => {
    for (const path of [MARKETPLACE, SKILL_HUB]) {
      await expect.poll(() => isOffered('ag-plugin', path), { timeout: 80_000 }).toBe(due);
      expect(await isOffered('ag-plugin-beside', path)).toBe(true);
    }
  };
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await isAnswered(SKILL_HUB, 200);
    await offered(true);
    await signIn(page, root);
    await turnsPlugin(page, plugin.id, 'disable');
    await offered(false);
    await turnsPlugin(page, plugin.id, 'enable');
    await offered(true);

    // A plugin of an organization is offered to its keys alone, and its administrator turns it on and off.
    const readers = async () => [
      await isOffered('ag-plugin-own', MARKETPLACE, ours.secret),
      await isOffered('ag-plugin-own', MARKETPLACE, theirs.secret),
      await isOffered('ag-plugin-own', MARKETPLACE),
    ];
    await become(page, org_admin);
    await settled();
    await expect.poll(readers, { timeout: 80_000 }).toEqual([true, false, false]);
    await turnsPlugin(page, own.id, 'disable');
    await expect.poll(readers, { timeout: 80_000 }).toEqual([false, false, false]);
    await turnsPlugin(page, own.id, 'enable');
    await expect.poll(readers, { timeout: 80_000 }).toEqual([true, false, false]);
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

proves(PLUGIN, 'a_plugin_stays_as_it_is_for_whoever_may_not_turn_it', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const plugin = await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin-kept') });
  const gone = await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin-gone') });
  const own = await done(admin, 'POST', PLUGINS, { body: pluginBody('ag-plugin-theirs', { owner_org_id: who.org_admin.org_id }) });
  const path = `${PLUGINS}/${plugin.id}/disable`;
  const { version } = plugin;
  await unchanged('claude_code_plugins', { id: uuid(plugin.id) }, async () => {
    // The gateway asks for a second connection to say why while it holds the only one.
    await lacking('D201', /"code":"unavailable"/, () =>
      refused(admin, 'POST', path, 409, 'version_conflict', { version: Number(version) + 1 }),
    );
    await refused(admin, 'POST', path, 428, 'precondition_required');
    await refused(await sessionOf(who.platform_viewer), 'POST', path, 403, 'forbidden', { version });
    // Whoever may not even read it is told that there is none.
    for (const reader of ['org_admin', 'team_admin', 'member', 'billing_admin'] as const) {
      await refused(await sessionOf(who[reader]), 'POST', path, 404, 'not_found', { version });
    }
    await signIn(page, who.org_admin);
    const section = await opened(page, PLUGIN);
    const listed = await everyRow(section, PLUGINS, () => opened(page, PLUGIN));
    expect([listed.includes(own.id), listed.includes(plugin.id)]).toEqual([true, false]);
    await become(page, who.platform_viewer);
    const shown = await opened(page, PLUGIN);
    await turnToRow(shown, plugin.id);
    await expect(shown.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
  });

  // The page still has what somebody else changed or took away meanwhile.
  await become(page, who.admin);
  const stale = await opened(page, PLUGIN);
  await turnToRow(stale, plugin.id);
  await done(admin, 'PUT', `${PLUGINS}/${plugin.id}`, {
    version,
    body: { plugin_version: '2.0.0', manifest: { source: { source: 'github', repo: 'console-tests/ag-plugin-kept' } }, enabled: true },
  });
  await unchanged('claude_code_plugins', { id: uuid(plugin.id) }, async () => {
    const late = await wrote(page, path, () => act(stale, 'disable', plugin.id, false));
    await lacking('D201', /unavailable/, async () => {
      expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
      await says(stale, text('shell.conflict'));
    });
  });
  const last = await opened(page, PLUGIN);
  await turnToRow(last, gone.id);
  await done(admin, 'DELETE', `${PLUGINS}/${gone.id}`);
  const missed = await wrote(page, `${PLUGINS}/${gone.id}/disable`, () => act(last, 'disable', gone.id, false));
  expect([missed.status, missed.body.error.code]).toEqual([404, 'not_found']);
  await says(last, 'not_found');
});
