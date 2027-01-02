import { request } from '../../api/request';
import type { RequestOptions } from '../../api/request';
import { isDoc, readAt, same, writeAt } from './settingDraft';
import type { Field, FieldType, RowForm, Submit, When } from './types';
import type { Provider, ProviderRegion } from './ProviderPicker';

export type Values = Readonly<Record<string, string>>;

/** The JSON object of a request, or a part of one. */
export type Body = Readonly<Record<string, unknown>>;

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

/** What a day looks like when it is written without a time of day. */
export const DAY = /^\d{4}-\d{2}-\d{2}$/;
/** Like the gateway, it takes one without the seconds and none at 24:00, which a `Date` has for the next day. */
const INSTANT = /^\d{4}-\d{2}-\d{2}T([01]\d|2[0-3]):\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/i;

/** Whether `value` is a day of the calendar: February has no 30th, though a `Date` would take it for one in March. */
function isDay(value: unknown): boolean {
  if (typeof value !== 'string' || !DAY.test(value)) return false;
  const at = new Date(value);
  return !Number.isNaN(at.getTime()) && at.toISOString().slice(0, 10) === value;
}

/** Whether `value` is an instant: a day and a time of day, with the time zone they are in. */
export const isInstant = (value: unknown): boolean =>
  typeof value === 'string' && INSTANT.test(value) && isDay(value.slice(0, 10)) && !Number.isNaN(Date.parse(value));

/** An official address is one only with all of its parts. */
function requireWholeAddress(field: Field, address: string): void {
  if (placeholdersOf(address).length > 0) throw new FieldError(field.name);
}

// A type of field is told apart here, in three functions that belong together: what goes out of the form, what
// comes into it, and what cannot.

/** The value of the request that the form's `raw` stands for. */
export function typed(field: Field, raw: string): unknown {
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

/** What the form holds of `value`, out of which `typed` makes it again; '' where there is none. */
export function heldAs(field: Field, value: unknown): string {
  if (value === undefined || value === null) return '';
  switch (field.type ?? 'text') {
    case 'list':
      return Array.isArray(value) ? heldList(value.map(String)) : '';
    case 'json':
    case 'secret_json':
    case 'limits':
      return JSON.stringify(value, null, 2);
    case 'endpoint':
    case 'pairs':
    case 'payload':
    case 'provider_params':
      return JSON.stringify(value);
    default:
      return String(value);
  }
}

/** Why the form cannot hold `value`, which is not null: it has to be `kit.expected.<this>`. What is inside of a
 * document that is one value is not looked into. */
export function unfit(field: Field, value: unknown): string | undefined {
  switch (field.type ?? 'text') {
    case 'number':
      return Number.isFinite(value) ? undefined : 'number';
    case 'bool':
      return typeof value === 'boolean' ? undefined : 'bool';
    case 'list':
      return Array.isArray(value) && value.every((entry) => typeof entry === 'string') ? undefined : 'list';
    case 'day':
      return isDay(value) ? undefined : 'day';
    case 'time':
      return isInstant(value) ? undefined : 'time';
    case 'json':
    case 'secret_json':
      return undefined;
    case 'address':
      if (typeof value !== 'string') return 'text';
      return placeholdersOf(value).length === 0 ? undefined : 'whole_address';
    case 'pairs':
      return isDoc(value) && Object.entries(value).every(([name, held]) => name.trim() !== '' && typeof held === 'string' && held !== '')
        ? undefined
        : 'pairs';
    case 'endpoint':
    case 'payload':
    case 'provider_params':
    case 'limits':
      return isDoc(value) ? undefined : 'object';
    default:
      return typeof value === 'string' ? undefined : 'text';
  }
}

/** Sets the value of `field` in `body`. A field named `body` holds the whole JSON object of the
 * request, for resources whose shape the gateway owns (provider kinds, policies). */
function put(body: Record<string, unknown>, field: Field, value: unknown): void {
  if (field.name === 'body' && field.type === 'json' && isDoc(value)) {
    Object.assign(body, value);
  } else {
    body[field.name] = value;
  }
}

/** The fields of a form that are part of the body: not those that its path or its `If-Match` takes. */
export function bodyFields(submit: Submit): readonly Field[] {
  const inPath = pathParams(submit.path);
  return (submit.fields ?? []).filter(({ name }) => !inPath.includes(name) && name !== submit.ifMatchFrom);
}

/** Whether the body of a form can be written field by field or as JSON: one that is asked for as a whole is JSON
 * already. */
export const hasTwoViews = (submit: Submit): boolean => bodyFields(submit).some(({ name }) => name !== 'body');

/** Whether a form says something of `field` while it is blank: that a box is not ticked, and, as a PUT replaces
 * what is there, that a list has no entries. */
const saysBlank = (submit: Submit, field: Field): boolean =>
  field.type === 'bool' || (submit.method === 'PUT' && field.type === 'list' && field.required !== true);

/** The body a form makes: its typed, non-empty fields over the fixed body. Path fields stay out. What is `kept`
 * goes along with it where no field is filled in. A `partial` one leaves out what has to be there and is not. */
export function bodyOf(
  submit: Submit,
  values: Values,
  { partial = false, kept = {} }: { partial?: boolean; kept?: Body } = {},
): Body | undefined {
  const body: Record<string, unknown> = { ...(submit.body ?? {}) };
  for (const field of bodyFields(submit)) {
    const raw = values[field.name] ?? '';
    if (raw.trim() !== '') put(body, field, typed(field, raw));
    else if (saysBlank(submit, field)) {
      if (!Object.hasOwn(kept, field.name)) put(body, field, typed(field, ''));
    } else if (field.required === true && !partial) throw new FieldError(field.name);
  }
  if (submit.prefix !== undefined) {
    const held = body[submit.prefix.field];
    if (typeof held === 'string') body[submit.prefix.field] = `${submit.prefix.value}${held}`;
  }
  // What the form makes stands first, and wins.
  const whole = { ...body, ...kept, ...body };
  return Object.keys(whole).length === 0 && submit.method !== 'POST' ? undefined : whole;
}

/** Where a document is not what the form can show, and the `kit.expected.<expected>` it has to be there. */
export interface Misfit {
  path: string;
  expected: string;
}

/** A document as a form has it: what its fields hold, and the members that go along with that as they are. */
export interface Taken {
  values: Values;
  kept: Body;
}

export interface Taking {
  /** The fields that are on show; all of them when it is not said. */
  shown?: readonly Field[];
  /** What the reader does not decide besides the fixed body: what the row does, and fields that never change. */
  settled?: Body;
  /** What is wrong inside of the object that is the `value` of a field, by its path in the whole document. */
  within?: (field: Field, value: Body) => Misfit | undefined;
}

/** The first member of `doc` that is not what is `settled`. None and null are the same. */
export const contradicts = (settled: Body, doc: Body): string | undefined =>
  Object.keys(doc).find((name) => Object.hasOwn(settled, name) && !same(settled[name] ?? null, doc[name] ?? null));

/** The body `doc` as the form of `submit` has it, or the first member it cannot show. What no field on show would send
 * again is kept as it is, so nothing is lost when `bodyOf` makes a body of it. A field that a PATCH clears is only left
 * blank: `rowBody` tells it from what was read, and sends that. */
export function takeBody(submit: Submit, doc: Body, { shown, settled = {}, within }: Taking = {}): Taken | Misfit {
  const always: Body = { ...submit.body, ...settled };
  const changed = contradicts(always, doc);
  if (changed !== undefined) return { path: changed, expected: 'fixed' };
  const fields = bodyFields(submit);
  const values: Record<string, string> = {};
  for (const field of fields) if (Object.hasOwn(always, field.name)) values[field.name] = heldAs(field, always[field.name]);
  const kept: [name: string, value: unknown][] = [];
  for (const [name, value] of Object.entries(doc)) {
    if (Object.hasOwn(always, name)) continue;
    const field = fields.find((one) => one.name === name);
    if (field === undefined || shown?.some((one) => one.name === name) === false) {
      kept.push([name, value]);
      continue;
    }
    if (value === null) {
      // Limits have a control that takes them away; any other field of a PATCH says it by being emptied.
      if (field.clears === true && field.type === 'limits') values[name] = 'null';
      else if (field.clears === true && submit.method === 'PATCH') values[name] = '';
      else kept.push([name, value]);
      continue;
    }
    const expected = unfit(field, value);
    if (expected !== undefined) return { path: name, expected };
    const inner = isDoc(value) ? within?.(field, value) : undefined;
    if (inner !== undefined) return inner;
    const prefix = submit.prefix?.field === name ? submit.prefix.value : '';
    const held = heldAs(field, value);
    if (held.trim() !== '' && !held.startsWith(prefix)) return { path: name, expected: 'prefixed' };
    const raw = held.slice(prefix.length);
    if (raw.trim() === '' && !saysBlank(submit, field)) kept.push([name, value]);
    else values[name] = raw;
  }
  return { values, kept: Object.fromEntries(kept) };
}

/** The names of what is `kept` that the reader is told of. A POST means the same by null as by nothing; any other
 * write may take away what is stored with it. */
export const keptNames = (submit: Submit, kept: Body): readonly string[] =>
  Object.keys(kept).filter((name) => submit.method !== 'POST' || kept[name] !== null);

/** What of the `kept` the body `made` says nothing of, also inside of an object they both have. */
export function keptBeside(made: Body, kept: Body): Body {
  return Object.fromEntries(
    Object.entries(kept).flatMap(([name, value]) => {
      if (!Object.hasOwn(made, name)) return [[name, value]];
      const held = made[name];
      const left = isDoc(held) && isDoc(value) ? keptBeside(held, value) : {};
      return Object.keys(left).length === 0 ? [] : [[name, left]];
    }),
  );
}

/** The body that is `made` with what `keptBeside` left of what is `kept`, also inside of an object they both have. */
export function withKept(made: Body, kept: Body): Body {
  const beside = Object.entries(kept).map(([name, value]) => {
    const held = made[name];
    return [name, isDoc(held) && isDoc(value) ? withKept(held, value) : value];
  });
  return { ...made, ...Object.fromEntries(beside) };
}

/** The paths of what is `kept` that the reader is told of. Of an object that the form takes apart, one of its `parts`,
 * those are the paths of what is kept in it. */
export const keptPaths = (submit: Submit, kept: Body, parts: readonly string[]): readonly string[] =>
  keptNames(submit, kept).flatMap((name) => {
    const held = kept[name];
    if (!parts.includes(name) || !isDoc(held) || Object.keys(held).length === 0) return [name];
    return keptNames(submit, held).map((inner) => `${name}.${inner}`);
  });

/** The first of the `values` that has spaces around it: a form that sends its texts without those cannot show it. */
export function spacedIn(values: Values): Misfit | undefined {
  const path = Object.keys(values).find((name) => values[name] !== values[name]?.trim());
  return path === undefined ? undefined : { path, expected: 'trimmed' };
}

/** What was found in the object at `path`, by where it is in the whole document. */
export const foundAt = (path: string, found: Misfit): Misfit => ({ ...found, path: found.path === '' ? path : `${path}.${found.path}` });

/** The `fields` that go with what `values` hold of the others. */
export const applicable = (fields: readonly Field[], values: Values): readonly Field[] =>
  fields.filter(({ onlyWith }) => onlyWith === undefined || values[onlyWith.field] === onlyWith.option);

/** The `fields` that have a control with these `values` and are filled in. */
const filledFields = (fields: readonly Field[], values: Values): readonly Field[] =>
  applicable(fields, values).filter(({ name }) => (values[name] ?? '').trim() !== '');

/** The document that the `fields` make of what `values` hold for them, as JSON with `fixed` in it and with the
 * `rest`, which is kept where neither says anything; '' while there is nothing but what is fixed. */
export function documentOf(fields: readonly Field[], values: Values, fixed: Body = {}, rest: Body = {}): string {
  const made = Object.fromEntries(filledFields(fields, values).map((field) => [field.name, typed(field, values[field.name] ?? '')]));
  if (Object.keys(made).length === 0 && Object.keys(rest).every((name) => Object.hasOwn(fixed, name))) return '';
  // What the form makes stands first, and wins.
  return JSON.stringify({ ...fixed, ...made, ...rest, ...fixed, ...made });
}

/** The members of the document `text` that no control of `fields` holds as things are: there is no field for them,
 * or one that does not go with what is chosen, or one that is blank with what they are. What is fixed in the
 * document is among them. The members called `gone`, whose control a change takes away, are not among them, blank or
 * not: the gateway refuses them where they do not go. */
export function restOf(fields: readonly Field[], text: string, gone: readonly string[] = []): Body {
  if (text === '') return {};
  const held = [...filledFields(fields, fieldsIn(fields, text)).map(({ name }) => name), ...gone];
  return Object.fromEntries(Object.entries(JSON.parse(text) as Body).filter(([name]) => !held.includes(name)));
}

/** What the `fields` hold of the document `text`: nothing of a value that is none for its field. */
export function fieldsIn(fields: readonly Field[], text: string): Values {
  const doc = text === '' ? {} : (JSON.parse(text) as unknown);
  return Object.fromEntries(
    fields.flatMap((field) => {
      const value = readAt(doc, field.name);
      return value === undefined || value === null || unfit(field, value) !== undefined ? [] : [[field.name, heldAs(field, value)]];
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

/** What a URL is made of. It can be an official address that is still to be filled in, so it is any text here. */
export const ADDRESS: readonly Field[] = [{ name: 'base_url' }];

/** The endpoint of a deployment at `url` with the `rest` of it, for which there is no control; that `endpoint` at
 * another `url`; and the address that one has. */
export const addressOf = (url: string, rest?: Body): string => documentOf(ADDRESS, { base_url: url }, { kind: 'url' }, rest);
export const withAddress = (endpoint: string, url: string): string => addressOf(url, restOf(ADDRESS, endpoint));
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
  const values = { ...held.values, [endpoint]: withAddress(held.values[endpoint] ?? '', filled?.address ?? '') };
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
  // One that was named before the providers were known, or in JSON, has filled in nothing yet: it does so when it is
  // chosen again.
  const isNamed = changed.type === 'provider' || changed.name === CREDENTIAL;
  const isDue = isNamed && !isService(now) && addressIn(now) === '' && held.carries === undefined;
  if (values[changed.name] === before[changed.name] && !isDue) return held;
  const provider = providerNamed(providers, values['provider']);
  if (changed.type === 'endpoint') {
    if (isService(now)) return untouched(values);
    const address = addressIn(now);
    // Back from a service of the cluster it is the form that fills one in, but for one that was written there as JSON,
    // and its credential may have another.
    if (isService(before[endpoint] ?? '')) {
      const isBase = address !== '' && sameAddress(provider?.base_url ?? '', address);
      return { ...untouched(values), filled: isBase ? { address, from: 'provider' } : undefined, asks: true };
    }
    const isOpen = provider !== undefined && placeholdersOf(address).some((name) => sharedParts(fields, provider).includes(name));
    const made = isOpen ? (withParts(fields, provider, address, paramsOf(fields, values)) ?? address) : address;
    const isTaken = offered !== undefined && sameAddress(offered.address, made);
    return {
      ...held,
      values: made === address ? values : { ...values, [endpoint]: withAddress(now, made) },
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

/** `held` once its `values` came out of JSON, with which nothing goes along. While they say the same of the address, the
 * provider, the credential and the parameters, what the form filled in is still its own; otherwise all of that is what
 * the reader wrote. */
export function rewritten(fields: readonly Field[], held: Addressed, values: Values): Addressed {
  const said = (of: Values) => {
    const endpoint = of[nameOf(fields, 'endpoint') ?? ''] ?? '';
    return [isService(endpoint), addressIn(endpoint), of['provider'] ?? '', of[CREDENTIAL] ?? '', paramsOf(fields, of)];
  };
  return same(said(held.values), said(values)) ? { ...held, values } : untouched(values);
}

/** `held` with what its credential `carries` for `provider`, and without what another one brought. */
const carrying = (fields: readonly Field[], held: Addressed, provider: Provider | undefined, carries: Addressed['carries']): Addressed => ({
  ...(filledNow(fields, held)?.from === 'credential' ? withoutCarried(fields, held, provider) : held),
  carries,
});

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
  if (there !== '' && filledNow(fields, held) === undefined) return { ...held, carries, offered: sameAddress(there, address) ? undefined : carries };
  const free = carrying(fields, held, provider, carries);
  const params = paramsOf(fields, free.values);
  const parts = partsAt(fields, provider, address);
  if (Object.keys(parts).every((part) => (params[part] ?? '').trim() === '')) return taking(fields, free, carries, parts);
  return filling(fields, free, { address: withParts(fields, provider, address, { ...parts, ...params }) ?? address, from: 'parameter' });
}

/** `held` with what the gateway said of its `credential` when it was too late to fill that in: the address that is there
 * stays, and is still the one of the form where that filled it in, and the one of the credential is offered where it is
 * another. Where there is none, nothing is said. */
export function heardLate(fields: readonly Field[], held: Addressed, credential: ReadCredential, providers: readonly Provider[] = []): Addressed {
  const { values, filled } = held;
  if (addressIn(values[nameOf(fields, 'endpoint') ?? ''] ?? '') === '') return held;
  return { ...carried(fields, { ...held, filled: undefined }, credential, providers), filled };
}

/** `held` with the address of the credential that was `offered`: the reader takes it, and what a parameter is there. */
export function accepted(fields: readonly Field[], held: Addressed, providers: readonly Provider[] = []): Addressed {
  if (held.offered === undefined) return held;
  const provider = providerNamed(providers, held.values['provider']);
  const parts = provider === undefined ? {} : partsAt(fields, provider, held.offered.address);
  return taking(fields, carrying(fields, held, provider, held.carries), held.offered, parts);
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

/** Where the document of a row has the value of the member `name` of its form. */
const placeOf = ({ from = {} }: RowForm, name: string): string => (Object.hasOwn(from, name) ? (from[name] ?? name) : name);

/** What the document `doc` of a row has of the member `name` of its form. */
export const readOf = (form: RowForm, doc: unknown, name: string): unknown => readAt(doc, placeOf(form, name));

/** Whether the gateway does not say what the member `name` of a row form is. */
const isUnread = (form: RowForm, name: string): boolean =>
  form.unread?.includes(name) === true ||
  bodyFields(form.submit).some((field) => field.name === name && isSecret(field));

/** What the fields of a row form hold of `doc`. A secret is never filled in. */
export function prefill(form: RowForm, doc: unknown): Values {
  const values: Record<string, string> = {};
  for (const field of form.submit.fields ?? []) {
    const value = readOf(form, doc, field.name);
    if (value === undefined || value === null || isSecret(field)) continue;
    values[field.name] = heldAs(field, value);
  }
  return values;
}

/** What never changes of the row that is read as `doc`, whatever its form sends. */
export const fixedIn = (form: RowForm, doc: unknown): Body =>
  Object.fromEntries((form.fixed ?? []).map((name) => [name, readOf(form, doc, name) ?? null]));

/** The JSON of a row form: every field with what it is now, saved or not. What is cleared is there the way it is sent,
 * and what the gateway does not return only once it is `replaced`. */
export function rowDocument(
  form: RowForm,
  read: unknown,
  { before, values, replaced, kept }: Taken & { before: Values; replaced: ReadonlySet<string> },
): Body {
  const whole = form.submit.method === 'PUT';
  const body: Record<string, unknown> = {};
  for (const field of bodyFields(form.submit)) {
    const { name } = field;
    const [raw, was] = [values[name] ?? '', before[name] ?? ''];
    const unread = form.unread?.includes(name) === true;
    if (unread && !replaced.has(name)) continue;
    if (raw.trim() !== '') put(body, field, raw === was ? readOf(form, read, name) : typed(field, raw));
    else if (Object.hasOwn(kept, name)) continue;
    else if (field.type === 'list') {
      if (whole ? saysBlank(form.submit, field) : unread || was !== '') body[name] = [];
    } else if (!whole && field.clears === true && was !== '') body[name] = null;
  }
  // What the form makes stands first, and wins.
  return { ...body, ...kept, ...body };
}

/** The body `doc`, written as JSON, as a row form has it, or the first member it cannot show. What is as it was `read`
 * is left alone, whatever its field can hold. What is not written is shown as it was read where that is what becomes of
 * it, and blank where a PUT takes it away. */
export function takeRow(form: RowForm, read: unknown, doc: Body, how: Taking = {}): (Taken & { replaced: ReadonlySet<string> }) | Misfit {
  const before = prefill(form, read);
  const isAsRead = (name: string) => (before[name] ?? '') !== '' && same(readOf(form, read, name), doc[name]);
  const changed = Object.fromEntries(Object.entries(doc).filter(([name]) => !isAsRead(name)));
  const found = takeBody(form.submit, changed, { ...how, settled: { ...fixedIn(form, read), ...how.settled } });
  if ('path' in found) return found;
  const values: Record<string, string> = { ...found.values };
  const kept: Record<string, unknown> = { ...found.kept };
  for (const { name, type } of bodyFields(form.submit)) {
    const stays = Object.hasOwn(doc, name) ? isAsRead(name) : form.submit.method === 'PATCH' || form.keeps?.includes(name) === true;
    values[name] ??= stays ? (before[name] ?? '') : '';
    // A list is emptied in its field where the form knows of one: only there is it sent.
    const empties = type === 'list' && same(kept[name], []) && (isUnread(form, name) || Array.isArray(readOf(form, read, name)));
    if (empties) delete kept[name];
  }
  return { values, kept, replaced: new Set((form.unread ?? []).filter((name) => Object.hasOwn(doc, name))) };
}

/** What is sent of the body `doc` of a row form. A PUT is sent as it is written, and a PATCH without what is as it was
 * `read`, none and null being the same; undefined when nothing else is in it. */
export function writtenBody(form: RowForm, read: unknown, doc: Body): Body | undefined {
  if (form.submit.method === 'PUT') return doc;
  const known = bodyFields(form.submit).filter(({ name }) => !isUnread(form, name));
  // What the row decides goes along with any change.
  const isSame = (name: string, value: unknown) =>
    form.submit.rowFields?.includes(name) === true ||
    (known.some((field) => field.name === name) && same(readOf(form, read, name) ?? null, value));
  const changed = Object.entries(doc).filter(([name, value]) => !isSame(name, value));
  return changed.length === 0 ? undefined : Object.fromEntries(changed);
}

/** The document `read` of a row once `body` was written to it. The gateway returns every member it has, also those that
 * are null: what is not in the read, such as a secret, will not be in the next one either. */
export function writtenTo(form: RowForm, read: unknown, body: Body): unknown {
  const gone =
    form.submit.method === 'PATCH'
      ? []
      : bodyFields(form.submit).filter(({ name }) => !Object.hasOwn(body, name) && form.keeps?.includes(name) !== true);
  const left = gone.reduce((doc, { name }) => writeAt(doc, placeOf(form, name), undefined), read);
  return Object.entries(body)
    .filter(([name]) => readOf(form, read, name) !== undefined)
    .reduce((doc, [name, value]) => writeAt(doc, placeOf(form, name), value), left);
}

/** What a row form sends. A PUT replaces what is there, so it carries every field that is not blank. A
 * PATCH carries the fields that differ from `before`, and of those the gateway does not return the
 * ones in `replaced`; a cleared field that is no list is not sent but named in `kept`, since what
 * clears it differs from route to route, unless it says that `null` does (`clears`). A cleared list is sent empty.
 * The members that are `kept` from what was written as JSON go along where no field is filled in. Nothing to send is
 * no body. */
export function rowBody(
  form: RowForm,
  before: Values,
  values: Values,
  replaced: ReadonlySet<string>,
  { kept: along = {} }: { kept?: Body } = {},
): { body: Record<string, unknown> | undefined; kept: readonly string[] } {
  const whole = form.submit.method === 'PUT';
  const body: Record<string, unknown> = {};
  const kept: string[] = [];
  for (const field of form.submit.fields ?? []) {
    const raw = values[field.name] ?? '';
    const blank = raw.trim() === '';
    if (blank && field.required === true) throw new FieldError(field.name);
    if (blank && Object.hasOwn(along, field.name)) continue;
    const unread = form.unread?.includes(field.name) === true;
    if (!whole && (unread ? !replaced.has(field.name) : raw === (before[field.name] ?? ''))) continue;
    if (field.type === 'list') body[field.name] = entriesOf(raw);
    else if (!blank) put(body, field, typed(field, raw));
    else if (!whole && field.clears === true) put(body, field, null);
    else if (!whole) kept.push(field.name);
  }
  // What the form makes stands first, and wins.
  const all = { ...body, ...along, ...body };
  return { body: Object.keys(all).length === 0 ? undefined : all, kept };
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
  /** The version that the write made, where the reply has it as its `ETag`. */
  etag: string | undefined;
}

/** What is known of a row that was `read`, once `body` was written to it. It is at the version of the reply, which has it
 * where the read has it, or still at the one that was read: a later one can be the work of somebody else. */
export function readAfter(form: RowForm, read: Read, body: Body, { data, etag }: Done): Read {
  const doc = writtenTo(form, read.doc, body);
  if (form.version === undefined) return { ...read, doc };
  if (form.version === 'etag') return { doc, etag: etag ?? read.etag };
  return { ...read, doc: writeAt(doc, form.version, readAt(data, form.version) ?? readAt(read.doc, form.version)) };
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
  return { data: reply.data, secret, etag: reply.etag };
}

function stringField(data: unknown, name: string): string | undefined {
  if (typeof data !== 'object' || data === null) return undefined;
  const value = (data as Record<string, unknown>)[name];
  return typeof value === 'string' ? value : undefined;
}
