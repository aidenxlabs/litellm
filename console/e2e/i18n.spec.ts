import { expect, test } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { violations, watchCsp } from './support/login';

test('switches_language_live_across_login_topbar_and_reload', async ({ page }) => {
  await watchCsp(page);
  const me = page.waitForResponse((reply) => reply.url().endsWith('/admin/v1/me'));
  await page.goto(consoleUrl('/login'));
  await me;

  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
  await expect(page.getByRole('navigation')).toHaveCount(0);

  await page.getByRole('button', { name: 'Language' }).click();
  await page.getByRole('menuitemradio', { name: '简体中文' }).click();

  await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await expect(page).toHaveTitle('LiteLLM 控制台');
  await expect(page.getByRole('heading', { level: 1, name: '登录' })).toBeVisible();

  const { admin } = seed();
  await page.getByLabel('邮箱').fill(admin.email);
  await page.getByLabel('密码').fill(admin.password);
  await page.getByRole('button', { name: '登录' }).click();
  await expect(page.getByRole('button', { name: /^账户：/ })).toBeVisible();

  await page.goto(consoleUrl('/teams'));
  await expect(page.getByRole('heading', { level: 1, name: '团队' })).toBeVisible();

  await page.reload();
  await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await expect(page.getByRole('heading', { level: 1, name: '团队' })).toBeVisible();

  await page.getByRole('button', { name: '语言' }).click();
  await page.getByRole('menuitemradio', { name: 'English' }).click();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(page).toHaveTitle('LiteLLM Console');
  await expect(page.getByRole('heading', { level: 1, name: 'Teams' })).toBeVisible();
  expect(await violations(page)).toEqual([]);
});

test('follows_zh_cn_browser_locale_when_site_default_is_auto_and_fits_mobile', async ({ browser }) => {
  const context = await browser.newContext({
    locale: 'zh-CN',
    viewport: { width: 390, height: 844 },
  });
  const page = await context.newPage();
  await page.route('**/ui/v1/config', async (route) => {
    const response = await route.fetch();
    const body = (await response.json()) as Record<string, unknown>;
    await route.fulfill({
      status: response.status(),
      headers: response.headers(),
      body: JSON.stringify({ ...body, default_language: 'auto' }),
    });
  });

  const me = page.waitForResponse((reply) => reply.url().endsWith('/admin/v1/me'));
  await page.goto(consoleUrl('/login'));
  await me;

  await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await expect(page.getByRole('heading', { level: 1, name: '登录' })).toBeVisible();
  const loginLangBtn = page.getByRole('button', { name: '语言' });
  expect((await loginLangBtn.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);

  const { admin } = seed();
  await page.getByLabel('邮箱').fill(admin.email);
  await page.getByLabel('密码').fill(admin.password);
  await page.getByRole('button', { name: '登录' }).click();
  await expect(page.getByRole('button', { name: /^账户：/ })).toBeVisible();

  await page.goto(consoleUrl('/teams'));
  await expect(page.getByRole('heading', { level: 1, name: '团队' })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
  await context.close();
});
