import type { Refusal } from '../../api/errors';
import type { SettingField } from './types';

type Doc = Record<string, unknown>;

/** Whether `value` is a JSON object. */
export function isDoc(value: unknown): value is Doc {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Whether two JSON values are the same, whatever the order of their keys. */
export function same(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((held, at) => same(held, b[at]));
  if (!isDoc(a) || !isDoc(b)) return a === b;
  const names = Object.keys(a);
  return names.length === Object.keys(b).length && names.every((name) => Object.hasOwn(b, name) && same(a[name], b[name]));
}

/** The value at `path`; undefined when the document has no such key. */
export function readAt(doc: unknown, path: string): unknown {
  let held = doc;
  for (const name of path.split('.')) {
    if (!isDoc(held) || !Object.hasOwn(held, name)) return undefined;
    held = held[name];
  }
  return held;
}

/** A copy of `doc` with `value` at `path`. The objects on the way are made when they are missing;
 * undefined deletes the key. */
export function writeAt(doc: unknown, path: string, value: unknown): unknown {
  const at = path.indexOf('.');
  const name = at < 0 ? path : path.slice(0, at);
  const held = isDoc(doc) ? doc : {};
  if (value === undefined && readAt(held, path) === undefined) return doc;
  const next = { ...held };
  const written = at < 0 ? value : writeAt(held[name], path.slice(at + 1), value);
  if (written === undefined) delete next[name];
  else next[name] = written;
  return next;
}

/** The RFC 7386 merge patch that makes `after` of `before`: a deleted key is null, a list is one
 * value, and what did not change is not in it. */
export function mergePatch(before: unknown, after: unknown): unknown {
  if (!isDoc(before) || !isDoc(after)) return same(before, after) ? {} : after;
  const patch: Doc = {};
  for (const name of Object.keys(before)) if (!Object.hasOwn(after, name)) patch[name] = null;
  for (const [name, value] of Object.entries(after)) {
    const held = before[name];
    if (Object.hasOwn(before, name) && same(held, value)) continue;
    patch[name] = isDoc(held) && isDoc(value) ? mergePatch(held, value) : value;
  }
  return patch;
}

/** `fresh` with the changes that made `draft` of `base`. Unlike a merge patch it tells a key set to
 * null from a deleted one. */
export function replay(base: unknown, draft: unknown, fresh: unknown): unknown {
  if (same(base, draft)) return fresh;
  if (!isDoc(base) || !isDoc(draft)) return draft;
  const next = isDoc(fresh) ? { ...fresh } : {};
  for (const name of Object.keys(base)) if (!Object.hasOwn(draft, name)) delete next[name];
  for (const [name, value] of Object.entries(draft)) {
    if (Object.hasOwn(base, name) && same(base[name], value)) continue;
    next[name] = replay(base[name], value, next[name]);
  }
  return next;
}

export type Parsed = { ok: true; value: unknown } | { ok: false };

const NUMBER = /^-?\d+(\.\d+)?(e[+-]?\d+)?$/i;
const DECIMAL = /^-?\d+(\.\d+)?$/;

/** The value the text of a control stands for. An emptied optional field is undefined: no key. */
export function parseField(field: SettingField, raw: string): Parsed {
  const text = raw.trim();
  if (text === '' && field.type !== 'list' && field.type !== 'optional_list') {
    if (field.optional === true) return { ok: true, value: undefined };
    const free = field.type === 'text' || field.type === 'textarea';
    return free && field.required !== true ? { ok: true, value: '' } : { ok: false };
  }
  switch (field.type) {
    case 'text':
    case 'textarea':
    case 'select':
      return { ok: true, value: raw };
    case 'number':
      return NUMBER.test(text) ? { ok: true, value: Number(text) } : { ok: false };
    case 'decimal':
      return DECIMAL.test(text) ? { ok: true, value: text } : { ok: false };
    case 'bool':
      return { ok: true, value: text === 'true' };
    case 'list':
    case 'optional_list':
      return {
        ok: true,
        value: raw
          .split('\n')
          .map((line) => line.trim())
          .filter((line) => line !== ''),
      };
    case 'json':
      try {
        return { ok: true, value: JSON.parse(raw) as unknown };
      } catch {
        return { ok: false };
      }
    case 'group':
      return { ok: false };
  }
}

/** The text a control shows for `value`: what `parseField` reads back. */
export function textOf(field: SettingField, value: unknown): string {
  if (value === undefined || value === null) return '';
  if (field.type === 'json') return JSON.stringify(value, null, 2);
  if (Array.isArray(value)) return value.map(String).join('\n');
  return typeof value === 'object' ? JSON.stringify(value) : String(value);
}

function fits(field: SettingField, value: unknown): boolean {
  switch (field.type) {
    case 'number':
      return typeof value === 'number';
    case 'bool':
      return typeof value === 'boolean';
    case 'list':
    case 'optional_list':
      return Array.isArray(value) && value.every((entry) => typeof entry === 'string');
    case 'group':
      return isDoc(value);
    case 'json':
      return true;
    default:
      return typeof value === 'string';
  }
}

/** The first field the form could not show the value of, and what it takes instead. A key that is
 * missing or null is a field left empty; a choice the form does not know is shown as it is. */
export function misfit(
  fields: readonly SettingField[],
  doc: unknown,
  nullable: boolean,
): { path: string; expected: string } | undefined {
  if (doc === null && nullable) return undefined;
  if (!isDoc(doc)) return { path: '', expected: 'object' };
  for (const field of fields) {
    const names = field.path.split('.');
    for (let at = 1; at < names.length; at += 1) {
      const path = names.slice(0, at).join('.');
      const held = readAt(doc, path);
      if (held !== undefined && held !== null && !isDoc(held)) return { path, expected: 'object' };
    }
    const value = readAt(doc, field.path);
    if (value === undefined || value === null) continue;
    if (!fits(field, value)) return { path: field.path, expected: field.type };
    if (field.type === 'group') {
      const found = misfit(field.fields ?? [], value, false);
      if (found !== undefined) return { path: `${field.path}.${found.path}`, expected: found.expected };
    }
  }
  return undefined;
}

/** The paths of `doc` that none of `covered` is or is below, each as high up as it can be named. */
export function undeclared(doc: unknown, covered: readonly string[], above = ''): string[] {
  if (!isDoc(doc)) return [];
  return Object.entries(doc).flatMap(([name, value]) => {
    const path = `${above}${name}`;
    if (covered.includes(path)) return [];
    return covered.some((known) => known.startsWith(`${path}.`)) ? undeclared(value, covered, `${path}.`) : [path];
  });
}

/** Every field of a form with its path in the document, those of a group included. */
export function flatten(fields: readonly SettingField[], above = ''): { path: string; field: SettingField }[] {
  return fields.flatMap((field) => {
    const path = `${above}${field.path}`;
    return [{ path, field }, ...flatten(field.fields ?? [], `${path}.`)];
  });
}

/** The paths of the fields that hold another value in `draft` than in `base`. A group that is on in both is
 * looked into; one that is on in one of them only is itself what changed. A key that is missing holds as
 * little as one that is null. */
export function changedFields(fields: readonly SettingField[], base: unknown, draft: unknown, above = ''): string[] {
  return fields.flatMap((field) => {
    const path = `${above}${field.path}`;
    const [was, is] = [readAt(base, path) ?? null, readAt(draft, path) ?? null];
    if (field.type === 'group' && was !== null && is !== null) {
      return changedFields(field.fields ?? [], base, draft, `${path}.`);
    }
    return same(was, is) ? [] : [path];
  });
}

/** Sorts what a refusal names: the reasons that belong beside a field of the form, by its path, and
 * the rest. The gateway may lead a path with the name of the document. */
export function placeRefusals(
  refusals: readonly Refusal[],
  fields: readonly SettingField[],
  document?: string,
): { beside: ReadonlyMap<string, string>; rest: readonly Refusal[] } {
  // The longest path first: a field of a group before the group.
  const paths = flatten(fields)
    .map((entry) => entry.path)
    .sort((a, b) => b.length - a.length);
  const beside = new Map<string, string>();
  const rest: Refusal[] = [];
  for (const refusal of refusals) {
    const lead = document === undefined ? '' : `${document}.`;
    const path = lead !== '' && refusal.path.startsWith(lead) ? refusal.path.slice(lead.length) : refusal.path;
    const found = paths.find((known) => path === known || path.startsWith(`${known}.`) || path.startsWith(`${known}[`));
    if (found === undefined) rest.push(refusal);
    else beside.set(found, beside.has(found) ? `${beside.get(found) ?? ''} ${refusal.reason}` : refusal.reason);
  }
  return { beside, rest };
}
