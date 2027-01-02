import { randomUUID } from 'node:crypto';

import { expect, request, test } from '@playwright/test';
import type { APIRequestContext, Page } from '@playwright/test';

import { seed } from './gateway';
import type { Credentials, Seed } from './gateway';

/** What the Rust harness of the functions (tests/test_suite/suite/console/functions.rs) hands over: everyone
 * who can sign in, and where its desk answers for what a browser cannot see. */
export interface FunctionSeed extends Seed {
  desk: string;
  platform_viewer: Credentials & { user_id: string };
  billing_admin: Credentials & { user_id: string };
  team_admin: Credentials & { team_id: string; org_id: string; user_id: string };
  /** Administers the organization of `org_admin` and the team of `other_org`. */
  dual: Credentials & { user_id: string };
  viewer: Credentials & { team_id: string; org_id: string; user_id: string };
  /** Another team of the same organization. */
  second_team: string;
  other_org: { org_id: string; team_id: string };
}

export const people = (): FunctionSeed => seed() as FunctionSeed;

async function tell<T>(path: string, body: unknown): Promise<T> {
  const reply = await fetch(`${people().desk}${path}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!reply.ok) throw new Error(`the desk refused ${path}: ${await reply.text()}`);
  return (await reply.json()) as T;
}

/** Registers a case of `fn`, `<page>/<function>` of `pages.json`. `what` is the name `proof.json` claims it by. */
export function proves(fn: string, what: string, run: (page: Page) => Promise<void>): void {
  test(`${fn} ${what}`, async ({ page }) => {
    // What is not on the page is named, before the time of the case is over.
    page.setDefaultTimeout(15_000);
    await run(page);
  });
}

const COLOURS = new RegExp(`${String.fromCharCode(27)}\\[\\d+m`, 'g');

/** Says what is due and is not, because of the registered `defect`: `due` has to fail, with a message that
 * `says` why. Once it holds the case fails, for the proof to be updated. Everything before it is asserted as ever. */
export async function lacking(defect: string, says: RegExp, due: () => Promise<void>): Promise<void> {
  const failed = await due().then(
    () => undefined,
    (reason: unknown) => (reason instanceof Error ? reason : new Error(String(reason))),
  );
  if (failed === undefined) throw new Error(`${defect} is fixed: update the proof`);
  if (!says.test(failed.message.replace(COLOURS, ''))) throw failed;
  await tell('/lacking', { case: test.info().title, defect });
}

export type Row = Readonly<Record<string, unknown>>;

/** The whole rows of `table` that hold the values of `holding`, in no order. */
export const rows = (table: string, holding: Row = {}): Promise<Row[]> => tell('/rows', { table, holding });

/** The one row of `table` that holds them. */
export async function row(table: string, holding: Row): Promise<Row> {
  const [found, ...more] = await rows(table, holding);
  if (found === undefined || more.length > 0) {
    throw new Error(`${table} has ${found === undefined ? 0 : more.length + 1} rows with ${JSON.stringify(holding)}`);
  }
  return found;
}

/** Runs `attempt`, after which the rows of `table` that hold `holding` are what they were. */
export async function unchanged(table: string, holding: Row, attempt: () => Promise<void>): Promise<void> {
  const inOrder = async () => (await rows(table, holding)).map((one) => JSON.stringify(one)).sort();
  const before = await inOrder();
  await attempt();
  expect(await inOrder()).toEqual(before);
}

const DIGITS = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

/** An id of the management API as the database writes it. */
export function uuid(ulid: string): string {
  const value = [...ulid].reduce((sum, digit) => sum * 32n + BigInt(DIGITS.indexOf(digit)), 0n);
  const hex = value.toString(16).padStart(32, '0');
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join('-');
}

/** An id of the database as the management API writes it. */
export function ulid(id: string): string {
  let value = BigInt(`0x${id.replaceAll('-', '')}`);
  let digits = '';
  for (let n = 0; n < 26; n += 1) {
    digits = (DIGITS[Number(value % 32n)] ?? '') + digits;
    value /= 32n;
  }
  return digits;
}

/** The ids of `some` rows as the management API writes them, in order. */
export const idsOf = (some: readonly Row[]): string[] => some.map((one) => ulid(String(one['id']))).sort();

export const keyRow = (id: string): Promise<Row> => row('api_keys', { id: uuid(id) });

/** What of a row a write may change without having been asked to. */
export const steady = ({ version: _version, updated_at: _updated, ...rest }: Row): Row => rest;

/** Waits until the gateway goes by everything that has been changed so far. */
export const settled = (): Promise<void> => tell('/settled', {});

/** How many keys Redis says that it holds. */
export const redisKeys = (): Promise<number> => tell('/redis-keys', {});

/** What a service of somebody else answers: a document, the events of a stream or plain text. */
export interface Answer {
  status?: number;
  json?: unknown;
  events?: string[];
  text?: string;
  content_type?: string;
  headers?: Record<string, string>;
  delay_ms?: number;
}

/** What a stand-in was asked. */
export interface Asked {
  method: string;
  path: string;
  query: string | null;
  headers: Record<string, string>;
  text: string;
  json: unknown;
}

export interface Mail {
  from: string;
  to: string[];
  text: string;
}

/** Something on this machine in the place of a service of somebody else. */
export interface StandIn {
  url: string;
  asked: () => Promise<Asked[]>;
  /** Adds to what it answers; the last answer is given again and again. */
  answers: (...answers: Answer[]) => Promise<void>;
}

interface Place {
  id: number;
  url: string;
  port?: number;
  ca_pem?: string;
}

const askedOf = <T>(id: number): Promise<T[]> => tell(`/stand-ins/${id}/asked`, {});

export async function standIn(...answers: Answer[]): Promise<StandIn> {
  const { id, url } = await tell<Place>('/stand-ins', { kind: 'http', answers });
  return { url, asked: () => askedOf(id), answers: (...more) => tell(`/stand-ins/${id}/answers`, more) };
}

/** An MCP server with the tools `echo` and `whoami`; with `authorization` it refuses whoever does not send it. */
export async function toolServer(authorization?: string): Promise<Pick<StandIn, 'url' | 'asked'>> {
  const { id, url } = await tell<Place>('/stand-ins', { kind: 'tools', authorization });
  return { url, asked: () => askedOf(id) };
}

export async function mailServer(): Promise<{ host: string; port: number; ca: string; mails: () => Promise<Mail[]> }> {
  const { id, url, port = 0, ca_pem: ca = '' } = await tell<Place>('/stand-ins', { kind: 'mail' });
  const [host = ''] = url.split(':');
  return { host, port, ca, mails: () => askedOf(id) };
}

/** Gives a membership a budget of its own, which nothing in the management API does. */
export const limitMember = (membership: string, org: string, limit_policy: unknown): Promise<void> =>
  tell('/member-limits', { membership, org, limit_policy });

/** Makes a model group that routes by `profile`, which nothing in the management API does. */
export const routerGroup = (name: string, profile: string): Promise<{ id: string }> =>
  tell('/router-groups', { name, profile });

export interface Reply {
  status: number;
  // The documents of the management API, read as they come.
  body: any;
  headers: Readonly<Record<string, string>>;
}

const documentOf = (text: string): unknown => {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
};

export interface Call {
  body?: unknown;
  /** The version the write is made against. */
  version?: unknown;
  headers?: Record<string, string>;
  /** The idempotency key; `null` sends none. */
  once?: string | null;
}

/** One management call by whoever is signed in on `context` (`page.request` is the reader of the page), with the
 * token that guards against forgery: a refusal is one of permission. */
export async function send(context: APIRequestContext, method: string, path: string, call: Call = {}): Promise<Reply> {
  const { cookies } = await context.storageState();
  const headers: Record<string, string> = {
    'x-csrf-token': cookies.find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '',
    ...call.headers,
  };
  if (call.version !== undefined) headers['if-match'] = `"${String(call.version)}"`;
  if (method === 'POST' && call.once !== null) headers['idempotency-key'] = call.once ?? randomUUID();
  const reply = await context.fetch(`${people().base_url}${path}`, { method, headers, data: call.body });
  return { status: reply.status(), body: documentOf(await reply.text()), headers: reply.headers() };
}

/** The same call, which has to succeed; the document it was answered with. */
export async function done(context: APIRequestContext, method: string, path: string, call: Call = {}): Promise<Reply['body']> {
  const { status, body } = await send(context, method, path, call);
  if (status < 200 || status >= 300) throw new Error(`${method} ${path}: ${status} ${JSON.stringify(body)}`);
  return body;
}

/** Every entry of the list at `path`, page after page. */
export async function everyItem(context: APIRequestContext, path: string): Promise<Reply['body'][]> {
  const items: Reply['body'][] = [];
  let cursor: string | null = '';
  while (cursor !== null) {
    const asked: string = `${path}${path.includes('?') ? '&' : '?'}limit=200${cursor === '' ? '' : `&cursor=${cursor}`}`;
    const { items: more, next_cursor: next } = await done(context, 'GET', asked);
    items.push(...more);
    cursor = next;
  }
  return items;
}

/** A call that is refused with `status` and `code`. */
export async function refused(context: APIRequestContext, method: string, path: string, status: number, code: string, call: Call = {}): Promise<void> {
  const reply = await send(context, method, path, call);
  expect([reply.status, reply.body?.error?.code], `${method} ${path}: ${JSON.stringify(reply.body)}`).toEqual([status, code]);
}

/** A session of `who` beside the one of the page. */
export async function sessionOf(who: Credentials): Promise<APIRequestContext> {
  const context = await request.newContext();
  const reply = await context.post(`${people().base_url}/auth/v1/local/login`, {
    data: { email: who.email, password: who.password },
  });
  expect(reply.status(), await reply.text()).toBe(200);
  return context;
}

/** One request to the gateway with `secret`, as a client of it sends it. */
export async function call(secret: string, path: string, body?: unknown, headers: Record<string, string> = {}): Promise<Reply> {
  const init: RequestInit = {
    method: body === undefined ? 'GET' : 'POST',
    headers: { authorization: `Bearer ${secret}`, 'content-type': 'application/json', ...headers },
  };
  if (body !== undefined) init.body = JSON.stringify(body);
  const reply = await fetch(`${people().base_url}${path}`, init);
  return { status: reply.status, body: documentOf(await reply.text()), headers: Object.fromEntries(reply.headers) };
}

/** One short chat with `model`. */
export const chat = (secret: string, model: string, more: Row = {}): Promise<Reply> =>
  call(secret, '/v1/chat/completions', { model, messages: [{ role: 'user', content: 'hello' }], ...more });

/** What the chats with `model` are answered with, once what was changed is in effect. */
export async function chatIs(secret: string, model: string, status: number, code?: string): Promise<Reply> {
  await settled();
  let last: Reply | undefined;
  await expect
    .poll(async () => {
      last = await chat(secret, model);
      return last.status;
    })
    .toBe(status);
  if (last === undefined) throw new Error('no request was sent');
  if (code !== undefined) expect(last.body.error.code).toBe(code);
  return last;
}

/** The answer of a chat provider that read `input` tokens and wrote `output`. */
export const chatAnswer = (said = 'hello', input = 1000, output = 100): Answer => ({
  json: {
    id: 'chatcmpl-1',
    object: 'chat.completion',
    created: 1,
    model: 'gpt-4o',
    choices: [{ index: 0, message: { role: 'assistant', content: said }, finish_reason: 'stop' }],
    usage: { prompt_tokens: input, completion_tokens: output, total_tokens: input + output },
  },
});

export interface Model {
  name: string;
  group: string;
  deployment: string;
  credential: string;
  provider: StandIn;
}

/** A model group `name` that `provider` answers for, which every team of the organization of `org_admin` may
 * call; `more` is what else its deployment has. What stands on this machine belongs to the platform: `admin`
 * makes it. */
export async function makeModel(admin: APIRequestContext, name: string, provider?: StandIn, more: Row = {}): Promise<Model> {
  const answers = provider ?? (await standIn(chatAnswer()));
  const owner_org_id = null;
  const credential = await done(admin, 'POST', '/admin/v1/credentials', {
    body: { owner_org_id, name, kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  const group = await done(admin, 'POST', '/admin/v1/model-groups', { body: { owner_org_id, name } });
  const deployment = await done(admin, 'POST', '/admin/v1/deployments', {
    body: {
      group_id: group.id,
      provider: 'openai',
      upstream_model: 'gpt-4o',
      endpoint: { kind: 'url', base_url: `${answers.url}/v1` },
      credential_id: credential.id,
      ...more,
    },
  });
  await done(admin, 'POST', '/admin/v1/grants', {
    body: { grantee_kind: 'org', grantee_id: people().org_admin.org_id, model_group_id: group.id },
  });
  return { name, group: group.id, deployment: deployment.id, credential: credential.id, provider: answers };
}

/** A key of the team of `org_admin` that `owner` holds, made by `context`. */
export async function makeKey(
  context: APIRequestContext,
  name: string,
  more: Row = {},
): Promise<{ id: string; secret: string }> {
  const made = await done(context, 'POST', '/admin/v1/keys', {
    body: { team_id: people().org_admin.team_id, name, scopes: ['inference'], ...more },
  });
  return { id: made.key_id, secret: made.secret };
}

/** The day `days` from now, as the gateway counts them. */
export const dayIn = (days: number): string => new Date(Date.now() + days * 86_400_000).toISOString().slice(0, 10);

export const instantIn = (days: number): string => encodeURIComponent(new Date(Date.now() + days * 86_400_000).toISOString());

/** The moment `days` from now, as a field of the clock of the reader takes it. */
export function momentIn(days: number): string {
  const at = new Date(Date.now() + days * 86_400_000);
  return new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export const isPast = (at: unknown): boolean => typeof at === 'string' && Date.parse(at) <= Date.now();

/** What the filter of the states of keys in the management API has, on the rows of the database. */
export const KEY_STATES: Readonly<Record<string, (key: Row) => boolean>> = {
  active: (key) => key['state'] === 'active' && !isPast(key['expires_at']),
  expired: (key) => key['state'] === 'expired' || (key['state'] === 'active' && isPast(key['expires_at'])),
  rotating: (key) => key['state'] === 'rotating',
  blocked: (key) => key['state'] === 'blocked',
  revoked: (key) => key['state'] === 'revoked',
};

export const isListedKey = (key: Row): boolean => key['deleted_at'] === null && key['state'] !== 'pending_claim';

/** Refuses what is said with `word` in it, once it is in force. */
export const banning = (name: string, word: string, more: Row = {}): Row => ({
  name,
  driver: 'banned_keywords',
  modes: ['pre_call'],
  params: { keywords: [word] },
  default_on: true,
  ...more,
});

export const serverBody = (name: string, url: string, more: Row = {}): Row => ({
  name,
  transport: 'http',
  url,
  auth: { kind: 'none' },
  visibility: 'all_keys',
  default_cost_per_query: '0',
  ...more,
});

/** A server of the platform at `url`, which everybody may use unless `more` says otherwise; its id. */
export const makeServer = async (admin: APIRequestContext, name: string, url: string, more: Row = {}): Promise<string> =>
  (await done(admin, 'POST', '/admin/v1/mcp-servers', { body: serverBody(name, url, more) })).id;

/** The names of the tools `secret` may use. */
export async function toolsOf(secret: string): Promise<string[]> {
  const names: string[] = [];
  for (let cursor = ''; ; ) {
    const { status, body } = await call(secret, `/mcp-rest/tools/list${cursor === '' ? '' : `?cursor=${encodeURIComponent(cursor)}`}`);
    expect(status, JSON.stringify(body)).toBe(200);
    names.push(...body.tools.map(({ name }: { name: string }) => name));
    if (typeof body.nextCursor !== 'string') return names;
    cursor = body.nextCursor;
  }
}

/** Waits until the tools of server `prefix` that `secret` may use are `names`. */
export async function offers(secret: string, prefix: string, names: string[]): Promise<void> {
  await settled();
  await expect
    .poll(async () => (await toolsOf(secret)).filter((name) => name.startsWith(`${prefix}-`)).sort())
    .toEqual(names.map((name) => `${prefix}-${name}`).sort());
}

export const HUB = '/admin/v1/hub-settings';

export const CLOSED_HUB: Row = { public_catalog: false, introduction: null, useful_links: [] };

/** Keeps `value` for the catalog. Before it was ever written there is no version to write against. */
export async function hubIs(admin: APIRequestContext, value: Row): Promise<void> {
  const { status, body } = await send(admin, 'GET', HUB);
  await done(admin, 'PUT', HUB, { ...(status === 404 ? {} : { version: body.version }), body: value });
}
