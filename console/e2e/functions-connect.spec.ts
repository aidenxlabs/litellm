import { createHash, randomUUID } from 'node:crypto';
import { crc32 } from 'node:zlib';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  CLOSED_HUB,
  done,
  HUB,
  hubIs,
  idsOf,
  lacking,
  makeKey,
  makeModel,
  makeServer,
  offers,
  people,
  proves,
  refused,
  row,
  rows,
  send,
  serverBody,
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
  blockOf,
  everyRow,
  fieldOf,
  formOf,
  idsIn,
  openCreate,
  openFresh,
  openRow,
  openSection,
  press,
  rowAction,
  rowButton,
  saysOf,
  saysWhy,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';

type Who = Parameters<typeof signIn>[1];

const SERVERS = '/admin/v1/mcp-servers';
const GRANTS = '/admin/v1/mcp-grants';
const MINE = '/admin/v1/me/mcp-servers';
/** An id that nothing has. */
const NOBODY = '0'.repeat(26);

const BYOK = { auth: { kind: 'byok', scheme: 'bearer' } };

/** A key of the team of `org_admin` that `user` holds and that may use tools. */
const toolKey = async (name: string, user: string): Promise<{ id: string; secret: string }> =>
  makeKey(await sessionOf(people().org_admin), name, { scopes: ['inference', 'mcp'], owner: { user_id: user } });

/** Has `secret` ask server `prefix` who it takes the gateway for. */
const whoAmI = (secret: string, prefix: string): Promise<Reply> =>
  call(secret, '/mcp-rest/tools/call', { name: `${prefix}-whoami`, arguments: {} });

const PICK = 'connect/pick_server';
const pickOf = (page: Page): Promise<Locator> => openFresh(page, 'connect', 'pick_server');

/** What the gateway tells the reader of the page of their servers; the list in `place` shows just these. */
async function theirs(place: Locator): Promise<Reply['body'][]> {
  const { items } = await done(place.page().request, 'GET', MINE);
  await expect.poll(() => idsIn(place)).toEqual(items.map(({ server_id }: { server_id: string }) => server_id));
  return items;
}

/** The servers that whoever is in `orgs` and `teams` may use, as the tables have it; what an access group
 * holds has a case of its own. */
async function allowed(orgs: string[], teams: string[]): Promise<string[]> {
  const [within, given] = [orgs.map(uuid), [...orgs, ...teams].map(uuid)];
  const granted = (await rows('grants'))
    .filter(({ org_id, team_id }) => given.includes(String(org_id)) || given.includes(String(team_id)))
    .map(({ mcp_server_id }) => mcp_server_id);
  const live = await rows('mcp_servers', { approval_status: 'active', deleted_at: null });
  return idsOf(
    live.filter(({ id, owner_org, visibility }) =>
      owner_org === null ? visibility === 'all_keys' || granted.includes(id) : within.includes(String(owner_org)),
    ),
  );
}

proves(PICK, 'the_list_is_what_the_reader_may_use_and_follows_their_access', async (page) => {
  // The tools of a server are asked for anew only once what was remembered of them is old.
  test.setTimeout(150_000);
  const who = people();
  const { org_id, team_id } = who.org_admin;
  const admin = await sessionOf(who.admin);
  const upstream = await toolServer();
  const open = await makeServer(admin, 'pick_open', upstream.url);
  const held = await makeServer(admin, 'pick_held', upstream.url, { visibility: 'granted' });
  const beside = await makeServer(admin, 'pick_beside', upstream.url, { visibility: 'granted' });
  await done(admin, 'POST', GRANTS, { body: { mcp_server_id: beside, team_id: who.second_team } });
  // An organization may not point at this machine.
  const foreign = await makeServer(admin, 'pick_foreign', 'https://tools.invalid/mcp', { owner_org: who.other_org.org_id, visibility: 'granted' });
  const key = await toolKey('pick-key', who.member.user_id);
  const made = [open, held, beside, foreign];
  /** Which of these servers the page lists; the whole list is what the tables have. */
  const listed = async (orgs = [org_id], teams = [team_id]): Promise<string[]> => {
    const ids = (await theirs(await pickOf(page))).map(({ server_id }) => server_id as string).sort();
    expect(ids).toEqual(await allowed(orgs, teams));
    return made.filter((id) => ids.includes(id));
  };

  await signIn(page, who.member);
  expect(await listed()).toEqual([open]);
  await offers(key.secret, 'pick_held', []);
  const { id: grant } = await done(admin, 'POST', GRANTS, { body: { mcp_server_id: held, team_id } });
  expect(await listed()).toEqual([open, held]);
  await offers(key.secret, 'pick_held', ['echo', 'whoami']);
  expect(await saysOf(await pickOf(page), held)).toMatchObject({ Name: 'pick_held', Transport: text('options.transport.http') });

  for (const reader of [who.team_admin, who.org_admin]) {
    await become(page, reader);
    expect(await listed(), reader.email).toEqual([open, held]);
  }
  await become(page, who.dual);
  expect(await listed([org_id, who.other_org.org_id], [who.other_org.team_id])).toEqual([open, foreign]);

  await become(page, who.member);
  await done(admin, 'DELETE', `${GRANTS}/${grant}`);
  expect(await listed()).toEqual([open]);
  await offers(key.secret, 'pick_held', []);
  await done(admin, 'POST', GRANTS, { body: { mcp_server_id: held, team_id } });
  expect(await listed()).toEqual([open, held]);
  await offers(key.secret, 'pick_held', ['echo', 'whoami']);
});

proves(PICK, 'what_is_kept_for_a_server_is_told_without_the_secret', async (page) => {
  const { member, org_admin } = people();
  const admin = await sessionOf(people().admin);
  const server = await makeServer(admin, 'pick_kept', (await toolServer()).url, BYOK);
  const own = randomUUID();
  const of = async (reader: Who): Promise<Reply['body']> => {
    await become(page, reader);
    const section = await pickOf(page);
    const item = (await theirs(section)).find(({ server_id }) => server_id === server);
    const says = await saysOf(section, server);
    expect(says['Credential']).toBe(item.credential === null ? '' : JSON.stringify(item.credential));
    expect([item.missing_variables, says['Missing variables']]).toEqual([[], text('kit.none')]);
    expect(await page.content()).not.toContain(own);
    return item;
  };
  await signIn(page, member);
  expect((await of(member)).credential).toBeNull();
  await done(await sessionOf(member), 'PUT', `${MINE}/${server}/credential`, { body: { key: own } });
  const item = await of(member);
  const kept = await row('mcp_user_credentials', { user_id: uuid(member.user_id), server_id: uuid(server) });
  expect(item.credential).toMatchObject({ kind: kept['kind'], expires_at: kept['expires_at'], scopes: kept['scopes'] });
  expect(JSON.stringify(item)).not.toContain(own);
  expect((await of(org_admin)).credential).toBeNull();
});

proves(PICK, 'a_server_that_comes_with_an_access_group_is_listed', async (page) => {
  test.setTimeout(120_000);
  const { member, org_admin } = people();
  const admin = await sessionOf(people().admin);
  const upstream = await toolServer();
  const beside = await makeServer(admin, 'pick_all', upstream.url);
  const server = await makeServer(admin, 'pick_grouped', upstream.url, { visibility: 'granted' });
  const group = `/admin/v1/access-groups/${(await done(admin, 'POST', '/admin/v1/access-groups', { body: { name: 'pick-group' } })).id}`;
  const { id, version } = await done(admin, 'GET', group);
  await done(admin, 'PUT', `${group}/members`, { version, body: { mcp_server_ids: [server] } });
  const grant = await done(admin, 'POST', GRANTS, { body: { access_group_id: id, team_id: org_admin.team_id } });
  const key = await toolKey('pick-grouped', member.user_id);
  await offers(key.secret, 'pick_grouped', ['echo', 'whoami']);

  await signIn(page, member);
  const section = await pickOf(page);
  await turnToRow(section, beside);
  await expect(rowButton(section, text('actions.details'), server)).toHaveCount(1);
  await done(admin, 'DELETE', `${GRANTS}/${grant.id}`);
  await offers(key.secret, 'pick_grouped', []);
  const left = await pickOf(page);
  await turnToRow(left, beside);
  await expect(rowButton(left, text('actions.details'), server)).toHaveCount(0);
});

/** Whoever is in no organization is told once that section `fn` has nothing for them. */
async function hasNone(page: Page, fn: string): Promise<void> {
  const { admin, bare } = people();
  for (const who of [admin, bare]) {
    await become(page, who);
    await refused(page.request, 'GET', MINE, 403, 'forbidden');
    const section = await openFresh(page, 'connect', fn);
    await expect(section.getByText(text('connect.none'), { exact: true }), who.email).toHaveCount(1);
    await expect(section.getByRole('table')).toHaveCount(0);
    await expect(section.getByRole('alert')).toHaveCount(0);
  }
}

proves(PICK, 'whoever_is_in_no_organization_is_told_they_have_none', (page) => hasNone(page, 'pick_server'));

const OWN = 'connect/per_server_oauth_or_byok';
const ownOf = (page: Page): Promise<Locator> => openFresh(page, 'connect', 'per_server_oauth_or_byok');
const credentialOf = (server: string): string => `${MINE}/${server}/credential`;

/** Has the page keep `key` for row `server`; what the gateway said, and the panel of the row. */
async function storesKey(page: Page, section: Locator, server: string, key: string) {
  const panel = await openRow(section, server);
  const form = formOf(panel, 'store_key');
  await fieldOf(form, 'mcp_key').fill(key);
  return { panel, ...(await wrote(page, credentialOf(server), () => press(form, 'store_key'))) };
}

proves(OWN, 'a_key_of_their_own_is_what_the_server_is_sent_until_it_is_removed', async (page) => {
  test.setTimeout(120_000);
  const { member, org_admin } = people();
  const admin = await sessionOf(people().admin);
  const own = randomUUID();
  const upstream = await toolServer(`Bearer ${own}`);
  const server = await makeServer(admin, 'own_byok', upstream.url, BYOK);
  const [mine, others] = [await toolKey('own-mine', member.user_id), await toolKey('own-others', org_admin.user_id)];
  const held = { user_id: uuid(member.user_id), server_id: uuid(server) };
  /** `secret` is told to set the server up, which is not asked. */
  const lacks = async (secret: string) => {
    const answer = async () => {
      const { status, body } = await whoAmI(secret, 'own_byok');
      return [status, body.error?.code];
    };
    await settled();
    await expect.poll(answer).toEqual([412, 'setup_required']);
    const before = (await upstream.asked()).length;
    expect(await answer()).toEqual([412, 'setup_required']);
    expect((await upstream.asked()).length).toBe(before);
  };
  const definition = await row('mcp_servers', { id: uuid(server) });
  await lacks(mine.secret);
  await lacks(others.secret);

  await signIn(page, member);
  const section = await ownOf(page);
  expect((await saysOf(section, server))['Credential']).toBe('');
  const { sent, status } = await storesKey(page, section, server, own);
  expect([sent, status]).toEqual([{ key: own }, 204]);
  const kept = await row('mcp_user_credentials', held);
  expect(kept).toMatchObject({ kind: 'api_key', org_id: uuid(org_admin.org_id), expires_at: null, scopes: [] });
  for (const plain of [own, Buffer.from(own).toString('hex'), Buffer.from(own).toString('base64')]) {
    expect(JSON.stringify(kept)).not.toContain(plain);
  }
  const again = await ownOf(page);
  expect((await saysOf(again, server))['Credential']).toContain('"kind":"api_key"');
  await expect(fieldOf(formOf(await openRow(again, server), 'store_key'), 'mcp_key')).toHaveValue('');
  expect(await page.content()).not.toContain(own);

  await settled();
  let last: Reply | undefined;
  await expect.poll(async () => (last = await whoAmI(mine.secret, 'own_byok')).status).toBe(200);
  expect(JSON.stringify(last?.body.content)).toContain(`Bearer ${own}`);
  // Nobody else's key went there, nor the one the gateway itself was asked with.
  const presented = (await upstream.asked()).map(({ headers }) => headers['authorization']).filter(Boolean);
  expect([...new Set(presented)]).toEqual([`Bearer ${own}`]);
  await lacks(others.secret);

  const whole = await ownOf(page);
  const removed = await wrote(page, credentialOf(server), () => act(whole, 'remove_key', server));
  expect(removed.status).toBe(204);
  expect(await rows('mcp_user_credentials', held)).toEqual([]);
  await lacks(mine.secret);
  expect((await saysOf(await ownOf(page), server))['Credential']).toBe('');
  expect(steady(await row('mcp_servers', { id: uuid(server) }))).toEqual(steady(definition));
});

proves(OWN, 'everybody_in_an_organization_keeps_a_key_of_their_own', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const server = await makeServer(admin, 'own_each', (await toolServer()).url, BYOK);
  const holders = async () => (await rows('mcp_user_credentials', { server_id: uuid(server) })).map(({ user_id }) => ulid(String(user_id))).sort();
  const readers = [who.member, who.team_admin, who.org_admin];
  for (const [n, reader] of readers.entries()) {
    await become(page, reader);
    const section = await ownOf(page);
    expect((await saysOf(section, server))['Credential'], reader.email).toBe('');
    expect((await storesKey(page, section, server, randomUUID())).status).toBe(204);
    expect(await holders()).toEqual(readers.slice(0, n + 1).map(({ user_id }) => user_id).sort());
  }
  // What one of them removes is their own.
  const section = await ownOf(page);
  expect((await wrote(page, credentialOf(server), () => act(section, 'remove_key', server))).status).toBe(204);
  expect(await holders()).toEqual([who.member.user_id, who.team_admin.user_id].sort());
});

const AUTHORIZED = { auth: { kind: 'oauth2_authorization_code', discovery: 'per_server', dcr: 'none' } };

proves(OWN, 'a_key_is_refused_by_a_server_that_takes_none_or_is_not_theirs', async (page) => {
  const { admin: root, member } = people();
  const admin = await sessionOf(root);
  const { url } = await toolServer();
  const plain = await makeServer(admin, 'own_plain', url);
  const signedIn = await makeServer(admin, 'own_signed_in', url, AUTHORIZED);
  const byok = await makeServer(admin, 'own_refusing', url, BYOK);
  const hidden = await makeServer(admin, 'own_hidden', url, { ...BYOK, visibility: 'granted' });
  const key = { body: { key: randomUUID() } };
  const me = await sessionOf(member);
  await unchanged('mcp_user_credentials', {}, async () => {
    for (const id of [plain, signedIn]) await refused(me, 'PUT', credentialOf(id), 409, 'not_byok', key);
    for (const id of [plain, byok]) await refused(me, 'DELETE', `${MINE}/${id}/oauth-credential`, 409, 'not_oauth');
    await refused(me, 'PUT', credentialOf(byok), 400, 'invalid_request', { body: { key: '' } });
    for (const id of [hidden, NOBODY]) {
      await refused(me, 'PUT', credentialOf(id), 404, 'not_found', key);
      await refused(me, 'DELETE', credentialOf(id), 404, 'not_found');
    }
    // The administrator of the platform is in no organization.
    await refused(admin, 'PUT', credentialOf(byok), 403, 'forbidden', key);

    await signIn(page, member);
    const section = await ownOf(page);
    await turnToRow(section, byok);
    await expect(rowButton(section, text('actions.details'), hidden)).toHaveCount(0);
    const { panel, status, body } = await storesKey(page, section, plain, randomUUID());
    expect([status, body.error.code]).toEqual([409, 'not_byok']);
    await saysWhy(panel);
    const whole = await ownOf(page);
    const { status: cut, body: why } = await wrote(page, `${MINE}/${byok}/oauth-credential`, () => act(whole, 'disconnect_oauth', byok));
    expect([cut, why.error.code]).toEqual([409, 'not_oauth']);
    await saysWhy(whole);
  });
});

proves(OWN, 'a_server_that_asks_for_a_sign_in_can_be_signed_in_to', async (page) => {
  const { admin: root, member } = people();
  const admin = await sessionOf(root);
  const server = await makeServer(admin, 'own_sign_in', (await toolServer()).url, AUTHORIZED);
  const me = await sessionOf(member);
  const authorized = async () => (await done(me, 'GET', `${MINE}/${server}/oauth-credential/status`)).authorized;
  expect(await authorized()).toBe(false);

  await signIn(page, member);
  const section = await ownOf(page);
  const start = /^(authorize|connect)\b/i;
  await expect(await rowAction(section, 'disconnect_oauth', server)).toBeVisible();
  const inMenu = await section.getByRole('menuitem', { name: start }).count();
  await page.keyboard.press('Escape');
  const panel = await openRow(section, server);
  await expect(formOf(panel, 'store_key')).toBeVisible();
  const inPanel = await panel.getByRole('button', { name: start }).or(panel.getByRole('link', { name: start })).count();
  await lacking('D24', /Received: +0/, async () => expect(inMenu + inPanel).toBeGreaterThan(0));

  // There is nothing to end, which is no mistake.
  const whole = await ownOf(page);
  const ended = await wrote(page, `${MINE}/${server}/oauth-credential`, () => act(whole, 'disconnect_oauth', server));
  expect(ended.status).toBe(204);
  expect(await rows('mcp_user_credentials', { server_id: uuid(server) })).toEqual([]);
  expect(await authorized()).toBe(false);
});

proves(OWN, 'values_are_kept_only_for_the_variables_a_server_declares', async (page) => {
  const { admin: root, member } = people();
  const admin = await sessionOf(root);
  const { url } = await toolServer();
  const region = { name: 'region', scope: 'user', secret: false, description: 'Where the tools run' };
  const declared = await send(admin, 'POST', SERVERS, { body: serverBody('own_declaring', url, { variables: [region] }) });
  await lacking('D122', /Received: +4\d\d/, async () => expect(declared.status, JSON.stringify(declared.body)).toBe(201));

  const server = await makeServer(admin, 'own_undeclared', url);
  const path = `${MINE}/${server}/variables`;
  await signIn(page, member);
  expect((await done(page.request, 'GET', path)).items).toEqual([]);
  await unchanged('mcp_user_variables', {}, async () => {
    const section = await ownOf(page);
    const form = formOf(await openRow(section, server), 'store_variables');
    await fieldOf(form, 'values').fill(JSON.stringify({ region: 'north' }));
    const { sent, status, body } = await wrote(page, path, () => press(form, 'store_variables'));
    expect([sent, status, body.error.code]).toEqual([{ values: { region: 'north' } }, 400, 'undeclared_variable']);
    await expect(form.getByRole('alert').filter({ hasText: 'undeclared_variable' }).first()).toBeVisible();
    await refused(page.request, 'PUT', `${MINE}/${NOBODY}/variables`, 404, 'not_found', { body: { values: {} } });
    const whole = await ownOf(page);
    expect((await wrote(page, path, () => act(whole, 'clear_variables', server))).status).toBe(204);
  });
});

proves(OWN, 'whoever_is_in_no_organization_is_told_they_have_none', (page) => hasNone(page, 'per_server_oauth_or_byok'));

const CONFIG = 'connect/client_config';
const configOf = (page: Page): Promise<Locator> => openFresh(page, 'connect', 'client_config');
const PLACEHOLDER = '<YOUR_LITELLM_KEY>';

interface ClientConfig {
  mcpServers: Record<string, { url: string; headers: Record<string, string> }>;
}

/** The configuration as `section` shows it: below a hint, in a block of the same name. */
const shownIn = async (section: Locator): Promise<string> => {
  const name = text('widgets.client_config');
  return (await section.getByRole('group', { name, exact: true }).getByLabel(name, { exact: true }).textContent()) ?? '';
};

/** Where `url` leads from a page of the console. */
const fromHere = (url: string): string => new URL(url, people().base_url).href;

proves(CONFIG, 'it_names_the_servers_of_the_reader_at_the_address_of_the_gateway', async (page) => {
  const { admin: root, member } = people();
  const admin = await sessionOf(root);
  const { url } = await toolServer();
  const first = await makeServer(admin, 'conf_first', url);
  await makeServer(admin, 'conf_second', url);
  await makeServer(admin, 'conf_hidden', url, { visibility: 'granted' });
  await signIn(page, member);
  /** What it has to say now; the names that are in it. */
  const names = async (): Promise<string[]> => {
    const { data_plane_base_url: base } = await done(page.request, 'GET', '/ui/v1/config');
    const { items } = await done(page.request, 'GET', MINE);
    const due = items.map(({ name }: { name: string }) => [
      name,
      { url: fromHere(`${base.replace(/\/+$/, '')}/${name}/mcp`), headers: { Authorization: `Bearer ${PLACEHOLDER}` } },
    ]);
    const shown = JSON.parse(await shownIn(await configOf(page))) as ClientConfig;
    const held = Object.entries(shown.mcpServers).map(([name, server]) => [name, { ...server, url: fromHere(server.url) }]);
    expect({ ...shown, mcpServers: Object.fromEntries(held) }).toEqual({ mcpServers: Object.fromEntries(due) });
    return Object.keys(shown.mcpServers).filter((name) => name.startsWith('conf_')).sort();
  };
  expect(await names()).toEqual(['conf_first', 'conf_second']);
  await done(admin, 'DELETE', `${SERVERS}/${first}`);
  expect(await names()).toEqual(['conf_second']);
});

proves(CONFIG, 'it_is_copied_as_it_is_shown_or_said_not_to_be', async (page) => {
  await signIn(page, people().member);
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: people().base_url });
  const section = await configOf(page);
  const shown = await shownIn(section);
  expect(shown).toContain('mcpServers');
  await press(section, 'copy');
  await expect(section.getByRole('status')).toHaveText(text('widgets.client_config_copied'));
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(shown);

  // Over plain HTTP, at any other address than this machine's, a browser has none.
  await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', { value: undefined }));
  const without = await configOf(page);
  await press(without, 'copy');
  await expect(without.getByRole('status')).toHaveText(text('widgets.client_config_copy_refused'));
});

/** The version of the protocol the client of these cases speaks. */
const PROTOCOL = '2025-11-25';

/** One message of an MCP client that is set up with `server`; what it was answered, be it as a document or as
 * the last event of a stream. */
async function speak(server: ClientConfig['mcpServers'][string], message: Row, session?: string) {
  const reply = await fetch(server.url, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      accept: 'application/json, text/event-stream',
      ...server.headers,
      ...(session === undefined ? {} : { 'mcp-session-id': session, 'mcp-protocol-version': PROTOCOL }),
    },
    body: JSON.stringify({ jsonrpc: '2.0', ...message }),
  });
  const said = await reply.text();
  const events = said.split('\n').filter((line) => line.startsWith('data:')).map((line) => line.slice('data:'.length).trim());
  const last = events.filter((data) => data !== '').at(-1) ?? said;
  const body: Reply['body'] = last.startsWith('{') ? JSON.parse(last) : last;
  return { status: reply.status, body, session: reply.headers.get('mcp-session-id') ?? undefined };
}

const HELLO = {
  id: 1,
  method: 'initialize',
  params: { protocolVersion: PROTOCOL, capabilities: {}, clientInfo: { name: 'console-connect', version: '1.0.0' } },
};

proves(CONFIG, 'a_client_set_up_with_it_and_a_key_uses_the_tools', async (page) => {
  test.setTimeout(120_000);
  const { admin: root, member } = people();
  const upstream = await toolServer();
  await makeServer(await sessionOf(root), 'conf_tools', upstream.url);
  const key = await toolKey('conf-key', member.user_id);
  await offers(key.secret, 'conf_tools', ['echo', 'whoami']);

  await signIn(page, member);
  const shown = await shownIn(await configOf(page));
  const at = (config: string) => {
    const server = (JSON.parse(config) as ClientConfig).mcpServers['conf_tools'];
    if (server === undefined) throw new Error('the server is not in the configuration');
    return server;
  };
  // A client knows no page that the address could start from.
  await lacking('D124', /Received: +"\/conf_tools\/mcp"/, async () => expect(at(shown).url).toBe(fromHere('/conf_tools/mcp')));
  /** What a client is told by `config`, at the address it should have. */
  const told = (config: string) => ({ ...at(config), url: fromHere(at(config).url) });
  expect((await speak(told(shown), HELLO)).status).toBe(401);

  const server = told(shown.replaceAll(PLACEHOLDER, key.secret));
  const hello = await speak(server, HELLO);
  expect(hello.status, JSON.stringify(hello.body)).toBe(200);
  expect((await speak(server, { method: 'notifications/initialized' }, hello.session)).status).toBe(202);
  const { body: list } = await speak(server, { id: 2, method: 'tools/list', params: {} }, hello.session);
  const tools: string[] = list.result.tools.map(({ name }: { name: string }) => name);
  // The address is of one server: whether its name stands before its tools is the gateway's own affair.
  expect(tools.map((name) => name.replace(/^conf_tools-/, '')).sort()).toEqual(['echo', 'whoami']);
  const echo = tools.find((name) => name.endsWith('echo'));
  const said = randomUUID();
  const before = (await upstream.asked()).length;
  const { body: heard } = await speak(server, { id: 3, method: 'tools/call', params: { name: echo, arguments: { text: said } } }, hello.session);
  expect(JSON.stringify(heard.result.content)).toContain(said);
  expect((await upstream.asked()).length).toBeGreaterThan(before);
});

proves(CONFIG, 'whoever_is_in_no_organization_is_told_they_have_none', async (page) => {
  await hasNone(page, 'client_config');
  const section = await configOf(page);
  await expect(section.getByText(text('connect.none'), { exact: true })).toBeVisible();
  await expect(section.getByRole('button', { name: text('actions.copy'), exact: true })).toHaveCount(0);
});

const RELAY = 'mcp/state_checked_relay_to_gateway_callback';
const RETURN = '/mcp/oauth/callback';
const DRAFTS = '/admin/v1/mcp-server-drafts';
/** What the console keeps of the one authorization that this tab waits for. */
const PENDING = 'litellm.console.mcp_oauth.pending';
/** Where a provider is said to be; nothing leaves this machine, the browser is answered here. */
const PROVIDER = 'https://provider.invalid';

/** One of the three parts of the page a provider sends the browser back to. */
const partOf = (page: Page, fn: string): Locator => page.getByRole('region', { name: text(`pages.mcp.${fn}`), exact: true });

/** The browser comes back from a provider with `query`: what it is sent to next is not waited for. */
const comesBack = (page: Page, query: Record<string, string>): Promise<unknown> =>
  page.goto(consoleUrl(`${RETURN}?${new URLSearchParams(query).toString()}`), { waitUntil: 'commit' });

/** Has this tab wait for an authorization with `state`, as it does once the page of the servers started one. */
async function waitsFor(page: Page, state: string, returnTo = '/mcp-servers', lives = 60_000): Promise<void> {
  await page.goto(consoleUrl(RETURN));
  // The page takes what is kept as it opens: until it has said so, it would take this too.
  await expect(partOf(page, 'state_checked_relay_to_gateway_callback').getByRole('alert')).toBeVisible();
  await page.evaluate(([key, held]) => sessionStorage.setItem(key, held), [
    PENDING,
    JSON.stringify({ state, return_to: returnTo, expires_at: Date.now() + lives }),
  ] as const);
}

/** Every request the tab makes to the callback of the gateway. */
function relayed(page: Page): URL[] {
  const seen: URL[] = [];
  page.on('request', (one) => {
    const url = new URL(one.url());
    if (url.pathname === '/callback') seen.push(url);
  });
  return seen;
}

const callbackAt = (url: URL): boolean => url.pathname === '/callback';

/** The page refuses what it came back with, for `reason`, and keeps none of it in the address. */
async function refuses(page: Page, reason: string): Promise<void> {
  const part = partOf(page, 'state_checked_relay_to_gateway_callback');
  await expect(part.getByRole('alert')).toHaveText(text(`pages.mcp.refused_${reason}`));
  await expect(page).toHaveURL(consoleUrl(RETURN));
}

/** Asks on the page of the servers for the authorization of draft `id`; what the page sent and was told. */
async function authorizes(page: Page, id: string, scopes = '', client = '') {
  const section = await openFresh(page, 'mcp-servers', 'server_crud_import_discover_openapi');
  const form = formOf(section, 'authorize');
  await fieldOf(form, 'draft_id').fill(id);
  await fieldOf(form, 'client_id').fill(client);
  await fieldOf(form, 'scopes').fill(scopes);
  const [reply] = await Promise.all([
    page.waitForResponse((one) => one.url().endsWith(`${DRAFTS}/${id}/oauth/authorize`)),
    press(form, 'authorize'),
  ]);
  return { form, sent: reply.request().postDataJSON() as unknown, status: reply.status() };
}

const draftBody = (name: string, url: string): Row => serverBody(name, url, { auth: { kind: 'oauth_delegate', dcr_bridge: false } });

proves(RELAY, 'an_authorization_the_gateway_does_not_start_leaves_the_page_where_it_is', async (page) => {
  const { admin: root, viewer } = people();
  const admin = await sessionOf(root);
  const upstream = await standIn({ status: 404, json: {} });
  const waits = () => page.evaluate((key) => sessionStorage.getItem(key), PENDING);
  const seen = relayed(page);
  const account = `/admin/v1/users/${viewer.user_id}`;
  const becomes = async (platform_role: string | null) => {
    const { version } = await done(admin, 'GET', account);
    await done(admin, 'PATCH', account, { version, body: { platform_role } });
  };
  await unchanged('mcp_user_credentials', {}, async () => {
    // What is authorized is kept for an organization, and the first administrator is in none.
    const own = await done(admin, 'POST', DRAFTS, { body: draftBody('relay_own', upstream.url) });
    await signIn(page, root);
    const refusal = await authorizes(page, own.id);
    expect(refusal.status).toBe(403);
    await expect(refusal.form.getByRole('alert')).toContainText(text('shell.refused'));
    expect(await waits()).toBeNull();

    // Only an administrator of the platform has a draft of what is on this machine.
    await becomes('platform_admin');
    try {
      const theirs = await done(await sessionOf(viewer), 'POST', DRAFTS, { body: draftBody('relay_theirs', upstream.url) });
      const before = (await upstream.asked()).length;
      await become(page, viewer);
      const { form, status } = await authorizes(page, theirs.id);
      expect(status).toBe(422);
      await expect(form.getByRole('alert')).toContainText('destination_refused');
      expect(await waits()).toBeNull();
      expect((await upstream.asked()).length).toBe(before);
    } finally {
      await becomes(null);
    }

    await become(page, root);
    // The gateway passes on the address that the metadata of a provider names, encrypted or not. It asks no provider on
    // this machine, so its answer about one that is not encrypted is played.
    const authorization_url = `http://provider.invalid/authorize?${new URLSearchParams({ client_id: 'console', state: randomUUID() }).toString()}`;
    await page.route(`**${DRAFTS}/${own.id}/oauth/authorize`, (route) => route.fulfill({ json: { authorization_url } }));
    const { form } = await authorizes(page, own.id);
    await expect(form.getByRole('alert')).toHaveText(text('widgets.mcp_draft_oauth_unusable_url'));
    expect(await waits()).toBeNull();
  });
  expect(new URL(page.url()).pathname).toBe(new URL(consoleUrl('/mcp-servers')).pathname);
  expect(seen).toEqual([]);
});

proves(RELAY, 'a_result_is_handed_to_the_gateway_once_with_the_state_it_was_started_with', async (page) => {
  const { admin: root } = people();
  const admin = await sessionOf(root);
  const draft = await done(admin, 'POST', DRAFTS, { body: draftBody('relay_started', (await standIn({ json: {} })).url) });
  const seen = relayed(page);
  // The gateway starts none with a provider on this machine: its answer and the provider are played here, the rest is real.
  let state = '';
  await page.route(`**${DRAFTS}/${draft.id}/oauth/authorize`, (route) => {
    state = randomUUID();
    return route.fulfill({ json: { authorization_url: `${PROVIDER}/authorize?${new URLSearchParams({ client_id: 'console', state }).toString()}` } });
  });
  await page.route(`${PROVIDER}/**`, (route) => route.fulfill({ contentType: 'text/html', body: '<title>Provider</title>' }));
  await signIn(page, root);
  const starts = async () => {
    const { sent } = await authorizes(page, draft.id, 'tools:read, tools:call', 'console-client');
    expect(sent).toEqual({ return_to: new URL(consoleUrl('/mcp-servers')).pathname, scopes: ['tools:read', 'tools:call'], client_id: 'console-client' });
    await expect(page).toHaveTitle('Provider');
    return { code: randomUUID(), state, iss: PROVIDER };
  };
  await unchanged('mcp_user_credentials', {}, async () => {
    // With no answer to go to, the browser stays, and the page can be read.
    await page.route(callbackAt, (route) => route.fulfill({ status: 204 }));
    const first = await starts();
    await comesBack(page, first);
    const part = partOf(page, 'state_checked_relay_to_gateway_callback');
    await expect(part.getByRole('status')).toHaveText(text('pages.mcp.forwarded'));
    await expect(partOf(page, 'provider_error_shown')).toContainText(text('pages.mcp.no_provider_error'));
    await expect(page).toHaveURL(consoleUrl(RETURN));
    await expect.poll(() => seen.map(({ searchParams }) => Object.fromEntries(searchParams))).toEqual([first]);
    expect(seen.map(({ origin }) => origin)).toEqual([new URL(people().base_url).origin]);
    // The same again is of no authorization any more.
    await comesBack(page, first);
    await refuses(page, 'no_pending');
    expect(seen).toHaveLength(1);
    await page.unroute(callbackAt);

    const second = await starts();
    const [answer] = await Promise.all([page.waitForResponse((one) => callbackAt(new URL(one.url()))), comesBack(page, second)]);
    expect(Object.fromEntries(new URL(answer.url()).searchParams)).toEqual(second);
    // The gateway started none with this state, and says so instead of believing the console.
    expect(answer.status()).toBeGreaterThanOrEqual(400);
    await expect(page).toHaveTitle('Authorization error');
  });
});

proves(RELAY, 'what_was_not_started_in_this_tab_is_not_passed_on', async (page) => {
  await signIn(page, people().member);
  const context = page.context();
  const seen = relayed(page);
  const [code, state] = [randomUUID(), randomUUID()];
  await unchanged('mcp_user_credentials', {}, async () => {
    const wrong: [Record<string, string>, string][] = [
      [{ code }, 'missing_state'],
      [{ state }, 'missing_code'],
      [{ code, state: randomUUID() }, 'state_mismatch'],
    ];
    for (const [query, reason] of wrong) {
      await waitsFor(page, state);
      await comesBack(page, query);
      await refuses(page, reason);
      // One try is all there is: the right one comes too late.
      await comesBack(page, { code, state });
      await refuses(page, 'no_pending');
    }
    await waitsFor(page, state, '/mcp-servers', -1_000);
    await comesBack(page, { code, state });
    await refuses(page, 'no_pending');

    await waitsFor(page, state);
    const other = await context.newPage();
    const elsewhere = relayed(other);
    await comesBack(other, { code, state });
    await refuses(other, 'no_pending');
    expect(elsewhere).toEqual([]);
    await other.close();
  });
  expect(seen).toEqual([]);
});

const REFUSED = 'mcp/provider_error_shown';

proves(REFUSED, 'what_the_provider_says_is_shown_as_text_and_nothing_is_sent', async (page) => {
  await signIn(page, people().member);
  const seen = relayed(page);
  const state = randomUUID();
  const description = 'No <b>access</b> for you <img src="x" onerror="window.ran = true"> & yours';
  const [relay, provider] = [partOf(page, 'state_checked_relay_to_gateway_callback'), partOf(page, 'provider_error_shown')];
  await unchanged('mcp_user_credentials', {}, async () => {
    // A code beside an error is none.
    for (const more of [{}, { code: randomUUID() }]) {
      await waitsFor(page, state);
      await expect(provider).toContainText(text('pages.mcp.no_provider_error'));
      await comesBack(page, { error: 'access_denied', error_description: description, state, ...more });
      const said = provider.getByRole('alert');
      await expect(said).toContainText(text('pages.mcp.provider_error'));
      await expect(said.getByText('access_denied', { exact: true })).toBeVisible();
      await expect(said.getByText(description, { exact: true })).toBeVisible();
      await expect(relay).toContainText(text('pages.mcp.nothing_forwarded'));
      await expect(relay.getByRole('alert')).toHaveCount(0);
      await expect(page).toHaveURL(consoleUrl(RETURN));
      expect(await page.evaluate(() => 'ran' in window)).toBe(false);
      await expect(provider.getByRole('img')).toHaveCount(0);
      // The authorization ended with it.
      await comesBack(page, { code: randomUUID(), state });
      await refuses(page, 'no_pending');
    }
    // A refusal without a word about it.
    await comesBack(page, { error: 'server_error' });
    await expect(provider.getByRole('alert').getByText('server_error', { exact: true })).toBeVisible();
  });
  expect(seen).toEqual([]);
});

const BACK = 'mcp/same_origin_return_only';

proves(BACK, 'the_way_back_leads_to_where_it_began_and_never_out_of_the_console', async (page) => {
  await signIn(page, people().admin);
  const { origin, host } = new URL(people().base_url);
  const outside: string[] = [];
  page.on('request', (one) => {
    if (one.url().startsWith('http') && new URL(one.url()).origin !== origin) outside.push(one.url());
  });
  const back = partOf(page, 'same_origin_return_only').getByRole('link', { name: text('pages.mcp.back'), exact: true });
  const leadsTo = async (path: string) => {
    expect(await back.evaluate((link) => (link as HTMLAnchorElement).href)).toBe(consoleUrl(path));
    await back.click();
    await expect.poll(() => new URL(page.url()).pathname).toBe(new URL(consoleUrl(path)).pathname);
    expect(new URL(page.url()).origin).toBe(origin);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  };
  const state = randomUUID();
  await waitsFor(page, state, '/connect');
  await comesBack(page, { error: 'access_denied', state });
  await expect(partOf(page, 'provider_error_shown').getByRole('alert')).toBeVisible();
  await leadsTo('/connect');

  const hostile = [
    'https://elsewhere.invalid/mcp-servers',
    '//elsewhere.invalid/mcp-servers',
    '/\\elsewhere.invalid/mcp-servers',
    'javascript:window.ran=true',
    `http://${host}@elsewhere.invalid/mcp-servers`,
  ];
  for (const returnTo of hostile) {
    await waitsFor(page, state, returnTo);
    await comesBack(page, { error: 'access_denied', state });
    await expect(partOf(page, 'provider_error_shown').getByRole('alert')).toBeVisible();
    await leadsTo('/mcp-servers');
    expect(await page.evaluate(() => 'ran' in window)).toBe(false);
  }
  expect(outside).toEqual([]);
});

/** The two pages of the public catalog: one address each, the same catalog. */
type HubPage = 'model_hub' | 'model_hub_table';
const MCP_HUB = '/admin/v1/mcp-settings/public-catalog';

/** The four lists of the catalog, and what stands in the place of one that is not published. */
const LISTS = [
  { path: '/public/model_hub', off: 'hub.off' },
  { path: '/public/agent_hub', off: 'hub.agents_off' },
  { path: '/public/mcp_hub', off: 'hub.servers_off' },
  { path: '/public/skill_hub', off: 'hub.skills_off' },
] as const;

const HUB_INFO = '/public/model_hub/info';

async function mcpHubIs(admin: APIRequestContext, enabled: boolean): Promise<void> {
  const { version } = await done(admin, 'GET', MCP_HUB);
  await done(admin, 'PUT', MCP_HUB, { ...(typeof version === 'number' ? { version } : {}), body: { enabled } });
}

interface Told {
  status: number;
  said: string;
  headers: Headers;
}

/** What somebody without a name is told at `path` just now. */
async function ask(path: string): Promise<Told> {
  const reply = await fetch(`${people().base_url}${path}`);
  return { status: reply.status, said: await reply.text(), headers: reply.headers };
}

/** The same, once the address may ask: these cases alone ask for more than one may in a while. */
async function anybody(path: string): Promise<Told> {
  let last = await ask(path);
  const isTold = async () => last.status !== 429 || (last = await ask(path)).status !== 429;
  await expect.poll(isTold, { timeout: 20_000 }).toBe(true);
  return last;
}

/** The lists of the catalog are answered with `statuses`, in their order. */
const areAnswered = (...statuses: number[]): Promise<void> =>
  expect.poll(async () => Promise.all(LISTS.map(async ({ path }) => (await anybody(path)).status))).toEqual(statuses);

/** Shows page `id` to somebody whose browser remembers no answer of before, signed in as `who` or not at all,
 * and tells `see` what it asked for. Whose address has to wait opens it again, unless that is what is to be seen. */
async function newcomer(
  page: Page,
  id: HubPage,
  see: (its: Page, asked: readonly string[]) => Promise<void>,
  who?: Who,
  waits = true,
): Promise<void> {
  const browser = page.context().browser();
  if (browser === null) throw new Error('the page is of no browser');
  const context = await browser.newContext({ locale: 'en-US' });
  try {
    const its = await context.newPage();
    its.setDefaultTimeout(15_000);
    if (who !== undefined) await signIn(its, who);
    const asked: string[] = [];
    its.on('request', (one) => asked.push(new URL(one.url()).pathname));
    let late = 0;
    its.on('response', (reply) => {
      if (reply.status() === 429) late += 1;
    });
    await expect(async () => {
      late = 0;
      await its.goto(consoleUrl(`/${id}`), { waitUntil: waits ? 'networkidle' : 'load' });
      if (waits) expect(late).toBe(0);
    }).toPass({ timeout: 30_000 });
    await see(its, asked);
  } finally {
    await context.close();
  }
}

/** The list that is read from `path` in `section`, or the words that it is not published. */
const listAt = (section: Locator, path: string): Locator => section.getByRole('group', { name: path, exact: true });

/** The names in each of the four lists of the page, or `off` for one that says it is not published. */
async function fourLists(its: Page, id: HubPage): Promise<(string[] | 'off')[]> {
  const section = await openSection(its, id, 'public_catalog_cards');
  const shown: (string[] | 'off')[] = [];
  for (const { path, off } of LISTS) {
    const [list, notice] = [listAt(section, path), section.getByText(text(off), { exact: true })];
    await expect(list.or(notice)).toBeVisible();
    shown.push((await notice.isVisible()) ? 'off' : (await idsIn(list)).sort());
  }
  return shown;
}

/** What the tables have for each of the four lists. The servers are named as in the registry, beside the one
 * that stands for all of them. */
async function published(): Promise<string[][]> {
  const names = (some: Row[]): string[] => some.map(({ name }) => String(name)).sort();
  const global = { owner_org: null, deleted_at: null };
  return [
    names(await rows('model_groups', { ...global, public: true })),
    names(await rows('agents', { ...global, public: true, enabled: true })),
    ['aggregate', ...names(await rows('mcp_servers', { ...global, public_listing: true, network_exposure: 'public', approval_status: 'active' }))]
      .map((name) => `gateway/${name}`)
      .sort(),
    names(await rows('claude_code_plugins', { ...global, enabled: true })),
  ];
}

const OFF: 'off'[] = ['off', 'off', 'off', 'off'];
const PLUGINS = '/admin/v1/claude-code-plugins';
const manifestOf = (name: string): Row => ({ source: { source: 'github', repo: `console-tests/${name}` } });

async function makePublic(admin: APIRequestContext, group: string, visibility = 'public'): Promise<void> {
  const path = `/admin/v1/model-groups/${group}`;
  const { version } = await done(admin, 'GET', path);
  await done(admin, 'PUT', `${path}/visibility`, { version, body: { visibility } });
}

/** Of each kind one that is to be seen by everybody and some that are not, each named after `at`. */
async function furnish(admin: APIRequestContext, at: string): Promise<void> {
  const { org_id } = people().org_admin;
  const shown = await makeModel(admin, `${at}-model`);
  await makePublic(admin, shown.group);
  await makeModel(admin, `${at}-model-hidden`, shown.provider);
  const own = await done(admin, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: org_id, name: `${at}-model-theirs` } });
  // The mark of an organization's own may be refused or kept: it is not for everybody either way.
  await send(admin, 'PUT', `/admin/v1/model-groups/${own.id}/visibility`, { version: 1, body: { visibility: 'public' } });

  const { url } = shown.provider;
  for (const [end, enabled, open] of [['', true, true], ['-off', false, true], ['-hidden', true, false]] as const) {
    const name = `${at}-agent${end}`;
    const card = { name, description: `What ${name} does`, url, version: '1.2.0', protocolVersion: '0.3' };
    const agent = await done(admin, 'POST', '/admin/v1/agents', {
      body: { name, backend_kind: 'a2a', backend_url: url, card, card_version: '0.3', enabled, price: { cost_per_query: '0' } },
    });
    if (open) await done(admin, 'PUT', `/admin/v1/agents/${agent.id}/visibility`, { version: agent.version, body: { visibility: 'public' } });
  }

  const under = at.replaceAll('-', '_');
  const upstream = await toolServer();
  /** Marks the server as one for everybody to see; what was said to it. */
  const marked = async (server: string): Promise<Reply> => {
    const { version } = await done(admin, 'GET', `${SERVERS}/${server}`);
    return send(admin, 'PATCH', `${SERVERS}/${server}`, { version, body: { public_listing: true } });
  };
  expect((await marked(await makeServer(admin, `${under}_tools`, upstream.url))).status).toBe(200);
  await makeServer(admin, `${under}_tools_hidden`, upstream.url);
  const internal = await makeServer(admin, `${under}_tools_internal`, upstream.url, { network_exposure: 'internal_only' });
  // As with the models: whether these may be marked at all is not what is asked here.
  for (const one of [internal, await makeServer(admin, `${under}_tools_theirs`, 'https://tools.invalid/mcp', { owner_org: org_id })]) await marked(one);

  for (const [end, more] of [['', {}], ['-off', { enabled: false }], ['-theirs', { owner_org_id: org_id }]] as const) {
    const name = `${at}-plugin${end}`;
    await done(admin, 'POST', PLUGINS, { body: { name, plugin_version: '1.0.0', description: `What ${name} does`, manifest: manifestOf(name), ...more } });
  }
}

async function theFourLists(page: Page, id: HubPage): Promise<void> {
  test.setTimeout(150_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const at = `cards-${id.replaceAll('_', '-')}`;
  await furnish(admin, at);
  const isTold = async (): Promise<unknown> => (JSON.parse((await anybody('/ui/v1/config')).said) as Row)['public_catalog'];
  const shows = async (due: (string[] | 'off')[], reader?: Who) =>
    newcomer(page, id, async (its) => expect(await fourLists(its, id), reader?.email).toEqual(due), reader);
  try {
    await hubIs(admin, CLOSED_HUB);
    await mcpHubIs(admin, false);
    await areAnswered(404, 404, 404, 404);
    for (const { path } of LISTS) expect(JSON.parse((await anybody(path)).said)).toEqual({ code: 'not_found' });
    await expect.poll(isTold).toBe(false);
    await shows(OFF);

    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await areAnswered(200, 200, 404, 200);
    await expect.poll(isTold).toBe(true);
    const [models = [], agents = [], servers = [], plugins = []] = await published();
    // The servers have a switch of their own beside it.
    await shows([models, agents, 'off', plugins]);
    await mcpHubIs(admin, true);
    await areAnswered(200, 200, 200, 200);
    const all = [models, agents, servers, plugins];
    const tools = `${at.replaceAll('-', '_')}_tools`;
    const ours = all.map((names) => names.filter((name) => name.replaceAll('_', '-').replace('gateway/', '').startsWith(`${at}-`)));
    expect(ours).toEqual([[`${at}-model`], [`${at}-agent`], [`gateway/${tools}`], [`${at}-plugin`]]);
    await shows(all);
    for (const reader of [who.bare, who.member, who.org_admin, who.admin]) await shows(all, reader);

    // Of an agent and of a server everybody is told the address of the gateway, not the one behind it.
    const [agentRow, serverRow] = [await row('agents', { name: `${at}-agent` }), await row('mcp_servers', { name: tools })];
    for (const { path } of LISTS) {
      const { said } = await anybody(path);
      for (const hidden of [agentRow['backend_url'], serverRow['url'], who.org_admin.org_id]) expect(said).not.toContain(hidden);
    }
    expect((await anybody('/public/model_hub')).headers.get('cache-control')).toBe('public, max-age=30');
    await newcomer(page, id, async (its) => {
      const section = await openSection(its, id, 'public_catalog_cards');
      const said = async (path: string, name: string) => {
        const list = listAt(section, path);
        await expect(rowButton(list, text('actions.details'), name)).toBeVisible();
        return (await tableFigures(list.getByRole('table'), ['Name'])).filter(({ row: of }) => of[0] === name).map(({ column, value }) => [column, value]);
      };
      const agent = Object.fromEntries(await said('/public/agent_hub', `${at}-agent`));
      const hereAt = (path: string): string => new URL(path, who.base_url).href;
      const reached = hereAt(`/a2a/${ulid(String(agentRow['id']))}`);
      expect(agent).toMatchObject({ Description: `What ${at}-agent does`, URL: reached, Version: '1.2.0' });
      expect(Object.fromEntries(await said('/public/mcp_hub', `gateway/${tools}`))['URL']).toBe(hereAt(`/${tools}/mcp`));
      expect(Object.fromEntries(await said('/public/skill_hub', `${at}-plugin`))).toMatchObject({ Description: `What ${at}-plugin does`, Version: '1.0.0' });
    });

    await unchanged('settings', { namespace: 'hub' }, async () => {
      for (const reader of [who.member, who.org_admin]) {
        const { version } = await done(admin, 'GET', HUB);
        await refused(await sessionOf(reader), 'PUT', HUB, 403, 'forbidden', { version, body: CLOSED_HUB });
        const servers = await done(admin, 'GET', MCP_HUB);
        await refused(await sessionOf(reader), 'PUT', MCP_HUB, 403, 'forbidden', { version: servers.version, body: { enabled: false } });
      }
    });
    expect((await done(admin, 'GET', MCP_HUB)).effective).toEqual({ enabled: true });

    await hubIs(admin, CLOSED_HUB);
    await mcpHubIs(admin, false);
    await areAnswered(404, 404, 404, 404);
    await expect.poll(isTold).toBe(false);
    await shows(OFF);
  } finally {
    await hubIs(admin, CLOSED_HUB);
    await mcpHubIs(admin, false);
  }
}

/** Somebody who looks too often is told to wait, and is let in again after that. */
async function lookingTooOften(page: Page, id: HubPage): Promise<void> {
  // The address is counted for ten seconds here, a minute as it comes.
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const { path } = LISTS[0];
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await expect.poll(async () => (await anybody(path)).status).toBe(200);
    // The time that is counted may end while the page opens.
    await expect(async () => {
      let last = await ask(path);
      for (let n = 0; n < 200 && last.status === 200; n += 1) last = await ask(path);
      expect([last.status, JSON.parse(last.said)]).toEqual([429, { code: 'rate_limited' }]);
      expect(Number(last.headers.get('retry-after'))).toBeGreaterThan(0);
      const seesIt = async (its: Page) => {
        const section = await openSection(its, id, 'public_catalog_cards');
        const says = text('shell.rateLimited').split('{{')[0] ?? '';
        // The models and the agents are counted together, the servers and the skills each on their own.
        for (const list of ['model_hub', 'agent_hub']) await expect(blockOf(section, list).getByRole('alert').filter({ hasText: says }), list).toBeVisible({ timeout: 3_000 });
        await expect(listAt(section, path)).toHaveCount(0);
      };
      await newcomer(page, id, seesIt, undefined, false);
    }).toPass({ timeout: 60_000 });
    await expect.poll(async () => (await ask(path)).status, { timeout: 20_000 }).toBe(200);
    await newcomer(page, id, async (its) => {
      await expect(listAt(await openSection(its, id, 'public_catalog_cards'), path)).toBeVisible();
    });
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
}

/** The section of the table: the first list of the catalog has the same name, below a heading of its own. */
const tableSection = async (its: Page, id: HubPage): Promise<Locator> =>
  (await openSection(its, id, 'table_view')).filter({
    has: its.getByRole('heading', { level: 2, name: text(`pages.${id}.table_view`), exact: true }),
  });

/** A model that several providers serve is listed by the ones that do, while it is for everybody. */
async function theTableOfModels(page: Page, id: HubPage): Promise<void> {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const at = `table-${id.replaceAll('_', '-')}`;
  const secret = `failing-${randomUUID()}`;
  const provider = await standIn({ status: 500, json: { error: { message: secret } } });
  const model = await makeModel(admin, `${at}-listed`, provider);
  const second = await done(admin, 'POST', '/admin/v1/deployments', {
    body: {
      group_id: model.group,
      provider: 'anthropic',
      upstream_model: 'claude-haiku-4-5',
      endpoint: { kind: 'url', base_url: provider.url },
      credential_id: model.credential,
    },
  });
  await makeModel(admin, `${at}-kept`, provider);
  const own = await done(admin, 'POST', '/admin/v1/model-groups', { body: { owner_org_id: people().org_admin.org_id, name: `${at}-theirs` } });
  const turned = async (to: 'enable' | 'disable') => {
    const { version } = await done(admin, 'GET', `/admin/v1/deployments/${second.id}`);
    await done(admin, 'POST', `/admin/v1/deployments/${second.id}/${to}`, { version });
  };
  /** What the table says of the model, or nothing; the whole table is what the gateway answers. */
  const says = async (due: Row | undefined): Promise<void> => {
    const items = async (): Promise<Reply['body'][]> => {
      const { status, said } = await anybody('/public/model_hub');
      return status === 200 ? JSON.parse(said).items : [];
    };
    await expect.poll(async () => (await items()).find(({ model_group }) => model_group === model.name)?.providers).toEqual(due?.['providers']);
    const told = await items();
    expect(told.map(({ model_group }) => model_group).sort()).toEqual((await published())[0]);
    await newcomer(page, id, async (its) => {
      const list = listAt(await tableSection(its, id), '/public/model_hub');
      await expect(list).toBeVisible();
      const cells = await tableFigures(list.getByRole('table'), told.length === 0 ? [] : ['Model group']);
      const shown = (column: string) => Object.fromEntries(cells.filter((cell) => cell.column === column).map(({ row: of, value }) => [of[0], value]));
      expect(shown('Providers')).toEqual(Object.fromEntries(told.map(({ model_group, providers }) => [model_group, providers.join(', ') || text('kit.none')])));
      expect(shown('Health')).toEqual(Object.fromEntries(told.map(({ model_group, health }) => [model_group, health === null ? '' : JSON.stringify(health)])));
    });
  };
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await expect.poll(async () => (await anybody('/public/model_hub')).status).toBe(200);
    await says(undefined);
    await makePublic(admin, model.group);
    await says({ providers: ['anthropic', 'openai'] });

    await turned('disable');
    await says({ providers: ['openai'] });
    await turned('enable');
    await says({ providers: ['anthropic', 'openai'] });

    // Everybody is told that it fails, not what was said of it.
    await done(admin, 'POST', `/admin/v1/deployments/${model.deployment}/health-checks`);
    const check = await row('deployment_health_checks', { deployment_id: uuid(model.deployment), source: 'manual' });
    expect(check['status']).toBe('unhealthy');
    let said = '';
    const health = async (): Promise<unknown> => {
      ({ said } = await anybody('/public/model_hub'));
      return JSON.parse(said).items.find(({ model_group }: Row) => model_group === model.name)?.health?.status;
    };
    await expect.poll(health).toBe('unhealthy');
    const organization = await row('organizations', { id: uuid(people().org_admin.org_id) });
    for (const hidden of [secret, provider.url, 'claude-haiku-4-5', own.id, `${at}-theirs`, `${at}-kept`, String(organization['name'])]) {
      expect(said).not.toContain(hidden);
    }
    await says({ providers: ['anthropic', 'openai'] });

    await makePublic(admin, model.group, 'private');
    await says(undefined);
    await makePublic(admin, model.group);
    await says({ providers: ['anthropic', 'openai'] });

    await hubIs(admin, CLOSED_HUB);
    await expect.poll(async () => (await anybody('/public/model_hub')).status).toBe(404);
    await newcomer(page, id, async (its) => {
      const section = await tableSection(its, id);
      await expect(section.getByText(text('hub.off'), { exact: true })).toBeVisible();
      await expect(section.getByRole('table')).toHaveCount(0);
    });
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
}

/** The page is there without a name, and says of the catalog what an administrator wrote. */
async function withoutASession(page: Page, id: HubPage): Promise<void> {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const introduction = `Ask the platform team, <b>${randomUUID()}</b>.`;
  const links = ['https://guide.invalid/start?from=hub', 'https://status.invalid/'];
  /** What the page says about the catalog, `due` or that there is none; it is read with no session and asks for none. */
  const says = async (due?: { introduction: string; links: string[] }) =>
    newcomer(page, id, async (its, asked) => {
      const section = await openSection(its, id, 'works_without_login_when_enabled');
      if (due === undefined) await expect(section.getByText(text('hub.off'), { exact: true })).toBeVisible();
      else {
        await expect(section.getByText(due.introduction, { exact: true })).toBeVisible();
        for (const link of due.links) await expect(section.getByText(link, { exact: true })).toBeVisible();
        await expect(section.getByText(text('hub.off'), { exact: true })).toHaveCount(0);
      }
      const [models, agents, , plugins] = await fourLists(its, id);
      // The servers have a switch of their own.
      expect([models, agents, plugins].map((list) => list === 'off')).toEqual(Array(3).fill(due === undefined));
      await expect(its).toHaveURL(consoleUrl(`/${id}`));
      await expect(its.getByLabel('Password')).toHaveCount(0);
      // The console asks every reader who they are; nothing else of what it manages is read.
      expect(asked.filter((path) => path.startsWith('/admin/') && path !== '/admin/v1/me')).toEqual([]);
      if (due === undefined) return;
      const [link = ''] = due.links;
      await lacking('D121', /element\(s\) not found/, () =>
        expect(section.getByRole('link', { name: link, exact: true })).toHaveAttribute('href', link, { timeout: 3_000 }),
      );
    });
  const isAnswered = (status: number) => expect.poll(async () => (await anybody(HUB_INFO)).status).toBe(status);
  try {
    await hubIs(admin, CLOSED_HUB);
    await isAnswered(404);
    await says();

    const wanted = { public_catalog: true, introduction, useful_links: links };
    await hubIs(admin, wanted);
    await isAnswered(200);
    expect((await row('settings', { namespace: 'hub' }))['value']).toEqual(wanted);
    expect(JSON.parse((await anybody(HUB_INFO)).said)).toEqual({ introduction, useful_links: links });
    await says({ introduction, links });

    await unchanged('settings', { namespace: 'hub' }, async () => {
      const { version } = await done(admin, 'GET', HUB);
      for (const link of ['http://guide.invalid/', 'javascript:alert(1)', 'guide.invalid', 'https://']) {
        const { status, body } = await send(admin, 'PUT', HUB, { version, body: { ...wanted, useful_links: [link] } });
        expect([status, body.error.code], link).toEqual([422, 'validation_failed']);
        expect(body.error.details.fields.map(({ path }: { path: string }) => path)).toEqual([expect.stringContaining('useful_links')]);
      }
      const nobody = await fetch(`${people().base_url}${HUB}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json', 'if-match': `"${String(version)}"` },
        body: JSON.stringify(CLOSED_HUB),
      });
      expect(nobody.status).toBe(401);
    });
    await says({ introduction, links });

    const other = { introduction: `Another word, ${randomUUID()}`, links: ['https://guide.invalid/other'] };
    await hubIs(admin, { public_catalog: true, introduction: other.introduction, useful_links: other.links });
    await expect.poll(async () => JSON.parse((await anybody(HUB_INFO)).said).introduction).toBe(other.introduction);
    await says(other);

    await hubIs(admin, CLOSED_HUB);
    await isAnswered(404);
    await says();
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
}

const CARDS = 'model_hub/public_catalog_cards';
const MODELS = 'model_hub/table_view';
const ABOUT = 'model_hub/works_without_login_when_enabled';
const TABLE_CARDS = 'model_hub_table/public_catalog_cards';
const TABLE_MODELS = 'model_hub_table/table_view';
const TABLE_ABOUT = 'model_hub_table/works_without_login_when_enabled';

proves(CARDS, 'the_four_lists_are_what_is_published_while_it_is', (page) => theFourLists(page, 'model_hub'));
proves(CARDS, 'who_looks_too_often_is_told_to_wait_and_let_in_again', (page) => lookingTooOften(page, 'model_hub'));
proves(MODELS, 'a_model_is_listed_by_its_enabled_providers_while_it_is_public', (page) => theTableOfModels(page, 'model_hub'));
proves(ABOUT, 'it_is_read_without_a_session_while_it_is_published', (page) => withoutASession(page, 'model_hub'));
proves(TABLE_CARDS, 'the_four_lists_are_what_is_published_while_it_is', (page) => theFourLists(page, 'model_hub_table'));
proves(TABLE_CARDS, 'who_looks_too_often_is_told_to_wait_and_let_in_again', (page) => lookingTooOften(page, 'model_hub_table'));
proves(TABLE_MODELS, 'a_model_is_listed_by_its_enabled_providers_while_it_is_public', (page) => theTableOfModels(page, 'model_hub_table'));
proves(TABLE_ABOUT, 'it_is_read_without_a_session_while_it_is_published', (page) => withoutASession(page, 'model_hub_table'));

const REGISTER = 'skills/plugin_marketplace_register_toggle_delete';
const REGISTER_FN = 'plugin_marketplace_register_toggle_delete';
const pluginsOf = (page: Page): Promise<Locator> => openFresh(page, 'skills', REGISTER_FN);
const MARKETPLACE = '/claude-code/marketplace.json';

const pluginBody = (name: string, more: Row = {}): Row => ({
  name,
  plugin_version: '1.0.0',
  description: `What ${name} does`,
  manifest: manifestOf(name),
  enabled: true,
  ...more,
});

/** Has the page register `body`; what the gateway said, and the panel it was written in. */
async function registers(page: Page, section: Locator, body: Row) {
  const panel = await openCreate(section);
  await fieldOf(panel, 'body').fill(JSON.stringify(body));
  return { panel, ...(await wrote(page, PLUGINS, () => press(panel, 'create'))) };
}

async function unnamed(path: string): Promise<{ status: number; body: Reply['body'] }> {
  const { status, said } = await anybody(path);
  return { status, body: JSON.parse(said) };
}

/** The entry `name` of the marketplace as `secret`, or somebody without a key, reads it. */
async function inMarketplace(name: string, secret?: string): Promise<Reply['body']> {
  const { status, body } = secret === undefined ? await unnamed(MARKETPLACE) : await call(secret, MARKETPLACE);
  expect(status).toBe(200);
  return body.plugins.find((plugin: { name: string }) => plugin.name === name);
}

proves(REGISTER, 'a_plugin_is_offered_to_everybody_while_it_is_enabled', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const body = pluginBody('plug-offered', { manifest: { ...manifestOf('plug-offered'), category: 'tests', keywords: ['console'] } });
  const beside = await done(admin, 'POST', PLUGINS, { body: pluginBody('plug-beside') });
  const inHub = async (): Promise<boolean> =>
    (await unnamed('/public/skill_hub')).body.plugins.some(({ name }: { name: string }) => name === 'plug-offered');
  const offered = async (due: boolean) => {
    await expect.poll(async () => (await inMarketplace('plug-offered')) !== undefined).toBe(due);
    await expect.poll(inHub).toBe(due);
    expect(await inMarketplace('plug-beside')).toBeDefined();
  };
  try {
    await hubIs(admin, { ...CLOSED_HUB, public_catalog: true });
    await expect.poll(async () => (await anybody('/public/skill_hub')).status).toBe(200);
    await offered(false);
    await signIn(page, people().admin);
    const { sent, status, body: made } = await registers(page, await pluginsOf(page), body);
    expect([sent, status]).toEqual([body, 201]);
    const { id } = made as { id: string };
    const kept = await row('claude_code_plugins', { id: uuid(id) });
    expect(kept).toMatchObject({ ...body, owner_org: null, version: 1, deleted_at: null });
    await offered(true);
    expect(await inMarketplace('plug-offered')).toMatchObject({ name: 'plug-offered', ...(body['manifest'] as Row) });

    /** The page turns the plugin on or off, which is all that changes. */
    const turns = async (to: 'enable' | 'disable', version: number) => {
      const section = await pluginsOf(page);
      const { status: said } = await wrote(page, `${PLUGINS}/${id}/${to}`, () => act(section, to, id, false));
      expect(said).toBe(200);
      const now = await row('claude_code_plugins', { id: uuid(id) });
      expect(now['version']).toBe(version);
      expect(steady(now)).toEqual({ ...steady(kept), enabled: to === 'enable' });
      const word = text(to === 'enable' ? 'kit.yes' : 'kit.no');
      expect(await saysOf(await pluginsOf(page), id)).toMatchObject({ Name: 'plug-offered', 'Plugin version': '1.0.0', Enabled: word });
      await offered(to === 'enable');
    };
    await turns('disable', 2);
    await turns('enable', 3);
    await turns('disable', 4);
    await turns('enable', 5);

    const section = await pluginsOf(page);
    expect((await wrote(page, `${PLUGINS}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
    expect((await rows('claude_code_plugins', { id: uuid(id) })).filter(({ deleted_at }) => deleted_at === null)).toEqual([]);
    await offered(false);
    const left = await pluginsOf(page);
    await turnToRow(left, beside.id);
    await expect(rowButton(left, text('actions.details'), id)).toHaveCount(0);
    await refused(admin, 'GET', `${PLUGINS}/${id}`, 404, 'not_found');
  } finally {
    await hubIs(admin, CLOSED_HUB);
  }
});

/** A key of a team of each organization. Who is in no team holds no key of it. */
async function keysOfBoth(admin: APIRequestContext, name: string) {
  const { org_admin, other_org, dual } = people();
  return {
    ours: await makeKey(admin, `${name}-ours`, { owner: { user_id: org_admin.user_id } }),
    foreign: await makeKey(admin, `${name}-foreign`, { team_id: other_org.team_id, owner: { user_id: dual.user_id } }),
  };
}

proves(REGISTER, 'a_plugin_of_an_organization_is_for_its_own_keys', async (page) => {
  const { org_admin, other_org, admin: root } = people();
  const admin = await sessionOf(root);
  const { ours, foreign } = await keysOfBoth(admin, 'plug');
  const others = await done(admin, 'POST', PLUGINS, { body: pluginBody('plug-foreign', { owner_org_id: other_org.org_id }) });
  const everybodys = await done(admin, 'POST', PLUGINS, { body: pluginBody('plug-everybodys') });
  await signIn(page, org_admin);
  const section = await pluginsOf(page);
  const body = pluginBody('plug-own', { owner_org_id: org_admin.org_id });
  const { status, body: made } = await registers(page, section, body);
  expect(status).toBe(201);
  expect(await row('claude_code_plugins', { id: uuid(made.id) })).toMatchObject({ name: 'plug-own', owner_org: uuid(org_admin.org_id), enabled: true });
  const read = async () => {
    const readers = [ours.secret, foreign.secret, undefined];
    return Promise.all(readers.map(async (secret) => (await inMarketplace('plug-own', secret)) !== undefined));
  };
  await settled();
  await expect.poll(read).toEqual([true, false, false]);
  const again = await pluginsOf(page);
  await turnToRow(again, made.id);
  for (const { id } of [others, everybodys]) {
    await expect(rowButton(again, text('actions.details'), id)).toHaveCount(0);
    await refused(page.request, 'GET', `${PLUGINS}/${id}`, 404, 'not_found');
  }
  expect((await wrote(page, `${PLUGINS}/${made.id}/disable`, () => act(again, 'disable', made.id, false))).status).toBe(200);
  await expect.poll(read).toEqual([false, false, false]);
});

proves(REGISTER, 'a_registration_that_does_not_fit_changes_nothing', async (page) => {
  const { org_admin, other_org, admin: root } = people();
  const admin = await sessionOf(root);
  const { id, version } = await done(admin, 'POST', PLUGINS, { body: pluginBody('plug-taken') });
  await signIn(page, root);
  await unchanged('claude_code_plugins', {}, async () => {
    const { panel, status, body } = await registers(page, await pluginsOf(page), pluginBody('plug-taken'));
    expect([status, body.error.code]).toEqual([409, 'duplicate']);
    await saysWhy(panel);
    const bad = await registers(page, await pluginsOf(page), pluginBody('Not Fit'));
    expect([bad.status, bad.body.error.code]).toEqual([400, 'invalid_request']);
    await expect(bad.panel.getByRole('alert').filter({ hasText: 'invalid_request' }).first()).toBeVisible();

    const unfit = [
      pluginBody('plug_under'),
      pluginBody('p'.repeat(129)),
      pluginBody('plug-bare', { manifest: {} }),
      pluginBody('plug-huge', { manifest: { ...manifestOf('plug-huge'), note: 'x'.repeat(65_536) } }),
    ];
    for (const one of unfit) await refused(admin, 'POST', PLUGINS, 400, 'invalid_request', { body: one });
    const one = `${PLUGINS}/${id}`;
    await refused(admin, 'POST', `${one}/disable`, 409, 'version_conflict', { version: Number(version) + 1 });
    await refused(admin, 'POST', `${one}/disable`, 428, 'precondition_required');
    await refused(admin, 'POST', `${PLUGINS}/${NOBODY}/enable`, 404, 'not_found', { version: 1 });
    await refused(admin, 'DELETE', `${PLUGINS}/${NOBODY}`, 404, 'not_found');

    // The administrator of one organization makes none for everybody or for another one, and of those there are
    // is not told.
    const own = await sessionOf(org_admin);
    await refused(own, 'POST', PLUGINS, 403, 'forbidden', { body: pluginBody('plug-global') });
    await refused(own, 'POST', PLUGINS, 403, 'forbidden', { body: pluginBody('plug-beyond', { owner_org_id: other_org.org_id }) });
    const { manifest } = pluginBody('plug-taken');
    await refused(own, 'GET', one, 404, 'not_found');
    await refused(own, 'PUT', one, 404, 'not_found', { version, body: { manifest } });
    await refused(own, 'POST', `${one}/disable`, 404, 'not_found', { version });
    await refused(own, 'DELETE', one, 404, 'not_found');
  });

  // Somebody else was faster: that is what the page says, and it does not undo what they did.
  const section = await pluginsOf(page);
  await turnToRow(section, id);
  await done(admin, 'PUT', `${PLUGINS}/${id}`, { version, body: { plugin_version: '2.0.0', manifest: manifestOf('plug-taken'), enabled: true } });
  await unchanged('claude_code_plugins', { id: uuid(id) }, async () => {
    const { status, body } = await wrote(page, `${PLUGINS}/${id}/disable`, () => act(section, 'disable', id, false));
    expect([status, body.error.code]).toEqual([409, 'version_conflict']);
    await expect(section.getByRole('alert').filter({ hasText: text('shell.conflict') }).first()).toBeVisible();
  });
});

proves(REGISTER, 'every_plugin_is_on_some_page_of_the_list', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  for (let n = 0; n < 51; n += 1) await done(admin, 'POST', PLUGINS, { body: pluginBody(`plug-many-${n}`, { enabled: false }) });
  const live = idsOf(await rows('claude_code_plugins', { deleted_at: null }));
  expect(live.length).toBeGreaterThan(50);
  await signIn(page, people().admin);
  const section = await pluginsOf(page);
  const shown = await everyRow(section, PLUGINS, () => pluginsOf(page));
  expect([...shown].sort()).toEqual(live);
});

/** The page of skills is not for `who`, who is told so. */
async function hasNoEntry(page: Page, who: Who): Promise<void> {
  await become(page, who);
  await page.goto(consoleUrl('/skills'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), who.email).toBeVisible();
}

/** Nothing in `section` changes anything. */
async function onlyReads(section: Locator): Promise<void> {
  await expect(section.getByRole('table')).toBeVisible();
  await expect(section.page().getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
}

proves(REGISTER, 'whoever_may_not_register_is_shown_no_way_to', async (page) => {
  test.setTimeout(120_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const { id, version } = await done(admin, 'POST', PLUGINS, { body: pluginBody('plug-read') });
  const { org_id } = who.org_admin;
  await unchanged('claude_code_plugins', {}, async () => {
    for (const reader of [who.platform_viewer, who.member, who.team_admin, who.viewer, who.billing_admin, who.bare]) {
      const context = await sessionOf(reader);
      for (const owner of [{}, { owner_org_id: org_id }]) await refused(context, 'POST', PLUGINS, 403, 'forbidden', { body: pluginBody('plug-denied', owner) });
      for (const [method, path] of [['POST', `${PLUGINS}/${id}/disable`], ['DELETE', `${PLUGINS}/${id}`]] as const) {
        // Who may not even read it is told that there is none.
        const [status, code] = reader === who.platform_viewer ? ([403, 'forbidden'] as const) : ([404, 'not_found'] as const);
        await refused(context, method, path, status, code, { version });
      }
    }
  });
  await become(page, who.platform_viewer);
  const section = await pluginsOf(page);
  await turnToRow(section, id);
  await onlyReads(section);
  for (const reader of [who.member, who.team_admin, who.viewer, who.billing_admin, who.bare]) await hasNoEntry(page, reader);
});

const HOSTED = 'skills/hosted_skills';
const SKILLS = '/admin/v1/skills';
const hostedOf = (page: Page): Promise<Locator> => openFresh(page, 'skills', 'hosted_skills');
const HERE = 'custom_llm_provider=litellm_proxy';

/** A zip archive of one file, stored as it is. */
function zipOf(name: string, content: string): Buffer {
  const [title, data] = [Buffer.from(name), Buffer.from(content)];
  const about = Buffer.alloc(26);
  about.writeUInt16LE(20, 0);
  about.writeUInt16LE(0x21, 8);
  about.writeUInt32LE(crc32(data), 10);
  about.writeUInt32LE(data.length, 14);
  about.writeUInt32LE(data.length, 18);
  about.writeUInt16LE(title.length, 22);
  const file = Buffer.concat([Buffer.from('PK\x03\x04', 'latin1'), about, title, data]);
  const entry = Buffer.concat([Buffer.from('PK\x01\x02\x14\x00', 'latin1'), about, Buffer.alloc(14), title]);
  const end = Buffer.alloc(18);
  end.writeUInt16LE(1, 4);
  end.writeUInt16LE(1, 6);
  end.writeUInt32LE(entry.length, 8);
  end.writeUInt32LE(file.length, 12);
  return Buffer.concat([file, entry, Buffer.from('PK\x05\x06', 'latin1'), end]);
}

interface Hosted {
  /** The id of the management API, and the one the clients of the gateway know it by. */
  id: string;
  known: string;
  archive: Buffer;
}

/** Uploads a skill with `secret`, as a client does: the page has no way to. */
async function hosts(secret: string, name: string): Promise<Hosted> {
  const archive = zipOf('SKILL.md', `---\nname: ${name}\ndescription: What ${name} does\n---\n\nSay ${randomUUID()}.\n`);
  const form = new FormData();
  form.set('name', name);
  form.set('file', new Blob([new Uint8Array(archive)], { type: 'application/zip' }), `${name}.zip`);
  const reply = await fetch(`${people().base_url}/v1/skills?${HERE}`, { method: 'POST', headers: { authorization: `Bearer ${secret}` }, body: form });
  const said = await reply.text();
  expect(reply.status, said).toBe(200);
  const kept = await row('skills', { name });
  return { id: ulid(String(kept['id'])), known: (JSON.parse(said) as { id: string }).id, archive };
}

/** The details of `skill` in `section`, once they are read: until then they have no form for anybody. */
async function detailsOf(section: Locator, skill: Hosted): Promise<Locator> {
  const panel = await openRow(section, skill.id);
  await expect(panel).toContainText(createHash('sha256').update(skill.archive).digest('hex'));
  return panel;
}

/** Whether a client with `secret` still has the skill, and the bytes of its archive. */
async function holds(secret: string, skill: Hosted): Promise<[number, boolean]> {
  const { status } = await call(secret, `/v1/skills/${skill.known}?${HERE}`);
  const reply = await fetch(`${people().base_url}/v1/skills/${skill.known}/archive?${HERE}`, { headers: { authorization: `Bearer ${secret}` } });
  return [status, reply.status === 200 && Buffer.from(await reply.arrayBuffer()).equals(skill.archive)];
}

const live = async (more: Row = {}): Promise<string[]> => idsOf(await rows('skills', { deleted_at: null, ...more }));

proves(HOSTED, 'a_skill_is_listed_and_used_until_it_is_deleted', async (page) => {
  const { admin: root, org_admin } = people();
  const key = await makeKey(await sessionOf(org_admin), 'host-key');
  const [first, second] = [await hosts(key.secret, 'host-first'), await hosts(key.secret, 'host-second')];
  const [doomed, spared] = [await row('skills', { id: uuid(first.id) }), await row('skills', { id: uuid(second.id) })];
  expect(doomed).toMatchObject({ owner_org: uuid(org_admin.org_id), team_id: uuid(org_admin.team_id), visibility: 'private', deleted_at: null });
  expect(await rows('blobs', { blob_id: doomed['archive_blob_id'] })).not.toEqual([]);
  expect(await holds(key.secret, first)).toEqual([200, true]);

  await signIn(page, root);
  const section = await hostedOf(page);
  expect((await everyRow(section, SKILLS, () => hostedOf(page))).sort()).toEqual(await live());
  const whole = await hostedOf(page);
  expect(await saysOf(whole, first.id)).toMatchObject({ Name: 'host-first', Visibility: text('options.visibility.private') });
  expect((await wrote(page, `${SKILLS}/${first.id}`, () => act(whole, 'delete', first.id))).status).toBe(204);
  expect((await row('skills', { id: uuid(first.id) }))['deleted_at']).not.toBeNull();
  expect(await rows('blobs', { blob_id: doomed['archive_blob_id'] })).toEqual([]);
  await expect.poll(() => holds(key.secret, first)).toEqual([404, false]);
  const left = await hostedOf(page);
  await turnToRow(left, second.id);
  await expect(rowButton(left, text('actions.details'), first.id)).toHaveCount(0);
  expect(await row('skills', { id: uuid(second.id) })).toEqual(spared);
  expect(await holds(key.secret, second)).toEqual([200, true]);
});

/** Has the organization `id` show its published skills to everybody, or to nobody. */
async function showsSkills(admin: APIRequestContext, id: string, public_skills_index: boolean): Promise<void> {
  const path = `/admin/v1/organizations/${id}`;
  const { version } = await done(admin, 'GET', path);
  await done(admin, 'PATCH', path, { version, body: { public_skills_index } });
  expect((await done(admin, 'GET', path)).public_skills_index).toBe(public_skills_index);
  await settled();
}

proves(HOSTED, 'a_published_skill_is_for_everybody_until_it_is_private_again', async (page) => {
  const { admin: root, org_admin } = people();
  const key = await makeKey(await sessionOf(org_admin), 'host-publisher');
  const skill = await hosts(key.secret, 'host-published');
  const kept = await row('skills', { id: uuid(skill.id) });
  const organization = await row('organizations', { id: uuid(org_admin.org_id) });
  const [index, zip] = [
    `/.well-known/skills/index.json?org=${encodeURIComponent(String(organization['name']))}`,
    `/.well-known/skills/${skill.known}.zip`,
  ];
  const isKeptBack = async () => {
    expect((await anybody(zip)).status).toBe(404);
    expect((await anybody(index)).said).not.toContain('host-published');
  };
  await isKeptBack();
  await signIn(page, root);
  const becomes = async (visibility: 'public' | 'private') => {
    const section = await hostedOf(page);
    const form = formOf(await openRow(section, skill.id), 'set_visibility');
    await fieldOf(form, 'visibility').selectOption(visibility);
    const { sent, status } = await wrote(page, `${SKILLS}/${skill.id}/visibility`, () => press(form, 'set_visibility'));
    expect([sent, status]).toEqual([{ visibility }, 200]);
    expect(steady(await row('skills', { id: uuid(skill.id) }))).toEqual({ ...steady(kept), visibility });
    expect((await saysOf(await hostedOf(page), skill.id))['Visibility']).toBe(text(`options.visibility.${visibility}`));
  };
  await becomes('public');
  // The platform decides which organizations show anything to everybody, and this one shows nothing yet.
  await isKeptBack();
  await showsSkills(page.request, org_admin.org_id, true);
  await expect.poll(async () => (await anybody(zip)).status).toBe(200);
  await expect.poll(async () => (await anybody(index)).said).toContain('host-published');
  await becomes('private');
  await isKeptBack();
  await becomes('public');
  await expect.poll(async () => (await anybody(zip)).status).toBe(200);
  await showsSkills(page.request, org_admin.org_id, false);
  await isKeptBack();
  await becomes('private');
  expect(await holds(key.secret, skill)).toEqual([200, true]);
});

proves(HOSTED, 'only_who_may_changes_a_skill', async (page) => {
  test.setTimeout(150_000);
  const who = people();
  const admin = await sessionOf(who.admin);
  const { ours, foreign } = await keysOfBoth(admin, 'host');
  const skill = await hosts(ours.secret, 'host-guarded');
  const other = await hosts(foreign.secret, 'host-of-others');
  const [own, theirs] = [`${SKILLS}/${skill.id}`, `${SKILLS}/${other.id}`];
  const [orgAdmin, viewer] = [await sessionOf(who.org_admin), await sessionOf(who.platform_viewer)];
  const open = { body: { visibility: 'public' } };
  await unchanged('skills', {}, async () => {
    for (const visibility of ['everybody', '', null]) {
      await refused(admin, 'PUT', `${own}/visibility`, 400, 'invalid_request', { body: { visibility } });
    }
    await refused(admin, 'PUT', `${SKILLS}/${NOBODY}/visibility`, 404, 'not_found', open);
    await refused(admin, 'DELETE', `${SKILLS}/${NOBODY}`, 404, 'not_found');
    await refused(orgAdmin, 'PUT', `${own}/visibility`, 403, 'forbidden', open);
    for (const [method, path] of [['GET', theirs], ['DELETE', theirs], ['PUT', `${theirs}/visibility`]] as const) {
      await refused(orgAdmin, method, path, 404, 'not_found', method === 'PUT' ? open : {});
    }
    expect(await holds(foreign.secret, other)).toEqual([200, true]);
    await refused(viewer, 'DELETE', own, 403, 'forbidden');
    await refused(viewer, 'PUT', `${own}/visibility`, 403, 'forbidden', open);
    for (const reader of [who.member, who.team_admin, who.viewer, who.billing_admin, who.bare]) {
      const context = await sessionOf(reader);
      await refused(context, 'DELETE', own, 404, 'not_found');
      await refused(context, 'GET', SKILLS, 403, 'forbidden');
      await hasNoEntry(page, reader);
    }

    await become(page, who.platform_viewer);
    const all = await hostedOf(page);
    expect((await everyRow(all, SKILLS, () => hostedOf(page))).sort()).toEqual(await live());
    const read = await hostedOf(page);
    await onlyReads(read);
    await expect(formOf(await detailsOf(read, skill), 'set_visibility')).toHaveCount(0);
  });

  await become(page, who.org_admin);
  const list = await hostedOf(page);
  expect((await everyRow(list, SKILLS, () => hostedOf(page))).sort()).toEqual(await live({ owner_org: uuid(who.org_admin.org_id) }));
  const section = await hostedOf(page);
  const panel = await detailsOf(section, skill);
  await lacking('D61', /Received: +1/, () => expect(formOf(panel, 'set_visibility')).toHaveCount(0, { timeout: 3_000 }));
  const whole = await hostedOf(page);
  expect((await wrote(page, own, () => act(whole, 'delete', skill.id))).status).toBe(204);
  expect((await row('skills', { id: uuid(skill.id) }))['deleted_at']).not.toBeNull();
});
