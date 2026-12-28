import { expect, test } from '@playwright/test';
import type { APIRequestContext, Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openRow, openSection, signOut } from './support/pages';

const SECTION = 'request_logs_filter_detail_session_body_permission';
const MARKER = '<script>window.__e2ePwned = 1</script>';

interface Row {
  request_id: string;
  body_stored: boolean;
}

async function csrfOf(context: { cookies: () => Promise<{ name: string; value: string }[]> }): Promise<string> {
  return (await context.cookies()).find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '';
}

/** A member's request that the gateway refuses (no such model) while bodies are kept. */
async function plantRequest(page: Page, request: APIRequestContext): Promise<string> {
  const base = seed().base_url;
  const csrf = await csrfOf(page.context());
  const current = await page.request.get(`${base}/admin/v1/settings/request-logging`);
  const etag = current.headers()['etag'];
  const put = await page.request.put(`${base}/admin/v1/settings/request-logging`, {
    data: { body_mode: 'all' },
    headers: { 'x-csrf-token': csrf, ...(etag === undefined ? {} : { 'if-match': etag }) },
  });
  expect(put.status()).toBe(200);
  const login = await request.post(`${base}/auth/v1/local/login`, {
    data: { email: seed().member.email, password: seed().member.password },
  });
  expect(login.status()).toBeLessThan(300);
  const memberCsrf = (await request.storageState()).cookies.find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '';
  const key = await request.post(`${base}/admin/v1/me/playground-keys`, {
    data: { team_id: seed().member.team_id },
    headers: { 'x-csrf-token': memberCsrf },
  });
  expect(key.status()).toBe(201);
  const secret = ((await key.json()) as { secret: string }).secret;
  const refuse = () =>
    request.post(`${base}/v1/chat/completions`, {
      data: { model: 'no-such-model', messages: [{ role: 'user', content: MARKER }] },
      headers: { authorization: `Bearer ${secret}` },
    });
  expect((await refuse()).status()).toBeGreaterThanOrEqual(400);
  const from = new Date(Date.now() - 24 * 3600_000).toISOString();
  const to = new Date(Date.now() + 3600_000).toISOString();
  let found = '';
  await expect
    .poll(
      async () => {
        const listed = await page.request.get(
          `${base}/admin/v1/request-logs?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`,
        );
        const rows = ((await listed.json()) as { items?: Row[] }).items ?? [];
        found = rows.find((row) => row.body_stored)?.request_id ?? '';
        // A policy takes effect on the request path at the next refresh of its cache, so a request
        // made right after the write may predate it: the refused request is made again until one is kept.
        if (found === '') await refuse();
        return found;
      },
      { timeout: 30_000 },
    )
    .not.toBe('');
  return found;
}

test('request_log_body_view_is_for_the_platform_admin_only', async ({ page, request }) => {
  await signIn(page, seed().admin);
  const requestId = await plantRequest(page, request);
  await page.goto(consoleUrl('/logs'));
  const section = await openSection(page, 'logs', SECTION);
  const panel = await openRow(section, requestId);
  await panel.getByRole('button', { name: 'View body' }).click();
  await expect(section.locator('pre')).toContainText(MARKER);
  // The body is text: nothing in it ran or became markup.
  expect(await section.locator('pre script').count()).toBe(0);
  expect(await page.evaluate(() => (window as unknown as { __e2ePwned?: number }).__e2ePwned)).toBeUndefined();

  await signOut(page);
  await signIn(page, seed().org_admin);
  await page.goto(consoleUrl('/logs'));
  const orgSection = await openSection(page, 'logs', SECTION);
  const orgPanel = await openRow(orgSection, requestId);
  await orgPanel.getByText('All recorded fields').click();
  await expect(orgPanel.getByRole('term').getByText('Request ID', { exact: true })).toHaveCount(2);
  await expect(orgPanel.getByRole('button', { name: 'View body' })).toHaveCount(0);
  const denied = await page.request.get(`${seed().base_url}/admin/v1/request-logs/${requestId}/body`);
  expect(denied.status()).toBe(403);
});

test('a_request_is_read_on_a_phone', async ({ page, request }) => {
  await signIn(page, seed().admin);
  const requestId = await plantRequest(page, request);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(consoleUrl('/logs'));
  const section = page.getByRole('region', { name: 'Request logs' });
  const opener = section.getByRole('button', { name: new RegExp(` ${requestId}$`) });
  await expect(opener).toHaveText('No such model: no-such-model');
  await expect(section.getByRole('columnheader')).toHaveText(['Result', 'Time', 'What happened', 'Status']);
  // The key stands below what happened, and the row is as wide as the phone.
  await expect(opener.locator('..')).toContainText('playground');
  const frame = section.locator('.table-scroll');
  expect(await frame.evaluate((one) => one.scrollWidth - one.clientWidth)).toBe(0);
  const lines = await section.locator('td time').first().evaluate((one) => one.getClientRects().length);
  expect(lines).toBe(1);

  await opener.click();
  const panel = page.getByRole('group', { name: /^Request at / });
  await expect(panel.getByText('404', { exact: true }).first()).toBeVisible();
  for (const name of ['Copy the request ID', 'Close', 'View body']) {
    const box = await panel.getByRole('button', { name }).boundingBox();
    expect(Math.min(box?.height ?? 0, name === 'View body' ? 44 : (box?.width ?? 0)), name).toBeGreaterThanOrEqual(44);
  }
  expect(await panel.evaluate((one) => one.scrollWidth - one.clientWidth)).toBe(0);
});
