import { request } from '../../api/request';
import type { RequestOptions } from '../../api/request';
import { readAt, writeAt } from './settingDraft';
import type { Field, FieldType, RowForm, Submit, When } from './types';

export type Values = Readonly<Record<string, string>>;

/** The path with each `{name}` taken from `source`, escaped as one path segment. */
export function fillPath(path: string, source: Readonly<Record<string, unknown>>): string {
  return path.replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = source[name];
    if (typeof value !== 'string' && typeof value !== 'number') {
      throw new FieldError(name);
    }
    return encodeURIComponent(String(value));
  });
}

export function pathParams(path: string): string[] {
  return [...path.matchAll(/\{(\w+)\}/g)].map((match) => match[1] ?? '');
}

/** A form value that could not be turned into what the field asks for. */
export class FieldError extends Error {
  readonly field: string;

  constructor(field: string) {
    super(`invalid field: ${field}`);
    this.name = 'FieldError';
    this.field = field;
  }
}

/** The entries of a list, which a form holds as their JSON: whatever is in an entry, it stays one. */
export const entriesOf = (raw: string): readonly string[] => (raw === '' ? [] : (JSON.parse(raw) as readonly string[]));

/** What a form holds of a list with `entries`: '' for one that has none, as of any field that is not filled in. */
export const heldList = (entries: readonly string[]): string => (entries.length === 0 ? '' : JSON.stringify(entries));

function typed(field: Field, raw: string): unknown {
  switch (field.type ?? 'text') {
    case 'number': {
      const value = Number(raw);
      if (!Number.isFinite(value)) throw new FieldError(field.name);
      return value;
    }
    case 'bool':
      return raw === 'true';
    case 'list':
      return entriesOf(raw);
    case 'json':
    case 'secret_json':
    case 'endpoint':
    case 'pairs':
    case 'payload':
    case 'provider_params':
    case 'limits':
      try {
        return JSON.parse(raw) as unknown;
      } catch {
        throw new FieldError(field.name);
      }
    default:
      return raw;
  }
}

/** Sets the value of `field` in `body`. A field named `body` holds the whole JSON object of the
 * request, for resources whose shape the gateway owns (provider kinds, policies). */
function put(body: Record<string, unknown>, field: Field, value: unknown): void {
  if (field.name === 'body' && field.type === 'json' && typeof value === 'object' && value !== null && !Array.isArray(value)) {
    Object.assign(body, value);
  } else {
    body[field.name] = value;
  }
}

/** The body a form makes: its typed, non-empty fields over the fixed body. Path fields stay out. */
export function bodyOf(submit: Submit, values: Values): Record<string, unknown> | undefined {
  const inPath = new Set(pathParams(submit.path));
  if (submit.ifMatchFrom !== undefined) inPath.add(submit.ifMatchFrom);
  const body: Record<string, unknown> = { ...(submit.body ?? {}) };
  for (const field of submit.fields ?? []) {
    if (inPath.has(field.name)) continue;
    const raw = values[field.name] ?? '';
    if (raw.trim() === '' && field.type !== 'bool') {
      if (field.required === true) throw new FieldError(field.name);
      if (submit.method === 'PUT' && field.type === 'list') put(body, field, []);
      continue;
    }
    put(body, field, typed(field, raw));
  }
  if (submit.prefix !== undefined) {
    const held = body[submit.prefix.field];
    body[submit.prefix.field] = `${submit.prefix.value}${typeof held === 'string' ? held : ''}`;
  }
  return Object.keys(body).length === 0 && submit.method !== 'POST' ? undefined : body;
}

/** The `fields` that go with what `values` hold of the others. */
export const applicable = (fields: readonly Field[], values: Values): readonly Field[] =>
  fields.filter(({ onlyWith }) => onlyWith === undefined || values[onlyWith.field] === onlyWith.option);

/** The document that the `fields` make of what `values` hold for them, as JSON with `fixed` in it; '' while
 * nothing is filled in. */
export function documentOf(fields: readonly Field[], values: Values, fixed: Readonly<Record<string, unknown>> = {}): string {
  const filled = applicable(fields, values).filter((field) => (values[field.name] ?? '').trim() !== '');
  if (filled.length === 0) return '';
  return JSON.stringify({ ...fixed, ...Object.fromEntries(filled.map((field) => [field.name, typed(field, values[field.name] ?? '')])) });
}

/** What the `fields` hold of the document `text`. */
export function fieldsIn(fields: readonly Field[], text: string): Values {
  const doc = text === '' ? {} : (JSON.parse(text) as unknown);
  return Object.fromEntries(
    fields.flatMap((field) => {
      const value = readAt(doc, field.name);
      if (value === undefined || value === null) return [];
      if (Array.isArray(value)) return [[field.name, heldList(value.map(String))]];
      return [[field.name, typeof value === 'object' ? JSON.stringify(value) : String(value)]];
    }),
  );
}

/** What the document `text` of the parameters of a deployment sets for its provider, by name. */
export const paramsIn = (text: string): Values => ((text === '' ? undefined : readAt(JSON.parse(text), 'provider')) ?? {}) as Values;

/** The document `text` with the parameter `name` set to `value`, or without it when that is blank. Everything
 * else in it stays as it was. */
export const withParam = (text: string, name: string, value: string): string =>
  JSON.stringify(writeAt(text === '' ? {} : JSON.parse(text), `provider.${name}`, value.trim() === '' ? undefined : value));

/** Whether `value` is an email, as far as that can be told by its look. */
export const isEmail = (value: string): boolean => /^[^\s@]+@[^\s@]+$/.test(value.trim());

/** The id of the user who has `email`: a new one when nobody has it. */
async function userOf(email: string): Promise<string> {
  const query = new URLSearchParams({ q: email, limit: '200' });
  const { data } = await request<{ items: { id: string; email: string }[] }>('GET', `/admin/v1/users?${query.toString()}`);
  const held = data.items.find((user) => user.email.toLowerCase() === email.toLowerCase());
  if (held !== undefined) return held.id;
  const made = await request<{ id: string }>('POST', '/admin/v1/users', {
    body: { email },
    idempotencyKey: crypto.randomUUID(),
  });
  return made.data.id;
}

/** `values` with the id of the user where one of `fields` holds an email. */
export async function withUsers(fields: readonly Field[], values: Values): Promise<Values> {
  const ids: Record<string, string> = {};
  for (const { name } of fields) {
    const value = (values[name] ?? '').trim();
    if (isEmail(value)) ids[name] = await userOf(value);
  }
  return { ...values, ...ids };
}

/** What was read of a row: its document and the version it was read at. */
export interface Read {
  doc: unknown;
  etag: string | undefined;
}

/** Whether a form or an action is for the row `doc` of a list that was read with `filters`. */
export function applies(when: When | undefined, doc: unknown, filters: Values): boolean {
  if (when?.state !== undefined && !when.state.some((state) => state === readAt(doc, 'state'))) return false;
  if (when?.row !== undefined) {
    const held = readAt(doc, when.row.field);
    if ((held !== undefined && held !== null) !== when.row.present) return false;
  }
  return when?.filter === undefined || ((filters[when.filter.name] ?? '').trim() !== '') === when.filter.present;
}

const SECRETS: readonly FieldType[] = ['password', 'secret_json', 'secret_text', 'pairs', 'payload'];

export const isSecret = (field: Field): boolean => field.type !== undefined && SECRETS.includes(field.type);

/** What the fields of a row form hold of `doc`. A secret is never filled in. */
export function prefill(form: RowForm, doc: unknown): Values {
  const values: Record<string, string> = {};
  for (const field of form.submit.fields ?? []) {
    const value = readAt(doc, form.from?.[field.name] ?? field.name);
    if (value === undefined || value === null || isSecret(field)) continue;
    if (field.type === 'list') values[field.name] = Array.isArray(value) ? heldList(value.map(String)) : '';
    else if (field.type === 'json' || field.type === 'limits') values[field.name] = JSON.stringify(value, null, 2);
    else if (field.type === 'endpoint' || field.type === 'provider_params') values[field.name] = JSON.stringify(value);
    else values[field.name] = String(value);
  }
  return values;
}

/** What a row form sends. A PUT replaces what is there, so it carries every field that is not blank. A
 * PATCH carries the fields that differ from `before`, and of those the gateway does not return the
 * ones in `replaced`; a cleared field that is no list is not sent but named in `kept`, since what
 * clears it differs from route to route, unless it says that `null` does (`clears`). A cleared list is sent empty. Nothing to send is no body. */
export function rowBody(
  form: RowForm,
  before: Values,
  values: Values,
  replaced: ReadonlySet<string>,
): { body: Record<string, unknown> | undefined; kept: readonly string[] } {
  const whole = form.submit.method === 'PUT';
  const body: Record<string, unknown> = {};
  const kept: string[] = [];
  for (const field of form.submit.fields ?? []) {
    const raw = values[field.name] ?? '';
    const blank = raw.trim() === '';
    if (blank && field.required === true) throw new FieldError(field.name);
    const unread = form.unread?.includes(field.name) === true;
    if (!whole && (unread ? !replaced.has(field.name) : raw === (before[field.name] ?? ''))) continue;
    if (field.type === 'list') body[field.name] = entriesOf(raw);
    else if (!blank) put(body, field, typed(field, raw));
    else if (!whole && field.clears === true) put(body, field, null);
    else if (!whole) kept.push(field.name);
  }
  return { body: Object.keys(body).length === 0 ? undefined : body, kept };
}

/** The version a document states in `field`, as an `If-Match` has it. */
function versionIn(doc: unknown, field: string): string | undefined {
  const version = readAt(doc, field);
  return typeof version === 'number' || typeof version === 'string' ? `"${String(version)}"` : undefined;
}

/** The `If-Match` of a row form: the version that was read, never one read again on saving. */
export function versionOf(form: RowForm, { doc, etag }: Read): string | undefined {
  if (form.version === undefined) return undefined;
  return form.version === 'etag' ? etag : versionIn(doc, form.version);
}

export interface Done {
  data: unknown;
  /** The secret the reply carried, when the write names one. */
  secret: string | undefined;
}

/** Performs one write: a fresh `Idempotency-Key` on every POST, the `If-Match` from the last read
 * when the write names one. A row form hands over what it `held`: its body and its version. The
 * reply's secret is returned to the caller, never stored here. */
export async function perform(
  submit: Submit,
  values: Values,
  context: Readonly<Record<string, unknown>> = {},
  held?: { body: Record<string, unknown> | undefined; ifMatch: string | undefined },
): Promise<Done> {
  const source = { ...values, ...context };
  const path = fillPath(submit.path, source);
  const fromRow = Object.fromEntries((submit.rowFields ?? []).map((name) => [name, source[name]]));
  const typedBody = held === undefined ? bodyOf(submit, values) : held.body;
  const body = Object.keys(fromRow).length === 0 ? typedBody : { ...(typedBody ?? {}), ...fromRow };
  let ifMatch = held?.ifMatch;
  if (submit.etagFrom !== undefined) {
    const read = await request<unknown>('GET', fillPath(submit.etagFrom, source));
    // Some reads state the version in the document alone.
    ifMatch = read.etag ?? versionIn(read.data, 'version') ?? ifMatch;
  }
  if (submit.ifMatchFrom !== undefined) {
    const held = source[submit.ifMatchFrom];
    if (typeof held !== 'string' && typeof held !== 'number') throw new FieldError(submit.ifMatchFrom);
    const version = String(held).trim();
    if (!/^\d+$/.test(version)) throw new FieldError(submit.ifMatchFrom);
    ifMatch = `"${version}"`;
  }
  const opts: RequestOptions = {};
  if (body !== undefined) opts.body = body;
  if (ifMatch !== undefined) opts.ifMatch = ifMatch;
  if (submit.method === 'POST') opts.idempotencyKey = crypto.randomUUID();
  const reply = await request<unknown>(submit.method, path, opts);
  const secret =
    submit.secret === undefined ? undefined : stringField(reply.data, submit.secret);
  return { data: reply.data, secret };
}

function stringField(data: unknown, name: string): string | undefined {
  if (typeof data !== 'object' || data === null) return undefined;
  const value = (data as Record<string, unknown>)[name];
  return typeof value === 'string' ? value : undefined;
}
