import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  call,
  done,
  everyItem,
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
  toolsOf,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Answer, Model, Reply, Row } from './support/desk';
import { consoleUrl } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  blockOf,
  choose,
  confirm,
  directoryOf,
  everyRow,
  fieldOf,
  filterBy,
  formOf,
  idsIn,
  openCreate,
  openedRow,
  openFresh,
  openRow,
  press,
  rowAction,
  saved,
  saysOf,
  saysWhy,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';

const SERVERS = '/admin/v1/mcp-servers';
const SPECS = '/admin/v1/mcp-openapi-specs';
const CATALOG = '/admin/v1/mcp-catalog/discover';
/** The id of nothing. What one may not see is answered as this is: that it is there is not told (design 8.10.15). */
const NO_SUCH = '01J00000000000000000000000';

/** Shows everything again in the list in `place`. */
const clearFilters = (place: Locator): Promise<void> =>
  place.getByRole('search').getByRole('button', { name: text('kit.clearFilters'), exact: true }).click();

/** The one row of `table` that holds `holding`, once it has been written. */
async function written(table: string, holding: Row): Promise<Row> {
  await expect.poll(async () => (await rows(table, holding)).length).toBe(1);
  return row(table, holding);
}

const idOf = ({ id }: Row): string => ulid(String(id));

const codeOf = ({ body }: Reply): unknown => body?.error?.code;

/** What stays of a server that is written to. */
const lasting = ({ config_version: _config, updated_by_user_id: _by, ...rest }: Row): Row => steady(rest);

/** A key of the team of `org_admin` that may use tools. */
const toolKey = async (name: string, more: Row = {}): Promise<{ id: string; secret: string }> =>
  makeKey(await sessionOf(people().org_admin), name, { scopes: ['inference', 'mcp'], ...more });

const callTool = (secret: string, name: string, args: Row = {}): Promise<Reply> =>
  call(secret, '/mcp-rest/tools/call', { name, arguments: args });

/** The tool `name` answers what it was told: the server behind it was reached. */
async function echoes(secret: string, name: string): Promise<void> {
  const said = randomUUID();
  const reply = await callTool(secret, name, { text: said });
  expect(reply.status, JSON.stringify(reply.body)).toBe(200);
  expect(JSON.stringify(reply.body.content)).toContain(said);
}

/** An OpenAPI document with one operation for each of `names`. */
const specOf = (...names: string[]): Row => ({
  openapi: '3.0.3',
  info: { title: 'Tools', version: '1.0.0' },
  servers: [{ url: 'https://tools.invalid' }],
  paths: Object.fromEntries(
    names.map((name) => [
      `/${name}`,
      { get: { operationId: name, summary: `What ${name} does`, responses: { 200: { description: 'Done' } } } },
    ]),
  ),
});

const CRUD = 'mcp-servers/server_crud_import_discover_openapi';
const crudOf = (page: Page): Promise<Locator> => openFresh(page, 'mcp-servers', 'server_crud_import_discover_openapi');

proves(CRUD, 'a_server_made_on_the_page_answers_keys_until_it_is_deleted', async (page) => {
  // The tools of a server are asked for anew only once what was remembered of them is old.
  test.setTimeout(150_000);
  const upstream = await toolServer();
  const key = await toolKey('crud-made');
  expect((await toolsOf(key.secret)).filter((name) => name.startsWith('crud_made-'))).toEqual([]);
  expect((await callTool(key.secret, 'crud_made-echo')).status).toBe(404);
  expect(await upstream.asked()).toEqual([]);

  await signIn(page, people().admin);
  const section = await crudOf(page);
  const form = await openCreate(section);
  await fieldOf(form, 'name').fill('crud_made');
  await fieldOf(form, 'transport').selectOption('http');
  await fieldOf(form, 'url').fill(upstream.url);
  await fieldOf(form, 'auth').fill('{"kind":"none"}');
  await fieldOf(form, 'visibility').selectOption('all_keys');
  await fieldOf(form, 'default_cost_per_query').fill('0');
  await press(form, 'create');

  const held = await written('mcp_servers', { name: 'crud_made' });
  expect(held).toMatchObject({
    owner_org: null,
    alias: null,
    short_prefix: null,
    transport: 'http',
    url: upstream.url,
    auth: { kind: 'none' },
    credential_id: null,
    static_headers: {},
    forward_headers: [],
    visibility: 'all_keys',
    network_exposure: 'public',
    approval_status: 'active',
    public_listing: false,
    version: 1,
    deleted_at: null,
  });
  const id = idOf(held);
  const read = await done(page.request, 'GET', `${SERVERS}/${id}`);
  for (const name of ['name', 'transport', 'url', 'auth', 'visibility', 'network_exposure', 'approval_status', 'version']) {
    expect(read[name], name).toEqual(held[name]);
  }
  expect([Number(read.default_cost_per_query), read.price_unstated]).toEqual([0, false]);
  expect(await saysOf(blockOf(await crudOf(page), 'mcp-servers'), id)).toMatchObject({
    Name: 'crud_made',
    Transport: text('options.transport.http'),
    URL: upstream.url,
    Visibility: text('options.visibility.all_keys'),
  });
  await offers(key.secret, 'crud_made', ['echo', 'whoami']);
  await echoes(key.secret, 'crud_made-echo');

  // The name a server is called by is part of the names of its tools.
  const edit = formOf(await openRow(blockOf(section, 'mcp-servers'), id), 'save');
  await fieldOf(edit, 'alias').fill('crud_alias');
  await press(edit, 'save');
  await saved(edit);
  const after = await row('mcp_servers', { id: held['id'] });
  expect(lasting(after)).toEqual({ ...lasting(held), alias: 'crud_alias' });
  expect(after['version']).toBe(2);
  await offers(key.secret, 'crud_alias', ['echo', 'whoami']);
  await offers(key.secret, 'crud_made', []);
  await echoes(key.secret, 'crud_alias-echo');

  const list = blockOf(await crudOf(page), 'mcp-servers');
  await act(list, 'delete', id);
  await expect.poll(async () => (await row('mcp_servers', { id: held['id'] }))['deleted_at']).not.toBeNull();
  await expect.poll(async () => (await idsIn(list)).includes(id)).toBe(false);
  expect((await everyItem(page.request, SERVERS)).map((server) => server.id)).not.toContain(id);
  await refused(page.request, 'GET', `${SERVERS}/${id}`, 404, 'not_found');
  await offers(key.secret, 'crud_alias', []);
  const asked = (await upstream.asked()).length;
  expect((await callTool(key.secret, 'crud_alias-echo')).status).toBe(404);
  expect((await upstream.asked()).length).toBe(asked);
});

proves(CRUD, 'clearing_the_static_headers_asks_first_and_nothing_else_changes', async (page) => {
  const admin = await sessionOf(people().admin);
  const value = randomUUID();
  const id = await makeServer(admin, 'crud_headers', 'http://127.0.0.1:1/mcp', {
    visibility: 'granted',
    static_headers: { 'x-crud-team': value },
    forward_headers: ['x-crud-trace'],
  });
  await done(admin, 'PUT', `${SERVERS}/${id}`, {
    version: 1,
    body: serverBody('crud_headers', 'http://127.0.0.1:1/mcp', {
      visibility: 'granted',
      static_headers: { 'x-crud-team': value },
      forward_headers: ['x-crud-trace'],
      settings: { timeout_ms: 7_000 },
    }),
  });
  const held = await row('mcp_servers', { id: uuid(id) });
  expect(held).toMatchObject({ forward_headers: ['x-crud-trace'], timeout_ms: 7_000 });

  await signIn(page, people().admin);
  const list = blockOf(await crudOf(page), 'mcp-servers');
  const panel = await openRow(list, id);
  await expect(panel.getByText('x-crud-team').first()).toBeVisible();
  await expect(page.getByText(value)).toHaveCount(0);
  const edit = formOf(panel, 'save');
  await fieldOf(edit, 'alias').fill('crud_headers_alias');
  await unchanged('mcp_servers', { id: held['id'] }, async () => {
    await press(edit, 'save');
    await expect(page.getByText(text('kit.confirmClear').replace('{{names}}', 'x-crud-team'))).toBeVisible();
    await page.getByRole('button', { name: text('dialog.cancel'), exact: true }).click();
    await expect(page.getByText(text('kit.confirmClear').replace('{{names}}', 'x-crud-team'))).toBeHidden();
  });

  // Given anew they are kept, and nothing is asked.
  const fresh = randomUUID();
  await fieldOf(edit, 'static_headers').fill(JSON.stringify({ 'x-crud-team': fresh }));
  await press(edit, 'save');
  await saved(edit);
  const kept = await row('mcp_servers', { id: held['id'] });
  const changed = Object.keys(held).filter((name) => JSON.stringify(kept[name]) !== JSON.stringify(held[name]));
  expect(changed.filter((name) => !['version', 'config_version', 'updated_at', 'updated_by_user_id'].includes(name)).sort()).toEqual(['alias', 'static_headers']);
  expect((await done(admin, 'GET', `${SERVERS}/${id}`)).static_header_names).toEqual(['x-crud-team']);

  const again = formOf(await openRow(blockOf(await crudOf(page), 'mcp-servers'), id), 'save');
  await press(again, 'save');
  await confirm(page);
  await saved(again);
  const cleared = await done(admin, 'GET', `${SERVERS}/${id}`);
  expect(cleared).toMatchObject({ static_header_names: [], alias: 'crud_headers_alias', forward_headers: ['x-crud-trace'], timeout_ms: 7_000, version: 4 });
  expect((await row('mcp_servers', { id: held['id'] }))['static_headers']).toEqual({});
  await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

proves(CRUD, 'what_somebody_else_saved_meanwhile_is_not_overwritten', async (page) => {
  const admin = await sessionOf(people().admin);
  const id = await makeServer(admin, 'crud_raced', 'http://127.0.0.1:1/mcp', { visibility: 'granted' });
  await signIn(page, people().admin);
  const edit = formOf(await openRow(blockOf(await crudOf(page), 'mcp-servers'), id), 'save');
  await fieldOf(edit, 'alias').fill('crud_mine');
  const body = serverBody('crud_raced', 'http://127.0.0.1:1/mcp', { visibility: 'granted', alias: 'crud_theirs' });
  await done(admin, 'PUT', `${SERVERS}/${id}`, { version: 1, body });
  await unchanged('mcp_servers', { id: uuid(id) }, async () => {
    await press(edit, 'save');
    await expect(edit.getByRole('alert').filter({ hasText: text('shell.conflict') })).toBeVisible();
    await refused(admin, 'PUT', `${SERVERS}/${id}`, 409, 'version_conflict', { version: 1, body });
    expect((await send(admin, 'PUT', `${SERVERS}/${id}`, { body })).status).toBe(428);
  });
  await edit.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(fieldOf(edit, 'alias')).toHaveValue('crud_theirs');
  await fieldOf(edit, 'alias').fill('crud_mine');
  await press(edit, 'save');
  await saved(edit);
  expect(await row('mcp_servers', { id: uuid(id) })).toMatchObject({ alias: 'crud_mine', version: 3 });
  await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

proves(CRUD, 'what_is_no_server_is_refused_and_nothing_is_made', async (page) => {
  const admin = await sessionOf(people().admin);
  const once = randomUUID();
  const { id: taken } = await done(admin, 'POST', SERVERS, { body: serverBody('crud_taken', 'http://127.0.0.1:1/mcp', { visibility: 'granted' }), once });
  await signIn(page, people().admin);
  const form = await openCreate(await crudOf(page));
  await unchanged('mcp_servers', {}, async () => {
    await fieldOf(form, 'name').fill('crud_refused');
    await fieldOf(form, 'transport').selectOption('http');
    await fieldOf(form, 'url').fill('http://127.0.0.1:1/mcp');
    await fieldOf(form, 'auth').fill('{"kind":"none"}');
    // Without its price nothing is sent, and the gateway takes none either.
    const sent: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST' && request.url().endsWith(SERVERS)) sent.push(request.url());
    });
    await press(form, 'create');
    await expect(fieldOf(form, 'default_cost_per_query')).toBeFocused();
    expect(sent).toEqual([]);
    const { default_cost_per_query: _price, ...unpriced } = serverBody('crud_refused', 'http://127.0.0.1:1/mcp');
    const priceless = await send(admin, 'POST', SERVERS, { body: unpriced });
    expect([priceless.status, codeOf(priceless), priceless.body.error.details]).toEqual([
      422,
      'invalid_server_settings',
      expect.objectContaining({ field: 'default_cost_per_query' }),
    ]);

    await fieldOf(form, 'default_cost_per_query').fill('0');
    await fieldOf(form, 'url').fill('ftp://127.0.0.1/mcp');
    await press(form, 'create');
    await expect(form.getByRole('alert').filter({ hasText: /invalid_server(?!_)/ })).toBeVisible();
    const wrong = await send(admin, 'POST', SERVERS, { body: serverBody('crud_refused', 'ftp://127.0.0.1/mcp') });
    expect([wrong.status, codeOf(wrong)]).toEqual([422, 'invalid_server']);
    const reason = String(wrong.body.error.details.reason);
    expect(reason).toMatch(/http/);
    await lacking('D58', /invalid_server/, () => expect(form.getByRole('alert').first()).toContainText(reason, { timeout: 3_000 }));

    await fieldOf(form, 'url').fill('http://127.0.0.1:1/mcp');
    await fieldOf(form, 'name').fill('crud_taken');
    await press(form, 'create');
    await saysWhy(form);
    await refused(admin, 'POST', SERVERS, 409, 'name_taken', { body: serverBody('crud_taken', 'http://127.0.0.1:1/mcp') });
    await refused(admin, 'POST', SERVERS, 422, 'invalid_server', { body: serverBody('Not-A-Name', 'http://127.0.0.1:1/mcp') });
    // The key of what was made is not taken for something else.
    await refused(admin, 'POST', SERVERS, 422, 'idempotency_mismatch', { body: serverBody('crud_refused', 'http://127.0.0.1:1/mcp'), once });
  });
  await done(admin, 'DELETE', `${SERVERS}/${taken}`);
});

proves(CRUD, 'servers_are_imported_all_of_them_or_none', async (page) => {
  const upstream = await toolServer();
  const key = await toolKey('crud-imported');
  await signIn(page, people().admin);
  const section = await crudOf(page);
  const form = formOf(section, 'import');
  const answered = page.waitForResponse((reply) => reply.url().endsWith(`${SERVERS}:import`));
  await fieldOf(form, 'servers').fill(JSON.stringify([serverBody('crud_import_a', upstream.url), serverBody('crud_import_b', upstream.url)]));
  await press(form, 'import');
  const reply = await answered;
  expect(reply.status()).toBe(201);
  const { committed, results } = (await reply.json()) as { committed: boolean; results: { index: number; id: string }[] };
  expect(committed).toBe(true);
  const [first, second] = [await row('mcp_servers', { name: 'crud_import_a' }), await row('mcp_servers', { name: 'crud_import_b' })];
  expect(results.map(({ index, id }) => [index, id])).toEqual([
    [0, idOf(first)],
    [1, idOf(second)],
  ]);
  const list = blockOf(await crudOf(page), 'mcp-servers');
  for (const one of [first, second]) {
    expect(one).toMatchObject({ url: upstream.url, transport: 'http', visibility: 'all_keys', approval_status: 'active', version: 1 });
    await turnToRow(list, idOf(one));
  }
  await offers(key.secret, 'crud_import_a', ['echo', 'whoami']);
  await offers(key.secret, 'crud_import_b', ['echo', 'whoami']);
  await echoes(key.secret, 'crud_import_b-echo');

  await unchanged('mcp_servers', {}, async () => {
    const more = [serverBody('crud_import_c', upstream.url), serverBody('crud_import_a', upstream.url)];
    const refusal = await send(page.request, 'POST', `${SERVERS}:import`, { body: { servers: more } });
    expect([refusal.status, refusal.body.committed]).toEqual([422, false]);
    await fieldOf(form, 'servers').fill(JSON.stringify(more));
    await press(form, 'import');
    await expect(form.getByRole('alert').first()).toBeVisible();
    // The gateway says which one it was, and why.
    await lacking('D59', /http_error/, () => expect(form.getByRole('alert').first()).toContainText('name_taken', { timeout: 3_000 }));
  });
  for (const one of [first, second]) await done(page.request, 'DELETE', `${SERVERS}/${idOf(one)}`);
});

proves(CRUD, 'a_specification_is_read_from_its_address_refreshed_and_its_tools_listed', async (page) => {
  // What was read of a specification is remembered for half a minute.
  test.setTimeout(150_000);
  const [old, fresh] = [specOf('list_pets', 'show_pet'), specOf('list_pets', 'show_pet', 'feed_pet')];
  const source = await standIn({ json: old }, { json: fresh });
  await signIn(page, people().admin);
  const section = await crudOf(page);
  const specs = blockOf(section, 'mcp-openapi-specs');
  const create = async (name: string, url: string): Promise<Locator> => {
    await press(specs, 'create');
    const form = section.getByRole('group', { name: text('actions.create'), exact: true });
    await fieldOf(form, 'name').fill(name);
    await fieldOf(form, 'url').fill(url);
    await press(form, 'create');
    return form;
  };
  await create('crud_spec', `${source.url}/openapi.json`);
  const held = await written('mcp_openapi_specs', { name: 'crud_spec' });
  const id = idOf(held);
  expect(held).toMatchObject({ owner_org: null, source_url: `${source.url}/openapi.json`, version: 1 });
  expect(held['fetched_at']).not.toBeNull();
  expect(await done(page.request, 'GET', `${SPECS}/${id}`)).toMatchObject({ name: 'crud_spec', content_sha256: String(held['content_sha256']).replace(/^\\x/, ''), version: 1 });
  const listed = async (): Promise<string[]> =>
    (await done(page.request, 'GET', `${SPECS}/${id}/tools`)).tools.map(({ name }: { name: string }) => name).sort();
  expect(await listed()).toEqual(['list_pets', 'show_pet']);
  const tools = blockOf(section, 'mcp-openapi-specs/{spec_id}/tools');
  await choose(tools, text('fields.spec_id'), id);
  await expect.poll(async () => (await idsIn(tools)).sort()).toEqual(['list_pets', 'show_pet']);
  await expect(tools.getByText('What show_pet does').first()).toBeVisible();

  await act(specs, 'refresh', id, false);
  await expect.poll(async () => (await row('mcp_openapi_specs', { id: held['id'] }))['version']).toBe(2);
  const after = await row('mcp_openapi_specs', { id: held['id'] });
  expect(after['content_sha256']).not.toBe(held['content_sha256']);
  expect([after['name'], after['source_url'], after['owner_org']]).toEqual([held['name'], held['source_url'], null]);
  expect((await source.asked()).map(({ path }) => path)).toEqual(['/openapi.json', '/openapi.json']);
  await expect.poll(listed, { timeout: 45_000 }).toEqual(['feed_pet', 'list_pets', 'show_pet']);
  const renewed = blockOf(await crudOf(page), 'mcp-openapi-specs/{spec_id}/tools');
  await choose(renewed, text('fields.spec_id'), id);
  await expect.poll(async () => (await idsIn(renewed)).sort()).toEqual(['feed_pet', 'list_pets', 'show_pet']);

  await unchanged('mcp_openapi_specs', {}, async () => {
    const form = await create('crud_spec_lost', 'http://127.0.0.1:1/openapi.json');
    await expect(form.getByRole('alert').filter({ hasText: 'fetch_failed' })).toBeVisible();
    await refused(page.request, 'POST', SPECS, 502, 'fetch_failed', { body: { name: 'crud_spec_lost', url: 'http://127.0.0.1:1/openapi.json' } });
    await refused(page.request, 'POST', SPECS, 409, 'name_taken', { body: { name: 'crud_spec', content: JSON.stringify(old) } });
    await refused(page.request, 'POST', `${SPECS}/${id}/refresh`, 409, 'version_conflict', { version: 1 });
  });
});

proves(CRUD, 'the_catalog_shows_what_the_gateway_knows_narrowed_by_words_and_category', async (page) => {
  await signIn(page, people().admin);
  const catalog = blockOf(await crudOf(page), 'mcp-catalog/discover');
  const known: { id: string; title: string; category: string; description: string }[] = (await done(page.request, 'GET', CATALOG)).items;
  expect(known.length).toBeGreaterThan(1);
  await expect.poll(() => idsIn(catalog)).toEqual(known.map(({ id }) => id));
  const cells = await tableFigures(catalog.getByRole('table'), []);
  for (const { id, title, category } of known) {
    const of = (column: string) => cells.find((cell) => cell.row[0] === id && cell.column === column)?.value;
    expect([of('Title'), of('Category')], id).toEqual([title, category]);
  }

  const narrow = (name: string, value: string) => async () => {
    await filterBy(catalog, name, value);
    await catalog.getByRole('search').getByLabel(text(`fields.${name}`), { exact: true }).press('Enter');
  };
  const [one] = known;
  const category = one?.category ?? '';
  const inCategory = known.filter((entry) => entry.category === category).map(({ id }) => id);
  expect(await everyRow(catalog, CATALOG, narrow('category', category))).toEqual(inCategory);
  await clearFilters(catalog);
  await expect.poll(() => idsIn(catalog)).toEqual(known.map(({ id }) => id));
  const word = (one?.title ?? '').toLowerCase();
  const found = await everyRow(catalog, CATALOG, narrow('query', word));
  expect(found).toContain(one?.id);
  expect(found.length).toBeLessThan(known.length);
});

proves(CRUD, 'the_list_is_whole_page_after_page_and_narrowed_by_organization', async (page) => {
  const admin = await sessionOf(people().admin);
  const { org_id } = people().other_org;
  const many = Array.from({ length: 52 }, (_, n) => serverBody(`crud_many_${n}`, 'http://127.0.0.1:1/mcp', { visibility: 'granted' }));
  // An organization may not point at this machine.
  const theirs = ['a', 'b'].map((end) => serverBody(`crud_theirs_${end}`, 'https://tools.invalid/mcp', { owner_org: org_id, visibility: 'granted' }));
  await done(admin, 'POST', `${SERVERS}:import`, { body: { servers: [...many, ...theirs] } });
  const active = async (holding: Row = {}): Promise<string[]> =>
    idsOf((await rows('mcp_servers', holding)).filter((server) => server['deleted_at'] === null));

  await signIn(page, people().admin);
  const list = blockOf(await crudOf(page), 'mcp-servers');
  const narrowed = await everyRow(list, SERVERS, () => filterBy(list, 'org_id', org_id));
  expect([...narrowed].sort()).toEqual(await active({ owner_org: uuid(org_id) }));
  expect(narrowed.length).toBeGreaterThanOrEqual(2);
  const all = await everyRow(list, SERVERS, () => clearFilters(list));
  expect(new Set(all).size).toBe(all.length);
  expect([...all].sort()).toEqual(await active());
  await refused(admin, 'GET', `${SERVERS}?limit=0`, 400, 'invalid_request');
  for (const { id, name } of await rows('mcp_servers', { deleted_at: null })) {
    if (/^crud_(many|theirs)_/.test(String(name))) await done(admin, 'DELETE', `${SERVERS}/${ulid(String(id))}`);
  }
});

proves(CRUD, 'who_may_not_write_changes_nothing_and_sees_no_more_than_theirs', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const url = 'https://tools.invalid/mcp';
  const [ours, theirs] = [
    await makeServer(admin, 'crud_ours', url, { owner_org: who.org_admin.org_id, visibility: 'granted' }),
    await makeServer(admin, 'crud_others', url, { owner_org: who.other_org.org_id, visibility: 'granted' }),
  ];
  const viewer = await sessionOf(who.platform_viewer);
  const [member, orgAdmin] = [await sessionOf(who.member), await sessionOf(who.org_admin)];
  await unchanged('mcp_openapi_specs', {}, () =>
    unchanged('mcp_servers', {}, async () => {
      for (const context of [viewer, member]) {
        await refused(context, 'POST', SERVERS, 403, 'forbidden', { body: serverBody('crud_denied', url) });
        // An import is answered for each of its servers.
        const imported = await send(context, 'POST', `${SERVERS}:import`, { body: { servers: [serverBody('crud_denied', url)] } });
        expect([imported.status, imported.body]).toMatchObject([422, { committed: false, results: [{ index: 0, status: 'failed', error: { code: 'forbidden' } }] }]);
        await refused(context, 'POST', SPECS, 403, 'forbidden', { body: { name: 'crud_denied', content: JSON.stringify(specOf('list_pets')) } });
      }
      await refused(viewer, 'DELETE', `${SERVERS}/${ours}`, 403, 'forbidden');
      await refused(viewer, 'PUT', `${SERVERS}/${ours}`, 403, 'forbidden', { version: 1, body: serverBody('crud_ours', url) });
      // The platform's own and those of others are not theirs to make or to change.
      expect((await send(orgAdmin, 'POST', SERVERS, { body: serverBody('crud_denied', url) })).status).toBe(403);
      for (const id of [theirs, NO_SUCH]) {
        await refused(orgAdmin, 'DELETE', `${SERVERS}/${id}`, 404, 'not_found');
        await refused(orgAdmin, 'PUT', `${SERVERS}/${id}`, 404, 'not_found', {
          version: 1,
          body: serverBody('crud_others', url, { owner_org: who.other_org.org_id }),
        });
      }
      await refused(orgAdmin, 'POST', SERVERS, 422, 'invalid_server', {
        body: serverBody('crud_denied', 'http://127.0.0.1:1/mcp', { owner_org: who.org_admin.org_id }),
      });
    }),
  );
  await refused(member, 'GET', SERVERS, 403, 'forbidden');
  await refused(orgAdmin, 'GET', `${SERVERS}/${theirs}`, 404, 'not_found');
  const seen = (await everyItem(orgAdmin, SERVERS)).map(({ id }) => id);
  expect(seen).toContain(ours);
  expect(seen).not.toContain(theirs);

  await signIn(page, who.platform_viewer);
  const section = await crudOf(page);
  const list = section.getByRole('region', { name: text('blocks.mcp-servers'), exact: true });
  const panel = await openedRow(list, ours);
  await expect(panel.getByText('crud_ours').first()).toBeVisible();
  await expect(formOf(section, 'save')).toHaveCount(0);
  await expect(formOf(section, 'import')).toHaveCount(0);
  await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
  await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
  for (const id of [ours, theirs]) await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

const HEALTH = 'mcp-servers/health_status';
const health = (id: string): string => `${SERVERS}/${id}/health`;

/** What a page says in the terms of `place`, by their names. */
const termsIn = (place: Locator): Promise<Record<string, string>> =>
  place
    .locator('dl')
    .first()
    .evaluate((list) =>
      Object.fromEntries([...list.querySelectorAll('dt')].map((name) => [name.textContent.trim(), name.nextElementSibling?.textContent.trim() ?? ''])),
    );

proves(HEALTH, 'the_page_shows_what_the_last_check_of_a_server_found', async (page) => {
  // A server that does not answer is waited for fifteen seconds.
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const slow = await standIn({ delay_ms: 25_000, json: {} });
  const checked = { visibility: 'granted' };
  const answering = await makeServer(admin, 'health_answers', (await toolServer()).url, checked);
  const silent = await makeServer(admin, 'health_silent', `${slow.url}/mcp`, checked);
  // Without the credential of a user nothing can be checked.
  const never = await makeServer(admin, 'health_never', (await toolServer()).url, { ...checked, auth: { kind: 'byok', scheme: 'bearer' } });
  await signIn(page, people().admin);
  const expected: [string, string, string | null][] = [
    [answering, 'healthy', null],
    [silent, 'unhealthy', 'timeout'],
    [never, 'unknown', null],
  ];
  for (const [id, status, error_class] of expected) {
    if (status !== 'unknown') {
      const fresh = await done(admin, 'GET', `${health(id)}?refresh=true`);
      expect([fresh.status, fresh.error_class ?? null]).toEqual([status, error_class]);
    }
    const section = await openFresh(page, 'mcp-servers', 'health_status');
    await choose(section, text('fields.server_id'), id);
    await expect(section.locator('dl').first()).toBeVisible();
    const said = await termsIn(section);
    expect(said['Status'], id).toBe(status);
    expect(said['Error class'], id).toBe(error_class ?? text('kit.none'));
    const kept = await rows('mcp_server_health', { server_id: uuid(id) });
    if (status === 'unknown') {
      // The gateway may have tried by itself since, and has found out no more.
      expect(kept.map((one) => [one['status'], one['error_class']])).toEqual(kept.map(() => [status, null]));
      if (kept.length === 0) expect(said['Checked at']).toBe(text('kit.none'));
      continue;
    }
    expect(kept.map((one) => [one['status'], one['error_class']])).toEqual([[status, error_class]]);
    const read = await done(admin, 'GET', health(id));
    // The gateway checks by itself every half minute: what was shown is that check or the one before it.
    const at = Date.parse(said['Checked at'] ?? '');
    expect(at).toBeLessThanOrEqual(Date.parse(read.checked_at));
    expect(Date.parse(read.checked_at) - at).toBeLessThan(60_000);
  }
  for (const id of [answering, silent, never]) await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

proves(HEALTH, 'a_server_that_is_gone_or_of_others_is_not_there', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const theirs = await makeServer(admin, 'health_theirs', 'https://tools.invalid/mcp', { owner_org: who.other_org.org_id });
  for (const other of [who.org_admin, who.member]) await refused(await sessionOf(other), 'GET', health(theirs), 404, 'not_found');
  expect((await send(admin, 'GET', health(theirs))).status).toBe(200);
  await done(admin, 'DELETE', `${SERVERS}/${theirs}`);
  await refused(admin, 'GET', health(theirs), 404, 'not_found');

  await signIn(page, who.admin);
  const section = await openFresh(page, 'mcp-servers', 'health_status');
  await choose(section, text('fields.server_id'), theirs);
  await expect(section.getByRole('alert').filter({ hasText: 'not_found' })).toBeVisible();
  await expect(section.locator('dl')).toHaveCount(0);

  await become(page, who.member);
  await page.goto(consoleUrl('/mcp-servers'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
});

const SUBMISSIONS = '/admin/v1/mcp-server-submissions';
const TOOLSETS = '/admin/v1/mcp-toolsets';
const GRANTS = '/admin/v1/mcp-grants';
const SUBMIT = 'mcp-servers/submissions_and_toolsets';
const submissionsOf = (page: Page): Promise<Locator> => openFresh(page, 'mcp-servers', 'submissions_and_toolsets');

const statusOf = async (context: APIRequestContext, method: string, path: string, more: Parameters<typeof send>[3] = {}): Promise<number> =>
  (await send(context, method, path, more)).status;

const theOrg = (): string => uuid(people().org_admin.org_id);

/** A server that its tools are known of without asking it, which an organization may have. */
const openapiBody = (name: string, spec: string, more: Row = {}): Row => ({
  name,
  owner_org: people().org_admin.org_id,
  transport: 'openapi',
  openapi_spec_id: spec,
  auth: { kind: 'none' },
  default_cost_per_query: '0',
  ...more,
});

const makeSpec = async (admin: APIRequestContext, name: string, ...tools: string[]): Promise<string> =>
  (await done(admin, 'POST', SPECS, { body: { name, owner_org: people().org_admin.org_id, content: JSON.stringify(specOf(...tools)) } })).id;

proves(SUBMIT, 'a_submitted_server_is_offered_to_keys_from_its_approval_to_its_end', async (page) => {
  // The tools of a server are asked for anew only once what was remembered of them is old.
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const { user_id: self } = await done(admin, 'GET', '/admin/v1/me');
  const spec = await makeSpec(admin, 'sub_spec', 'list_pets');
  const key = await toolKey('sub-key');

  await signIn(page, people().admin);
  const form = formOf(await submissionsOf(page), 'submit');
  const submit = async (name: string): Promise<Row> => {
    await fieldOf(form, 'name').fill(name);
    await fieldOf(form, 'owner_org').fill(people().org_admin.org_id);
    await fieldOf(form, 'transport').selectOption('openapi');
    await fieldOf(form, 'openapi_spec_id').fill(spec);
    await fieldOf(form, 'auth').fill('{"kind":"none"}');
    await fieldOf(form, 'default_cost_per_query').fill('0');
    expect((await wrote(page, SUBMISSIONS, () => press(form, 'submit'))).status).toBe(201);
    // The form empties itself once it is answered: the next one is not filled in before.
    await expect(fieldOf(form, 'name')).toHaveValue('');
    return written('mcp_servers', { name });
  };
  const kept = await submit('sub_kept');
  const dropped = await submit('sub_dropped');
  for (const one of [kept, dropped]) {
    expect(one).toMatchObject({
      owner_org: theOrg(),
      transport: 'openapi',
      openapi_spec_id: uuid(spec),
      approval_status: 'pending_review',
      submitted_by_user_id: uuid(self),
      reviewed_by_user_id: null,
      reviewed_at: null,
      version: 1,
    });
    expect(one['submitted_at']).not.toBeNull();
  }
  await offers(key.secret, 'sub_kept', []);

  const list = blockOf(await submissionsOf(page), 'mcp-servers');
  await act(list, 'approve', idOf(kept), false);
  await act(list, 'reject', idOf(dropped));
  for (const [one, approval_status] of [
    [kept, 'active'],
    [dropped, 'rejected'],
  ] as const) {
    await expect.poll(async () => (await row('mcp_servers', { id: one['id'] }))['approval_status']).toBe(approval_status);
    const after = await row('mcp_servers', { id: one['id'] });
    expect(after).toMatchObject({ reviewed_by_user_id: uuid(self), submitted_by_user_id: uuid(self), openapi_spec_id: uuid(spec), auth: { kind: 'none' } });
    expect(after['reviewed_at']).not.toBeNull();
    expect((await done(admin, 'GET', `${SERVERS}/${idOf(one)}`)).approval_status).toBe(approval_status);
  }
  const shown = blockOf(await submissionsOf(page), 'mcp-servers');
  expect((await saysOf(shown, idOf(kept)))['Approval status']).toBe('active');
  expect((await saysOf(shown, idOf(dropped)))['Approval status']).toBe('rejected');
  await offers(key.secret, 'sub_kept', ['list_pets']);
  await offers(key.secret, 'sub_dropped', []);

  await done(admin, 'DELETE', `${SERVERS}/${idOf(kept)}`);
  await offers(key.secret, 'sub_kept', []);
  expect((await callTool(key.secret, 'sub_kept-list_pets')).status).toBe(404);
});

proves(SUBMIT, 'only_a_waiting_server_is_reviewed_and_only_by_who_may', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const spec = await makeSpec(admin, 'sub_review_spec', 'list_pets');
  const [member, orgAdmin] = [await sessionOf(who.member), await sessionOf(who.org_admin)];
  const waiting = (await done(member, 'POST', SUBMISSIONS, { body: openapiBody('sub_waiting', spec) })).id;
  expect(await row('mcp_servers', { id: uuid(waiting) })).toMatchObject({ approval_status: 'pending_review', submitted_by_user_id: uuid(who.member.user_id) });
  const active = await makeServer(admin, 'sub_active', 'http://127.0.0.1:1/mcp', { visibility: 'granted' });

  await signIn(page, who.admin);
  const list = blockOf(await submissionsOf(page), 'mcp-servers');
  await unchanged('mcp_servers', {}, async () => {
    for (const answer of ['approve', 'reject']) {
      for (const id of [waiting, NO_SUCH]) await refused(member, 'POST', `${SUBMISSIONS}/${id}/${answer}`, 404, 'not_found', { body: {} });
      await refused(await sessionOf(who.platform_viewer), 'POST', `${SUBMISSIONS}/${waiting}/${answer}`, 403, 'forbidden', { body: {} });
      await refused(admin, 'POST', `${SUBMISSIONS}/${active}/${answer}`, 409, 'not_reviewable', { body: {} });
      for (const id of [active, NO_SUCH]) await refused(orgAdmin, 'POST', `${SUBMISSIONS}/${id}/${answer}`, 404, 'not_found', { body: {} });
    }
    await refused(admin, 'POST', SUBMISSIONS, 422, 'stdio_not_submittable', {
      body: { name: 'sub_stdio', transport: 'stdio', auth: { kind: 'none' }, owner_org: who.org_admin.org_id, default_cost_per_query: '0' },
    });
    const approve = await rowAction(list, 'approve', active);
    await lacking('D77', /Received: +visible/, () => expect(approve).toBeHidden({ timeout: 3_000 }));
    await approve.click();
    await saysWhy(list);
  });
  // The administrator of the organization reviews what is of the organization.
  await done(orgAdmin, 'POST', `${SUBMISSIONS}/${waiting}/approve`, { body: {} });
  expect(await row('mcp_servers', { id: uuid(waiting) })).toMatchObject({ approval_status: 'active', reviewed_by_user_id: uuid(who.org_admin.user_id) });

  // Who may submit a server has a place to do it.
  await become(page, who.member);
  await page.goto(consoleUrl('/mcp-servers'));
  await lacking('D44', /element\(s\) not found/, () => expect(formOf(page.getByRole('main'), 'submit')).toBeVisible({ timeout: 3_000 }));
  for (const id of [waiting, active]) await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

/** The version of the protocol the client of these cases speaks. */
const PROTOCOL = '2025-11-25';

/** One message to the MCP endpoint at `route`, of a session once there is one. */
const tellServer = (secret: string, route: string, message: Row, session?: string): Promise<Reply> =>
  call(
    secret,
    route,
    { jsonrpc: '2.0', ...message },
    {
      accept: 'application/json, text/event-stream',
      ...(session === undefined ? {} : { 'mcp-session-id': session, 'mcp-protocol-version': PROTOCOL }),
    },
  );

/** What a message was answered with, be it sent as a document or as the last event of a stream. */
function answerOf({ body }: Reply): Reply['body'] {
  if (typeof body !== 'string') return body;
  const events = body.split('\n').filter((line) => line.startsWith('data:'));
  const last = events.map((line) => line.slice('data:'.length).trim()).filter((data) => data !== '').at(-1);
  if (last === undefined) throw new Error(`no answer in ${body}`);
  return JSON.parse(last);
}

const greet = (secret: string, route = '/mcp'): Promise<Reply> =>
  tellServer(secret, route, {
    id: 1,
    method: 'initialize',
    params: { protocolVersion: PROTOCOL, capabilities: {}, clientInfo: { name: 'console-tools', version: '1.0.0' } },
  });

/** A session at `route`, ready to be used; its id. */
async function startSession(secret: string, route = '/mcp'): Promise<string> {
  const reply = await greet(secret, route);
  expect(reply.status, JSON.stringify(reply.body)).toBe(200);
  const session = reply.headers['mcp-session-id'];
  if (session === undefined) throw new Error('no session was given');
  expect((await tellServer(secret, route, { method: 'notifications/initialized' }, session)).status).toBe(202);
  return session;
}

const listOver = (secret: string, session: string, route = '/mcp'): Promise<Reply> =>
  tellServer(secret, route, { id: 2, method: 'tools/list', params: {} }, session);

proves(SUBMIT, 'a_toolset_gives_its_tools_to_the_keys_it_is_granted_to', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const server = await makeServer(admin, 'set_tools', (await toolServer()).url);
  const key = await toolKey('set-key');
  const route = '/toolset/set_narrow/mcp';
  const gives = async (names: string[]) => {
    await settled();
    await expect
      .poll(async () => {
        const reply = answerOf(await listOver(key.secret, await startSession(key.secret, route), route));
        return reply.result.tools.map(({ name }: { name: string }) => name).sort();
      })
      .toEqual(names);
  };
  const closed = async () => {
    await settled();
    await expect.poll(async () => (await greet(key.secret, route)).status).toBe(404);
  };

  await signIn(page, people().admin);
  const section = await submissionsOf(page);
  const list = blockOf(section, 'mcp-toolsets');
  await press(list, 'create');
  const form = section.getByRole('group', { name: text('actions.create'), exact: true });
  await fieldOf(form, 'name').fill('set_narrow');
  await fieldOf(form, 'tools').fill(JSON.stringify({ [server]: ['echo'] }));
  await press(form, 'create');
  const held = await written('mcp_toolsets', { name: 'set_narrow' });
  const id = idOf(held);
  expect(held).toMatchObject({ owner_org: null, version: 1 });
  const parts = async () => (await rows('mcp_toolset_tools', { toolset_id: held['id'] })).map((one) => [one['server_id'], one['tool_name']]);
  expect(await parts()).toEqual([[uuid(server), 'echo']]);
  expect(await done(admin, 'GET', `${TOOLSETS}/${id}`)).toMatchObject({ name: 'set_narrow', tools: { [server]: ['echo'] }, version: 1 });
  await closed();
  const grant = (await done(admin, 'POST', GRANTS, { body: { mcp_toolset_id: id, team_id: people().org_admin.team_id } })).id;
  await gives(['set_tools-echo']);

  const again = blockOf(await submissionsOf(page), 'mcp-toolsets');
  const edit = formOf(await openRow(again, id), 'replace_toolset');
  await fieldOf(edit, 'tools').fill(JSON.stringify({ [server]: ['whoami'] }));
  await press(edit, 'replace_toolset');
  await saved(edit);
  expect(await parts()).toEqual([[uuid(server), 'whoami']]);
  expect(await row('mcp_toolsets', { id: held['id'] })).toMatchObject({ name: 'set_narrow', owner_org: null, description: held['description'], version: 2 });
  await gives(['set_tools-whoami']);

  // While it is granted it stays.
  const last = blockOf(await submissionsOf(page), 'mcp-toolsets');
  await unchanged('mcp_toolsets', { id: held['id'] }, async () => {
    await refused(admin, 'DELETE', `${TOOLSETS}/${id}`, 409, 'toolset_in_use');
    await act(last, 'delete', id);
    await saysWhy(last);
  });
  await done(admin, 'DELETE', `${GRANTS}/${grant}`);
  await closed();
  await act(blockOf(await submissionsOf(page), 'mcp-toolsets'), 'delete', id);
  await expect.poll(async () => (await everyItem(admin, TOOLSETS)).map((one) => one.id)).not.toContain(id);
  await refused(admin, 'GET', `${TOOLSETS}/${id}`, 404, 'not_found');
  await done(admin, 'DELETE', `${SERVERS}/${server}`);
});

proves(SUBMIT, 'a_toolset_holds_only_what_its_owner_sees_and_is_made_by_who_may', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const theirs = await makeServer(admin, 'set_theirs', 'https://tools.invalid/mcp', { owner_org: who.other_org.org_id });
  await signIn(page, who.admin);
  const section = await submissionsOf(page);
  const orgAdmin = await sessionOf(who.org_admin);
  const own = { name: 'set_refused', owner_org: who.org_admin.org_id, tools: { [theirs]: ['echo'] } };
  await unchanged('mcp_toolsets', {}, async () => {
    await press(blockOf(section, 'mcp-toolsets'), 'create');
    const form = section.getByRole('group', { name: text('actions.create'), exact: true });
    await fieldOf(form, 'name').fill(own.name);
    await fieldOf(form, 'owner_org').fill(own.owner_org);
    await fieldOf(form, 'tools').fill(JSON.stringify(own.tools));
    await press(form, 'create');
    await expect(form.getByRole('alert').filter({ hasText: 'unknown_server' })).toBeVisible();
    await refused(orgAdmin, 'POST', TOOLSETS, 422, 'unknown_server', { body: own });
    for (const other of [who.member, who.platform_viewer]) {
      await refused(await sessionOf(other), 'POST', TOOLSETS, 403, 'forbidden', { body: { name: 'set_refused', owner_org: own.owner_org } });
    }
    await refused(orgAdmin, 'POST', TOOLSETS, 403, 'forbidden', { body: { name: 'set_refused' } });
  });
  const { id, version } = await done(orgAdmin, 'POST', TOOLSETS, { body: { name: 'set_own', owner_org: own.owner_org } });
  await unchanged('mcp_toolsets', {}, async () => {
    await refused(orgAdmin, 'POST', TOOLSETS, 409, 'name_taken', { body: { name: 'set_own', owner_org: own.owner_org } });
    await refused(orgAdmin, 'PUT', `${TOOLSETS}/${id}`, 409, 'version_conflict', { version: Number(version) + 1, body: { tools: {} } });
    expect(await statusOf(orgAdmin, 'PUT', `${TOOLSETS}/${id}`, { body: { tools: {} } })).toBe(428);
  });
  await done(orgAdmin, 'DELETE', `${TOOLSETS}/${id}`);
  await done(admin, 'DELETE', `${SERVERS}/${theirs}`);
});

const SESSIONS = '/admin/v1/mcp-sessions';
const LIVE = 'mcp-servers/sessions_list_terminate';
const sessionsAt = (org: string, prefix?: string): string =>
  `${SESSIONS}?org_id=${org}${prefix === undefined ? '' : `&session_id_prefix=${prefix}`}`;
const liveIn = async (context: APIRequestContext, org: string): Promise<string[]> =>
  (await done(context, 'GET', sessionsAt(org))).items.map((one: { session_id_prefix: string }) => one.session_id_prefix);

proves(LIVE, 'a_terminated_session_is_over_and_a_new_one_works', async (page) => {
  const { org_id, user_id, team_id } = people().org_admin;
  const key = await toolKey('live-ended');
  const [ending, staying] = [await startSession(key.secret), await startSession(key.secret)];
  const [prefix, other] = [ending.slice(0, 8), staying.slice(0, 8)];
  for (const session of [ending, staying]) expect((await listOver(key.secret, session)).status).toBe(200);

  await signIn(page, people().admin);
  const section = await openFresh(page, 'mcp-servers', 'sessions_list_terminate');
  await choose(section, text('fields.org_id'), org_id);
  await turnToRow(section, prefix);
  expect((await idsIn(section)).sort()).toEqual((await liveIn(page.request, org_id)).sort());
  const { items } = await done(page.request, 'GET', sessionsAt(org_id));
  expect(items.find((one: Row) => one['session_id_prefix'] === prefix)).toMatchObject({
    client_name: 'console-tools',
    client_version: '1.0.0',
    user_id,
    team_id,
    client_ip: '127.0.0.1',
  });
  expect(await saysOf(section, prefix)).toMatchObject({ 'Client name': 'console-tools', 'Client version': '1.0.0' });
  // The whole id is the handle of the session.
  await expect(page.getByText(ending)).toHaveCount(0);

  const answered = page.waitForResponse((reply) => reply.request().method() === 'DELETE');
  await act(section, 'terminate', prefix);
  const { terminated } = (await (await answered).json()) as { terminated: { session_id_prefix: string }[] };
  expect(terminated.map((one) => one.session_id_prefix)).toEqual([prefix]);
  await expect.poll(() => idsIn(section)).not.toContain(prefix);
  expect((await listOver(key.secret, ending)).status).toBe(404);
  expect((await listOver(key.secret, staying)).status).toBe(200);
  expect(await liveIn(page.request, org_id)).toContain(other);
  const again = await startSession(key.secret);
  expect((await listOver(key.secret, again)).status).toBe(200);

  const { user_id: self } = await done(page.request, 'GET', '/admin/v1/me');
  const noted = (await rows('audit_log', { action: 'mcp_session.terminate' })).filter(({ details }) => JSON.stringify(details).includes(prefix));
  expect(noted).toHaveLength(1);
  expect(noted[0]).toMatchObject({ actor_id: self, target_kind: 'mcp_session', target_id: org_id, org_id: uuid(org_id), details: { ended: [prefix] } });
});

proves(LIVE, 'what_names_no_session_of_theirs_ends_none', async (page) => {
  const who = people();
  const { org_id } = who.org_admin;
  const key = await toolKey('live-kept');
  const session = await startSession(key.secret);
  const prefix = session.slice(0, 8);
  const [admin, orgAdmin] = [await sessionOf(who.admin), await sessionOf(who.org_admin)];
  const ended = async () => (await rows('audit_log', { action: 'mcp_session.terminate' })).filter(({ details }) => JSON.stringify(details).includes(prefix)).length;
  expect(await statusOf(admin, 'GET', SESSIONS)).toBe(400);
  expect(await statusOf(admin, 'DELETE', `${SESSIONS}?session_id_prefix=${prefix}`)).toBe(400);
  expect(await statusOf(admin, 'DELETE', sessionsAt(org_id))).toBe(400);
  expect(await statusOf(admin, 'DELETE', sessionsAt(org_id, session.slice(0, 7)))).toBe(400);
  await refused(orgAdmin, 'DELETE', sessionsAt(who.other_org.org_id, prefix), 403, 'forbidden');
  await refused(orgAdmin, 'GET', sessionsAt(who.other_org.org_id), 403, 'forbidden');
  for (const other of [who.member, who.platform_viewer]) {
    await refused(await sessionOf(other), 'DELETE', sessionsAt(org_id, prefix), 403, 'forbidden');
  }
  await refused(await sessionOf(who.member), 'GET', sessionsAt(org_id), 403, 'forbidden');
  // The same prefix in another organization names nothing there.
  expect((await done(admin, 'DELETE', sessionsAt(who.other_org.org_id, prefix))).terminated).toEqual([]);
  expect((await listOver(key.secret, session)).status).toBe(200);
  expect(await ended()).toBe(0);

  await signIn(page, who.platform_viewer);
  const read = await openFresh(page, 'mcp-servers', 'sessions_list_terminate');
  await choose(read, text('fields.org_id'), org_id);
  await turnToRow(read, prefix);
  await expect(read.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);

  // Who administers the organization of the user may end the session, and has nothing to do it with.
  await become(page, who.org_admin);
  const own = await openFresh(page, 'mcp-servers', 'sessions_list_terminate');
  await turnToRow(own, prefix);
  await lacking('D76', /element\(s\) not found/, () =>
    expect(own.getByRole('button', { name: new RegExp(`^${text('kit.actions')} (.* )?${prefix}$`) })).toBeVisible({ timeout: 3_000 }),
  );
  expect((await done(orgAdmin, 'DELETE', sessionsAt(org_id, prefix))).terminated).toHaveLength(1);
  expect((await listOver(key.secret, session)).status).toBe(404);
});

const THEIRS = 'mcp-servers/user_credentials_and_variables';
const credentialsOf = (server: string, user?: string): string => `${SERVERS}/${server}/user-credentials${user === undefined ? '' : `/${user}`}`;
const storeOwn = async (who: Parameters<typeof sessionOf>[0], server: string, key: string): Promise<void> => {
  await done(await sessionOf(who), 'PUT', `/admin/v1/me/mcp-servers/${server}/credential`, { body: { key } });
};

proves(THEIRS, 'a_revoked_credential_ends_the_calls_of_its_user_until_a_new_one', async (page) => {
  test.setTimeout(120_000);
  const { member } = people();
  const admin = await sessionOf(people().admin);
  const own = randomUUID();
  const upstream = await toolServer(`Bearer ${own}`);
  const server = await makeServer(admin, 'cred_byok', upstream.url, { auth: { kind: 'byok', scheme: 'bearer' } });
  const key = await toolKey('cred-key', { owner: { user_id: member.user_id } });
  await storeOwn(member, server, own);
  const works = async () => {
    await settled();
    let last: Reply | undefined;
    await expect.poll(async () => (last = await callTool(key.secret, 'cred_byok-whoami')).status).toBe(200);
    expect(JSON.stringify(last?.body.content)).toContain(`Bearer ${own}`);
  };
  await works();

  await signIn(page, people().admin);
  const section = await openFresh(page, 'mcp-servers', 'user_credentials_and_variables');
  await choose(section, text('fields.server_id'), server);
  await turnToRow(section, member.user_id);
  const held = await row('mcp_user_credentials', { server_id: uuid(server) });
  expect(held).toMatchObject({ user_id: uuid(member.user_id), org_id: theOrg(), kind: 'api_key', expires_at: null });
  const [read, ...more] = (await done(admin, 'GET', credentialsOf(server))).items;
  expect(more).toEqual([]);
  expect(read).toMatchObject({ user_id: member.user_id, org_id: people().org_admin.org_id, kind: held['kind'], scopes: held['scopes'] ?? [] });
  expect(Date.parse(read.updated_at)).toBe(Date.parse(String(held['updated_at'])));
  expect(await idsIn(section)).toEqual([member.user_id]);
  expect((await saysOf(section, member.user_id))['Kind']).toBe(text('options.kind.api_key'));
  // Nothing shows the credential itself.
  for (const shown of [JSON.stringify(read), JSON.stringify(held), await page.content()]) expect(shown).not.toContain(own);

  await act(section, 'revoke', member.user_id);
  await expect.poll(() => rows('mcp_user_credentials', { server_id: uuid(server) })).toEqual([]);
  await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();
  await settled();
  const asked = (await upstream.asked()).length;
  const without = await callTool(key.secret, 'cred_byok-whoami');
  expect([without.status, codeOf(without)]).toEqual([412, 'setup_required']);
  expect((await upstream.asked()).length).toBe(asked);
  await refused(admin, 'DELETE', credentialsOf(server, member.user_id), 404, 'not_found');

  await storeOwn(member, server, own);
  await works();
  await done(admin, 'DELETE', `${SERVERS}/${server}`);
});

proves(THEIRS, 'only_who_administers_all_of_a_user_revokes_what_the_user_stored', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  // Of a server of the platform only its own administrators revoke anything.
  const server = await makeServer(admin, 'cred_guarded', 'https://tools.invalid/mcp', { owner_org: who.org_admin.org_id, auth: { kind: 'byok', scheme: 'bearer' } });
  await storeOwn(who.member, server, randomUUID());
  await storeOwn(who.dual, server, randomUUID());
  const orgAdmin = await sessionOf(who.org_admin);
  await unchanged('mcp_user_credentials', { server_id: uuid(server) }, async () => {
    await refused(await sessionOf(who.platform_viewer), 'GET', credentialsOf(server), 403, 'forbidden');
    for (const other of [who.member, who.platform_viewer]) {
      await refused(await sessionOf(other), 'DELETE', credentialsOf(server, who.dual.user_id), 403, 'forbidden');
    }
    // This one has a role in another organization too.
    await refused(orgAdmin, 'DELETE', credentialsOf(server, who.dual.user_id), 403, 'forbidden');
  });

  await signIn(page, who.org_admin);
  const section = await openFresh(page, 'mcp-servers', 'user_credentials_and_variables');
  await choose(section, text('fields.server_id'), server);
  await turnToRow(section, who.member.user_id);
  await lacking('D76', /element\(s\) not found/, () =>
    expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} (.* )?${who.member.user_id}$`) })).toBeVisible({ timeout: 3_000 }),
  );
  await done(orgAdmin, 'DELETE', credentialsOf(server, who.member.user_id));
  expect((await rows('mcp_user_credentials', { server_id: uuid(server) })).map((one) => one['user_id'])).toEqual([uuid(who.dual.user_id)]);
  await done(admin, 'DELETE', `${SERVERS}/${server}`);
});

const NEAREST = 'mcp-servers/semantic_filter_and_tool_search_settings';
const FILTER = '/admin/v1/mcp-settings/semantic-filter';
const filterField = (section: Locator, name: string): Locator => section.getByLabel(text(`settings.semantic_filter.${name}`), { exact: true });
const FILTER_DEFAULTS = { enabled: false, embedding_model_group: null, top_k: 10, similarity_threshold: 0.3, min_tools: 20 };

/** What the platform has stored of the tools; none before the first write. */
const platformTools = async (): Promise<Row | undefined> => (await rows('mcp_settings')).find((one) => one['owner_org'] === null);

/** Stores `settings` over what is there. */
async function putFilter(admin: APIRequestContext, settings: Row): Promise<void> {
  const { version } = await done(admin, 'GET', FILTER);
  await done(admin, 'PUT', FILTER, { ...(version === null || version === undefined ? {} : { version }), body: settings });
}

/** The answer of an embedding provider: one of `vectors` for each text. */
const embedded = (...vectors: number[][]) => ({
  json: {
    object: 'list',
    model: 'text-embedding-3-small',
    data: vectors.map((embedding, index) => ({ object: 'embedding', index, embedding })),
    usage: { prompt_tokens: 5, total_tokens: 5 },
  },
});

proves(NEAREST, 'a_model_is_sent_the_tools_nearest_to_the_question_while_it_is_on', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const servers: string[] = [];
  for (const name of ['near_a', 'near_b', 'near_c']) servers.push(await makeServer(admin, name, (await toolServer()).url));
  const names = ['near_a-echo', 'near_a-whoami', 'near_b-echo', 'near_b-whoami', 'near_c-echo'];
  const question = [1, 0, 0];
  // The question first, then the tools in their order; those are kept, and from then on it is the question alone.
  // Three of the five are near enough to it, one more than are to be sent.
  const embedder = await standIn(
    embedded(question),
    embedded([0, 1, 0], [0.9, 0.1, 0], [0, 0, 1], [0.5, 0.5, 0], [0.8, 0.2, 0]),
    embedded(question),
  );
  await makeModel(admin, 'near-embed', embedder, { upstream_model: 'text-embedding-3-small' });
  const model = await makeModel(admin, 'near-chat');
  const key = await toolKey('near-key');
  for (const name of ['near_a', 'near_b', 'near_c']) await offers(key.secret, name, ['echo', 'whoami']);
  const tools = names.map((name) => ({ type: 'function', function: { name, description: `Tool ${name}`, parameters: { type: 'object' } } }));
  /** The tools that come to the model of a chat that brings `brought`, and what is said of it. */
  const sent = async (brought = tools): Promise<[string[], string | undefined]> => {
    const reply = await call(key.secret, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: 'who am I?' }], tools: brought });
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    const last = (await model.provider.asked()).at(-1)?.json as { tools: { function: { name: string } }[] };
    return [last.tools.map((tool) => tool.function.name).sort(), reply.headers['x-litellm-semantic-filter']];
  };
  await settled();
  expect(await sent()).toEqual([names, undefined]);

  await signIn(page, people().admin);
  const section = await openFresh(page, 'mcp-servers', 'semantic_filter_and_tool_search_settings');
  // What nobody has filled in is what the gateway goes by when nobody has said.
  await filterField(section, 'embedding_model_group').fill('near-embed');
  await press(section, 'save');
  await saved(section);
  const before = await platformTools();
  expect((before?.['value'] as Row)['semantic_filter']).toEqual({
    ...FILTER_DEFAULTS,
    embedding_model_group: 'near-embed',
    similarity_threshold: expect.closeTo(0.3, 5),
  });

  await filterField(section, 'enabled').check();
  await filterField(section, 'top_k').fill('2');
  await filterField(section, 'similarity_threshold').fill('0.3');
  await filterField(section, 'min_tools').fill('4');
  await press(section, 'save');
  await saved(section);
  const on = { enabled: true, embedding_model_group: 'near-embed', top_k: 2, similarity_threshold: expect.closeTo(0.3, 5), min_tools: 4 };
  const held = await platformTools();
  expect((held?.['value'] as Row)['semantic_filter']).toEqual(on);
  expect(held?.['version']).toBe(Number(before?.['version']) + 1);
  expect(await done(admin, 'GET', FILTER)).toEqual({ settings: on, version: held?.['version'] });
  const again = await openFresh(page, 'mcp-servers', 'semantic_filter_and_tool_search_settings');
  await expect(filterField(again, 'enabled')).toBeChecked();
  await expect(filterField(again, 'embedding_model_group')).toHaveValue('near-embed');
  await expect(filterField(again, 'top_k')).toHaveValue('2');
  await expect(filterField(again, 'min_tools')).toHaveValue('4');
  await settled();
  expect(await sent()).toEqual([['near_a-whoami', 'near_c-echo'], '5->2']);
  expect(await sent()).toEqual([['near_a-whoami', 'near_c-echo'], '5->2']);
  // No more than so many tools are not sorted out.
  expect(await sent(tools.slice(0, 4))).toEqual([names.slice(0, 4), undefined]);

  // What is not near enough is not sent, however much room there is.
  await filterField(again, 'top_k').fill('4');
  await press(again, 'save');
  await saved(again);
  await settled();
  expect(await sent()).toEqual([['near_a-whoami', 'near_b-whoami', 'near_c-echo'], '5->3']);

  await filterField(again, 'top_k').fill('2');
  await filterField(again, 'enabled').uncheck();
  await press(again, 'save');
  await saved(again);
  await settled();
  expect(await sent()).toEqual([names, undefined]);

  // A number may not be left out, of the page or of what is sent; the model of what is off may.
  const off = { ...on, enabled: false };
  const { version } = await done(admin, 'GET', FILTER);
  await unchanged('mcp_settings', {}, async () => {
    for (const name of ['top_k', 'similarity_threshold', 'min_tools']) await filterField(again, name).fill('');
    await press(again, 'save');
    await expect(again.getByRole('alert').filter({ hasText: text('kit.invalidValue') })).toHaveCount(3);
    const { top_k: _left, ...short } = { ...off, similarity_threshold: 0.3 };
    await refused(admin, 'PUT', FILTER, 400, 'invalid_request', { version, body: short });
  });
  for (const [name, value] of [
    ['embedding_model_group', ''],
    ['top_k', '2'],
    ['similarity_threshold', '0.3'],
    ['min_tools', '4'],
  ] as const) {
    await filterField(again, name).fill(value);
  }
  await press(again, 'save');
  await expect
    .poll(async () => ((await platformTools())?.['value'] as Row)['semantic_filter'])
    .toEqual({ ...off, embedding_model_group: null });
  for (const id of servers) await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

proves(NEAREST, 'what_cannot_work_or_was_changed_meanwhile_is_not_saved', async (page) => {
  const admin = await sessionOf(people().admin);
  await makeModel(admin, 'near-first', undefined, { upstream_model: 'text-embedding-3-small' });
  // Something is stored, so that there is a version.
  await putFilter(admin, FILTER_DEFAULTS);
  await signIn(page, people().admin);
  const section = await openFresh(page, 'mcp-servers', 'semantic_filter_and_tool_search_settings');
  const alert = section.getByRole('alert');
  await unchanged('mcp_settings', {}, async () => {
    await filterField(section, 'enabled').check();
    await press(section, 'save');
    await expect(alert.filter({ hasText: 'invalid_settings' })).toBeVisible();
    const { version } = await done(admin, 'GET', FILTER);
    const wrong = await send(admin, 'PUT', FILTER, { version, body: { ...FILTER_DEFAULTS, enabled: true } });
    expect([wrong.status, codeOf(wrong)]).toEqual([400, 'invalid_settings']);
    const reason = String(wrong.body.error.details.reason);
    expect(reason).toMatch(/embedding/);
    await lacking('D58', /invalid_settings/, () => expect(alert.first()).toContainText(reason, { timeout: 3_000 }));
    await refused(admin, 'PUT', FILTER, 400, 'invalid_settings', { version, body: { ...FILTER_DEFAULTS, similarity_threshold: 2 } });
  });

  await putFilter(admin, { ...FILTER_DEFAULTS, embedding_model_group: 'near-first', top_k: 7 });
  await filterField(section, 'embedding_model_group').fill('near-first');
  await filterField(section, 'top_k').fill('3');
  await unchanged('mcp_settings', {}, async () => {
    const answered = page.waitForResponse((reply) => reply.request().method() === 'PUT');
    await press(section, 'save');
    expect((await answered).status()).toBe(412);
    await expect(alert.filter({ hasText: text('shell.conflict') })).toBeVisible();
  });
  await section.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(filterField(section, 'top_k')).toHaveValue('7');
  await putFilter(admin, FILTER_DEFAULTS);
});

proves(NEAREST, 'only_who_runs_the_platform_changes_it', async (page) => {
  const who = people();
  const { version } = await done(await sessionOf(who.admin), 'GET', FILTER);
  const write = { ...(typeof version === 'number' ? { version } : {}), body: { ...FILTER_DEFAULTS, top_k: 9 } };
  await unchanged('mcp_settings', {}, async () => {
    for (const other of [who.platform_viewer, who.org_admin, who.team_admin, who.member]) {
      await refused(await sessionOf(other), 'PUT', FILTER, 403, 'forbidden', write);
    }
    const reply = await fetch(`${who.base_url}${FILTER}`, {
      method: 'PUT',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(write.body),
    });
    expect(reply.status).toBe(401);
  });
  await signIn(page, who.platform_viewer);
  const section = await openFresh(page, 'mcp-servers', 'semantic_filter_and_tool_search_settings');
  await expect(filterField(section, 'enabled')).toBeDisabled();
  await expect(section.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
  await become(page, who.org_admin);
  await page.goto(consoleUrl('/mcp-servers'));
  const names = directoryOf(page);
  await expect(names.getByRole('link', { name: text('pages.mcp-servers.server_crud_import_discover_openapi'), exact: true })).toBeVisible();
  for (const fn of ['semantic_filter_and_tool_search_settings', 'make_public']) {
    await expect(names.getByRole('link', { name: text(`pages.mcp-servers.${fn}`), exact: true })).toHaveCount(0);
  }
});

const ASK = 'mcp-servers/tool_test_list_call';
const TEST_TOOLS = `${SERVERS}:test-list-tools`;

/** The names and the words of the tools the table in `place` shows. */
async function toolsShown(place: Locator): Promise<Record<string, string>> {
  const cells = await tableFigures(place.getByRole('table'), ['Name']);
  return Object.fromEntries(cells.filter(({ column }) => column === 'Description').map(({ row: at, value }) => [at[0] ?? '', value]));
}

/** The same of a reply that is shown as it came. */
async function toolsTold(place: Locator): Promise<Record<string, string>> {
  const { Tools: told = '[]' } = await termsIn(place);
  return Object.fromEntries((JSON.parse(told) as { name: string; description: string }[]).map(({ name, description }) => [name, description]));
}

proves(ASK, 'the_page_shows_the_tools_a_server_announces', async (page) => {
  const admin = await sessionOf(people().admin);
  const upstream = await toolServer();
  const server = await makeServer(admin, 'ask_answers', upstream.url);
  const key = await toolKey('ask-key');
  const announced = { echo: 'fake echo', whoami: 'fake whoami' };
  await signIn(page, people().admin);
  const section = await openFresh(page, 'mcp-servers', 'tool_test_list_call');
  await unchanged('mcp_servers', { id: uuid(server) }, async () => {
    const read = blockOf(section, 'mcp-servers/{server_id}/tools');
    await choose(read, text('fields.server_id'), server);
    await expect.poll(() => toolsShown(read)).toEqual(announced);
    const form = formOf(section, 'test_list_tools');
    await fieldOf(form, 'server_id').fill(server);
    await press(form, 'test_list_tools');
    const asked = blockOf(section, 'test_list_tools.mcp-servers/test-list-tools');
    await expect.poll(() => toolsTold(asked)).toEqual(announced);
    for (const reply of [
      await done(admin, 'GET', `${SERVERS}/${server}/tools`),
      await done(admin, 'POST', TEST_TOOLS, { body: { server_id: server } }),
    ]) {
      expect(reply.ok).toBe(true);
      const said = reply.tools.map((tool: Row) => [tool['name'], tool['description'], tool['input_schema']]).sort();
      expect(said).toEqual(Object.entries(announced).map(([name, words]) => [name, words, { type: 'object' }]));
    }
  });
  await offers(key.secret, 'ask_answers', Object.keys(announced));
  await done(admin, 'DELETE', `${SERVERS}/${server}`);
});

proves(ASK, 'a_server_that_cannot_be_asked_says_of_what_kind_it_is_and_no_more', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const secret = `upstream-${randomUUID()}`;
  const failing = await standIn({ status: 500, text: secret });
  const [lost, broken] = [
    await makeServer(admin, 'ask_lost', 'http://127.0.0.1:1/mcp', { visibility: 'granted' }),
    await makeServer(admin, 'ask_broken', `${failing.url}/mcp`, { visibility: 'granted' }),
  ];
  const spec = await makeSpec(admin, 'ask_spec', 'list_pets');
  const { id: documented } = await done(admin, 'POST', SERVERS, { body: openapiBody('ask_documented', spec) });
  const theirs = await makeServer(admin, 'ask_theirs', 'https://tools.invalid/mcp', { owner_org: who.other_org.org_id });

  await signIn(page, who.admin);
  const section = await openFresh(page, 'mcp-servers', 'tool_test_list_call');
  const read = blockOf(section, 'mcp-servers/{server_id}/tools');
  for (const server of [lost, broken]) {
    const reply = await done(admin, 'GET', `${SERVERS}/${server}/tools`);
    expect(reply.ok).toBe(false);
    expect(reply.error_class).toMatch(/^[a-z_]+$/);
    expect(JSON.stringify(reply)).not.toContain(secret);
    await choose(read, text('fields.server_id'), server);
    await expect.poll(async () => (await termsIn(read))['Error class']).toBe(reply.error_class);
    await expect(read.getByText(secret)).toHaveCount(0);
  }
  await refused(admin, 'GET', `${SERVERS}/${documented}/tools`, 422, 'not_testable');
  await refused(admin, 'POST', TEST_TOOLS, 422, 'not_testable', { body: { server_id: documented } });
  const orgAdmin = await sessionOf(who.org_admin);
  await refused(orgAdmin, 'GET', `${SERVERS}/${theirs}/tools`, 404, 'not_found');
  await refused(await sessionOf(who.member), 'GET', `${SERVERS}/${lost}/tools`, 404, 'not_found');
  await refused(await sessionOf(who.member), 'POST', TEST_TOOLS, 404, 'not_found', { body: { server_id: lost } });
  await refused(await sessionOf(who.platform_viewer), 'POST', TEST_TOOLS, 403, 'forbidden', { body: { server_id: lost } });

  // Who only reads is shown a table that is always refused.
  await become(page, who.platform_viewer);
  const viewed = await openFresh(page, 'mcp-servers', 'tool_test_list_call');
  await expect(formOf(viewed, 'test_list_tools')).toHaveCount(0);
  const answered = page.waitForResponse((reply) => reply.url().endsWith(`${SERVERS}/${lost}/tools`));
  await choose(viewed, text('fields.server_id'), lost);
  expect((await answered).status()).toBe(403);
  await expect(viewed.getByRole('alert').first()).toBeVisible();
  await lacking('D75', /Received: +[1-9]/, () =>
    expect(viewed.getByRole('alert').filter({ hasText: text('shell.refused') })).toHaveCount(0, { timeout: 3_000 }),
  );
  for (const id of [lost, broken, documented, theirs]) await done(admin, 'DELETE', `${SERVERS}/${id}`);
  await refused(admin, 'POST', TEST_TOOLS, 404, 'not_found', { body: { server_id: lost } });
});

const EGRESS = 'mcp-servers/gateway_egress_ip';
const ADDRESSES = '/admin/v1/system/egress-ips';

proves(EGRESS, 'every_address_of_the_gateway_is_shown_to_who_connects_servers', async (page) => {
  const who = people();
  const { items } = (await done(await sessionOf(who.admin), 'GET', ADDRESSES)) as { items: string[] };
  // `system.egress_ips` of the configuration of this batch.
  expect(items.length).toBeGreaterThan(0);
  for (const reader of [who.platform_viewer, who.org_admin]) {
    expect((await done(await sessionOf(reader), 'GET', ADDRESSES)).items).toEqual(items);
  }
  for (const other of [who.member, who.team_admin]) await refused(await sessionOf(other), 'GET', ADDRESSES, 403, 'forbidden');

  await signIn(page, who.admin);
  const section = await openFresh(page, 'mcp-servers', 'gateway_egress_ip');
  await expect(section).toBeVisible();
  await lacking('D46', /element\(s\) not found/, async () => {
    for (const address of items) await expect(section.getByText(address, { exact: true })).toBeVisible({ timeout: 3_000 });
  });
  // What cannot be read is said to have failed, not to be empty.
  await page.route(`**${ADDRESSES}`, (route) => route.fulfill({ status: 503, json: { error: { code: 'unavailable', message: 'try again' } } }));
  const failed = await openFresh(page, 'mcp-servers', 'gateway_egress_ip');
  await expect(failed.getByRole('alert').filter({ hasText: 'unavailable' })).toBeVisible();
  await expect(failed.getByText(text('table.empty'), { exact: true })).toHaveCount(0);
});

const PUBLISH = 'mcp-servers/make_public';
const PUBLIC_CATALOG = '/admin/v1/mcp-settings/public-catalog';

async function publicCatalog(admin: APIRequestContext, enabled: boolean): Promise<void> {
  const { version } = await done(admin, 'GET', PUBLIC_CATALOG);
  await done(admin, 'PUT', PUBLIC_CATALOG, { ...(typeof version === 'number' ? { version } : {}), body: { enabled } });
}

/** What anybody is told at `path`. */
async function anybody(path: string): Promise<{ status: number; said: string }> {
  const reply = await fetch(`${people().base_url}${path}`);
  return { status: reply.status, said: await reply.text() };
}

proves(PUBLISH, 'a_published_server_is_in_the_public_lists_until_it_is_taken_back', async (page) => {
  const admin = await sessionOf(people().admin);
  const upstream = await toolServer();
  const id = await makeServer(admin, 'pub_shown', upstream.url);
  const silent = await makeServer(admin, 'pub_silent', upstream.url);
  // The switch of the configuration of this batch, `mcp.public_registry.enabled`, needs this one beside it.
  await publicCatalog(admin, false);
  await settled();
  for (const path of ['/registry.json', '/public/mcp_hub']) await expect.poll(async () => (await anybody(path)).status).toBe(404);
  await publicCatalog(admin, true);
  const lists = async (): Promise<[boolean, boolean]> => {
    const [registry, hub] = [await anybody('/registry.json'), await anybody('/public/mcp_hub')];
    expect([registry.status, hub.status]).toEqual([200, 200]);
    for (const said of [registry.said, hub.said]) {
      expect(said).not.toContain(upstream.url);
      expect(said).not.toContain('pub_silent');
    }
    const { servers } = JSON.parse(registry.said) as { servers: { name: string; remotes: { url: string }[] }[] };
    const entry = servers.find(({ name }) => name === 'gateway/pub_shown');
    if (entry !== undefined) expect(entry.remotes.map(({ url }) => url)).toEqual([`${people().base_url}/pub_shown/mcp`]);
    const { items } = JSON.parse(hub.said) as { items: { name: string; url: string }[] };
    const shown = items.find(({ name }) => name === 'gateway/pub_shown');
    if (shown !== undefined) expect(shown.url).toBe(`${people().base_url}/pub_shown/mcp`);
    return [entry !== undefined, shown !== undefined];
  };
  const are = async (listed: boolean) => {
    await settled();
    await expect.poll(lists).toEqual([listed, listed]);
  };
  await are(false);

  await signIn(page, people().admin);
  const held = await row('mcp_servers', { id: uuid(id) });
  for (const [listed, version] of [
    [true, 2],
    [false, 3],
  ] as const) {
    const form = formOf(await openFresh(page, 'mcp-servers', 'make_public'), 'make_public');
    await form.getByLabel(text('objects.mcp_server'), { exact: true }).fill(id);
    await fieldOf(form, 'public_listing').setChecked(listed);
    const { sent, status, body } = await wrote(page, `${SERVERS}/${id}`, () => press(form, 'make_public'));
    expect([sent, status, body]).toMatchObject([{ public_listing: listed }, 200, { public_listing: listed, version }]);
    const after = await row('mcp_servers', { id: uuid(id) });
    expect(after['version']).toBe(version);
    expect(lasting(after)).toEqual({ ...lasting(held), public_listing: listed });
    await are(listed);
  }
  for (const one of [id, silent]) await done(admin, 'DELETE', `${SERVERS}/${one}`);
});

proves(PUBLISH, 'only_the_platform_publishes_only_its_own_and_only_what_it_read', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const [own, theirs] = [
    await makeServer(admin, 'pub_guarded', 'http://127.0.0.1:1/mcp', { visibility: 'granted' }),
    await makeServer(admin, 'pub_theirs', 'https://tools.invalid/mcp', { owner_org: who.org_admin.org_id }),
  ];
  await signIn(page, who.admin);
  const body = { public_listing: true };
  await unchanged('mcp_servers', {}, async () => {
    for (const [other, id, status, code] of [
      [who.platform_viewer, own, 403, 'forbidden'],
      [who.platform_viewer, theirs, 403, 'forbidden'],
      [who.org_admin, theirs, 403, 'forbidden'],
      [who.org_admin, own, 404, 'not_found'],
      [who.org_admin, NO_SUCH, 404, 'not_found'],
      [who.member, own, 404, 'not_found'],
      [who.member, theirs, 404, 'not_found'],
      [who.member, NO_SUCH, 404, 'not_found'],
    ] as const) {
      await refused(await sessionOf(other), 'PATCH', `${SERVERS}/${id}`, status, code, { version: 1, body });
    }
    await refused(admin, 'PATCH', `${SERVERS}/${theirs}`, 403, 'forbidden', { version: 1, body });
    await refused(admin, 'PATCH', `${SERVERS}/${own}`, 409, 'version_conflict', { version: 9, body });
    expect(await statusOf(admin, 'PATCH', `${SERVERS}/${own}`, { body })).toBe(428);
    const form = formOf(await openFresh(page, 'mcp-servers', 'make_public'), 'make_public');
    await form.getByLabel(text('objects.mcp_server'), { exact: true }).fill(theirs);
    await fieldOf(form, 'public_listing').check();
    await press(form, 'make_public');
    await expect(form.getByRole('alert').filter({ hasText: text('shell.refused') })).toBeVisible();
  });
  for (const id of [own, theirs]) await done(admin, 'DELETE', `${SERVERS}/${id}`);
});

const STORES = '/admin/v1/vector-stores';
const DATA_STORES = '/v1/vector_stores';
const REMOVE = 'vector-stores/register_create_edit_delete';
const storesOf = (page: Page): Promise<Locator> => openFresh(page, 'vector-stores', 'register_create_edit_delete');

/** The id the database has inside for a store or a file of one. */
const inner = async (id: string): Promise<string> => String((await row('managed_resources', { id }))['internal_id']);

const storeMade = (id: string, name: string): Answer => ({
  json: {
    id,
    object: 'vector_store',
    created_at: 1,
    name,
    status: 'completed',
    usage_bytes: 0,
    file_counts: { in_progress: 0, completed: 0, failed: 0, cancelled: 0, total: 0 },
  },
});
const storeRemoved = (id: string): Answer => ({ json: { id, object: 'vector_store.deleted', deleted: true } });

/** What a provider answers to the upload of file `id` and to its being put in store `store`. */
const fileAdded = (id: string, store: string): Answer[] => [
  { json: { id, object: 'file', bytes: 12, created_at: 1, filename: 'notes.txt', purpose: 'assistants', status: 'processed' } },
  { json: { id, object: 'vector_store.file', created_at: 1, vector_store_id: store, status: 'completed', usage_bytes: 12, last_error: null } },
];
const fileRemoved = (id: string): Answer => ({ json: { id, object: 'vector_store.file.deleted', deleted: true } });

/** What a provider finds: files with their scores, and the passages. */
const found = (...hits: [file: string, name: string, score: number, passage: string][]): Answer => ({
  json: {
    object: 'vector_store.search_results.page',
    search_query: ['anything'],
    data: hits.map(([file_id, filename, score, passage]) => ({ file_id, filename, score, attributes: {}, content: [{ type: 'text', text: passage }] })),
    has_more: false,
    next_page: null,
  },
});

const SEARCH_PRICE = 0.01;

/** A model `name` that stores are kept at and that a search of them has a price for. */
async function storeModel(admin: APIRequestContext, name: string): Promise<Model> {
  const model = await makeModel(admin, name, await standIn(), { upstream_model: name });
  await done(admin, 'POST', '/admin/v1/price-overrides', {
    body: { key: `openai/${name}`, price: { input_cost_per_token: 0, output_cost_per_token: 0, input_cost_per_query: SEARCH_PRICE } },
  });
  await settled();
  return model;
}

const freePrice = (admin: APIRequestContext, model: Model): Promise<unknown> =>
  done(admin, 'DELETE', `/admin/v1/price-overrides/${encodeURIComponent(`openai/${model.name}`)}`);

/** A store called `name` that `secret` makes at `model`, where it is `upstream`; the id the gateway gives it. */
async function makeStore(secret: string, model: Model, name: string, upstream: string): Promise<string> {
  await model.provider.answers(storeMade(upstream, name));
  let reply: Reply | undefined;
  await expect.poll(async () => (reply = await call(secret, DATA_STORES, { name }, { 'x-litellm-model': model.name })).status).toBe(200);
  const id: unknown = reply?.body.id;
  expect(id).toMatch(/^vs-lgw_[0-9A-Z]{26}$/);
  return String(id);
}

const searchStore = (secret: string, id: string, more: Row = {}): Promise<Reply> =>
  call(secret, `${DATA_STORES}/${id}/search`, { query: 'what is written down?', ...more });

const notes = (words: string): Row => ({ filename: 'notes.txt', content: Buffer.from(words).toString('base64'), content_type: 'text/plain' });

/** Has `secret`, whose store `id` is, put what `words` says in it as a file; the id the gateway gives it. */
async function ingest(secret: string, id: string, words: string): Promise<string> {
  const { status, body } = await call(secret, '/v1/rag/ingest', { ingest_options: { vector_store: { vector_store_id: id } }, file: notes(words) });
  expect(status, JSON.stringify(body)).toBe(200);
  expect(body).toMatchObject({ status: 'completed', vector_store_id: id });
  return body.file_id;
}

const filesIn = (store: string): Promise<Row[]> => rows('managed_resources', { kind: 'vector_store_file', parent_id: store });

proves(REMOVE, 'a_deleted_store_is_gone_for_its_keys_and_its_files_with_it', async (page) => {
  const admin = await sessionOf(people().admin);
  const { team_id, org_id, user_id } = people().org_admin;
  const model = await storeModel(admin, 'store-removed');
  const key = await makeKey(await sessionOf(people().org_admin), 'store-removed');
  const gone = await makeStore(key.secret, model, 'store_gone', 'vs_gone');
  const kept = await makeStore(key.secret, model, 'store_kept', 'vs_kept');
  await model.provider.answers(...fileAdded('file-gone', 'vs_gone'));
  await ingest(key.secret, gone, 'a word');
  await model.provider.answers(found(['file-gone', 'notes.txt', 0.9, 'a word']));
  expect((await searchStore(key.secret, gone)).status).toBe(200);
  const held = await row('managed_resources', { id: gone });
  expect(held).toMatchObject({
    kind: 'vector_store',
    state: 'active',
    team_id: uuid(team_id),
    owner_user_id: uuid(user_id),
    owner_service_account_id: null,
    placement: [uuid(model.group)],
    deleted_at: null,
  });

  await signIn(page, people().admin);
  const section = await storesOf(page);
  const read = await done(admin, 'GET', `${STORES}/${gone}`);
  expect(read).toMatchObject({ id: gone, name: 'store_gone', state: 'active', team_id, org_id, owner_user_id: user_id, bytes: held['bytes'], expires_at: null });
  expect(Date.parse(read.created_at)).toBe(Date.parse(String(held['created_at'])));
  expect(await saysOf(section, gone)).toMatchObject({ Name: 'store_gone', State: 'Active' });
  await expect((await openRow(section, gone)).getByText(gone).first()).toBeVisible();

  const list = await storesOf(page);
  const stale = await rowAction(await storesOf(await page.context().newPage()), 'delete', gone);
  await unchanged('managed_resources', { id: kept }, async () => {
    await model.provider.answers(fileRemoved('file-gone'), storeRemoved('vs_gone'));
    await act(list, 'delete', gone);
    await expect.poll(async () => (await row('managed_resources', { id: gone }))['state']).toBe('deleted');
  });
  expect((await row('managed_resources', { id: gone }))['deleted_at']).not.toBeNull();
  expect((await filesIn(gone)).map(({ state }) => state)).toEqual(['deleted']);
  expect((await model.provider.asked()).slice(-2).map(({ method }) => method)).toEqual(['DELETE', 'DELETE']);
  await expect.poll(() => idsIn(list)).not.toContain(gone);
  expect((await everyItem(admin, STORES)).map(({ id }) => id)).not.toContain(gone);
  const asked = (await model.provider.asked()).length;
  expect((await searchStore(key.secret, gone)).status).toBe(404);
  expect((await model.provider.asked()).length).toBe(asked);
  expect((await call(key.secret, DATA_STORES)).body.data.map(({ id }: { id: string }) => id)).toEqual(expect.arrayContaining([kept]));
  await model.provider.answers(found());
  expect((await searchStore(key.secret, kept)).status).toBe(200);
  const noted = await rows('audit_log', { action: 'vector_store.deleted', target_id: gone });
  expect(noted.map((one) => one['org_id'])).toEqual([uuid(org_id)]);

  // What is gone already cannot be deleted again, and the page that still shows it says so.
  await refused(admin, 'DELETE', `${STORES}/${gone}`, 403, 'forbidden');
  await refused(admin, 'GET', `${STORES}/${gone}`, 404, 'not_found');
  await stale.click();
  await confirm(stale.page());
  await expect(stale.page().getByRole('alert').filter({ hasText: text('shell.refused') })).toBeVisible();
  await freePrice(admin, model);
});

proves(REMOVE, 'stores_are_seen_and_deleted_only_by_those_over_them', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const model = await storeModel(admin, 'store-owned');
  await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: who.other_org.org_id, model_group_id: model.group } });
  const [orgAdmin, dual] = [await sessionOf(who.org_admin), await sessionOf(who.dual)];
  const [own, second, theirs] = [
    await makeKey(orgAdmin, 'store-first-team', { team_id: who.team_admin.team_id }),
    await makeKey(orgAdmin, 'store-second-team', { team_id: who.second_team }),
    await makeKey(dual, 'store-other-org', { team_id: who.other_org.team_id }),
  ];
  const [first, beside, other] = [
    await makeStore(own.secret, model, 'store_first', 'vs_first'),
    await makeStore(second.secret, model, 'store_beside', 'vs_beside'),
    await makeStore(theirs.secret, model, 'store_other', 'vs_other'),
  ];
  const stores = async () => (await rows('managed_resources', { kind: 'vector_store' })).filter(({ state }) => state !== 'deleted');
  const inOrg = new Set((await rows('teams', { org_id: theOrg() })).map(({ id }) => id));
  const sees: [Parameters<typeof sessionOf>[0], (store: Row) => boolean][] = [
    [who.admin, () => true],
    [who.platform_viewer, () => true],
    [who.org_admin, ({ team_id }) => inOrg.has(team_id)],
    [who.team_admin, ({ team_id }) => team_id === uuid(who.team_admin.team_id)],
  ];
  for (const [reader, fits] of sees) {
    const ids = (await everyItem(await sessionOf(reader), STORES)).map(({ id }) => id as string).sort();
    expect(ids, reader.email).toEqual((await stores()).filter(fits).map(({ id }) => String(id)).sort());
  }
  await signIn(page, who.admin);
  const section = await storesOf(page);
  const shown = await everyRow(section, STORES, () => storesOf(page));
  expect([...shown].sort()).toEqual((await stores()).map(({ id }) => String(id)).sort());

  const [viewer, member, teamAdmin] = [await sessionOf(who.platform_viewer), await sessionOf(who.member), await sessionOf(who.team_admin)];
  await unchanged('managed_resources', {}, async () => {
    for (const [context, id] of [
      [viewer, first],
      [member, first],
      [orgAdmin, other],
      [teamAdmin, beside],
      [teamAdmin, other],
    ] as const) {
      await refused(context, 'DELETE', `${STORES}/${id}`, 403, 'forbidden');
    }
    for (const [context, id] of [
      [orgAdmin, other],
      [teamAdmin, beside],
    ] as const) {
      await refused(context, 'GET', `${STORES}/${id}`, 404, 'not_found');
    }
    await refused(admin, 'GET', `${STORES}?limit=0`, 400, 'invalid_request');
  });

  await become(page, who.platform_viewer);
  const viewed = await storesOf(page);
  await turnToRow(viewed, first);
  await expect(viewed.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
  // A section of forms is not offered to who may send none of them.
  for (const fn of ['rag_ingest', 'retrieval_test']) {
    await expect(directoryOf(page).getByRole('link', { name: text(`pages.vector-stores.${fn}`), exact: true }), fn).toHaveCount(0);
  }
  await become(page, who.member);
  await page.goto(consoleUrl('/vector-stores'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();

  // The administrator of a team deletes what is of the team.
  await become(page, who.team_admin);
  await model.provider.answers(storeRemoved('vs_first'));
  await act(await storesOf(page), 'delete', first);
  await expect.poll(async () => (await row('managed_resources', { id: first }))['state']).toBe('deleted');
  expect((await stores()).map(({ id }) => id)).toEqual(expect.arrayContaining([beside, other]));
  await freePrice(admin, model);
});

const INGEST = 'vector-stores/rag_ingest';
const SEARCH = 'vector-stores/retrieval_test';

/** `action` sends `form` with the store `id` that was chosen: the gateway is asked, whatever it answers. */
async function sendsTheStore(form: Locator, action: string, id: string): Promise<void> {
  const sent: string[] = [];
  form.page().on('request', (request) => {
    if (request.method() === 'POST') sent.push(new URL(request.url()).pathname);
  });
  await press(form, action);
  await expect(form.getByRole('alert').or(form.page().locator('dl')).first()).toBeVisible();
  await lacking('D190', /\+ +"Vector store is not valid\. Choose one from the list, or paste a whole ID\."/, () =>
    expect(form.getByRole('alert')).toHaveText([], { timeout: 3_000 }),
  );
  await lacking('D190', /\+ Array \[\]/, () => expect.poll(() => sent, { timeout: 3_000 }).toEqual([`${STORES}/${id}/${action}`]));
}

proves(INGEST, 'a_document_is_found_from_when_it_is_added_until_it_is_deleted', async (page) => {
  const admin = await sessionOf(people().admin);
  const model = await storeModel(admin, 'store-filled');
  const key = await makeKey(await sessionOf(people().org_admin), 'store-filled');
  const id = await makeStore(key.secret, model, 'store_filled', 'vs_filled');
  const word = `word-${randomUUID()}`;
  const hits = async (...answers: Answer[]): Promise<string[]> => {
    await model.provider.answers(...answers);
    const reply = await searchStore(key.secret, id, { query: word });
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    return reply.body.data.map(({ file_id }: { file_id: string }) => file_id);
  };
  expect(await hits(found())).toEqual([]);

  await signIn(page, people().admin);
  const form = formOf(await openFresh(page, 'vector-stores', 'rag_ingest'), 'ingest');
  await form.getByLabel(text('objects.vector_store'), { exact: true }).fill(id);
  await fieldOf(form, 'file').fill(JSON.stringify(notes(word)));
  await sendsTheStore(form, 'ingest', id);

  // What the form would send is refused, and nothing is stored.
  const before = (await model.provider.asked()).length;
  await model.provider.answers(...fileAdded('file-filled', 'vs_filled'));
  const { status, body: said } = await send(admin, 'POST', `${STORES}/${id}/ingest`, { body: { file: notes(word) } });
  await lacking('D191', /\+ +"managed resources need a key with an owner"/, async () => expect([status, said?.error?.message]).toEqual([200, undefined]));
  const noted = await rows('audit_log', { action: 'vector_store.ingested', target_id: id });
  await lacking('D191', /Received length: +0/, async () => expect(noted).toHaveLength(1));
  expect(await filesIn(id)).toEqual([]);
  expect((await model.provider.asked()).length).toBe(before);

  const file = await ingest(key.secret, id, word);
  const [uploaded, attached, ...more] = (await model.provider.asked()).slice(before);
  expect(more).toEqual([]);
  expect([uploaded?.path, attached?.path]).toEqual(['/v1/files', '/v1/vector_stores/vs_filled/files']);
  expect(uploaded?.text).toContain(word);
  expect(attached?.json).toMatchObject({ file_id: 'file-filled' });
  const [kept, ...others] = await filesIn(id);
  expect(others).toEqual([]);
  expect(kept).toMatchObject({ state: 'active', parent_id: id, team_id: uuid(people().org_admin.team_id), owner_user_id: uuid(people().org_admin.user_id) });
  expect(await hits(found(['file-filled', 'notes.txt', 0.9, word]))).toEqual([file]);
  await model.provider.answers(fileRemoved('file-filled'));
  const removed = await fetch(`${people().base_url}${DATA_STORES}/${id}/files/${file}`, {
    method: 'DELETE',
    headers: { authorization: `Bearer ${key.secret}` },
  });
  expect(removed.status).toBe(200);
  expect(await hits(found())).toEqual([]);
  expect((await filesIn(id)).map(({ state }) => state)).not.toContain('active');
  await freePrice(admin, model);
});

proves(INGEST, 'a_document_without_one_source_or_from_who_may_not_is_not_added', async () => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const model = await storeModel(admin, 'store-guarded');
  const key = await makeKey(await sessionOf(who.org_admin), 'store-guarded');
  const id = await makeStore(key.secret, model, 'store_guarded', 'vs_guarded');
  const path = `${STORES}/${id}/ingest`;
  const file = notes('a word');
  const asked = (await model.provider.asked()).length;
  const inside = await standIn({ text: 'inside', content_type: 'text/plain' });
  await unchanged('managed_resources', {}, async () => {
    for (const body of [{}, { file, file_id: 'file-1', file_url: 'https://documents.invalid/a.txt' }, { file, file_id: 'file-1' }]) {
      // By its code alone this is no other refusal than the one of every document (D191).
      const { status, body: said } = await send(admin, 'POST', path, { body });
      expect([status, said.error.code]).toEqual([400, 'invalid_request']);
      expect(said.error.message).toMatch(/exactly one of .+ `file_url` and `file_id`/);
    }
    const fetched = await send(admin, 'POST', path, { body: { file_url: `${inside.url}/a.txt` } });
    expect(fetched.status).toBe(400);
    expect(fetched.body.error.message).toContain('may not be fetched');
    for (const other of [who.platform_viewer, who.member]) {
      await refused(await sessionOf(other), 'POST', path, 403, 'forbidden', { body: { file } });
    }
    await refused(admin, 'POST', `${STORES}/vs-lgw_${'0'.repeat(26)}/ingest`, 403, 'forbidden', { body: { file } });
  });
  expect(await inside.asked()).toEqual([]);
  expect((await model.provider.asked()).length).toBe(asked);
  await freePrice(admin, model);
});

proves(SEARCH, 'a_search_finds_what_a_key_finds_and_is_paid_for_by_the_owner', async (page) => {
  const admin = await sessionOf(people().admin);
  const { org_id, team_id, user_id } = people().org_admin;
  const model = await storeModel(admin, 'store-asked');
  const key = await makeKey(await sessionOf(people().org_admin), 'store-asked');
  const id = await makeStore(key.secret, model, 'store_asked', 'vs_asked');
  await model.provider.answers(...fileAdded('file-near', 'vs_asked'), ...fileAdded('file-far', 'vs_asked'));
  const [near, far] = [await ingest(key.secret, id, 'near'), await ingest(key.secret, id, 'far')];
  const passage = `passage-${randomUUID()}`;
  const both = found(['file-near', 'near.txt', 0.9, passage], ['file-far', 'far.txt', 0.4, passage]);
  const resource_id = await inner(id);
  const paid = async () => (await rows('spend_events', { resource_id })).filter((one) => one['resource_kind'] === 'vector_store');
  expect(await paid()).toEqual([]);

  await signIn(page, people().admin);
  const form = formOf(await openFresh(page, 'vector-stores', 'retrieval_test'), 'search');
  await form.getByLabel(text('objects.vector_store'), { exact: true }).fill(id);
  let sent = 0;
  page.on('request', (request) => (sent += request.url().endsWith('/search') ? 1 : 0));
  await press(form, 'search');
  await expect(fieldOf(form, 'query')).toBeFocused();
  expect(sent).toBe(0);
  await fieldOf(form, 'query').fill('what is near?');
  await fieldOf(form, 'max_num_results').fill('2');
  await sendsTheStore(form, 'search', id);

  await unchanged('managed_resources', {}, async () => {
    await model.provider.answers(both);
    const searched = await done(admin, 'POST', `${STORES}/${id}/search`, { body: { query: 'what is near?', max_num_results: 2 } });
    expect(searched).toEqual({
      has_more: false,
      hits: [
        { file_id: near, filename: 'near.txt', score: expect.closeTo(0.9, 5) },
        { file_id: far, filename: 'far.txt', score: expect.closeTo(0.4, 5) },
      ],
    });
    expect((await model.provider.asked()).at(-1)?.json).toMatchObject({ query: 'what is near?', max_num_results: 2 });
    await expect.poll(async () => (await paid()).length).toBe(1);
    const [event] = await paid();
    expect(event).toMatchObject({ org_id: uuid(org_id), team_id: uuid(team_id), user_id: uuid(user_id), status: 'settled', price_missing: false });
    expect(Number(event?.['cost'])).toBeCloseTo(SEARCH_PRICE, 10);

    const { body } = await searchStore(key.secret, id, { query: 'what is near?', max_num_results: 2 });
    expect(body.data.map((one: Row) => [one['file_id'], one['filename'], one['score']])).toEqual(
      searched.hits.map((one: Row) => [one['file_id'], one['filename'], one['score']]),
    );
  });
  const noted = await rows('audit_log', { action: 'vector_store.searched', target_id: id });
  expect(noted).toHaveLength(1);
  expect(JSON.stringify(noted)).not.toContain('what is near?');
  await freePrice(admin, model);
});

proves(SEARCH, 'who_may_not_search_or_asks_nothing_is_refused_and_pays_nothing', async () => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const model = await storeModel(admin, 'store-closed');
  const key = await makeKey(await sessionOf(who.org_admin), 'store-closed');
  const id = await makeStore(key.secret, model, 'store_closed', 'vs_closed');
  const asked = (await model.provider.asked()).length;
  const path = `${STORES}/${id}/search`;
  for (const other of [who.platform_viewer, who.member]) {
    await refused(await sessionOf(other), 'POST', path, 403, 'forbidden', { body: { query: 'anything' } });
  }
  await refused(admin, 'POST', path, 400, 'invalid_request', { body: { max_num_results: 2 } });
  await refused(admin, 'POST', `${STORES}/vs-lgw_${'0'.repeat(26)}/search`, 403, 'forbidden', { body: { query: 'anything' } });
  expect((await model.provider.asked()).length).toBe(asked);
  expect(await rows('spend_events', { resource_id: await inner(id) })).toEqual([]);
  await freePrice(admin, model);
});

const NAMED = 'vector-stores/credentials_selector';
const CREDENTIALS = '/admin/v1/credentials';

proves(NAMED, 'the_credentials_are_listed_and_never_what_is_in_them', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const value = randomUUID();
  const { id } = await done(admin, 'POST', CREDENTIALS, {
    body: { owner_org_id: who.org_admin.org_id, name: 'store-credential', kind: 'api_key', allowed_provider: 'openai', payload: { api_key: value } },
  });
  const all = (await rows('credentials')).filter((one) => one['owner_user_id'] === null);
  const sees: [Parameters<typeof sessionOf>[0], (one: Row) => boolean][] = [
    [who.admin, () => true],
    [who.platform_viewer, () => true],
    [who.org_admin, (one) => one['owner_org'] === theOrg()],
    [who.team_admin, () => false],
  ];
  for (const [reader, fits] of sees) {
    const items = await everyItem(await sessionOf(reader), CREDENTIALS);
    expect(items.map((one) => one.id).sort(), reader.email).toEqual(idsOf(all.filter(fits)));
    expect(JSON.stringify(items)).not.toContain(value);
  }
  await refused(admin, 'GET', `${CREDENTIALS}/${'0'.repeat(26)}`, 404, 'not_found');

  await signIn(page, who.admin);
  const open = () => openFresh(page, 'vector-stores', 'credentials_selector');
  const section = await open();
  expect((await everyRow(section, CREDENTIALS, open)).sort()).toEqual(idsOf(all));
  const again = await open();
  const held = await row('credentials', { id: uuid(id) });
  const owner = await row('organizations', { id: uuid(who.org_admin.org_id) });
  expect(await saysOf(again, id)).toMatchObject({
    Name: String(held['name']),
    Kind: text('options.kind.api_key'),
    [text('fields.owner_org')]: expect.stringContaining(String(owner['name'])),
    'Allowed provider': String(held['allowed_provider']),
  });
  const panel = await openRow(again, id);
  await expect(panel.getByText('store-credential').first()).toBeVisible();
  expect(await page.content()).not.toContain(value);

  await become(page, who.team_admin);
  await expect((await open()).getByText(text('table.empty'), { exact: true })).toBeVisible();
});

const FINDERS = '/admin/v1/search-tools';
const FINDER = 'search-tools/crud';
const findersOf = (page: Page): Promise<Locator> => openFresh(page, 'search-tools', 'crud');

/** What a search tool of the platform is made of: a provider with a price, at an address where nobody listens. */
const finderBody = (name: string, credential_id: string | null, more: Row = {}): Row => ({
  name,
  owner_org_id: null,
  provider: 'tavily',
  credential_id,
  params: { api_base: 'https://127.0.0.1:1' },
  ...more,
});

/** A credential of the platform called `name` with `value` in it; its id. */
const makeCredential = async (admin: APIRequestContext, name: string, value: string = randomUUID()): Promise<string> =>
  (await done(admin, 'POST', CREDENTIALS, { body: { owner_org_id: null, name, kind: 'api_key', payload: { api_key: value } } })).id;

const makeFinder = async (admin: APIRequestContext, body: Row): Promise<string> => (await done(admin, 'POST', FINDERS, { body })).id;

/** Sends the document `body` in the form of a new search tool. */
async function sendFinder(section: Locator, body: Row): Promise<Locator> {
  const form = await openCreate(section);
  await fieldOf(form, 'body').fill(JSON.stringify(body));
  await press(form, 'create');
  return form;
}

proves(FINDER, 'a_tool_made_on_the_page_is_there_for_keys_until_it_is_deleted', async (page) => {
  const admin = await sessionOf(people().admin);
  const value = randomUUID();
  const credential = await makeCredential(admin, 'find-credential', value);
  const key = await makeKey(await sessionOf(people().org_admin), 'find-key');
  const search = () => call(key.secret, '/v1/search/find_web', { query: 'a' });
  const listed = async (): Promise<boolean> =>
    (await call(key.secret, '/v1/search/tools')).body.data.some((one: Row) => one['search_tool_name'] === 'find_web');
  expect([(await search()).status, await listed()]).toEqual([404, false]);

  await signIn(page, people().admin);
  await sendFinder(await findersOf(page), finderBody('find_web', credential, { info: { note: 'for the web' } }));
  const held = await written('search_tools', { name: 'find_web' });
  const id = idOf(held);
  expect(held).toMatchObject({
    owner_org: null,
    provider: 'tavily',
    credential_id: uuid(credential),
    params: { api_base: 'https://127.0.0.1:1' },
    info: { note: 'for the web' },
    fallbacks: [],
    version: 1,
    deleted_at: null,
  });
  const read = await done(admin, 'GET', `${FINDERS}/${id}`);
  expect(read).toMatchObject({ id, name: 'find_web', provider: 'tavily', credential_id: credential, params: held['params'], info: held['info'], version: 1 });
  const section = await findersOf(page);
  expect(await saysOf(section, id)).toMatchObject({ Name: 'find_web', Provider: 'tavily' });
  await expect((await openRow(section, id)).getByText('find_web').first()).toBeVisible();
  for (const shown of [await page.content(), JSON.stringify(read)]) expect(shown).not.toContain(value);

  // It is the platform's: a key finds it once it is given to its organization.
  await settled();
  expect([(await search()).status, await listed()]).toEqual([404, false]);
  await done(admin, 'POST', `${FINDERS}/${id}/grants`, { body: { kind: 'org', id: people().org_admin.org_id } });
  await settled();
  await expect.poll(listed).toBe(true);
  // Nobody answers there: the search was sent, and failed at its provider.
  expect((await search()).status).toBe(502);

  await act(await findersOf(page), 'delete', id);
  await expect.poll(async () => (await row('search_tools', { id: held['id'] }))['deleted_at']).not.toBeNull();
  await settled();
  await expect.poll(listed).toBe(false);
  expect((await search()).status).toBe(404);
  await refused(admin, 'GET', `${FINDERS}/${id}`, 404, 'not_found');
  await expect.poll(async () => (await everyItem(admin, FINDERS)).map((one) => one.id)).not.toContain(id);
});

proves(FINDER, 'what_is_no_search_tool_is_refused_and_nothing_is_made', async (page) => {
  const admin = await sessionOf(people().admin);
  const credential = await makeCredential(admin, 'find-refused');
  const taken = await makeFinder(admin, finderBody('find_taken', credential));
  // A tool of the platform takes only a credential of the platform.
  const { id: theirs } = await done(admin, 'POST', CREDENTIALS, {
    body: { owner_org_id: people().other_org.org_id, name: 'find-theirs', kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  await signIn(page, people().admin);
  const cases: [Row, number, string][] = [
    [finderBody('find_refused', credential, { provider: 'nobody' }), 400, 'unknown_provider'],
    [finderBody('find_refused', theirs), 400, 'credential_not_usable'],
    [finderBody('find_refused', '0'.repeat(26)), 404, 'not_found'],
    [finderBody('find_refused', credential, { fallbacks: ['find_refused'] }), 400, 'invalid_fallbacks'],
  ];
  await unchanged('search_tools', {}, async () => {
    for (const [body, status, code] of cases) {
      await refused(admin, 'POST', FINDERS, status, code, { body });
      const form = await sendFinder(await findersOf(page), body);
      await expect(form.getByRole('alert').filter({ hasText: code })).toBeVisible();
    }
    await refused(admin, 'POST', FINDERS, 409, 'duplicate', { body: finderBody('find_taken', credential) });
    await saysWhy(await sendFinder(await findersOf(page), finderBody('find_taken', credential)));
  });
  await done(admin, 'DELETE', `${FINDERS}/${taken}`);
});

proves(FINDER, 'the_tools_are_shown_to_those_they_are_for_and_changed_by_who_may', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const { org_id } = who.org_admin;
  const own = await makeFinder(admin, finderBody('find_own', null, { owner_org_id: org_id, params: {} }));
  const theirs = await makeFinder(admin, finderBody('find_theirs', null, { owner_org_id: who.other_org.org_id, params: {} }));
  const all = (await rows('search_tools')).filter(({ deleted_at }) => deleted_at === null);
  const ids = async (reader: Parameters<typeof sessionOf>[0]) => (await everyItem(await sessionOf(reader), FINDERS)).map((one) => one.id as string).sort();
  for (const reader of [who.admin, who.platform_viewer]) expect(await ids(reader), reader.email).toEqual(idsOf(all));
  const ofOrg = await ids(who.org_admin);
  expect(ofOrg).toContain(own);
  expect(ofOrg).not.toContain(theirs);

  await unchanged('search_tools', {}, async () => {
    for (const [other, status, code] of [
      [who.platform_viewer, 403, 'forbidden'],
      [who.team_admin, 404, 'not_found'],
      [who.member, 404, 'not_found'],
    ] as const) {
      const context = await sessionOf(other);
      await refused(context, 'POST', FINDERS, 403, 'forbidden', { body: finderBody('find_denied', null, { owner_org_id: org_id, params: {} }) });
      await refused(context, 'DELETE', `${FINDERS}/${own}`, status, code);
      await refused(context, 'DELETE', `${FINDERS}/${NO_SUCH}`, 404, 'not_found');
    }
    for (const id of [theirs, NO_SUCH]) await refused(await sessionOf(who.org_admin), 'DELETE', `${FINDERS}/${id}`, 404, 'not_found');
  });

  await signIn(page, who.admin);
  const whole = await everyRow(await findersOf(page), FINDERS, () => findersOf(page));
  expect([...whole].sort()).toEqual(idsOf(all));
  for (const reader of [who.platform_viewer, who.team_admin, who.member]) {
    await become(page, reader);
    const section = await findersOf(page);
    await expect(section.getByRole('table')).toBeVisible();
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
    await expect(section.getByRole('button', { name: new RegExp(`^${text('kit.actions')} `) })).toHaveCount(0);
    if (reader === who.platform_viewer) {
      await turnToRow(section, own);
      continue;
    }
    // Their keys may use it.
    const callable = await everyItem(page.request, `${FINDERS}/callable`);
    expect(callable.map((one) => one.id), reader.email).toContain(own);
    await expect(section.getByText(text('table.empty'), { exact: true })).toBeVisible();
    await lacking('D80', /element\(s\) not found/, () =>
      expect(section.getByRole('button', { name: new RegExp(`^${text('actions.details')} (.* )?${own}$`) })).toBeVisible({ timeout: 3_000 }),
    );
  }
  await become(page, who.billing_admin);
  await page.goto(consoleUrl('/search-tools'));
  await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();

  await become(page, who.org_admin);
  await act(await findersOf(page), 'delete', own);
  await expect.poll(async () => (await row('search_tools', { id: uuid(own) }))['deleted_at']).not.toBeNull();
  await done(admin, 'DELETE', `${FINDERS}/${theirs}`);
});

const PROVIDERS = `${FINDERS}/providers`;

proves('search-tools/providers_list', 'every_provider_the_gateway_serves_is_named', async (page) => {
  const who = people();
  const { items } = (await done(await sessionOf(who.admin), 'GET', PROVIDERS)) as { items: string[] };
  expect(items).toEqual(expect.arrayContaining(['brave', 'tavily']));
  for (const reader of [who.org_admin, who.member]) expect((await done(await sessionOf(reader), 'GET', PROVIDERS)).items).toEqual(items);
  const bare = await send(await sessionOf(who.bare), 'GET', PROVIDERS);
  await lacking('D192', /\+ +200,/, async () => expect([bare.status, codeOf(bare)]).toEqual([403, 'forbidden']));

  await signIn(page, who.admin);
  const open = () => openFresh(page, 'search-tools', 'providers_list');
  const section = await open();
  await expect(section.getByRole('table')).toBeVisible();
  await lacking('D45', /element\(s\) not found/, async () => {
    for (const name of items) await expect(section.getByText(name, { exact: true }).first()).toBeVisible({ timeout: 3_000 });
  });
  // What cannot be read is said to have failed, not to be empty, and is asked for again.
  await page.route(`**${PROVIDERS}`, (route) => route.fulfill({ status: 503, json: { error: { code: 'unavailable', message: 'try again' } } }));
  const failed = await open();
  await expect(failed.getByRole('alert').filter({ hasText: 'unavailable' })).toBeVisible();
  await expect(failed.getByText(text('table.empty'), { exact: true })).toHaveCount(0);
  await page.unroute(`**${PROVIDERS}`);
  await press(failed, 'retry');
  await expect(failed.getByRole('table')).toBeVisible();
  await expect(failed.getByRole('alert')).toHaveCount(0);
});

const CHECK = 'search-tools/connection_test';
const checkOf = (page: Page): Promise<Locator> => openFresh(page, 'search-tools', 'connection_test');
const testPath = (id: string): string => `${FINDERS}/${id}/test-connection`;

/** Has the page test tool `id`, and what it says of it. */
async function tests(page: Page, id: string): Promise<{ section: Locator; status: number }> {
  const section = await checkOf(page);
  const form = formOf(section, 'test');
  await form.getByLabel(text('objects.search_tool'), { exact: true }).fill(id);
  const answered = page.waitForResponse((reply) => reply.url().endsWith(testPath(id)));
  await press(form, 'test');
  return { section, status: (await answered).status() };
}

proves(CHECK, 'the_page_says_whether_a_tool_is_ready_or_what_it_lacks', async (page) => {
  const admin = await sessionOf(people().admin);
  const credential = await makeCredential(admin, 'check-credential');
  // It names a variable that the gateway was not given.
  const unopened = await makeCredential(admin, 'check-unopened', 'secret://env/CONSOLE_CHECK_NOT_SET');
  const checks: [string, Row, Row, Record<string, string>][] = [
    ['check_ready', {}, { ok: true, provider: 'tavily', base_host: '127.0.0.1' }, { Ok: text('kit.yes'), Provider: 'tavily', 'Base host': '127.0.0.1' }],
    ['check_unpriced', { provider: 'brave' }, { ok: false, failed_check: 'price' }, { Ok: text('kit.no'), 'Failed check': 'price' }],
    ['check_unkeyed', { credential_id: unopened }, { ok: false, failed_check: 'credential' }, { Ok: text('kit.no'), 'Failed check': 'credential' }],
  ];
  const made: string[] = [];
  for (const [name, more] of checks) made.push(await makeFinder(admin, finderBody(name, credential, more)));
  await settled();
  await signIn(page, people().admin);
  const spent = (await rows('spend_events', { resource_kind: 'search_tool' })).length;
  await unchanged('search_tools', {}, async () => {
    for (const [n, [name, , answer, shown]] of checks.entries()) {
      const id = made[n] ?? '';
      const answered = page.waitForResponse((reply) => reply.url().endsWith(testPath(id)));
      const { section, status } = await tests(page, id);
      expect(status, name).toBe(200);
      expect(await (await answered).json(), name).toMatchObject(answer);
      await expect(section.locator('dl').first()).toBeVisible();
      expect(await termsIn(section), name).toMatchObject(shown);
    }
  });
  expect((await rows('spend_events', { resource_kind: 'search_tool' })).length).toBe(spent);
  for (const id of made) await done(admin, 'DELETE', `${FINDERS}/${id}`);
});

proves(CHECK, 'a_tool_is_not_tested_at_once_again_nor_when_gone_nor_by_who_may_not', async (page) => {
  const who = people();
  const admin = await sessionOf(who.admin);
  const own = await makeFinder(admin, finderBody('check_own', null, { owner_org_id: who.org_admin.org_id, params: {} }));
  const [often, gone, theirs] = [
    await makeFinder(admin, finderBody('check_often', null)),
    await makeFinder(admin, finderBody('check_gone', null)),
    await makeFinder(admin, finderBody('check_theirs', null, { owner_org_id: who.other_org.org_id, params: {} })),
  ];
  await settled();
  await signIn(page, who.admin);
  // One test every five seconds.
  const section = await checkOf(page);
  const form = formOf(section, 'test');
  await done(admin, 'POST', testPath(often));
  await form.getByLabel(text('objects.search_tool'), { exact: true }).fill(often);
  await press(form, 'test');
  const limited = new RegExp(`^${text('shell.rateLimited').replace(/[.]/g, '\\.').replace('{{seconds}}', '\\d+')}$`);
  await expect(form.getByRole('alert').filter({ hasText: limited })).toBeVisible();

  await done(admin, 'DELETE', `${FINDERS}/${gone}`);
  const after = await tests(page, gone);
  expect(after.status).toBe(404);
  await expect(after.section.getByRole('alert').filter({ hasText: 'not_found' })).toBeVisible();

  for (const [other, id, status, code] of [
    [who.platform_viewer, often, 403, 'forbidden'],
    [who.member, often, 404, 'not_found'],
    [who.team_admin, often, 404, 'not_found'],
    [who.org_admin, theirs, 404, 'not_found'],
    [who.org_admin, NO_SUCH, 404, 'not_found'],
  ] as const) {
    await refused(await sessionOf(other), 'POST', testPath(id), status, code);
  }
  await become(page, who.org_admin);
  expect((await tests(page, own)).status).toBe(200);
  for (const reader of [who.platform_viewer, who.member]) {
    await become(page, reader);
    await findersOf(page);
    // A section of a form is not offered to who may not send it.
    const entry = directoryOf(page).getByRole('link', { name: text('pages.search-tools.connection_test'), exact: true });
    await expect(entry, reader.email).toHaveCount(0);
  }
  for (const id of [own, often, theirs]) await done(admin, 'DELETE', `${FINDERS}/${id}`);
});
