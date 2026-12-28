import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ApiError } from '../api/errors';
import { dataPlaneRequest, request, runtime } from '../api/request';
import { clearBrowserCookies } from '../test/gateway';
import { renderApp, signIn, strictI18n } from '../test/harness';
import {
  definePageCases,
  entryOf,
  offeredIn,
  openAs,
  openCreate,
  openRow,
  plantSecrets,
  rowAction,
  say,
  searchList,
  sectionOf,
  settled,
  wire,
  words,
} from '../test/pages';
import { panelsOf } from './kit/types';
import { defaultWindow, presetsOf, windowFault, windowOf } from './kit/window';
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
        return items(orgs.filter((org) => query('org_id') === null || query('org_id') === idOf(org)).flatMap((org) => named(teams[org] ?? [])));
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
  await openAs(who, 'usage', undefined, async () => {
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
    key_prefix: 'abcdefgh',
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
    const gateway = wire();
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
    const member = wire();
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
    expect((window as unknown as { __consolePwned?: number }).__consolePwned).toBeUndefined();

    // An organization administrator reads the request but is not offered its body, and the
    // gateway refuses the same read.
    cleanup();
    clearBrowserCookies();
    await openAs('org_admin', 'logs');
    const orgSection = await sectionOf('logs', LOGS);
    const orgPanel = await openRow(orgSection, requestId);
    await within(orgPanel).findByText('request_id', { selector: 'dt' });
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
    const gateway = wire();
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
    await user.selectOptions(within(usage).getByLabelText(say('fields.scope_type')), 'team');
    await user.type(within(usage).getByLabelText(say('fields.scope_id')), gateway.member.team_id);
    await user.click(within(usage).getAllByRole('button', { name: say('actions.load') })[0] as HTMLElement);
    await within(usage).findByRole('columnheader', { name: 'Cost' });
    expect(within(usage).getByRole('columnheader', { name: 'Metered only cost' })).toBeInTheDocument();
    // The path a list was read from is no name to show; a screen reader has it still.
    expect(within(usage).getByText(/^\/admin\/v1\/spend/, { selector: 'caption' })).toHaveClass('visually-hidden');
    cleanup();
    // The series of a report are named in words, and two columns are never headed the same.
    await openAs('admin', 'cost-optimization', undefined, async () => {
      const live = runtime.fetch;
      runtime.fetch = async (input, init) =>
        new URL(String(input)).pathname === '/admin/v1/router-profiles/profile/benchmarks'
          ? new Response(JSON.stringify({ by_status: [{ run: 'a', run_id: 'b', ended_at: 'c' }] }), {
              status: 200,
              headers: { 'content-type': 'application/json' },
            })
          : live(input, init);
    });
    const benchmarks = await sectionOf('cost-optimization', 'router_benchmarks');
    await user.type(within(benchmarks).getByLabelText(say('fields.id')), 'profile');
    await user.click(within(benchmarks).getByRole('button', { name: say('actions.load') }));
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
    const set = async (name: 'from' | 'to', value: string) => {
      const input = within(section).getByLabelText(say(`fields.${name}`));
      await user.clear(input);
      await user.type(input, value);
    };
    const ago = (days: number) => new Date(Date.now() - days * 86_400_000).toISOString();
    await user.selectOptions(within(section).getByLabelText(say('kit.window')), 'dates');
    await set('from', ago(40));
    await set('to', new Date().toISOString());
    await user.click(within(section).getByRole('button', { name: say('actions.apply_window') }));
    const refusal = say('kit.windowTooLong').replace('{{days}}', '31');
    await within(section).findByText(refusal);
    expect(asked()).toBe(0);
    // A window within the cap is sent.
    await set('from', ago(2));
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
    // Spend reads `[from, to)`: 366 days end the day after the last one counted.
    const spend = { days: 30, maxDays: 366 } as const;
    expect(windowFault(spend, { from: '2026-01-01', to: '2027-01-02' })).toBeUndefined();
    expect(windowFault(spend, { from: '2026-01-01', to: '2027-01-03' })).toBe('long');
    expect(windowFault(spend, { from: '2026-01-01', to: '2026-01-01' })).toBe('order');
    // Request logs take instants, at most 31 days apart.
    const logs = { days: 1, maxDays: 31, timestamps: true } as const;
    expect(windowFault(logs, { from: '2026-01-01T00:00:00Z', to: '2026-02-01T00:00:00Z' })).toBeUndefined();
    expect(windowFault(logs, { from: '2026-01-01T00:00:00Z', to: '2026-02-01T00:00:01Z' })).toBe('long');
    const fresh = defaultWindow(logs, new Date('2026-06-15T12:00:00Z'));
    expect(fresh).toEqual({ from: '2026-06-14T12:00:00.000Z', to: '2026-06-15T12:00:00.000Z' });
    expect(windowFault(logs, fresh)).toBeUndefined();
    const now = new Date('2026-06-15T12:00:00Z');
    expect(defaultWindow(spend, now)).toEqual({ from: '2026-05-17', to: '2026-06-16' });
    // Seven days are seven, today among them, whether the end is counted or not.
    expect(defaultWindow(days, now)).toEqual({ from: '2026-06-09', to: '2026-06-15' });
    expect(windowOf('week', spend, now)).toEqual({ from: '2026-06-09', to: '2026-06-16' });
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
    expect(offered(section)).toEqual(named(['hour', 'day', 'week', 'month', 'dates']));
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

  it('pages_usage::sampled_rows_show_the_sampled_data_notice', async () => {
    const gateway = wire();
    await signIn(gateway.admin);
    const stubbed = (rows: Record<string, unknown>[]) => stubRequestLogs({ '': { items: rows, next_cursor: null } });
    stubbed([logRow('req_sampled', true)]);
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await within(section).findByText('req_sampled');
    expect(section.querySelector('[data-notice="sampled"]')?.textContent).toBe(say('logs.sampled_notice'));
    cleanup();
    // Rows that each stand for one request carry no notice.
    stubbed([logRow('req_whole', false)]);
    renderApp(entryOf('logs').path);
    const plain = await sectionOf('logs', LOGS);
    await within(plain).findByText('req_whole');
    expect(plain.querySelector('[data-notice]')).toBeNull();
  });

  it('pages_usage::state_columns_colour_the_values_they_know', async () => {
    const gateway = wire();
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
    const gateway = wire();
    await signIn(gateway.admin);
    const seen = stubRequestLogs({
      '': { items: [logRow('req_first', false)], next_cursor: 'cursor-1' },
      'cursor-1': { items: [logRow('req_second', false)], next_cursor: null },
    });
    renderApp(entryOf('logs').path);
    const section = await sectionOf('logs', LOGS);
    await within(section).findByText('req_first');
    expect(within(section).queryByText('req_second')).toBeNull();
    const user = userEvent.setup();
    await user.click(within(section).getByRole('button', { name: say('kit.nextPage') }));
    await within(section).findByText('req_second');
    expect(within(section).queryByText('req_first')).toBeNull();
    expect(seen.some((search) => search.includes('cursor=cursor-1'))).toBe(true);
    // The last page ends the paging.
    expect(within(section).getByRole('button', { name: say('kit.nextPage') })).toBeDisabled();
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
      await signIn(wire().admin);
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
    await within(section).findByText('req_back');
    expect(within(section).queryByRole('alert')).toBeNull();
    // Whoever may not read it is not asked to try again.
    cleanup();
    clearBrowserCookies();
    answers.push(403);
    const closed = await show();
    expect(await within(closed).findByRole('alert')).toHaveTextContent(say('shell.forbidden'));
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
    const { asked, busiest, scope } = await openSpending({
      teams: { Acme: names },
      spent: (of) => {
        const spending: Record<string, Spent[]> = {
          [`team:${idOf('ant')}`]: [{ provider: 'a', cost: '10.10', requests: 3 }],
          [`team:${idOf('bee')}`]: [{ provider: 'a', cost: '20.2', requests: 4 }, { provider: 'b', cost: '0.1' }],
          [`team:${idOf('cat')}`]: [{ provider: 'a', cost: '5', requests: 2 }],
          [`org:${idOf('Acme')}`]: [{ provider: 'a', cost: '40.3', requests: 11 }, { provider: 'b', cost: '0.1' }],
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
    // The page's title offers the export, which is a tab of its own, and to read the overview again.
    const title = screen.getByRole('heading', { level: 1 }).parentElement as HTMLElement;
    const read = urls.length;
    await userEvent.click(within(title).getByRole('button', { name: say('actions.reload') }));
    await waitFor(() => expect(urls.length).toBeGreaterThan(read));
    expect(urls.slice(read).filter((url) => new URL(url).pathname.startsWith('/admin/v1/analytics'))).toEqual([]);
    await userEvent.click(within(title).getByRole('link', { name: say('actions.export') }));
    expect(await screen.findByRole('heading', { level: 2, name: say('pages.usage.export_with_progress') })).toBeVisible();
  });

  it('lists::create_opens_in_a_panel_and_its_secret_outlives_escape_and_other_rows', async () => {
    await openAs('admin', 'admin-panel', Object.fromEntries(entryOf('admin-panel').gated.map((name) => [name, true])));
    const tokens = '/admin/v1/identity-providers/idp-1/scim-tokens';
    const items = [{ id: 'tok-0', prefix: 'scim-old' }];
    stub(tokens, (method) => {
      if (method !== 'POST') return { items };
      items.push({ id: `tok-${String(items.length)}`, prefix: 'scim-new' });
      return { id: 'tok-1', token: 'scim-9f1c2b7e4a5d41c8a0b3', prefix: 'scim-new' };
    });
    const section = await sectionOf('admin-panel', 'scim_tokens_shown_once');
    const user = userEvent.setup();
    await user.type(within(section).getByLabelText(say('fields.idp_id')), 'idp-1');
    await user.click(within(section).getByRole('button', { name: say('actions.load') }));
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
    // A second one would take the place of the first.
    expect(submit).toBeDisabled();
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
    await within(panel).findByText('version', { selector: 'dt' });
    expect(urls.filter((url) => new URL(url).pathname === `/admin/v1/tags/${kept.id}`)).toHaveLength(1);
    // Another row goes: the panel stays with its own.
    await userEvent.click(await rowAction(section, 'delete', other.id));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await waitFor(() => expect(within(section).queryByText(other.name)).toBeNull());
    expect(panel).toBeInTheDocument();
    // The same actions are in the panel; once its own row is gone, so is the panel.
    await userEvent.click(within(panel).getByRole('button', { name: `${say('actions.delete')} ${kept.id}` }));
    await userEvent.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await waitFor(() => expect(panel).not.toBeInTheDocument());
  });

  it('lists::a_list_without_a_single_read_shows_the_row_and_sends_nothing', async () => {
    await openAs('admin', 'users');
    const section = await sectionOf('users', 'roles');
    await within(section).findAllByRole('row');
    await settled(section);
    const urls = spy();
    const panel = await openRow(section);
    expect(within(panel).getByText('permissions', { selector: 'dt' })).toBeInTheDocument();
    expect(urls).toEqual([]);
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
      await signIn(wire()[who]);
      stub('/admin/v1/prompts', () => ({ items: [], next_cursor: null }));
      renderApp(entryOf('prompts').path);
      const prompts = await sectionOf('prompts', 'crud_versions_environments');
      await within(prompts).findByText(text);
      expect(within(prompts).queryByRole('button', { name: say('actions.clear_filter') })).toBeNull();
    }
  });

  it('lists::the_footer_counts_the_loaded_rows_and_never_a_total', async () => {
    await signIn(wire().admin);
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

  it('pages_usage::window_caps_of_each_list_match_its_route', () => {
    // Every window of a list names the caps the gateway enforces for its route.
    const caps = new Map<string, number>([
      ['/admin/v1/request-logs', 31],
      ['/admin/v1/audit-logs', 31],
      ['/admin/v1/analytics/prompt-caching', 31],
      ['/admin/v1/analytics/prompt-caching/leaky-keys', 31],
      ['/admin/v1/spend', 366],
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
    expect(panel.create?.fields?.filter((field) => field.required === true).map((field) => field.name)).toEqual(['shadow_percentage']);
    expect(panel.rowActions?.map((action) => [action.key, action.method, action.path, action.confirm])).toEqual([
      ['stop', 'POST', '/admin/v1/shadow-evals/{id}/stop', true],
    ]);
    // No client-side permission: the gateway decides who may start or stop and the console shows its refusal.
    expect(panel.create?.needs).toBeUndefined();
    expect(panel.rowActions?.[0]?.needs).toBeUndefined();
  });

  it('pages_usage::subscription_accounts_show_their_fixed_cost_and_an_org_admin_cannot_write_a_global_account', async () => {
    const gateway = wire();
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
    expect(within(section).queryByText(say('shell.failed'))).toBeNull();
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
    expect(screen.getByLabelText(say('widgets.evaluation_settings_schema'))).toHaveValue(DEFAULT_SCHEMA);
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
