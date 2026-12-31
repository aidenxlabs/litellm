import { expect, test } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { definePageBatch, openRow, openSection } from './support/pages';

definePageBatch('models');

const SECTION = 'group_and_deployment_crud_enable_disable';

test('a_deployment_takes_the_address_of_its_credential_and_keeps_it', async ({ page }) => {
  await signIn(page, seed().admin);
  const base = `${seed().base_url}/admin/v1`;
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '';
  const made = async (path: string, data: object) => {
    const reply = await page.request.post(`${base}/${path}`, { data, headers: { 'x-csrf-token': csrf, 'idempotency-key': crypto.randomUUID() } });
    expect(reply.status(), await reply.text()).toBe(201);
    return ((await reply.json()) as { id: string }).id;
  };
  const run = crypto.randomUUID();
  const group_id = await made('model-groups', { name: `e2e-address-${run}` });
  const foundry = (name: string) => ({
    name: `e2e-${name}-${run}`,
    kind: 'azure_api_key',
    allowed_provider: 'azure_ai',
    base_url: `https://${name}.services.ai.azure.com`,
    payload: { api_key: 'sk-e2e-address' },
  });
  const contoso = await made('credentials', foundry('contoso'));
  const fabrikam = await made('credentials', foundry('fabrikam'));

  await page.goto(consoleUrl('/models-and-endpoints'));
  let section = await openSection(page, 'models-and-endpoints', SECTION);
  // The groups come first, and what makes one is beside the title of the page.
  const create = page.locator('.title-actions').getByRole('button', { name: 'Create', exact: true });
  await create.or(section.getByRole('button', { name: 'Create', exact: true })).filter({ visible: true }).last().click();
  const form = section.getByRole('group', { name: 'Create', exact: true });
  await form.getByRole('combobox', { name: 'Model group' }).fill(`e2e-address-${run}`);
  await page.getByRole('option', { name: `e2e-address-${run}` }).click();
  await form.getByRole('combobox', { name: 'Provider', exact: true }).click();
  await page.getByRole('option', { name: /^Azure AI Foundry azure_ai\b/ }).click();
  await form.getByRole('combobox', { name: 'Upstream model' }).fill('gpt-5');
  await form.getByRole('combobox', { name: 'Credential (optional)' }).fill(`e2e-contoso-${run}`);
  await page.getByRole('option', { name: `e2e-contoso-${run}` }).click();
  await expect(form.getByText(`From the credential e2e-contoso-${run}.`, { exact: true })).toBeVisible();
  // The gateway writes the address as a URL: with the slash of its root.
  await expect(form.getByRole('textbox', { name: 'Address', exact: true })).toHaveValue('https://contoso.services.ai.azure.com/');
  await form.getByRole('button', { name: 'Create', exact: true }).click();

  const stored = async () => {
    const reply = await page.request.get(`${base}/deployments?group_id=${group_id}`);
    expect(reply.status(), await reply.text()).toBe(200);
    const { items } = (await reply.json()) as { items: { id: string; endpoint: { base_url: string }; credential_id: string }[] };
    return items;
  };
  await expect
    .poll(stored)
    .toMatchObject([{ endpoint: { base_url: 'https://contoso.services.ai.azure.com/' }, credential_id: contoso }]);

  // It is its own from then on: with another credential it changes when the reader says so.
  const [deployment] = await stored();
  await page.reload();
  section = await openSection(page, 'models-and-endpoints', SECTION);
  const edit = (await openRow(section, deployment?.id ?? '')).getByRole('form', { name: 'Save changes', exact: true });
  const address = edit.getByRole('textbox', { name: 'Address', exact: true });
  await expect(address).toHaveValue('https://contoso.services.ai.azure.com/');
  await edit.getByRole('combobox', { name: 'Credential (optional)' }).fill(`e2e-fabrikam-${run}`);
  await page.getByRole('option', { name: `e2e-fabrikam-${run}` }).click();
  const take = edit.getByRole('button', { name: 'Use the address of the credential', exact: true });
  await expect(take).toBeVisible();
  await expect(address).toHaveValue('https://contoso.services.ai.azure.com/');
  await take.click();
  await expect(address).toHaveValue('https://fabrikam.services.ai.azure.com/');
  await edit.getByRole('button', { name: 'Save changes', exact: true }).click();
  await expect
    .poll(stored)
    .toMatchObject([{ endpoint: { base_url: 'https://fabrikam.services.ai.azure.com/' }, credential_id: fabrikam }]);
});
