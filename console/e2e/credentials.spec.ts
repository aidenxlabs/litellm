import { expect, test } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openCreate, openSection } from './support/pages';

const SECTION = 'credentials_without_payload_readback';
const CANARY = 'sk-e2e-credential-canary-424242';

test('credential_create_shows_no_secret_afterwards', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/models-and-endpoints'));
  const section = await openSection(page, 'models-and-endpoints', SECTION);
  const panel = await openCreate(section);
  await panel.getByLabel('Name').fill('e2e-credential');
  // Without a provider it is a key for something else that the gateway calls.
  await panel.getByRole('radio', { name: 'API key' }).check();
  const payload = panel.getByRole('textbox', { name: 'API key', exact: true });
  // The payload goes into a masked field.
  await expect(payload).toHaveAttribute('type', 'password');
  await payload.fill(CANARY);
  await panel.getByRole('button', { name: 'Create' }).click();
  await expect(section.getByRole('cell').getByText('e2e-credential', { exact: true })).toBeVisible();
  // Nothing on the page holds the secret: not the form, not the list, not the reply shown.
  await expect(payload).toHaveCount(0);
  expect(await page.content()).not.toContain(CANARY);
  await page.reload();
  const reloaded = await openSection(page, 'models-and-endpoints', SECTION);
  await expect(reloaded.getByRole('cell').getByText('e2e-credential', { exact: true })).toBeVisible();
  expect(await page.content()).not.toContain(CANARY);
  // The gateway does not return it either.
  const listed = await page.request.get(`${seed().base_url}/admin/v1/credentials`);
  expect(listed.status()).toBe(200);
  expect(await listed.text()).not.toContain(CANARY);
});
