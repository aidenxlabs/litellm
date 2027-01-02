import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ApiError } from '../api/errors';
import { dataPlaneRequest, request, runtime } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { renderApp, signIn, strictI18n } from '../test/harness';
import {
  SOME_ID,
  chooseFor,
  closePanel,
  definePageCases,
  entryOf,
  headings,
  offeredIn,
  openAs,
  openCreate,
  openRow,
  plantSecrets,
  rowAction,
  say,
  searchList,
  sectionOf,
  setFilter,
  settled,
  words,
} from '../test/pages';
import { panelsOf } from './kit/types';
import { defaultWindow, localOf, presetsOf, windowFault, windowOf, windowQuery } from './kit/window';
import { specs } from './registry';
import {
  DEFAULT_PROMPT,
  DEFAULT_SCHEMA,
  DEFAULTS,
  EvaluationSettings,
  readSettings,
  storageKey,
} from './widgets/EvaluationSettings';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

const PAGES = [
  'home',
  'usage',
  'model-insights',
  'logs',
  'cost-optimization',
  'guardrails-monitor',
  'tool-policies',
  'lens',
] as const;

const LOGS = 'request_logs_filter_detail_session_body_permission';

interface LogRow {
  request_id: string;
  body_stored: boolean;
}

const SPEND_TAB = 'cost_models_keys_users_mcp_endpoints_errors_tabs';

/** An id as the gateway makes them, that tells what it is of. */
const idOf = (name: string) => name.toUpperCase().replace(/[^0-9A-HJKMNP-TV-Z]/g, '0').padEnd(26, '0');

const today = () => new Date().toISOString().slice(0, 10);

type Spent = { cost: string; requests?: number } & Record<string, unknown>;

/** A gateway that lists these organizations and teams and has this spend, which no management route can
 * make. `spent` answers for a scope (`team:<id>`) and a grouping with rows of today; a number is the status
 * of a refusal. `asked` holds what was read of them, `busiest` how many reads were under way at most. */
function stubSpending({
  orgs = ['Acme'],
  teams = {},
  spent,
  budgets = {},
  me = {},
  users = [],
  models = {},
}: {
  orgs?: readonly string[];
  teams?: Readonly<Record<string, readonly string[]>>;
  spent: (scope: string, group: string, cursor: string | null) => readonly Spent[] | { items: readonly Spent[]; next: string } | number;
  budgets?: Readonly<Record<string, readonly Record<string, unknown>[]>>;
  me?: Record<string, unknown>;
  users?: readonly string[];
  models?: Readonly<Record<string, string>>;
}): { asked: URL[]; busiest: () => number } {
  const asked: URL[] = [];
  let [open, most] = [0, 0];
  const live = runtime.fetch;
  const named = (names: readonly string[]) => names.map((name) => ({ id: idOf(name), name }));
  runtime.fetch = async (input, init) => {
    const url = new URL(String(input));
    const answer = (body: unknown, status = 200) =>
      new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
    const items = (list: readonly unknown[], next: string | null = null) => answer({ items: list, next_cursor: next });
    const query = (name: string) => url.searchParams.get(name);
    const scope = `${String(query('scope_type'))}:${String(query('scope_id'))}`;
    switch (url.pathname) {
      case '/admin/v1/me': {
        const resp = await live(input, init);
        return resp.ok ? answer({ ...((await resp.json()) as object), ...me }) : resp;
      }
      case '/admin/v1/organizations':
        return items(named(orgs));
      case '/admin/v1/teams':
        return items(Object.entries(teams).flatMap(([org, of]) => (query('org_id') === null || query('org_id') === idOf(org) ? named(of) : [])));
      case '/admin/v1/users':
        return items(users.map((email) => ({ id: idOf(email), email })));
      case '/admin/v1/model-groups':
        return items(Object.entries(models).map(([id, name]) => ({ id, name })));
      case '/admin/v1/budget-balances':
      case '/admin/v1/spend': {
        asked.push(url);
        most = Math.max(most, (open += 1));
        await new Promise((passed) => setTimeout(passed, 2));
        open -= 1;
        if (url.pathname.endsWith('balances')) return items(budgets[scope] ?? []);
        const rows = spent(scope, query('group_by') ?? 'resource', query('cursor'));
        if (typeof rows === 'number') return answer({ error: { code: 'persistence_unavailable', message: 'not now' } }, rows);
        const [list, next] = 'next' in rows ? [rows.items, rows.next] : [rows, null];
        const whole = { scope_id: query('scope_id'), period_start: today(), requests: 1, resource_kind: null, resource_id: null, provider: null, user_id: null };
        return items(list.map((row) => ({ ...whole, ...row })), next);
      }
      default:
        return live(input, init);
    }
  };
  return { asked, busiest: () => most };
}

const budget = (hard_limit: string, settled: string, period = 'month') => ({
  resource_kind: null,
  period,
  hard_limit,
  settled,
  reserved: '0',
  adjustments: '0',
});

/** The overview at the top of the usage page. */
async function openSpending(stub: Parameters<typeof stubSpending>[0], who: 'admin' | 'member' = 'admin') {
  let watched = { asked: [] as URL[], busiest: () => 0 };
  await openAs(who, 'usage', async () => {
    watched = stubSpending(stub);
  });
  const section = await sectionOf('usage', SPEND_TAB);
  const scope = await within(section).findByRole('group', { name: say('widgets.spend_overview') });
  return { ...watched, section, scope };
}

/** The rows of a table, cell by cell. */
const cellsOf = (table: HTMLElement): string[][] =>
  within(table)
    .getAllByRole('row')
    .map((row) => [...row.querySelectorAll('th, td')].map((cell) => cell.textContent.trim()));

/** The three figures, by their names. */
const figuresOf = (scope: HTMLElement): Record<string, string> =>
  Object.fromEntries(
    [...scope.querySelectorAll('dl > div')].map((one) => [one.querySelector('dt')?.textContent ?? '', one.querySelector('dd')?.textContent ?? '']),
  );

const optionsOf = (scope: HTMLElement, name: string): (string | null)[] =>
  [...within(scope).getByLabelText<HTMLSelectElement>(name).options].map((option) => option.textContent);

/** Records every call the console makes from now on, in order. */
function spy(): string[] {
  const urls: string[] = [];
  const live = runtime.fetch;
  runtime.fetch = (input, init) => {
    urls.push(String(input));
    return live(input, init);
  };
  return urls;
}

/** One row as `GET /admin/v1/request-logs` lists it (the shape of `row_json` in
 * feature/p10-reqlogs). Used where a case needs a reply no seeded gateway would give on demand:
 * rows that stand for several requests, and a second page. */
function logRow(requestId: string, sampled: boolean): Record<string, unknown> {
  return {
    request_id: requestId,
    started_at: new Date().toISOString(),
    outcome: 'success',
    http_status: 200,
    requested_model: 'model-a',
    provider: 'openai',
    route_family: 'chat',
    duration_ms: 12,
    key_id: null,
    key_prefix: null,
    session_id: null,
    trace_id: null,
    sample_weight: sampled ? 4 : 1,
    sampled,
  };
}

/** Answers the request log list with `pages`, by the cursor asked for ('' is the first page). */
function stubRequestLogs(pages: Readonly<Record<string, unknown>>): string[] {
  const seen: string[] = [];
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const url = new URL(String(input));
    if (url.pathname !== '/admin/v1/request-logs') return live(input, init);
    seen.push(url.search);
    return new Response(JSON.stringify(pages[url.searchParams.get('cursor') ?? '']), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  };
  return seen;
}

/** The row of a request in the list of `scope`: the button that opens it. */
const loggedRow = (scope: HTMLElement, requestId: string): Promise<HTMLElement> =>
  within(scope).findByRole('button', { name: (name) => name.startsWith(`${say('actions.details')} `) && name.endsWith(` ${requestId}`) });

/** The request logs as their address opens them: what it narrows them by stays. */
const logsAsOpened = () => screen.findByRole('region', { name: say(`pages.logs.${LOGS}`) });

interface Refused {
  request_id: string;
  key_prefix: string;
  rejected_key: { id: string; name: string; reason: string } | null;
}

/** A request the gateway refuses for its key, which `spoil` makes unfit first; the row that tells of it. */
async function refuseKey(body: Record<string, unknown>, spoil: () => Promise<unknown>): Promise<Refused & { name: string; keyId: string }> {
  const gateway = connectGateway();
  await signIn(gateway.admin);
  const name = `refused-${crypto.randomUUID().slice(0, 8)}`;
  const owner = { user_id: gateway.member.user_id };
  const { data: made } = await request<{ key_id: string; secret: string }>('POST', '/admin/v1/keys', {
    body: { team_id: gateway.member.team_id, name, scopes: ['inference'], owner, ...body },
    idempotencyKey: crypto.randomUUID(),
  });
  await spoil();
  const refusal: unknown = await dataPlaneRequest('POST', `${gateway.base_url}/v1/chat/completions`, made.secret, {
    body: { model: 'any', messages: [{ role: 'user', content: 'hello' }] },
  }).catch((error: unknown) => error);
  expect(refusal).toMatchObject({ status: 401 });
  const row = await waitFor(
    async () => {
      const { data } = await request<{ items: Refused[] }>('GET', `${logWindow()}&outcome=rejected_auth`);
      const found = data.items.find(({ rejected_key }) => rejected_key?.id === made.key_id);
      if (found === undefined) throw new Error('the refusal is not logged yet');
      return found;
    },
    { timeout: 15_000, interval: 250 },
  );
  cleanup();
  clearBrowserCookies();
  return { ...row, name, keyId: made.key_id };
}

/** The facts of a request in its panel, by their names. */
const factsOf = (panel: HTMLElement): Record<string, string> =>
  Object.fromEntries(
    [...(panel.querySelector('dl')?.children ?? [])].map((one) => [one.querySelector('dt')?.textContent ?? '', one.querySelector('dd')?.textContent ?? '']),
  );

const logWindow = () => {
  const now = Date.now();
  const query = new URLSearchParams({
    from: new Date(now - 24 * 3600_000).toISOString(),
    to: new Date(now + 3600_000).toISOString(),
  });
  return `/admin/v1/request-logs?${query.toString()}`;
};

describe('usage', () => {
  for (const id of PAGES) describe(id, () => definePageCases(id));

  it('pages_usage::request_body_viewer_requires_the_read_body_permission_and_renders_as_text', async () => {
    const marker = '<script>window.__consolePwned = 1</script>';
    const gateway = connectGateway();
    await signIn(gateway.admin);
    // A policy never written reads as not found: the first write carries no version.
    const current = await request<{ version: number }>('GET', '/admin/v1/settings/request-logging').catch(
      (error: unknown) => (error instanceof ApiError && error.status === 404 ? undefined : Promise.reject(error)),
    );
    await request('PUT', '/admin/v1/settings/request-logging', {
      body: { body_mode: 'all' },
      ...(current?.etag === undefined ? {} : { ifMatch: current.etag }),
    });
    cleanup();
    clearBrowserCookies();
    // A member's request is refused by the gateway (no such model) and its body is kept.
    const member = connectGateway();
    await signIn(member.member);
    const issued = (
      await request<{ secret: string }>('POST', '/admin/v1/me/playground-keys', {
        body: { team_id: member.member.team_id },
        idempotencyKey: crypto.randomUUID(),
      })
    ).data;
    const refuse = () =>
      dataPlaneRequest('POST', `${member.base_url}/v1/chat/completions`, issued.secret, {
        body: { model: 'no-such-model', messages: [{ role: 'user', content: marker }] },
      }).catch((error: unknown) => error);
    expect(((await refuse()) as { status?: number }).status).toBeGreaterThanOrEqual(400);
    cleanup();
    clearBrowserCookies();

    const { me } = await openAs('admin', 'logs');
    const kept: { row?: LogRow } = {};
    // A policy takes effect on the request path at the next refresh of its cache, so a request made
    // right after the write may predate it: the refused request is made again until one is kept.
    await waitFor(
      async () => {
        const page = await request<{ items: LogRow[] }>('GET', logWindow());
        const row = page.data.items.find((item) => item.body_stored);
        if (row === undefined) await refuse();
        expect(row).toBeDefined();
        if (row !== undefined) kept.row = row;
      },
      { timeout: 30_000, interval: 500 },
    );
    const requestId = kept.row?.request_id ?? '';
    expect(me.permissions).toContain('request_logs:read_body');
    cleanup();
    await openAs('admin', 'logs');
    const section = await sectionOf('logs', LOGS);
    const user = userEvent.setup();
    await user.click(await within(await openRow(section, requestId)).findByRole('button', { name: say('actions.view_body') }));
    const body = await waitFor(() => {
      const found = section.querySelector('pre');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    // The body is text: the markup in it is not markup, and nothing in it ran.
    expect(body.textContent ?? '').toContain(marker);
    expect(body.querySelector('script')).toBeNull();
    expect(body.querySelectorAll('[data-kind="name"]').length).toBeGreaterThan(0);
    expect((window as unknown as { __consolePwned?: number }).__consolePwned).toBeUndefined();

    // An organization administrator reads the request but is not offered its body, and the
    // gateway refuses the same read.
    cleanup();
    clearBrowserCookies();
    await openAs('org_admin', 'logs');
    const orgSection = await sectionOf('logs', LOGS);
    const orgPanel = await openRow(orgSection, requestId);
    await within(orgPanel).findAllByText('Request ID', { selector: 'dt' });
    expect(within(orgPanel).queryByRole('button', { name: say('actions.view_body') })).toBeNull();
    const denied = await request('GET', `/admin/v1/request-logs/${requestId}/body`).catch((error: unknown) => error);
    expect((denied as { status?: number }).status).toBe(403);
  });

  it('pages_usage::money_comes_only_from_spend_endpoints', async () => {
    // No request log list names a money column, whatever the gateway sends.
    const moneyColumn = /cost|price|spend|amount/i;
    for (const [fn, entry] of Object.entries(specs['logs'] ?? {})) {
      for (const panel of panelsOf(entry)) {
        if (panel.kind === 'list' && panel.path.includes('request-logs')) {
          expect(panel.columns?.filter((column) => moneyColumn.test(column)), fn).toEqual([]);
        }
      }
    }
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const urls = spy();
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await settled(section);
    // The page says what cost_display is, reads no spend and shows no money column.
    expect(within(section).getByText(say('logs.cost_display_note'))).toBeInTheDocument();
    expect(urls.some((url) => new URL(url).pathname.startsWith('/admin/v1/spend'))).toBe(false);
    const headers = within(section).queryAllByRole('columnheader').map((header) => header.textContent ?? '');
    expect(headers.filter((header) => moneyColumn.test(header))).toEqual([]);
    cleanup();
    // The usage page reads money from the spend rollups, and shows each amount as it came.
    await openAs('admin', 'usage');
    const usage = await sectionOf('usage', 'cost_models_keys_users_mcp_endpoints_errors_tabs');
    const user = userEvent.setup();
    await chooseFor(usage, { 'fields.scope_type': 'team', 'objects.team': gateway.member.team_id });
    await within(usage).findByRole('columnheader', { name: 'Cost' });
    expect(within(usage).getByRole('columnheader', { name: 'Metered only cost' })).toBeInTheDocument();
    // The path a list was read from is no name to show; a screen reader has it still.
    expect(within(usage).getByText(/^\/admin\/v1\/spend/, { selector: 'caption' })).toHaveClass('visually-hidden');
    cleanup();
    // The series of a report are named in words, and two columns are never headed the same.
    await openAs('admin', 'cost-optimization', async () => {
      const live = runtime.fetch;
      runtime.fetch = async (input, init) =>
        new URL(String(input)).pathname === `/admin/v1/router-profiles/${SOME_ID}/benchmarks`
          ? new Response(JSON.stringify({ by_status: [{ run: 'a', run_id: 'b', ended_at: 'c' }] }), {
              status: 200,
              headers: { 'content-type': 'application/json' },
            })
          : live(input, init);
    });
    const benchmarks = await sectionOf('cost-optimization', 'router_benchmarks');
    await chooseFor(benchmarks, { 'objects.router_profile': SOME_ID });
    const series = await within(benchmarks).findByRole('table', { name: 'By status' });
    expect(within(series).getByText('By status', { selector: 'caption' })).not.toHaveClass('visually-hidden');
    expect(within(series).getAllByRole('columnheader').map((header) => header.textContent)).toEqual(['Run', 'Run ID', 'Ended']);
  });

  it('pages_usage::windows_longer_than_the_api_cap_are_blocked_in_the_form', async () => {
    await openAs('admin', 'logs');
    const section = await sectionOf('logs', LOGS);
    await settled(section);
    const urls = spy();
    const user = userEvent.setup();
    const asked = () => urls.filter((url) => new URL(url).pathname === '/admin/v1/request-logs').length;
    const set = (name: 'from' | 'to', value: string) =>
      fireEvent.change(within(section).getByLabelText(say(`fields.${name}`)), { target: { value: localOf(value) } });
    const ago = (days: number) => new Date(Date.now() - days * 86_400_000).toISOString();
    await user.selectOptions(within(section).getByLabelText(say('kit.window')), 'dates');
    set('from', ago(40));
    set('to', new Date().toISOString());
    await user.click(within(section).getByRole('button', { name: say('actions.apply_window') }));
    const refusal = say('kit.windowTooLong').replace('{{days}}', '31');
    await within(section).findByText(refusal);
    expect(asked()).toBe(0);
    // A window within the cap is sent.
    set('from', ago(2));
    await user.click(within(section).getByRole('button', { name: say('actions.apply_window') }));
    await waitFor(() => expect(asked()).toBe(1));
    expect(within(section).queryByText(refusal)).toBeNull();
  });

  it('pages_usage::window_rules_match_the_gateway_caps', () => {
    const days = { days: 7, maxDays: 366, inclusive: true } as const;
    // Both ends count: 2026-01-01 to 2027-01-01 is 366 days, one more is refused.
    expect(windowFault(days, { from: '2026-01-01', to: '2027-01-01' })).toBeUndefined();
    expect(windowFault(days, { from: '2026-01-01', to: '2027-01-02' })).toBe('long');
    expect(windowFault(days, { from: '2026-01-02', to: '2026-01-01' })).toBe('order');
    expect(windowFault(days, { from: 'yesterday', to: '2026-01-01' })).toBe('invalid');
    // For the reader both ends of a span of spend count as well, so one day is a span.
    const spend = { days: 30, maxDays: 366 } as const;
    expect(windowFault(spend, { from: '2026-01-01', to: '2027-01-01' })).toBeUndefined();
    expect(windowFault(spend, { from: '2026-01-01', to: '2027-01-02' })).toBe('long');
    expect(windowFault(spend, { from: '2026-01-01', to: '2026-01-01' })).toBeUndefined();
    expect(windowFault(spend, { from: '2026-01-02', to: '2026-01-01' })).toBe('order');
    // The gateway reads `[from, to)` of it and is asked for the day after; what counts `to` is asked as it is.
    expect(windowQuery(spend, { from: '2026-03-31', to: '2026-03-31' })).toEqual({ from: '2026-03-31', to: '2026-04-01' });
    expect(windowQuery(spend, { from: '2026-12-01', to: '2026-12-31' })).toEqual({ from: '2026-12-01', to: '2027-01-01' });
    expect(windowQuery(days, { from: '2026-03-31', to: '2026-03-31' })).toEqual({ from: '2026-03-31', to: '2026-03-31' });
    // Request logs take instants, at most 31 days apart.
    const logs = { days: 1, maxDays: 31, timestamps: true } as const;
    expect(windowFault(logs, { from: '2026-01-01T00:00:00Z', to: '2026-02-01T00:00:00Z' })).toBeUndefined();
    expect(windowFault(logs, { from: '2026-01-01T00:00:00Z', to: '2026-02-01T00:00:01Z' })).toBe('long');
    const fresh = defaultWindow(logs, new Date('2026-06-15T12:00:00Z'));
    expect(fresh).toEqual({ from: '2026-06-14T12:00:00.000Z', to: '2026-06-15T12:00:00.000Z' });
    expect(windowFault(logs, fresh)).toBeUndefined();
    const now = new Date('2026-06-15T12:00:00Z');
    expect(defaultWindow(spend, now)).toEqual({ from: '2026-05-17', to: '2026-06-15' });
    // Seven days are seven, today among them, whether the gateway counts the end or not.
    expect(defaultWindow(days, now)).toEqual({ from: '2026-06-09', to: '2026-06-15' });
    expect(windowOf('week', spend, now)).toEqual({ from: '2026-06-09', to: '2026-06-15' });
    expect(windowOf('hour', logs, now)).toEqual({ from: '2026-06-15T11:00:00.000Z', to: '2026-06-15T12:00:00.000Z' });
    // Only what the route takes is offered, and nothing shorter than a day of a read by days.
    expect(presetsOf(logs)).toEqual(['hour', 'day', 'week', 'month', 'dates']);
    expect(presetsOf(spend)).toEqual(['week', 'month', 'dates']);
    expect(presetsOf({ days: 7, maxDays: 14 })).toEqual(['week', 'dates']);
  });

  it('pages_usage::a_time_range_is_chosen_from_a_list', async () => {
    const named = (presets: string[]) => presets.map((preset) => say(`window.${preset}`));
    const offered = (section: HTMLElement) =>
      within(within(section).getByLabelText(say('kit.window'))).getAllByRole('option').map((option) => option.textContent);
    const span = (url: string | undefined) => {
      const { searchParams } = new URL(url ?? '');
      return (Date.parse(searchParams.get('to') ?? '') - Date.parse(searchParams.get('from') ?? '')) / 3_600_000;
    };
    await openAs('admin', 'logs');
    const section = await sectionOf('logs', LOGS);
    await settled(section);
    const [hour, day, week, month, dates] = named(['hour', 'day', 'week', 'month', 'dates']);
    expect(offered(section)).toEqual([hour, day, week, say('kit.rangeNeedsFilter').replace('{{range}}', month ?? ''), dates]);
    const range = within(section).getByLabelText(say('kit.window'));
    expect(range).toHaveValue('day');
    const urls = spy();
    await userEvent.selectOptions(range, 'hour');
    await waitFor(() => expect(urls).toHaveLength(1));
    expect(span(urls[0])).toBe(1);
    expect(screen.getByTestId('location')).toHaveTextContent(/range=hour$/);
    // Read again, it is the last hour by then.
    await settled(section);
    await userEvent.click(within(document.body).getByRole('button', { name: say('actions.reload') }));
    await waitFor(() => expect(urls).toHaveLength(2));
    expect(span(urls[1])).toBe(1);
    const end = (url: string | undefined) => Date.parse(new URL(url ?? '').searchParams.get('to') ?? '');
    expect(end(urls[1])).toBeGreaterThan(end(urls[0]));

    // The dates are only there for who wants to type them, and start with what was shown.
    expect(within(section).queryByLabelText(say('fields.from'))).toBeNull();
    await userEvent.selectOptions(range, 'dates');
    expect(urls).toHaveLength(2);
    const typed = (name: string) => (within(section).getByLabelText(say(`fields.${name}`)) as HTMLInputElement).value;
    expect(Date.parse(typed('to')) - Date.parse(typed('from'))).toBe(3_600_000);
    await userEvent.selectOptions(range, 'week');
    expect(within(section).queryByLabelText(say('fields.from'))).toBeNull();
    await waitFor(() => expect(span(urls[2])).toBe(7 * 24));

    // A report by days has no hours.
    cleanup();
    await openAs('admin', 'usage');
    const report = await sectionOf('usage', 'user_agent_analytics');
    await settled(report);
    expect(offered(report)).toEqual(named(['week', 'month', 'dates']));
  });

  it('pages_usage::the_audit_log_names_who_did_what_to_which_object', async () => {
    const [ann, core, acme, gone] = ['ann', 'core', 'acme', 'gone'].map(idOf) as [string, string, string, string];
    const entry = { actor_kind: 'user', actor_id: ann, at: new Date().toISOString(), org_id: acme, details: {} };
    await signIn(connectGateway().admin);
    stub('/admin/v1/audit-logs', () => ({
      items: [
        { ...entry, id: idOf('one'), action: 'team.create', target_kind: 'team', target_id: core },
        { ...entry, id: idOf('two'), action: 'org.update', target_kind: 'organization', target_id: acme },
        { ...entry, id: idOf('three'), action: 'mcp_server.delete', target_kind: 'mcp_server', target_id: gone },
      ],
      next_cursor: null,
    }));
    const listed = (id: string, name: string) => () => ({ items: [{ id, name }], next_cursor: null });
    stub('/admin/v1/users', listed(ann, 'Ann'));
    stub('/admin/v1/teams', listed(core, 'Core'));
    stub('/admin/v1/organizations', listed(acme, 'Acme'));
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', 'audit_logs');
    await within(section).findAllByText('Ann');
    const heads = headings(section);
    const cells = (at: number) => {
      const row = within(section).getAllByRole('row')[at] as HTMLElement;
      const shown = within(row).getAllByRole('cell').map((cell) => cell.textContent);
      return ['Actor', 'Target kind', 'Target', 'Organization'].map((head) => shown[heads.indexOf(head)]);
    };
    expect(cells(1)).toEqual(['Ann', 'Team', 'Core', 'Acme']);
    expect(cells(2)).toEqual(['Ann', 'Organization', 'Acme', 'Acme']);
    // What is no longer there has no name but its id.
    expect(cells(3)).toEqual(['Ann', 'MCP server', gone, 'Acme']);
    // When it was and what was done come first, and the id of the entry last.
    expect(heads.slice(0, 2)).toEqual(['At', 'Action']);
    expect(heads.at(-1)).toBe('ID');
  });

  it('pages_usage::a_report_starts_with_what_its_numbers_are_of', async () => {
    await signIn(connectGateway().admin);
    const figures = { completion_tokens: 3, failed_requests: 0, requests: 34, spend: '0.5' };
    stub('/admin/v1/analytics/model-insights', () => ({
      items: [
        { ...figures, model_group_id: null, period: '2026-12-28', provider: null },
        { ...figures, model_group_id: null, period: '2026-12-27', provider: 'openai' },
      ],
    }));
    renderApp(entryOf('model-insights').path);
    const table = await screen.findByRole('table', { name: /model-insights/ });
    // A column without a value in any row says nothing.
    expect(within(table).getAllByRole('columnheader').map((head) => head.textContent)).toEqual([
      'Period',
      'Provider',
      'Completion tokens',
      'Failed requests',
      'Requests',
      'Spend',
    ]);
  });

  it('pages_usage::sampled_rows_show_the_sampled_data_notice', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const stubbed = (rows: Record<string, unknown>[]) => stubRequestLogs({ '': { items: rows, next_cursor: null } });
    stubbed([logRow('req_sampled', true)]);
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await loggedRow(section, 'req_sampled');
    expect(section.querySelector('[data-notice="sampled"]')?.textContent).toBe(say('logs.sampled_notice'));
    cleanup();
    // Rows that each stand for one request carry no notice.
    stubbed([logRow('req_whole', false)]);
    renderApp(entryOf('logs').path);
    const plain = await sectionOf('logs', LOGS);
    await loggedRow(plain, 'req_whole');
    expect(plain.querySelector('[data-notice]')).toBeNull();
  });

  it('pages_usage::state_columns_colour_the_values_they_know', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const states = { active: 'ok', rotating: 'warning', blocked: 'danger', on_probation: 'neutral' };
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input));
      if (url.pathname !== '/admin/v1/keys') return live(input, init);
      const items = Object.keys(states).map((state) => ({ id: `key_${state}`, name: state.toUpperCase(), state }));
      return new Response(JSON.stringify({ items }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    };
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', 'deleted_keys');
    for (const [state, tone] of Object.entries(states)) {
      expect(await within(section).findByText(words(state))).toHaveAttribute('data-tone', tone);
      // The same word in another column is a word like any other.
      expect(within(section).getByText(state.toUpperCase()).closest('[data-tone]')).toBeNull();
    }
  });

  it('pages_usage::request_logs_follow_the_cursor', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const seen = stubRequestLogs({
      '': { items: [logRow('req_first', false)], next_cursor: 'cursor-1' },
      'cursor-1': { items: [logRow('req_second', false)], next_cursor: null },
    });
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await loggedRow(section, 'req_first');
    expect(within(section).queryByRole('button', { name: / req_second$/ })).toBeNull();
    const user = userEvent.setup();
    await user.click(within(section).getByRole('button', { name: say('kit.nextPage') }));
    await loggedRow(section, 'req_second');
    expect(within(section).queryByRole('button', { name: / req_first$/ })).toBeNull();
    expect(seen.some((search) => search.includes('cursor=cursor-1'))).toBe(true);
    // The last page ends the paging.
    expect(within(section).getByRole('button', { name: say('kit.nextPage') })).toBeDisabled();
  });

  it('pages_usage::a_refused_request_says_why', async () => {
    const soon = new Date(Date.now() + 2_000);
    const passed = () => new Promise((done) => setTimeout(done, soon.getTime() + 200 - Date.now()));
    const refused = await refuseKey({ expires_at: soon.toISOString() }, passed);
    expect(refused.rejected_key?.reason).toBe('expired');

    await openAs('admin', 'logs');
    const section = await sectionOf('logs', LOGS);
    const button = await loggedRow(section, refused.request_id);
    expect(headings(within(section).getAllByRole('table')[0] as HTMLElement)).toEqual(['Result', 'Time', 'What happened', 'Key', 'Model', 'Status', 'Took']);
    const [result, time, ...cells] = [...(button.closest('tr')?.cells ?? [])].map((cell) => cell.textContent);
    expect(result).toBe('Failed');
    expect(time).toMatch(/^\d\d:\d\d:\d\d$/);
    expect(cells).toEqual(['The key has expired', refused.name, '', '401', expect.stringMatching(/^[\d.]+ (ms|sec)$/)]);

    await userEvent.click(button);
    const panel = await within(section).findByRole('group', { name: `Request at ${String(time)}` });
    await settled(panel);
    const why = within(panel).getByText('The key has expired').closest('.notice') as HTMLElement;
    // Only the start of the key was compared: that is what is said, and not that it was this one.
    expect(why).toHaveTextContent(`A key starting with sk-${refused.key_prefix}… was sent`);
    expect(factsOf(panel)).toMatchObject({ Request: 'chat', Model: '—', Status: '401', Key: refused.name, Cost: '—' });
    expect(Object.keys(factsOf(panel))).toEqual(['Request', 'Model', 'Status', 'Key', 'Team', 'Took', 'Cost', 'Request ID']);
    // Everything the gateway keeps of the request is still there, folded.
    const whole = within(panel).getByText('All recorded fields').closest('details') as HTMLDetailsElement;
    expect(whole.open).toBe(false);
    expect(within(whole).getByText('Error code', { selector: 'dt' })).toBeInTheDocument();

    const user = userEvent.setup();
    await user.click(within(panel).getByRole('button', { name: 'Copy the request ID' }));
    expect(await navigator.clipboard.readText()).toBe(refused.request_id);
    await user.click(within(panel).getByRole('link', { name: `Open ${refused.name}` }));
    expect(await screen.findByRole('group', { name: `Details: ${refused.name}` })).toBeInTheDocument();
  });

  it('pages_usage::a_deleted_key_has_no_link', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const of = (id: string, reason: string) => ({
      ...logRow(id, false),
      request_id: id,
      outcome: 'rejected_auth',
      http_status: 401,
      rejected_key: { id: '01MAXCFFT8G21E2843WDGV08AQ', name: 'mobile-ios', team_id: gateway.member.team_id, reason },
    });
    const rows = [of('req_deleted', 'deleted'), of('req_expired', 'expired')];
    stubRequestLogs({ '': { items: rows, next_cursor: null } });
    for (const row of rows) stub(`/admin/v1/request-logs/${row.request_id}`, () => row);
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    for (const [id, text, links] of [['req_deleted', 'The key was deleted', 0], ['req_expired', 'The key has expired', 1]] as const) {
      await userEvent.click(await loggedRow(section, id));
      const panel = await within(section).findByRole('group', { name: /^Request at / });
      expect(await within(panel).findByText(text)).toBeInTheDocument();
      expect(factsOf(panel)['Key']).toBe('mobile-ios');
      // The gateway shows a deleted key to no one.
      expect(within(panel).queryAllByRole('link')).toHaveLength(links);
      await closePanel(panel);
    }
    cleanup();

    // Of a request that got through the log has the id of the key alone: its name is in the list of keys, or
    // its start when it has no name. A key that list does not have is still told from the others.
    const [nameless, unlisted] = ['01MAXCFFT8G21E2843WDGV08AR', '01MAXCFFT8G21E2843WDGV08AS'];
    const through = (id: string, key: string) => ({ ...logRow(id, false), request_id: id, key_id: key });
    const answered = [through('req_nameless', nameless), through('req_unlisted', unlisted)];
    stub('/admin/v1/keys', () => ({ items: [{ id: nameless, name: null, prefix: '1a2b3c4d' }], next_cursor: null }));
    stubRequestLogs({ '': { items: answered, next_cursor: null } });
    for (const row of answered) stub(`/admin/v1/request-logs/${row.request_id}`, () => row);
    renderApp(entryOf('logs').path);
    const again = await sectionOf('logs', LOGS);
    for (const [id, key, links] of [['req_nameless', 'sk-1a2b3c4d…', [`Open sk-1a2b3c4d…`]], ['req_unlisted', unlisted, []]] as const) {
      const button = await loggedRow(again, id);
      await waitFor(() => expect(button.closest('tr')?.cells[3]).toHaveTextContent(key));
      await userEvent.click(button);
      const panel = await within(again).findByRole('group', { name: /^Request at / });
      await settled(panel);
      expect(factsOf(panel)['Key']).toBe(key);
      expect(within(panel).queryAllByRole('link').map((link) => link.textContent)).toEqual(links);
      await closePanel(panel);
    }
  });

  it('pages_usage::shortcuts_and_the_result_filter_are_one', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const team = gateway.member.team_id;
    const seen = stubRequestLogs({ '': { items: [logRow('req_one', false)], next_cursor: null } });
    renderApp(`/logs?team_id=${team}`);
    const section = await logsAsOpened();
    await loggedRow(section, 'req_one');
    // Nothing is made here: what the title of the list offers is to read it again.
    const title = within(section).getByRole('heading', { name: say('blocks.request-logs') }).parentElement as HTMLElement;
    expect(within(title).getAllByRole('button').map((button) => button.textContent)).toEqual([say('actions.reload')]);
    const quick = within(section).getByRole('group', { name: 'Show' });
    const button = (name: string) => within(quick).getByRole('button', { name });
    const names = ['All', 'Key refused', 'Too many requests', 'Provider error', 'Blocked by a guardrail', 'Slow'];
    expect(within(quick).getAllByRole('button').map((one) => one.textContent)).toEqual(names);
    const pressed = () => within(quick).queryAllByRole('button', { pressed: true }).map((one) => one.textContent);
    const asked = async (outcome: string | null, slow: string | null) => {
      await waitFor(() => {
        const query = new URLSearchParams(seen.at(-1));
        expect([query.get('outcome'), query.get('min_duration_ms'), query.get('team_id')]).toEqual([outcome, slow, team]);
      });
    };
    await asked(null, null);
    expect(pressed()).toEqual(['All']);

    await userEvent.click(button('Key refused'));
    await asked('rejected_auth', null);
    expect(pressed()).toEqual(['Key refused']);
    expect(within(section).getByText('Result: Key refused')).toBeInTheDocument();
    // The same value, set the other way.
    await setFilter(section, 'outcome', 'rejected_rate_limit');
    await asked('rejected_rate_limit', null);
    expect(pressed()).toEqual(['Too many requests']);
    await setFilter(section, 'outcome', 'rejected_budget');
    await asked('rejected_budget', null);
    expect(pressed()).toEqual([]);

    await userEvent.click(button('Slow'));
    await asked(null, '10000');
    expect(pressed()).toEqual(['Slow']);
    // Slow requests that failed are neither all of the slow ones nor all that failed.
    await setFilter(section, 'outcome', 'upstream_error');
    await asked('upstream_error', '10000');
    expect(pressed()).toEqual([]);
    await userEvent.click(button('All'));
    await asked(null, null);
    expect(pressed()).toEqual(['All']);
  });

  it('pages_usage::a_long_range_needs_a_filter', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const seen = stubRequestLogs({ '': { items: [logRow('req_one', false)], next_cursor: null } });
    const days = () => {
      const query = new URLSearchParams(seen.at(-1));
      return (Date.parse(query.get('to') ?? '') - Date.parse(query.get('from') ?? '')) / 86_400_000;
    };
    const rangeOf = (section: HTMLElement) => within(section).getByLabelText<HTMLSelectElement>(say('kit.window'));
    const month = (section: HTMLElement) => within(rangeOf(section)).getByRole<HTMLOptionElement>('option', { name: /^Last 30 days/ });
    renderApp('/logs?outcome=success');
    const section = await logsAsOpened();
    await loggedRow(section, 'req_one');
    expect(month(section)).toBeDisabled();
    expect(month(section)).toHaveTextContent('Last 30 days (needs a team, key or user)');
    // Two dates are told before they are sent.
    const user = userEvent.setup();
    await user.selectOptions(rangeOf(section), 'dates');
    const from = within(section).getByLabelText(say('fields.from'));
    fireEvent.change(from, { target: { value: localOf(new Date(Date.now() - 10 * 86_400_000).toISOString()) } });
    const before = seen.length;
    await user.click(within(section).getByRole('button', { name: say('actions.apply_window') }));
    expect(within(section).getByRole('alert')).toHaveTextContent(/^More than 7 days need a filter by /);
    expect(seen).toHaveLength(before);
    cleanup();

    renderApp(`/logs?team_id=${gateway.member.team_id}&range=month`);
    const ofTeam = await logsAsOpened();
    await loggedRow(ofTeam, 'req_one');
    expect(month(ofTeam)).toBeEnabled();
    expect(rangeOf(ofTeam)).toHaveValue('month');
    expect(days()).toBe(30);
    expect(within(ofTeam).queryByText(/^Now the last 7 days/)).toBeNull();
    await userEvent.click(within(ofTeam).getByRole('button', { name: say('kit.removeFilter').replace('{{name}}', say('fields.team_id')) }));
    await waitFor(() => expect(days()).toBe(7));
    expect(rangeOf(ofTeam)).toHaveValue('week');
    expect(month(ofTeam)).toBeDisabled();
    expect(within(ofTeam).getByText(/^Now the last 7 days/).closest('[role="status"]')).not.toBeNull();
    // It does not come back with the next filter, and what was said of it goes.
    await userEvent.click(within(ofTeam).getByRole('button', { name: 'Slow' }));
    await waitFor(() => expect(within(ofTeam).queryByText(/^Now the last 7 days/)).toBeNull());
    expect(days()).toBe(7);
  });

  /** Answers `path` with what `reply` makes of the method and the query. */
  function stub(path: string, reply: (method: string, query: URLSearchParams) => unknown): void {
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const url = new URL(String(input));
      if (url.pathname !== path) return live(input, init);
      const body = reply(init?.method ?? 'GET', url.searchParams);
      return new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
    };
  }

  /** A tag of the seeded organization, made by the administrator who is signed in. */
  async function newTag(org: string): Promise<{ id: string; name: string }> {
    const name = `list-${crypto.randomUUID()}`;
    const made = await request<{ id: string }>('POST', '/admin/v1/tags', { body: { org_id: org, name } });
    return { id: made.data.id, name };
  }

  it('pages_usage::a_failed_read_is_read_again_on_request', async () => {
    const answers = [503];
    const show = async () => {
      await signIn(connectGateway().admin);
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        if (new URL(String(input)).pathname !== '/admin/v1/request-logs') return live(input, init);
        const status = answers.shift() ?? 200;
        const body = status === 200 ? { items: [logRow('req_back', false)], next_cursor: null } : { error: { code: 'unavailable', message: 'not now' } };
        return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
      };
      renderApp(entryOf('logs').path);
      return sectionOf('logs', LOGS);
    };
    const section = await show();
    expect(await within(section).findByRole('alert')).toHaveTextContent('not now');
    await userEvent.click(within(section).getByRole('button', { name: say('actions.retry') }));
    await loggedRow(section, 'req_back');
    expect(within(section).queryByRole('alert')).toBeNull();
    // Whoever may not read it is not asked to try again.
    cleanup();
    clearBrowserCookies();
    answers.push(403);
    const closed = await show();
    expect(await within(closed).findByRole('alert')).toHaveTextContent(say('shell.refused'));
    expect(within(closed).queryByRole('button', { name: say('actions.retry') })).toBeNull();
  });

  it('pages_usage::refresh_reads_the_list_again', async () => {
    await openAs('admin', 'teams');
    const section = await sectionOf('teams', 'crud');
    const user = userEvent.setup();
    await searchList(section, 'console');
    await settled(section);
    // What the leading list of a section offers stands beside the title of the page.
    const bar = screen.getByRole('heading', { level: 1 }).parentElement as HTMLElement;
    const again = within(bar).getByRole('button', { name: say('actions.reload') });
    expect(within(bar).getByRole('button', { name: say('actions.create') })).toBeInTheDocument();
    const urls = spy();
    await user.click(again);
    await waitFor(() => expect(urls).toHaveLength(1));
    const read = new URL(urls[0] ?? '');
    expect([read.pathname, read.searchParams.get('q')]).toEqual(['/admin/v1/teams', 'console']);
    expect(within(section).getByLabelText(say('fields.q'))).toHaveValue('console');
    // Another section has its own: nothing of the first one is left there.
    await sectionOf('teams', 'deleted_teams_view');
    expect(within(bar).queryByRole('button', { name: say('actions.create') })).toBeNull();
  });

  it('pages_usage::the_spend_of_teams_adds_up_to_the_total', async () => {
    const names = ['ant', 'bee', 'cat', 'dog', 'eel', 'fox'];
    const later: Spent[] = [];
    const { asked, busiest, scope } = await openSpending({
      teams: { Acme: names },
      spent: (of) => {
        const spending: Record<string, Spent[]> = {
          [`team:${idOf('ant')}`]: [{ provider: 'a', cost: '10.10', requests: 3 }, ...later],
          [`team:${idOf('bee')}`]: [{ provider: 'a', cost: '20.2', requests: 4 }, { provider: 'b', cost: '0.1' }],
          [`team:${idOf('cat')}`]: [{ provider: 'a', cost: '5', requests: 2 }],
          [`org:${idOf('Acme')}`]: [{ provider: 'a', cost: '40.3', requests: 11 }, { provider: 'b', cost: '0.1' }, ...later],
        };
        return spending[of] ?? [];
      },
      budgets: { [`team:${idOf('bee')}`]: [budget('500', '460')] },
    });
    const table = await within(scope).findByRole('table', { name: 'Spend by team' });
    expect(cellsOf(table)).toEqual([
      ['Team', 'Spend', 'Share', 'Requests', 'Budget used'],
      ['bee', '$20.30', '50%', '5', '92% of $500 this month'],
      ['ant', '$10.10', '25%', '3', '—'],
      ['cat', '$5.00', '12%', '2', '—'],
      ...['dog', 'eel', 'fox'].map((name) => [name, '$0.00', '0%', '0', '—']),
      ['Teams not listed', '$5.00', '12%', '2', '—'],
      ['All teams', '$40.40', '100%', '12', '—'],
    ]);
    expect(figuresOf(scope)).toMatchObject({ Requests: expect.stringMatching(/^12/) as unknown, 'Cost of 1,000 requests': '$3,366.67' });
    expect(figuresOf(scope)['Spend']).toBe('$40.40');
    // The total is read once the parts are there, and the gateway is never asked for more than a few at once.
    expect(asked.at(-1)?.searchParams.get('scope_type')).toBe('org');
    expect(busiest()).toBeLessThanOrEqual(4);
    const month = `${today().slice(0, 8)}01`;
    expect(asked.filter((url) => url.pathname.endsWith('/spend')).map((url) => url.searchParams.get('from'))).toEqual(
      Array.from({ length: 7 }, () => month),
    );
    // What a team spends while the page is open is never said to be of a team that is not listed.
    later.push({ provider: 'a', cost: '1' });
    await userEvent.selectOptions(within(scope).getByLabelText('Split by'), 'Provider');
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$41.40'));
    const rows = cellsOf(within(scope).getByRole('table', { name: 'Spend by team' }));
    expect(rows.find(([name]) => name === 'ant')?.[1]).toBe('$11.10');
    expect(rows.find(([name]) => name === 'Teams not listed')?.[1]).toBe('$5.00');
  });

  it('pages_usage::other_resources_are_not_called_models', async () => {
    // The gateway writes the id of a resource as a UUID here, and as a ULID in every list.
    const model = '01a2bac7-bf48-8082-e120-83e361b02157';
    const { scope } = await openSpending({
      models: { '01MAXCFFT8G21E2843WDGV08AQ': 'gpt-mini' },
      spent: (_of, group) =>
        group === 'resource'
          ? [
              { resource_kind: 'model_group', resource_id: model, cost: '6' },
              { resource_kind: 'model_group', resource_id: idOf('m2'), cost: '0.5' },
              { resource_kind: 'agent', resource_id: idOf('a1'), cost: '2' },
              { resource_kind: 'tool', resource_id: idOf('t1'), cost: '1' },
            ]
          : [{ provider: 'a', cost: '9.5', requests: 4 }],
    });
    await userEvent.selectOptions(within(scope).getByLabelText('Split by'), 'Model');
    const legend = await within(scope).findByRole('list', { name: 'Spend by day' });
    await waitFor(() =>
      expect(within(legend).getAllByRole('listitem').map((item) => item.textContent)).toEqual(['gpt-mini', 'Other services', 'Everything else']),
    );
    await userEvent.click(within(scope).getByRole('button', { name: 'Table' }));
    expect(cellsOf(within(scope).getByRole('table', { name: 'Spend by day' })).at(-1)?.slice(1)).toEqual(['$6.00', '$3.00', '$0.50', '$9.50']);
  });

  it('pages_usage::more_than_twenty_teams_are_not_read_one_by_one', async () => {
    const { asked, scope } = await openSpending({
      teams: { Acme: Array.from({ length: 21 }, (_, at) => `team ${String(at)}`) },
      spent: () => [{ provider: 'a', cost: '1' }],
    });
    await within(scope).findByText('This organization has 21 teams. Choose one to see what it spends.');
    expect(asked.filter((url) => url.searchParams.get('scope_type') === 'team')).toEqual([]);
    expect(within(scope).queryByRole('table', { name: 'Spend by team' })).toBeNull();
    expect(optionsOf(scope, 'Split by')).toEqual(['Model', 'Provider']);
    expect(figuresOf(scope)['Spend']).toBe('$1.00');
  });

  it('pages_usage::a_page_that_fails_shows_no_total', async () => {
    let refuse = true;
    const { scope } = await openSpending({
      spent: (_of, _group, cursor) => {
        if (cursor === null) return { items: [{ provider: 'a', cost: '7' }], next: 'more' };
        return refuse ? 503 : [{ provider: 'b', cost: '1' }];
      },
    });
    await within(scope).findByRole('alert');
    expect(scope).not.toHaveTextContent('$');
    refuse = false;
    await userEvent.click(within(scope).getByRole('button', { name: say('actions.retry') }));
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$8.00'));
  });

  it('pages_usage::a_month_shows_its_own_budget_only', async () => {
    const org = `org:${idOf('Acme')}`;
    const spent = () => [{ provider: 'a', cost: '7' }];
    const { scope } = await openSpending({ spent, budgets: { [org]: [budget('500', '7')] } });
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$7.00 of $500 budgeted'));
    await userEvent.selectOptions(within(scope).getByLabelText('Period'), 'Last 7 days');
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$7.00'));
    cleanup();
    const daily = await openSpending({ spent, budgets: { [org]: [budget('500', '7', 'day')] } });
    await waitFor(() => expect(figuresOf(daily.scope)['Spend']).toBe('$7.00'));
  });

  it('pages_usage::several_organizations_are_told_apart', async () => {
    const spent = (of: string) => [{ provider: 'a', cost: of === `org:${idOf('Acme')}` ? '1' : '2' }];
    const { asked, scope } = await openSpending({ orgs: ['Zed', 'Acme'], teams: { Zed: ['zebra'], Acme: ['ant'] }, spent });
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$1.00'));
    expect(optionsOf(scope, 'Organization')).toEqual(['Acme', 'Zed']);
    expect(optionsOf(scope, 'Team')).toEqual(['All teams', 'ant']);
    await userEvent.selectOptions(within(scope).getByLabelText('Organization'), 'Zed');
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$2.00'));
    await waitFor(() => expect(optionsOf(scope, 'Team')).toEqual(['All teams', 'zebra']));
    // Every scope is read once: the teams of one organization are never looked for in the other.
    const read = asked.filter((url) => url.pathname.endsWith('/spend')).map((url) => url.searchParams.get('scope_id'));
    expect(read).toEqual([idOf('ant'), idOf('Acme'), idOf('zebra'), idOf('Zed')]);
    cleanup();
    const one = await openSpending({ spent });
    await waitFor(() => expect(figuresOf(one.scope)['Spend']).toBe('$1.00'));
    expect(within(one.scope).queryByLabelText('Organization')).toBeNull();
  });

  it('pages_usage::the_chart_can_be_read_as_a_table', async () => {
    const { scope } = await openSpending({
      teams: { Acme: ['ant', 'bee'] },
      spent: (of) => [{ provider: 'a', cost: { [`team:${idOf('ant')}`]: '3', [`team:${idOf('bee')}`]: '2' }[of] ?? '6' }],
    });
    // The last day is today; the arrows go from day to day, and each is read out.
    const chart = await within(scope).findByRole('group', { name: 'Spend by day' });
    act(() => chart.focus());
    const said = within(chart).getByRole('status');
    expect(said).toHaveTextContent('ant $3.00, bee $2.00, Everyone else $1.00, Total $6.00');
    const last = said.textContent;
    await userEvent.keyboard('{Home}');
    expect(said.textContent).toMatch(/ 1[, ]/);
    await userEvent.keyboard('{End}');
    expect(said.textContent).toBe(last);
    await userEvent.click(within(scope).getByRole('button', { name: 'Table' }));
    const rows = cellsOf(within(scope).getByRole('table', { name: 'Spend by day' }));
    expect(rows[0]).toEqual(['Day', 'ant', 'bee', 'Everyone else', 'Total']);
    expect(rows).toHaveLength(Number(today().slice(8)) + 1);
    expect(rows.at(-1)?.slice(1)).toEqual(['$3.00', '$2.00', '$1.00', '$6.00']);
    expect(scope.querySelector('svg.bar-grid')).toBeNull();
  });

  it('pages_usage::a_billing_admin_names_the_scope', async () => {
    const { asked, scope } = await openSpending({
      me: { grants: [{ role: 'billing_admin', scope: { type: 'platform' } }], permissions: ['spend:read'] },
      spent: () => [{ provider: 'a', cost: '4' }],
    });
    const org = await within(scope).findByLabelText('Organization ID');
    expect(within(scope).getByText('Fill in the ID of an organization or a team to see what it spends.')).toBeInTheDocument();
    await userEvent.type(org, idOf('Acme').slice(0, 25));
    expect(asked).toEqual([]);
    await userEvent.type(org, idOf('Acme').slice(25));
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$4.00'));
    expect(within(scope).queryByRole('table')).toBeNull();
    expect(optionsOf(scope, 'Split by')).toEqual(['Model', 'Provider']);
    await userEvent.type(within(scope).getByLabelText('Team ID'), idOf('ant'));
    await waitFor(() => expect(asked.at(-1)?.searchParams.get('scope_id')).toBe(idOf('ant')));
    expect(optionsOf(scope, 'Split by')).toEqual(['Model', 'Provider', 'Member']);
  });

  it('pages_usage::a_team_administrator_sees_the_teams_of_its_roles', async () => {
    const mine = (name: string, role: string) => ({ role, scope: { type: 'team', id: idOf(name) } });
    const { asked, scope } = await openSpending({
      teams: { Acme: ['cat', 'bee', 'ant'] },
      me: { grants: [mine('cat', 'team_admin'), mine('bee', 'viewer'), mine('ant', 'member')], permissions: ['spend:read', 'teams:read'] },
      spent: () => [{ provider: 'a', cost: '4' }],
    });
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$4.00'));
    expect(optionsOf(scope, 'Team')).toEqual(['bee', 'cat']);
    expect(asked.every((url) => url.searchParams.get('scope_id') === idOf('bee'))).toBe(true);
  });

  it('pages_usage::an_organization_administrator_can_choose_a_team_it_has_a_role_in_elsewhere', async () => {
    const at = (role: string, type: string, name: string) => ({ role, scope: { type, id: idOf(name) } });
    const { asked, scope } = await openSpending({
      orgs: ['Acme'],
      teams: { Acme: ['ant', 'bee'], Zed: ['zebra', 'yak'] },
      me: {
        grants: [at('org_admin', 'org', 'Acme'), at('team_admin', 'team', 'zebra'), at('viewer', 'team', 'ant'), at('member', 'team', 'yak')],
        permissions: ['spend:read', 'teams:read'],
      },
      spent: (of) => [{ provider: 'a', cost: of === `team:${idOf('zebra')}` ? '5' : of.startsWith('org:') ? '3' : '1' }],
    });
    // The team is no part of the organization that is shown, nor of its total.
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$3.00'));
    expect(optionsOf(scope, 'Team')).toEqual(['All teams', 'ant', 'bee', 'zebra']);
    expect(asked.some((url) => url.searchParams.get('scope_id') === idOf('zebra'))).toBe(false);
    expect(cellsOf(within(scope).getByRole('table', { name: 'Spend by team' })).map(([name]) => name)).not.toContain('zebra');
    await userEvent.selectOptions(within(scope).getByLabelText('Team'), 'zebra');
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$5.00'));
    await userEvent.selectOptions(within(scope).getByLabelText('Split by'), 'Member');
    expect(cellsOf(await within(scope).findByRole('table', { name: 'Spend by member' })).at(-1)?.[0]).toBe('zebra');
  });

  it('pages_usage::a_member_sees_their_own_use', async () => {
    const { asked, scope } = await openSpending({ spent: () => [{ provider: 'a', cost: '4' }] }, 'member');
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$4.00'));
    expect(within(scope).getByRole('heading', { name: 'Your use' })).toBeInTheDocument();
    expect(within(scope).queryByLabelText('Team')).toBeNull();
    expect(optionsOf(scope, 'Split by')).toEqual(['Model', 'Provider']);
    expect(asked.map((url) => `${String(url.searchParams.get('scope_type'))}:${String(url.searchParams.get('scope_id'))}`)).toEqual(
      asked.map(() => 'user:me'),
    );
  });

  it('pages_usage::the_members_of_a_team_add_up_to_its_total', async () => {
    const { scope } = await openSpending({
      teams: { Acme: ['ant'] },
      users: ['ada@example.com'],
      spent: (of, group) => {
        if (group === 'user') return [{ user_id: idOf('ada@example.com'), cost: '3', requests: 2 }];
        return of.startsWith('team:') ? [{ provider: 'a', cost: '4', requests: 5 }] : [];
      },
    });
    await userEvent.selectOptions(await within(scope).findByLabelText('Team'), 'ant');
    await userEvent.selectOptions(within(scope).getByLabelText('Split by'), 'Member');
    const table = await within(scope).findByRole('table', { name: 'Spend by member' });
    await waitFor(() =>
      expect(cellsOf(table)).toEqual([
        ['Member', 'Spend', 'Share', 'Requests'],
        ['ada@example.com', '$3.00', '75%', '2'],
        ['Not tied to a current member', '$1.00', '25%', '3'],
        ['ant', '$4.00', '100%', '5'],
      ]),
    );
  });

  it('pages_usage::chosen_dates_are_read_when_they_can_be', async () => {
    const { asked, scope } = await openSpending({ spent: () => [{ provider: 'a', cost: '4' }] });
    await waitFor(() => expect(figuresOf(scope)['Spend']).toBe('$4.00'));
    await userEvent.selectOptions(within(scope).getByLabelText('Period'), 'Choose dates');
    const [from, to] = [within(scope).getByLabelText('From'), within(scope).getByLabelText('To')];
    fireEvent.change(from, { target: { value: '2026-11-01' } });
    fireEvent.change(to, { target: { value: '2026-12-02' } });
    // Thirty-two days: one more than are shown.
    expect(await within(scope).findByRole('alert')).toBeInTheDocument();
    const before = asked.length;
    fireEvent.change(to, { target: { value: '2026-12-01' } });
    await waitFor(() => expect(asked.length).toBeGreaterThan(before));
    const read = asked.slice(before).find((url) => url.pathname.endsWith('/spend'));
    // The last day chosen is part of it; the gateway takes the day after the last.
    expect([read?.searchParams.get('from'), read?.searchParams.get('to')]).toEqual(['2026-11-01', '2026-12-02']);
  });

  it('pages_usage::the_reports_below_keep_their_own_dates', async () => {
    await openAs('admin', 'usage');
    const section = await sectionOf('usage', SPEND_TAB);
    const scope = await within(section).findByRole('group', { name: say('widgets.spend_overview') });
    // Of the gateway as it is: the test makes none of the spend.
    await waitFor(() => expect(figuresOf(scope)['Spend']).toMatch(/^\$[\d,]+\.\d\d/));
    await settled(section);
    const dates = () => [...section.querySelectorAll<HTMLInputElement>('input, select')].filter((field) => !scope.contains(field)).map((field) => field.value);
    const before = dates();
    const urls = spy();
    await userEvent.selectOptions(within(scope).getByLabelText('Period'), 'Last 7 days');
    await settled(section);
    await waitFor(() => expect(urls.some((url) => new URL(url).pathname === '/admin/v1/spend')).toBe(true));
    expect(urls.filter((url) => new URL(url).pathname.startsWith('/admin/v1/analytics'))).toEqual([]);
    expect(dates()).toEqual(before);
    // The title of the overview offers the export, which is a tab of its own, and to read it again.
    const title = within(section).getByRole('heading', { name: say('blocks.spend_overview') }).parentElement as HTMLElement;
    const read = urls.length;
    await userEvent.click(within(title).getByRole('button', { name: say('actions.reload') }));
    await waitFor(() => expect(urls.length).toBeGreaterThan(read));
    expect(urls.slice(read).filter((url) => new URL(url).pathname.startsWith('/admin/v1/analytics'))).toEqual([]);
    await userEvent.click(within(title).getByRole('link', { name: say('actions.export') }));
    expect(await screen.findByRole('heading', { level: 2, name: say('pages.usage.export_with_progress') })).toBeVisible();
  });

  it('lists::create_opens_in_a_panel_and_its_secret_outlives_escape_and_other_rows', async () => {
    await openAs('admin', 'admin-panel');
    const tokens = `/admin/v1/identity-providers/${SOME_ID}/scim-tokens`;
    const items = [{ id: 'tok-0', prefix: 'scim-old' }];
    stub(tokens, (method) => {
      if (method !== 'POST') return { items };
      items.push({ id: `tok-${String(items.length)}`, prefix: 'scim-new' });
      return { id: 'tok-1', token: 'scim-9f1c2b7e4a5d41c8a0b3', prefix: 'scim-new' };
    });
    const section = await sectionOf('admin-panel', 'scim_tokens_shown_once');
    const user = userEvent.setup();
    await chooseFor(section, { 'fields.idp_id': SOME_ID });
    // The form is not on the page until it is asked for.
    await within(section).findByText('scim-old');
    expect(within(section).queryByRole('form', { name: say('actions.create') })).toBeNull();
    const panel = await openCreate(section);
    await user.type(within(panel).getByLabelText(say('fields.body')), '{{}');
    const submit = within(panel).getByRole('button', { name: say('actions.create') });
    await user.click(submit);
    await within(panel).findByText('scim-9f1c2b7e4a5d41c8a0b3');
    // The list is read again and the secret is still there, whatever the reader presses.
    await within(section).findByText('scim-new');
    await user.keyboard('{Escape}');
    await user.click(within(section).getByRole('button', { name: `${say('actions.details')} tok-0` }));
    expect(within(panel).getByText('scim-9f1c2b7e4a5d41c8a0b3')).toBeInTheDocument();
    expect(within(panel).getByRole('alert')).toHaveTextContent(say('kit.secretHeld'));
    // A second one would take the place of the first, and another provider that of the whole list.
    expect(submit).toBeDisabled();
    await chooseFor(section, { 'fields.idp_id': SOME_ID.replace('01', '02') });
    expect(within(section).getByLabelText(say('fields.idp_id'))).toHaveValue(SOME_ID);
    expect(within(panel).getByText('scim-9f1c2b7e4a5d41c8a0b3')).toBeInTheDocument();
    await user.click(within(panel).getByRole('button', { name: say('kit.secretDone') }));
    expect(document.body.textContent).not.toContain('scim-9f1c2b7e4a5d41c8a0b3');
    await user.keyboard('{Escape}');
    expect(panel).not.toBeInTheDocument();
    expect(offeredIn(section, 'create')[0]).toHaveFocus();
  });

  it('lists::a_row_opens_its_details_and_the_panel_follows_the_row_after_a_refresh', async () => {
    const { gateway } = await openAs('admin', 'tag-management');
    const [kept, other] = [await newTag(gateway.org_admin.org_id), await newTag(gateway.org_admin.org_id)];
    cleanup();
    await openAs('admin', 'tag-management');
    const section = await sectionOf('tag-management', 'crud');
    await within(section).findByText(kept.name);
    const urls = spy();
    const panel = await openRow(section, kept.id);
    await within(panel).findByText('Version', { selector: 'dt' });
    expect(urls.filter((url) => new URL(url).pathname === `/admin/v1/tags/${kept.id}`)).toHaveLength(1);
    // Another row goes: the panel stays with its own.
    await userEvent.click(await rowAction(section, 'delete', other.id));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await waitFor(() => expect(within(section).queryByText(other.name)).toBeNull());
    expect(panel).toBeInTheDocument();
    // The same actions are in the panel; once its own row is gone, so is the panel.
    await userEvent.click(within(panel).getByRole('button', { name: `${say('actions.delete')} ${kept.name} ${kept.id}` }));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await waitFor(() => expect(panel).not.toBeInTheDocument());
    cleanup();

    // A list with more pages may only have moved its row: the panel stays, and shows the row as it is now.
    let state = 'active';
    const key = (name: string, now: string) => ({ id: `key-${name}`, name, state: now, prefix: 'p', team_id: null, expires_at: null });
    await openAs('admin', 'api-keys', async () => {
      stub('/admin/v1/keys', () => ({ items: [state === 'active' ? key('one', state) : key('two', 'active')], next_cursor: 'more' }));
      stub('/admin/v1/keys/key-one', () => key('one', state));
      stub('/admin/v1/keys/key-one/block', () => {
        state = 'blocked';
        return key('one', state);
      });
    });
    const keys = await sectionOf('api-keys', 'list_filter_search');
    const beside = await openRow(keys, 'key-one');
    await userEvent.click(within(beside).getByRole('button', { name: `${say('actions.block')} one key-one` }));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await within(keys).findByText('two');
    expect(await within(beside).findByRole('button', { name: `${say('actions.unblock')} one key-one` })).toBeVisible();
    expect(within(beside).queryByRole('button', { name: `${say('actions.block')} one key-one` })).toBeNull();
    const title = within(beside).getByRole('heading', { level: 2 }).parentElement as HTMLElement;
    expect(within(title).getByText(words('blocked'))).toHaveClass('status');
  });

  it('lists::a_report_calls_what_it_is_of_by_its_name', async () => {
    const { gateway } = await openAs('admin', 'usage', async ({ member }) => {
      stub('/admin/v1/analytics/user-agents', () => ({
        users: [
          { client_kind: 'browser', user_id: member.user_id, requests: 3 },
          { client_kind: 'browser', user_id: SOME_ID, requests: 1 },
        ],
      }));
    });
    const section = await sectionOf('usage', 'user_agent_analytics');
    const table = await within(section).findByRole('table', { name: 'Users' });
    expect(await within(table).findByText(gateway.member.email)).toBeVisible();
    expect(within(table).queryByText(gateway.member.user_id)).toBeNull();
    // One the console cannot name is still told from the others.
    expect(within(table).getByText(SOME_ID)).toBeVisible();
  });

  it('lists::nothing_is_asked_for_where_nothing_of_it_is_offered', async () => {
    const chooser = async () => {
      const section = await sectionOf('models-and-endpoints', 'passthrough_endpoints');
      await settled(section);
      return within(section).queryByRole('form', { name: say('kit.chooser') });
    };
    await openAs('admin', 'models-and-endpoints');
    expect(await chooser()).toBeVisible();
    cleanup();
    // Who may read the endpoints and change no key has no key to choose.
    await openAs('admin', 'models-and-endpoints', async () => {
      const { data } = await request<{ permissions: string[] }>('GET', '/admin/v1/me');
      stub('/admin/v1/me', () => ({ ...data, permissions: data.permissions.filter((one) => one !== 'keys:write') }));
    });
    expect(await chooser()).toBeNull();
  });

  it('lists::a_list_without_a_single_read_shows_the_row_and_sends_nothing', async () => {
    const limits = Object.fromEntries(Array.from({ length: 12 }, (_, at) => [`limit_of_kind_${String(at)}`, `each-${String(at)}`]));
    await signIn(connectGateway().admin);
    stub('/admin/v1/meta/roles', () => ({ roles: [{ name: 'tester', permissions: { short: 'one' }, limits }] }));
    renderApp(entryOf('users').path);
    const section = await sectionOf('users', 'roles');
    await within(section).findAllByRole('row');
    await settled(section);
    const urls = spy();
    const panel = await openRow(section);
    const held = within(panel).getByText('Limits', { selector: 'dt' }).parentElement?.querySelector('dd');
    // An object among the values is JSON in color: on lines of its own when it is long, within the line in a table.
    expect(JSON.parse(held?.querySelector('pre.json')?.textContent ?? 'null')).toEqual(limits);
    expect(held?.querySelectorAll('[data-kind="text"]')).toHaveLength(12);
    expect(section.querySelector('td pre')).toBeNull();
    expect(section.querySelectorAll('td .json [data-kind="text"]').length).toBeGreaterThan(0);
    expect(urls).toEqual([]);
  });

  it('lists::the_details_of_a_row_are_written_in_words', async () => {
    await signIn(connectGateway().admin);
    const row = { name: 'tester', permissions: ['teams:read', 'teams:write', 'spend:read'], platform_role: 'billing_admin', is_builtin: true, used_by: [], note: null };
    stub('/admin/v1/meta/roles', () => ({ roles: [row, { ...row, name: 'other', is_builtin: false }] }));
    renderApp(entryOf('users').path);
    const section = await sectionOf('users', 'roles');
    await settled(section);
    const panel = await openRow(section, 'tester');
    const facts = factsOf(panel);
    expect(facts).toMatchObject({
      Name: 'tester',
      'Platform role': say('options.platform_role.billing_admin'),
      'Is builtin': say('kit.yes'),
      'Used by': say('kit.none'),
      Note: say('kit.none'),
    });
    // What it may do stands by what it may do it to.
    const allowed = within(panel).getByRole('table', { name: 'Permissions' });
    expect(within(allowed).getAllByRole('row').map((one) => [...one.children].map((cell) => cell.textContent))).toEqual([
      [say('kit.resource'), say('kit.allowed')],
      ['Teams', 'Read, write'],
      ['Spend', 'Read'],
    ]);
  });

  it('lists::each_of_several_blocks_has_its_title_and_beside_it_what_it_offers', async () => {
    await openAs('admin', 'models-and-endpoints');
    const section = await sectionOf('models-and-endpoints', 'group_and_deployment_crud_enable_disable');
    for (const of of ['model-groups', 'deployments']) {
      const block = within(section).getByRole('region', { name: say(`blocks.${of}`) });
      const head = within(block).getByRole('heading', { level: 3 }).parentElement as HTMLElement;
      for (const does of ['create', 'reload']) {
        expect(within(head).getByRole('button', { name: say(`actions.${does}`) })).toBeInTheDocument();
      }
    }
  });

  it('lists::a_section_of_one_block_is_named_by_its_tab_alone', async () => {
    await openAs('admin', 'users');
    const roles = await sectionOf('users', 'roles');
    await settled(roles);
    expect(within(roles).queryByRole('heading', { level: 3 })).toBeNull();
  });

  /** The sections of the page that is open, by the titles of their tabs. */
  const tabsShown = async () =>
    within(await screen.findByRole('navigation', { name: say('kit.sections') })).getAllByRole('link').map((tab) => tab.textContent);

  it('lists::a_section_the_gateway_refuses_the_caller_has_no_tab', async () => {
    const { view } = await openAs('member', 'usage');
    expect(await tabsShown()).toEqual(
      ['cost_models_keys_users_mcp_endpoints_errors_tabs', 'entity_views_team_org_tag_customer_agent', 'export_with_progress'].map((fn) =>
        say(`pages.usage.${fn}`),
      ),
    );
    // Nor is a part of a section that is there refused.
    const spent = await sectionOf('usage', 'cost_models_keys_users_mcp_endpoints_errors_tabs');
    await settled(spent);
    expect(within(spent).queryAllByRole('alert')).toEqual([]);
    expect(within(spent).queryByRole('region', { name: say('blocks.analytics/errors') })).toBeNull();
    view.unmount();
    // What only a role of the whole gateway reads is not there for the administrator of an organization.
    await openAs('org_admin', 'router-settings');
    expect(await tabsShown()).toEqual([say('pages.router-settings.fields_schema')]);
  });

  it('lists::what_is_read_of_one_organization_starts_with_that_of_the_caller', async () => {
    const asked: URL[] = [];
    const { me } = await openAs('org_admin', 'cost-tracking', () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        const url = new URL(String(input));
        if (url.pathname === '/admin/v1/price-overrides') asked.push(url);
        return live(input, init);
      };
      return Promise.resolve();
    });
    const section = await sectionOf('cost-tracking', 'price_overrides');
    await settled(section);
    expect(within(section).queryAllByRole('alert')).toEqual([]);
    expect(new Set(asked.map((url) => url.searchParams.get('org_id')))).toEqual(new Set([me.orgs[0]]));
    // Nobody chose it, so an empty list is not one that a filter emptied.
    expect(within(section).queryByText(say('kit.emptyFiltered'))).toBeNull();
    expect(within(section).queryByRole('button', { name: say('actions.clear_filter') })).toBeNull();
  });

  it('lists::a_block_the_caller_is_not_offered_leaves_no_title', async () => {
    await openAs('org_admin', 'model-hub-table');
    const section = await sectionOf('model-hub-table', 'visibility_toggles_for_groups_agents_servers');
    await settled(section);
    expect(within(section).getAllByRole('table').length).toBeGreaterThan(0);
    expect(within(section).queryByRole('button', { name: say('actions.save') })).toBeNull();
    // One block is left, and the tab names it.
    expect(within(section).queryByRole('heading', { level: 3 })).toBeNull();
  });

  it('lists::a_list_with_nothing_to_narrow_it_by_has_its_columns_beside_its_actions', async () => {
    await openAs('admin', 'budgets');
    const title = (await screen.findByRole('heading', { level: 1 })).parentElement as HTMLElement;
    const columns = await within(title).findByRole('button', { name: say('kit.columns') });
    expect(within(title).getByRole('button', { name: say('actions.reload') })).toBeInTheDocument();
    expect(screen.queryByRole('search', { name: say('kit.filter') })).toBeNull();
    await userEvent.click(columns);
    expect(within(title).getAllByRole('checkbox').length).toBeGreaterThan(0);
  });

  it('lists::a_page_of_one_section_shows_one_title', async () => {
    await openAs('admin', 'workflows');
    const section = await sectionOf('workflows', 'runs_list_detail_events_messages');
    expect(within(section).getByRole('heading', { level: 2 })).toHaveClass('visually-hidden');
    const blocks = () => within(section).getAllByRole('heading', { level: 3 }).map((title) => title.textContent);
    expect(blocks()).toEqual([say('blocks.workflows/runs')]);
    await chooseFor(section, { 'objects.workflow_run': SOME_ID });
    expect(blocks()).toEqual(['runs', 'runs/{id}/events', 'runs/{id}/messages'].map((of) => say(`blocks.workflows/${of}`)));
  });

  it('lists::an_empty_list_says_whether_a_filter_or_the_absence_of_rows_is_why', async () => {
    const { gateway } = await openAs('admin', 'api-keys');
    await plantSecrets(gateway);
    cleanup();
    await openAs('admin', 'api-keys');
    const section = await sectionOf('api-keys', 'list_filter_search');
    await within(section).findAllByText('planted-secret');
    const user = userEvent.setup();
    const filter = () => within(section).getByLabelText(say('fields.q'));
    await searchList(section, 'no-key-has-this-name');
    await within(section).findByText(say('kit.emptyFiltered'));
    const nothingYet = (action: string) => say('kit.emptyCreate').replace('{{action}}', say(`actions.${action}`));
    expect(within(section).queryByText(nothingYet('create_key'))).toBeNull();
    await user.click(within(section).getByRole('button', { name: say('actions.clear_filter') }));
    await within(section).findAllByText('planted-secret');
    expect(filter()).toHaveValue('');
    // Nothing there at all: only who may add something is told how.
    for (const [who, text] of [['admin', nothingYet('create')], ['member', say('table.empty')]] as const) {
      cleanup();
      clearBrowserCookies();
      await signIn(connectGateway()[who]);
      stub('/admin/v1/prompts', () => ({ items: [], next_cursor: null }));
      renderApp(entryOf('prompts').path);
      const prompts = await sectionOf('prompts', 'crud_versions_environments');
      const said = await within(prompts).findByText(text);
      expect(within(prompts).queryByRole('button', { name: say('actions.clear_filter') })).toBeNull();
      // Its columns are those of its rows: without any there is no head to show, not an empty one.
      expect(within(said.closest('table') as HTMLElement).queryAllByRole('columnheader')).toEqual([]);
    }
  });

  it('lists::the_footer_counts_the_loaded_rows_and_never_a_total', async () => {
    await signIn(connectGateway().admin);
    stubRequestLogs({
      '': { items: [logRow('req_1', false), logRow('req_2', false)], next_cursor: 'more', total: 987654 },
      more: { items: [logRow('req_3', false)], next_cursor: null, total: 987654 },
    });
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await within(section).findByText('1 to 2');
    await userEvent.click(within(section).getByRole('button', { name: say('kit.nextPage') }));
    await within(section).findByText('3 to 3');
    // The section also says the window that was read, to the millisecond: no part of it has six digits.
    expect(section.textContent).not.toContain('987654');
  });

  it('pages_usage::spend_export_shows_its_progress', async () => {
    const opened = await openAs('admin', 'usage');
    const section = await sectionOf('usage', 'export_with_progress');
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say('fields.org_id')), opened.gateway.org_admin.org_id);
    await user.click(within(section).getByRole('button', { name: say('actions.export') }));
    const progress = await within(section).findByRole('status', { name: say('widgets.export_progress') });
    await waitFor(() => expect(within(progress).getByText(/^(queued|running|succeeded|failed)$/)).toBeInTheDocument());
    expect(screen.queryByText(say('shell.failed'))).toBeNull();
  });

  it('pages_usage::an_export_holds_the_last_day_that_is_chosen', async () => {
    const asked: unknown[] = [];
    // An organization runs two exports at once, which the cases beside this one take of theirs.
    let org = '';
    await openAs('admin', 'usage', async () => {
      const made = await request<{ id: string }>('POST', '/admin/v1/organizations', {
        body: { name: `org-${crypto.randomUUID()}` },
        idempotencyKey: crypto.randomUUID(),
      });
      org = made.data.id;
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        if (init?.method === 'POST' && new URL(String(input)).pathname === '/admin/v1/spend/exports') {
          asked.push(JSON.parse(String(init.body)));
        }
        return live(input, init);
      };
    });
    const section = await sectionOf('usage', 'export_with_progress');
    const pick = (name: string, value: string) =>
      fireEvent.change(within(section).getByLabelText(say(`fields.${name}`)), { target: { value } });
    await userEvent.type(within(section).getByLabelText(say('fields.org_id')), org);
    pick('from', '2026-04-15');
    pick('to', '2026-04-15');
    await userEvent.click(within(section).getByRole('button', { name: say('actions.export') }));
    expect(await within(section).findByRole('status', { name: say('widgets.export_progress') })).toBeVisible();
    // One day is a span, and the gateway leaves the day it is given as the end out.
    expect(asked).toEqual([{ org_id: org, format: 'csv', from: '2026-04-15', to: '2026-04-16' }]);
  });

  it('pages_usage::the_organization_of_an_export_is_chosen_by_its_name', async () => {
    const { gateway } = await openAs('org_admin', 'usage');
    const { data: own } = await request<{ name: string }>('GET', `/admin/v1/organizations/${gateway.org_admin.org_id}`);
    const section = await sectionOf('usage', 'export_with_progress');
    // The administrator of one organization exports what that has spent.
    await waitFor(() => expect(within(section).getByRole('combobox', { name: say('fields.org_id') })).toHaveValue(own.name));
    await userEvent.click(within(section).getByRole('button', { name: say('actions.export') }));
    expect(await within(section).findByRole('status', { name: say('widgets.export_progress') })).toBeVisible();
    cleanup();
    // Who has a role of the whole gateway says whose it is.
    await openAs('admin', 'usage');
    const all = await sectionOf('usage', 'export_with_progress');
    expect(within(all).getByRole('combobox', { name: say('fields.org_id') })).toHaveValue('');
  });

  it('pages_usage::window_caps_of_each_list_match_its_route', () => {
    // Every window of a list names the caps the gateway enforces for its route.
    const caps = new Map<string, number>([
      ['/admin/v1/request-logs', 31],
      ['/admin/v1/audit-logs', 31],
      ['/admin/v1/analytics/prompt-caching', 31],
      ['/admin/v1/analytics/prompt-caching/leaky-keys', 31],
      ['/admin/v1/spend', 366],
      ['/admin/v1/subscription-accounts/usage', 3660],
    ]);
    for (const page of PAGES) {
      for (const [fn, entry] of Object.entries(specs[page] ?? {})) {
        for (const panel of panelsOf(entry)) {
          if ((panel.kind !== 'list' && panel.kind !== 'report') || panel.window === undefined) continue;
          const cap = [...caps].find(([route]) => panel.path.split('?')[0]?.startsWith(route) === true)?.[1] ?? 366;
          expect(panel.window.maxDays, `${page}.${fn} ${panel.path}`).toBeLessThanOrEqual(cap);
          expect(panel.window.days, `${page}.${fn}`).toBeLessThanOrEqual(panel.window.maxDays);
        }
      }
    }
  });

  it('pages_usage::router_benchmarks_are_read_from_the_live_route_not_marked_unavailable', () => {
    const panels = panelsOf(specs['cost-optimization']?.['router_benchmarks']);
    expect(panels).toHaveLength(1);
    const panel = panels[0];
    expect(panel?.kind).toBe('report');
    expect(panel?.kind === 'report' ? panel.path : '').toBe('/admin/v1/router-profiles/{id}/benchmarks');
    expect(panel?.kind === 'report' ? panel.filters : []).toEqual(['start_date', 'end_date', 'api_key_id', 'user_id']);
  });

  it('pages_usage::shadow_eval_starts_lists_and_stops_jobs_on_the_live_routes', () => {
    const panels = panelsOf(specs['cost-optimization']?.['shadow_eval']);
    expect(panels).toHaveLength(1);
    const panel = panels[0];
    expect(panel?.kind).toBe('list');
    if (panel?.kind !== 'list') return;
    expect(panel.path).toBe('/admin/v1/shadow-evals');
    expect(panel.create?.method).toBe('POST');
    expect(panel.create?.path).toBe('/admin/v1/shadow-evals');
    expect(panel.create?.fields?.filter((field) => field.required === true).map((field) => field.name)).toEqual(['router_names', 'shadow_percentage']);
    expect(panel.rowActions?.map((action) => [action.key, action.method, action.path, action.confirm])).toEqual([
      ['stop', 'POST', '/admin/v1/shadow-evals/{id}/stop', true],
    ]);
    // No client-side permission: the gateway decides who may start or stop and the console shows its refusal.
    expect(panel.create?.needs).toBeUndefined();
    expect(panel.rowActions?.[0]?.needs).toBeUndefined();
  });

  it('pages_usage::subscription_accounts_show_their_fixed_cost_and_an_org_admin_cannot_write_a_global_account', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const made = await request<{ id: string }>('POST', '/admin/v1/subscription-accounts', {
      body: {
        name: 'console-plan',
        provider: 'chatgpt',
        account_id: 'console-acct',
        monthly_fee: '20.00',
        currency: 'EUR',
        billing_period_start: '2026-01-31',
      },
      idempotencyKey: crypto.randomUUID(),
    });
    const usage = await request<{ accounts: { fixed_cost: string; account: { id: string } }[] }>(
      'GET',
      '/admin/v1/subscription-accounts/usage?start_date=2026-02-01&end_date=2026-03-31',
    );
    expect(usage.data.accounts.find((row) => row.account.id === made.data.id)?.fixed_cost).toBe('40.00');
    cleanup();
    clearBrowserCookies();
    await openAs('org_admin', 'usage');
    const section = await sectionOf('usage', 'subscription_accounts');
    await settled(section);
    expect(within(section).queryByRole('alert')).toBeNull();
    const refused = await request('POST', '/admin/v1/subscription-accounts', {
      body: {
        name: 'org-admin-global',
        provider: 'chatgpt',
        account_id: 'x',
        monthly_fee: '1',
        billing_period_start: '2026-01-01',
      },
      idempotencyKey: crypto.randomUUID(),
    }).catch((error: unknown) => error);
    expect((refused as { status?: number }).status).toBe(403);
  });
});

describe('what a page opens with', () => {
  it('pages_usage::subscription_accounts_open_on_the_last_thirty_days', async () => {
    const asked: string[] = [];
    await openAs('admin', 'usage', () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        const { pathname, search } = new URL(String(input));
        if (pathname === '/admin/v1/subscription-accounts/usage') asked.push(search);
        return live(input, init);
      };
      return Promise.resolve();
    });
    const section = await sectionOf('usage', 'subscription_accounts');
    await settled(section);
    const day = (ago: number) => new Date(Date.now() - ago * 86_400_000).toISOString().slice(0, 10);
    // The gateway counts both days, and calls them by names of its own.
    expect(asked).toEqual([`?start_date=${day(29)}&end_date=${day(0)}`]);
    const range = within(section).getByLabelText(say('kit.window'));
    expect(range).toHaveValue('month');
    await userEvent.selectOptions(range, 'week');
    await waitFor(() => expect(asked.at(-1)).toBe(`?start_date=${day(6)}&end_date=${day(0)}`));
    await settled(section);
    expect(within(section).queryByRole('alert')).toBeNull();
  });

  it('pages_usage::a_trace_link_that_is_not_set_can_be_set_beside_it', async () => {
    // No template was ever saved here; the one this test saves is kept from the other tests.
    let stored: unknown;
    await openAs('admin', 'lens', () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) => {
        if (new URL(String(input)).pathname !== '/admin/v1/settings/observability') return live(input, init);
        if (init?.method === 'PUT') stored = JSON.parse(String(init.body));
        return Promise.resolve(
          stored === undefined
            ? Response.json({ error: { code: 'not_found', message: 'not found' } }, { status: 404 })
            : Response.json({ namespace: 'observability', value: stored, version: 1 }, { headers: { etag: '"1"' } }),
        );
      };
      return Promise.resolve();
    });
    const section = await sectionOf('lens', 'jump_to_own_otel_backend_via_template');
    expect(await within(section).findByText(say('widgets.trace_link_unset'))).toBeVisible();
    const template = await within(section).findByLabelText(say('settings.observability.trace_url_template'));
    expect(template).toHaveValue('');
    expect(within(section).queryByRole('alert')).toBeNull();
    fireEvent.change(template, { target: { value: 'https://traces.example.com/t/{trace_id}' } });
    await userEvent.click(within(section).getByRole('button', { name: say('actions.save') }));
    // The link is there as soon as its template is.
    await userEvent.type(await within(section).findByLabelText(say('fields.trace_id')), 'abc 1');
    await userEvent.click(within(section).getByRole('button', { name: say('actions.open_trace') }));
    expect(await within(section).findByRole('link')).toHaveAttribute('href', 'https://traces.example.com/t/abc%201');
  });
});

describe('guardrail evaluation settings', () => {
  const OWNER = 'user-a';
  const OTHER = 'user-b';

  afterEach(() => {
    vi.restoreAllMocks();
    try {
      window.localStorage.removeItem(storageKey(OWNER));
      window.localStorage.removeItem(storageKey(OTHER));
    } catch {
      // A test that made storage throw has restored it above.
    }
  });

  it('pages_usage::evaluation_settings_is_a_browser_only_widget_with_no_route', () => {
    const panels = panelsOf(specs['guardrails-monitor']?.['evaluation_settings']);
    expect(panels).toEqual([{ kind: 'widget', name: 'evaluation_settings' }]);
  });

  it('pages_usage::evaluation_settings_without_stored_values_show_the_reference_defaults', () => {
    render(<EvaluationSettings owner={OWNER} />);
    expect(screen.getByLabelText(say('widgets.evaluation_settings_prompt'))).toHaveValue(DEFAULT_PROMPT);
    // The schema only looks like JSON: it is in color, and nothing is said to be wrong with it.
    expect(screen.getByLabelText(say('widgets.evaluation_settings_schema'))).toHaveValue(DEFAULT_SCHEMA);
    expect(document.querySelectorAll('[data-kind="name"]').length).toBeGreaterThan(0);
    expect(document.querySelector('[data-tone="error"]')).toBeNull();
    expect(screen.getByLabelText(say('widgets.evaluation_settings_model'))).toHaveValue('');
  });

  it('pages_usage::evaluation_settings_saved_are_read_back_and_never_reach_the_gateway', async () => {
    const calls = spy();
    const user = userEvent.setup();
    render(<EvaluationSettings owner={OWNER} />);
    const model = screen.getByLabelText(say('widgets.evaluation_settings_model'));
    await user.type(model, 'judge-group');
    await user.click(screen.getByRole('button', { name: say('actions.save') }));
    expect(screen.getByRole('status')).toHaveTextContent(say('widgets.evaluation_settings_saved'));
    expect(readSettings(OWNER)).toEqual({ prompt: DEFAULT_PROMPT, schema: DEFAULT_SCHEMA, model: 'judge-group' });
    cleanup();
    render(<EvaluationSettings owner={OWNER} />);
    expect(screen.getByLabelText(say('widgets.evaluation_settings_model'))).toHaveValue('judge-group');
    expect(calls).toEqual([]);
  });

  it('pages_usage::evaluation_settings_saved_by_one_user_are_not_read_by_another_user_of_the_browser', async () => {
    const user = userEvent.setup();
    render(<EvaluationSettings owner={OWNER} />);
    await user.type(screen.getByLabelText(say('widgets.evaluation_settings_model')), 'judge-group');
    await user.click(screen.getByRole('button', { name: say('actions.save') }));
    expect(window.localStorage.getItem(storageKey(OWNER))).not.toBeNull();
    cleanup();
    expect(readSettings(OTHER)).toEqual(DEFAULTS);
    render(<EvaluationSettings owner={OTHER} />);
    expect(screen.getByLabelText(say('widgets.evaluation_settings_model'))).toHaveValue('');
    expect(window.localStorage.getItem(storageKey(OTHER))).toBeNull();
    expect(readSettings(OWNER).model).toBe('judge-group');
  });

  it('pages_usage::evaluation_settings_reset_prompt_restores_the_default_prompt', async () => {
    const user = userEvent.setup();
    render(<EvaluationSettings owner={OWNER} />);
    const prompt = screen.getByLabelText(say('widgets.evaluation_settings_prompt'));
    await user.clear(prompt);
    await user.type(prompt, 'short');
    await user.click(screen.getByRole('button', { name: say('widgets.evaluation_settings_reset_prompt') }));
    expect(prompt).toHaveValue(DEFAULT_PROMPT);
  });

  it('pages_usage::evaluation_settings_stored_malformed_fall_back_to_defaults_field_by_field', () => {
    window.localStorage.setItem(storageKey(OWNER), 'not json');
    expect(readSettings(OWNER)).toEqual(DEFAULTS);
    window.localStorage.setItem(storageKey(OWNER), JSON.stringify([1, 2]));
    expect(readSettings(OWNER)).toEqual(DEFAULTS);
    window.localStorage.setItem(storageKey(OWNER), JSON.stringify({ prompt: 7, schema: 'kept', model: null }));
    expect(readSettings(OWNER)).toEqual({ prompt: DEFAULT_PROMPT, schema: 'kept', model: '' });
  });

  it('pages_usage::evaluation_settings_with_storage_refused_show_defaults_and_say_the_save_was_refused', async () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('storage disabled');
    });
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('storage disabled');
    });
    const user = userEvent.setup();
    render(<EvaluationSettings owner={OWNER} />);
    expect(screen.getByLabelText(say('widgets.evaluation_settings_prompt'))).toHaveValue(DEFAULT_PROMPT);
    await user.click(screen.getByRole('button', { name: say('actions.save') }));
    expect(screen.getByRole('alert')).toHaveTextContent(say('widgets.evaluation_settings_refused'));
  });
});
