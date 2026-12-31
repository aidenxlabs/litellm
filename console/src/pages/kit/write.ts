import { request } from '../../api/request';
import type { RequestOptions } from '../../api/request';
import { readAt, writeAt } from './settingDraft';
import type { Field, FieldType, RowForm, Submit, When } from './types';
import type { Provider, ProviderRegion } from './ProviderPicker';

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

/** An official address is one only with all of its parts. */
function requireWholeAddress(field: Field, address: string): void {
  if (placeholdersOf(address).length > 0) throw new FieldError(field.name);
}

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
    case 'limits': {
      let made: unknown;
      try {
        made = JSON.parse(raw);
      } catch {
        throw new FieldError(field.name);
      }
      if (field.type === 'endpoint') requireWholeAddress(field, String(readAt(made, 'base_url') ?? ''));
      return made;
    }
    case 'address':
      requireWholeAddress(field, raw);
      return raw;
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

/** What stands in an official address for a part that differs between the customers of a provider. */
const PLACEHOLDER = /\{([a-z_]+)\}/g;

/** The names of the parts of `template` that are to be filled in. */
export const placeholdersOf = (template: string): readonly string[] => [
  ...new Set([...template.matchAll(PLACEHOLDER)].map((match) => match[1] ?? '')),
];

/** `template` with its `parts`; one that is not filled in stays as `{name}`. */
export function filledIn(template: string, parts: Readonly<Record<string, string>>): string {
  return template.replace(PLACEHOLDER, (unfilled, name: string) => {
    const part = parts[name] ?? '';
    return part === '' ? unfilled : part;
  });
}

/** Whether `value` can be the part `name` of `template`: some letters, digits, `.`, `_` and `-`, and not what
 * the address goes on with, which is there when the whole host was pasted. */
export function isPart(template: string, name: string, value: string): boolean {
  if (!/^[A-Za-z0-9._-]+$/.test(value) || value.includes('..')) return false;
  const [, ...rests] = template.split(`{${name}}`);
  return rests.every((rest) => {
    const next = /^[^/{]*/.exec(rest)?.[0] ?? '';
    return next === '' || !value.toLowerCase().includes(next.toLowerCase());
  });
}

/** `address` as every way to write it comes out: without a slash at its end, and its host in small letters. */
function plain(address: string): string | undefined {
  const url = URL.parse(address);
  // Of a scheme that is none of the web, the browser leaves the host as it is.
  return url?.href.replace(url.host, () => url.host.toLowerCase()).replace(/\/$/, '');
}

/** Whether two addresses are one, however they are written. */
export function sameAddress(a: string, b: string): boolean {
  if (a === b) return true;
  const one = plain(a);
  return one !== undefined && one === plain(b);
}

const escaped = (text: string): string => text.replace(/[\\^$.*+?()[\]{}|]/g, '\\$&');

/** Which of the official addresses of `provider` `address` is, and what its parts are filled in with: those
 * that are not have none here. One without such parts comes before one with them. */
export function officialOf(provider: Provider, address: string): { region: ProviderRegion; parts: Record<string, string> } | undefined {
  const same = provider.regions.find(({ base_url }) => sameAddress(base_url, address));
  if (same !== undefined) return { region: same, parts: {} };
  for (const region of provider.regions) {
    const template = region.base_url;
    // What is between the parts, and at every second place the name of one.
    const pieces = template.split(PLACEHOLDER);
    const pattern = pieces.map((piece, at) => (at % 2 === 0 ? escaped(piece) : '([A-Za-z0-9._-]+|\\{[a-z_]+\\})')).join('');
    const [, ...held] = new RegExp(`^${pattern}/?$`, 'i').exec(address) ?? [];
    const filled = held.flatMap((part, at) => (part.startsWith('{') ? [] : [[pieces[at * 2 + 1] ?? '', part] as const]));
    const parts = Object.fromEntries(filled);
    if (filled.every(([name, part]) => isPart(template, name, part)) && sameAddress(filledIn(template, parts), address)) {
      return { region, parts };
    }
  }
  return undefined;
}

/** The provider that is called `name`, which can be another name of it than its id. */
export const providerNamed = (providers: readonly Provider[] | undefined, name = ''): Provider | undefined =>
  providers?.find(({ id, aliases }) => id === name || aliases.includes(name));

const ADDRESS: readonly Field[] = [{ name: 'base_url' }];

/** The endpoint of a deployment at `url`, and the address that one has. */
export const addressOf = (url: string): string => documentOf(ADDRESS, { base_url: url }, { kind: 'url' });
export const addressIn = (endpoint: string): string => fieldsIn(ADDRESS, endpoint)['base_url'] ?? '';
export const isService = (endpoint: string): boolean => endpoint !== '' && readAt(JSON.parse(endpoint), 'kind') === 'k8s_service';

/** The address that the form of a deployment filled in last by itself, and what it is of: the provider, whom everybody
 * calls there, a parameter of the deployment, or a credential. `name` is the credential that has it, and `params` are
 * the parameters that got their value along with it. */
export interface Filled {
  address: string;
  from: 'provider' | 'parameter' | 'credential';
  name?: string;
  params?: readonly string[] | undefined;
}

/** What such a form holds. */
export interface Addressed {
  values: Values;
  filled: Filled | undefined;
  /** The address of its credential for its provider, once that was read. */
  carries: { name: string; address: string } | undefined;
  /** That address, where the form leaves another in place and says so. */
  offered: { name: string; address: string } | undefined;
  /** Whether the reader chose a provider or a credential since the form was filled in, or a URL in the place of a
   * service of the cluster, which is when the address of the credential is asked for. */
  asks: boolean;
}

/** A form that starts with `values`. */
export const untouched = (values: Values): Addressed => ({ values, filled: undefined, carries: undefined, offered: undefined, asks: false });

/** A credential as the gateway shows it, as far as a deployment is filled in with it. */
export interface ReadCredential {
  id: string;
  name: string;
  allowed_provider: string | null;
  base_url: string | null;
}

/** The field of a deployment that holds the id of its credential. */
const CREDENTIAL = 'credential_id';

const nameOf = (fields: readonly Field[], type: FieldType): string | undefined => fields.find((field) => field.type === type)?.name;

/** The parameters that the form of a deployment of `provider` asks for, and that are parts of its official addresses
 * too: they are asked for once, and the address follows them. */
export function sharedParts(fields: readonly Field[], provider: Provider): readonly string[] {
  if (nameOf(fields, 'provider_params') === undefined) return [];
  const parts = provider.regions.flatMap(({ base_url }) => placeholdersOf(base_url));
  return provider.deployment_fields.map(({ name }) => name).filter((name) => parts.includes(name));
}

/** What those parameters are of a deployment at `address`: its parts or, of an official address without any, the
 * name that one goes by. */
function partsAt(fields: readonly Field[], provider: Provider, address: string): Values {
  const official = officialOf(provider, address);
  if (official === undefined) return {};
  const { region, parts } = official;
  const isWhole = placeholdersOf(region.base_url).length === 0;
  return Object.fromEntries(
    sharedParts(fields, provider).flatMap((name) => {
      const part = isWhole ? region.id : parts[name];
      return part === undefined ? [] : [[name, part]];
    }),
  );
}

/** The official `address` with the parameters `params` for its parts, or the one that goes by the name of a
 * parameter, in whichever case; undefined where no parameter has a part of it. An empty address is any of them. What
 * cannot be a part is left to be filled in. */
function withParts(fields: readonly Field[], provider: Provider, address: string, params: Values): string | undefined {
  const shared = sharedParts(fields, provider);
  const takes = ({ base_url }: ProviderRegion) => placeholdersOf(base_url).some((name) => shared.includes(name));
  const isWhole = ({ base_url }: ProviderRegion) => placeholdersOf(base_url).length === 0;
  const official = officialOf(provider, address);
  const follows = address === '' || (official !== undefined && (takes(official.region) || isWhole(official.region)));
  const template = official !== undefined && takes(official.region) ? official.region : provider.regions.find(takes);
  if (!follows || template === undefined) return undefined;
  const named = provider.regions.find((region) => isWhole(region) && shared.some((name) => params[name]?.toLowerCase() === region.id.toLowerCase()));
  if (named !== undefined) return named.base_url;
  const fitting = shared.map((name) => [name, params[name] ?? ''] as const).filter(([name, part]) => isPart(template.base_url, name, part));
  const others = Object.entries(official?.parts ?? {}).filter(([name]) => !shared.includes(name));
  return filledIn(template.base_url, Object.fromEntries([...others, ...fitting]));
}

/** What the form filled in last, while that is still its address. */
export function filledNow(fields: readonly Field[], { values, filled }: Addressed): Filled | undefined {
  const endpoint = values[nameOf(fields, 'endpoint') ?? ''] ?? '';
  return filled !== undefined && !isService(endpoint) && sameAddress(filled.address, addressIn(endpoint)) ? filled : undefined;
}

/** What `values` hold of the parameters of a deployment for its provider, by name. */
export const paramsOf = (fields: readonly Field[], values: Values): Values => paramsIn(values[nameOf(fields, 'provider_params') ?? ''] ?? '');

/** `values` with each of `params` set, or taken away where it is ''. */
function withParams(fields: readonly Field[], values: Values, params: Values): Values {
  const at = nameOf(fields, 'provider_params');
  if (at === undefined || Object.keys(params).length === 0) return values;
  return { ...values, [at]: Object.entries(params).reduce((held, [name, value]) => withParam(held, name, value), values[at] ?? '') };
}

/** `held` with the address `filled` in, or with none. The one that its credential carries is offered beside it, or
 * named with it where the two are one. */
function filling(fields: readonly Field[], held: Addressed, filled: Filled | undefined): Addressed {
  const endpoint = nameOf(fields, 'endpoint') ?? '';
  const values = { ...held.values, [endpoint]: addressOf(filled?.address ?? '') };
  const { carries } = held;
  if (filled === undefined || carries === undefined || !sameAddress(filled.address, carries.address)) return { ...held, values, filled, offered: carries };
  return { ...held, values, filled: { ...filled, name: carries.name }, offered: undefined };
}

/** `held` with the `address` of the credential `name` filled in, and with the `parts` of it that are parameters. */
function taking(fields: readonly Field[], held: Addressed, { name, address }: { name: string; address: string }, parts: Values): Addressed {
  const params = paramsOf(fields, held.values);
  const changed = Object.keys(parts).filter((part) => params[part] !== parts[part]);
  return filling(fields, { ...held, values: withParams(fields, held.values, parts) }, { address, from: 'credential', name, params: changed });
}

/** `held` without what a credential brought: the address of `provider` takes its place, where it has one, and the
 * parameters that were filled in along with it are empty again. */
function withoutCarried(fields: readonly Field[], held: Addressed, provider: Provider | undefined): Addressed {
  const emptied = Object.fromEntries((filledNow(fields, held)?.params ?? []).map((name) => [name, '']));
  const base = provider?.base_url ?? null;
  const without = { ...held, values: withParams(fields, held.values, emptied), carries: undefined };
  return filling(fields, without, base === null ? undefined : { address: base, from: 'provider' });
}

/** `held` with nothing said of a credential: the address stays, and is still what the form filled in. */
function unnamed(fields: readonly Field[], held: Addressed): Addressed {
  const filled = filledNow(fields, held);
  return {
    ...held,
    filled: filled === undefined ? undefined : { address: filled.address, from: filled.from, params: filled.params },
    carries: undefined,
    offered: undefined,
  };
}

/** `held` with a credential that has no address for `provider`, or without one. */
const withoutAddress = (fields: readonly Field[], held: Addressed, provider: Provider | undefined): Addressed =>
  filledNow(fields, held)?.from === 'credential' ? withoutCarried(fields, held, provider) : unnamed(fields, held);

/** `held` after `changed` was, out of what the form held `before`, with the address of a deployment that goes along
 * with it. An address the form filled in itself, or an empty one, goes with the provider, its credential and the
 * parameters it is made of. One that the reader wrote or chose stays, but for two: an official address is none of
 * another provider, and follows a parameter that is a part of it. */
export function addressed(
  fields: readonly Field[],
  changed: Field,
  before: Values,
  held: Addressed,
  providers: readonly Provider[] = [],
): Addressed {
  const endpoint = nameOf(fields, 'endpoint');
  if (endpoint === undefined) return held;
  const { values, offered } = held;
  const now = values[endpoint] ?? '';
  // One that was named before the providers were known has filled in nothing yet: it does so when it is chosen again.
  const isDue = changed.type === 'provider' && !isService(now) && addressIn(now) === '' && held.carries === undefined;
  if (values[changed.name] === before[changed.name] && !isDue) return held;
  const provider = providerNamed(providers, values['provider']);
  if (changed.type === 'endpoint') {
    if (isService(now)) return untouched(values);
    const address = addressIn(now);
    // Back from a service of the cluster it is the form that fills one in, and its credential may have another.
    if (isService(before[endpoint] ?? '')) {
      return { ...untouched(values), filled: address === '' ? undefined : { address, from: 'provider' }, asks: true };
    }
    const isOpen = provider !== undefined && placeholdersOf(address).some((name) => sharedParts(fields, provider).includes(name));
    const made = isOpen ? (withParts(fields, provider, address, paramsOf(fields, values)) ?? address) : address;
    const isTaken = offered !== undefined && sameAddress(offered.address, made);
    return {
      ...held,
      values: made === address ? values : { ...values, [endpoint]: addressOf(made) },
      filled: undefined,
      offered: isTaken ? undefined : offered,
    };
  }
  if (isService(now)) return held;
  const address = addressIn(now);
  const filled = filledNow(fields, held);
  if (changed.type === 'provider') {
    const chosen = providers.find(({ id }) => id === values[changed.name]);
    if (chosen === undefined) return { ...held, asks: true };
    const isBase = ({ base_url }: Provider) => base_url !== null && sameAddress(base_url, address);
    const isGiven =
      address === '' ||
      filled !== undefined ||
      (!isBase(chosen) &&
        (providers.some(isBase) || (providers.some((one) => officialOf(one, address) !== undefined) && officialOf(chosen, address) === undefined)));
    return isGiven ? withoutCarried(fields, { ...held, asks: true }, chosen) : { ...held, carries: undefined, offered: undefined, asks: true };
  }
  if (changed.type === 'provider_params') {
    if (provider === undefined) return held;
    const [was, is] = [paramsIn(before[changed.name] ?? ''), paramsOf(fields, values)];
    const moved = sharedParts(fields, provider).filter((name) => (was[name] ?? '') !== (is[name] ?? ''));
    // A parameter that is taken away says of no address where it is, but for one that was made of it.
    if (moved.length === 0 || (filled?.from !== 'parameter' && moved.every((name) => (is[name] ?? '').trim() === ''))) return held;
    const made = withParts(fields, provider, address, is);
    // One that says the same already stays whose it is.
    if (made === undefined || (filled === undefined && sameAddress(made, address))) return held;
    return filling(fields, held, { address: made, from: 'parameter' });
  }
  if (changed.name !== CREDENTIAL) return held;
  const next = { ...held, asks: true };
  // What another credential has is not known before it is read, nor is half an id one.
  return (values[CREDENTIAL] ?? '').trim() === '' ? withoutAddress(fields, next, provider) : unnamed(fields, next);
}

/** `held` with what the gateway says of its `credential`: the address that one has for the provider is filled in where
 * the form may change the one there is, and offered where it may not. A parameter that is a part of it is filled in
 * with it, but wins where the reader filled it in. */
export function carried(fields: readonly Field[], held: Addressed, credential: ReadCredential, providers: readonly Provider[] = []): Addressed {
  const endpoint = nameOf(fields, 'endpoint');
  const provider = providerNamed(providers, held.values['provider']);
  if (endpoint === undefined || provider === undefined || isService(held.values[endpoint] ?? '')) return held;
  const { name, base_url: address } = credential;
  if (address === null || providerNamed(providers, credential.allowed_provider ?? '') !== provider) return withoutAddress(fields, held, provider);
  const carries = { name, address };
  const there = addressIn(held.values[endpoint] ?? '');
  const filled = filledNow(fields, held);
  if (there !== '' && filled === undefined) return { ...held, carries, offered: sameAddress(there, address) ? undefined : carries };
  const free = { ...(filled?.from === 'credential' ? withoutCarried(fields, held, provider) : held), carries };
  const params = paramsOf(fields, free.values);
  const parts = partsAt(fields, provider, address);
  if (Object.keys(parts).every((part) => (params[part] ?? '').trim() === '')) return taking(fields, free, carries, parts);
  return filling(fields, free, { address: withParts(fields, provider, address, { ...parts, ...params }) ?? address, from: 'parameter' });
}

/** `held` with the address of the credential that was `offered`: the reader takes it, and what a parameter is there. */
export function accepted(fields: readonly Field[], held: Addressed, providers: readonly Provider[] = []): Addressed {
  if (held.offered === undefined) return held;
  const provider = providerNamed(providers, held.values['provider']);
  return taking(fields, held, held.offered, provider === undefined ? {} : partsAt(fields, provider, held.offered.address));
}

/** `held` after it was saved, when it held `sent`: an address that is still the same is the one of the deployment now.
 * Whether it goes with a provider or a credential that was chosen since is still to be said. */
export function settled(fields: readonly Field[], held: Addressed, sent: Values): Addressed {
  const isSince = (name = '') => (held.values[name] ?? '') !== (sent[name] ?? '');
  if (isSince(nameOf(fields, 'endpoint'))) return held;
  return isSince('provider') || isSince(CREDENTIAL) ? { ...held, filled: undefined } : untouched(held.values);
}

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
