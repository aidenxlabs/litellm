import { createRequire } from 'node:module';

import { expect, test } from '@playwright/test';
import type { Locator, Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { accountButton, openMenu, signIn, violations, watchCsp } from './support/login';
import { signOut, text } from './support/pages';

test('cookie_login_sets_csrf_and_survives_reload', async ({ page, context }) => {
  await signIn(page, seed().member);
  const names = (await context.cookies()).map((cookie) => cookie.name);
  expect(names).toContain('litellm_csrf');
  const session = (await context.cookies()).find((cookie) => cookie.name.endsWith('litellm_session'));
  expect(session?.httpOnly).toBe(true);
  await page.reload();
  await expect(accountButton(page)).toBeVisible();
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
  await signOut(page);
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

  // JSON has the whole width of where it stands, not that of one field or of one column.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(consoleUrl('/logging-and-alerts'));
  await page.getByLabel('Kind', { exact: true }).first().selectOption('generic_api');
  const filled = await page
    .locator('form .json-box')
    .first()
    .evaluate((box) => box.getBoundingClientRect().width / (box.closest('form')?.getBoundingClientRect().width ?? 1));
  expect(filled).toBeGreaterThan(0.95);
  await page.goto(consoleUrl('/router-settings?section=fields_schema'));
  const share = await page
    .locator('dd > pre.json')
    .first()
    .evaluate((pre) => pre.getBoundingClientRect().width / (pre.closest('dl')?.getBoundingClientRect().width ?? 1));
  expect(share).toBeGreaterThan(0.95);

  // The JSON of a settings document has the width of the page, whatever else is said below it.
  await page.goto(consoleUrl('/admin-panel?section=body_mode_retention_redaction'));
  await page.getByLabel('Largest body to keep').fill('9999999');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.getByRole('main').getByRole('alert')).toBeVisible();
  await page.getByRole('button', { name: 'JSON', exact: true }).click();
  const text = page.getByLabel('Document (JSON)');
  expect((await text.boundingBox())?.width ?? 0).toBeGreaterThan(700);
  // It is written in like any text: what is in color stands exactly behind it, wrapped lines included, and both
  // scroll as one when they are higher than the box; the next
  // line starts below the last one; and laying it out can be undone.
  const document = await text.inputValue();
  const format = page.getByRole('button', { name: 'Format', exact: true });
  await text.fill(`{"note": "${'some words '.repeat(600)}", "list": [1, true, null]}`);
  const heights = await text.evaluate((box: HTMLTextAreaElement) => {
    const drawn = box.previousElementSibling as HTMLElement;
    const frame = box.parentElement as HTMLElement;
    return { box: box.offsetHeight, drawn: drawn.offsetHeight, text: box.scrollHeight, lines: drawn.scrollHeight, scrolls: frame.scrollHeight - frame.clientHeight };
  });
  expect(heights.scrolls).toBeGreaterThan(200);
  expect(heights).toMatchObject({ box: heights.drawn, text: heights.drawn, lines: heights.drawn });
  await text.fill('');
  await text.pressSequentially('{');
  await text.press('Enter');
  await text.pressSequentially('"a": 1}');
  expect(await text.inputValue()).toBe('{\n  "a": 1}');
  await format.click();
  expect(await text.inputValue()).toBe('{\n  "a": 1\n}');
  await text.press('ControlOrMeta+z');
  expect(await text.inputValue()).toBe('{\n  "a": 1}');
  // Where it is wrong is said once nothing is typed any more, and a click goes there.
  await text.fill('{\n  "a" 1\n}');
  await page.getByRole('button', { name: 'Line 2, column 7: a colon is missing after "a".' }).click();
  await expect(text).toBeFocused();
  expect(await text.evaluate((box: HTMLTextAreaElement) => box.selectionStart)).toBe(8);
  await expect(format).toBeDisabled();
  // A click on a word puts the caret in it, on the line that is wrong too: the text area lies on top.
  for (const [word, caret] of [['{', 0], ['"a"', 5]] as const) {
    await text.blur();
    const spot = await page.locator('.json-scroll [data-kind]', { hasText: word }).first().boundingBox();
    if (spot === null) throw new Error(`${word} is not drawn`);
    await page.mouse.click(spot.x + (word === '{' ? 1 : spot.width / 2), spot.y + spot.height / 2);
    await expect(text).toBeFocused();
    expect(Math.abs((await text.evaluate((box: HTMLTextAreaElement) => box.selectionStart)) - caret)).toBeLessThanOrEqual(1);
  }
  // The box follows the caret: to the lines that are started below its last one, and to what is wrong far down, also
  // in a text that is too long to be in color.
  const seen = () =>
    text.evaluate((box: HTMLTextAreaElement) => {
      const frame = box.parentElement as HTMLElement;
      const at = 12 + 18 * (box.value.slice(0, box.selectionStart).split('\n').length - 1) - frame.scrollTop;
      return at >= 0 && at + 18 <= frame.clientHeight;
    });
  await text.fill('[');
  for (let line = 0; line < 30; line += 1) await text.press('Enter');
  await expect.poll(seen).toBe(true);
  for (const count of [300, 10000]) {
    const rows = Array.from({ length: count }, (_, at) => (at === count - 50 ? '{"id" 1}' : '{"id": 1}'));
    // At once, as a paste does it: a browser that types so many lines takes far too long.
    await text.evaluate((box: HTMLTextAreaElement, long) => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set?.call(box, long);
      box.dispatchEvent(new Event('input', { bubbles: true }));
      box.parentElement?.scrollTo(0, 0);
    }, `[\n${rows.join(',\n')}\n]`);
    await page.getByRole('button', { name: `Line ${String(count - 48)}, column 7: a colon is missing after "id".` }).click();
    await expect.poll(seen).toBe(true);
  }
  await text.fill(document);

  // In a narrow window whatever is pressed is at least 44px high.
  await page.setViewportSize({ width: 390, height: 844 });
  expect((await format.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  expect(await page.evaluate(() => window.document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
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
  const remove = page.getByRole('main').getByText('Delete', { exact: true });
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

/** The menu and the bar above the pages (design 4.1, 4.2): what the browser lays out. */
test('navigation_sets_the_pages_apart_from_their_groups', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/teams'));
  const bar = await page.getByRole('banner').boundingBox();
  expect([bar?.x, bar?.y, bar?.width, bar?.height]).toEqual([0, 0, 1440, 56]);
  const field = await page.getByRole('combobox', { name: 'Search pages, settings, teams and keys' }).boundingBox();
  expect([field?.width, field?.height]).toEqual([640, 40]);
  await expect(page.getByRole('link', { name: 'API reference' })).toBeVisible();

  const nav = await openMenu(page);
  const menu = nav.getByRole('dialog');
  const drawer = await menu.boundingBox();
  expect([drawer?.x, drawer?.y, drawer?.width, drawer?.height]).toEqual([0, 0, 286, 900]);
  await expect(nav.getByRole('button', { name: 'View all pages' })).toHaveAttribute('aria-expanded', 'true');
  const groupTitle = nav.locator('.menu-title').first();
  const pageLink = nav.locator('.menu-rows > div > ul a[data-row]').first();
  const [titleFont, pageFont] = await Promise.all([
    groupTitle.evaluate((el) => ({ size: parseFloat(getComputedStyle(el).fontSize), weight: Number(getComputedStyle(el).fontWeight) })),
    pageLink.evaluate((el) => ({ size: parseFloat(getComputedStyle(el).fontSize), weight: Number(getComputedStyle(el).fontWeight) })),
  ]);
  expect(titleFont.size).toBeGreaterThan(pageFont.size);
  expect(titleFont.weight).toBeGreaterThan(pageFont.weight);

  await nav.getByRole('button', { name: 'View all pages' }).click();
  const access = nav.getByRole('button', { name: 'Access', exact: true });
  const settings = nav.getByRole('button', { name: 'Settings', exact: true });
  for (const row of [access, settings]) expect((await row.boundingBox())?.height).toBe(44);
  // The group of the page that is open stands out.
  const groundOf = (one: Locator) => one.evaluate((element) => getComputedStyle(element).backgroundColor);
  expect(await groundOf(access)).not.toBe(await groundOf(settings));

  // The pages of a group stand beside it, over the page, and inside the window.
  await access.hover();
  const pages = nav.locator('.menu-pages');
  const teams = pages.getByRole('link', { name: 'Teams', exact: true });
  await expect(teams).toBeVisible();
  await expect(teams).toHaveAttribute('aria-current', 'page');
  await expect(pages).toHaveCSS('border-top-left-radius', '12px');
  expect((await pages.boundingBox())?.x).toBe(270);
  await page.setViewportSize({ width: 1440, height: 500 });
  await settings.hover();
  await expect(pages.getByRole('link', { name: 'API reference', exact: true })).toBeInViewport({ ratio: 1 });
  await nav.getByRole('link', { name: 'Usage', exact: true }).hover();
  await expect(pages).toHaveCount(0);

  // A page or group far down the list is in view when it is open.
  await page.goto(consoleUrl('/admin-panel'));
  const reopened = await openMenu(page);
  await expect(reopened.getByRole('link', { name: 'Admin panel', exact: true })).toBeInViewport({ ratio: 1 });
  await reopened.getByRole('button', { name: 'View all pages' }).click();
  await expect(reopened.getByRole('button', { name: 'Settings', exact: true })).toBeInViewport({ ratio: 1 });
});

test('the_search_fills_the_bar_on_a_phone', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(consoleUrl('/teams'));
  const bar = page.getByRole('banner');
  const field = bar.getByRole('combobox', { name: 'Search pages, settings, teams and keys' });
  await expect(field).toHaveCount(0);
  // The reference is in the menu only.
  await expect(bar.getByRole('link', { name: 'API reference' })).toHaveCount(0);

  const open = bar.getByRole('button', { name: 'Open the search' });
  await open.click();
  await expect(field).toBeFocused();
  const whole = await bar.locator('.search').boundingBox();
  expect([whole?.x, whole?.y, whole?.width, whole?.height]).toEqual([0, 0, 390, 56]);
  await field.fill('budgets');
  const found = page.getByRole('option', { name: /^Budgets/ });
  expect((await found.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  // However much it finds, all of it is below the field and on the screen.
  await field.fill('e');
  await expect(page.getByRole('option').nth(12)).toBeAttached();
  const list = await bar.locator('.search .picker').boundingBox();
  expect(list?.y ?? 0).toBeGreaterThanOrEqual(56);
  expect((list?.y ?? 0) + (list?.height ?? 0)).toBeLessThanOrEqual(844);
  await field.fill('budgets');
  await found.click();
  await expect(page.getByRole('heading', { level: 1, name: 'Budgets' })).toBeVisible();
  await expect(field).toHaveCount(0);

  await open.click();
  await bar.getByRole('button', { name: 'Close the search' }).click();
  await expect(field).toHaveCount(0);
  await expect(open).toBeFocused();
  await open.click();
  await page.keyboard.press('Escape');
  await expect(open).toBeFocused();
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
  // A control and its label are measured at once: what loads above them moves both.
  const withLabel = (control: Locator) =>
    control.evaluate((one: HTMLInputElement | HTMLSelectElement) =>
      [one, one.labels?.[0]].map((part) => part?.getBoundingClientRect().toJSON() as DOMRect | undefined),
    );
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto(consoleUrl('/usage'));
    const main = page.getByRole('main');
    await main.getByLabel('Time range').first().selectOption('dates');
    const field = main.getByLabel('From').first();
    await expect(field).toBeVisible();
    const button = main.getByRole('button', { name: text('actions.apply_window'), exact: true }).first();
    expect((await button.boundingBox())?.height).toBe(36);
    await expect(button).toHaveCSS('border-top-left-radius', '12px');
    await expect(button).toHaveCSS('border-top-color', await colorOf('--line-strong'));
    await expect(button).toHaveCSS('color', await colorOf('--link'));

    // The label stands in the upper border of its field, never inside it: it is no placeholder.
    const [box, label] = await withLabel(field);
    expect(box?.height).toBe(44);
    await expect(field).toHaveCSS('border-top-left-radius', '8px');
    await expect(field).toHaveCSS('border-top-color', await colorOf('--field'));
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
  // In a line of controls the label stands before its own, at the same height.
  const middle = (at: DOMRect | undefined) => (at?.y ?? NaN) + (at?.height ?? NaN) / 2;
  const size = page.getByLabel('Rows per page');
  await expect(size).toBeVisible();
  const [sizeBox, sizeLabel] = await withLabel(size);
  expect(Math.abs(middle(sizeLabel) - middle(sizeBox))).toBeLessThanOrEqual(1);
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
  const field = page.getByRole('combobox', { name: 'Search pages, settings, teams and keys' });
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

test('what_belongs_together_stands_in_one_row', async ({ page }) => {
  await page.setViewportSize({ width: 1800, height: 970 });
  await signIn(page, seed().org_admin);
  const box = async (what: Locator) => (await what.boundingBox()) ?? { x: NaN, y: NaN, width: NaN, height: NaN };
  const middle = async (what: Locator) => box(what).then(({ y, height }) => y + height / 2);
  const button = (of: Locator | Page, key: string) => of.getByRole('button', { name: text(key), exact: true });

  // A list with nothing to narrow it by: its columns are chosen beside what else it offers.
  await page.goto(consoleUrl('/budgets'));
  await expect(button(page, 'kit.columns')).toBeVisible();
  expect(Math.abs((await middle(button(page, 'kit.columns'))) - (await middle(button(page, 'actions.reload'))))).toBeLessThanOrEqual(1);

  // A block of several: its title and what it offers.
  await page.goto(consoleUrl('/workflows'));
  const runs = page.getByRole('region', { name: text('blocks.workflows/runs'), exact: true });
  await expect(button(runs, 'actions.reload')).toBeVisible();
  expect(Math.abs((await middle(runs.getByRole('heading'))) - (await middle(button(runs, 'actions.reload'))))).toBeLessThanOrEqual(1);

  // Two conversations to compare stand beside each other, each as wide as the other.
  await page.goto(consoleUrl('/playground'));
  const [left, right] = ['left', 'right'].map((side) =>
    page.getByRole('region', { name: text(`pages.playground.${side}`), exact: true }),
  ) as [Locator, Locator];
  await expect(right).toBeVisible();
  const [one, other] = [await box(left), await box(right)];
  expect(other.y).toBe(one.y);
  expect(other.x).toBeGreaterThan(one.x + one.width);
  expect(Math.abs(other.width - one.width)).toBeLessThanOrEqual(1);
  await page.getByRole('link', { name: text('pages.playground.endpoint_matrix_chat_responses_messages_images_audio_embeddings_realtime') }).click();
  expect(await middle(button(page, 'actions.connect'))).toBe(await middle(button(page, 'actions.disconnect')));

  // On a phone what a title offers stands beside it, not against it.
  await page.setViewportSize({ width: 390, height: 844 });
  for (const [path, level] of [['/budgets', 1], ['/workflows', 3]] as const) {
    await page.goto(consoleUrl(path));
    const title = page.getByRole('main').getByRole('heading', { level }).first();
    const [icon] = [button(page, 'actions.reload').first().locator('svg')];
    await expect(icon).toBeVisible();
    const [said, drawn] = [await box(title), await box(icon)];
    if (Math.abs(said.y - drawn.y) < said.height) expect(drawn.x - said.x - said.width, path).toBeGreaterThanOrEqual(8);
  }
});

test('what_a_phone_shows_has_room_for_its_words', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await signIn(page, seed().admin);
  const open = async (path: string, name: string) => {
    await page.goto(consoleUrl(path));
    await page.getByRole('combobox', { name: text('kit.sections'), exact: true }).selectOption({ label: text(name) });
  };
  const linesOf = (what: Locator) =>
    what.evaluate((one) => {
      const words = document.createRange();
      words.selectNodeContents(one);
      return new Set([...words.getClientRects()].map(({ top }) => Math.round(top))).size;
    });

  // What was done is one word, and how long ago that was is read in one line.
  await open('/logs', 'pages.logs.audit_logs');
  const done = page.getByRole('main').getByRole('cell').getByRole('button').first();
  await expect(done).toBeVisible();
  expect(await linesOf(done)).toBe(1);
  expect(await linesOf(page.getByRole('main').getByRole('row').nth(1).locator('time'))).toBe(1);

  // What a role may do stands below its name, across the row.
  await open('/users', 'pages.users.roles');
  const role = page.getByRole('main').getByRole('row').nth(1);
  await expect(role).toBeVisible();
  expect(await role.evaluate((row) => row.getBoundingClientRect().height)).toBeLessThanOrEqual(100);

  // A value beside its name has at least as much room as that.
  await open('/tool-policies', 'pages.tool-policies.registry_and_default_policy');
  const options = page.getByRole('region', { name: text('blocks.tools/policy-options'), exact: true });
  await expect(options.getByRole('listitem').first()).toBeVisible();
  for (const option of await options.getByRole('listitem').all()) expect(await linesOf(option)).toBe(1);
});

test('a_long_name_of_a_model_leaves_the_message_box_in_view', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await signIn(page, seed().member);
  const id = 'provider/a-model-with-a-name-that-is-longer-than-a-phone-is-wide-2026-12-28';
  await page.route('**/v1/models', (route) => route.fulfill({ json: { data: [{ id }] } }));
  for (const path of ['/chat', '/playground']) {
    await page.goto(consoleUrl(path));
    const main = page.getByRole('main');
    await expect(main.getByRole('option', { name: id }).first()).toBeAttached();
    expect(await main.evaluate((one) => one.scrollWidth - one.clientWidth), path).toBeLessThanOrEqual(0);
    for (const label of await main.locator('label', { hasText: /^Model$/ }).all()) {
      expect(await label.evaluate((one) => one.scrollWidth - one.clientWidth), path).toBeLessThanOrEqual(0);
    }
    for (const button of await main.getByRole('button', { name: text('actions.send'), exact: true }).all()) {
      const box = await button.boundingBox();
      expect((box?.x ?? NaN) + (box?.width ?? NaN), path).toBeLessThanOrEqual(390);
    }
  }
});

test('a_field_for_a_picture_is_no_wider_than_the_form_above_it', async ({ page }) => {
  await page.setViewportSize({ width: 1800, height: 970 });
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/ui-theme'));
  const picture = page.getByLabel(text('uploads.logo'), { exact: true });
  await expect(picture).toBeVisible();
  const scheme = page.getByRole('main').getByRole('combobox').first();
  const right = async (what: Locator) => what.boundingBox().then((box) => (box?.x ?? NaN) + (box?.width ?? NaN));
  expect(await right(picture)).toBeLessThanOrEqual(await right(scheme));
});

test('the_column_of_a_group_stands_beside_the_page', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(consoleUrl('/teams'));
  const column = page.getByRole('navigation', { name: 'Access', exact: true });
  const title = page.getByRole('heading', { level: 1, name: 'Teams' });
  const group = page.getByRole('main').getByText('Access', { exact: true });
  await expect(title).toBeVisible();
  const at = await column.boundingBox();
  expect([at?.x, at?.width]).toEqual([0, 256]);
  expect((await page.getByRole('main').boundingBox())?.x).toBe(256);
  await expect(column).toHaveCSS('border-right-width', '1px');
  const open = column.getByRole('link', { name: 'Teams' });
  await expect(open).toHaveCSS('height', '36px');
  await expect(open).toHaveCSS('border-radius', '18px');
  expect(await open.evaluate((link) => getComputedStyle(link).backgroundColor)).not.toBe(
    await column.getByRole('link', { name: 'Users' }).evaluate((link) => getComputedStyle(link).backgroundColor),
  );
  // The column names the group: before the title its name is only read out.
  expect((await group.boundingBox())?.width).toBeLessThanOrEqual(1);

  // The settings are too many to be tabs: the column lists them below their page.
  await page.goto(consoleUrl('/admin-panel?section=plugin_list_and_enable'));
  const sections = page.getByRole('navigation', { name: 'Sections' });
  await expect(sections.getByRole('link')).toHaveCount(16);
  expect((await sections.boundingBox())?.width).toBeLessThan(256);
  // The one that is shown is marked over its whole row, whichever it is.
  const shown = sections.getByRole('listitem').filter({ has: page.locator('[aria-current]') });
  const marked = await shown.evaluate((item) => getComputedStyle(item).backgroundColor);
  expect(marked).not.toBe('rgba(0, 0, 0, 0)');
  const wide = (await shown.boundingBox())?.width;
  await sections.getByRole('link', { name: 'Identity providers' }).click();
  await expect(shown).toHaveText('Identity providers');
  await expect(shown).toHaveCSS('background-color', marked);
  expect((await shown.boundingBox())?.width).toBe(wide);

  // A window with no room for the column has the name above the title, and one control for the settings.
  await page.setViewportSize({ width: 600, height: 800 });
  await expect(sections.getByRole('combobox')).toBeVisible();
  await expect(sections.getByRole('link')).toHaveCount(0);
  await expect(page.getByRole('navigation', { name: 'Settings', exact: true })).toBeHidden();
  await page.goto(consoleUrl('/teams'));
  await expect(column).toBeHidden();
  const [above, below] = [await group.boundingBox(), await title.boundingBox()];
  expect(above?.width).toBeGreaterThan(20);
  expect((above?.y ?? 0) + (above?.height ?? 0)).toBeLessThanOrEqual(below?.y ?? 0);
  expect(above?.x).toBe(below?.x);
  expect((await page.getByRole('main').boundingBox())?.width).toBe(600);
});

test('narrow_navigation_opens_closes_and_returns_focus', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(consoleUrl('/teams'));
  const opener = page.getByRole('button', { name: 'Open the menu' });
  const tall = async (what: Locator) => expect((await what.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  await tall(opener);

  const nav = await openMenu(page);
  const menu = nav.getByRole('dialog');
  const box = await menu.boundingBox();
  expect([box?.x, box?.y, box?.width, box?.height]).toEqual([0, 0, 320, 844]);
  await nav.getByRole('button', { name: 'View all pages' }).click();
  // The pages of a group open below its row, once it is pressed: they push the next one down.
  const access = nav.getByRole('button', { name: 'Access', exact: true });
  const next = nav.getByRole('button', { name: 'Protection', exact: true });
  const teams = nav.getByRole('link', { name: 'Teams', exact: true });
  await access.focus();
  await expect(teams).toHaveCount(0);
  await access.click();
  await expect(teams).toBeVisible();
  await tall(teams);
  const row = await access.boundingBox();
  const first = await teams.boundingBox();
  expect(first?.y ?? 0).toBeGreaterThanOrEqual((row?.y ?? 0) + (row?.height ?? 0));
  expect((await next.boundingBox())?.y ?? 0).toBeGreaterThan(first?.y ?? Infinity);
  await access.click();
  await expect(teams).toHaveCount(0);

  await page.keyboard.press('Escape');
  await expect(menu).toHaveCount(0);
  await expect(opener).toBeFocused();

  await opener.click();
  await nav.getByRole('link', { name: 'Budgets', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Budgets' })).toBeVisible();
  await expect(menu).toHaveCount(0);
  await expect(opener).toBeFocused();

  // The keyboard does not leave the open menu: focus never goes behind it.
  await opener.click();
  await nav.getByRole('link', { name: 'Create API key' }).focus();
  await page.keyboard.press('Tab');
  await expect(nav.getByRole('button', { name: 'Close the menu' })).toBeFocused();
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
  const panel = page.getByRole('complementary', { name: 'Assistant' });
  const main = page.getByRole('main');
  // Its button is in the bar, which stays above the page however far that is scrolled.
  expect((await box(open)).bottom).toBeLessThanOrEqual((await box(main)).top);
  await page.setViewportSize({ width: 1440, height: 300 });
  await page.evaluate(() => window.scrollTo(0, 200));
  expect(await box(page.getByRole('banner'))).toEqual({ left: 0, right: 1440, top: 0, bottom: 56 });
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.setViewportSize({ width: 1440, height: 900 });

  await open.click();
  const beside = await box(panel);
  expect((await box(main)).right).toBeLessThanOrEqual(beside.left);
  expect(beside).toEqual({ left: beside.left, right: 1440, top: 56, bottom: 900 });
  await page.keyboard.press('ControlOrMeta+j');
  await expect(panel).toBeHidden();

  await page.setViewportSize({ width: 390, height: 844 });
  await open.click();
  expect(await box(panel)).toEqual({ left: 0, right: 390, top: 0, bottom: 844 });
});
