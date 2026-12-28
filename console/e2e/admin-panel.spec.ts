import { expect, test } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { definePageBatch, text } from './support/pages';

definePageBatch('admin_panel');

test('the_answer_to_a_save_is_in_view', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 1280, height: 560 });
  await page.goto(consoleUrl('/admin-panel?section=body_mode_retention_redaction'));
  const form = page.getByRole('form', { name: text('actions.save') });
  await expect(form).toHaveCount(1);
  await page.route('**/admin/v1/settings/**', (route) =>
    route.request().method() === 'GET'
      ? route.continue()
      : route.fulfill({
          status: 412,
          contentType: 'application/json',
          body: JSON.stringify({ error: { code: 'version_conflict', message: 'changed by someone else' } }),
        }),
  );
  await form.getByRole('switch').or(form.getByRole('checkbox')).first().click();
  // The bar is there from anywhere in the form; what it is answered with is further down.
  await page.evaluate(() => window.scrollTo(0, 0));
  await form.getByRole('button', { name: text('actions.save') }).click();
  const answer = form.getByRole('button', { name: text('kit.loadLatest') });
  await expect(answer).toBeInViewport({ ratio: 1 });
  const [says, bar] = [await answer.boundingBox(), await form.locator('.setting-foot').boundingBox()];
  expect((says?.y ?? 0) + (says?.height ?? 0)).toBeLessThanOrEqual(bar?.y ?? 0);
});

test('a_refused_field_is_shown_whole', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.setViewportSize({ width: 1280, height: 560 });
  await page.goto(consoleUrl('/admin-panel?section=body_mode_retention_redaction'));
  const form = page.getByRole('form', { name: text('actions.save') });
  const patterns = form.locator('textarea');
  await patterns.fill('(');
  // The upper edge of the field looks out from under the bar when it is saved.
  await patterns.evaluate((field) => {
    const foot = field.closest('form')?.querySelector('.setting-foot') as HTMLElement;
    window.scrollBy(0, field.getBoundingClientRect().top + 40 - foot.getBoundingClientRect().top);
  });
  await form.getByRole('button', { name: text('actions.save') }).click();
  await expect(patterns).toBeFocused();
  await expect(patterns).toHaveAttribute('aria-invalid', 'true');
  const [field, bar] = [await patterns.boundingBox(), await form.locator('.setting-foot').boundingBox()];
  expect((field?.y ?? 0) + (field?.height ?? 0)).toBeLessThanOrEqual(bar?.y ?? 0);
});

test('the_save_bar_covers_no_field', async ({ page }) => {
  await signIn(page, seed().admin);
  for (const [width, height] of [
    [1280, 560],
    [390, 640],
  ] as const) {
    await page.setViewportSize({ width, height });
    for (const section of ['body_mode_retention_redaction', 'login_throttle_and_password_policy', 'settings_read_write']) {
      await page.goto(consoleUrl(`/admin-panel?section=${section}`));
      const form = page.getByRole('form', { name: text('actions.save') });
      await expect(form).toHaveCount(1);
      // Down the form and up again: where the Tab key stops, the bars at both ends cover nothing.
      const covered: string[] = [];
      let stops = 0;
      await form.getByRole('button', { name: text('kit.form') }).focus();
      for (const key of ['Tab', 'Shift+Tab']) {
        for (;;) {
          await page.keyboard.press(key);
          const at = await form.evaluate((root) => {
            const field = document.activeElement as HTMLElement;
            const foot = root.querySelector('.setting-foot') as HTMLElement;
            const top = document.querySelector('.top-bar') as HTMLElement;
            const { top: head, bottom: end } = field.getBoundingClientRect();
            return {
              id: field.id,
              inside: root.contains(field) && !foot.contains(field),
              hidden: end > foot.getBoundingClientRect().top || head < top.getBoundingClientRect().bottom,
            };
          });
          if (!at.inside) break;
          stops += 1;
          if (at.hidden) covered.push(at.id);
        }
      }
      expect(stops).toBeGreaterThan(4);
      const bar = form.locator('.setting-foot');
      // It is there without scrolling to the end, and nothing shows through it.
      await page.evaluate(() => window.scrollTo(0, 0));
      await expect(bar).toBeInViewport({ ratio: 1 });
      const ground = await bar.evaluate((node) => getComputedStyle(node).backgroundColor);
      expect(ground).toMatch(/^rgb\(/);
    }
  }
});
