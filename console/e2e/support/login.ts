import { expect } from '@playwright/test';
import type { Locator, Page } from '@playwright/test';

import { consoleUrl } from './gateway';
import type { Credentials } from './gateway';

/** The menu of the console, opened; apart from the directory of a page's sections. */
export async function openMenu(page: Page): Promise<Locator> {
  await page.getByRole('button', { name: 'Open the menu' }).click();
  return page.getByRole('navigation', { name: 'Main navigation' });
}

/** The button that names the account: it is there once the caller is signed in. */
export const accountButton = (page: Page) => page.getByRole('button', { name: /^Account: / });

/** Counts Content-Security-Policy violations the page reports; read with `violations(page)`. */
export async function watchCsp(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const w = window as unknown as { __csp: string[] };
    w.__csp = [];
    document.addEventListener('securitypolicyviolation', (event) => {
      w.__csp.push(`${event.violatedDirective} ${event.blockedURI}`);
    });
  });
}

export function violations(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __csp?: string[] }).__csp ?? []);
}

/** Signs in through the real login form and waits for the signed-in shell. The console asks who the
 * caller is when it starts; that answer, a 401, has to be in before the form is sent: one that comes
 * after the sign-in signs the caller out again. */
export async function signIn(page: Page, who: Credentials): Promise<void> {
  const asked = page.waitForResponse((reply) => reply.url().endsWith('/admin/v1/me'));
  await page.goto(consoleUrl('/login'));
  await asked;
  await page.getByLabel('Email').fill(who.email);
  await page.getByLabel('Password').fill(who.password);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(accountButton(page)).toBeVisible();
}

/** Signs `who` in on `page`, whoever was before. */
export async function become(page: Page, who: Credentials): Promise<void> {
  await page.context().clearCookies();
  await signIn(page, who);
}
