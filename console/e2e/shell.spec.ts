import { createRequire } from 'node:module';

import { expect, test } from '@playwright/test';
import type { Locator } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { mainNavigation, signIn, violations, watchCsp } from './support/login';

test('cookie_login_sets_csrf_and_survives_reload', async ({ page, context }) => {
  await signIn(page, seed().member);
  const names = (await context.cookies()).map((cookie) => cookie.name);
  expect(names).toContain('litellm_csrf');
  const session = (await context.cookies()).find((cookie) => cookie.name.endsWith('litellm_session'));
  expect(session?.httpOnly).toBe(true);
  await page.reload();
  await expect(mainNavigation(page)).toBeVisible();
});

test('session_flow_with_real_cookies', async ({ page, request }) => {
  await signIn(page, seed().member);
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf');
  const base = seed().base_url;
  const without = await page.request.post(`${base}/admin/v1/me/playground-keys`, {
    data: { team_id: seed().member.team_id },
  });
  expect(without.status()).toBe(403);
  const withToken = await page.request.post(`${base}/admin/v1/me/playground-keys`, {
    data: { team_id: seed().member.team_id },
    headers: { 'x-csrf-token': csrf?.value ?? '' },
  });
  expect(withToken.status()).toBe(201);
  await page.getByRole('button', { name: 'Sign out' }).click();
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
  const anonymous = await request.get(`${base}/admin/v1/me`);
  expect(anonymous.status()).toBe(401);
});

test('csp_violation_count_is_zero', async ({ page }) => {
  await watchCsp(page);
  await signIn(page, seed().member);
  for (const path of ['/chat', '/home', '/api-keys']) {
    await page.goto(consoleUrl(path));
    await expect(page.getByRole('main')).toBeVisible();
  }
  expect(await violations(page)).toEqual([]);
});

test.describe('contrast', () => {
  // Injecting the checker is an inline script, which the console's CSP forbids by design: this
  // one context bypasses it, and the CSP test above runs without the bypass.
  test.use({ bypassCSP: true });

  test('color_contrast_has_no_violations', async ({ page }) => {
    await signIn(page, seed().member);
    await page.addScriptTag({ path: createRequire(import.meta.url).resolve('axe-core') });
    const violating = await page.evaluate(async () => {
      const axe = (window as unknown as { axe: { run: (c: unknown, o: unknown) => Promise<{ violations: { id: string }[] }> } }).axe;
      const found = await axe.run(document, { runOnly: ['color-contrast'] });
      return found.violations.map((violation) => violation.id);
    });
    expect(violating).toEqual([]);
  });
});

/** One type scale and one kind of button (design 5): the sizes the browser computes, not the rules. */
test('type_scale_and_buttons_follow_the_design', async ({ page }) => {
  await signIn(page, seed().admin);
  for (const path of ['/admin-panel?section=session_limits', '/api-keys', '/budgets']) {
    await page.goto(consoleUrl(path));
    const main = page.getByRole('main');
    const title = main.getByRole('heading', { level: 1 });
    await expect(title).toHaveCSS('font-size', '20px');
    await expect(title).toHaveCSS('line-height', '28px');
    await expect(title).toHaveCSS('font-weight', '500');
    // The keys are one list, right under the title.
    if (path !== '/api-keys') {
      const section = main.getByRole('heading', { level: 2 }).first();
      await expect(section).toHaveCSS('font-size', '18px');
      await expect(section).toHaveCSS('font-weight', '500');
    }
    const button = main.getByRole('button').first();
    await expect(button).toHaveCSS('font-size', '14px');
    await expect(button).toHaveCSS('font-weight', '500');
    await expect(page.locator('body')).toHaveCSS('font-size', '14px');
    expect(await page.locator('button.primary:visible').count(), `${path} has one solid button at most`).toBeLessThanOrEqual(1);
  }

  // The JSON of a settings document has the width of the page, whatever else is said below it.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(consoleUrl('/admin-panel?section=body_mode_retention_redaction'));
  await page.getByLabel('Largest body to keep').fill('9999999');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.getByRole('main').getByRole('alert')).toBeVisible();
  await page.getByRole('button', { name: 'JSON', exact: true }).click();
  const text = page.getByLabel('Document (JSON)');
  expect((await text.boundingBox())?.width ?? 0).toBeGreaterThan(700);

  // In a narrow window whatever is pressed is at least 44px high.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('button', { name: 'Form', exact: true }).click();
  const small = await page
    .getByRole('main')
    .locator('button, select, input:not([type="checkbox"]), textarea, .check')
    .evaluateAll((all) =>
      all.filter((one) => one.checkVisibility() && one.getBoundingClientRect().height < 44).map((one) => one.outerHTML),
    );
  expect(small).toEqual([]);
  // A box alone is too small: its whole row answers.
  const kept = page.getByLabel('Keep the address of the caller');
  const before = await kept.isChecked();
  const said = page.getByText('Records the IP address with each request.');
  await said.scrollIntoViewIfNeeded();
  const words = await said.boundingBox();
  await page.mouse.click((words?.x ?? 0) + 4, (words?.y ?? 0) + 4);
  await expect(kept).toBeChecked({ checked: !before });
  await page.setViewportSize({ width: 1440, height: 900 });

  // A destructive action is outlined in the danger colour, never solid.
  await page.goto(consoleUrl('/teams'));
  await page.getByRole('button', { name: /^Details / }).first().click();
  const remove = page.getByRole('button', { name: /^Delete \w{26}$/ });
  await expect(remove).toBeVisible();
  await expect(remove).toHaveCSS('border-top-color', 'rgb(168, 35, 28)');
  await expect(remove).toHaveCSS('color', 'rgb(168, 35, 28)');
  await expect(remove).not.toHaveCSS('background-color', 'rgb(168, 35, 28)');
});

test('text_is_set_in_the_font_of_the_console', async ({ page }) => {
  await watchCsp(page);
  const elsewhere: string[] = [];
  page.on('request', (request) => {
    const { origin, protocol } = new URL(request.url());
    if (protocol.startsWith('http') && origin !== new URL(seed().base_url).origin) elsewhere.push(request.url());
  });
  await signIn(page, seed().member);
  expect(await page.locator('body').evaluate((element) => getComputedStyle(element).fontFamily)).toMatch(/^"?Figtree"?,/);
  // `check` also passes for a font the page does not know: the face has to be there and read. It is asked
  // with a text, for the space alone is in both subsets and only the one in use is read.
  const faces = await page.evaluate(async () => {
    await document.fonts.ready;
    const read = [...document.fonts].filter((face) => face.status === 'loaded').map((face) => face.family.replaceAll('"', ''));
    return { read, ready: document.fonts.check('14px Figtree', 'Console') };
  });
  expect(faces).toEqual({ read: ['Figtree'], ready: true });
  expect(elsewhere).toEqual([]);
  expect(await violations(page)).toEqual([]);
});

test('chart_colors_reach_three_to_one', async ({ page }) => {
  await signIn(page, seed().member);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    const found = await page.evaluate(() => {
      const probe = document.createElement('i');
      document.body.append(probe);
      const luminanceOf = (token: string) => {
        probe.style.color = 'transparent';
        probe.style.color = `var(${token})`;
        const parts = (getComputedStyle(probe).color.match(/[\d.]+/g) ?? []).slice(0, 3).map((part) => {
          const value = Number(part) / 255;
          return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * (parts[0] ?? NaN) + 0.7152 * (parts[1] ?? NaN) + 0.0722 * (parts[2] ?? NaN);
      };
      const page = luminanceOf('--page');
      const tokens = ['--chart-1', '--chart-2', '--chart-3'];
      const known = tokens.map((token) => getComputedStyle(document.documentElement).getPropertyValue(token) !== '');
      const ratios = tokens.map((token) => {
        const one = luminanceOf(token);
        return (Math.max(one, page) + 0.05) / (Math.min(one, page) + 0.05);
      });
      probe.remove();
      return { known, ratios };
    });
    expect(found.known, colorScheme).toEqual([true, true, true]);
    for (const ratio of found.ratios) expect(ratio, colorScheme).toBeGreaterThanOrEqual(3);
  }
});

/** The navigation reads as small titles with their pages below: what the browser shows. */
test('navigation_sets_the_pages_apart_from_their_groups', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/teams'));
  const nav = mainNavigation(page);
  const title = nav.getByText('Access', { exact: true });
  const current = nav.getByRole('link', { name: 'Teams', exact: true });
  const other = nav.getByRole('link', { name: 'Budgets', exact: true });
  await expect(title).toHaveCSS('font-size', '12px');
  await expect(title).toHaveCSS('text-transform', 'uppercase');
  for (const link of [current, other]) {
    await expect(link).toHaveCSS('font-size', '13px');
    await expect(link).toHaveCSS('font-weight', '500');
  }
  const groundOf = (one: Locator) => one.evaluate((element) => getComputedStyle(element).backgroundColor);
  expect(await groundOf(current)).not.toBe(await groundOf(other));
  // The page that is open is marked by a bar at its left, not by its colour alone.
  expect(await current.evaluate((element) => getComputedStyle(element, '::before').width)).toBe('3px');
  expect(await other.evaluate((element) => getComputedStyle(element, '::before').content)).toBe('none');

  // The drawing of a page begins where the name of its group does.
  const wordsOf = (one: Locator) =>
    one.evaluate((element) => {
      const range = document.createRange();
      range.selectNodeContents([...element.childNodes].find((node) => node.nodeType === Node.TEXT_NODE) ?? element);
      const { left, top, bottom } = range.getBoundingClientRect();
      return { left, top, bottom };
    });
  const drawing = await other.locator('svg').boundingBox();
  expect(Math.abs((drawing?.x ?? Infinity) - (await wordsOf(title)).left)).toBeLessThanOrEqual(3);
  expect((drawing?.x ?? Infinity) + (drawing?.width ?? 0)).toBeLessThan((await wordsOf(other)).left);

  // A page far down the list is in view when it is opened by its address.
  await page.goto(consoleUrl('/admin-panel'));
  await expect(nav.getByRole('link', { name: 'Admin panel', exact: true })).toBeInViewport({ ratio: 1 });

  // Signing out stands beside who is signed in, not below.
  const account = nav.getByRole('group', { name: 'Account' });
  const role = await wordsOf(account.getByText('Platform admin'));
  const out = await account.getByRole('button', { name: 'Sign out' }).boundingBox();
  expect(out?.y ?? Infinity).toBeLessThan(role.bottom);
  expect(out?.x ?? 0).toBeGreaterThan(role.left);
  const change = await wordsOf(account.getByRole('link', { name: 'Change password' }));
  expect(change.bottom - change.top).toBeLessThan(24);
});

/** The sizes of the controls (design 5.3): what the browser lays out, in both looks. */
test('controls_have_the_sizes_of_the_design', async ({ page }) => {
  await signIn(page, seed().admin);
  const colorOf = (token: string) =>
    page.evaluate((name) => {
      const probe = document.createElement('i');
      probe.style.color = `var(${name})`;
      document.body.append(probe);
      const { color } = getComputedStyle(probe);
      probe.remove();
      return color;
    }, token);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto(consoleUrl('/usage'));
    const main = page.getByRole('main');
    await main.getByLabel('Time range').first().selectOption('dates');
    const field = main.getByLabel('From').first();
    await expect(field).toBeVisible();
    const button = main.getByRole('button', { name: 'Load' }).first();
    expect((await button.boundingBox())?.height).toBe(36);
    await expect(button).toHaveCSS('border-top-left-radius', '12px');
    await expect(button).toHaveCSS('border-top-color', await colorOf('--line-strong'));
    await expect(button).toHaveCSS('color', await colorOf('--link'));

    // The label stands in the upper border of its field, never inside it: it is no placeholder.
    const box = await field.boundingBox();
    expect(box?.height).toBe(44);
    await expect(field).toHaveCSS('border-top-left-radius', '8px');
    await expect(field).toHaveCSS('border-top-color', await colorOf('--field'));
    const label = await main.locator('label', { hasText: 'From' }).first().boundingBox();
    expect(label?.y ?? Infinity).toBeLessThan(box?.y ?? 0);
    expect((label?.y ?? 0) + (label?.height ?? 0)).toBeGreaterThan(box?.y ?? Infinity);
    expect((label?.y ?? 0) + (label?.height ?? 0)).toBeLessThan((box?.y ?? 0) + 14);
  }
  await page.emulateMedia({ colorScheme: 'light' });

  // A yes or no of the settings is a switch, still a check box to whoever does not see it.
  await page.goto(consoleUrl('/admin-panel?section=body_mode_retention_redaction'));
  const kept = page.getByLabel('Keep the address of the caller');
  await expect(kept).toHaveAttribute('type', 'checkbox');
  const drawn = await kept.boundingBox();
  expect([drawn?.width, drawn?.height]).toEqual([36, 20]);

  // Both views of a document are named side by side; the one on show is pressed.
  const views = page.getByRole('group', { name: 'View', exact: true }).getByRole('button');
  await expect(views).toHaveCount(2);
  await expect(views.first()).toHaveAttribute('aria-pressed', 'true');
  await expect(views.first()).toHaveCSS('color', await colorOf('--link'));

  // What is wrong is framed twice as thick, not only in another colour.
  await page.getByLabel('Largest body to keep').fill('no number');
  await page.getByRole('button', { name: 'Save changes' }).click();
  const wrong = page.getByLabel('Largest body to keep');
  await expect(wrong).toHaveAttribute('aria-invalid', 'true');
  await expect(wrong).toHaveCSS('border-top-width', '2px');
  await expect(wrong).toHaveCSS('border-top-color', await colorOf('--danger'));

  await page.goto(consoleUrl('/teams'));
  await page.getByRole('button', { name: /^Details / }).first().click();
  const close = await page.locator('.side-panel-head > .icon-button').boundingBox();
  expect([close?.width, close?.height]).toEqual([40, 40]);
  // Where the question is whether to do it, the button that does it is solid.
  await page.locator('.side-panel').getByText('Delete', { exact: true }).click();
  const yes = page.getByRole('dialog').getByRole('button').last();
  await expect(yes).toHaveCSS('background-color', await colorOf('--danger'));
});

/** One faint line around tables and cards, sections as tabs, what saves always in view. */
test('controls_tabs_and_cards_have_the_form_of_the_design', async ({ page }) => {
  await signIn(page, seed().admin);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto(consoleUrl('/teams'));
    const table = page.getByRole('main').getByRole('table').first();
    await expect(table).toBeVisible();
    // The list has the frame: the table is inside it with what it is narrowed by.
    const box = page.locator('.list').first();
    await expect(box).toHaveCSS('border-top-left-radius', '12px');
    await expect(box).toHaveCSS('border-top-width', '1px');
    await expect(box).toHaveCSS('box-shadow', 'none');
    expect((await table.locator('thead tr').boundingBox())?.height).toBeGreaterThanOrEqual(40);
    expect((await table.locator('tbody tr').first().boundingBox())?.height).toBeGreaterThanOrEqual(44);
    // What floats has the shadow and the stronger line.
    await table.locator('tbody tr').first().getByRole('button', { name: /^Actions / }).click();
    const menu = page.getByRole('menu');
    await expect(menu).toHaveCSS('border-top-left-radius', '12px');
    await expect(menu).not.toHaveCSS('box-shadow', 'none');
    await page.keyboard.press('Escape');
  }

  // A page with groups of sections keeps them at the side.
  await page.goto(consoleUrl('/admin-panel'));
  const side = await page.getByRole('navigation', { name: 'Sections' }).boundingBox();
  const shown = await page.getByRole('main').getByRole('region').first().boundingBox();
  expect((side?.x ?? Infinity) + (side?.width ?? 0)).toBeLessThanOrEqual(shown?.x ?? 0);

  // A field that has the focus is ringed, however faint its own line is.
  const field = page.getByLabel('Find a page');
  await field.focus();
  await expect(field).toHaveCSS('outline-width', '2px');

  // In the details of a row the button that saves stays in view.
  await page.setViewportSize({ width: 1440, height: 500 });
  await page.goto(consoleUrl('/teams'));
  await page.getByRole('button', { name: /^Details / }).first().click();
  const panel = page.locator('.side-panel');
  await expect(panel.getByRole('button', { name: 'Save changes' }).first()).toBeInViewport({ ratio: 1 });
  // Nothing of the form shows below what the button stands on.
  const foot = await panel.locator('.form-foot').first().evaluate((element) => element.getBoundingClientRect().bottom);
  expect(Math.round(foot)).toBe(500);
});

/** The sections of a page, side by side above the one that is shown (design 5.3). */
test('sections_of_a_page_are_tabs', async ({ page }) => {
  await signIn(page, seed().admin);
  const link = async () =>
    page.evaluate(() => {
      const probe = document.createElement('i');
      probe.style.color = 'var(--link)';
      document.body.append(probe);
      const { color } = getComputedStyle(probe);
      probe.remove();
      return color;
    });
  await page.goto(consoleUrl('/usage'));
  const directory = page.getByRole('navigation', { name: 'Sections' });
  const tabs = directory.getByRole('link');
  await expect(tabs).toHaveCount(5);
  const boxes = await tabs.evaluateAll((all) => all.map((one) => one.getBoundingClientRect().toJSON() as { top: number; height: number }));
  expect(boxes.map(({ height }) => height)).toEqual([44, 44, 44, 44, 44]);
  expect(new Set(boxes.map(({ top }) => top)).size).toBe(1);
  await expect(tabs.nth(0)).toHaveAttribute('aria-current', 'true');
  await expect(tabs.nth(0)).toHaveCSS('border-bottom-width', '2px');
  await expect(tabs.nth(0)).toHaveCSS('border-bottom-color', await link());
  await expect(tabs.nth(1)).not.toHaveCSS('border-bottom-color', await link());

  // However many there are, all of them are in sight, and the page is no wider for it.
  await page.setViewportSize({ width: 1024, height: 800 });
  await page.goto(consoleUrl('/teams'));
  const last = await tabs.last().boundingBox();
  expect((last?.x ?? Infinity) + (last?.width ?? 0)).toBeLessThanOrEqual(1024);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(1024);

  // Where there is no room for tabs, one control lists them.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(directory.getByRole('combobox')).toBeVisible();
  await expect(tabs.first()).toBeHidden();
});

test('narrow_navigation_opens_closes_and_returns_focus', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(consoleUrl('/teams'));
  const nav = mainNavigation(page);
  const menu = nav.getByRole('button', { name: 'Menu' });
  const teams = nav.getByRole('link', { name: 'Teams', exact: true });
  await expect(menu).toHaveAttribute('aria-expanded', 'false');
  await expect(teams).toBeHidden();
  const tall = async (what: Locator) => expect((await what.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  // The page behind it does not show through.
  await expect(page.locator('.sidebar')).toHaveCSS('background-color', await page.locator('body').evaluate((body) => getComputedStyle(body).backgroundColor));
  await tall(menu);

  await menu.click();
  await expect(menu).toHaveAttribute('aria-expanded', 'true');
  await expect(teams).toBeVisible();
  const box = await nav.boundingBox();
  expect([box?.x, box?.y, box?.width, box?.height]).toEqual([0, 0, 390, 844]);
  await tall(teams);

  await page.keyboard.press('Escape');
  await expect(teams).toBeHidden();
  await expect(menu).toBeFocused();

  await menu.click();
  await nav.getByRole('link', { name: 'Budgets', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Budgets' })).toBeVisible();
  await expect(teams).toBeHidden();
  await expect(menu).toBeFocused();

  // Leaving the open navigation by keyboard closes it: focus never goes behind it.
  await menu.click();
  await nav.getByRole('button', { name: 'Sign out' }).focus();
  await page.keyboard.press('Tab');
  await expect(teams).toBeHidden();
});

test('assistant_takes_its_own_room_and_covers_nothing', async ({ page }) => {
  const box = async (part: Locator) => {
    const found = await part.boundingBox();
    if (found === null) throw new Error('not on screen');
    return { left: found.x, right: found.x + found.width, top: found.y, bottom: found.y + found.height };
  };
  await page.setViewportSize({ width: 1440, height: 900 });
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/teams'));
  const open = page.getByRole('button', { name: 'Open the assistant' });
  const title = page.getByRole('heading', { level: 1 });
  const panel = page.getByRole('complementary', { name: 'Assistant' });
  const main = page.getByRole('main');
  const button = await box(open);
  const head = await box(title);
  expect(button.top).toBeLessThan(head.bottom);
  expect(button.bottom).toBeGreaterThan(head.top);
  // The words of the title end before the button starts, however long the title is.
  await title.evaluate((element) => {
    element.textContent = 'A title so long that it needs more than one line '.repeat(6);
  });
  const words = await title.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    return range.getBoundingClientRect().right;
  });
  expect(words).toBeLessThanOrEqual(button.left);
  // It stays with the head of the page: scrolled down, nothing floats over the content.
  await page.setViewportSize({ width: 1440, height: 300 });
  await page.evaluate(() => window.scrollTo(0, 200));
  expect((await box(open)).top).toBeLessThan(0);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.setViewportSize({ width: 1440, height: 900 });

  await open.click();
  const beside = await box(panel);
  expect((await box(main)).right).toBeLessThanOrEqual(beside.left);
  expect(beside).toEqual({ left: beside.left, right: 1440, top: 0, bottom: 900 });
  await page.keyboard.press('ControlOrMeta+j');
  await expect(panel).toBeHidden();

  await page.setViewportSize({ width: 390, height: 844 });
  await open.click();
  expect(await box(panel)).toEqual({ left: 0, right: 390, top: 0, bottom: 844 });
});
