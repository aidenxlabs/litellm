import { describe, expect, it } from 'vitest';

import en from '../../i18n/locales/en.json';
import { choice, id, json, limits, num, several, text } from '../specs/helpers';
import { same } from './settingDraft';
import type { Field, FieldType, RowForm, Submit } from './types';
import {
  FieldError,
  bodyOf,
  contradicts,
  documentOf,
  fieldsIn,
  hasTwoViews,
  heldAs,
  keptNames,
  prefill,
  readAfter,
  restOf,
  rowBody,
  rowDocument,
  takeBody,
  takeRow,
  typed,
  unfit,
  versionOf,
  writtenBody,
  writtenTo,
} from './write';
import type { Body, Read, Taking, Values } from './write';

const post = (...fields: readonly Field[]): Submit => ({ method: 'POST', path: '/x', fields });
const put = (...fields: readonly Field[]): Submit => ({ ...post(...fields), method: 'PUT' });
const patch = (...fields: readonly Field[]): Submit => ({ ...post(...fields), method: 'PATCH' });
const flag: Field = { name: 'enabled', type: 'bool' };
const tags = several('tags', 'free');

/** What the form takes of `doc`, which it can show. */
function taken(submit: Submit, doc: Body, how?: Taking) {
  const found = takeBody(submit, doc, how);
  if ('path' in found) throw new Error(`${found.path} is not ${found.expected}`);
  return found;
}

/** The document that the form makes of `doc` once it has taken it. */
function again(submit: Submit, doc: Body, how?: Taking) {
  const { values, kept } = taken(submit, doc, how);
  return bodyOf(submit, values, { partial: true, kept });
}

describe('a form and the body of its request', () => {
  it('every_type_of_field_goes_out_and_comes_back', () => {
    const texts = ['a', ' a ', '5', 'null', '{"a":1}', 'two\nlines'];
    const VALUES: Record<FieldType, readonly unknown[]> = {
      text: texts,
      choice: texts,
      number: [5, 0, -1.5, 1e21],
      bool: [true, false],
      json: [{ a: [1, null] }, [], {}, 'a', '', 5, false],
      list: [['a, b', 'two\nlines', ' "quoted" ', ''], ['5'], []],
      password: texts,
      secret_json: [{ a: [1, null] }, [], 'a', 5],
      provider: texts,
      endpoint: [{ kind: 'url', base_url: 'https://a.example' }, { kind: 'k8s_service', port: 443, allowed_cidrs: ['10.0.0.0/8'] }],
      long: texts,
      secret_text: texts,
      pairs: [{ token: 'x', 'X-Other': ' y ' }, {}],
      payload: [{ api_key: 'x', scopes: ['a'] }, {}],
      credential_kind: texts,
      provider_params: [{ provider: { region: 'eu' }, max_call_seconds: 60 }, {}],
      name: texts,
      model: texts,
      day: ['2027-03-28', '2028-02-29'],
      // The gateway takes one without the seconds too.
      time: ['2027-03-28T00:00:00Z', '2027-03-28T08:30:00.123456789+08:00', '2027-03-28T00:00Z'],
      limits: [{ budget: { hard_limit: '10', period: 'month' }, rate: { rpm: 5 } }, {}],
    };
    expect(Object.keys(VALUES)).toHaveLength(21);
    for (const [type, values] of Object.entries(VALUES)) {
      const field: Field = { name: 'x', type: type as FieldType };
      for (const value of values) {
        const at = `${type} ${JSON.stringify(value)}`;
        expect(unfit(field, value), at).toBeUndefined();
        expect(same(typed(field, heldAs(field, value)), value), at).toBe(true);
        // Whether the form takes it or leaves it as it is, the document is the same afterwards.
        for (const submit of [post(field), put(field), patch(field)]) expect(again(submit, { x: value }), at).toEqual({ x: value });
      }
      for (const none of [undefined, null]) expect(heldAs(field, none), type).toBe('');
    }
    // What a reader can write as JSON is laid out for that.
    const laidOut = (type: FieldType) => heldAs({ name: 'x', type }, { a: 1 }).includes('\n');
    expect(['json', 'secret_json', 'limits', 'endpoint', 'provider_params', 'payload', 'pairs'].filter((type) => laidOut(type as FieldType))).toEqual([
      'json',
      'secret_json',
      'limits',
    ]);
  });

  it('every_type_refuses_what_it_cannot_hold', () => {
    const WRONG: Record<FieldType, readonly [expected: string | undefined, ...values: unknown[]]> = {
      text: ['text', 5, true, ['a'], { a: 1 }],
      choice: ['text', 5],
      number: ['number', '5', true, Number.POSITIVE_INFINITY],
      bool: ['bool', 'true', 1],
      json: [undefined, 'a', 5, [], {}],
      list: ['list', 'a', ['a', 1], [null], { a: 'b' }],
      password: ['text', 5],
      secret_json: [undefined, 'a', 5, [], {}],
      provider: ['text', 5],
      endpoint: ['object', 'https://a.example', []],
      long: ['text', 5],
      secret_text: ['text', { type: 'service_account' }],
      pairs: ['pairs', 'a', ['a'], { a: 1 }, { a: '' }, { a: null }, { '': 'x' }, { ' ': 'x' }],
      payload: ['object', 'a', []],
      credential_kind: ['text', 5],
      provider_params: ['object', 'a', []],
      name: ['text', 5],
      model: ['text', 5],
      day: ['day', '2027-02-30', '2027-13-01', '2027-3-28', '2027-03-28T00:00:00Z', 20270328],
      time: ['time', '2027-03-28T00:00:00', '2027-03-28', '2027-02-30T00:00:00Z', '2027-03-28T24:00:00Z', '2027-03-28T25:00:00Z', 'noon', 5],
      limits: ['object', 'a', []],
    };
    for (const [type, [expected, ...values]] of Object.entries(WRONG)) {
      const field: Field = { name: 'x', type: type as FieldType };
      for (const value of values) {
        const at = `${type} ${JSON.stringify(value)}`;
        expect(unfit(field, value), at).toBe(expected);
        if (expected !== undefined) expect(takeBody(post(field), { x: value }), at).toEqual({ path: 'x', expected });
      }
    }
    for (const expected of [...Object.values(WRONG).map(([name]) => name), 'fixed', 'prefixed']) {
      if (expected !== undefined) expect(en).toHaveProperty([`kit.expected.${expected}`]);
    }
    // An option that the form does not know is shown as it is.
    expect(taken(post(choice('kind', ['a', 'b'])), { kind: 'c' }).values).toEqual({ kind: 'c' });

    // What is wrong inside of a value is found where it is; what is not on show is not looked into.
    const address: Field = { name: 'endpoint', type: 'endpoint' };
    const within: NonNullable<Taking['within']> = (field, value) =>
      value['kind'] === 'url' ? undefined : { path: `${field.name}.kind`, expected: 'text' };
    const doc = { endpoint: { kind: 5 } };
    expect(takeBody(post(address), doc, { within })).toEqual({ path: 'endpoint.kind', expected: 'text' });
    expect(taken(post(address), { endpoint: { kind: 'url' } }, { within }).values).toEqual({ endpoint: '{"kind":"url"}' });
    expect(taken(post(address), doc, { within, shown: [] })).toEqual({ values: {}, kept: doc });
  });

  it('what_the_form_has_no_field_for_is_kept', () => {
    const submit = post(text('name', true));
    const doc = { name: 'a', ptu_count: '2' };
    expect(taken(submit, doc)).toEqual({ values: { name: 'a' }, kept: { ptu_count: '2' } });
    expect(again(submit, doc)).toEqual(doc);
    expect(keptNames(submit, { ptu_count: '2' })).toEqual(['ptu_count']);

    // What the path or the version takes is no field of the body.
    const versioned: Submit = { ...post(id, text('version'), text('name')), path: '/x/{id}', ifMatchFrom: 'version' };
    expect(taken(versioned, { id: 'i', version: 3, name: 'a' })).toEqual({ values: { name: 'a' }, kept: { id: 'i', version: 3 } });

    // A name that means something to an object is one like any other.
    const odd = JSON.parse('{"__proto__": {"a": 1}, "constructor": 2}') as Body;
    expect(Object.entries(again(submit, odd) ?? {})).toEqual(Object.entries(odd));
  });

  it('what_would_be_dropped_as_blank_is_kept', () => {
    const fields = [tags, text('alias'), flag];
    for (const doc of [{ tags: [] }, { alias: '' }, { alias: '  ' }]) {
      expect(taken(post(...fields), doc), JSON.stringify(doc)).toEqual({ values: {}, kept: doc });
      expect(keptNames(post(...fields), doc)).toEqual(Object.keys(doc));
      expect(again(post(tags, text('alias')), doc)).toEqual(doc);
    }
    expect(taken(post(...fields), { alias: ' a ' })).toEqual({ values: { alias: ' a ' }, kept: {} });
    expect(again(post(text('alias')), { alias: ' a ' })).toEqual({ alias: ' a ' });

    // A PUT says itself that a list is empty, unless the list has to have something in it.
    expect(taken(put(tags), { tags: [] })).toEqual({ values: { tags: '' }, kept: {} });
    // What empties a list of a PATCH is no value of its field: only `takeRow` knows that there is something to empty.
    expect(taken(patch(tags), { tags: [] })).toEqual({ values: {}, kept: { tags: [] } });
    expect(again(put(tags), { tags: [] })).toEqual({ tags: [] });
    const needed = several('tags', 'free', true);
    expect(taken(put(needed), { tags: [] })).toEqual({ values: {}, kept: { tags: [] } });
    expect(again(put(needed), { tags: [] })).toEqual({ tags: [] });

    // A box that is not ticked says so.
    expect(taken(post(flag), { enabled: false })).toEqual({ values: { enabled: 'false' }, kept: {} });
  });

  it('null_is_what_the_form_itself_can_say', () => {
    const policy = limits('policy', { clears: true });
    for (const submit of [put(policy), patch(policy)]) {
      expect(taken(submit, { policy: null })).toEqual({ values: { policy: 'null' }, kept: {} });
      expect(again(submit, { policy: null })).toEqual({ policy: null });
    }
    expect(taken(put(limits('policy')), { policy: null })).toEqual({ values: {}, kept: { policy: null } });

    const target: Field = { ...text('default_target'), clears: true };
    const config: Field = { ...json('config'), clears: true };
    expect(taken(patch(target, config), { default_target: null, config: null })).toEqual({ values: { default_target: '', config: '' }, kept: {} });
    // Only a PATCH sends null for what was emptied.
    expect(taken(put(target), { default_target: null })).toEqual({ values: {}, kept: { default_target: null } });

    const credential = { credential_id: null };
    for (const submit of [put(text('credential_id')), patch(text('credential_id')), put(text('name'))]) {
      expect(taken(submit, credential)).toEqual({ values: {}, kept: credential });
      expect(keptNames(submit, credential)).toEqual(['credential_id']);
    }
    // To a POST it is the same as nothing, so it goes along unsaid.
    expect(taken(post(text('credential_id')), credential)).toEqual({ values: {}, kept: credential });
    expect(keptNames(post(text('credential_id')), { ...credential, ptu_count: '2' })).toEqual(['ptu_count']);

    // What the form says of a field that is left alone does not take its place.
    for (const submit of [post(tags, flag), put(tags, flag)]) {
      expect(again(submit, { tags: null, enabled: null })).toEqual({ tags: null, enabled: null });
    }
  });

  it('a_field_that_is_not_shown_is_kept', () => {
    const params: Field = { name: 'params', type: 'provider_params' };
    const submit = post(text('provider'), params);
    const doc = { params: { max_call_seconds: 60 } };
    expect(taken(submit, doc, { shown: [text('provider')] })).toEqual({ values: {}, kept: doc });
    expect(again(submit, doc, { shown: [text('provider')] })).toEqual(doc);
    expect(taken(submit, doc)).toEqual({ values: { params: '{"max_call_seconds":60}' }, kept: {} });
  });

  it('what_is_settled_cannot_be_rewritten', () => {
    const submit: Submit = { ...post(several('texts', 'long')), body: { mode: 'realtime' } };
    expect(takeBody(submit, { mode: 'other', texts: ['a'] })).toEqual({ path: 'mode', expected: 'fixed' });
    // It is no field and nothing to list; left out, it is there again.
    for (const doc of [{ mode: 'realtime', texts: ['a'] }, { texts: ['a'] }]) {
      expect(taken(submit, doc)).toEqual({ values: { texts: '["a"]' }, kept: {} });
      expect(again(submit, doc)).toEqual({ mode: 'realtime', texts: ['a'] });
    }

    // What the row decides is not in the body that the form makes.
    const settled = { org_id: 'A' };
    expect(takeBody(post(text('email')), { email: 'e', org_id: 'B' }, { settled })).toEqual({ path: 'org_id', expected: 'fixed' });
    expect(taken(post(text('email')), { email: 'e', org_id: 'A' }, { settled })).toEqual({ values: { email: 'e' }, kept: {} });

    // A field that never changes holds what it always does, on show or not.
    const server = put(text('name'), choice('transport', ['http', 'sse']));
    const how: Taking = { settled: { transport: 'http' }, shown: [text('name')] };
    for (const doc of [{ name: 'a' }, { name: 'a', transport: 'http' }]) {
      expect(taken(server, doc, how)).toEqual({ values: { name: 'a', transport: 'http' }, kept: {} });
    }

    expect(contradicts({ org_id: 'A' }, { org_id: 'B' })).toBe('org_id');
    expect(contradicts({ org_id: 'A' }, { org_id: 'A' })).toBeUndefined();
    expect(contradicts({ org_id: 'A' }, { name: 'a' })).toBeUndefined();
    expect(contradicts({ scope: { a: 1, b: 2 }, mode: 'x' }, { scope: { b: 2, a: 1 }, name: 'a', mode: 'y' })).toBe('mode');
    // A row that has none says the same as null does.
    expect(contradicts({ org_id: undefined }, { org_id: null })).toBeUndefined();
    expect(contradicts({ org_id: undefined }, { org_id: 'B' })).toBe('org_id');
    expect(contradicts({ org_id: 'A' }, { org_id: null })).toBe('org_id');
  });

  it('a_prefix_is_part_of_the_name_in_json', () => {
    const submit: Submit = { ...post(text('name', true), text('team_id')), prefix: { field: 'name', value: 'integration-' } };
    expect(taken(submit, { name: 'integration-x' })).toEqual({ values: { name: 'x' }, kept: {} });
    expect(again(submit, { name: 'integration-x' })).toEqual({ name: 'integration-x' });
    expect(takeBody(submit, { name: 'x' })).toEqual({ path: 'name', expected: 'prefixed' });
    expect(takeBody(submit, { name: 5 })).toEqual({ path: 'name', expected: 'text' });
    expect(bodyOf(submit, { name: 'x' })).toEqual({ name: 'integration-x' });
    expect(bodyOf(submit, { team_id: 't' }, { partial: true })).toEqual({ team_id: 't' });
    // The prefix alone is a name that is not filled in, as nothing at all is.
    for (const doc of [{ name: 'integration-' }, { name: '' }]) {
      expect(taken(submit, doc)).toEqual({ values: {}, kept: doc });
      expect(again(submit, doc)).toEqual(doc);
    }
  });

  it('what_the_reader_fills_in_wins_over_what_is_kept', () => {
    const kept = { alias: null, ptu_count: '2' };
    expect(bodyOf(post(text('alias')), { alias: 'b' }, { kept })).toEqual({ alias: 'b', ptu_count: '2' });
    expect(bodyOf(post(text('alias')), { alias: '' }, { kept })).toEqual(kept);
    expect(bodyOf(put(tags, flag), { tags: '["a"]', enabled: 'false' }, { kept: { tags: null, enabled: null } })).toEqual({ tags: ['a'], enabled: false });
    // A write that has nothing else to say still says what is kept.
    expect(bodyOf(patch(text('alias')), {}, { kept: { ptu_count: null } })).toEqual({ ptu_count: null });
    expect(bodyOf(patch(text('alias')), {})).toBeUndefined();
  });

  it('partial_leaves_out_what_is_required_and_blank', () => {
    const submit = put(text('name', true), several('tags', 'free', true), num('weight'), flag);
    expect(bodyOf(submit, {}, { partial: true })).toEqual({ enabled: false });
    expect(bodyOf(submit, { name: 'a' }, { partial: true })).toEqual({ name: 'a', enabled: false });
    expect(() => bodyOf(submit, {})).toThrow(new FieldError('name'));
    expect(() => bodyOf(submit, { weight: 'five' }, { partial: true })).toThrow(new FieldError('weight'));
    expect(() => bodyOf(post(json('config')), { config: '{' }, { partial: true })).toThrow(new FieldError('config'));
  });

  it('a_form_of_one_document_has_no_second_view', () => {
    expect(hasTwoViews(post(text('name')))).toBe(true);
    expect(hasTwoViews(post(json('body', true)))).toBe(false);
    expect(hasTwoViews({ ...post(id, json('body', true)), path: '/x/{id}' })).toBe(false);
    expect(hasTwoViews({ ...post(id), path: '/x/{id}/test' })).toBe(false);
    expect(hasTwoViews({ ...post(text('version')), ifMatchFrom: 'version' })).toBe(false);
    expect(hasTwoViews({ method: 'POST', path: '/x', body: { mode: 'a' } })).toBe(false);
  });
});

describe('a document that is one value of a form', () => {
  /** The document that `fields` make of `text` once the reader changed what they hold to `changed`. */
  const edited = (fields: readonly Field[], text: string, changed: Values, fixed?: Body) =>
    documentOf(fields, { ...fieldsIn(fields, text), ...changed }, fixed, restOf(fields, text));

  it('a_document_keeps_the_members_it_has_no_field_for', () => {
    const address = [text('url', true)];
    const held = '{"kind":"url","url":"https://a.test","x":1}';
    expect(restOf(address, held)).toEqual({ kind: 'url', x: 1 });
    expect(restOf(address, '')).toEqual({});
    expect(edited(address, held, { url: 'https://b.test' }, { kind: 'url' })).toBe('{"kind":"url","url":"https://b.test","x":1}');
    // What is fixed is so, whatever the document had.
    expect(JSON.parse(edited(address, held, {}, { kind: 'service' }))).toEqual({ kind: 'service', url: 'https://a.test', x: 1 });

    // A field that does not go with the option that is chosen has no control; with the other option it does.
    const fields: readonly Field[] = [
      choice('way', ['a', 'b']),
      { ...text('of_a'), onlyWith: { field: 'way', option: 'a' } },
      { ...text('of_b'), onlyWith: { field: 'way', option: 'b' } },
    ];
    const both = '{"way":"a","of_a":"1","of_b":"2","x":1}';
    expect(restOf(fields, both)).toEqual({ of_b: '2', x: 1 });
    expect(JSON.parse(edited(fields, both, { of_a: '3' }))).toEqual({ way: 'a', of_a: '3', of_b: '2', x: 1 });
    const other = edited(fields, both, { way: 'b' });
    expect(JSON.parse(other)).toEqual({ way: 'b', of_b: '2', x: 1 });
    expect(restOf(fields, other)).toEqual({ x: 1 });
    expect(JSON.parse(edited(fields, other, { of_b: '' }))).toEqual({ way: 'b', x: 1 });
  });

  it('a_document_is_there_as_long_as_it_keeps_something', () => {
    const address = [text('url', true)];
    const fixed = { kind: 'url' };
    expect(edited(address, '{"kind":"url","url":"https://a.test","x":1}', { url: '' }, fixed)).toBe('{"kind":"url","x":1}');
    // What is fixed is no content of it.
    expect(edited(address, '{"kind":"url","url":"https://a.test"}', { url: '' }, fixed)).toBe('');
    expect(documentOf(address, { url: ' ' }, fixed)).toBe('');
  });

  it('a_document_keeps_what_leaves_its_field_blank', () => {
    const fields = [text('client_id'), several('scopes', 'free', true), text('scope'), text('audience')];
    const held = '{"client_id":"c-1","scopes":[],"scope":null,"audience":" "}';
    expect(restOf(fields, held)).toEqual({ scopes: [], scope: null, audience: ' ' });
    const later = edited(fields, held, { client_id: 'c-2' });
    expect(JSON.parse(later)).toEqual({ client_id: 'c-2', scopes: [], scope: null, audience: ' ' });
    // A field that is filled in wins over what was kept by its name, which does not come back when it is emptied.
    const filled = edited(fields, later, { scopes: '["openid"]' });
    expect(JSON.parse(filled)).toEqual({ client_id: 'c-2', scopes: ['openid'], scope: null, audience: ' ' });
    expect(restOf(fields, filled)).toEqual({ scope: null, audience: ' ' });
    expect(JSON.parse(edited(fields, filled, { scopes: '' }))).toEqual({ client_id: 'c-2', scope: null, audience: ' ' });
  });

  it('a_document_keeps_what_its_field_cannot_hold', () => {
    const fields = [text('key'), several('scopes', 'free'), text('scope')];
    const held = '{"key":{"a":1},"scopes":["a",5],"scope":"b"}';
    expect(fieldsIn(fields, held)).toEqual({ scope: 'b' });
    expect(restOf(fields, held)).toEqual({ key: { a: 1 }, scopes: ['a', 5] });
    expect(JSON.parse(edited(fields, held, { key: 'k' }))).toEqual({ key: 'k', scopes: ['a', 5], scope: 'b' });
  });
});

describe('the edit of a row and its JSON', () => {
  const rowForm = (submit: Submit, rest: Partial<RowForm> = {}): RowForm => ({ action: 'save', submit, ...rest });
  const FIELDS: readonly Field[] = [text('name', true), text('note'), num('weight'), tags, { ...text('until'), clears: true }, several('policies', 'free')];
  const PATCHED = rowForm(patch(...FIELDS), { unread: ['policies'] });
  const READ = { id: 'r-1', name: 'main', note: 'n', weight: 5, tags: ['a'], until: '2027', version: 3 };

  /** What a row form holds that was filled with `read`, after the reader made `changed` of it. */
  const editing = (form: RowForm, read: unknown, changed: Values = {}, more: { replaced?: readonly string[]; kept?: Body } = {}) => {
    const before = prefill(form, read);
    return { before, values: { ...before, ...changed }, replaced: new Set(more.replaced), kept: more.kept ?? {} };
  };
  const shown = (form: RowForm, read: unknown, ...edit: [changed?: Values, more?: Parameters<typeof editing>[3]]) =>
    rowDocument(form, read, editing(form, read, ...edit));
  /** What the form has once `doc` went into it. */
  function entered(form: RowForm, read: unknown, doc: Body, how?: Taking) {
    const found = takeRow(form, read, doc, how);
    if ('path' in found) throw new Error(`${found.path} is not ${found.expected}`);
    return found;
  }
  /** What the form sends once `doc` went into it. */
  function sent(form: RowForm, read: unknown, doc: Body, how?: Taking) {
    const { values, kept, replaced } = entered(form, read, doc, how);
    return rowBody(form, prefill(form, read), values, replaced, { kept: writtenBody(form, read, kept) ?? {} }).body;
  }

  it('rowDocument_has_every_field_that_has_a_value', () => {
    expect(shown(PATCHED, READ)).toEqual({ name: 'main', note: 'n', weight: 5, tags: ['a'], until: '2027' });
    // With what is not saved yet, and without what is not one of the form.
    expect(shown(PATCHED, READ, { name: 'other', weight: '7' })).toMatchObject({ name: 'other', weight: 7 });
    expect(shown(PATCHED, { name: 'main', note: null, tags: [] })).toEqual({ name: 'main' });
    // A PUT writes a list that has no entries.
    expect(shown(rowForm(put(...FIELDS)), { name: 'main' })).toEqual({ name: 'main', tags: [], policies: [] });
    expect(() => shown(PATCHED, READ, { weight: 'five' })).toThrow(new FieldError('weight'));
    // What was not touched is what was read, also where a control would write it in another way.
    expect(shown(rowForm(patch(text('label'), several('ids', 'free'))), { label: 5, ids: [1, 2] })).toEqual({ label: 5, ids: [1, 2] });
  });

  it('rowDocument_says_what_is_cleared_the_way_it_is_sent', () => {
    expect(shown(PATCHED, READ, { note: '', weight: '', tags: '', until: '' })).toEqual({ name: 'main', tags: [], until: null });
    expect(shown(rowForm(put(...FIELDS)), READ, { note: '', tags: '', until: '' })).toEqual({ name: 'main', weight: 5, tags: [], policies: [] });
    // There was nothing to clear.
    expect(shown(PATCHED, { name: 'main' }, { until: '' })).toEqual({ name: 'main' });
  });

  it('rowDocument_has_what_the_gateway_does_not_return_only_once_it_is_replaced', () => {
    expect(shown(PATCHED, READ, { policies: '["p"]' })).not.toHaveProperty('policies');
    expect(shown(PATCHED, READ, { policies: '["p"]' }, { replaced: ['policies'] })).toMatchObject({ policies: ['p'] });
    expect(shown(PATCHED, READ, {}, { replaced: ['policies'] })).toMatchObject({ policies: [] });
    const secret: Field = { name: 'key', type: 'password' };
    expect(shown(rowForm(patch(text('name'), secret)), { name: 'main', key: 'sk-***' })).toEqual({ name: 'main' });
  });

  it('rowDocument_has_what_is_kept_and_what_never_changes', () => {
    expect(shown(PATCHED, READ, { note: '' }, { kept: { note: null, x: 1 } })).toMatchObject({ note: null, x: 1 });
    // What empties a field stays as it was written.
    expect(shown(PATCHED, READ, { tags: '' }, { kept: { tags: null } })).toMatchObject({ tags: null });
    // The form wins.
    expect(shown(PATCHED, READ, { note: 'b' }, { kept: { note: null } })).toMatchObject({ note: 'b' });
    expect(shown(rowForm(put(text('name', true), choice('way', ['a', 'b'], true)), { fixed: ['way'] }), { name: 'n', way: 'a' })).toEqual({ name: 'n', way: 'a' });
  });

  it('a_member_that_is_read_from_elsewhere_is_called_as_the_request_calls_it', () => {
    const form = rowForm(patch(choice('policy', ['a', 'b'])), { from: { policy: 'policy.policy' } });
    const read = { policy: { policy: 'a', version: 2 } };
    expect(shown(form, read)).toEqual({ policy: 'a' });
    expect(writtenBody(form, read, { policy: 'a' })).toBeUndefined();
    expect(writtenBody(form, read, { policy: 'b' })).toEqual({ policy: 'b' });
    expect(entered(form, read, {}).values).toEqual({ policy: 'a' });
    expect(writtenTo(form, read, { policy: 'b' })).toEqual({ policy: { policy: 'b', version: 2 } });
  });

  it('writtenBody_of_a_PATCH_is_what_differs', () => {
    expect(writtenBody(PATCHED, READ, { ...shown(PATCHED, READ), name: 'other' })).toEqual({ name: 'other' });
    expect(writtenBody(PATCHED, READ, { name: 'other' })).toEqual({ name: 'other' });
    // Nothing that is read is the same as null.
    expect(writtenBody(PATCHED, { name: 'main' }, { note: null, until: null })).toBeUndefined();
    expect(writtenBody(PATCHED, READ, { note: null, until: null, tags: [] })).toEqual({ note: null, until: null, tags: [] });
    expect(writtenBody(PATCHED, READ, {})).toBeUndefined();
    // What the gateway does not return, or the form has no field for, is sent whatever it is.
    expect(writtenBody(PATCHED, READ, { policies: null })).toEqual({ policies: null });
    expect(writtenBody(PATCHED, READ, { version: 3, x: null })).toEqual({ version: 3, x: null });
    const secret: Field = { name: 'key', type: 'password' };
    expect(writtenBody(rowForm(patch(secret)), { key: 'sk-***' }, { key: 'sk-***' })).toEqual({ key: 'sk-***' });
    // What the row decides goes along with a change, and is none.
    const ofOrg = rowForm({ ...patch(text('name')), rowFields: ['org_id'] });
    expect(writtenBody(ofOrg, READ, { name: 'main', org_id: 'o-1' })).toBeUndefined();
    expect(writtenBody(ofOrg, READ, { name: 'b', org_id: 'o-1' })).toEqual({ name: 'b' });
  });

  it('writtenBody_of_a_PUT_is_all_that_is_written', () => {
    const form = rowForm(put(...FIELDS));
    expect(writtenBody(form, READ, { name: 'main', note: null })).toEqual({ name: 'main', note: null });
    expect(writtenBody(form, READ, {})).toEqual({});
  });

  it('takeRow_shows_what_a_PATCH_does_not_write_as_it_was_read', () => {
    expect(entered(PATCHED, READ, { name: 'other' })).toEqual({
      values: { name: 'other', note: 'n', weight: '5', tags: '["a"]', until: '2027', policies: '' },
      kept: {},
      replaced: new Set(),
    });
    expect(sent(PATCHED, READ, { name: 'other' })).toEqual({ name: 'other' });
    expect(sent(PATCHED, READ, shown(PATCHED, READ))).toBeUndefined();
  });

  it('takeRow_shows_what_a_PUT_does_not_write_as_blank_unless_it_keeps_it', () => {
    const form = rowForm(put(...FIELDS));
    expect(entered(form, READ, { name: 'main' }).values).toEqual({ name: 'main', note: '', weight: '', tags: '', until: '', policies: '' });
    expect(sent(form, READ, { name: 'main' })).toEqual({ name: 'main', tags: [], policies: [] });
    const keeps = rowForm(put(...FIELDS), { keeps: ['tags', 'weight', 'other'] });
    expect(entered(keeps, READ, { name: 'main' }).values).toMatchObject({ note: '', weight: '5', tags: '["a"]' });
    expect(sent(keeps, READ, { name: 'main' })).toEqual({ name: 'main', weight: 5, tags: ['a'], policies: [] });
    // What is written is so.
    expect(sent(keeps, READ, { name: 'main', tags: [] })).toEqual({ name: 'main', weight: 5, tags: [], policies: [] });
  });

  it('takeRow_empties_what_is_written_as_empty', () => {
    const doc = { tags: [], until: null, note: null };
    expect(entered(PATCHED, READ, doc)).toMatchObject({ values: { tags: '', until: '', note: '' }, kept: { note: null } });
    expect(sent(PATCHED, READ, doc)).toEqual(doc);
    // No list at all is not one without entries.
    expect(entered(PATCHED, { name: 'main' }, { tags: [] }).kept).toEqual({ tags: [] });
    expect(sent(PATCHED, { name: 'main' }, { tags: [] })).toEqual({ tags: [] });
    expect(sent(PATCHED, { name: 'main', tags: [] }, { tags: [] })).toBeUndefined();
    // Nothing is taken away where there is nothing.
    for (const read of [{ name: 'main' }, { name: 'main', note: null }]) expect(entered(PATCHED, read, { note: null }).kept).toEqual({ note: null });
    expect(sent(PATCHED, { name: 'main' }, { note: null, until: null })).toBeUndefined();
    // A PUT says so of what is stored with it.
    expect(sent(rowForm(put(text('name', true), text('note'))), READ, { name: 'main', note: null, x: null })).toEqual({ name: 'main', note: null, x: null });
  });

  it('takeRow_replaces_what_the_gateway_does_not_return_once_it_is_written', () => {
    expect(entered(PATCHED, READ, { policies: ['p'] })).toMatchObject({ values: { policies: '["p"]' }, replaced: new Set(['policies']) });
    expect(sent(PATCHED, READ, { policies: ['p'] })).toEqual({ policies: ['p'] });
    const emptied = entered(PATCHED, READ, { policies: [] });
    expect(emptied).toMatchObject({ values: { policies: '' }, replaced: new Set(['policies']) });
    expect(emptied.kept).toEqual({});
    expect(sent(PATCHED, READ, { policies: [] })).toEqual({ policies: [] });
    expect(entered(PATCHED, READ, { policies: null })).toMatchObject({ kept: { policies: null }, replaced: new Set(['policies']) });
    expect(sent(PATCHED, READ, { policies: null })).toEqual({ policies: null });
    const secret: Field = { name: 'key', type: 'password' };
    expect(sent(rowForm(patch(text('name'), secret)), READ, { key: 'sk-1' })).toEqual({ key: 'sk-1' });
  });

  it('takeRow_leaves_what_was_read_alone_whatever_its_field_can_hold', () => {
    const form = rowForm(patch(text('label'), text('name')));
    expect(sent(form, { label: 5, name: 'a' }, { label: 5, name: 'b' })).toEqual({ name: 'b' });
    expect(takeRow(form, { label: 5 }, { label: 6 })).toEqual({ path: 'label', expected: 'text' });
    // Also while nothing of it is on show.
    expect(entered(form, { label: 'x' }, { label: 'x' }, { shown: [] })).toEqual({ values: { label: 'x', name: '' }, kept: {}, replaced: new Set() });
    expect(entered(form, { label: 'x' }, { label: 'y' }, { shown: [] })).toMatchObject({ values: { label: '' }, kept: { label: 'y' } });
  });

  it('takeRow_does_not_change_what_never_changes', () => {
    const form = rowForm(put(text('name', true), text('owner'), text('note')), { fixed: ['name', 'owner'] });
    const read = { name: 'main', owner: null };
    expect(takeRow(form, read, { name: 'other' })).toEqual({ path: 'name', expected: 'fixed' });
    expect(takeRow(form, read, { owner: 'o-1' })).toEqual({ path: 'owner', expected: 'fixed' });
    expect(sent(form, read, { owner: null, note: 'n' })).toEqual({ name: 'main', note: 'n' });
    expect(takeRow(form, read, { org_id: 'o-2' }, { settled: { org_id: 'o-1' } })).toEqual({ path: 'org_id', expected: 'fixed' });
  });

  it('rowBody_sends_what_is_kept_where_no_field_says_anything', () => {
    const before = prefill(PATCHED, READ);
    const body = (changed: Values, kept: Body) => rowBody(PATCHED, before, { ...before, ...changed }, new Set(), { kept });
    expect(body({}, { x: 1 })).toEqual({ body: { x: 1 }, kept: [] });
    // It is not said of a field that it is not cleared when that is written.
    expect(body({ note: '' }, { note: null })).toEqual({ body: { note: null }, kept: [] });
    expect(body({ note: '' }, {})).toEqual({ body: undefined, kept: ['note'] });
    expect(body({ note: 'b' }, { note: null })).toEqual({ body: { note: 'b' }, kept: [] });
    expect(() => body({ name: '' }, { name: null })).toThrow(new FieldError('name'));
  });

  it('writtenTo_is_the_row_as_it_was_written', () => {
    expect(writtenTo(PATCHED, { ...READ, x: null }, { name: 'b', until: null, tags: [], x: 1 })).toEqual({ ...READ, name: 'b', until: null, tags: [], x: 1 });
    // What was not in it is what the gateway does not return.
    expect(writtenTo(PATCHED, READ, { name: 'b', y: 1 })).toEqual({ ...READ, name: 'b' });
    // A PUT takes away what it does not write, unless it keeps it.
    expect(writtenTo(rowForm(put(...FIELDS), { keeps: ['weight'] }), READ, { name: 'b' })).toEqual({ id: 'r-1', name: 'b', weight: 5, version: 3 });
    // No secret stays behind.
    const secret: Field = { name: 'key', type: 'password' };
    expect(writtenTo(rowForm({ ...patch(text('name'), secret), secrets: ['payload'] }), READ, { name: 'b', key: 'sk-1', payload: { a: 'sk-2' } })).toEqual({
      ...READ,
      name: 'b',
    });
  });

  it('readAfter_is_at_the_version_of_the_reply', () => {
    const read: Read = { doc: READ, etag: '"3"' };
    const after = (version: string | undefined, done: { data?: unknown; etag?: string }, from: Read = read) => {
      const form: RowForm = { action: 'edit', submit: PATCHED.submit, ...(version === undefined ? {} : { version }) };
      const held = readAfter(form, from, { name: 'b' }, { data: done.data, secret: undefined, etag: done.etag });
      return { ...held, ifMatch: versionOf(form, held) };
    };
    // Where the read has it: the other one, which the reply may state too, is not asked.
    expect(after('etag', { etag: '"7"', data: { version: 8 } })).toEqual({ doc: { ...READ, name: 'b' }, etag: '"7"', ifMatch: '"7"' });
    expect(after('version', { etag: '"7"', data: { version: 8 } })).toEqual({ doc: { ...READ, name: 'b', version: 8 }, etag: '"3"', ifMatch: '"8"' });
    // A reply without it does not say which one it is.
    expect(after('etag', { data: { version: 8 } }).ifMatch).toBe('"3"');
    expect(after('version', { etag: '"7"', data: { name: 'b' } }).ifMatch).toBe('"3"');
    const inside = { doc: { ...READ, policy: { version: 3 } }, etag: undefined };
    expect(after('policy.version', { data: { policy: { version: 4 }, version: 9 } }, inside).ifMatch).toBe('"4"');
    expect(after('policy.version', { data: { policy: 'deny', version: 9 } }, inside).ifMatch).toBe('"3"');
    expect(after(undefined, { etag: '"7"', data: { version: 8 } })).toEqual({ doc: { ...READ, name: 'b' }, etag: '"3"', ifMatch: undefined });
  });
});
