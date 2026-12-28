import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { definePageBatch, text } from './support/pages';

definePageBatch('usage');

const ORG = '01MAXCFFT8G21E2843WDGV08AQ';
const TEAMS = [
  { id: '01MAXCFFV112AFJNQXHQ36FDXR', name: 'search-production' },
  { id: '01MAXCFFV2FN6TRTVAYW1PD5WH', name: 'support' },
];

/** The spend of the last seven days, each of them the same: a great deal by the first team, less by the
 * other. */
async function openSpending(page: Page) {
  const days = Array.from({ length: 7 }, (_, back) => new Date(Date.now() - back * 86_400_000).toISOString().slice(0, 10));
  await signIn(page, seed().admin);
  await page.route('**/admin/v1/{organizations,teams,spend,budget-balances}?**', (route) => {
    const url = new URL(route.request().url());
    const scope = url.searchParams.get('scope_id');
    const row = { scope_id: scope, resource_kind: null, resource_id: null, provider: 'openai', user_id: null };
    const spent = scope === TEAMS[1]?.id ? { cost: '20000', requests: 900 } : { cost: '180000.5', requests: 81_234 };
    const whole = scope === ORG ? { cost: '200000.5', requests: 82_134 } : spent;
    const items: Record<string, unknown[]> = {
      organizations: [{ id: ORG, name: 'Acme' }],
      teams: TEAMS,
      spend: days.map((period_start) => ({ ...row, ...whole, period_start })),
      'budget-balances': [],
    };
    return route.fulfill({ json: { items: items[url.pathname.split('/').at(-1) ?? ''], next_cursor: null } });
  });
  await page.goto(consoleUrl('/usage'));
  const overview = page.getByRole('group', { name: text('widgets.spend_overview') });
  await overview.getByLabel(text('fields.period')).selectOption('week');
  const chart = overview.getByRole('group', { name: text('spend.byDay') });
  await expect(chart).toBeVisible();
  return { overview, chart };
}

test('the_spend_overview_fits_its_place', async ({ page }) => {
  const { overview, chart } = await openSpending(page);
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 });
    const lines = await overview.locator('.figures strong').evaluateAll((figures) =>
      figures.map((one) => Math.round(one.getBoundingClientRect().height / parseFloat(getComputedStyle(one).lineHeight))),
    );
    expect(lines, `the figures at ${width}`).toEqual([1, 1, 1]);
    const cut = await chart.locator('svg text').evaluateAll((marks) =>
      marks
        .filter((one) => {
          const [mark, drawing] = [one.getBoundingClientRect(), (one.closest('svg') as SVGElement).getBoundingClientRect()];
          return mark.top < drawing.top || mark.bottom > drawing.bottom || mark.left < drawing.left;
        })
        .map((one) => one.textContent),
    );
    expect(cut, `the marks of the axis at ${width}`).toEqual([]);
    const days = chart.locator('.bars > div');
    for (const at of [0, 3, 6]) {
      await days.nth(at).hover();
      const [read, card] = [await chart.locator('dl').boundingBox(), await overview.locator('.bar-chart').boundingBox()];
      expect(read?.x, `day ${at} at ${width}`).toBeGreaterThanOrEqual(card?.x ?? 0);
      expect((read?.x ?? 0) + (read?.width ?? 0), `day ${at} at ${width}`).toBeLessThanOrEqual((card?.x ?? 0) + (card?.width ?? 0));
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth), `the page at ${width}`).toBeLessThanOrEqual(width);
  }
});

test('a_day_of_the_chart_is_read_by_touch', async ({ browser }) => {
  const context = await browser.newContext({ hasTouch: true, viewport: { width: 390, height: 900 } });
  const page = await context.newPage();
  const { chart } = await openSpending(page);
  await chart.locator('.bars > div').nth(1).tap();
  const day = new Date(Date.now() - 5 * 86_400_000);
  const name = new Intl.DateTimeFormat('en', { dateStyle: 'medium', timeZone: 'UTC' }).format(day);
  await expect(chart.locator('dl')).toContainText(name);
  await context.close();
});
