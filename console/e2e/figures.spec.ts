import { readFileSync, writeFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';

import { expect, test } from '@playwright/test';
import type { Browser, Locator, Page, Request } from '@playwright/test';

import { seed } from './support/gateway';
import type { Credentials } from './support/gateway';
import { openMenu, signIn } from './support/login';
import { cardFigures, entriesOf, open, openRow, openSection, tableFigures, text } from './support/pages';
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

/** What the Rust harness hands over with the seeded gateway. */
interface Figures {
  /** The file the cells of every place are written to. */
  out: string;
  /** The time the pages take for the present. */
  now: string;
  views: View[];
}

const figures = (): Figures => (seed() as unknown as { figures: Figures }).figures;

const credentialsOf = (caller: string): Credentials => (seed() as unknown as Record<string, Credentials>)[caller] as Credentials;

/** What each page has asked for and has no answer to, and when the last of it was asked or answered. */
const asked = new WeakMap<Page, { open: Set<Request>; at: number }>();

function watch(page: Page): void {
  const state = { open: new Set<Request>(), at: Date.now() };
  asked.set(page, state);
  const note = (change: () => void) => {
    change();
    state.at = Date.now();
  };
  page.on('request', (request) => note(() => state.open.add(request)));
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
  await expect(page.getByRole('main')).toBeVisible();
  await expect
    .poll(() => {
      const state = asked.get(page);
      return state !== undefined && state.open.size === 0 && Date.now() - state.at > QUIET_MS;
    })
    .toBe(true);
  await expect(page.getByRole('main').getByText(text('shell.loading'), { exact: true }).filter({ visible: true })).toHaveCount(0);
}

/** Gives the control `label` in `place` the value `value`; one behind a button is opened first. What is
 * typed holds once it is entered, but in a form that is `sent` as a whole. */
async function choose(place: Locator, label: string, value: string, sent: boolean): Promise<void> {
  const field = place.getByLabel(label, { exact: true }).and(place.locator('input, select, textarea')).filter({ visible: true });
  const button = place.getByRole('button', { name: label, exact: true });
  await expect(field.or(button).first()).toBeVisible();
  if ((await field.count()) === 0) await button.click();
  if ((await field.evaluate((one) => one.tagName)) === 'SELECT') {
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
  for (const name of view.press ?? []) await place.getByRole('button', { name, exact: true }).click();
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

/** Signs `caller` in, in a browser of their own whose clock stands still. */
async function pageOf(browser: Browser, caller: string, timezone: string | undefined): Promise<Page> {
  const context = await browser.newContext({ locale: 'en-US', timezoneId: timezone ?? 'UTC' });
  // The first page of a member is the chat, which makes a key for itself and asks for the models with
  // it: a request nobody sent, in the middle of the ones that are counted.
  await context.route('**/admin/v1/me/playground-keys', (route) => route.abort());
  const page = await context.newPage();
  page.setDefaultTimeout(PATIENCE_MS);
  watch(page);
  await page.clock.setFixedTime(new Date(figures().now));
  await signIn(page, credentialsOf(caller));
  return page;
}

test('every_figure_is_read_off_its_page', async ({ browser }) => {
  const { out, views } = figures();
  test.setTimeout(views.length * 60_000);
  const read: Record<string, Cell[]> = {};
  const failing: string[] = [];
  const pages = new Map<string, Page>();
  for (const view of views) {
    await test.step(view.place, async () => {
      const who = `${view.caller} ${view.timezone ?? ''}`;
      const page = pages.get(who) ?? (await pageOf(browser, view.caller, view.timezone));
      pages.set(who, page);
      // One place that cannot be read does not hide the others.
      try {
        read[view.place] = await readView(page, view);
      } catch (error) {
        failing.push(`${view.place}: ${String(error)}`);
      }
    });
  }
  writeFileSync(out, JSON.stringify(read, null, 2));
  expect(failing).toEqual([]);
});
