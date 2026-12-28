import { expect, test } from '@playwright/test';
import type { Locator, Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openSection, rowAction } from './support/pages';

const CREATE = 'create_incl_service_account_and_agent_key';
const ROTATE = 'rotate_claim_block_unblock_revoke';

async function secretShown(scope: Locator | Page): Promise<string> {
  const notice = scope.getByRole('status', { name: 'Secret shown once' });
  await expect(notice).toBeVisible();
  const secret = (await notice.locator('code').textContent()) ?? '';
  expect(secret.length).toBeGreaterThan(8);
  await notice.getByRole('button', { name: 'I have copied it' }).click();
  await expect(notice).toBeHidden();
  return secret;
}

// A key's owner must be a member of its team: the keys are made by the organization administrator,
// who is one; the platform administrator holds no membership.
test('api_key_create_shows_the_secret_once_and_never_after_reload', async ({ page }) => {
  await signIn(page, seed().org_admin);
  await page.goto(consoleUrl('/api-keys'));
  const section = await openSection(page, 'api-keys', CREATE);
  await page.getByRole('link', { name: 'Create key', exact: true }).click();
  const form = page.getByRole('form', { name: 'Create API key', exact: true });
  await form.getByLabel('Name', { exact: true }).fill('e2e-secret-once');
  await form.getByLabel('Team', { exact: true }).fill(seed().org_admin.team_id);
  await form.getByRole('button', { name: 'Create', exact: true }).click();
  const secret = await secretShown(page);
  const made = section.getByRole('row').filter({ hasText: 'e2e-secret-once' });
  await expect(made).toContainText(`sk-${secret.slice(3, 11)}…`);
  await expect(made).toContainText('No use recorded');
  await expect(made).toContainText('$0.00');
  await page.reload();
  await expect(page.getByRole('heading', { level: 1, name: 'API keys' })).toBeVisible();
  expect(await page.content()).not.toContain(secret);
});

test('api_key_rotate_shows_the_new_secret_once', async ({ page }) => {
  await signIn(page, seed().org_admin);
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf');
  const made = await page.request.post(`${seed().base_url}/admin/v1/keys`, {
    data: { team_id: seed().org_admin.team_id, name: 'e2e-rotate', scopes: ['inference'] },
    headers: { 'x-csrf-token': csrf?.value ?? '', 'idempotency-key': `e2e-${Date.now()}` },
  });
  expect(made.status()).toBe(201);
  const keyId = ((await made.json()) as { key_id: string }).key_id;
  await page.goto(consoleUrl('/api-keys'));
  const section = await openSection(page, 'api-keys', ROTATE);
  await (await rowAction(section, 'rotate', keyId)).click();
  await page.getByRole('button', { name: 'Confirm' }).click();
  const secret = await secretShown(section);
  await page.reload();
  expect(await page.content()).not.toContain(secret);
});
