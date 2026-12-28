import { cleanup, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { expect, it } from 'vitest';

import { request, runtime } from '../api/request';
import { readCsrfToken } from '../auth/csrf';
import type { Me } from '../api/client';
import en from '../i18n/locales/en.json';
import registry from '../../pages.json';
import { specs } from '../pages/registry';
import { panelsOf, widenedBy } from '../pages/kit/types';
import type { ListPanel, PageSpec, Panel, SettingPanel } from '../pages/kit/types';
import { defaultWindow } from '../pages/kit/window';
import { fillPath, pathParams } from '../pages/kit/write';
import { connectGateway } from './gateway';
import type { Seed } from './gateway';
import { openAllPages, renderApp, signIn } from './harness';
import { placeOf } from './places';
import type { Place } from './places';
import type { PageEntry } from '../routes';

const messages = en as Record<string, string>;

/** The English text of a key; a key that is not there fails the test, as strict i18n does. */
export function say(key: string): string {
  const text = messages[key];
  if (text === undefined) throw new Error(`missing i18n key: ${key}`);
  return text;
}

/** A state as a list shows it: `pending_claim` as “Pending claim”. */
export const words = (state: string): string =>
  state.charAt(0).toUpperCase() + state.slice(1).replaceAll('_', ' ');

/** Values a real gateway holds that no page may ever show: a key secret issued now, the admin's
 * password, and the CSRF token of the session. The key is the seeded member's: a key's owner must
 * be a member of its team, and the administrator holds no membership. */
export async function plantSecrets(gateway: Seed): Promise<string[]> {
  const made = await request<{ secret: string }>('POST', '/admin/v1/keys', {
    body: {
      team_id: gateway.member.team_id,
      name: 'planted-secret',
      scopes: ['inference'],
      owner: { user_id: gateway.member.user_id },
    },
    idempotencyKey: crypto.randomUUID(),
  });
  return [made.data.secret, gateway.admin.password, readCsrfToken() ?? ''].filter((value) => value !== '');
}

const SECRET_KEY = /(secret|password|private_key|api_key|token)$/i;

function secretValues(value: unknown, into: string[]): void {
  if (Array.isArray(value)) {
    for (const item of value) secretValues(item, into);
  } else if (typeof value === 'object' && value !== null) {
    for (const [key, item] of Object.entries(value)) {
      if (typeof item === 'string' && SECRET_KEY.test(key) && item.length >= 8) into.push(item);
      else secretValues(item, into);
    }
  }
}

/** Records every secret-looking string the gateway sends in a JSON reply from now on. */
export function watchReplies(): { secrets: () => string[] } {
  const seen: string[] = [];
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const resp = await live(input, init);
    if ((resp.headers.get('content-type') ?? '').includes('json')) {
      secretValues(await resp.clone().json().catch(() => null), seen);
    }
    return resp;
  };
  return { secrets: () => seen };
}

export const entryOf = (id: string): PageEntry => {
  const entry = (registry.pages as PageEntry[]).find((page) => page.id === id);
  if (entry === undefined) throw new Error(`no page ${id}`);
  return entry;
};

export type Who = 'admin' | 'member' | 'org_admin' | 'bare' | 'anonymous';

const NOBODY: Me = { caller: 'external', user_id: null, grants: [], orgs: [], teams: [] };

/** Points the console at the real gateway and, when `features` is given, makes `/admin/v1/me`
 * report those licensed features (the gateway under test reports none). */
export function wire(features?: Record<string, boolean>): Seed {
  const gateway = connectGateway();
  if (features !== undefined) {
    const live = runtime.fetch;
    runtime.fetch = async (input, init) => {
      const resp = await live(input, init);
      if (String(input).endsWith('/admin/v1/me') && resp.ok) {
        const me = (await resp.json()) as object;
        return new Response(JSON.stringify({ ...me, features }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }
      return resp;
    };
  }
  return gateway;
}

/** Shows page `id` to `who`. `prepare` runs signed in, before the page is there. */
export async function openAs(
  who: Who,
  id: string,
  features?: Record<string, boolean>,
  prepare?: (gateway: Seed) => Promise<void>,
) {
  const gateway = wire(features);
  let me = NOBODY;
  if (who !== 'anonymous') {
    await signIn(gateway[who]);
    me = (await request<Me>('GET', '/admin/v1/me')).data;
  }
  await prepare?.(gateway);
  const view = renderApp(entryOf(id).path);
  return { gateway, me, view };
}

export function holds(me: Me): (permission: string) => boolean {
  return (permission) => me.permissions?.includes(permission) ?? false;
}

/** Every settings panel of the console, with the `<page id>.<function>` it is in. */
export function settingPanels(): { section: string; panel: SettingPanel }[] {
  return Object.entries(specs).flatMap(([id, spec]) =>
    Object.keys(spec).flatMap((fn) =>
      panelsOf(spec[fn]).flatMap((panel) => (panel.kind === 'setting' ? [{ section: `${id}.${fn}`, panel }] : [])),
    ),
  );
}

/** The section of function `fn`, opened through the directory of its page when it has one. On a page
 * that is one list, the section is that list; on one that has no sections, what stands for `fn`. */
export async function sectionOf(id: string, fn: string): Promise<HTMLElement> {
  const place = placeOf(entryOf(id), fn);
  if (place.kind === 'control') return screen.findByRole(place.role, { name: say(place.name) });
  if (place.kind === 'note') return screen.findByText(say(place.text));
  if (place.kind !== 'page' && place.kind !== 'section') {
    return screen.findByRole('region', { name: say(`nav.${id}`) });
  }
  const name = say(`pages.${id}.${fn}`);
  if (place.kind === 'section') {
    const directory = await screen.findByRole('navigation', { name: say('kit.sections') });
    await userEvent.click(within(directory).getByRole('link', { name }));
  }
  const heading = await screen.findByRole('heading', { level: 2, name });
  const section = heading.closest('section');
  if (section === null) throw new Error(`${id}.${fn} has no section`);
  return section;
}

export async function settled(scope: HTMLElement): Promise<void> {
  await waitFor(() => expect(within(scope).queryAllByText(say('shell.loading'))).toEqual([]));
}

function offered(
  submit: { needs?: string | undefined; widens?: string | undefined },
  can: (permission: string) => boolean,
  licensed: (feature: string) => boolean,
): boolean {
  return (
    (submit.needs === undefined || can(submit.needs)) &&
    (submit.widens === undefined || licensed(submit.widens))
  );
}

/** The buttons of `action` that the section `scope` offers: its own, and beside the title of the page
 * those of its leading list. */
export function offeredIn(scope: HTMLElement, action: string): HTMLElement[] {
  const title = document.querySelector<HTMLElement>('.title-actions');
  return [scope, ...(title === null ? [] : [title])].flatMap((place) =>
    within(place).queryAllByRole('button', { name: say(`actions.${action}`) }),
  );
}

/** Opens the form of a new entry of the list in `scope`; its panel. */
export async function openCreate(scope: HTMLElement, action = 'create'): Promise<HTMLElement> {
  const name = say(`actions.${action}`);
  const button = await waitFor(() => {
    const [found] = offeredIn(scope, action);
    if (found === undefined) throw new Error(`nothing offers ${action}`);
    return found;
  });
  await userEvent.click(button);
  return within(scope).findByRole('group', { name });
}

/** Searches the list in `scope` for `text`; nothing is no search. */
export async function searchList(scope: HTMLElement, text: string): Promise<void> {
  const field = await within(scope).findByLabelText(say('fields.q'));
  await userEvent.clear(field);
  await userEvent.type(field, `${text}{Enter}`);
}

/** The name of the filter `name` in the row above a list. */
const filterSaid = (name: string): string => messages[`filters.${name}`] ?? say(`fields.${name}`);

/** Opens the filter `name` of the list in `scope`, whether it is set or not; the row it is in. */
export async function openFilter(scope: HTMLElement, name: string): Promise<HTMLElement> {
  const bar = await within(scope).findByRole('search');
  const label = filterSaid(name);
  await userEvent.click(within(bar).getByRole('button', { name: (said) => said === label || said.startsWith(`${label}: `) }));
  return bar;
}

/** Narrows the list in `scope` to those whose `name` is `value`: one of a few values, a whole id or a text. */
export async function setFilter(scope: HTMLElement, name: string, value: string): Promise<void> {
  const bar = await openFilter(scope, name);
  if (within(bar).queryByRole('menu') !== null) {
    await userEvent.click(within(bar).getByRole('menuitemradio', { name: say(`options.${name}.${value}`) }));
    return;
  }
  const field = within(bar).getByLabelText(filterSaid(name));
  expect(field).toHaveFocus();
  await userEvent.keyboard(value);
  // A whole id is sent as it is there.
  if (field.isConnected) await userEvent.keyboard('{Enter}');
}

/** Whether a panel named `name` shows a row: by the name of the row, or a request by its time. */
const isRowPanel = (name: string): boolean =>
  name.startsWith(`${say('actions.details')}: `) || name.startsWith(say('logs.request_at').replace('{{time}}', ''));

/** Opens the details of row `id` of the list in `scope`, or of its first row; their panel. */
export async function openRow(scope: HTMLElement, id?: string): Promise<HTMLElement> {
  const named = (name: string) => name.startsWith(`${say('actions.details')} `) && (id === undefined || name.endsWith(` ${id}`));
  const [button] = await within(scope).findAllByRole('button', { name: named });
  await userEvent.click(button as HTMLElement);
  return within(scope).findByRole('group', { name: isRowPanel });
}

/** The entry of action `key` in the menu of row `id`, opened. */
export async function rowAction(scope: HTMLElement, key: string, id: string): Promise<HTMLElement> {
  const of = (words: string) => (name: string) => name.startsWith(`${words} `) && name.endsWith(` ${id}`);
  await userEvent.click(await within(scope).findByRole('button', { name: of(say('kit.actions')) }));
  return within(scope).findByRole('menuitem', { name: of(say(`actions.${key}`)) });
}

/** The tab `key` in the details of a row, opened. */
export async function openTab(panel: HTMLElement, key: 'access' | 'spend'): Promise<HTMLElement> {
  const name = say(`tabs.${key}`);
  await userEvent.click(within(panel).getByRole('tab', { name }));
  return within(panel).findByRole('tabpanel', { name });
}

export async function closePanel(panel: HTMLElement): Promise<void> {
  await userEvent.click(within(panel).getByRole('button', { name: say('actions.close') }));
  await waitFor(() => expect(panel).not.toBeInTheDocument());
}

/** A new team of the organization, made by whoever is signed in. */
export async function newTeam(org_id: string): Promise<{ id: string; name: string }> {
  const name = `team-${crypto.randomUUID()}`;
  const made = await request<{ id: string }>('POST', '/admin/v1/teams', {
    body: { org_id, name },
    idempotencyKey: crypto.randomUUID(),
  });
  return { id: made.data.id, name };
}

/** The button that says which team an inference page works for, and opens the others. */
export const teamButton = (name: string) =>
  screen.findByRole('button', { name: say('team.current').replace('{{name}}', name) });

/** The entry of a team in the list that is open. */
export const teamListed = async (name: string) =>
  within(await screen.findByRole('listbox')).findByRole('option', { name: (label) => label.startsWith(name) });

/** Records every write the console sends from now on: its path, its body and its `If-Match`. */
export function watchWrites(): { path: string; body: unknown; ifMatch: string | null }[] {
  const sent: { path: string; body: unknown; ifMatch: string | null }[] = [];
  const live = runtime.fetch;
  runtime.fetch = (input, init) => {
    if ((init?.method ?? 'GET') !== 'GET') {
      sent.push({
        path: new URL(String(input)).pathname,
        body: typeof init?.body === 'string' ? (JSON.parse(init.body) as unknown) : undefined,
        ifMatch: new Headers(init?.headers).get('if-match'),
      });
    }
    return live(input, init);
  };
  return sent;
}

type Row = Readonly<Record<string, unknown>>;

/** Answers the list at `path` with `rows`, and the read of one of them with that row under its
 * version: for rows no management route makes, or none the gateway under test may make. */
export function stubRows(path: string, rows: readonly Row[], idField = 'id'): void {
  const live = runtime.fetch;
  runtime.fetch = async (input, init) => {
    const at = new URL(String(input)).pathname;
    const one = rows.find((row) => at === `${path}/${encodeURIComponent(String(row[idField]))}`);
    if ((init?.method ?? 'GET') !== 'GET' || (at !== path && one === undefined)) return live(input, init);
    const headers = new Headers({ 'content-type': 'application/json' });
    if (one !== undefined) headers.set('etag', `"${String(one['version'] ?? 1)}"`);
    return new Response(JSON.stringify(one ?? { items: rows, next_cursor: null }), { status: 200, headers });
  };
}

/** Lets the gateway answer the read of what keys were used for and changes the entries of its reply;
 * `asked` holds the ids of every such read. */
export function changeUsage(change: (entry: Row) => readonly Row[]): { asked: string[] } {
  const live = runtime.fetch;
  const asked: string[] = [];
  runtime.fetch = async (input, init) => {
    const url = new URL(String(input));
    const resp = await live(input, init);
    if (url.pathname !== '/admin/v1/keys/usage') return resp;
    asked.push(url.searchParams.get('ids') ?? '');
    const { items } = (await resp.json()) as { items: Row[] };
    return new Response(JSON.stringify({ items: items.flatMap(change) }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  };
  return { asked };
}

/** The headings of the table of `section`; the one of the boxes that select a row has no words. */
export const headings = (section: HTMLElement): (string | null)[] =>
  within(section)
    .getAllByRole('columnheader')
    .map((head) => head.textContent)
    .filter((words) => words !== '');

const made = async (path: string, body: Row, method = 'POST'): Promise<string> =>
  (
    await request<{ id: string }>(method, path, {
      body,
      ...(method === 'POST' ? { idempotencyKey: crypto.randomUUID() } : {}),
    })
  ).data.id;

/** A new key, as `owner` or else as the caller, who has to be a member of the team; its id. */
export async function createKey(teamId: string, name: string, owner?: string): Promise<string> {
  const reply = await request<{ key_id: string }>('POST', '/admin/v1/keys', {
    body: { team_id: teamId, name, scopes: ['inference'], ...(owner === undefined ? {} : { owner: { user_id: owner } }) },
    idempotencyKey: crypto.randomUUID(),
  });
  return reply.data.key_id;
}

/** Puts a row into the list at a path, for every list whose rows have forms. */
const ROWS: Readonly<Record<string, (name: string, gateway: Seed) => unknown>> = {
  '/admin/v1/access-groups': (name) => made('/admin/v1/access-groups', { name }),
  '/admin/v1/alert-detectors': () =>
    made('/admin/v1/alert-detectors/hanging', { settings: { every_s: 60, after_s: 300 } }, 'PATCH'),
  '/admin/v1/cost-adjustments': () =>
    made('/admin/v1/cost-adjustments', { provider: 'openai', margin: '0.1', effective_from: new Date().toISOString() }),
  '/admin/v1/credentials': (name) =>
    made('/admin/v1/credentials', { name, kind: 'api_key', payload: { api_key: 'sk-of-a-row' } }),
  '/admin/v1/deployments': async (name) =>
    made('/admin/v1/deployments', {
      group_id: await made('/admin/v1/model-groups', { name }),
      provider: 'openai',
      endpoint: { kind: 'url', base_url: 'https://api.example.com' },
      upstream_model: name,
    }),
  // A key's owner is a member of its team, which the administrator is not.
  '/admin/v1/keys': (name, { member }) => createKey(member.team_id, name, member.user_id),
  '/admin/v1/limit-policy-templates': (name) => made('/admin/v1/limit-policy-templates', { name, policy: {} }),
  '/admin/v1/mcp-servers': (name) =>
    made('/admin/v1/mcp-servers', {
      name,
      transport: 'http',
      url: 'https://mcp.example.com/mcp',
      auth: { kind: 'none' },
      default_cost_per_query: '0',
    }),
  '/admin/v1/mcp-toolsets': (name) => made('/admin/v1/mcp-toolsets', { name, tools: {} }),
  '/admin/v1/me/mcp-servers': (name) =>
    stubRows('/admin/v1/me/mcp-servers', [{ server_id: name, name, transport: 'http', auth: 'byok', credential: null, missing_variables: [] }], 'server_id'),
  '/admin/v1/memories': (id, { org_admin }) =>
    stubRows('/admin/v1/memories', [{ id, org_id: org_admin.org_id, key: 'k', value: 'v', metadata: null, user_id: null, team_id: null, version: 1 }]),
  '/admin/v1/model-groups': (name) => made('/admin/v1/model-groups', { name }),
  '/admin/v1/passthrough-endpoints': (name) =>
    made('/admin/v1/passthrough-endpoints', { path: `/${name}`, target: 'https://example.com/x', cost_per_request: '0' }),
  '/admin/v1/policies': (name) => made('/admin/v1/policies', { name }),
  '/admin/v1/price-overrides': (key) =>
    made('/admin/v1/price-overrides', { key, price: { input_cost_per_token: 0.000001, output_cost_per_token: 0.000002 } }),
  // Projects are a licensed feature.
  '/admin/v1/projects': (id, { org_admin }) =>
    stubRows('/admin/v1/projects', [{ id, org_id: org_admin.org_id, team_id: 'team', name: 'row', allowed_models: [], version: 1 }]),
  '/admin/v1/router-profiles': (id) =>
    stubRows('/admin/v1/router-profiles', [{ id, name: 'row', kind: 'adaptive', config: {}, default_target: null, tags: [], org_id: null, version: 1 }]),
  '/admin/v1/skills': (id) =>
    stubRows('/admin/v1/skills', [{ id, name: 'row', visibility: 'private', owner_org_id: null, version: 1 }]),
  '/admin/v1/subscription-accounts': (name) =>
    made('/admin/v1/subscription-accounts', {
      name,
      provider: 'chatgpt',
      account_id: name,
      monthly_fee: '1',
      billing_period_start: '2026-01-01',
    }),
  '/admin/v1/tags': (name, { org_admin }) => made('/admin/v1/tags', { org_id: org_admin.org_id, name }),
  '/admin/v1/teams': (name, { org_admin }) => made('/admin/v1/teams', { org_id: org_admin.org_id, name }),
  '/admin/v1/tools': (id) =>
    stubRows('/admin/v1/tools', [{ id, name: 'row', kind: 'mcp', server_id: null, owner_org: null, policy: null }]),
  // The gateway is seeded with users.
  '/admin/v1/users': () => undefined,
};

async function haveRow(path: string, gateway: Seed): Promise<void> {
  const put = ROWS[path];
  if (put === undefined) throw new Error(`no row for ${path}`);
  // A name every kind of row takes: an MCP server's has no dashes.
  await put(`row_${crypto.randomUUID().replaceAll('-', '_')}`, gateway);
}

/** Every list of `panels` whose rows have forms has a row. */
async function haveRows(panels: readonly Panel[], gateway: Seed): Promise<void> {
  for (const panel of panels) {
    if (panel.kind === 'list' && panel.rowForms !== undefined && pathParams(panel.path).length === 0) {
      await haveRow(panel.path, gateway);
    }
  }
}

/** The forms in the details of the first row of a list are the ones the caller may use on it. */
async function expectRowForms(
  scope: HTMLElement,
  panel: ListPanel,
  can: (permission: string) => boolean,
  licensed: (feature: string) => boolean,
): Promise<void> {
  const [first] = visibleRows((await request<unknown>('GET', panel.path)).data) ?? [];
  if (first === undefined) throw new Error(`${panel.path} has no row`);
  const row = first as Row;
  const beside = await openRow(scope, String(row[panel.idField ?? 'id']));
  await settled(beside);
  for (const { action, submit, when, version } of panel.rowForms ?? []) {
    // A form saved under the `ETag` of the read is of a resource whose read has one.
    if (version === 'etag') {
      const read = await request<unknown>('GET', fillPath(panel.detail?.path ?? '', row));
      expect(read.etag, `${action}: ETag`).toBeDefined();
    }
    // Nothing was filtered: a form of an organization's own entries is not for this row.
    const applies =
      when?.filter?.present !== true &&
      (when?.row === undefined || (row[when.row.field] !== null && row[when.row.field] !== undefined) === when.row.present);
    const shown = within(beside).queryAllByRole('form', { name: say(`actions.${action}`) }).length > 0;
    expect(shown, action).toBe(applies && offered(submit, can, licensed));
  }
  await closePanel(beside);
}

/** Opens what function `place` of a page that is one list stands behind: the panel of a button, or the
 * details of the first row, at the tab. */
async function openPlace(scope: HTMLElement, place: Place): Promise<HTMLElement> {
  if (place.kind === 'button') return openCreate(scope, place.action);
  if (place.kind !== 'row') return scope;
  const beside = await openRow(scope);
  await settled(beside);
  return place.part === 'actions' ? beside : openTab(beside, place.part);
}

/** What a function of a page that is one list shows a caller who holds `can`: its button and the
 * fields behind it, or what a row has of it. */
async function expectInList(
  scope: HTMLElement,
  place: Place,
  panel: Panel,
  can: (permission: string) => boolean,
  licensed: (feature: string) => boolean,
): Promise<void> {
  if (place.kind === 'button' && panel.kind === 'form') {
    const shown = offered(panel.submit, can, licensed);
    await settled(scope);
    expect(offeredIn(scope, place.action).length > 0).toBe(shown);
    if (!shown) return;
    const beside = await openPlace(scope, place);
    for (const { name, label } of panel.submit.fields ?? []) {
      expect(within(beside).getByLabelText(say(`fields.${label ?? name}`))).toBeInTheDocument();
    }
  } else if (place.kind === 'link' && panel.kind === 'link') {
    await settled(scope);
    const links = screen.queryAllByRole('link', { name: say(`actions.${place.action}`) });
    expect(links.map((link) => link.getAttribute('href')?.replace(/^.*(?=\?)/, ''))).toEqual(can(panel.needs) ? [panel.to] : []);
  } else if (place.kind === 'row' && place.part === 'actions' && panel.kind === 'list') {
    const [row] = (visibleRows((await request<unknown>('GET', panel.path)).data) ?? []) as Row[];
    const beside = await openPlace(scope, place);
    for (const action of panel.rowActions ?? []) {
      const name = (text: string) => text.startsWith(`${say(`actions.${action.key}`)} `) && text.endsWith(` ${String(row?.['id'])}`);
      const applies = action.when?.state?.includes(String(row?.['state'])) !== false;
      expect(within(beside).queryAllByRole('button', { name }).length > 0, action.key).toBe(
        applies && offered(action, can, licensed),
      );
    }
  } else if (place.kind === 'row' && place.part === 'spend') {
    const tab = await openPlace(scope, place);
    await settled(tab);
    // The row says what is read: nothing is asked for first.
    expect(within(tab).queryAllByRole('button', { name: say('actions.load') })).toEqual([]);
    if (panel.kind === 'form') {
      const buttons = within(tab).queryAllByRole('button', { name: say(`actions.${panel.action}`) });
      expect(buttons.length > 0).toBe(offered(panel.submit, can, licensed));
    } else {
      expect(within(tab).queryAllByRole('table').length + within(tab).queryAllByRole('alert').length).toBeGreaterThan(0);
    }
  } else await expectPanel(scope, panel, can, licensed);
}

/** What one panel shows a caller who holds `can` and has the licensed features `licensed`. */
export async function expectPanel(
  scope: HTMLElement,
  panel: Panel,
  can: (permission: string) => boolean,
  licensed: (feature: string) => boolean,
): Promise<void> {
  const button = (action: string) => offeredIn(scope, action);
  switch (panel.kind) {
    case 'note':
      expect(within(scope).getAllByText(say(panel.text)).length).toBeGreaterThan(0);
      return;
    case 'list': {
      if (pathParams(panel.path).length > 0) {
        expect(button('load').length).toBeGreaterThan(0);
        return;
      }
      await settled(scope);
      // A reply is a table, a document of fields (`dd`), or the failure in words.
      const state =
        within(scope).queryAllByRole('table').length +
        within(scope).queryAllByRole('definition').length +
        within(scope).queryAllByRole('alert').length;
      expect(state).toBeGreaterThan(0);
      if (panel.create !== undefined) {
        const shown = offered(panel.create, can, licensed);
        expect(button('create').length > 0).toBe(shown);
      }
      for (const { action, submit } of panel.listForms ?? []) {
        expect(button(action).length > 0, action).toBe(offered(submit, can, licensed));
      }
      if (panel.rowForms !== undefined) await expectRowForms(scope, panel, can, licensed);
      return;
    }
    case 'form': {
      const shown = offered(panel.submit, can, licensed);
      expect(button(panel.action).length > 0).toBe(shown);
      return;
    }
    case 'setting': {
      if (pathParams(panel.path).length > 0) {
        expect(button('load').length).toBeGreaterThan(0);
        return;
      }
      await settled(scope);
      // A document that failed to read shows its failure, not an editor.
      if (within(scope).queryAllByRole('alert').length > 0) return;
      // Whoever reads it may switch the view; only who may write it is offered to save.
      for (const view of ['form', 'json']) {
        expect(within(scope).queryAllByRole('button', { name: say(`kit.${view}`) }).length, view).toBeGreaterThan(0);
      }
      expect(button('save').length > 0).toBe(offered(panel, can, licensed));
      return;
    }
    case 'integration_form':
    case 'link':
      return;
    case 'report': {
      if (pathParams(panel.path).length > 0) {
        expect(button('load').length).toBeGreaterThan(0);
        return;
      }
      await settled(scope);
      const state =
        within(scope).queryAllByRole('table').length +
        within(scope).queryAllByRole('definition').length +
        within(scope).queryAllByRole('alert').length;
      expect(state).toBeGreaterThan(0);
      return;
    }
    case 'widget':
      expect(within(scope).getAllByRole('group', { name: say(`widgets.${panel.name}`) }).length).toBeGreaterThan(0);
      return;
    case 'upload':
      expect(within(scope).queryAllByLabelText(say(`uploads.${panel.path.split('/').pop() ?? ''}`)).length > 0).toBe(
        offered(panel, can, licensed),
      );
  }
}

/** Registers the cases every spec page has: allowed, denied, license, one per function, axe. */
/** A control of a spec page that widens a licensed setting, and the function it belongs to. */
interface Widening {
  fn: string;
  panel: Panel;
  feature: string;
}

export function wideningsOf(spec: PageSpec): Widening[] {
  const found: Widening[] = [];
  for (const [fn, entry] of Object.entries(spec)) {
    for (const panel of panelsOf(entry)) {
      const feature = widenedBy(panel);
      if (feature !== undefined) found.push({ fn, panel, feature });
    }
  }
  return found;
}

/** The control a widening panel offers is in `scope`. */
function controlPresent(scope: HTMLElement, panel: Panel): boolean {
  const button = (action: string) => offeredIn(scope, action).length > 0;
  switch (panel.kind) {
    case 'list':
      return button('create');
    case 'form':
      return button(panel.action);
    case 'setting':
      return button('save');
    case 'upload':
      return within(scope).queryAllByLabelText(say(`uploads.${panel.path.split('/').pop() ?? ''}`)).length > 0;
    case 'integration_form':
      return within(scope).queryAllByRole('option', { name: 'team' }).length > 0;
    default:
      return false;
  }
}

/** Calls to the management API that read or change data: everything but the caller's own
 * identity and its playground key. */
export function dataCalls(urls: readonly string[]): string[] {
  return urls
    .map((url) => new URL(url).pathname)
    .filter((path) => path.startsWith('/admin/v1/') && !path.startsWith('/admin/v1/me'));
}

/** `open` is who sees the page: `session` the administrator, `member` a signed-in member of an
 * organization (a page of the caller's own credentials, which a user without an organization has
 * none of), `public` nobody signed in (the catalog opens without a session). */
export function definePageCases(id: string, open: 'session' | 'member' | 'public' = 'session'): void {
  const reader: Who = open === 'public' ? 'anonymous' : open === 'member' ? 'member' : 'admin';
  const entry = entryOf(id);
  const spec = specs[id];
  if (spec === undefined) throw new Error(`no spec for ${id}`);
  const label = say(`nav.${id}`);

  it(`${id}::allowed`, async () => {
    const { me } = await openAs(reader, id);
    await screen.findByRole('heading', { level: 1, name: label });
    for (const requirement of entry.requires) expect(holds(me)(requirement)).toBe(true);
    for (const fn of entry.functions) await sectionOf(id, fn);
    expect(screen.queryByText(say('shell.forbidden'))).toBeNull();
  });

  it(`${id}::denied`, async () => {
    // Without a session the page is not shown: the router sends the caller to sign in.
    const anonymous = wire();
    renderApp(entry.path);
    if (open === 'public') {
      await screen.findByRole('heading', { level: 1, name: label });
      return;
    }
    await waitFor(() => expect(screen.getByTestId('location')).toHaveTextContent(/^\/login\?return_to=/));
    cleanup();
    if (entry.requires.length === 0) {
      // Nothing to lack: every signed-in caller may open the page, so only the anonymous refusal applies.
      return;
    }
    // A seeded user with no grant holds none of the permissions the page requires.
    await signIn(anonymous.bare);
    const me = (await request<Me>('GET', '/admin/v1/me')).data;
    for (const requirement of entry.requires) expect(holds(me)(requirement)).toBe(false);
    const urls: string[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      urls.push(String(input));
      return live(input, init);
    };
    renderApp(entry.path);
    expect(within(await openAllPages()).queryByRole('link', { name: label })).toBeNull();
    await screen.findByText(say('shell.forbidden'));
    expect(screen.queryByRole('heading', { level: 1, name: label })).toBeNull();
    expect(dataCalls(urls)).toEqual([]);
    // The server refuses the same read whatever the console shows.
    const probe = Object.values(spec)
      .flatMap((item) => panelsOf(item))
      .find(
        (panel) =>
          (panel.kind === 'list' || panel.kind === 'setting' || panel.kind === 'report') &&
          pathParams(panel.path).length === 0,
      );
    if (probe !== undefined && (probe.kind === 'list' || probe.kind === 'setting' || probe.kind === 'report')) {
      runtime.fetch = live;
      // A read over a window is checked after its window is, so the probe names the default one.
      const span = probe.kind === 'setting' || probe.window === undefined ? {} : defaultWindow(probe.window);
      const refused = await request('GET', withWindow(probe.path.split('?')[0] ?? probe.path, span)).catch(
        (error: unknown) => error,
      );
      if (probe.kind === 'list' && !(refused instanceof Error)) {
        // A list answers a caller who sees nothing with an empty page of its visible scope.
        expect(visibleRows((refused as { data: unknown }).data)).toEqual([]);
      } else {
        expect((refused as { status?: number }).status).toBe(403);
      }
    }
  });

  const widenings = wideningsOf(spec);
  const gated = entry.gated;
  it(gated.length === 0 ? `${id}::no_license_controls` : `${id}::license_required`, async () => {
    if (gated.length === 0) {
      // The page has nothing a license widens: no control names a feature, and none is hidden for one.
      expect(widenings).toEqual([]);
      const { view } = await openAs(reader, id);
      await screen.findByRole('heading', { level: 1, name: label });
      for (const fn of entry.functions) await settled(await sectionOf(id, fn));
      expect(view.container.querySelectorAll('[data-gated]')).toHaveLength(0);
      return;
    }
    // pages.json names exactly the features the page's controls widen.
    expect([...new Set(widenings.map((w) => w.feature))].sort()).toEqual([...gated].sort());
    // Unlicensed: each widening control is withheld and says which feature it lacks.
    await openAs(reader, id, {});
    await screen.findByRole('heading', { level: 1, name: label });
    for (const { fn, panel, feature } of widenings) {
      const scope = await sectionOf(id, fn);
      await settled(scope);
      await waitFor(() => expect(scope.querySelector(`[data-gated="${feature}"]`)).not.toBeNull());
      expect(controlPresent(scope, panel)).toBe(false);
    }
    cleanup();
    // Licensed: the notice is gone, and the control is there for a caller who holds its permission.
    const licensed = Object.fromEntries(gated.map((feature) => [feature, true]));
    const again = await openAs(reader, id, licensed);
    await screen.findByRole('heading', { level: 1, name: label });
    for (const { fn, panel, feature } of widenings) {
      const scope = await sectionOf(id, fn);
      await settled(scope);
      expect(scope.querySelector(`[data-gated="${feature}"]`)).toBeNull();
      const needs =
        panel.kind === 'form'
          ? panel.submit.needs
          : panel.kind === 'list'
            ? panel.create?.needs
            : 'needs' in panel
              ? panel.needs
              : undefined;
      const readable = within(scope).queryAllByRole('alert').length === 0;
      // A panel over a path with `{name}` offers its controls once the name is given.
      const reachable = !('path' in panel) || pathParams(panel.path).length === 0;
      if ((needs === undefined || holds(again.me)(needs)) && readable && reachable) {
        await waitFor(() => expect(controlPresent(scope, panel)).toBe(true));
      }
    }
  });

  for (const fn of entry.functions) {
    it(`${id}::${fn}`, async () => {
      const panels = panelsOf(spec[fn]);
      expect(panels.length).toBeGreaterThan(0);
      const features = Object.fromEntries(gated.map((feature) => [feature, true]));
      const place = placeOf(entry, fn);
      const { me } = await openAs(reader, id, features, (gateway) =>
        place.kind === 'row' ? haveRow('/admin/v1/keys', gateway) : haveRows(panels, gateway),
      );
      const scope = await sectionOf(id, fn);
      for (const panel of panels) {
        await expectInList(scope, place, panel, holds(me), (feature) => gated.includes(feature));
      }
    });
  }

  it(`${id}::axe_has_no_serious_or_critical_violations`, async () => {
    const places = entry.functions.map((fn) => placeOf(entry, fn));
    const { view } = await openAs(reader, id, undefined, async (gateway) => {
      if (places.some((place) => place.kind === 'row')) await haveRow('/admin/v1/keys', gateway);
    });
    await screen.findByRole('heading', { level: 1, name: label });
    const together = places.every((place) => place.kind === 'page');
    for (const fn of entry.functions) {
      const scope = await sectionOf(id, fn);
      await settled(scope);
      await settled(await openPlace(scope, placeOf(entry, fn)));
      // Functions shown at once are checked at once, after the last of them.
      if (together && fn !== entry.functions.at(-1)) continue;
      const result = await axe.run(view.container, { rules: { 'color-contrast': { enabled: false } } });
      const blocking = result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical');
      expect(blocking.map((v) => v.id), fn).toEqual([]);
    }
  });
}

/** The rows of a list reply (an array, or an object holding them under `items` or `data`);
 * undefined for a reply that is not a list. */
function visibleRows(data: unknown): unknown[] | undefined {
  if (Array.isArray(data)) return data;
  if (typeof data !== 'object' || data === null) return undefined;
  const held = data as { items?: unknown; data?: unknown };
  for (const rows of [held.items, held.data]) if (Array.isArray(rows)) return rows;
  return undefined;
}

function withWindow(path: string, span: Readonly<Record<string, string>>): string {
  const query = new URLSearchParams(span).toString();
  return query === '' ? path : `${path}?${query}`;
}
