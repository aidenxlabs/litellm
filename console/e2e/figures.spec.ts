import { readFileSync, writeFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';

import { expect, test } from '@playwright/test';
import type { Browser, Locator, Page, Request } from '@playwright/test';

import { placeOf } from '../src/test/places';
import { seed } from './support/gateway';
import type { Credentials } from './support/gateway';
import { openMenu, signIn } from './support/login';
import { cardFigures, entriesOf, open, openRow, openSection, registry, tableFigures, text } from './support/pages';
import type { Cell } from './support/pages';

/** One place where the console shows figures, as `fixtures/console/figures.json` lists it. */
interface View {
  place: string;
  caller: string;
  /** The page, by its name in `pages.json`. */
  page: string;
  /** The function of the page whose section shows them. */
  section?: string;
  /** The row whose details show them, and which of their tabs. */
  row?: string;
  tab?: string;
  /** What is chosen before they are read, a control and its value after the other. */
  choose?: [string, string][];
  /** The buttons that are pressed after that. */
  press?: string[];
  /** What is folded away and is opened and read alone, by what stands on it. */
  unfold?: string;
  /** The group or region they are in, by its name. */
  within?: string;
  /** What is read there: the pairs of its lists of terms, its first table, what `control`
   * offers or stands on, the lines of the file it makes, or whether there is a way in at all. */
  read: 'cards' | 'table' | 'choices' | 'control' | 'file' | 'entry';
  /** The columns that say which row it is. */
  key: string[];
  control?: string;
  timezone?: string;
}

/** A change of one reply on its way to a page, which has to show it. */
interface Tamper {
  /** The place that is read once more. */
  place: string;
  /** The path of the reply and what its query begins with. */
  route: string;
  /** Which of its `items` is changed, and how. */
  row: number;
  change: 'drop_row' | 'repeat_row' | 'change_cost';
  /** What the row costs after a change of its amount. */
  cost: string | null;
}

/** What the Rust harness hands over with the seeded gateway. */
interface Figures {
  /** The file what was read is written to. */
  out: string;
  /** The time the pages take for the present. */
  now: string;
  views: View[];
  tampers: Tamper[];
}

/** What is written there. */
interface Reading {
  /** The cells of every place. */
  places: Record<string, Cell[]>;
  /** Those of the place of every tamper, by its change. */
  tampered: Record<string, Cell[]>;
  /** The paths every page of `pages.json` asked the gateway for. */
  routes: Record<string, string[]>;
}

const figures = (): Figures => (seed() as unknown as { figures: Figures }).figures;

const credentialsOf = (caller: string): Credentials => (seed() as unknown as Record<string, Credentials>)[caller] as Credentials;

/** What each page has asked for and has no answer to, when the last of it was asked or answered, and the
 * paths its scripts have asked for. */
const asked = new WeakMap<Page, { open: Set<Request>; at: number; paths: Set<string> }>();

function watch(page: Page): void {
  const state = { open: new Set<Request>(), at: Date.now(), paths: new Set<string>() };
  asked.set(page, state);
  const note = (change: () => void) => {
    change();
    state.at = Date.now();
  };
  page.on('request', (request) => {
    note(() => state.open.add(request));
    if (['fetch', 'xhr', 'eventsource'].includes(request.resourceType())) state.paths.add(new URL(request.url()).pathname);
  });
  const over = (request: Request) => note(() => state.open.delete(request));
  page.on('requestfinished', over);
  page.on('requestfailed', over);
}

/** How long a control may take to be there. */
const PATIENCE_MS = 10_000;

/** How long a page asks for nothing more once it has all it shows. */
const QUIET_MS = 250;

/** Waits until the page has asked for all it shows and has the answers. */
async function settled(page: Page): Promise<void> {
  // What was quiet before says nothing of what the last thing done is about to ask for.
  const from = Date.now();
  await expect(page.getByRole('main')).toBeVisible();
  await expect
    .poll(() => {
      const state = asked.get(page);
      return state !== undefined && state.open.size === 0 && Date.now() - Math.max(state.at, from) > QUIET_MS;
    })
    .toBe(true);
  await expect(page.getByRole('main').getByText(text('shell.loading'), { exact: true }).filter({ visible: true })).toHaveCount(0);
}

/** Gives the control `label` in `place` the value `value`; one behind a button is opened first. What is
 * typed holds once it is entered, but in a form that is `sent` as a whole. */
async function choose(place: Locator, label: string, value: string, sent: boolean): Promise<void> {
  const field = place.getByLabel(label, { exact: true }).and(place.locator('input, select, textarea')).filter({ visible: true });
  const button = place.getByRole('button', { name: label, exact: true });
  // One of a few values is an item of the menu behind the button.
  const item = place.getByRole('menuitemradio', { name: value, exact: true });
  await expect(field.or(button).first()).toBeVisible();
  if ((await field.count()) === 0) await button.click();
  await expect(field.or(item).first()).toBeVisible();
  if ((await item.count()) > 0) {
    await item.click();
  } else if ((await field.evaluate((one) => one.tagName)) === 'SELECT') {
    await field.selectOption({ label: value });
  } else {
    await field.fill(value);
    // Its whole name, which its id may follow: another one can end in the same words.
    const found = place.page().getByRole('option', { name: new RegExp(`^${value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}( |$)`) });
    if ((await field.getAttribute('role')) === 'combobox') await found.first().click();
    else if (!sent) await field.press('Enter');
  }
  await settled(place.page());
}

/** The select called `name` in `place`. */
const controlOf = (place: Locator, name = ''): Locator => place.getByLabel(name, { exact: true }).and(place.locator('select'));

const pathOf = (view: View): string => entriesOf([view.page]).map((entry) => entry.path).join();

/** The lines of the file `place` has made, by the heads of its columns. */
async function fileFigures(place: Locator, key: readonly string[]): Promise<Cell[]> {
  const ready = place.getByRole('button', { name: text('actions.download'), exact: true });
  await expect(ready).toBeVisible({ timeout: 60_000 });
  const [file] = await Promise.all([place.page().waitForEvent('download'), ready.click()]);
  const lines = gunzipSync(readFileSync(await file.path())).toString().trim().split(/\r?\n/);
  const [heads = [], ...rows] = lines.map((line) => line.split(','));
  return rows.flatMap((row) => {
    const at = key.map((name) => row[heads.indexOf(name)] ?? '');
    return heads.map((column, n) => ({ row: at, column, value: row[n] ?? '' }));
  });
}

async function readView(page: Page, view: View): Promise<Cell[]> {
  for (const entry of entriesOf([view.page])) await open(page, entry);
  await settled(page);
  let place = view.section === undefined ? page.getByRole('main') : await openSection(page, view.page, view.section);
  await settled(page);
  if (view.row !== undefined) place = await openRow(place, view.row);
  if (view.tab !== undefined) await place.getByRole('tab', { name: view.tab, exact: true }).click();
  if (view.within !== undefined) {
    const name = view.within;
    place = place.getByRole('group', { name, exact: true }).or(place.getByRole('region', { name, exact: true })).first();
  }
  const send = (name: string) => place.locator('form').getByRole('button', { name, exact: true });
  const sends = await Promise.all((view.press ?? []).map((name) => send(name).count()));
  for (const [label, value] of view.choose ?? []) await choose(place, label, value, sends.some((forms) => forms > 0));
  // What the page refuses leaves it as it was: what it shows then is not what was asked for.
  if (view.choose !== undefined) await expect(place.getByRole('alert').filter({ visible: true })).toHaveCount(0);
  for (const name of view.press ?? []) await place.getByRole('button', { name, exact: true }).click();
  if (view.unfold !== undefined) {
    place = place.locator('details').filter({ has: page.locator('summary', { hasText: view.unfold }) });
    await place.locator('summary').click();
  }
  await settled(page);
  switch (view.read) {
    case 'cards':
      return cardFigures(place);
    case 'table':
      return tableFigures(place.getByRole('table').filter({ visible: true }).first(), view.key);
    case 'choices': {
      const offered = await controlOf(place, view.control).getByRole('option').allTextContents();
      return offered.map((value) => ({ row: [value], column: 'choice', value }));
    }
    case 'control': {
      const stands = await controlOf(place, view.control).evaluate((one) => (one as HTMLSelectElement).selectedOptions[0]?.label);
      return [{ row: [], column: view.control ?? '', value: stands ?? '' }];
    }
    case 'file':
      return fileFigures(place, view.key);
    case 'entry': {
      await openMenu(page);
      const ways = await page.locator(`a[href$="${pathOf(view)}"]`).count();
      return [
        { row: [], column: 'links', value: String(ways) },
        { row: [], column: 'page', value: (await place.innerText()).trim() },
      ];
    }
  }
}

/** Reads `view` while one reply is changed as `tamper` says. */
async function readTampered(page: Page, view: View, tamper: Tamper): Promise<Cell[]> {
  const wanted = (url: URL) => url.href.includes(tamper.route);
  await page.route(wanted, async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { items: Record<string, unknown>[] };
    const row = json.items[tamper.row];
    const rows = { drop_row: [], repeat_row: [row, row], change_cost: [{ ...row, cost: tamper.cost }] };
    json.items = json.items.flatMap((one) => (one === row ? (rows[tamper.change] as Record<string, unknown>[]) : [one]));
    await route.fulfill({ response, json });
  });
  try {
    return await readView(page, view);
  } finally {
    await page.unroute(wanted);
  }
}

/** Opens every page of `pages.json` and every section of it; the paths each of them asked for. */
async function walk(page: Page): Promise<Record<string, string[]>> {
  const routes: Record<string, string[]> = {};
  const paths = asked.get(page)?.paths ?? new Set<string>();
  for (const entry of registry) {
    paths.clear();
    await open(page, entry);
    await settled(page);
    for (const fn of entry.functions.filter((one) => placeOf(entry, one).kind === 'section')) {
      await openSection(page, entry.id, fn);
      await settled(page);
    }
    routes[entry.id] = [...paths].sort();
  }
  return routes;
}

/** Signs `caller` in, in a browser of their own whose clock stands still. The first page of a member is
 * the chat, which makes a key for itself and asks for the models with it: a request nobody sent, in the
 * middle of the ones that are counted. It gets none unless it `chats`. */
async function pageOf(browser: Browser, caller: string, timezone: string | undefined, chats = false): Promise<Page> {
  const context = await browser.newContext({ locale: 'en-US', timezoneId: timezone ?? 'UTC' });
  if (!chats) await context.route('**/admin/v1/me/playground-keys', (route) => route.abort());
  const page = await context.newPage();
  page.setDefaultTimeout(PATIENCE_MS);
  watch(page);
  await page.clock.setFixedTime(new Date(figures().now));
  await signIn(page, credentialsOf(caller));
  return page;
}

test('every_figure_is_read_off_its_page', async ({ browser }) => {
  const { out, views, tampers } = figures();
  test.setTimeout((views.length + tampers.length + registry.length) * 60_000);
  const read: Reading = { places: {}, tampered: {}, routes: {} };
  const failing: string[] = [];
  const pages = new Map<string, Page>();
  const pageFor = async ({ caller, timezone }: Pick<View, 'caller' | 'timezone'>): Promise<Page> => {
    const who = `${caller} ${timezone ?? ''}`;
    const page = pages.get(who) ?? (await pageOf(browser, caller, timezone));
    pages.set(who, page);
    return page;
  };
  for (const view of views) {
    await test.step(view.place, async () => {
      const page = await pageFor(view);
      // One place that cannot be read does not hide the others.
      try {
        read.places[view.place] = await readView(page, view);
      } catch (error) {
        failing.push(`${view.place}: ${String(error)}`);
      }
    });
  }
  for (const tamper of tampers) {
    const view = views.find(({ place }) => place === tamper.place);
    if (view === undefined) throw new Error(`there is no place ${tamper.place}`);
    read.tampered[tamper.change] = await readTampered(await pageFor(view), view, tamper);
  }
  // Nothing is counted any more: what the chat asks for is left in the log, as with everyone.
  await settled(await pageOf(browser, 'member', undefined, true));
  read.routes = await walk(await pageFor({ caller: 'admin' }));
  writeFileSync(out, JSON.stringify(read, null, 2));
  expect(failing).toEqual([]);
});
