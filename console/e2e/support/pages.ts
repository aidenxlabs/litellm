import { readFileSync } from 'node:fs';

import { expect, test } from '@playwright/test';
import type { Locator, Page, Request } from '@playwright/test';

import { placeOf } from '../../src/test/places';
import { lacking } from './desk';
import type { Reply } from './desk';
import { consoleUrl, seed } from './gateway';
import type { Credentials } from './gateway';
import { accountButton, become, openMenu, signIn } from './login';

/** One page of `console/pages.json`, the registry the console itself is built from. */
export interface PageEntry {
  id: string;
  path: string;
  group: 'top' | 'dashboard';
  requires: string[];
  functions: string[];
}

const consoleRoot = new URL('../../', import.meta.url);

function readJson(relative: string): unknown {
  return JSON.parse(readFileSync(new URL(relative, consoleRoot), 'utf8'));
}

export const registry: readonly PageEntry[] = (readJson('pages.json') as { pages: PageEntry[] }).pages;

const texts = readJson('src/i18n/locales/en.json') as Record<string, string>;

/** The English text the console shows for `key`; a key that does not exist fails the case. */
export function text(key: string): string {
  const found = texts[key];
  if (found === undefined) throw new Error(`the console has no text ${key}`);
  return found;
}

/** The pages made of declared functions, by the batch whose spec exercises them. Pages with a
 * component of their own (chat, playground, change-password, the flag pages), the sign-in and
 * onboarding flows and the MCP callback (it needs a code from the provider) are not in a batch:
 * they have specs of their own. */
export const batches: Readonly<Record<string, readonly string[]>> = {
  top: [
    'chat-api-keys',
    'chat-usage',
    'chat-integrations',
    'chat-logs',
    'chat-credentials',
    'connect',
    'model_hub',
    'model_hub_table',
  ],
  tenancy: [
    'api-keys',
    'access-groups',
    'budgets',
    'organizations',
    'projects',
    'tag-management',
    'teams',
    'users',
  ],
  admin_panel: ['admin-panel'],
  models: [
    'models-and-endpoints',
    'router-settings',
    'cost-tracking',
    'caching',
    'api-reference',
    'transform-request',
  ],
  usage: [
    'home',
    'usage',
    'model-insights',
    'logs',
    'cost-optimization',
    'guardrails-monitor',
    'tool-policies',
    'lens',
  ],
  integrations: ['logging-and-alerts', 'guardrails', 'policies', 'prompts', 'mcp-servers', 'vector-stores'],
  platform: ['agents', 'memory', 'skills', 'workflows', 'search-tools', 'model-hub-table', 'ui-theme'],
};

export function entriesOf(ids: readonly string[]): PageEntry[] {
  return ids.map((id) => {
    const entry = registry.find((page) => page.id === id);
    if (entry === undefined) throw new Error(`pages.json has no page ${id}`);
    return entry;
  });
}

/** Every page of every batch. */
export const batchedEntries: readonly PageEntry[] = entriesOf(Object.values(batches).flat());

/** What the gateway says the signed-in caller may do: the console shows exactly this. */
export interface Caller {
  permissions: ReadonlySet<string>;
  /** Whether they have a role of the whole gateway. */
  platform: boolean;
}

export async function callerOf(page: Page): Promise<Caller> {
  const reply = await page.request.get(`${seed().base_url}/admin/v1/me`);
  expect(reply.status()).toBe(200);
  const me = (await reply.json()) as { permissions?: string[]; grants: { scope: { type: string } }[] };
  return {
    permissions: new Set(me.permissions ?? []),
    platform: me.grants.some(({ scope }) => scope.type === 'platform'),
  };
}

export const mayOpen = (entry: PageEntry, caller: Caller): boolean =>
  entry.requires.every((permission) => caller.permissions.has(permission));

export async function open(page: Page, entry: PageEntry): Promise<void> {
  await page.goto(consoleUrl(entry.path));
  await expect(page.getByRole('main')).toBeVisible();
}

export async function signOut(page: Page): Promise<void> {
  await accountButton(page).click();
  await page.getByRole('button', { name: 'Sign out' }).click();
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
}

/** The directory of a page that shows one section at a time. */
export const directoryOf = (page: Page) => page.getByRole('navigation', { name: text('kit.sections'), exact: true });

/** The section of function `fn` on the page that is open, opened through its directory when the page
 * has one. On a page that is one list, the section is that list. */
export async function openSection(page: Page, id: string, fn: string): Promise<Locator> {
  const [entry] = entriesOf([id]);
  const place = entry === undefined ? undefined : placeOf(entry, fn);
  if (place?.kind === 'control') return page.getByRole(place.role, { name: text(place.name), exact: true });
  if (place?.kind === 'note') return page.getByText(text(place.text), { exact: true });
  if (place !== undefined && place.kind !== 'page' && place.kind !== 'section') {
    return page.getByRole('region', { name: text(`nav.${id}`), exact: true });
  }
  const name = text(`pages.${id}.${fn}`);
  const section = page.getByRole('region', { name, exact: true });
  if (place?.kind === 'section') {
    await directoryOf(page).getByRole('link', { name, exact: true }).click();
    // Until it is there, what is pressed is of the section before it.
    await expect(section.first()).toBeVisible();
  }
  return section;
}

/** Opens the form of a new entry of the list in `section`, or the one of its action `key`; its panel. The
 * leading list of a section offers it beside the title of the page. */
export async function openCreate(section: Locator, key = 'create'): Promise<Locator> {
  const name = text(`actions.${key}`);
  const titled = section.page().locator('.title-actions').getByRole('button', { name, exact: true });
  // A section that is not shown keeps its buttons.
  await titled.or(section.getByRole('button', { name, exact: true })).filter({ visible: true }).first().click();
  return section.getByRole('group', { name, exact: true });
}

/** One of the panels of `section`, by the key of its title. */
export const blockOf = (section: Locator, key: string): Locator =>
  section.getByRole('region', { name: text(`blocks.${key}`), exact: true });

/** The form in `place` that `action` sends. */
export const formOf = (place: Locator, action: string): Locator =>
  place.getByRole('form', { name: text(`actions.${action}`), exact: true });

export const fieldOf = (place: Locator, name: string): Locator =>
  place.getByLabel(text(`fields.${name}`), { exact: true });

export const press = (place: Locator, action: string): Promise<void> =>
  place.getByRole('button', { name: text(`actions.${action}`), exact: true }).click();

/** The form says that what it sent was kept. */
export const saved = (form: Locator): Promise<void> =>
  expect(form.getByRole('status').filter({ hasText: text('kit.saved') })).toBeVisible();

export interface Written {
  readonly sent: unknown;
  readonly status: number;
  readonly body: Reply['body'];
}

/** What `asks` has the page write to `path`, and what the gateway said to it. */
export async function wrote(page: Page, path: string, asks: () => Promise<unknown>): Promise<Written> {
  const [reply] = await Promise.all([
    page.waitForResponse((one) => one.request().method() !== 'GET' && new URL(one.url()).pathname === path),
    asks(),
  ]);
  const said = reply.status() === 204 ? '' : await reply.text();
  return { sent: reply.request().postDataJSON(), status: reply.status(), body: said === '' ? null : JSON.parse(said) };
}

/** The ids of the rows that are on the page of the list in `place`, in their order. */
export const idsIn = (place: Locator): Promise<string[]> =>
  place
    .getByRole('table')
    .getByRole('button', { name: new RegExp(`^${text('actions.details')} `) })
    .evaluateAll((buttons) => buttons.map((button) => button.getAttribute('aria-label')?.split(' ').at(-1) ?? ''));

/** Chooses `value` as the `label` whose parts `section` shows: it shows none before that. */
export async function choose(section: Locator, label: string, value: string): Promise<void> {
  const chooser = section.getByRole('form', { name: text('kit.chooser'), exact: true });
  await chooser.getByLabel(label, { exact: true }).fill(value);
}

/** The buttons of row `id` of the list in `section` whose name starts with `words`. */
export const rowButton = (section: Locator, words: string, id: string): Locator =>
  section.getByRole('button', { name: new RegExp(`^${words} (.* )?${id}$`) });

/** Turns the pages of the list in `section` until the one row `id` is on: a list starts with its oldest. */
export async function turnToRow(section: Locator, id: string): Promise<void> {
  const row = rowButton(section, text('actions.details'), id).first();
  const next = section.getByRole('button', { name: text('kit.nextPage'), exact: true, disabled: false }).first();
  for (;;) {
    await expect(row.or(next).first()).toBeVisible();
    if (await row.isVisible()) return;
    const before = await idsIn(section);
    await next.click();
    await expect
      .poll(async () => {
        const ids = await idsIn(section);
        return ids.length > 0 && ids.join() !== before.join();
      })
      .toBe(true);
  }
}

/** Opens the details of row `id` of the list in `section`; their panel. */
export async function openRow(section: Locator, id: string): Promise<Locator> {
  await turnToRow(section, id);
  await rowButton(section, text('actions.details'), id).click();
  // A request is named by its time.
  const request = text('logs.request_at').replace('{{time}}', '');
  return section.getByRole('group', { name: new RegExp(`^(${text('actions.details')}: |${request})`) });
}

/** Opens the details of row `id` of the list in `section`, and waits until they are read; their panel. Until then
 * it has the name of the row and none of its forms, so only after that is a form that is not there known to be absent. */
export async function openedRow(section: Locator, id: string): Promise<Locator> {
  const panel = await openRow(section, id);
  await expect(panel.getByRole('definition').first()).toBeVisible();
  return panel;
}

/** Has `asks` load a page anew, and waits until it shows what the gateway tells everybody of itself: the title and
 * the form of the page to sign in on are there before that, a banner, a logo and the providers are not. */
export async function configRead(page: Page, asks: () => Promise<unknown>): Promise<void> {
  const answered = page.waitForResponse((reply) => new URL(reply.url()).pathname === '/ui/v1/config' && reply.ok());
  await asks();
  await (await answered).finished();
  await page.waitForLoadState('networkidle');
}

/** The entry of action `key` in the menu of row `id`, opened. */
export async function rowAction(section: Locator, key: string, id: string): Promise<Locator> {
  await turnToRow(section, id);
  await rowButton(section, text('kit.actions'), id).click();
  return section.getByRole('menuitem', { name: new RegExp(`^${text(`actions.${key}`)} (.* )?${id}$`) });
}

/** Presses the action `key` in the menu of row `id`, and says yes where it is asked about. */
export async function act(section: Locator, key: string, id: string, asks = true): Promise<void> {
  await (await rowAction(section, key, id)).click();
  if (asks) await confirm(section.page());
}

export async function confirm(page: Page): Promise<void> {
  await page.getByRole('button', { name: text('dialog.confirm'), exact: true }).click();
}

/** The secret that is shown this once in `place`, and put away. */
export async function secretShown(place: Locator | Page): Promise<string> {
  const notice = place.getByRole('status', { name: 'Secret shown once' });
  await expect(notice).toBeVisible();
  const secret = (await notice.locator('code').textContent()) ?? '';
  expect(secret.length).toBeGreaterThan(8);
  await notice.getByRole('button', { name: 'I have copied it' }).click();
  await expect(notice).toBeHidden();
  return secret;
}

/** Adds `names`, which the gateway lists, to the entries of the field `label`. */
export async function addNames(form: Locator, label: string, ...names: string[]): Promise<void> {
  for (const name of names) {
    await form.getByRole('combobox', { name: label, exact: true }).fill(name);
    await form.page().getByRole('option', { name, exact: true }).click();
    const added = form.getByRole('list', { name: text('kit.entriesOf').replace('{{name}}', label), exact: true });
    await expect(added.getByRole('button', { name: `Remove ${name}`, exact: true })).toBeVisible();
  }
}

/** Narrows the list in `section` by its filter `name`: to one of a few values, or to a whole id. */
export async function filterBy(section: Locator, name: string, value: string): Promise<void> {
  const bar = section.getByRole('search');
  const label = text(`fields.${name}`);
  await bar.getByRole('button', { name: new RegExp(`^${label}(: .*)?$`) }).click();
  const option = texts[`options.${name}.${value}`];
  if (option !== undefined) await bar.getByRole('menuitemradio', { name: option, exact: true }).click();
  else await bar.getByLabel(label, { exact: true }).fill(value);
}

/** Looks for `words` in the list in `section`. */
export async function searchFor(section: Locator, words: string): Promise<void> {
  const field = section.getByRole('search').getByLabel(text('fields.q'), { exact: true });
  await field.fill(words);
  await field.press('Enter');
}

/** The ids of every row of the list in `section`, page after page, once `asks` has it read from `path`.
 * Each page shows what the gateway answered it with. */
export async function everyRow(section: Locator, path: string, asks: () => Promise<unknown>): Promise<string[]> {
  const read = async (press: () => Promise<unknown>) => {
    const answered = section.page().waitForResponse((reply) => reply.request().method() === 'GET' && new URL(reply.url()).pathname === path);
    await press();
    const { items } = (await (await answered).json()) as { items: { id: string }[] };
    const ids = items.map(({ id }) => id);
    await expect.poll(() => idsIn(section)).toEqual(ids);
    return ids;
  };
  // The list as it was opened has been answered: what is waited for is what `asks` brings.
  await expect(section.getByRole('row').first()).toBeVisible();
  const ids = await read(asks);
  const next = section.getByRole('button', { name: text('kit.nextPage'), exact: true });
  while ((await next.count()) > 0 && (await next.isEnabled())) ids.push(...(await read(() => next.click())));
  return ids;
}

/** One value a page shows, as it is written there. */
export interface Cell {
  row: string[];
  column: string;
  value: string;
}

/** What stands in `place`, on one line. */
const written = async (place: Locator): Promise<string> => (await place.innerText()).replace(/\s+/g, ' ').trim();

/** The cells of `table` by the heads of their columns; a row is told by its cells under `key`, or
 * without any by the id the button of its details ends with. What a table says when it has no rows is
 * a cell too. */
export async function tableFigures(table: Locator, key: readonly string[]): Promise<Cell[]> {
  const heads: string[] = [];
  for (const head of await table.getByRole('columnheader').all()) heads.push(await written(head));
  const missing = heads.length === 0 ? [] : key.filter((name) => !heads.includes(name));
  if (missing.length > 0) throw new Error(`no column ${missing.join(', ')} in ${heads.join(', ')}`);
  const cells: Cell[] = [];
  for (const row of await table.locator('tbody tr, tfoot tr').all()) {
    const values: string[] = [];
    for (const cell of await row.locator('td, th').all()) values.push(await written(cell));
    if (values.length !== heads.length) {
      cells.push({ row: [], column: '', value: values.join(' ') });
      continue;
    }
    const opens = row.getByRole('button', { name: new RegExp(`^${text('actions.details')} `) });
    const at = key.map((name) => values[heads.indexOf(name)] ?? '');
    if (key.length === 0 && (await opens.count()) > 0) at.push((await opens.first().getAttribute('aria-label'))?.split(' ').at(-1) ?? '');
    heads.forEach((column, n) => {
      if (!key.includes(column)) cells.push({ row: at, column, value: values[n] ?? '' });
    });
  }
  return cells;
}

/** The plain values in `value`, each with the way to it behind `name`. */
function leaves(name: string, value: unknown): Cell[] {
  if (typeof value !== 'object' || value === null) return [{ row: [], column: name, value: String(value) }];
  return Object.entries(value).flatMap(([field, held]) => leaves(`${name}/${field}`, held));
}

/** The pairs of the lists of terms within `place`; a document in one of them is read value by value. */
export async function cardFigures(place: Locator): Promise<Cell[]> {
  const cells: Cell[] = [];
  for (const pair of await place.locator('dl > div, dl:not(:has(> div))').all()) {
    const [names, values] = [await pair.locator('dt').all(), await pair.locator('dd').all()];
    for (const [n, name] of names.entries()) {
      const value = values[n];
      if (value === undefined) continue;
      // The figure of a card stands out from what is said about it.
      const [column, whole] = [await written(name), await written(value)];
      const figure = value.locator('strong');
      const told = (await figure.count()) === 1 ? await written(figure) : whole;
      if (/^[[{]/.test(told)) {
        cells.push(...leaves(column, JSON.parse(told)));
        continue;
      }
      cells.push({ row: [], column, value: told });
      if (told !== whole) cells.push({ row: [], column: `${column}: note`, value: whole.slice(told.length).trim() });
    }
  }
  return cells;
}

/** The signed-in principals of the seeded gateway that have somewhere to land: the platform
 * administrator, the administrator of an organization and a plain member. */
export function callers(): { name: string; credentials: Credentials }[] {
  const seeded = seed();
  return [
    { name: 'admin', credentials: seeded.admin },
    { name: 'org_admin', credentials: seeded.org_admin },
    { name: 'member', credentials: seeded.member },
  ];
}

/** The two states of a page for one caller (OD-9): permitted (its heading and every declared
 * function) and refused (the permission notice, no heading, no navigation entry). */
export async function expectOutcome(page: Page, entry: PageEntry, caller: Caller): Promise<void> {
  await open(page, entry);
  const label = text(`nav.${entry.id}`);
  const permitted = mayOpen(entry, caller);
  if (permitted) {
    await expect(page.getByRole('heading', { level: 1, name: label, exact: true })).toBeVisible();
    for (const name of entry.functions) {
      const place = placeOf(entry, name);
      // What the gateway refuses the caller has no tab: which that is, pageRegistry.test.tsx says for each role.
      const tab = directoryOf(page).getByRole('link', { name: text(`pages.${entry.id}.${name}`), exact: true });
      if (place.kind === 'section' && !caller.platform && (await tab.count()) === 0) continue;
      const section = await openSection(page, entry.id, name);
      if (place.kind === 'button' || place.kind === 'link') {
        // Both of a page of keys write keys; they are beside the title of the page.
        const button = page.locator('.title-actions').getByRole(place.kind, { name: text(`actions.${place.action}`), exact: true });
        await expect(button, `${entry.id}: ${name}`).toHaveCount(caller.permissions.has('keys:write') ? 1 : 0);
        continue;
      }
      // What a row has is opened by the cases of the page: here there may be no row.
      const sign =
        place.kind === 'list' || place.kind === 'row' ? section.getByRole('table') : section.getByRole('heading', { level: 2 });
      await expect(sign.first(), `${entry.id}: ${name}`).toBeVisible();
    }
  } else {
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') })).toBeVisible();
    await expect(page.getByRole('heading', { level: 1, name: label, exact: true })).toHaveCount(0);
  }
  if (entry.group === 'dashboard') {
    const menu = await openMenu(page);
    await expect(menu.getByRole('button', { name: text('shell.allPages') })).toHaveAttribute('aria-expanded', 'true');
    await expect(menu.getByRole('link').first()).toBeVisible();
    await expect(menu.getByRole('link', { name: label, exact: true })).toHaveCount(permitted ? 1 : 0);
    await menu.getByRole('button', { name: text('shell.closeMenu') }).click();
  }
}

/** Registers the case of one batch: the platform administrator opens every page of the batch and
 * sees its heading and every function it declares (`three_states_for_every_page` walks the
 * other callers over the same pages). */
export function definePageBatch(batch: string): void {
  const ids = batches[batch];
  if (ids === undefined) throw new Error(`no batch ${batch}`);
  const entries = entriesOf(ids);
  test(`${batch}_pages_show_every_declared_function_to_the_platform_administrator`, async ({ page }) => {
    test.setTimeout(300_000);
    await signIn(page, seed().admin);
    const caller = await callerOf(page);
    for (const entry of entries) await expectOutcome(page, entry, caller);
  });
}

/** Nobody changed what was refused here: the reason that is shown has to be another one. */
export async function saysWhy(place: Locator): Promise<void> {
  await expect(place.getByRole('alert').first()).toBeVisible();
  await lacking('D55', /Received: +[1-9]/, () =>
    expect(place.getByRole('alert').filter({ hasText: text('shell.conflict') })).toHaveCount(0, { timeout: 3_000 }),
  );
}

/** What the list in `place` has of row `id`, by the heads of its columns. */
export async function saysOf(place: Locator, id: string): Promise<Record<string, string>> {
  await turnToRow(place, id);
  const cells = await tableFigures(place.getByRole('table'), []);
  return Object.fromEntries(cells.filter(({ row: at }) => at[0] === id).map(({ column, value }) => [column, value]));
}

/** Section `fn` of page `id`, opened afresh. */
export async function openFresh(page: Page, id: string, fn: string): Promise<Locator> {
  await page.goto(consoleUrl(`/${id}`));
  return openSection(page, id, fn);
}

/** Every request to `path` the page sends while `does` runs. */
export async function sentTo(page: Page, path: string, does: () => Promise<unknown>): Promise<string[]> {
  const sent: string[] = [];
  const note = (request: Request) => {
    if (new URL(request.url()).pathname === path) sent.push(`${request.method()} ${request.url()}`);
  };
  page.on('request', note);
  await does();
  page.off('request', note);
  return sent;
}

/** What the page reads from `path` with `query` once `asks` is done; `undefined` is what it does not ask for. */
export async function asked(
  page: Page,
  path: string,
  query: Readonly<Record<string, string | undefined>>,
  asks: () => Promise<unknown>,
): Promise<{ query: Record<string, string>; status: number; body: Reply['body'] }> {
  const answered = page.waitForResponse((reply) => {
    const url = new URL(reply.url());
    return (
      reply.request().method() === 'GET' &&
      url.pathname === path &&
      Object.entries(query).every(([name, value]) => (url.searchParams.get(name) ?? undefined) === value)
    );
  });
  await asks();
  const reply = await answered;
  return { query: Object.fromEntries(new URL(reply.url()).searchParams), status: reply.status(), body: await reply.json() };
}

/** Sets the time range of the list in `place`. */
export async function dates(place: Locator, from: string, to: string): Promise<void> {
  await place.getByLabel(text('kit.window'), { exact: true }).selectOption('dates');
  await fieldOf(place, 'from').fill(from);
  await fieldOf(place, 'to').fill(to);
  await press(place, 'apply_window');
}

/** The cells under `column` of `table`, row by row. */
export const under = async (table: Locator, column: string): Promise<string[]> =>
  (await tableFigures(table, [])).filter((cell) => cell.column === column).map(({ value }) => value);

/** The line of `id` in the list in `section`. */
export const lineOf = (section: Locator, id: string): Locator =>
  section
    .getByRole('row')
    .filter({ has: section.page().getByRole('button', { name: new RegExp(`^${text('actions.details')} (.* )?${id}$`) }) });

/** The page `id` is in the menu of `reader`, and of none of `others`, who find nothing at its address. */
export async function shutTo(page: Page, id: string, reader: Credentials, ...others: readonly Credentials[]): Promise<void> {
  const entryOf = async (who: Credentials): Promise<Locator> => {
    await become(page, who);
    const menu = await openMenu(page);
    await expect(menu.getByRole('link').first()).toBeVisible();
    return menu.getByRole('link', { name: text(`nav.${id}`), exact: true });
  };
  await expect(await entryOf(reader)).toBeVisible();
  for (const who of others) {
    await expect(await entryOf(who), who.email).toHaveCount(0);
    await page.goto(consoleUrl(`/${id}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), who.email).toBeVisible();
  }
}
