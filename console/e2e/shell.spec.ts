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
    await expect(title).toHaveCSS('font-weight', '650');
    // The keys are one list, right under the title.
    if (path !== '/api-keys') {
      const section = main.getByRole('heading', { level: 2 }).first();
      await expect(section).toHaveCSS('font-size', '18px');
      await expect(section).toHaveCSS('font-weight', '650');
    }
    const button = main.getByRole('button').first();
    await expect(button).toHaveCSS('font-size', '13px');
    await expect(button).toHaveCSS('font-weight', '600');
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

/** The navigation reads as titles with their pages below (the approved design): what the browser shows. */
test('navigation_sets_the_pages_apart_from_their_groups', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/teams'));
  const nav = mainNavigation(page);
  const title = nav.getByRole('button', { name: 'Access' });
  const current = nav.getByRole('link', { name: 'Teams', exact: true });
  const other = nav.getByRole('link', { name: 'Budgets', exact: true });
  await expect(title).toHaveCSS('font-weight', '600');
  await expect(current).toHaveCSS('font-weight', '600');
  await expect(current).toHaveCSS('box-shadow', 'none');
  await expect(other).toHaveCSS('font-weight', '400');
  const colorOf = (one: Locator) => one.evaluate((element) => getComputedStyle(element).color);
  expect(await colorOf(current)).toBe(await colorOf(title));
  expect(await colorOf(other)).not.toBe(await colorOf(title));

  // The names of the pages begin where the name of their group does, right of its drawing.
  const wordsOf = (one: Locator) =>
    one.evaluate((element) => {
      const range = document.createRange();
      range.selectNodeContents([...element.childNodes].find((node) => node.nodeType === Node.TEXT_NODE) ?? element);
      const { left, top, bottom } = range.getBoundingClientRect();
      return { left, top, bottom };
    });
  expect((await wordsOf(other)).left).toBeCloseTo((await wordsOf(title)).left, 0);
  const drawing = await title.locator('svg').first().boundingBox();
  expect((drawing?.x ?? Infinity) + (drawing?.width ?? 0)).toBeLessThan((await wordsOf(title)).left);

  // Signing out stands beside who is signed in, not below.
  const account = nav.getByRole('group', { name: 'Account' });
  const role = await wordsOf(account.getByText('Platform admin'));
  const out = await account.getByRole('button', { name: 'Sign out' }).boundingBox();
  expect(out?.y ?? Infinity).toBeLessThan(role.bottom);
  expect(out?.x ?? 0).toBeGreaterThan(role.left);
  const change = await wordsOf(account.getByRole('link', { name: 'Change password' }));
  expect(change.bottom - change.top).toBeLessThan(24);
});

/** The WCAG contrast of a control's outline against what is behind the control. */
function outlineContrast(control: Locator): Promise<number> {
  return control.evaluate((element) => {
    const channels = (color: string): number[] => (color.match(/[\d.]+/g) ?? []).map(Number);
    const luminance = (color: string): number => {
      const [r = 0, g = 0, b = 0] = channels(color).map((value) => {
        const part = value / 255;
        return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    let behind = element.parentElement;
    while (behind !== null && (channels(getComputedStyle(behind).backgroundColor)[3] ?? 1) === 0) behind = behind.parentElement;
    const outline = luminance(getComputedStyle(element).borderTopColor);
    const ground = luminance(behind === null ? 'rgb(255, 255, 255)' : getComputedStyle(behind).backgroundColor);
    return (Math.max(outline, ground) + 0.05) / (Math.min(outline, ground) + 0.05);
  });
}

test('control_outlines_reach_three_to_one', async ({ page }) => {
  await signIn(page, seed().admin);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto(consoleUrl('/api-keys'));
    const main = page.getByRole('main');
    await expect(main.getByRole('textbox').first()).toBeVisible();
    const controls = [main.getByRole('textbox').first(), main.locator('button:not(.primary):visible').first()];
    for (const control of controls) expect(await outlineContrast(control), colorScheme).toBeGreaterThanOrEqual(3);
  }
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
  await tall(menu);

  await menu.click();
  await expect(menu).toHaveAttribute('aria-expanded', 'true');
  await expect(teams).toBeVisible();
  const box = await nav.boundingBox();
  expect([box?.x, box?.y, box?.width, box?.height]).toEqual([0, 0, 390, 844]);
  await tall(teams);
  await tall(nav.getByRole('button', { name: 'Access' }));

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
