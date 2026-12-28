import { expect, test } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openSection } from './support/pages';

const LIST = 'crud_versions_environments';

test('prompt_page_offers_create_to_a_writer_only', async ({ page }) => {
  await signIn(page, seed().admin);
  await page.goto(consoleUrl('/prompts'));
  await openSection(page, 'prompts', LIST);
  // Beside the title of the page, with what else its leading list offers.
  const create = page.getByRole('main').getByRole('button', { name: 'Create' });
  await expect(create).toBeVisible();
  await page.getByRole('button', { name: 'Sign out' }).click();
  await signIn(page, seed().member);
  await page.goto(consoleUrl('/prompts'));
  await expect(page.getByRole('heading', { level: 1, name: 'Prompts' })).toBeVisible();
  await openSection(page, 'prompts', LIST);
  await expect(page.getByRole('main').getByRole('table')).toBeVisible();
  await expect(create).toHaveCount(0);
});
