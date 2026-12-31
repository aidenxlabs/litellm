import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openCreate, openRow, openSection } from './support/pages';

/** What is made for a case goes to the gateway as the page itself sends it: the cookie of the session, and its token. */
async function made(page: Page, path: string, data: object): Promise<string> {
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '';
  const reply = await page.request.post(`${seed().base_url}${path}`, {
    data,
    headers: { 'x-csrf-token': csrf, 'idempotency-key': crypto.randomUUID() },
  });
  expect(reply.status(), await reply.text()).toBe(201);
  return ((await reply.json()) as { id: string }).id;
}

async function read<T>(page: Page, path: string): Promise<T> {
  const reply = await page.request.get(`${seed().base_url}${path}`);
  expect(reply.status(), await reply.text()).toBe(200);
  return (await reply.json()) as T;
}

test('a_deployment_is_made_of_a_provider_and_a_model_that_are_offered', async ({ page }) => {
  await signIn(page, seed().admin);
  const group = `e2e-offered-${crypto.randomUUID()}`;
  const group_id = await made(page, '/admin/v1/model-groups', { name: group });
  await page.goto(consoleUrl('/models-and-endpoints'));
  const section = await openSection(page, 'models-and-endpoints', 'group_and_deployment_crud_enable_disable');
  // The groups come first, and what makes one is beside the title of the page.
  const create = page.locator('.title-actions').getByRole('button', { name: 'Create', exact: true });
  await create.or(section.getByRole('button', { name: 'Create', exact: true })).filter({ visible: true }).last().click();
  const form = section.getByRole('group', { name: 'Create', exact: true });

  await form.getByRole('combobox', { name: 'Model group' }).fill(group);
  await page.getByRole('option', { name: group }).click();
  await form.getByRole('combobox', { name: 'Provider' }).fill('anthropic');
  await page.getByRole('option', { name: /^Anthropic anthropic/ }).click();
  // The models are those the price catalog of this gateway has for the provider.
  const model = form.getByRole('combobox', { name: 'Upstream model' });
  await model.fill('claude-haiku-4-5');
  const { models } = await read<{ models: string[] }>(page, '/admin/v1/meta/models?provider=anthropic');
  const offered = models.filter((name) => name.includes('claude-haiku-4-5'));
  expect(offered).toContain('claude-haiku-4-5');
  await expect(page.getByRole('listbox').getByRole('option')).toHaveText(offered);
  await page.getByRole('option', { name: 'claude-haiku-4-5', exact: true }).click();
  await expect(model).toHaveValue('claude-haiku-4-5');
  const tags = form.getByLabel('Tags', { exact: true });
  for (const tag of ['e2e, one', 'e2e-two', 'e2e-three']) {
    await tags.fill(tag);
    await tags.press('Enter');
  }
  await form.getByRole('button', { name: 'Remove e2e-two', exact: true }).click();
  await form.getByRole('button', { name: 'Create', exact: true }).click();

  await expect
    .poll(async () => {
      const { items } = await read<{ items: { model_group_id: string }[] }>(page, `/admin/v1/deployments?group_id=${group_id}`);
      return items;
    })
    .toMatchObject([
      { model_group_id: group_id, provider: 'anthropic', upstream_model: 'claude-haiku-4-5', tags: ['e2e, one', 'e2e-three'] },
    ]);
});

test('a_project_is_limited_to_models_and_tools_that_are_chosen', async ({ page }) => {
  await signIn(page, seed().admin);
  const group = `e2e-chosen-${crypto.randomUUID()}`;
  await made(page, '/admin/v1/model-groups', { name: group });
  const project = await made(page, '/admin/v1/projects', { team_id: seed().member.team_id, name: `e2e-${crypto.randomUUID()}` });
  await page.goto(consoleUrl('/projects'));
  const section = await openSection(page, 'projects', 'crud');
  const form = (await openRow(section, project)).getByRole('form', { name: 'Save changes' });
  await form.getByRole('combobox', { name: 'Allowed models' }).fill(group);
  await page.getByRole('option', { name: group, exact: true }).click();
  await form.getByRole('group', { name: 'Allowed harnesses' }).getByLabel('Claude Code', { exact: true }).check();
  await form.getByRole('button', { name: 'Save changes' }).click();
  await expect
    .poll(() => read(page, `/admin/v1/projects/${project}`))
    .toMatchObject({ allowed_models: [group], allowed_harnesses: ['claude_code'] });
});

test('a_limit_policy_is_filled_in_and_edited_field_by_field', async ({ page }) => {
  interface Template {
    id: string;
    name: string;
    policy: { budget: { hard_limit: string; period: string }; rate: { rpm: number; tpm?: number | null } };
  }
  const name = `e2e-limits-${crypto.randomUUID()}`;
  const held = async () => (await read<{ items: Template[] }>(page, '/admin/v1/limit-policy-templates?limit=200')).items.find((one) => one.name === name);
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/budgets'));
  const section = await openSection(page, 'budgets', 'template_crud');
  const form = await openCreate(section);
  await form.getByLabel('Name', { exact: true }).fill(name);
  await form.getByLabel('Budget', { exact: true }).fill('12.50');
  await form.getByLabel('Requests a minute', { exact: true }).fill('60');
  await form.getByRole('button', { name: 'Create', exact: true }).click();
  await expect.poll(async () => (await held())?.policy.rate.rpm).toBe(60);
  const template = (await held()) as Template;
  expect(Number(template.policy.budget.hard_limit)).toBe(12.5);
  expect(template.policy.budget.period).toBe('month');

  // What it is comes back in the fields it was typed in; one is changed, and the others stay.
  const edit = (await openRow(section, template.id)).getByRole('form', { name: 'Save changes' });
  await expect(edit.getByLabel('Requests a minute', { exact: true })).toHaveValue('60');
  await edit.getByLabel('Requests a minute', { exact: true }).fill('90');
  await edit.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(async () => (await held())?.policy.rate.rpm).toBe(90);
  expect((await held())?.policy.budget).toEqual(template.policy.budget);
});

test.describe('in a time zone of its own', () => {
  test.use({ timezoneId: 'Asia/Shanghai' });

  test('an_instant_is_chosen_in_the_time_zone_of_the_reader_and_taken_away_again', async ({ page }) => {
    interface Adjustment {
      id: string;
      margin: string | null;
      effective_from: string;
      effective_to: string | null;
    }
    const mine = async () =>
      (await read<{ items: Adjustment[] }>(page, '/admin/v1/cost-adjustments?limit=200')).items.find((one) => Number(one.margin) === 0.0421);
    await signIn(page, seed().admin);
    await page.goto(consoleUrl('/cost-tracking'));
    const section = await openSection(page, 'cost-tracking', 'margin_and_discount');
    const form = await openCreate(section);
    // An adjustment is of a provider or of a model group.
    await form.getByRole('combobox', { name: 'Provider' }).fill('anthropic');
    await page.getByRole('option', { name: /^Anthropic anthropic/ }).click();
    await form.getByLabel('Margin', { exact: true }).fill('0.0421');
    await form.getByLabel('Effective from', { exact: true }).fill('2027-03-01T08:00');
    await form.getByLabel('Effective to', { exact: true }).fill('2027-04-01T08:00');
    await form.getByRole('button', { name: 'Create', exact: true }).click();
    await expect.poll(async () => (await mine())?.effective_from).toBeDefined();
    const adjustment = (await mine()) as Adjustment;
    expect(new Date(adjustment.effective_from).toISOString()).toBe('2027-03-01T00:00:00.000Z');
    expect(new Date(adjustment.effective_to ?? '').toISOString()).toBe('2027-04-01T00:00:00.000Z');

    const edit = (await openRow(section, adjustment.id)).getByRole('form', { name: 'Save changes' });
    await expect(edit.getByLabel('Effective from', { exact: true })).toHaveValue('2027-03-01T08:00');
    await edit.getByLabel('Effective to', { exact: true }).fill('');
    await edit.getByRole('button', { name: 'Save changes' }).click();
    await expect.poll(async () => (await mine())?.effective_to ?? null).toBeNull();
    expect((await mine())?.effective_from).toBe(adjustment.effective_from);
  });
});
