import { describe, expect, it } from 'vitest';

import { toApiError } from '../../api/errors';
import {
  changedFields,
  mergePatch,
  misfit,
  parseField,
  placeRefusals,
  readAt,
  replay,
  textOf,
  undeclared,
  writeAt,
} from './settingDraft';
import type { SettingField, SettingFieldType } from './types';

const field = (path: string, type: SettingFieldType, more: Partial<SettingField> = {}): SettingField => ({
  path,
  type,
  text: `settings.test.${path}`,
  ...more,
});

describe('what a draft changed', () => {
  const fields = [
    field('mode', 'select'),
    field('limits.idle', 'number'),
    field('hosts', 'list'),
    field('guard', 'group', { optional: true, fields: [field('on', 'bool'), field('max', 'number')] }),
  ];
  const before = { mode: 'all', limits: { idle: 5 }, hosts: ['a'], guard: { on: true, max: 1 }, other: 1 };

  it('names the fields that hold another value, and nothing no field shows', () => {
    expect(changedFields(fields, before, before)).toEqual([]);
    expect(changedFields(fields, before, { ...before, mode: 'none', hosts: ['a', 'b'], other: 2 })).toEqual(['mode', 'hosts']);
    expect(changedFields(fields, before, { ...before, limits: { idle: 6 } })).toEqual(['limits.idle']);
  });

  it('looks into a group that stays on, and counts one that is switched as one', () => {
    expect(changedFields(fields, before, { ...before, guard: { on: false, max: 2 } })).toEqual(['guard.on', 'guard.max']);
    expect(changedFields(fields, before, { ...before, guard: null })).toEqual(['guard']);
    expect(changedFields(fields, { ...before, guard: null }, before)).toEqual(['guard']);
    // Off is off, however the document says it.
    expect(changedFields(fields, { mode: 'all' }, { mode: 'all', guard: null, limits: {} })).toEqual([]);
  });
});

describe('reading and writing a path', () => {
  it('reads what is there and says undefined for a key that is not', () => {
    expect(readAt({ a: { b: 1 } }, 'a.b')).toBe(1);
    expect(readAt({ a: { b: null } }, 'a.b')).toBeNull();
    expect(readAt({}, 'a.b')).toBeUndefined();
    expect(readAt({ a: 'text' }, 'a.length')).toBeUndefined();
    expect(readAt(null, 'a')).toBeUndefined();
  });

  it('writes a copy, makes the objects on the way and deletes with undefined', () => {
    const doc = { x: 1 };
    expect(writeAt(doc, 'a.b', 2)).toEqual({ x: 1, a: { b: 2 } });
    expect(doc).toEqual({ x: 1 });
    expect(writeAt({ a: { b: 1, c: 2 } }, 'a.b', undefined)).toEqual({ a: { c: 2 } });
    // Nothing to delete makes nothing.
    expect(writeAt({ x: 1 }, 'a.b', undefined)).toEqual({ x: 1 });
    expect(writeAt({ a: null }, 'a.b', 1)).toEqual({ a: { b: 1 } });
  });
});

describe('mergePatch', () => {
  const doc = { a: 1, s: { x: [1], y: null } };
  const cases: [unknown, unknown, unknown][] = [
    [{ a: 1, b: 2 }, { a: 1 }, { b: null }],
    [{ s: { x: 1, y: 2 } }, { s: { x: 1, y: 3 } }, { s: { y: 3 } }],
    [{ l: [1, 2] }, { l: [2] }, { l: [2] }],
    [{}, { s: { x: 1 } }, { s: { x: 1 } }],
    [{ s: null }, { s: { x: 1 } }, { s: { x: 1 } }],
    [{ s: { x: 1 } }, { s: null }, { s: null }],
    [doc, structuredClone(doc), {}],
  ];
  it.each(cases)('%j to %j is %j', (before, after, patch) => expect(mergePatch(before, after)).toEqual(patch));
});

describe('replay', () => {
  const cases: [string, unknown, unknown, unknown, unknown][] = [
    ['a change goes on top of what others changed', { a: 1, b: 1 }, { a: 2, b: 1 }, { a: 1, b: 9, c: 3 }, { a: 2, b: 9, c: 3 }],
    ['set to null stays null', { a: 1 }, { a: null }, { a: 1, b: 2 }, { a: null, b: 2 }],
    ['a deleted key stays deleted', { a: 1 }, {}, { a: 1, b: 2 }, { b: 2 }],
    ['the whole document set to null', { p: 1 }, null, { p: 2 }, null],
    ['a document made from null', null, { p: 1 }, null, { p: 1 }],
    ['nested objects key by key', { s: { x: 1, y: 1 } }, { s: { x: 2, y: 1 } }, { s: { x: 1, y: 5 } }, { s: { x: 2, y: 5 } }],
    ['a list is one value', { l: [1] }, { l: [1, 2] }, { l: [3] }, { l: [1, 2] }],
    ['nothing changed', { a: 1 }, { a: 1 }, { a: 7 }, { a: 7 }],
    ['a change below an object that is gone', { s: { x: 1 } }, { s: { x: 2 } }, { s: null }, { s: { x: 2 } }],
  ];
  it.each(cases)('%s', (_, base, draft, fresh, result) => expect(replay(base, draft, fresh)).toEqual(result));
});

describe('parseField and textOf', () => {
  it('keeps a number a number and says when it is none', () => {
    expect(parseField(field('n', 'number'), '1x')).toEqual({ ok: false });
    expect(parseField(field('n', 'number'), '0.30')).toEqual({ ok: true, value: 0.3 });
    expect(parseField(field('n', 'number'), '')).toEqual({ ok: false });
    expect(parseField(field('n', 'number', { optional: true }), ' ')).toEqual({ ok: true, value: undefined });
    expect(parseField(field('n', 'number'), 'Infinity')).toEqual({ ok: false });
  });

  it('keeps an amount the text it is', () => {
    expect(parseField(field('d', 'decimal'), '0.10')).toEqual({ ok: true, value: '0.10' });
    expect(parseField(field('d', 'decimal'), '1,5')).toEqual({ ok: false });
    expect(parseField(field('d', 'decimal', { optional: true }), '')).toEqual({ ok: true, value: undefined });
  });

  it('reads a list one entry a line, commas included', () => {
    expect(parseField(field('l', 'list'), 'a,b\n c \n')).toEqual({ ok: true, value: ['a,b', 'c'] });
    expect(parseField(field('l', 'list'), '')).toEqual({ ok: true, value: [] });
    expect(textOf(field('l', 'list'), ['a,b', 'c'])).toBe('a,b\nc');
  });

  it('reads JSON or says it is none', () => {
    expect(parseField(field('j', 'json'), '{')).toEqual({ ok: false });
    expect(parseField(field('j', 'json'), '[{"a":1}]')).toEqual({ ok: true, value: [{ a: 1 }] });
    expect(textOf(field('j', 'json'), { a: 1 })).toBe('{\n  "a": 1\n}');
  });

  it('deletes an optional text that is emptied and asks for a required one', () => {
    expect(parseField(field('t', 'text', { optional: true }), '')).toEqual({ ok: true, value: undefined });
    expect(parseField(field('t', 'text'), '')).toEqual({ ok: true, value: '' });
    expect(parseField(field('t', 'text', { required: true }), '')).toEqual({ ok: false });
    expect(textOf(field('t', 'text'), null)).toBe('');
    expect(textOf(field('t', 'text'), undefined)).toBe('');
    expect(textOf(field('n', 'number'), 0)).toBe('0');
  });
});

describe('misfit', () => {
  const ttl = field('ttl_s', 'number');
  const strategy = field('strategy', 'select', { options: ['a'] });
  it('names the first field whose value the form cannot show', () => {
    expect(misfit([ttl], { ttl_s: '5' }, false)).toEqual({ path: 'ttl_s', expected: 'number' });
    expect(misfit([ttl], { ttl_s: 5 }, false)).toBeUndefined();
    expect(misfit([field('a', 'list')], { a: ['x', 1] }, false)).toEqual({ path: 'a', expected: 'list' });
    expect(misfit([field('a', 'bool')], { a: 'true' }, false)).toEqual({ path: 'a', expected: 'bool' });
    expect(misfit([field('a', 'decimal')], { a: 1 }, false)).toEqual({ path: 'a', expected: 'decimal' });
    expect(misfit([field('a', 'json')], { a: 1 }, false)).toBeUndefined();
  });

  it('asks for an object, or null where the document may be null', () => {
    expect(misfit([ttl], [], false)).toEqual({ path: '', expected: 'object' });
    expect(misfit([ttl], null, true)).toBeUndefined();
    expect(misfit([ttl], null, false)).toEqual({ path: '', expected: 'object' });
  });

  it('lets a choice it does not know, a missing key and a null pass', () => {
    expect(misfit([strategy], { strategy: 'new_one' }, false)).toBeUndefined();
    expect(misfit([strategy], { strategy: 5 }, false)).toEqual({ path: 'strategy', expected: 'select' });
    expect(misfit([ttl], {}, false)).toBeUndefined();
    expect(misfit([ttl], { ttl_s: null }, false)).toBeUndefined();
  });

  it('looks into a group that is on', () => {
    const group = field('semantic', 'group', { fields: [field('threshold', 'number')] });
    expect(misfit([group], { semantic: { threshold: 'x' } }, false)).toEqual({
      path: 'semantic.threshold',
      expected: 'number',
    });
    expect(misfit([group], { semantic: null }, false)).toBeUndefined();
    expect(misfit([group], { semantic: 3 }, false)).toEqual({ path: 'semantic', expected: 'group' });
    // Something on the way to a field is no object.
    expect(misfit([field('session.idle_s', 'number')], { session: 5 }, false)).toEqual({
      path: 'session',
      expected: 'object',
    });
  });
});

describe('undeclared', () => {
  it('names what no field covers, as high up as nothing below it is covered', () => {
    expect(undeclared({ retry: { base_ms: 1, per_class: {} }, fallbacks: {} }, ['retry.base_ms'])).toEqual([
      'retry.per_class',
      'fallbacks',
    ]);
    expect(undeclared({ redaction: [{}] }, ['redaction'])).toEqual([]);
    expect(undeclared({ a: null }, ['a.b'])).toEqual([]);
    expect(undeclared(null, ['a'])).toEqual([]);
  });
});

describe('placeRefusals', () => {
  const idle = field('session.idle_s', 'number');
  const allowlist = field('ip_allowlist', 'optional_list');
  it('puts a reason beside its field, whatever document name leads the path', () => {
    const { beside, rest } = placeRefusals([{ path: 'settings.session.idle_s', reason: 'r' }], [idle], 'settings');
    expect([...beside]).toEqual([['session.idle_s', 'r']]);
    expect(rest).toEqual([]);
  });

  it('puts what is wrong below a field beside that field, and the rest apart', () => {
    expect([...placeRefusals([{ path: 'ip_allowlist.2', reason: 'r' }], [allowlist]).beside]).toEqual([['ip_allowlist', 'r']]);
    expect([...placeRefusals([{ path: 'ip_allowlist[2]', reason: 'r' }], [allowlist]).beside]).toEqual([['ip_allowlist', 'r']]);
    const other = { path: 'ip_allowlist_x', reason: 'r' };
    expect(placeRefusals([other], [allowlist])).toEqual({ beside: new Map(), rest: [other] });
  });

  it('finds the field of a group', () => {
    const group = field('semantic', 'group', { fields: [field('threshold', 'number')] });
    expect([...placeRefusals([{ path: 'semantic.threshold', reason: 'r' }], [group]).beside]).toEqual([
      ['semantic.threshold', 'r'],
    ]);
  });
});

describe('the fields a refusal names', () => {
  const of = async (error: Record<string, unknown>) =>
    (await toApiError(new Response(JSON.stringify({ error: { code: 'invalid', message: 'm', ...error } }), { status: 422 })))
      .refusals;
  it('reads the list, the single name in the details, and the name beside the message', async () => {
    const fields = [
      { path: 'a', reason: 'x' },
      { path: 'b.c', reason: 'y' },
    ];
    expect(await of({ details: { fields } })).toEqual(fields);
    expect(await of({ details: { field: 'a' } })).toEqual([{ path: 'a', reason: 'm' }]);
    expect(await of({ field: 'a' })).toEqual([{ path: 'a', reason: 'm' }]);
    expect(await of({})).toEqual([]);
    expect(await of({ field: 'z', details: { field: 'y', fields } })).toEqual(fields);
  });
});
