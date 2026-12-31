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

test('credential_of_azure_ai_foundry_keeps_its_address', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/models-and-endpoints'));
  const section = await openSection(page, 'models-and-endpoints', SECTION);
  const panel = await openCreate(section);
  await panel.getByRole('combobox', { name: 'Provider' }).click();
  await page.getByRole('option', { name: /^Azure AI Foundry azure_ai\b/ }).click();
  await panel.getByLabel('Official address').selectOption('resource');
  await panel.getByLabel('Resource name').fill('contoso');
  await expect(panel.getByRole('textbox', { name: 'Address', exact: true })).toHaveValue('https://contoso.services.ai.azure.com');
  await panel.getByRole('radio', { name: 'Azure API key' }).check();
  await panel.getByRole('textbox', { name: 'API key', exact: true }).fill(CANARY);
  await panel.getByLabel('Name', { exact: true }).fill('e2e-foundry');
  await panel.getByRole('button', { name: 'Create' }).click();
  await expect(section.getByRole('cell').getByText('e2e-foundry', { exact: true })).toBeVisible();
  // The gateway writes the address as a URL: with the slash of its root.
  const listed = await page.request.get(`${seed().base_url}/admin/v1/credentials`);
  expect(listed.status()).toBe(200);
  const { items } = (await listed.json()) as { items: readonly { name: string; base_url: string | null }[] };
  expect(items.find(({ name }) => name === 'e2e-foundry')?.base_url).toBe('https://contoso.services.ai.azure.com/');
});
