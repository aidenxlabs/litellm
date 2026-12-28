import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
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
    await user.type(within(usage).getByLabelText(say('fields.scope_type')), 'team');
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
      expect(await within(section).findByText(state)).toHaveAttribute('data-tone', tone);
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
    await user.click(within(section).getByRole('button', { name: say('actions.load_more') }));
    await within(section).findByText('req_second');
    expect(within(section).getByText('req_first')).toBeInTheDocument();
    expect(seen.some((search) => search.includes('cursor=cursor-1'))).toBe(true);
    // The last page ends the paging.
    expect(within(section).queryByRole('button', { name: say('actions.load_more') })).toBeNull();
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
    const count = (key: string, n: number) => say(key).replace('{{n}}', String(n));
    await within(section).findByText(count('kit.loadedMore', 2));
    await userEvent.click(within(section).getByRole('button', { name: say('actions.load_more') }));
    await within(section).findByText(count('kit.loaded', 3));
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
