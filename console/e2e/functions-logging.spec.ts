import { randomUUID } from 'node:crypto';

import { expect, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page } from '@playwright/test';

import {
  chat,
  done,
  idsOf,
  lacking,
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
  unchanged,
  uuid,
} from './support/desk';
import type { Asked, FunctionSeed, Mail, Reply, Row, StandIn } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { become, signIn } from './support/login';
import {
  act,
  blockOf,
  directoryOf,
  fieldOf,
  filterBy,
  formOf,
  lineOf,
  openCreate,
  openRow,
  openSection,
  press,
  rowButton,
  saved,
  shutTo,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';
import type { Written } from './support/pages';

const DESTINATIONS = 'logging-and-alerts/callback_instances_crud_and_test';
const EXPORTS = 'logging-and-alerts/finops_exports';
const ROUTES = 'logging-and-alerts/alert_type_routes';
const RULES = 'logging-and-alerts/alert_settings_thresholds_dedup_silence';
const MAILS = 'logging-and-alerts/email_event_settings';
const CHANNELS = 'logging-and-alerts/ms_teams';
const TRIALS = 'logging-and-alerts/service_connectivity_test';

const integrations = '/admin/v1/integrations';
const exports = '/admin/v1/exports';
const routes = '/admin/v1/alert-routes';
const detectors = '/admin/v1/alert-detectors';
const silences = '/admin/v1/alert-silences';
const mailSettings = '/admin/v1/email-event-settings';
const channels = '/admin/v1/alert-channels';

/** The section of `fn`, `<page>/<function>`, on its page as it is read anew. */
async function opened(page: Page, fn: string): Promise<Locator> {
  const [id = '', name = ''] = fn.split('/');
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, name);
}

type Who = 'admin' | 'platform_viewer' | 'billing_admin' | 'org_admin' | 'team_admin' | 'member' | 'viewer';
const credentialsOf = (name: Who): Credentials => (people() satisfies FunctionSeed)[name];

/** Has each of `names` ask beside the page; a failure says whose it is. */
async function each(names: readonly Who[], ask: (as: APIRequestContext, name: Who) => Promise<void>): Promise<void> {
  for (const name of names) await test.step(name, async () => ask(await sessionOf(credentialsOf(name)), name));
}

/** `as` may not read what is at `path`: for them there is nothing. */
const shut = (as: APIRequestContext, method: string, path: string): Promise<void> => refused(as, method, path, 404, 'not_found');

/** What the list in `section` shows of `id` under the head `column`. */
async function cellOf(section: Locator, id: string, column: string): Promise<string | undefined> {
  const cells = await tableFigures(section.getByRole('table'), []);
  return cells.find(({ row: [at], column: head }) => at === id && head === text(`columns.${column}`))?.value;
}

/** Has the form of a new entry in `section` send `body` to `path`. */
async function creates(section: Locator, path: string, body: Row): Promise<Written> {
  const panel = await openCreate(section);
  await fieldOf(panel, 'body').fill(JSON.stringify(body));
  return wrote(section.page(), path, () => press(panel, 'create'));
}

/** The ids of the list at `path`, which has all it holds on one page. */
const listed = async (as: APIRequestContext, path: string): Promise<string[]> =>
  ((await done(as, 'GET', path)).data as { id: string }[]).map(({ id }) => id).sort();

/** A key that the administrator of the organization holds: only who is in a team may hold one of its keys, and
 * the platform administrator is in none. */
const ownKey = (admin: APIRequestContext, name: string, more: Row = {}): Promise<{ id: string; secret: string }> =>
  makeKey(admin, name, { owner: { user_id: people().org_admin.user_id }, ...more });

/** The writes in the audit log that did `action` to `id`. */
const audited = (action: string, id: string): Promise<Row[]> => rows('audit_log', { action, target_id: id });

/** Deletes what is at `path`, unless the case did. */
async function gone(admin: APIRequestContext, path: string): Promise<void> {
  expect([200, 204, 404], path).toContain((await send(admin, 'DELETE', path)).status);
}

/** Takes away what a case made for the whole gateway, the newest first, however the case ends. */
async function tidied(run: (later: (undo: () => Promise<void>) => void) => Promise<void>): Promise<void> {
  const undoing: (() => Promise<void>)[] = [];
  try {
    await run((undo) => undoing.push(undo));
  } finally {
    for (const undo of undoing.reverse()) await undo();
  }
}

/** One request as a `generic_api` destination is told of it. */
interface Told {
  kind: string;
  org: string;
  team: string;
  key: string;
}

/** The requests with `key` that `sink` was told of. */
const toldOf = async (sink: StandIn, key: string): Promise<Told[]> =>
  (await sink.asked()).flatMap(({ json }) => json as Told[]).filter((one) => one.key === key);

/** The gateway gathers what it tells a destination for five seconds. */
const NEXT_BATCH = { timeout: 45_000 };

/** A destination `name` for the whole gateway at `sink`, which organization `org` lets have what happens in it. */
async function destinationAt(admin: APIRequestContext, sink: StandIn, name: string, org: string): Promise<string> {
  const { id } = await done(admin, 'POST', integrations, {
    body: { kind: 'generic_api', name, scope: { type: 'global' }, config: { endpoint: `${sink.url}/events` } },
  });
  await consented(admin, id, org);
  return id;
}

/** Nothing of an organization leaves for a destination of the platform before it agrees. */
const consented = (admin: APIRequestContext, destination: string, org_id: string): Promise<Reply['body']> =>
  done(admin, 'PUT', '/admin/v1/plugin-consents', {
    body: { org_id, target_kind: 'integration', target_id: destination, data_categories: ['identity'] },
  });

/** Fills in the form that adds a destination; the form. */
async function destinationForm(section: Locator, name: string, config: Readonly<Record<string, string>>): Promise<Locator> {
  const form = formOf(section, 'create');
  await fieldOf(form, 'kind').selectOption('generic_api');
  await fieldOf(form, 'name').fill(name);
  for (const [field, value] of Object.entries(config)) await form.getByLabel(field, { exact: true }).fill(value);
  return form;
}

proves(DESTINATIONS, 'a_destination_is_told_of_requests_until_it_is_paused_and_of_none_once_it_is_deleted', async (page) => {
  // Every step waits for the next batch, which the gateway gathers for five seconds.
  test.setTimeout(300_000);
  const { org_id, team_id } = people().org_admin;
  const other = people().other_org;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'log-model');
  await done(admin, 'POST', '/admin/v1/grants', {
    body: { grantee_kind: 'org', grantee_id: other.org_id, model_group_id: model.group },
  });
  const [sink, beside] = [await standIn({ json: {} }), await standIn({ json: {} })];
  /** Makes one request with a key of its own, called `name`; the id of the key. */
  const requests = async (name: string, more: Row = {}): Promise<string> => {
    const { id, secret } = await ownKey(admin, name, more);
    await settled();
    expect((await chat(secret, model.name)).status).toBe(200);
    return id;
  };
  await tidied(async (later) => {
    const control = await destinationAt(admin, beside, 'log-control', org_id);
    later(() => gone(admin, `${integrations}/${control}`));
    await consented(admin, control, other.org_id);

    await signIn(page, people().admin);
    let section = await opened(page, DESTINATIONS);
    const config = { endpoint: `${sink.url}/events`, headers: { 'x-tenant': 'console' } };
    const form = await destinationForm(section, 'log-destination', {
      endpoint: config.endpoint,
      headers: JSON.stringify(config.headers),
    });
    await expect(fieldOf(form, 'scope_type')).toHaveValue('global');
    const made = await wrote(page, integrations, () => press(form, 'create'));
    expect([made.status, made.sent]).toEqual([201, { scope: { type: 'global' }, kind: 'generic_api', name: 'log-destination', config }]);
    await expect(form.getByRole('status')).toContainText(text('kit.created'));
    const id: string = made.body.id;
    const path = `${integrations}/${id}`;
    later(() => gone(admin, path));
    const stored = await row('integrations', { id: uuid(id) });
    expect(stored).toMatchObject({
      kind: 'generic_api', name: 'log-destination', scope: 'global', status: 'active', config, credential_id: null, org_id: null,
    });
    await consented(admin, id, org_id);
    section = await opened(page, DESTINATIONS);
    const details = await openRow(section, id);
    await expect(details).toContainText(config.endpoint);
    await lacking('D89', /element\(s\) not found/, () => expect(formOf(details, 'save')).toBeVisible({ timeout: 3_000 }));

    // The other organization did not agree to this destination, only to the one beside it.
    const theirs = await requests('log-theirs', { team_id: other.team_id, owner: { user_id: people().dual.user_id } });
    const first = await requests('log-first');
    await expect.poll(() => toldOf(sink, first), NEXT_BATCH).toHaveLength(1);
    expect(await toldOf(sink, first)).toMatchObject([{ kind: 'usage', org: org_id, team: team_id, key: first }]);
    const [call] = (await sink.asked()) as [Asked, ...Asked[]];
    expect([call.method, call.path, call.headers['x-tenant']]).toEqual(['POST', '/events', 'console']);
    // The gateway puts a request in its log a moment after it told the destination of it.
    await expect.poll(() => rows('request_logs', { key_id: uuid(first) })).toHaveLength(1);
    const { request_id } = await row('request_logs', { key_id: uuid(first) });
    expect(call.text).toContain(String(request_id));
    await expect.poll(() => toldOf(beside, theirs), NEXT_BATCH).toHaveLength(1);
    expect(await toldOf(sink, theirs)).toEqual([]);

    section = await opened(page, DESTINATIONS);
    expect((await wrote(page, `${path}/pause`, () => act(section, 'pause', id, false))).status).toBe(200);
    const paused = await row('integrations', { id: uuid(id) });
    expect(steady(paused)).toEqual({ ...steady(stored), status: 'paused' });
    section = await opened(page, DESTINATIONS);
    await turnToRow(section, id);
    expect(await cellOf(section, id, 'enabled')).toBe(text('kit.no'));
    // By the time the one beside it has a later batch, the paused one would have had the earlier.
    const missed = await requests('log-paused');
    await expect.poll(() => toldOf(beside, missed), NEXT_BATCH).toHaveLength(1);
    const after = await requests('log-paused-too');
    await expect.poll(() => toldOf(beside, after), NEXT_BATCH).toHaveLength(1);
    expect([await toldOf(sink, missed), await toldOf(sink, after)]).toEqual([[], []]);

    expect((await wrote(page, `${path}/resume`, () => act(section, 'resume', id, false))).status).toBe(200);
    expect(steady(await row('integrations', { id: uuid(id) }))).toEqual(steady(stored));
    // What happened meanwhile was kept for it.
    await expect.poll(async () => [...(await toldOf(sink, missed)), ...(await toldOf(sink, after))].length, NEXT_BATCH).toBe(2);

    section = await opened(page, DESTINATIONS);
    expect((await wrote(page, path, () => act(section, 'delete', id))).status).toBe(204);
    expect(await rows('integrations', { id: uuid(id) })).toEqual([]);
    await refused(admin, 'GET', path, 404, 'not_found');
    section = await opened(page, DESTINATIONS);
    await turnToRow(section, control);
    await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
    const before = (await sink.asked()).length;
    for (const name of ['log-deleted', 'log-deleted-too']) {
      const late = await requests(name);
      await expect.poll(() => toldOf(beside, late), NEXT_BATCH).toHaveLength(1);
    }
    expect((await sink.asked()).length).toBe(before);
  });
});

proves(DESTINATIONS, 'the_test_of_a_destination_says_what_came_of_it', async (page) => {
  const admin = await sessionOf(people().admin);
  const [sink, broken] = [await standIn({ json: {} }), await standIn({ status: 500, json: {} })];
  await tidied(async (later) => {
    const makes = async (name: string, to: StandIn): Promise<string> => {
      const { id } = await done(admin, 'POST', integrations, {
        body: { kind: 'generic_api', name, scope: { type: 'global' }, config: { endpoint: `${to.url}/events` } },
      });
      later(() => gone(admin, `${integrations}/${id}`));
      return id;
    };
    const [good, bad] = [await makes('log-tried', sink), await makes('log-tried-broken', broken)];
    await signIn(page, people().admin);
    const section = await opened(page, DESTINATIONS);
    const tries = (id: string) => wrote(page, `${integrations}/${id}/test`, () => act(section, 'test', id, false));
    const tried = await tries(good);
    expect(tried.status).toBe(200);
    expect(await audited('integration.test', good)).toMatchObject([{ target_kind: 'integration' }]);
    expect((await sink.asked()).length).toBe(1);
    await lacking('D171', /element\(s\) not found/, () =>
      expect(section.getByText(/delivered/i).first()).toBeVisible({ timeout: 3_000 }),
    );
    const failed = await tries(bad);
    // The test itself was made, whatever came of it; what the destination said is in the reply.
    expect(failed.status).toBe(200);
    expect(failed.body).toMatchObject({ delivered: false, status: 500 });
  });
});

proves(DESTINATIONS, 'a_destination_that_cannot_be_used_is_not_made', async (page) => {
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const sink = await standIn({ json: {} });
  const endpoint = `${sink.url}/events`;
  const global = { kind: 'generic_api', name: 'log-refused', scope: { type: 'global' }, config: { endpoint } };
  await tidied(async (later) => {
    const { id } = await done(admin, 'POST', integrations, { body: { ...global, name: 'log-taken' } });
    later(() => gone(admin, `${integrations}/${id}`));
    await unchanged('integrations', {}, async () => {
      await signIn(page, people().admin);
      const section = await opened(page, DESTINATIONS);
      let form = await destinationForm(section, 'log-refused', {});
      const pathless = await wrote(page, integrations, () => press(form, 'create'));
      expect([pathless.status, pathless.body.error.code]).toEqual([422, 'endpoint_missing']);
      await expect(form.locator('[data-field-path]')).toContainText('endpoint');

      form = await destinationForm(section, 'log-taken', { endpoint });
      const taken = await wrote(page, integrations, () => press(form, 'create'));
      expect([taken.status, taken.body.error.code]).toEqual([409, 'name_taken']);
      await lacking('D55', /This item changed since/, () =>
        expect(form.getByRole('alert')).toContainText('name_taken', { timeout: 3_000 }),
      );

      const asks = (code: string, change: Row) => refused(admin, 'POST', integrations, 422, code, { body: { ...global, ...change } });
      await asks('inline_secret', { config: { endpoint, api_key: randomUUID() } });
      await asks('unknown_kind', { kind: 'no_such_kind' });
      await asks('invalid_name', { name: '' });
      // Only the platform may have what happens sent without encryption.
      await asks('endpoint_refused', { scope: { type: 'org', org_id } });
      await asks('suppress_inherited_needs_key_scope', { suppress_inherited: true });
    });
  });
  expect(await sink.asked()).toEqual([]);
});

proves(DESTINATIONS, 'each_role_has_the_destinations_of_its_own_scope', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, team_admin, second_team, other_org } = people();
  const admin = await sessionOf(people().admin);
  // Nothing is sent to these: they are paused as soon as they are there.
  const body = (name: string, scope: Row) => ({ kind: 'generic_api', name, scope, config: { endpoint: 'https://logs.invalid/events' } });
  await tidied(async (later) => {
    const kept = async (id: string): Promise<string> => {
      later(() => gone(admin, `${integrations}/${id}`));
      await done(admin, 'POST', `${integrations}/${id}/pause`);
      return id;
    };
    const makes = async (name: string, scope: Row) => kept((await done(admin, 'POST', integrations, { body: body(name, scope) })).id);
    const all = await makes('log-all', { type: 'global' });
    const foreign = await makes('log-foreign', { type: 'org', org_id: other_org.org_id });
    const beside = await makes('log-second-team', { type: 'team', team_id: second_team });

    await signIn(page, org_admin);
    let section = await opened(page, DESTINATIONS);
    const form = await destinationForm(section, 'log-own', { endpoint: 'https://logs.invalid/events' });
    await expect(fieldOf(form, 'scope_type').getByRole('option', { name: text('options.scope_type.global') })).toHaveCount(0);
    const made = await wrote(page, integrations, () => press(form, 'create'));
    expect([made.status, made.sent]).toEqual([201, body('log-own', { type: 'org', org_id: org_admin.org_id })]);
    const own = await kept(made.body.id);
    expect(await row('integrations', { id: uuid(own) })).toMatchObject({ scope: 'org', org_id: uuid(org_admin.org_id), name: 'log-own' });
    section = await opened(page, DESTINATIONS);
    await turnToRow(section, own);
    for (const id of [all, foreign]) await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);

    const ofTeam = await done(await sessionOf(team_admin), 'POST', integrations, {
      body: body('log-team', { type: 'team', team_id: team_admin.team_id }),
    });
    const mine = await kept(ofTeam.id);
    expect(await row('integrations', { id: uuid(mine) })).toMatchObject({ scope: 'team', team_id: uuid(team_admin.team_id) });

    const everything = idsOf(await rows('integrations')).filter((id) => [all, foreign, beside, own, mine].includes(id));
    const seen = async (as: APIRequestContext) => (await listed(as, `${integrations}?limit=200`)).filter((id) => everything.includes(id));
    await each(['admin', 'platform_viewer'], async (as) => expect(await seen(as)).toEqual(everything));
    await each(['org_admin'], async (as) => expect(await seen(as)).toEqual([beside, own, mine].sort()));
    await each(['team_admin'], async (as) => expect(await seen(as)).toEqual([mine]));

    await unchanged('integrations', {}, async () => {
      const denies = async (as: APIRequestContext, id: string, status: number, code: string) => {
        for (const action of ['test', 'pause', 'resume']) await refused(as, 'POST', `${integrations}/${id}/${action}`, status, code);
        await refused(as, 'DELETE', `${integrations}/${id}`, status, code);
      };
      await each(['platform_viewer'], async (as) => {
        await denies(as, all, 403, 'forbidden');
        await refused(as, 'POST', integrations, 403, 'forbidden', { body: body('log-denied', { type: 'global' }) });
      });
      await each(['org_admin'], async (as) => {
        for (const id of [all, foreign]) await denies(as, id, 404, 'not_found');
      });
      await each(['team_admin'], async (as) => {
        for (const id of [all, foreign, beside]) await denies(as, id, 404, 'not_found');
      });
      await each(['member', 'viewer', 'billing_admin'], async (as) => {
        await refused(as, 'GET', `${integrations}/${own}`, 404, 'not_found');
        await denies(as, own, 404, 'not_found');
        const scope = { type: 'org', org_id: org_admin.org_id };
        await refused(as, 'POST', integrations, 404, 'not_found', { body: body('log-denied', scope) });
      });
    });

    await become(page, people().platform_viewer);
    section = await opened(page, DESTINATIONS);
    await turnToRow(section, own);
    await expect(rowButton(section, text('kit.actions'), own)).toHaveCount(0);
    await expect(formOf(section, 'create')).toHaveCount(0);
  });
});

proves(DESTINATIONS, 'the_page_is_not_offered_to_whoever_keeps_no_logs', async (page) => {
  const { platform_viewer, member, viewer, billing_admin } = people();
  await shutTo(page, 'logging-and-alerts', platform_viewer, member, viewer, billing_admin);
});

/** A daily file of what was spent, for the bucket at `endpoint`. */
const exportTo = (name: string, scope: Row, endpoint: string, more: Row = {}): Row => ({
  kind: 'focus', name, scope, config: { endpoint, store: 's3', bucket: 'console-focus', region: 'us-east-1', format: 'csv' }, ...more,
});

proves(EXPORTS, 'a_failed_export_is_listed_as_failed_and_can_be_run_again', async (page) => {
  // The gateway looks for exports that are due every 300 seconds, and nothing makes it look sooner.
  test.setTimeout(480_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const makes = async (body: Row): Promise<string> => {
      const { id } = await done(admin, 'POST', integrations, { body });
      later(() => gone(admin, `${integrations}/${id}`));
      return id;
    };
    const keysFor = async (origin: string, owner_org_id: string | null): Promise<string> => {
      const { id } = await done(admin, 'POST', '/admin/v1/credentials', {
        body: {
          owner_org_id, kind: 'integration_secret', name: 'log-export-keys', allowed_origins: [origin],
          payload: { values: { access_key_id: randomUUID(), secret_access_key: randomUUID() } },
        },
      });
      later(() => gone(admin, `/admin/v1/credentials/${id}`));
      return id;
    };
    const [nowhere, unknown] = ['https://127.0.0.1', 'https://exports.invalid'];
    const [ours, own] = [await keysFor(nowhere, null), await keysFor(unknown, org_id)];
    // An integration is checked against the credentials the gateway goes by, which a new one joins a moment later.
    await settled();
    // Nothing answers where two of them send their file, and the other has no key to sign it with.
    const unreached = await makes(exportTo('log-unreached', { type: 'global' }, nowhere, { credential_id: ours }));
    const unsigned = await makes(exportTo('log-unsigned', { type: 'global' }, unknown));
    const theirs = await makes(exportTo('log-of-one', { type: 'org', org_id }, unknown, { credential_id: own }));
    const never = await makes(exportTo('log-never', { type: 'global' }, unknown));
    await done(admin, 'POST', `${integrations}/${never}/pause`);
    const events = await makes({
      kind: 'generic_api', name: 'log-no-export', scope: { type: 'global' }, config: { endpoint: 'https://logs.invalid/events' },
    });

    await signIn(page, people().admin);
    let section = await opened(page, EXPORTS);
    await lacking('D88', /element\(s\) not found/, () =>
      expect(rowButton(section, text('actions.details'), never)).toBeVisible({ timeout: 3_000 }),
    );

    const ran = [unreached, unsigned, theirs];
    const failed = async () => (await rows('export_runs', { status: 'failed' })).map((run) => run.integration_id).sort();
    await expect.poll(failed, { timeout: 330_000, intervals: [2_000] }).toEqual(ran.map(uuid).sort());

    const runs = await rows('export_runs');
    expect(runs).toHaveLength(3);
    const { data } = await done(admin, 'GET', exports);
    expect(data.map((run: Row) => [uuid(String(run['integration_id'])), run['status'], run['rows']]).sort()).toEqual(
      runs.map((run) => [run['integration_id'], 'failed', run['row_count']]).sort(),
    );
    const paged: string[] = [];
    let cursor: string | null = '';
    while (cursor !== null) {
      const next: Reply['body'] = await done(admin, 'GET', `${exports}?limit=1${cursor && `&cursor=${encodeURIComponent(cursor)}`}`);
      expect(next.data.length).toBeLessThanOrEqual(1);
      paged.push(...next.data.map((run: Row) => run.integration_id));
      cursor = next.next_cursor ?? null;
    }
    expect(paged.sort()).toEqual([...ran].sort());

    // What no later try can mend stops the export, what a later try may mend does not.
    expect(await done(admin, 'GET', `${integrations}/${unsigned}/status`)).toMatchObject({
      state: 'misconfigured', last_error: expect.stringContaining('missing_secret'),
    });
    for (const id of [unreached, theirs]) {
      expect((await done(admin, 'GET', `${integrations}/${id}/status`)).state).not.toBe('misconfigured');
    }

    section = await opened(page, EXPORTS);
    for (const id of ran) {
      await turnToRow(section, id);
      expect(await cellOf(section, id, 'status')).toBe(text('states.failed'));
    }
    const detail = await openRow(section, unsigned);
    await expect(detail).toContainText(text('states.failed'));
    await lacking('D176', /Expected substring: +"missing_secret"[^]*Failed/, () =>
      expect(detail).toContainText('missing_secret', { timeout: 3_000 }),
    );

    section = await opened(page, EXPORTS);
    const before = await rows('export_runs', { integration_id: uuid(unreached) });
    const asked = await wrote(page, `${exports}/${unreached}/run`, () => act(section, 'run', unreached, false));
    expect(asked.status).toBe(202);
    expect(await audited('integration.export_run', unreached)).toMatchObject([{ target_kind: 'integration', org_id: null }]);
    // The gateway takes the request up when it next looks, not at once.
    expect(await rows('export_runs', { integration_id: uuid(unreached) })).toEqual(before);

    const unplanned = await send(admin, 'POST', `${exports}/${events}/run`);
    expect([unplanned.status, unplanned.body.error.code]).toEqual([409, 'not_scheduled']);
    // One that is stopped, by a fault or by hand, would take the request and export nothing.
    for (const id of [unsigned, never]) await refused(admin, 'POST', `${exports}/${id}/run`, 409, 'export_paused');
    for (const id of [events, unsigned, never]) expect(await audited('integration.export_run', id)).toEqual([]);

    const seen = async (as: APIRequestContext): Promise<string[]> =>
      (await done(as, 'GET', exports)).data.map((run: Row) => run.integration_id).sort();
    await each(['platform_viewer'], async (as) => {
      expect(await seen(as)).toEqual([...ran].sort());
      await refused(as, 'POST', `${exports}/${unreached}/run`, 403, 'forbidden');
    });
    await each(['org_admin'], async (as) => {
      expect(await seen(as)).toEqual([theirs]);
      await refused(as, 'POST', `${exports}/${unreached}/run`, 404, 'not_found');
      expect((await send(as, 'POST', `${exports}/${theirs}/run`)).status).toBe(202);
    });
    await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
      await refused(as, 'POST', `${exports}/${theirs}/run`, 404, 'not_found');
    });
    expect(await audited('integration.export_run', theirs)).toHaveLength(1);

    await become(page, people().org_admin);
    section = await opened(page, EXPORTS);
    await turnToRow(section, theirs);
    for (const id of [unreached, unsigned]) await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
    await become(page, people().platform_viewer);
    section = await opened(page, EXPORTS);
    await turnToRow(section, theirs);
    await expect(rowButton(section, text('kit.actions'), theirs)).toHaveCount(0);
  });
});

/** One alert as a webhook is told of it. */
interface Alert {
  alert_type: string;
  level: string;
  title: string;
  event_message: string;
  dedup_key: string;
  count: number;
  budget_scope: { kind: string; id: string } | null;
}

const told = async (sink: StandIn): Promise<Alert[]> => (await sink.asked()).map(({ json }) => json as Alert);

/** The alerts about `team` that `sink` was told of: an alert names its team in words only. */
const about = async (sink: StandIn, team: string): Promise<Alert[]> =>
  (await told(sink)).filter(({ event_message }) => event_message.includes(`/${team} `));

/** Alerts are sent beside the request that raised them. */
const NEXT_ALERT = { timeout: 30_000 };

/** A channel of the platform that tells `sink` of alerts. */
const channelTo = async (admin: APIRequestContext, sink: StandIn): Promise<string> =>
  (await done(admin, 'POST', channels, {
    body: { kind: 'webhook', config: { endpoint: `${sink.url}/alerts` }, credential_id: null, owner_org: null },
  })).id;

const GLOBAL = { type: 'global' };

/** Has the alerts of `alert_type` brought to `channel_id`. */
const routed = async (admin: APIRequestContext, channel_id: string, alert_type: string, more: Row = {}): Promise<string> =>
  (await done(admin, 'POST', routes, { body: { alert_type, channel_id, scope: GLOBAL, ...more } })).id;

/** A team `name` of `org_id`, about which nothing was said before. */
const teamOf = async (admin: APIRequestContext, name: string, org_id = people().org_admin.org_id): Promise<string> =>
  (await done(admin, 'POST', '/admin/v1/teams', { body: { org_id, name } })).id;

/** Makes a key in a team of its own, which raises an alert about that team; the team. */
async function announced(admin: APIRequestContext, name: string, org_id?: string): Promise<string> {
  const team_id = await teamOf(admin, name, org_id);
  // Nobody is in a team that was just made, so a service account holds its key.
  const { id } = await done(admin, 'POST', '/admin/v1/service-accounts', { body: { team_id, name, role: 'member' } });
  await makeKey(admin, name, { team_id, owner: { service_account_id: id } });
  return team_id;
}

proves(ROUTES, 'a_route_brings_alerts_of_its_type_to_its_channel_until_it_is_deleted', async (page) => {
  // Every step waits for alerts that are sent beside the requests.
  test.setTimeout(240_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const [sink, beside] = [await standIn({ json: {} }), await standIn({ json: {} })];
  /** Has a request of a team of its own fail at the provider; the team. */
  const fails = async (name: string): Promise<string> => {
    const team_id = await teamOf(admin, name);
    const down = await standIn({ status: 500, json: { error: { message: 'out of order', type: 'server_error' } } });
    const model = await makeModel(admin, name, down);
    const { secret } = await ownKey(admin, name, { team_id });
    await settled();
    expect((await chat(secret, model.name)).status).toBeGreaterThanOrEqual(500);
    return team_id;
  };
  await tidied(async (later) => {
    const [channel, control] = [await channelTo(admin, sink), await channelTo(admin, beside)];
    for (const id of [channel, control]) later(() => gone(admin, `${channels}/${id}`));
    await routed(admin, control, 'llm_exceptions');
    const early = await fails('route-before');
    await expect.poll(() => about(beside, early), NEXT_ALERT).toHaveLength(1);

    await signIn(page, people().admin);
    let section = await opened(page, ROUTES);
    const body = { alert_type: 'llm_exceptions', channel_id: channel, scope: GLOBAL, min_level: 'high' };
    const made = await creates(section, routes, body);
    expect([made.status, made.sent]).toEqual([201, body]);
    const id: string = made.body.id;
    expect(await row('alert_routes', { id: uuid(id) })).toEqual({
      id: uuid(id), alert_type: 'llm_exceptions', scope_type: 'global', scope_id: null, min_level: 'high',
      channel_id: uuid(channel), filter_cel: null, digest_interval_s: null, enabled: true,
    });
    expect(await listed(admin, routes)).toEqual(idsOf(await rows('alert_routes')));
    section = await opened(page, ROUTES);
    await turnToRow(section, id);
    await expect(lineOf(section, id)).toContainText('llm_exceptions');

    const during = await fails('route-during');
    await expect.poll(() => about(sink, during), NEXT_ALERT).toHaveLength(1);
    const [alert] = await about(sink, during);
    expect(alert).toMatchObject({ alert_type: 'llm_exceptions', level: 'high', count: 1 });
    expect(alert?.event_message).toContain(`scope=${org_id}/${during} `);
    // What came of it is written once the channel has answered.
    await expect
      .poll(() => rows('alert_deliveries', { channel_id: uuid(channel) }))
      .toMatchObject([{ alert_type: 'llm_exceptions', dedup_key: alert?.dedup_key, result: 'delivered' }]);
    // The keys that were made meanwhile raise alerts of another type.
    expect(await told(sink)).toHaveLength(1);

    expect((await wrote(page, `${routes}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
    expect(await rows('alert_routes', { id: uuid(id) })).toEqual([]);
    section = await opened(page, ROUTES);
    await expect(section.getByRole('table')).toBeVisible();
    await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
    for (const name of ['route-after', 'route-after-too']) {
      const late = await fails(name);
      await expect.poll(() => about(beside, late), NEXT_ALERT).toHaveLength(1);
    }
    expect(await told(sink)).toHaveLength(1);
  });
});

proves(ROUTES, 'a_route_lets_through_only_what_its_scope_level_and_filter_admit', async (page) => {
  // Six channels are waited for, one of which gathers alerts for five seconds.
  test.setTimeout(180_000);
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const place = async (): Promise<[StandIn, string]> => {
      const sink = await standIn({ json: {} });
      const channel = await channelTo(admin, sink);
      later(() => gone(admin, `${channels}/${channel}`));
      return [sink, channel];
    };
    const [everything, own, serious, picked, off, gathered] = [
      await place(), await place(), await place(), await place(), await place(), await place(),
    ];
    const KEY = 'new_virtual_key_created';
    const chosen = await teamOf(admin, 'route-chosen');
    await signIn(page, people().admin);
    const section = await opened(page, ROUTES);
    const scope = { type: 'org', org_id: org_admin.org_id };
    const made = await creates(section, routes, { alert_type: KEY, channel_id: own[1], scope });
    expect(made.status).toBe(201);
    expect(await row('alert_routes', { id: uuid(made.body.id) })).toMatchObject({
      scope_type: 'org', scope_id: uuid(org_admin.org_id), min_level: 'low', enabled: true,
    });
    for (const type of [KEY, 'new_model_added']) {
      await routed(admin, everything[1], type);
      await routed(admin, serious[1], type, { min_level: 'high' });
    }
    await routed(admin, picked[1], KEY, { filter: `team == "${chosen}"` });
    await routed(admin, off[1], KEY, { enabled: false });
    const digest = await routed(admin, gathered[1], KEY, { digest_interval_s: 5 });
    expect(await row('alert_routes', { id: uuid(digest) })).toMatchObject({ digest_interval_s: 5 });

    // What has to get through is raised last, so that what must not would have been there before it.
    await makeModel(admin, 'route-model');
    const theirs = await announced(admin, 'route-theirs', other_org.org_id);
    const mine = await announced(admin, 'route-mine');
    await ownKey(admin, 'route-chosen', { team_id: chosen });
    for (const [sink] of [everything, own, serious, picked]) {
      await expect.poll(() => about(sink, chosen), NEXT_ALERT).toHaveLength(1);
    }
    const typesOf = async (sink: StandIn) => new Set((await told(sink)).map(({ alert_type }) => alert_type));
    expect(await typesOf(everything[0])).toEqual(new Set([KEY, 'new_model_added']));
    expect((await told(everything[0])).filter(({ alert_type }) => alert_type !== KEY).map(({ level }) => level)).toContain('low');
    expect(await typesOf(serious[0])).toEqual(new Set([KEY]));
    for (const team of [theirs, mine]) {
      expect(await about(everything[0], team)).toHaveLength(1);
      expect(await about(serious[0], team)).toHaveLength(1);
      expect(await about(picked[0], team)).toEqual([]);
    }
    expect([await about(own[0], theirs), (await about(own[0], mine)).length]).toEqual([[], 1]);
    expect(await told(off[0])).toEqual([]);

    // A digest that is due is sent when the next alert comes by.
    const crowd = await teamOf(admin, 'route-crowd');
    const joins = () => ownKey(admin, 'route-crowd', { team_id: crowd });
    for (let n = 0; n < 3; n += 1) await joins();
    await expect
      .poll(async () => {
        await joins();
        return (await about(gathered[0], crowd)).length;
      }, { ...NEXT_ALERT, intervals: [2_000] })
      .toBeGreaterThan(0);
    const [summary] = await about(gathered[0], crowd);
    expect(summary?.count).toBeGreaterThanOrEqual(3);
    expect(summary?.dedup_key).toMatch(/^digest:new_virtual_key_created:/);
  });
});

proves(ROUTES, 'a_route_that_cannot_be_followed_is_not_made', async (page) => {
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const sink = await standIn({ json: {} });
  await tidied(async (later) => {
    const channel_id = await channelTo(admin, sink);
    later(() => gone(admin, `${channels}/${channel_id}`));
    const good = { alert_type: 'llm_exceptions', channel_id, scope: GLOBAL };
    await unchanged('alert_routes', {}, async () => {
      await signIn(page, people().admin);
      const section = await opened(page, ROUTES);
      const made = await creates(section, routes, { ...good, filter: 'no_such_name == "x"' });
      expect([made.status, made.body.error.code]).toEqual([422, 'invalid_filter']);
      await expect(section.getByRole('alert')).toContainText('invalid_filter');

      const asks = (status: number, code: string, change: Row) =>
        refused(admin, 'POST', routes, status, code, { body: { ...good, ...change } });
      // The id of an organization is no channel.
      await asks(422, 'unknown_channel', { channel_id: org_id });
      await asks(422, 'invalid_digest_interval', { digest_interval_s: 7 * 86_400 + 1 });
      await asks(400, 'invalid_request', { alert_type: 'no_such_alert' });
      await asks(400, 'invalid_request', { min_level: 'urgent' });
    });
  });
  expect(await sink.asked()).toEqual([]);
});

/** A channel of `owner_org` that nothing is sent to: only the platform may name an address without encryption. */
const channelOf = async (as: APIRequestContext, owner_org: string): Promise<string> =>
  (await done(as, 'POST', channels, {
    body: { kind: 'webhook', config: { endpoint: 'https://alerts.invalid/hook' }, credential_id: null, owner_org },
  })).id;

proves(ROUTES, 'an_organization_routes_only_its_own_alerts_to_its_own_channels', async (page) => {
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const keeps = (id: string): string => {
      later(() => gone(admin, `${channels}/${id}`));
      return id;
    };
    const platform = keeps(await channelTo(admin, await standIn({ json: {} })));
    const foreign = keeps(await channelOf(admin, other_org.org_id));
    const own = keeps(await channelOf(await sessionOf(org_admin), org_admin.org_id));
    const all = await routed(admin, platform, 'team_deleted');
    const theirs = await routed(admin, foreign, 'team_deleted', { scope: { type: 'org', org_id: other_org.org_id } });

    await signIn(page, org_admin);
    const scope = { type: 'org', org_id: org_admin.org_id };
    const body = { alert_type: 'team_deleted', channel_id: own, scope };
    let section = await opened(page, ROUTES);
    const made = await creates(section, routes, body);
    expect(made.status).toBe(201);
    const id: string = made.body.id;
    section = await opened(page, ROUTES);
    await turnToRow(section, id);
    for (const other of [all, theirs]) await expect(rowButton(section, text('actions.details'), other)).toHaveCount(0);

    await each(['admin', 'platform_viewer'], async (as) => expect(await listed(as, routes)).toEqual([all, theirs, id].sort()));
    await unchanged('alert_routes', {}, async () => {
      await each(['org_admin'], async (as) => {
        expect(await listed(as, routes)).toEqual([id]);
        const asks = (status: number, code: string, change: Row) =>
          refused(as, 'POST', routes, status, code, { body: { ...body, ...change } });
        await asks(403, 'forbidden', { scope: GLOBAL });
        await asks(403, 'forbidden', { scope: { type: 'org', org_id: other_org.org_id } });
        await asks(403, 'forbidden', { alert_type: 'new_model_added' });
        for (const channel_id of [platform, foreign]) await asks(422, 'unknown_channel', { channel_id });
        for (const other of [all, theirs]) await shut(as, 'DELETE', `${routes}/${other}`);
      });
      await each(['platform_viewer'], async (as) => {
        await refused(as, 'POST', routes, 403, 'forbidden', { body });
        await refused(as, 'DELETE', `${routes}/${id}`, 403, 'forbidden');
      });
      await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
        await refused(as, 'POST', routes, 403, 'forbidden', { body });
        await shut(as, 'DELETE', `${routes}/${id}`);
      });
      await each(['team_admin'], async (as) => expect(await listed(as, routes)).toEqual([]));
    });

    await become(page, people().platform_viewer);
    section = await opened(page, ROUTES);
    await turnToRow(section, id);
    await expect(rowButton(section, text('kit.actions'), id)).toHaveCount(0);
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true }).filter({ visible: true })).toHaveCount(0);
  });
});

/** The panel of a new entry of `block`, whose button is its own: the title of the page has that of the first list. */
async function newIn(block: Locator): Promise<Locator> {
  const name = text('actions.create');
  await block.getByRole('button', { name, exact: true }).first().click();
  return block.getByRole('group', { name, exact: true });
}

const KEY_MADE = 'new_virtual_key_created';

/** `minutes` from now, as the management API writes it. */
const inMinutes = (minutes: number): string => new Date(Date.now() + minutes * 60_000).toISOString();

proves(RULES, 'the_budget_thresholds_of_an_organization_are_kept_for_it', async (page) => {
  test.setTimeout(150_000);
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'rule-model');
  const sink = await standIn({ json: {} });
  await tidied(async (later) => {
    const channel = await channelTo(admin, sink);
    later(() => gone(admin, `${channels}/${channel}`));
    for (const type of ['budget_alerts', KEY_MADE]) await routed(admin, channel, type);

    await signIn(page, people().admin);
    let block = blockOf(await opened(page, RULES), 'alert-detectors');
    const panel = await newIn(block);
    await fieldOf(panel, 'detector').selectOption('budget_alerts');
    await fieldOf(panel, 'settings').fill('{"thresholds_pct": [50]}');
    await fieldOf(panel, 'org_id').fill(org_id);
    const path = `${detectors}/budget_alerts`;
    const made = await wrote(page, path, () => press(panel, 'create'));
    expect([made.status, made.sent]).toEqual([200, { settings: { thresholds_pct: [50] }, org_id }]);
    const holding = { detector: 'budget_alerts', org_id: uuid(org_id) };
    expect(await row('alert_detector_settings', holding)).toMatchObject({ settings: { thresholds_pct: [50] } });

    // A chat costs 0.0035, which is over a half of this budget and short of the next threshold.
    const key = await ownKey(admin, 'rule-spender', { limit_policy: { budget: { hard_limit: '0.006', period: 'month' } } });
    await settled();
    const spends = async (spent: number) => {
      expect((await chat(key.secret, model.name, { max_tokens: 100 })).status).toBe(200);
      const account = async () => Number((await row('budget_accounts', { scope_kind: 'key', scope_id: key.id }))['settled']);
      await expect.poll(account).toBe(spent);
      // What is raised after it is sent after it.
      const next = await announced(admin, `rule-after-${spent}`);
      await expect.poll(() => about(sink, next), NEXT_ALERT).toHaveLength(1);
    };
    const warned = async () => (await told(sink)).filter(({ budget_scope }) => budget_scope?.id === key.id);
    await spends(0.0035);
    expect(await warned()).toHaveLength(1);

    await spends(0.007);
    const warnings = await warned();
    expect(warnings.length).toBeGreaterThan(0);
    for (const warning of warnings) expect(warning).toMatchObject({ alert_type: 'budget_alerts', count: 1, budget_scope: { kind: 'key' } });
    // Each threshold is told of once.
    expect(new Set(warnings.map(({ dedup_key }) => dedup_key)).size).toBe(warnings.length);

    // Nothing takes a setting back, so it ends as what the gateway goes by without one.
    block = blockOf(await opened(page, RULES), 'alert-detectors');
    const form = formOf(await openRow(block, org_id), 'save');
    await fieldOf(form, 'settings').fill('{"thresholds_pct": [85, 95, 100]}');
    const changed = await wrote(page, path, () => press(form, 'save'));
    expect([changed.status, changed.sent]).toEqual([200, { settings: { thresholds_pct: [85, 95, 100] }, org_id }]);
    await saved(form);
    expect(await row('alert_detector_settings', holding)).toMatchObject({ settings: { thresholds_pct: [85, 95, 100] } });
    expect((await done(admin, 'GET', detectors)).data).toContainEqual({
      detector: 'budget_alerts', org_id, settings: { thresholds_pct: [85, 95, 100] },
    });
  });
});

proves(RULES, 'what_a_silence_is_about_is_not_sent_until_the_silence_is_deleted', async (page) => {
  test.setTimeout(150_000);
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  const sink = await standIn({ json: {} });
  await tidied(async (later) => {
    const channel = await channelTo(admin, sink);
    later(() => gone(admin, `${channels}/${channel}`));
    await routed(admin, channel, KEY_MADE);
    const scope = { type: 'org', org_id: org_admin.org_id };
    const over = await done(admin, 'POST', silences, {
      body: { alert_type: '*', scope: GLOBAL, starts_at: inMinutes(-60), ends_at: inMinutes(-1) },
    });
    later(() => gone(admin, `${silences}/${over.id}`));
    const before = await announced(admin, 'silence-before');
    await expect.poll(() => about(sink, before), NEXT_ALERT).toHaveLength(1);

    await signIn(page, people().admin);
    let block = blockOf(await opened(page, RULES), 'alert-silences');
    const panel = await newIn(block);
    const body = { alert_type: KEY_MADE, scope, starts_at: inMinutes(-1), ends_at: inMinutes(60), reason: 'maintenance' };
    await fieldOf(panel, 'body').fill(JSON.stringify(body));
    const made = await wrote(page, silences, () => press(panel, 'create'));
    expect([made.status, made.sent]).toEqual([201, body]);
    const id: string = made.body.id;
    later(() => gone(admin, `${silences}/${id}`));
    const kept = await row('alert_silences', { id: uuid(id) });
    expect(kept).toMatchObject({ matcher: { alert_type: KEY_MADE }, reason: 'maintenance', owner_org: uuid(org_admin.org_id), owner_team: null });
    expect([kept['starts_at'], kept['ends_at']].map((at) => new Date(String(at)).getTime())).toEqual(
      [body.starts_at, body.ends_at].map((at) => new Date(at).getTime()),
    );
    block = blockOf(await opened(page, RULES), 'alert-silences');
    await expect(await openRow(block, id)).toContainText('maintenance');

    // The silence is of one organization: the alert of the other one is sent, and after the one that is not.
    const during = await announced(admin, 'silence-during');
    const theirs = await announced(admin, 'silence-theirs', other_org.org_id);
    await expect.poll(() => about(sink, theirs), NEXT_ALERT).toHaveLength(1);
    expect(await about(sink, during)).toEqual([]);

    block = blockOf(await opened(page, RULES), 'alert-silences');
    expect((await wrote(page, `${silences}/${id}`, () => act(block, 'delete', id))).status).toBe(204);
    expect(await rows('alert_silences', { id: uuid(id) })).toEqual([]);
    const after = await announced(admin, 'silence-after');
    await expect.poll(() => about(sink, after), NEXT_ALERT).toHaveLength(1);
    // What was silent stays so.
    expect(await about(sink, during)).toEqual([]);
  });
});

proves(RULES, 'an_alert_that_is_raised_again_within_a_minute_is_sent_once', async () => {
  const admin = await sessionOf(people().admin);
  const [sink, down] = [await standIn({ json: {} }), await standIn({ status: 500, json: { error: { message: 'out of order' } } })];
  await tidied(async (later) => {
    const channel = await channelTo(admin, sink);
    later(() => gone(admin, `${channels}/${channel}`));
    for (const type of ['llm_exceptions', KEY_MADE]) await routed(admin, channel, type);
    const team_id = await teamOf(admin, 'rule-again');
    const model = await makeModel(admin, 'rule-again', down);
    const { secret } = await ownKey(admin, 'rule-again', { team_id });
    await settled();
    for (let n = 0; n < 4; n += 1) expect((await chat(secret, model.name)).status).toBeGreaterThanOrEqual(500);
    const next = await announced(admin, 'rule-again-after');
    await expect.poll(() => about(sink, next), NEXT_ALERT).toHaveLength(1);
    const sent = (await about(sink, team_id)).filter(({ alert_type }) => alert_type === 'llm_exceptions');
    // A minute may end between them, once.
    expect([1, 2]).toContain(sent.length);
    expect(new Set(sent.map(({ dedup_key }) => dedup_key)).size).toBe(sent.length);
    // Each of the four failed at the provider, which is what the alert is about.
    expect((await down.asked()).length).toBeGreaterThanOrEqual(4);
  });
});

proves(RULES, 'a_detector_or_a_silence_that_makes_no_sense_is_not_kept', async (page) => {
  const admin = await sessionOf(people().admin);
  await unchanged('alert_detector_settings', {}, () =>
    unchanged('alert_silences', {}, async () => {
      await signIn(page, people().admin);
      const section = await opened(page, RULES);
      const detector = await newIn(blockOf(section, 'alert-detectors'));
      await fieldOf(detector, 'detector').selectOption('outage');
      await fieldOf(detector, 'settings').fill('{"every_s": 4}');
      const hasty = await wrote(page, `${detectors}/outage`, () => press(detector, 'create'));
      expect([hasty.status, hasty.body.error.code]).toEqual([422, 'invalid_detector_setting']);
      await expect(detector.getByRole('alert')).toContainText('invalid_detector_setting');

      const silence = { alert_type: '*', scope: GLOBAL, starts_at: inMinutes(60), ends_at: inMinutes(30) };
      const block = blockOf(await opened(page, RULES), 'alert-silences');
      const panel = await newIn(block);
      await fieldOf(panel, 'body').fill(JSON.stringify(silence));
      const backwards = await wrote(page, silences, () => press(panel, 'create'));
      expect([backwards.status, backwards.body.error.code]).toEqual([422, 'invalid_silence_window']);
      await expect(panel.getByRole('alert')).toContainText('invalid_silence_window');

      const sets = (name: string, settings: Row, code = 'invalid_detector_setting') =>
        refused(admin, 'PATCH', `${detectors}/${name}`, 422, code, { body: { settings } });
      await sets('slow', { every_s: 3601 });
      await sets('hanging', { every_s: 30, after_s: 29 });
      for (const thresholds_pct of [[90, 50], [50, 50], [0], [101], [], [1, 2, 3, 4, 5, 6, 7, 8, 9]]) await sets('budget_alerts', { thresholds_pct });
      await sets('no_such_detector', {}, 'unknown_detector');
      const asks = (status: number, code: string, change: Row) =>
        refused(admin, 'POST', silences, status, code, { body: { ...silence, ends_at: inMinutes(90), ...change } });
      await asks(422, 'invalid_silence_window', { ends_at: inMinutes(60 + 367 * 24 * 60) });
      await asks(422, 'invalid_reason', { reason: 'x'.repeat(501) });
      await asks(422, 'invalid_filter', { filter: 'no_such_name == "x"' });
      await asks(400, 'invalid_request', { alert_type: 'no_such_alert' });
    }),
  );
});

proves(RULES, 'an_organization_sets_only_its_own_thresholds_and_silences', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    // Neither is about anything that happens: they begin in a day.
    const body = (scope: Row) => ({ alert_type: 'budget_alerts', scope, starts_at: inMinutes(1440), ends_at: inMinutes(1500) });
    const makes = async (as: APIRequestContext, scope: Row): Promise<string> => {
      const { id } = await done(as, 'POST', silences, { body: body(scope) });
      later(() => gone(admin, `${silences}/${id}`));
      return id;
    };
    const all = await makes(admin, GLOBAL);
    const foreign = await makes(admin, { type: 'org', org_id: other_org.org_id });

    await signIn(page, org_admin);
    let section = await opened(page, RULES);
    const panel = await newIn(blockOf(section, 'alert-detectors'));
    await fieldOf(panel, 'detector').selectOption('budget_alerts');
    await fieldOf(panel, 'settings').fill('{"thresholds_pct": [85, 95, 100]}');
    const made = await wrote(page, `${detectors}/budget_alerts`, () => press(panel, 'create'));
    expect([made.status, made.sent]).toEqual([200, { settings: { thresholds_pct: [85, 95, 100] }, org_id: org_admin.org_id }]);
    const own = await makes(page.request, { type: 'org', org_id: org_admin.org_id });
    section = await opened(page, RULES);
    const block = blockOf(section, 'alert-silences');
    await turnToRow(block, own);
    for (const id of [all, foreign]) await expect(rowButton(block, text('actions.details'), id)).toHaveCount(0);

    const settings = { thresholds_pct: [85, 95, 100] };
    await unchanged('alert_detector_settings', {}, () =>
      unchanged('alert_silences', {}, async () => {
        await each(['admin', 'platform_viewer'], async (as) => {
          expect(await listed(as, silences)).toEqual([all, foreign, own].sort());
        });
        await each(['org_admin'], async (as) => {
          expect(await listed(as, silences)).toEqual([own]);
          expect((await done(as, 'GET', detectors)).data.map((one: Row) => one['org_id'])).toEqual([org_admin.org_id]);
          await refused(as, 'PATCH', `${detectors}/budget_alerts`, 403, 'forbidden', { body: { settings } });
          await refused(as, 'PATCH', `${detectors}/budget_alerts`, 403, 'forbidden', { body: { settings, org_id: other_org.org_id } });
          const outage = { settings: { every_s: 15 }, org_id: org_admin.org_id };
          await refused(as, 'PATCH', `${detectors}/outage`, 403, 'forbidden', { body: outage });
          await refused(as, 'POST', silences, 403, 'forbidden', { body: body(GLOBAL) });
          for (const id of [all, foreign]) await shut(as, 'DELETE', `${silences}/${id}`);
        });
        const writes = async (as: APIRequestContext) => {
          await refused(as, 'PATCH', `${detectors}/budget_alerts`, 403, 'forbidden', { body: { settings, org_id: org_admin.org_id } });
          await refused(as, 'POST', silences, 403, 'forbidden', { body: body({ type: 'org', org_id: org_admin.org_id }) });
        };
        await each(['platform_viewer'], async (as) => {
          await writes(as);
          await refused(as, 'DELETE', `${silences}/${own}`, 403, 'forbidden');
        });
        await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
          await writes(as);
          await shut(as, 'DELETE', `${silences}/${own}`);
        });
        await each(['team_admin'], async (as) => {
          expect([await listed(as, silences), (await done(as, 'GET', detectors)).data]).toEqual([[], []]);
        });
      }),
    );

    await become(page, people().platform_viewer);
    section = await opened(page, RULES);
    await turnToRow(blockOf(section, 'alert-silences'), own);
    await expect(rowButton(section, text('kit.actions'), own)).toHaveCount(0);
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true }).filter({ visible: true })).toHaveCount(0);
  });
});

/** Has the owner of a new key be mailed through a server of this case: the channel, and the mails that name a key. */
async function mailed(
  admin: APIRequestContext,
  later: (undo: () => Promise<void>) => void,
): Promise<{ channel: string; about: (key: string) => Promise<Mail[]>; mails: () => Promise<Mail[]> }> {
  const { host, port, ca, mails } = await mailServer();
  const config = { host, port, sender: 'console@alerts.test', tls_ca_pem: ca };
  const { id } = await done(admin, 'POST', channels, { body: { kind: 'smtp', config, credential_id: null, owner_org: null } });
  later(async () => {
    await gone(admin, `${channels}/${id}`);
    await settled();
  });
  later(async () => {
    await done(admin, 'POST', `${mailSettings}/reset`, { body: {} });
  });
  await routed(admin, id, KEY_MADE);
  await settled();
  return { channel: id, about: async (key) => (await mails()).filter((mail) => mail.text.includes(key)), mails };
}

/** A new key that a member of the team holds: the mail about it goes to them. */
const heldKey = (admin: APIRequestContext, name: string): Promise<{ id: string; secret: string }> =>
  makeKey(admin, name, { owner: { user_id: people().member.user_id } });

/** Saves the event of a new key on the page. */
async function savesEvent(section: Locator, enabled: boolean, more: { template?: string; org_id?: string } = {}): Promise<Written> {
  const form = formOf(section, 'save');
  await fieldOf(form, 'event').selectOption('key_created');
  await fieldOf(form, 'enabled').setChecked(enabled);
  for (const [name, value] of Object.entries(more)) await fieldOf(form, name).fill(value);
  return wrote(section.page(), mailSettings, () => press(form, 'save'));
}

const OF_ALL = { event: 'key_created', org_id: null };

proves(MAILS, 'the_owner_of_a_new_key_is_mailed_unless_the_event_is_switched_off', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const { channel, about: mailsOf } = await mailed(admin, later);
    const first = await heldKey(admin, 'mail-first');
    await expect.poll(() => mailsOf(first.id), NEXT_ALERT).toHaveLength(1);
    const [mail] = await mailsOf(first.id);
    expect(mail?.from).toContain('console@alerts.test');
    expect(mail?.to).toEqual([expect.stringContaining(people().member.email)]);
    expect(mail?.text).toContain('Subject: LiteLLM: Virtual Key Created');
    expect(mail?.text).toContain(`Key id: ${first.id}`);
    expect(mail?.text).not.toContain(first.secret);

    await signIn(page, people().admin);
    let section = await opened(page, MAILS);
    const off = await savesEvent(section, false);
    expect([off.status, off.sent]).toEqual([200, { event: 'key_created', enabled: false }]);
    expect(await row('email_event_settings', OF_ALL)).toMatchObject({ enabled: false, template: null });
    expect(await audited('email_event_setting.update', 'key_created')).not.toEqual([]);
    section = await opened(page, MAILS);
    await expect(lineOf(section, 'key_created').getByRole('cell', { name: text('kit.no'), exact: true })).toBeVisible();

    const silent = await heldKey(admin, 'mail-silent');
    const passed = () => rows('alert_deliveries', { channel_id: uuid(channel), result: 'email_event_disabled' });
    await expect.poll(passed, NEXT_ALERT).toHaveLength(1);
    expect((await passed())[0]).toMatchObject({ alert_type: KEY_MADE, recipient_sha256: null });

    const reset = await wrote(page, `${mailSettings}/reset`, () => press(formOf(section, 'reset'), 'reset'));
    expect([reset.status, reset.sent]).toEqual([204, {}]);
    expect(await rows('email_event_settings', { org_id: null })).toEqual([]);
    const again = await heldKey(admin, 'mail-again');
    await expect.poll(() => mailsOf(again.id), NEXT_ALERT).toHaveLength(1);
    expect(await mailsOf(silent.id)).toEqual([]);
  });
});

proves(MAILS, 'a_template_is_kept_with_its_event', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const { channel, about: mailsOf } = await mailed(admin, later);
    await signIn(page, people().admin);
    let section = await opened(page, MAILS);
    const made = await savesEvent(section, true, { template: 'house-style' });
    expect([made.status, made.sent]).toEqual([200, { event: 'key_created', enabled: true, template: 'house-style' }]);
    expect(await row('email_event_settings', OF_ALL)).toMatchObject({ enabled: true, template: 'house-style' });
    expect((await done(admin, 'GET', mailSettings)).data).toEqual([made.sent]);
    section = await opened(page, MAILS);
    await expect(lineOf(section, 'key_created')).toContainText('house-style');

    const key = await heldKey(admin, 'mail-styled');
    await expect.poll(() => mailsOf(key.id), NEXT_ALERT).toHaveLength(1);
    // The log of what was sent has the outcome of the channel beside the mail, which alone has a recipient.
    const sent = async () => (await rows('alert_deliveries', { channel_id: uuid(channel) })).filter((one) => one['recipient_sha256'] !== null);
    await expect.poll(sent).toHaveLength(1);
    const [delivery] = await sent();
    await lacking('D41', /Received: +"key_created"/, async () => expect(delivery?.['template']).toBe('house-style'));

    await unchanged('email_event_settings', {}, async () => {
      const refusal = await savesEvent(section, true, { template: 'No Such!' });
      expect([refusal.status, refusal.body.error.code]).toEqual([422, 'invalid_template']);
      await expect(formOf(section, 'save').getByRole('alert')).toContainText('invalid_template');
      await refused(admin, 'PATCH', mailSettings, 422, 'unknown_email_event', { body: { event: 'no_such_event', enabled: true } });
    });

    section = await opened(page, MAILS);
    expect((await savesEvent(section, false)).status).toBe(200);
    const kept = await row('email_event_settings', OF_ALL);
    expect(kept['enabled']).toBe(false);
    await lacking('D177', /Received: +null/, async () => expect(kept['template']).toBe('house-style'));
  });
});

proves(MAILS, 'an_organization_switches_an_event_off_for_itself_alone', async (page) => {
  test.setTimeout(150_000);
  const { org_admin, other_org, dual } = people();
  const { org_id } = org_admin;
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const { about: mailsOf } = await mailed(admin, later);
    later(async () => {
      await done(admin, 'POST', `${mailSettings}/reset`, { body: { org_id } });
    });
    await signIn(page, people().admin);
    let section = await opened(page, MAILS);
    const off = await savesEvent(section, false, { org_id });
    expect([off.status, off.sent]).toEqual([200, { event: 'key_created', enabled: false, org_id }]);
    expect(await rows('email_event_settings', {})).toEqual([
      { event: 'key_created', org_id: uuid(org_id), enabled: false, template: null },
    ]);
    // The list is of the whole gateway, which has none of its own, until it is narrowed to the organization.
    section = await opened(page, MAILS);
    await expect(section.getByRole('table')).toBeVisible();
    await expect(lineOf(section, 'key_created')).toHaveCount(0);
    await filterBy(section, 'org_id', org_id);
    await expect(lineOf(section, 'key_created')).toHaveCount(1);
    expect((await done(admin, 'GET', `${mailSettings}?org_id=${other_org.org_id}`)).data).toEqual([]);

    const own = await heldKey(admin, 'mail-own');
    const theirs = await makeKey(admin, 'mail-theirs', { team_id: other_org.team_id, owner: { user_id: dual.user_id } });
    await expect.poll(() => mailsOf(theirs.id), NEXT_ALERT).toHaveLength(1);
    expect((await mailsOf(theirs.id))[0]?.to).toEqual([expect.stringContaining(dual.email)]);
    expect(await mailsOf(own.id)).toHaveLength(0);
  });
});

proves(MAILS, 'each_role_has_the_mail_settings_of_its_own_scope', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, other_org } = people();
  const { org_id } = org_admin;
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    later(async () => {
      await done(admin, 'POST', `${mailSettings}/reset`, { body: { org_id } });
    });
    await signIn(page, org_admin);
    const section = await opened(page, MAILS);
    const made = await savesEvent(section, false);
    expect([made.status, made.sent]).toEqual([200, { event: 'key_created', enabled: false, org_id }]);
    await opened(page, MAILS);
    await expect(lineOf(section, 'key_created')).toHaveCount(1);

    const own = `${mailSettings}?org_id=${org_id}`;
    const setting = { event: 'key_created', enabled: true };
    await unchanged('email_event_settings', {}, async () => {
      const writes = async (as: APIRequestContext, org: string | undefined) => {
        await refused(as, 'PATCH', mailSettings, 403, 'forbidden', { body: { ...setting, org_id: org } });
        await refused(as, 'POST', `${mailSettings}/reset`, 403, 'forbidden', { body: { org_id: org } });
      };
      await each(['org_admin'], async (as) => {
        expect((await done(as, 'GET', own)).data).toEqual([{ event: 'key_created', enabled: false, template: null }]);
        for (const org of [undefined, other_org.org_id]) {
          await shut(as, 'GET', org === undefined ? mailSettings : `${mailSettings}?org_id=${org}`);
          await writes(as, org);
        }
      });
      await each(['platform_viewer'], async (as) => {
        expect((await done(as, 'GET', own)).data).toHaveLength(1);
        for (const org of [undefined, org_id]) await writes(as, org);
      });
      await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
        for (const path of [mailSettings, own]) await shut(as, 'GET', path);
        for (const org of [undefined, org_id]) await writes(as, org);
      });
    });

    await become(page, people().platform_viewer);
    await opened(page, MAILS);
    await filterBy(section, 'org_id', org_id);
    await expect(lineOf(section, 'key_created')).toHaveCount(1);
    for (const action of ['save', 'reset']) await expect(formOf(section, action)).toHaveCount(0);

    await become(page, people().team_admin);
    const answered = page.waitForResponse((reply) => new URL(reply.url()).pathname === mailSettings);
    await opened(page, MAILS);
    await answered;
    await expect(section.getByRole('status')).toHaveCount(0);
    for (const action of ['save', 'reset']) await expect(formOf(section, action)).toHaveCount(0);
    await lacking('D70', /not_found/, async () => expect(await section.getByRole('alert').allInnerTexts()).toEqual([]));

    await become(page, org_admin);
    await opened(page, MAILS);
    const reset = await wrote(page, `${mailSettings}/reset`, () => press(formOf(section, 'reset'), 'reset'));
    expect([reset.status, reset.sent]).toEqual([204, { org_id }]);
    expect(await rows('email_event_settings', { org_id: uuid(org_id) })).toEqual([]);
  });
});

proves(CHANNELS, 'a_teams_channel_never_shows_its_address_and_takes_its_routes_with_it', async (page) => {
  const admin = await sessionOf(people().admin);
  const hidden = randomUUID();
  await tidied(async (later) => {
    const credential = await done(admin, 'POST', '/admin/v1/credentials', {
      body: {
        owner_org_id: null,
        name: 'channel-address',
        kind: 'webhook_url',
        payload: { url: `https://teams.invalid/webhook/${hidden}` },
        allowed_origins: ['https://teams.invalid'],
      },
    });
    later(() => gone(admin, `/admin/v1/credentials/${credential.id}`));
    await signIn(page, people().admin);
    let section = await opened(page, CHANNELS);
    const body = { kind: 'teams', config: {}, credential_id: credential.id, owner_org: null };
    const made = await creates(section, channels, body);
    expect([made.status, made.sent]).toEqual([201, body]);
    const id: string = made.body.id;
    const path = `${channels}/${id}`;
    later(() => gone(admin, path));
    expect(made.body).toEqual({ ...body, id, active: true });
    expect(await row('alert_channels', { id: uuid(id) })).toEqual({
      id: uuid(id), kind: 'teams', owner_org: null, config: {}, credential_id: uuid(credential.id), status: 'active',
    });
    expect(await listed(admin, channels)).toEqual(idsOf(await rows('alert_channels')));

    section = await opened(page, CHANNELS);
    const details = await openRow(section, id);
    await expect(details).toContainText(/teams/i);
    await expect(page.locator('body')).not.toContainText(hidden);
    for (const one of [path, channels]) expect(JSON.stringify(await done(admin, 'GET', one))).not.toContain(hidden);
    expect(await audited('alert_channel.create', id)).toHaveLength(1);
    expect(JSON.stringify(await rows('audit_log'))).not.toContain(hidden);
    await lacking('D89', /element\(s\) not found/, () => expect(formOf(details, 'save')).toBeVisible({ timeout: 3_000 }));

    // The address is not taken away from under the channel.
    const withdrawn = await send(admin, 'DELETE', `/admin/v1/credentials/${credential.id}`);
    expect(await rows('credentials', { id: uuid(credential.id) })).toHaveLength(1);
    expect(withdrawn.status).toBe(409);

    await routed(admin, id, 'team_deleted');
    expect(await rows('alert_routes', { channel_id: uuid(id) })).toHaveLength(1);
    section = await opened(page, CHANNELS);
    expect((await wrote(page, path, () => act(section, 'delete', id))).status).toBe(204);
    for (const [table, holding] of [['alert_channels', { id: uuid(id) }], ['alert_routes', { channel_id: uuid(id) }]] as const) {
      expect(await rows(table, holding), table).toEqual([]);
    }
    await refused(admin, 'GET', path, 404, 'not_found');
    await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);
  });
});

proves(CHANNELS, 'a_channel_that_is_made_here_is_sent_alerts_until_it_is_deleted', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const [sink, beside] = [await standIn({ json: {} }), await standIn({ json: {} })];
  await tidied(async (later) => {
    const control = await channelTo(admin, beside);
    later(() => gone(admin, `${channels}/${control}`));
    await routed(admin, control, KEY_MADE);

    await signIn(page, people().admin);
    let section = await opened(page, CHANNELS);
    const body = { kind: 'webhook', config: { endpoint: `${sink.url}/alerts` }, credential_id: null, owner_org: null };
    const made = await creates(section, channels, body);
    expect([made.status, made.sent]).toEqual([201, body]);
    const id: string = made.body.id;
    later(() => gone(admin, `${channels}/${id}`));
    await routed(admin, id, KEY_MADE);
    const during = await announced(admin, 'channel-during');
    await expect.poll(() => about(sink, during), NEXT_ALERT).toHaveLength(1);
    expect(await about(sink, during)).toMatchObject([{ alert_type: KEY_MADE, count: 1 }]);
    const [call] = (await sink.asked()) as [Asked, ...Asked[]];
    expect([call.method, call.path]).toEqual(['POST', '/alerts']);

    section = await opened(page, CHANNELS);
    expect((await wrote(page, `${channels}/${id}`, () => act(section, 'delete', id))).status).toBe(204);
    // By the time the one beside it has the later alert, the one that is gone would have had the earlier.
    const missed = await announced(admin, 'channel-missed');
    const after = await announced(admin, 'channel-after');
    await expect.poll(() => about(beside, after), NEXT_ALERT).toHaveLength(1);
    expect(await about(beside, missed)).toHaveLength(1);
    expect(await told(sink)).toHaveLength(1);
  });
});

proves(CHANNELS, 'a_channel_that_could_send_nothing_is_not_made', async (page) => {
  const { org_id } = people().org_admin;
  const admin = await sessionOf(people().admin);
  await unchanged('alert_channels', {}, async () => {
    await signIn(page, people().admin);
    const section = await opened(page, CHANNELS);
    const teams = { kind: 'teams', config: {}, credential_id: null, owner_org: null };
    const refusal = await creates(section, channels, teams);
    expect([refusal.status, refusal.body.error.code]).toEqual([422, 'webhook_url_credential_required']);
    await expect(section.getByRole('alert')).toContainText('webhook_url_credential_required');

    const asks = (status: number, code: string, change: Row) =>
      refused(admin, 'POST', channels, status, code, { body: { ...teams, ...change } });
    await asks(422, 'invalid_config', { config: { channel: 'ops' } });
    await asks(422, 'inline_secret', { config: { api_key: randomUUID() } });
    await asks(422, 'smtp_channel_must_be_platform_level', { kind: 'smtp', owner_org: org_id });
    await asks(400, 'invalid_request', { kind: 'no_such_kind' });
  });
});

proves(CHANNELS, 'an_organization_has_only_its_own_channels', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const keeps = (id: string): string => {
      later(() => gone(admin, `${channels}/${id}`));
      return id;
    };
    const platform = keeps(await channelTo(admin, await standIn({ json: {} })));
    const foreign = keeps(await channelOf(admin, other_org.org_id));
    await signIn(page, org_admin);
    let section = await opened(page, CHANNELS);
    const body = {
      kind: 'webhook', config: { endpoint: 'https://alerts.invalid/hook' }, credential_id: null, owner_org: org_admin.org_id,
    };
    const made = await creates(section, channels, body);
    expect(made.status).toBe(201);
    const own = keeps(made.body.id);
    section = await opened(page, CHANNELS);
    await turnToRow(section, own);
    for (const id of [platform, foreign]) await expect(rowButton(section, text('actions.details'), id)).toHaveCount(0);

    await unchanged('alert_channels', {}, async () => {
      await each(['admin', 'platform_viewer'], async (as) => {
        expect(await listed(as, channels)).toEqual([platform, foreign, own].sort());
      });
      await each(['org_admin'], async (as) => {
        expect(await listed(as, channels)).toEqual([own]);
        for (const owner_org of [null, other_org.org_id]) await refused(as, 'POST', channels, 403, 'forbidden', { body: { ...body, owner_org } });
        for (const id of [platform, foreign]) {
          for (const method of ['GET', 'DELETE']) await shut(as, method, `${channels}/${id}`);
        }
      });
      await each(['platform_viewer'], async (as) => {
        expect((await done(as, 'GET', `${channels}/${own}`)).id).toBe(own);
        await refused(as, 'POST', channels, 403, 'forbidden', { body });
        await refused(as, 'DELETE', `${channels}/${own}`, 403, 'forbidden');
      });
      await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
        await refused(as, 'POST', channels, 403, 'forbidden', { body });
        for (const method of ['GET', 'DELETE']) await shut(as, method, `${channels}/${own}`);
      });
      await each(['team_admin'], async (as) => expect(await listed(as, channels)).toEqual([]));
    });

    await become(page, people().platform_viewer);
    section = await opened(page, CHANNELS);
    await turnToRow(section, own);
    await expect(rowButton(section, text('kit.actions'), own)).toHaveCount(0);
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true }).filter({ visible: true })).toHaveCount(0);
  });
});

/** Has the page test the channel `id`. */
async function triesChannel(section: Locator, id: string): Promise<Written> {
  const form = formOf(section, 'test');
  await form.getByLabel(text('objects.alert_channel'), { exact: true }).fill(id);
  return wrote(section.page(), `${channels}/${id}/test`, () => press(form, 'test'));
}

/** How each test of the channel `id` ended, in their order. */
const triedSoFar = async (id: string): Promise<unknown[]> => {
  const tests = await audited('alert_channel.test', id);
  return tests
    .sort((a, b) => Date.parse(String(a['at'])) - Date.parse(String(b['at'])))
    .map(({ details }) => (details as { result: unknown }).result);
};

proves(TRIALS, 'a_test_tells_the_channel_once_and_shows_what_came_of_it', async (page) => {
  const admin = await sessionOf(people().admin);
  const sink = await standIn({ json: {} }, { status: 500, json: {} });
  await tidied(async (later) => {
    const id = await channelTo(admin, sink);
    later(() => gone(admin, `${channels}/${id}`));
    await signIn(page, people().admin);
    const section = await opened(page, TRIALS);
    const first = await triesChannel(section, id);
    expect([first.status, first.body]).toEqual([200, { delivered: true, result: 'delivered' }]);
    const shown = formOf(section, 'test').locator('dd');
    await expect(shown).toHaveText([text('kit.yes'), 'delivered']);
    const sent = await told(sink);
    expect(sent).toMatchObject([{ alert_type: 'ops_alert_channel_down', level: 'low', title: '[TEST] alert channel test', count: 1 }]);
    expect(sent[0]?.event_message).toContain('This is a test alert sent by an administrator.');
    expect(sent[0]?.dedup_key).toContain(id);

    // The channel answers with a failure from here on, which is not tried again.
    const second = await triesChannel(section, id);
    expect([second.status, second.body]).toEqual([200, { delivered: false, result: 'failed' }]);
    await expect(shown).toHaveText([text('kit.no'), 'failed']);
    expect(await told(sink)).toHaveLength(2);
    expect(await triedSoFar(id)).toEqual(['delivered', 'failed']);
    // A test is no alert of the channel.
    expect(await rows('alert_deliveries', { channel_id: uuid(id) })).toEqual([]);
  });
});

proves(TRIALS, 'a_channel_is_tested_three_times_in_a_row_and_no_more', async (page) => {
  const admin = await sessionOf(people().admin);
  const [sink, beside] = [await standIn({ json: {} }), await standIn({ json: {} })];
  await tidied(async (later) => {
    const [id, other] = [await channelTo(admin, sink), await channelTo(admin, beside)];
    for (const one of [id, other]) later(() => gone(admin, `${channels}/${one}`));
    await signIn(page, people().admin);
    const section = await opened(page, TRIALS);
    for (let n = 0; n < 3; n += 1) expect((await triesChannel(section, id)).body).toEqual({ delivered: true, result: 'delivered' });
    const fourth = await triesChannel(section, id);
    expect([fourth.status, fourth.body.error.code]).toEqual([429, 'rate_limited']);
    const failure = section.getByRole('alert');
    await expect(failure).toBeVisible();
    await expect(failure).toContainText(/in \d+ seconds/);
    // What the third test came to is not what the fourth did.
    await lacking('D210', /Received: +2/, () => expect(formOf(section, 'test').locator('dd')).toHaveCount(0, { timeout: 3_000 }));
    expect(await told(sink)).toHaveLength(3);
    expect(await triedSoFar(id)).toEqual(['delivered', 'delivered', 'delivered', 'rate_limited']);
    // Each channel is counted by itself.
    expect((await triesChannel(section, other)).body).toEqual({ delivered: true, result: 'delivered' });
    expect(await told(beside)).toHaveLength(1);
  });
});

proves(TRIALS, 'a_mail_channel_that_works_is_tested_too', async (page) => {
  const admin = await sessionOf(people().admin);
  await tidied(async (later) => {
    const { channel, about: mailsOf, mails } = await mailed(admin, later);
    const key = await heldKey(admin, 'trial-mail');
    await expect.poll(() => mailsOf(key.id), NEXT_ALERT).toHaveLength(1);
    const before = (await mails()).length;
    await signIn(page, people().admin);
    const tried = await triesChannel(await opened(page, TRIALS), channel);
    expect(tried.status).toBe(200);
    expect(await triedSoFar(channel)).toEqual([tried.body.result]);
    expect(tried.body.result).toBe('delivered');
    // Whoever asked for the test is the one it is mailed to.
    const came = (await mails()).slice(before);
    expect(came.map(({ to }) => to)).toEqual([[expect.stringContaining(people().admin.email)]]);
  });
});

proves(TRIALS, 'only_who_may_change_a_channel_tests_it', async (page) => {
  test.setTimeout(120_000);
  const { org_admin, other_org } = people();
  const admin = await sessionOf(people().admin);
  const sink = await standIn({ json: {} });
  await tidied(async (later) => {
    const keeps = (id: string): string => {
      later(() => gone(admin, `${channels}/${id}`));
      return id;
    };
    const platform = keeps(await channelTo(admin, sink));
    const foreign = keeps(await channelOf(admin, other_org.org_id));
    const own = keeps(await channelOf(admin, org_admin.org_id));

    await signIn(page, org_admin);
    const section = await opened(page, TRIALS);
    // Nothing is at the address of this channel, which its test says.
    const tried = await triesChannel(section, own);
    expect([tried.status, tried.body]).toEqual([200, { delivered: false, result: 'failed' }]);
    for (const id of [platform, foreign]) {
      const refusal = await triesChannel(section, id);
      expect([refusal.status, refusal.body.error.code]).toEqual([404, 'not_found']);
      await expect(section.getByRole('alert')).toContainText(refusal.body.error.code);
    }

    const asks = (as: APIRequestContext, id: string, status: number, code: string) =>
      refused(as, 'POST', `${channels}/${id}/test`, status, code);
    await asks(admin, '01J00000000000000000000000', 404, 'not_found');
    await each(['platform_viewer'], async (as) => {
      for (const id of [platform, own]) await asks(as, id, 403, 'forbidden');
    });
    await each(['team_admin', 'member', 'viewer', 'billing_admin'], async (as) => {
      for (const id of [platform, own]) await shut(as, 'POST', `${channels}/${id}/test`);
    });
    expect(await sink.asked()).toEqual([]);
    expect([await triedSoFar(platform), await triedSoFar(foreign), await triedSoFar(own)]).toEqual([[], [], ['failed']]);

    // The section is made of the form alone, so it is there for nobody else.
    for (const who of [people().platform_viewer, people().team_admin]) {
      await become(page, who);
      await opened(page, CHANNELS);
      const link = directoryOf(page).getByRole('link', { name: text('pages.logging-and-alerts.service_connectivity_test'), exact: true });
      await expect(link).toHaveCount(0);
    }
  });
});
