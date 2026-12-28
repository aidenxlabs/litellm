import { createRequire } from 'node:module';

import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { openMenu, signIn, violations, watchCsp } from './support/login';
import {
  batchedEntries,
  callerOf,
  callers,
  directoryOf,
  expectOutcome,
  openRow,
  registry,
  signOut,
  text,
} from './support/pages';

/** Every route of the registry a signed-in caller can open without an invitation, a provider
 * redirect or a feature flag: the sign-in, onboarding and callback flows, the flag pages and the
 * pages with a component of their own are covered by their own cases. */
const WALKED = [...new Set([...batchedEntries.map((entry) => entry.path), '/chat', '/chat/models', '/change-password'])];

/** Runs `look` on the page that is open, once for each section its directory opens. */
async function everySection(page: Page, look: (at: string) => Promise<void>): Promise<void> {
  const links = directoryOf(page).getByRole('link');
  const count = await links.count();
  if (count === 0) return look('');
  for (let at = 0; at < count; at += 1) {
    await links.nth(at).click();
    await expect(links.nth(at)).toHaveAttribute('aria-current', 'true');
    await look((await links.nth(at).textContent()) ?? '');
  }
}

test('csp_has_zero_violations_on_every_route', async ({ page }) => {
  test.setTimeout(300_000);
  await watchCsp(page);
  await signIn(page, seed().admin);
  const found: string[] = [];
  for (const path of WALKED) {
    await page.goto(consoleUrl(path));
    await expect(page.getByRole('main')).toBeVisible();
    await everySection(page, async () => undefined);
    // The report is per document: read it before the next navigation replaces it.
    for (const violation of await violations(page)) found.push(`${path}: ${violation}`);
  }
  expect(found).toEqual([]);
});

test.describe('accessibility the unit environment cannot check', () => {
  // Injecting the checker is an inline script, which the console's CSP forbids by design: this
  // context bypasses it, and the CSP case above runs without the bypass.
  test.use({ bypassCSP: true });

  interface Axe {
    run: (context: unknown, options: unknown) => Promise<{ violations: { id: string }[] }>;
  }

  /** Of the page an `axe` was added to. */
  async function contrastViolations(page: Page): Promise<string[]> {
    return page.evaluate(async () => {
      const axe = (window as unknown as { axe: Axe }).axe;
      const found = await axe.run(document, { runOnly: ['color-contrast'] });
      return found.violations.map((violation) => violation.id);
    });
  }

  test('color_contrast_and_focus_visibility', async ({ page }) => {
    test.setTimeout(600_000);
    await signIn(page, seed().admin);
    const failing: string[] = [];
    for (const path of WALKED) {
      await page.goto(consoleUrl(path));
      await expect(page.getByRole('main')).toBeVisible();
      await page.addScriptTag({ path: createRequire(import.meta.url).resolve('axe-core') });
      // Both looks of one load: a second walk would spend the caller's read limit of the minute.
      await everySection(page, async (section) => {
        for (const colorScheme of ['light', 'dark'] as const) {
          await page.emulateMedia({ colorScheme });
          for (const id of await contrastViolations(page)) failing.push(`${colorScheme} ${path} ${section}: ${id}`);
        }
      });
    }
    const unmarked: string[] = [];
    const walk = async () => {
      for (let step = 0; step < 25; step += 1) {
        await page.keyboard.press('Tab');
        const state = await page.evaluate(() => {
          const element = document.activeElement;
          if (element === null || element === document.body) return undefined;
          const style = getComputedStyle(element);
          const outlined = style.outlineStyle !== 'none' && Number.parseFloat(style.outlineWidth) > 0;
          const shadowed = style.boxShadow !== 'none';
          return { name: `${element.tagName.toLowerCase()} ${(element.textContent ?? '').trim().slice(0, 40)}`, marked: outlined || shadowed };
        });
        if (state !== undefined && !state.marked) unmarked.push(state.name);
      }
    };
    // Every control the keyboard reaches shows where the focus is, on the page and in the menu over it.
    await page.goto(consoleUrl('/home'));
    await expect(page.getByRole('main')).toBeVisible();
    await walk();
    const menu = await openMenu(page);
    await walk();
    expect(unmarked).toEqual([]);

    // What the bar opens is as easy to read as the page.
    await page.addScriptTag({ path: createRequire(import.meta.url).resolve('axe-core') });
    const both = async (what: string) => {
      for (const colorScheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme });
        for (const id of await contrastViolations(page)) failing.push(`${colorScheme} ${what}: ${id}`);
      }
    };
    await menu.getByRole('button', { name: text('shell.navGroup.access'), exact: true }).hover();
    await both('the menu');
    await menu.getByRole('button', { name: text('shell.allPages') }).click();
    await both('all pages');
    await menu.getByRole('button', { name: text('shell.closeMenu') }).click();
    await page.getByRole('combobox', { name: text('shell.search') }).fill('key');
    await both('the search');
    expect(failing).toEqual([]);
  });
});

/** What is wrong with the page that is open at the size of the window: something wider than it, a second
 * solid button and, on a phone, a control too low for a finger or a field that makes iOS zoom in. */
function misfits(page: Page, phone: boolean): Promise<string[]> {
  return page.evaluate((narrow) => {
    const found: string[] = [];
    const all = (selector: string) =>
      [...document.querySelectorAll<HTMLElement>(selector)].filter(
        (element) => element.checkVisibility({ visibilityProperty: true }) && element.getBoundingClientRect().height > 1,
      );
    const nameOf = (element: HTMLElement) =>
      `${element.tagName.toLowerCase()}.${element.className} “${(element.getAttribute('aria-label') ?? element.textContent ?? '').trim().slice(0, 40)}”`;
    for (const element of [document.documentElement, ...all('main')]) {
      if (element.scrollWidth > element.clientWidth) {
        found.push(`${element.tagName} holds ${element.scrollWidth}px in ${element.clientWidth}px`);
      }
    }
    // Only a solid button has white words in the light look: beside an open panel, the page's own is plain.
    const solid = all('.primary').filter((element) => getComputedStyle(element).color === 'rgb(255, 255, 255)');
    if (solid.length > 1) found.push(`${solid.length} solid buttons: ${solid.map(nameOf).join(', ')}`);
    // What stands in a row of filters is inside of it and beside each other, not on top of each other.
    for (const bar of all('.list-bar')) {
      const box = bar.getBoundingClientRect();
      const controls = [...bar.querySelectorAll<HTMLElement>('button, input, select')]
        .filter((element) => element.checkVisibility() && element.closest("[role='menu'], .picker, fieldset") === null)
        .map((element) => ({ name: nameOf(element), at: element.getBoundingClientRect() }));
      for (const [index, { name, at }] of controls.entries()) {
        if (at.top < box.top - 0.5 || at.bottom > box.bottom + 0.5) found.push(`${name} stands out of its row`);
        for (const other of controls.slice(index + 1)) {
          const wide = Math.min(at.right, other.at.right) - Math.max(at.left, other.at.left);
          const high = Math.min(at.bottom, other.at.bottom) - Math.max(at.top, other.at.top);
          if (wide > 0.5 && high > 0.5) found.push(`${name} stands on ${other.name}`);
        }
      }
    }
    if (!narrow) return found;
    for (const element of all("button, .button, nav a, input:not([type='checkbox'], [type='radio']), select, textarea")) {
      const height = Math.round(element.getBoundingClientRect().height * 10) / 10;
      if (height < 44) found.push(`${nameOf(element)} is ${height}px high`);
      const size = getComputedStyle(element).fontSize;
      if (element.matches('input, select, textarea') && size !== '16px') found.push(`${nameOf(element)} has words of ${size}`);
    }
    return found;
  }, phone);
}

test('every_page_fits_a_phone_and_shows_one_primary_action', async ({ page }) => {
  test.setTimeout(600_000);
  await page.emulateMedia({ colorScheme: 'light' });
  const failing: string[] = [];
  const look = async (at: string) => {
    await expect(page.getByText(text('shell.loading'), { exact: true }).filter({ visible: true })).toHaveCount(0);
    // The wide window comes last: there, the directory is a list of links again.
    for (const [width, height] of [
      [390, 844],
      [1440, 900],
    ] as const) {
      await page.setViewportSize({ width, height });
      // The page takes note of its new size before it is painted again.
      await page.evaluate(() => new Promise((painted) => requestAnimationFrame(() => requestAnimationFrame(painted))));
      for (const wrong of await misfits(page, width === 390)) failing.push(`${width} ${at}: ${wrong}`);
    }
  };
  const open = async (path: string) => {
    await page.goto(consoleUrl(path));
    await expect(page.getByRole('main')).toBeVisible();
  };

  // What a visitor sees, the catalog included: its page says so when the catalog is off.
  const flows = ['login', 'onboarding', 'mcp'];
  const visited = [...flows, 'model_hub', 'model_hub_table'];
  for (const entry of registry.filter(({ id }) => visited.includes(id))) {
    await open(entry.path);
    await look(`visitor ${entry.path}`);
  }

  // Every page, to a caller who may open all of them.
  await signIn(page, seed().admin);
  for (const entry of registry.filter(({ id }) => !flows.includes(id))) {
    await open(entry.path);
    await everySection(page, (section) => look(`${entry.path} ${section}`));
  }
  // What only opens when it is asked for: a filter with the objects to choose from, two dates, and the bar
  // of a setting that was changed.
  await open('/logs');
  const requests = page.getByRole('region', { name: text('pages.logs.request_logs_filter_detail_session_body_permission'), exact: true });
  await requests.getByRole('button', { name: text('kit.addFilter'), exact: true }).click();
  await page.getByRole('menuitem', { name: text('fields.team_id'), exact: true }).click();
  const wanted = requests.getByLabel(text('fields.team_id'), { exact: true });
  await wanted.click();
  await expect(page.getByRole('listbox', { name: text('pickers.team') }).getByRole('option').first()).toBeVisible();
  await look('a filter with its choices');
  await wanted.fill(seed().org_admin.team_id);
  await requests.getByRole('button', { name: text('actions.filter'), exact: true }).click();
  await expect(page).toHaveURL(/team_id=/);
  await requests.getByLabel(text('kit.window'), { exact: true }).selectOption('dates');
  await expect(requests.getByLabel(text('fields.from'), { exact: true })).toBeVisible();
  await look('two dates');
  await open('/admin-panel?section=session_limits');
  const limits = page.getByRole('form', { name: text('actions.save'), exact: true }).filter({ visible: true });
  await limits.getByLabel(text('settings.auth.session.idle_s'), { exact: true }).fill('1234');
  await expect(limits.getByText(text('kit.oneUnsavedChange'), { exact: true })).toBeVisible();
  await look('a changed setting');

  await page.setViewportSize({ width: 390, height: 844 });
  const menu = await openMenu(page);
  await menu.getByRole('button', { name: text('shell.navGroup.access'), exact: true }).click();
  await menu.getByRole('button', { name: text('shell.editFavourites') }).click();
  for (const wrong of await misfits(page, true)) failing.push(`the menu: ${wrong}`);
  await menu.getByRole('button', { name: text('shell.closeMenu') }).click();
  await page.setViewportSize({ width: 1440, height: 900 });
  await signOut(page);

  // What only a member of a team has: the conversation, and keys with what stands beside them.
  await signIn(page, seed().org_admin);
  await open('/chat');
  await expect(page.getByLabel(text('fields.message'))).toBeVisible();
  await look('/chat of a member');
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf');
  const made = await page.request.post(`${seed().base_url}/admin/v1/keys`, {
    data: { team_id: seed().org_admin.team_id, name: 'e2e-phone', scopes: ['inference'] },
    headers: { 'x-csrf-token': csrf?.value ?? '', 'idempotency-key': `e2e-${Date.now()}` },
  });
  expect(made.status()).toBe(201);
  const key = ((await made.json()) as { key_id: string }).key_id;
  await open('/api-keys');
  const keys = page.getByRole('region', { name: text('nav.api-keys'), exact: true });
  // A phone has room for the name, the state and the actions: the rest of a row stands below its name.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(keys.getByRole('columnheader')).toHaveText([/^Name$/, /^Status$/, /./]);
  await expect(keys.getByRole('row').filter({ hasText: 'e2e-phone' }).getByRole('cell').first()).toContainText('console-team');
  const outOfView = () => keys.locator('.table-scroll').evaluate((box) => box.scrollWidth - box.clientWidth);
  expect(await outOfView()).toBe(0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(keys.getByRole('columnheader', { name: 'Team', exact: true })).toBeVisible();
  await expect(keys.getByText('$0.00').first()).toBeVisible();
  expect(await outOfView()).toBe(0);
  const details = await openRow(keys, key);
  await look('a key, access');
  await details.getByRole('tab', { name: text('tabs.spend') }).click();
  await look('a key, spend');
  await details.getByRole('button', { name: text('actions.close') }).click();
  await keys.getByRole('button', { name: new RegExp(`^${text('kit.actions')} (.* )?${key}$`) }).click();
  await look('the menu of a key');
  await page.keyboard.press('Escape');
  await open('/api-keys?new=1');
  const form = page.getByRole('form', { name: text('create_key.title'), exact: true });
  for (const part of ['scopes.more', 'limits', 'tags']) await form.getByText(text(`create_key.${part}`), { exact: true }).click();
  await look('a new key');
  await page.getByRole('button', { name: text('kit.json'), exact: true }).click();
  await look('a new key, its document');
  await page.getByRole('button', { name: text('kit.form'), exact: true }).click();
  await form.getByLabel(text('fields.name'), { exact: true }).fill('e2e-looked-at');
  await form.getByLabel(text('fields.team_id'), { exact: true }).fill(seed().org_admin.team_id);
  await form.getByRole('button', { name: text('actions.create'), exact: true }).click();
  await expect(page.getByRole('status', { name: text('kit.secretTitle'), exact: true })).toBeVisible();
  await look('a key that was made');

  expect(failing).toEqual([]);
});

test('a_panel_that_covers_the_page_keeps_the_focus', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(consoleUrl('/teams'));
  const opener = page.getByRole('main').getByRole('button', { name: new RegExp(`^${text('actions.details')} `) }).first();
  await opener.click();
  const panel = page.locator('.side-panel');
  await expect(panel).toBeVisible();
  // Out of the panel there is the browser's own window, not what the panel covers.
  const covered: string[] = [];
  for (const key of ['Shift+Tab', 'Shift+Tab', ...Array<string>(30).fill('Tab')]) {
    await page.keyboard.press(key);
    const at = await page.evaluate(() => {
      const element = document.activeElement;
      return element === null || element === document.body || element.closest('.side-panel') !== null
        ? undefined
        : `${element.tagName.toLowerCase()} ${(element.textContent ?? '').trim().slice(0, 40)}`;
    });
    if (at !== undefined) covered.push(`${key}: ${at}`);
  }
  expect(covered).toEqual([]);
  // What asks about a row of the panel stands on top of it.
  await panel.getByText(text('actions.delete'), { exact: true }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: text('dialog.cancel') }).click();
  await page.keyboard.press('Escape');
  await expect(panel).toHaveCount(0);
  await expect(opener).toBeFocused();
});

test('three_states_for_every_page', async ({ page }) => {
  test.setTimeout(900_000);
  for (const who of callers()) {
    await signIn(page, who.credentials);
    const caller = await callerOf(page);
    for (const entry of batchedEntries) await expectOutcome(page, entry, caller);
    await signOut(page);
  }
});
