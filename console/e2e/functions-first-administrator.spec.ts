import { randomUUID } from 'node:crypto';

import { expect } from '@playwright/test';
import type { Locator, Page } from '@playwright/test';

import { proves, refused, row, rows, send, unchanged, uuid } from './support/desk';
import type { Reply } from './support/desk';
import { consoleUrl, seed } from './support/gateway';
import type { Seed } from './support/gateway';
import { text } from './support/pages';

// The gateway of this file is new: nobody was seeded, and the page has to make the first administrator.
const WIZARD = 'login/bootstrap_wizard';
const PATH = '/admin/v1/bootstrap';
const EMAIL = 'made-on-the-page@example.test';
const PASSWORD = `Aa1-${randomUUID()}`;

const masterKey = (): string => (seed() as Seed & { master_key: string }).master_key;

const wizardOf = (page: Page): Locator => page.getByRole('form', { name: text('login.bootstrapTitle'), exact: true });

/** Opens the page to sign in on, once it knows whether the gateway has an administrator; whether it has. */
async function openLogin(page: Page): Promise<boolean> {
  const answered = page.waitForResponse((reply) => reply.url().endsWith('/ui/v1/config') && reply.ok());
  await page.goto(consoleUrl('/login'));
  const { bootstrap } = (await (await answered).json()) as { bootstrap: { initialized: boolean } };
  // The form to sign in with does not wait for the answer; the wizard is there or not once it is shown.
  await page.waitForLoadState('networkidle');
  return bootstrap.initialized;
}

/** Fills in the wizard and sends it; what the gateway answered. */
async function attempt(page: Page, master: string, email: string, password: string): Promise<Pick<Reply, 'status' | 'body'>> {
  const wizard = wizardOf(page);
  await wizard.getByLabel(text('fields.master_key'), { exact: true }).fill(master);
  await wizard.getByLabel(text('login.email'), { exact: true }).fill(email);
  await wizard.getByLabel(text('fields.new_password'), { exact: true }).fill(password);
  const answered = page.waitForResponse((reply) => reply.url().endsWith(PATH));
  await wizard.getByRole('button', { name: text('login.bootstrapSubmit'), exact: true }).click();
  const reply = await answered;
  return { status: reply.status(), body: await reply.json() };
}

async function nobodyIsMade(): Promise<void> {
  for (const table of ['users', 'bootstrap_state', 'organizations', 'teams', 'audit_log']) {
    expect(await rows(table), table).toEqual([]);
  }
}

proves(WIZARD, 'a_refused_attempt_makes_nobody', async (page) => {
  expect(await openLogin(page)).toBe(false);
  const wizard = wizardOf(page);
  const wrong = await attempt(page, `${masterKey()}-not`, EMAIL, PASSWORD);
  expect([wrong.status, wrong.body.error.code]).toEqual([401, 'unauthenticated']);
  await expect(wizard.getByRole('alert')).toContainText(wrong.body.error.code);
  await nobodyIsMade();
  const weak = await attempt(page, masterKey(), EMAIL, 'short');
  expect([weak.status, weak.body.error.code]).toEqual([400, 'invalid_request']);
  await expect(wizard.getByRole('alert')).toContainText(weak.body.error.code);
  await nobodyIsMade();
  // The browser does not send an address without `@`: the gateway is asked itself.
  await refused(page.request, 'POST', PATH, 400, 'invalid_request', {
    headers: { authorization: `Bearer ${masterKey()}` },
    body: { email: 'no-address', password: PASSWORD },
  });
  await refused(page.request, 'POST', PATH, 401, 'unauthenticated', { body: { email: EMAIL, password: PASSWORD } });
  await nobodyIsMade();
});

proves(WIZARD, 'the_first_administrator_is_made_once', async (page) => {
  expect(await openLogin(page)).toBe(false);
  const made = await attempt(page, masterKey(), EMAIL, PASSWORD);
  expect(made.status).toBe(201);
  await expect(page.getByRole('status').filter({ hasText: text('login.bootstrapDone') })).toBeVisible();
  const user = await row('users', {});
  expect(user).toMatchObject({
    id: uuid(made.body.user_id),
    email: EMAIL,
    platform_role: 'platform_admin',
    status: 'active',
    deleted_at: null,
  });
  expect(String(user['password_hash'])).toMatch(/^\$argon2id\$/);
  expect(await row('bootstrap_state', {})).toMatchObject({ id: 1, initialized_by_user_id: user['id'] });
  expect(await row('audit_log', { action: 'platform.bootstrap' })).toMatchObject({
    target_kind: 'user',
    target_id: made.body.user_id,
  });

  // The account signs in where the wizard was, which is gone for good.
  await page.getByLabel(text('login.email'), { exact: true }).fill(EMAIL);
  await page.getByLabel(text('login.password'), { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: text('login.submit'), exact: true }).click();
  await expect(page).not.toHaveURL(/\/login/);
  const me = await send(page.request, 'GET', '/admin/v1/me');
  expect([me.status, me.body.user_id]).toEqual([200, made.body.user_id]);
  await page.context().clearCookies();
  expect(await openLogin(page)).toBe(true);
  await expect(page.getByLabel(text('login.email'), { exact: true })).toBeVisible();
  await expect(wizardOf(page)).toHaveCount(0);

  await unchanged('bootstrap_state', {}, () =>
    unchanged('users', {}, () =>
      refused(page.request, 'POST', PATH, 409, 'already_initialized', {
        headers: { authorization: `Bearer ${masterKey()}` },
        body: { email: 'second@example.test', password: PASSWORD },
      }),
    ),
  );
});
