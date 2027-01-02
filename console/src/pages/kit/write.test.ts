import { describe, expect, it } from 'vitest';

import en from '../../i18n/locales/en.json';
import { choice, id, json, limits, num, several, text } from '../specs/helpers';
import type { Provider, ProviderRegion } from './ProviderPicker';
import { same } from './settingDraft';
import type { Field, FieldType, RowForm, Submit } from './types';
import {
  FieldError,
  accepted,
  addressIn,
  addressOf,
  addressed,
  bodyOf,
  carried,
  contradicts,
  documentOf,
  fieldsIn,
  filledIn,
  hasTwoViews,
  heldAs,
  isPart,
  keptNames,
  officialOf,
  paramsIn,
  placeholdersOf,
  prefill,
  readAfter,
  restOf,
  rewritten,
  rowBody,
  rowDocument,
  sameAddress,
  settled,
  takeBody,
  takeRow,
  typed,
  unfit,
  untouched,
  versionOf,
  withParam,
  writtenBody,
  writtenTo,
} from './write';
import type { Addressed, Body, Read, ReadCredential, Taking, Values } from './write';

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
      address: [...texts, 'https://a.example', 'https://a.example/{not a part}'],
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
    expect(Object.keys(VALUES)).toHaveLength(22);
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
      address: ['whole_address', 'https://{resource}.openai.azure.com', 'https://contoso.services.ai.azure.com/api/projects/{project}'],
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
    expect(unfit({ name: 'x', type: 'address' }, 5)).toBe('text');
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

const region = (id: string, base_url: string): ProviderRegion => ({ id, name: id, base_url });

const provider = (...regions: readonly ProviderRegion[]): Provider => ({
  id: 'vendor',
  display_name: 'Vendor',
  base_url: null,
  aliases: [],
  credentials: [],
  deployment_fields: [],
  caller_credential: 'deployment',
  regions,
  retirement: null,
});

const FOUNDRY = 'https://{resource}.services.ai.azure.com';
const PROJECT = `${FOUNDRY}/api/projects/{project}`;

const AZURE = provider(region('resource', 'https://{resource}.openai.azure.com'));
const AZURE_AI = provider(region('resource', FOUNDRY));
const AZURE_AGENTS = provider(region('project', PROJECT));
const VERTEX = provider(
  region('global', 'https://aiplatform.googleapis.com'),
  region('us', 'https://aiplatform.us.rep.googleapis.com'),
  region('eu', 'https://aiplatform.eu.rep.googleapis.com'),
  region('regional', 'https://{location}-aiplatform.googleapis.com'),
);
const BEDROCK = provider(region('regional', 'https://bedrock-runtime.{region}.amazonaws.com'));
const MANTLE = provider(
  region('v1', 'https://bedrock-mantle.{region}.api.aws/v1'),
  region('openai-v1', 'https://bedrock-mantle.{region}.api.aws/openai/v1'),
  region('anthropic-v1', 'https://bedrock-mantle.{region}.api.aws/anthropic/v1'),
);
const DATABRICKS = provider(
  region('aws', 'https://{workspace}.cloud.databricks.com/serving-endpoints'),
  region('azure', 'https://{workspace}.azuredatabricks.net/serving-endpoints'),
  region('gcp', 'https://{workspace}.gcp.databricks.com/serving-endpoints'),
);
const ALIBABA = provider(
  region('ap-southeast-1', 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1'),
  region('ap-southeast-1-workspace', 'https://{workspace_id}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('us-east-1', 'https://{workspace_id}.us-east-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('eu-central-1', 'https://{workspace_id}.eu-central-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('ap-northeast-1', 'https://{workspace_id}.ap-northeast-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('cn-hongkong', 'https://cn-hongkong.dashscope.aliyuncs.com/compatible-mode/v1'),
  region('cn-beijing', 'https://dashscope.aliyuncs.com/compatible-mode/v1'),
);
const DEEPSEEK = provider(region('default', 'https://api.deepseek.com'));

describe('an official address', () => {
  it('names each part that differs between customers once', () => {
    expect(placeholdersOf('https://api.deepseek.com')).toEqual([]);
    expect(placeholdersOf(PROJECT)).toEqual(['resource', 'project']);
    expect(placeholdersOf('https://{region}.example/{region}')).toEqual(['region']);
  });

  it('keeps the name of a part that is not filled in', () => {
    expect(filledIn(PROJECT, {})).toBe(PROJECT);
    expect(filledIn(PROJECT, { resource: 'contoso', project: '' })).toBe('https://contoso.services.ai.azure.com/api/projects/{project}');
    expect(filledIn(PROJECT, { resource: 'contoso', project: 'chat' })).toBe('https://contoso.services.ai.azure.com/api/projects/chat');
    // A value is no pattern of a replacement.
    expect(filledIn('https://{region}.example', { region: '$&' })).toBe('https://$&.example');
  });

  it.each<[string, Provider, string, Record<string, string>, string]>([
    ['Azure OpenAI', AZURE, 'resource', { resource: 'contoso' }, 'https://contoso.openai.azure.com'],
    ['Azure AI Foundry', AZURE_AI, 'resource', { resource: 'contoso' }, 'https://contoso.services.ai.azure.com'],
    [
      'a Foundry project',
      AZURE_AGENTS,
      'project',
      { resource: 'contoso', project: 'chat' },
      'https://contoso.services.ai.azure.com/api/projects/chat',
    ],
    ['Vertex AI, global', VERTEX, 'global', {}, 'https://aiplatform.googleapis.com'],
    ['Vertex AI, US', VERTEX, 'us', {}, 'https://aiplatform.us.rep.googleapis.com'],
    ['Vertex AI, EU', VERTEX, 'eu', {}, 'https://aiplatform.eu.rep.googleapis.com'],
    ['Vertex AI, one location', VERTEX, 'regional', { location: 'us-central1' }, 'https://us-central1-aiplatform.googleapis.com'],
    ['Bedrock Mantle, v1', MANTLE, 'v1', { region: 'us-east-1' }, 'https://bedrock-mantle.us-east-1.api.aws/v1'],
    ['Bedrock Mantle, OpenAI', MANTLE, 'openai-v1', { region: 'us-east-1' }, 'https://bedrock-mantle.us-east-1.api.aws/openai/v1'],
    [
      'Bedrock Mantle, Anthropic',
      MANTLE,
      'anthropic-v1',
      { region: 'us-east-1' },
      'https://bedrock-mantle.us-east-1.api.aws/anthropic/v1',
    ],
    ['Databricks on AWS', DATABRICKS, 'aws', { workspace: 'dbc-1' }, 'https://dbc-1.cloud.databricks.com/serving-endpoints'],
    ['Databricks on Azure', DATABRICKS, 'azure', { workspace: 'adb-1.2' }, 'https://adb-1.2.azuredatabricks.net/serving-endpoints'],
    ['Databricks on Google Cloud', DATABRICKS, 'gcp', { workspace: '1.2' }, 'https://1.2.gcp.databricks.com/serving-endpoints'],
    ['Alibaba Cloud, ap-southeast-1', ALIBABA, 'ap-southeast-1', {}, 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1'],
    ...['ap-southeast-1-workspace', 'us-east-1', 'eu-central-1', 'ap-northeast-1'].map(
      (id): [string, Provider, string, Record<string, string>, string] => [
        `Alibaba Cloud, ${id}`,
        ALIBABA,
        id,
        { workspace_id: 'ws-1' },
        `https://ws-1.${id.replace('-workspace', '')}.maas.aliyuncs.com/compatible-mode/v1`,
      ],
    ),
    ['Alibaba Cloud, cn-hongkong', ALIBABA, 'cn-hongkong', {}, 'https://cn-hongkong.dashscope.aliyuncs.com/compatible-mode/v1'],
    ['Alibaba Cloud, cn-beijing', ALIBABA, 'cn-beijing', {}, 'https://dashscope.aliyuncs.com/compatible-mode/v1'],
  ])('is found again by what it was filled in with: %s', (_, vendor, id, parts, address) => {
    const from = vendor.regions.find((one) => one.id === id);
    expect(filledIn(from?.base_url ?? '', parts)).toBe(address);
    expect(officialOf(vendor, address)).toEqual({ region: from, parts });
  });

  it('is found before anything is filled in, and with one part of two', () => {
    expect(officialOf(AZURE_AGENTS, PROJECT)).toEqual({ region: AZURE_AGENTS.regions[0], parts: {} });
    expect(officialOf(AZURE_AGENTS, 'https://contoso.services.ai.azure.com/api/projects/{project}')).toEqual({
      region: AZURE_AGENTS.regions[0],
      parts: { resource: 'contoso' },
    });
  });

  it('is found as the gateway writes it: with a slash at its end, and its host in small letters', () => {
    expect(officialOf(DEEPSEEK, 'https://api.deepseek.com/')).toEqual({ region: DEEPSEEK.regions[0], parts: {} });
    expect(officialOf(DEEPSEEK, 'https://API.DeepSeek.com')).toEqual({ region: DEEPSEEK.regions[0], parts: {} });
    expect(officialOf(AZURE, 'https://contoso.OpenAI.azure.com/')).toEqual({ region: AZURE.regions[0], parts: { resource: 'contoso' } });
    expect(officialOf(DATABRICKS, 'https://dbc-1.cloud.databricks.com/serving-endpoints/')).toEqual({
      region: DATABRICKS.regions[0],
      parts: { workspace: 'dbc-1' },
    });
  });

  it('is not what somebody wrote by hand', () => {
    expect(officialOf(BEDROCK, '')).toBeUndefined();
    expect(officialOf(BEDROCK, 'https://vpce-0123-abcd.bedrock-runtime.us-east-1.vpce.amazonaws.com')).toBeUndefined();
    expect(officialOf(BEDROCK, 'https://bedrock-runtime.cn-north-1.amazonaws.com.cn')).toBeUndefined();
    expect(officialOf(BEDROCK, 'http://bedrock-runtime.us-east-1.amazonaws.com')).toBeUndefined();
    expect(officialOf(DATABRICKS, 'https://dbc-1.cloud.databricks.com/Serving-Endpoints')).toBeUndefined();
    expect(officialOf(AZURE_AI, 'https://contoso.services.ai.azure.com/api/projects/chat')).toBeUndefined();
    expect(officialOf(AZURE_AI, 'https://contoso.services.ai.azure.com.services.ai.azure.com')).toBeUndefined();
    expect(officialOf(provider(), 'https://api.deepseek.com')).toBeUndefined();
  });
});

describe('a part of an official address', () => {
  it.each(['a/b', '', 'a..b', 'a b', 'contoso.services.ai.azure.com', 'Contoso.Services.AI.Azure.com', 'https://contoso'])(
    'cannot be %j',
    (value) => expect(isPart(FOUNDRY, 'resource', value)).toBe(false),
  );

  it('can be anything a host or a path has between two slashes', () => {
    for (const value of ['contoso', 'adb-1.2', 'my_project', 'A1']) {
      expect(isPart(PROJECT, 'resource', value)).toBe(true);
      expect(isPart(PROJECT, 'project', value)).toBe(true);
    }
    // What follows the one is nothing to the other.
    expect(isPart(PROJECT, 'project', 'x.services.ai.azure.com')).toBe(true);
  });
});

describe('two addresses', () => {
  it.each([
    ['https://api.deepseek.com', 'https://api.deepseek.com/'],
    ['https://API.deepseek.com/v1', 'https://api.deepseek.com/v1/'],
    ['https://api.deepseek.com:443/v1', 'https://api.deepseek.com/v1'],
    ['rediss://Cache.example.com:6379', 'rediss://cache.example.com:6379/'],
    [FOUNDRY, FOUNDRY],
  ])('are the same: %s and %s', (a, b) => {
    expect(sameAddress(a, b)).toBe(true);
    expect(sameAddress(b, a)).toBe(true);
  });

  it.each([
    ['https://api.deepseek.com/v1', 'https://api.deepseek.com/V1'],
    ['https://api.deepseek.com', 'http://api.deepseek.com'],
    ['https://api.deepseek.com', 'https://api.deepseek.com:8443'],
    ['https://api.deepseek.com', 'https://api.deepseek.com/v1'],
    ['https://api.deepseek.com', ''],
    ['not an address', 'nor is this'],
  ])('are not the same: %s and %s', (a, b) => {
    expect(sameAddress(a, b)).toBe(false);
    expect(sameAddress(b, a)).toBe(false);
  });
});

describe('an endpoint with a part of its address still to be filled in', () => {
  const fields: readonly Field[] = [{ name: 'endpoint', type: 'endpoint', required: true }, { name: 'upstream_model' }];
  const create: Submit = { method: 'POST', path: '/admin/v1/deployments', fields };
  const save: RowForm = { action: 'save', submit: { method: 'PATCH', path: '/admin/v1/deployments/{id}', fields } };
  const endpoint = (base_url: string) => JSON.stringify({ kind: 'url', base_url });

  /** The field that `make` refuses. */
  function refused(make: () => unknown): string | undefined {
    try {
      make();
    } catch (error) {
      if (error instanceof FieldError) return error.field;
      throw error;
    }
    return undefined;
  }

  it('is not sent by a form that creates, nor by one that changes', () => {
    expect(refused(() => bodyOf(create, { endpoint: endpoint(FOUNDRY) }))).toBe('endpoint');
    const before = { endpoint: endpoint('https://contoso.services.ai.azure.com') };
    expect(refused(() => rowBody(save, before, { endpoint: endpoint(PROJECT) }, new Set()))).toBe('endpoint');
  });

  it('is sent once it is whole, and so is one of the cluster, which has no address', () => {
    expect(bodyOf(create, { endpoint: endpoint('https://contoso.services.ai.azure.com') })).toEqual({
      endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com' },
    });
    expect(bodyOf(create, { endpoint: JSON.stringify({ kind: 'k8s_service', service_host: 'vllm' }) })).toEqual({
      endpoint: { kind: 'k8s_service', service_host: 'vllm' },
    });
  });
});

describe('an address that is kept as text', () => {
  const address = { name: 'base_url', label: 'address', type: 'address', clears: true } as const;
  const create = { method: 'POST', path: '/admin/v1/credentials', fields: [address] } as const;
  const change: RowForm = { action: 'set_address', submit: { method: 'PATCH', path: '/admin/v1/credentials/{id}', fields: [address] } };
  const stored = 'https://contoso.services.ai.azure.com/';

  it('is sent as it is, and not at all while it is empty', () => {
    expect(bodyOf(create, { base_url: stored })).toEqual({ base_url: stored });
    expect(bodyOf(create, { base_url: '' })).toEqual({});
  });

  it('is changed, taken away with null, or left alone', () => {
    const before = { base_url: stored };
    expect(rowBody(change, before, { base_url: 'https://a.test' }, new Set()).body).toEqual({ base_url: 'https://a.test' });
    expect(rowBody(change, before, { base_url: '' }, new Set()).body).toEqual({ base_url: null });
    expect(rowBody(change, before, before, new Set()).body).toBeUndefined();
  });

  it('is not sent with a part still to be filled in', () => {
    const open = 'https://{resource}.services.ai.azure.com';
    expect(() => bodyOf(create, { base_url: open })).toThrow(expect.objectContaining({ field: 'base_url' }));
    expect(() => rowBody(change, { base_url: stored }, { base_url: open }, new Set())).toThrow(expect.objectContaining({ field: 'base_url' }));
  });
});

describe('the address that the form of a deployment fills in', () => {
  const FIELDS: readonly Field[] = [
    { name: 'provider', type: 'provider' },
    { name: 'endpoint', type: 'endpoint' },
    { name: 'params', type: 'provider_params' },
    { name: 'credential_id' },
    { name: 'region' },
  ];
  const param = (name: string) => ({ name, input: 'text' as const, options: [], need: 'conditional' as const });
  const named = (id: string, of: Provider, rest: Partial<Provider> = {}): Provider => ({ ...of, id, display_name: id, ...rest });
  const SPEECH = 'https://{region}.tts.speech.microsoft.com';
  const PROVIDERS = [
    named('anthropic', provider(), { base_url: 'https://api.anthropic.com' }),
    named('azure_ai', AZURE_AI, { aliases: ['foundry'] }),
    named('azure_speech', provider(region('regional', SPEECH)), { deployment_fields: [param('region')] }),
    named('bedrock', BEDROCK, { deployment_fields: [param('region'), param('guardrail_id')] }),
    named('mantle', MANTLE, { deployment_fields: [param('region')] }),
    named('openai', provider(), { base_url: 'https://api.openai.com/v1' }),
    named('openai_like', provider()),
    named('sagemaker', provider(region('regional', 'https://runtime.sagemaker.{region}.amazonaws.com')), { deployment_fields: [param('region')] }),
    named('soniox', provider(region('us', 'https://api.soniox.com'), region('eu', 'https://api.eu.soniox.com')), { base_url: 'https://api.soniox.com/' }),
    named('vertex_ai', VERTEX, { deployment_fields: [param('project'), param('location')] }),
    named('vertex_ai_agent_engine', VERTEX, { deployment_fields: [param('project'), param('location')] }),
  ];
  const bedrock = (at: string) => `https://bedrock-runtime.${at}.amazonaws.com`;
  const VPC = 'https://vpce-1.bedrock-runtime.us-east-1.vpce.amazonaws.com';
  const SERVICE = JSON.stringify({ kind: 'k8s_service', service_host: 'vllm' });

  const credential = (name: string, allowed_provider: string | null, base_url: string | null): ReadCredential => ({
    id: `id-${name}`,
    name,
    allowed_provider,
    base_url,
  });
  // The gateway writes a slash after an address without a path.
  const CONTOSO = credential('contoso', 'azure_ai', 'https://contoso.services.ai.azure.com/');
  const FABRIKAM = credential('fabrikam', 'azure_ai', 'https://fabrikam.services.ai.azure.com/');
  const EAST = credential('east', 'bedrock', `${bedrock('us-east-1')}/`);
  const WEST = credential('west', 'bedrock', `${bedrock('us-west-2')}/`);
  const PRIVATE = credential('private', 'bedrock', `${VPC}/`);
  const PROXY = credential('proxy', 'openai', 'https://proxy.example/v1');

  /** A form with these `values`, none of which it filled in itself. */
  const holding = (values: Record<string, string> = {}): Addressed => untouched(values);

  function change(held: Addressed, name: string, value: string): Addressed {
    const field = FIELDS.find((one) => one.name === name);
    if (field === undefined) throw new Error(`no field ${name}`);
    return addressed(FIELDS, field, held.values, { ...held, values: { ...held.values, [name]: value } }, PROVIDERS);
  }
  const provide = (held: Addressed, id: string) => change(held, 'provider', id);
  const write = (held: Addressed, address: string) => change(held, 'endpoint', addressOf(address));
  const set = (held: Addressed, name: string, value: string) => change(held, 'params', withParam(held.values['params'] ?? '', name, value));
  /** Chooses `of`, and takes in what the gateway says of it. */
  const choose = (held: Addressed, of: ReadCredential) => carried(FIELDS, change(held, 'credential_id', of.id), of, PROVIDERS);
  const drop = (held: Addressed) => change(held, 'credential_id', '');
  /** Another provider, and then what the gateway said of the credential that is there. */
  const provideWith = (held: Addressed, id: string, of: ReadCredential) => carried(FIELDS, provide(held, id), of, PROVIDERS);

  const at = (held: Addressed) => addressIn(held.values['endpoint'] ?? '');
  const paramOf = (held: Addressed, name: string) => paramsIn(held.values['params'] ?? '')[name];
  const from = (name: string, address: string | null, ...params: readonly string[]) => ({ address, from: 'credential', name, params });
  const offer = (name: string, address: string | null) => ({ name, address });

  describe('D1: a credential of the provider has one', () => {
    it.each<[string, Addressed]>([
      ['an empty one', provide(holding(), 'azure_ai')],
      ['the one of the provider', provide(holding(), 'soniox')],
      ['one of another credential', choose(provide(holding(), 'azure_ai'), FABRIKAM)],
    ])('takes the place of %s', (_, before) => {
      const of = before.values['provider'] === 'soniox' ? credential('contoso', 'soniox', 'https://api.eu.soniox.com/') : CONTOSO;
      const after = choose(before, of);
      expect(at(after)).toBe(of.base_url);
      expect(after.filled).toEqual(from('contoso', of.base_url));
      expect(after.offered).toBeUndefined();
    });

    it('is taken in when the provider is chosen after it', () => {
      const first = choose(holding(), CONTOSO);
      expect(first.values).toEqual({ credential_id: CONTOSO.id });
      const after = provideWith(first, 'azure_ai', CONTOSO);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.filled).toEqual(from('contoso', CONTOSO.base_url));
    });

    it('is taken in where the credential has another name of the provider', () => {
      const after = choose(provide(holding(), 'azure_ai'), { ...CONTOSO, allowed_provider: 'foundry' });
      expect(at(after)).toBe(CONTOSO.base_url);
    });

    it.each<[string, ReadCredential]>([
      ['is of another provider', EAST],
      ['is of no provider', credential('loose', null, 'https://loose.example/')],
      ['has no address', credential('bare', 'openai', null)],
    ])('stays the one of the provider where the credential %s', (_, of) => {
      const after = choose(provide(holding(), 'openai'), of);
      expect(at(after)).toBe('https://api.openai.com/v1');
      expect(after.filled).toEqual({ address: 'https://api.openai.com/v1', from: 'provider' });
      expect(after.offered).toBeUndefined();
    });
  });

  describe('D2: the address there is not of the form', () => {
    const written = write(provide(holding(), 'azure_ai'), 'https://fabrikam.services.ai.azure.com');
    const picked = write(provide(holding(), 'soniox'), 'https://api.eu.soniox.com');
    const stored = holding({ provider: 'azure_ai', endpoint: addressOf(FABRIKAM.base_url ?? ''), credential_id: FABRIKAM.id });
    const own = holding({ provider: 'openai', endpoint: addressOf('https://api.openai.com/v1') });

    it.each<[string, Addressed, ReadCredential]>([
      ['written by hand, though it looks like an official one', written, CONTOSO],
      ['written by hand', write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO],
      ['chosen from the official ones', picked, credential('contoso', 'soniox', 'https://api.jp.soniox.com/')],
      ['the one a deployment had with another credential', stored, CONTOSO],
      ['the one a deployment had, though every customer calls it', own, credential('contoso', 'openai', 'https://eu.api.openai.com/v1')],
    ])('stays where it was %s, and the other is offered', (_, before, of) => {
      const after = choose(before, of);
      expect(at(after)).toBe(at(before));
      expect(after.offered).toEqual(offer('contoso', of.base_url));

      const taken = accepted(FIELDS, after, PROVIDERS);
      expect(at(taken)).toBe(of.base_url);
      expect(taken.filled).toEqual(from('contoso', of.base_url));
      expect(taken.offered).toBeUndefined();
      // From here on it is of the form, which may change it.
      expect(at(choose(taken, { ...of, id: 'id-next', name: 'next', base_url: 'https://next.example/' }))).toBe('https://next.example/');
    });

    it('stays where it was chosen once more, though the form had filled in the same', () => {
      const again = write(write(provide(holding(), 'soniox'), 'https://api.eu.soniox.com'), 'https://api.soniox.com');
      const after = choose(again, credential('eu', 'soniox', 'https://api.eu.soniox.com/'));
      expect(at(after)).toBe('https://api.soniox.com');
      expect(after.offered).toEqual(offer('eu', 'https://api.eu.soniox.com/'));
    });

    it('is not said to differ over a slash or a capital letter', () => {
      for (const same of ['https://contoso.services.ai.azure.com', 'https://Contoso.Services.AI.azure.com/']) {
        const after = choose(write(provide(holding(), 'azure_ai'), same), CONTOSO);
        expect(at(after)).toBe(same);
        expect(after.offered).toBeUndefined();
        expect(after.filled).toBeUndefined();
      }
    });

    it('is offered no more once it is there, or of a credential that is no longer chosen', () => {
      const offered = choose(written, CONTOSO);
      expect(write(offered, 'https://proxy.example').offered).toEqual(offer('contoso', CONTOSO.base_url));
      expect(write(offered, 'https://contoso.services.ai.azure.com').offered).toBeUndefined();
      expect(change(offered, 'credential_id', 'id-next').offered).toBeUndefined();
      expect(drop(offered).offered).toBeUndefined();
      expect(at(drop(offered))).toBe('https://fabrikam.services.ai.azure.com');
      expect(choose(offered, credential('bare', 'azure_ai', null)).offered).toBeUndefined();
    });

    it('is not taken back where it was changed by hand after it came with a credential', () => {
      const edited = write(choose(provide(holding(), 'azure_ai'), CONTOSO), 'https://contoso.services.ai.azure.com/models');
      expect(edited.filled).toBeUndefined();
      expect(edited.offered).toBeUndefined();
      const after = choose(edited, FABRIKAM);
      expect(at(after)).toBe('https://contoso.services.ai.azure.com/models');
      expect(after.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
    });
  });

  describe('D3: the credential goes, or has none', () => {
    const GONE: [string, (held: Addressed) => Addressed][] = [
      ['taken away', drop],
      ['changed for one without an address', (held) => choose(held, credential('bare', 'soniox', null))],
      ['changed for one of another provider', (held) => choose(held, credential('other', 'anthropic', 'https://other.example/'))],
      ['changed for one of no provider', (held) => choose(held, credential('loose', null, null))],
    ];

    it.each(GONE)('leaves the address of the provider when it is %s', (_, go) => {
      const after = go(choose(provide(holding(), 'soniox'), credential('eu', 'soniox', 'https://api.eu.soniox.com/')));
      expect(at(after)).toBe('https://api.soniox.com/');
      expect(after.filled).toEqual({ address: 'https://api.soniox.com/', from: 'provider' });
    });

    it.each(GONE)('leaves none where the provider has none when it is %s, nor what came with it', (_, go) => {
      const with_ = choose(provide(holding(), 'bedrock'), EAST);
      expect(paramOf(with_, 'region')).toBe('us-east-1');
      const after = go(with_);
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'region')).toBeUndefined();
      expect(after.filled).toBeUndefined();
    });

    it.each(GONE)('leaves what was written by hand when it is %s', (_, go) => {
      const after = go(write(choose(provide(holding(), 'soniox'), credential('eu', 'soniox', 'https://api.eu.soniox.com/')), 'https://proxy.example'));
      expect(at(after)).toBe('https://proxy.example');
      expect(after.offered).toBeUndefined();
    });

    it('stays while another is typed or read, but is not said to be of the one that was there', () => {
      const typed = change(choose(provide(holding(), 'bedrock'), EAST), 'credential_id', 'wes');
      expect(at(typed)).toBe(EAST.base_url);
      expect(typed.filled).toEqual({ address: EAST.base_url, from: 'credential', params: ['region'] });
      expect(set(typed, 'region', 'eu-west-1').offered).toBeUndefined();
      // It is still what the form filled in.
      expect(at(choose(typed, WEST))).toBe(WEST.base_url);
      expect(at(drop(typed))).toBe('');
    });
  });

  describe('D4: another provider', () => {
    it.each<[string, Addressed]>([
      ['none', holding({ provider: 'bedrock' })],
      ['the one of the provider before', provide(holding(), 'openai')],
      ['the one of a credential', choose(provide(holding(), 'azure_ai'), CONTOSO)],
      ['one of its own that came with a credential', choose(provide(holding(), 'azure_ai'), credential('own', 'azure_ai', 'https://own.example/'))],
      ['the one of a parameter', set(provide(holding(), 'bedrock'), 'region', 'us-east-1')],
      ['an official one that was chosen', write(provide(holding(), 'azure_ai'), 'https://contoso.services.ai.azure.com')],
      ['an official one with a part to fill in', write(provide(holding(), 'azure_ai'), FOUNDRY)],
      ['the one a deployment had, as the gateway writes it', holding({ provider: 'openai', endpoint: addressOf('https://API.openai.com/v1/') })],
    ])('brings its own in place of %s', (_, before) => {
      const after = provide(before, 'anthropic');
      expect(at(after)).toBe('https://api.anthropic.com');
      expect(after.filled).toEqual({ address: 'https://api.anthropic.com', from: 'provider' });
      expect(after.offered).toBeUndefined();
      const none = provide(before, 'openai_like');
      expect(none.values['endpoint']).toBe('');
      expect(none.filled).toBeUndefined();
    });

    it('leaves what was written by hand', () => {
      const after = provide(write(provide(holding(), 'openai'), 'https://proxy.example/v1'), 'anthropic');
      expect(at(after)).toBe('https://proxy.example/v1');
      expect(after.filled).toBeUndefined();
    });

    it('leaves an official one that is one of its own too: the same provider was chosen again', () => {
      const stored = holding({ provider: 'azure_ai', endpoint: addressOf('https://contoso.services.ai.azure.com/') });
      expect(at(provide(provide(stored, ''), 'azure_ai'))).toBe('https://contoso.services.ai.azure.com/');
      const regional = write(provide(holding(), 'vertex_ai'), 'https://us-central1-aiplatform.googleapis.com');
      expect(at(provide(regional, 'vertex_ai_agent_engine'))).toBe('https://us-central1-aiplatform.googleapis.com');
    });

    it('comes with the provider that is chosen again, where it was named before the providers were known', () => {
      const values = { provider: 'anthropic' };
      const named = addressed(FIELDS, { name: 'provider', type: 'provider' }, {}, holding(values));
      expect(named.values).toEqual(values);
      const after = provide(named, 'anthropic');
      expect(at(after)).toBe('https://api.anthropic.com');
      expect(after.filled).toEqual({ address: 'https://api.anthropic.com', from: 'provider' });
    });

    it.each<[string, Addressed]>([
      ['was written by hand', write(provide(holding(), 'azure_ai'), 'https://proxy.example')],
      ['came with its credential', choose(provide(holding(), 'azure_ai'), CONTOSO)],
      ['was taken away beside the one of its credential', write(choose(provide(holding(), 'azure_ai'), CONTOSO), '')],
      ['a deployment had', holding({ provider: 'azure_ai', endpoint: addressOf('https://contoso.services.ai.azure.com/') })],
      ['is a service of the cluster', holding({ provider: 'azure_ai', endpoint: SERVICE })],
    ])('stays as it is where it %s and the same provider is chosen again', (_, before) => {
      expect(provide(before, 'azure_ai')).toEqual(before);
    });

    it('takes along no address of a credential, though the next one has the same', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const after = provideWith(choose(provide(holding(), 'vertex_ai'), of), 'vertex_ai_agent_engine', of);
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'location')).toBeUndefined();
    });

    it('is nothing while it is typed', () => {
      const before = choose(provide(holding(), 'azure_ai'), CONTOSO);
      const after = provideWith(before, 'azu', CONTOSO);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.filled).toEqual(before.filled);
      expect(at(provideWith(after, 'azure_ai', CONTOSO))).toBe(CONTOSO.base_url);
    });

    it('is offered the address of its credential where another was written by hand', () => {
      const before = write(choose(holding(), CONTOSO), 'https://proxy.example');
      expect(before.offered).toBeUndefined();
      const after = provideWith(before, 'azure_ai', CONTOSO);
      expect(at(after)).toBe('https://proxy.example');
      expect(after.offered).toEqual(offer('contoso', CONTOSO.base_url));
      expect(provideWith(after, 'openai', CONTOSO).offered).toBeUndefined();
    });

    it.each<[string, Addressed]>([
      ['a deployment had', holding({ provider: 'openai', endpoint: addressOf('https://api.openai.com/v1'), credential_id: PROXY.id })],
      ['was written by hand', write(provide(change(holding(), 'credential_id', PROXY.id), 'azure_ai'), 'https://api.openai.com/v1')],
    ])('is not changed where it is the one %s, and that of the provider that is chosen', (_, before) => {
      const after = provideWith(provide(before, ''), 'openai', PROXY);
      expect(at(after)).toBe('https://api.openai.com/v1');
      expect(after.offered).toEqual(offer('proxy', PROXY.base_url));
      // It is given up for another provider all the same.
      expect(at(provide(after, 'anthropic'))).toBe('https://api.anthropic.com');
    });

    it('goes with the credential where the form filled in the address of the provider that is chosen again', () => {
      const before = provide(change(provide(holding(), 'openai'), 'credential_id', PROXY.id), '');
      expect(at(provideWith(before, 'openai', PROXY))).toBe(PROXY.base_url);
    });

    it('keeps a region that was typed, and makes no address of another vendor of it', () => {
      const before = set(provide(holding(), 'bedrock'), 'region', 'eu-west-1');
      const after = provide(before, 'azure_speech');
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'region')).toBe('eu-west-1');
    });
  });

  describe('D5: a service of the cluster', () => {
    const inside = change(change(holding(), 'provider', 'bedrock'), 'endpoint', SERVICE);

    it('stays as it is, whatever else changes', () => {
      for (const after of [choose(inside, EAST), provide(inside, 'openai'), set(inside, 'region', 'us-east-1'), drop(choose(inside, EAST))]) {
        expect(after.values['endpoint']).toBe(SERVICE);
        expect(after.filled).toBeUndefined();
        expect(after.offered).toBeUndefined();
      }
      expect(paramOf(choose(inside, EAST), 'region')).toBeUndefined();
    });

    it('gives way to the address of the provider, and that one to the address of the credential', () => {
      const eu = credential('eu', 'soniox', 'https://api.eu.soniox.com/');
      const there = change(choose(provide(holding(), 'soniox'), eu), 'endpoint', SERVICE);
      expect(there.filled).toBeUndefined();
      const back = write(there, 'https://api.soniox.com/');
      expect(at(back)).toBe('https://api.soniox.com/');
      expect(back.filled).toEqual({ address: 'https://api.soniox.com/', from: 'provider' });
      expect(back.offered).toBeUndefined();
      const after = carried(FIELDS, back, eu, PROVIDERS);
      expect(at(after)).toBe(eu.base_url);
      expect(after.filled).toEqual(from('eu', eu.base_url));
      // One without an address leaves the one of the provider.
      const none = carried(FIELDS, back, credential('bare', 'soniox', null), PROVIDERS);
      expect(at(none)).toBe('https://api.soniox.com/');
      expect(none.offered).toBeUndefined();
    });

    it('gives way to an address in the region that is there, and the one of the credential is offered', () => {
      const back = write(change(set(inside, 'region', 'eu-west-1'), 'credential_id', EAST.id), '');
      const after = carried(FIELDS, back, EAST, PROVIDERS);
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.offered).toEqual(offer('east', EAST.base_url));
    });

    it('leaves nothing offered behind', () => {
      const offered = choose(write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO);
      expect(change(offered, 'endpoint', SERVICE).offered).toBeUndefined();
    });
  });

  describe('D7: a parameter has a part of it', () => {
    it('is filled in with it where it is empty, and goes with the credential to the next one', () => {
      const first = choose(provide(holding(), 'bedrock'), EAST);
      expect(at(first)).toBe(EAST.base_url);
      expect(paramOf(first, 'region')).toBe('us-east-1');
      expect(first.filled).toEqual(from('east', EAST.base_url, 'region'));
      const next = choose(first, WEST);
      expect(at(next)).toBe(WEST.base_url);
      expect(paramOf(next, 'region')).toBe('us-west-2');
      expect(next.offered).toBeUndefined();
      // The region of the deployment itself says nothing of the address.
      expect(next.values['region']).toBeUndefined();
    });

    it('wins where it is filled in, and the address of the credential is offered', () => {
      const after = choose(set(provide(holding(), 'bedrock'), 'region', 'eu-west-1'), EAST);
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(paramOf(after, 'region')).toBe('eu-west-1');
      expect(after.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
      expect(after.offered).toEqual(offer('east', EAST.base_url));
      expect(at(drop(after))).toBe(bedrock('eu-west-1'));
      expect(at(choose(after, WEST))).toBe(bedrock('eu-west-1'));

      const taken = accepted(FIELDS, after, PROVIDERS);
      expect(at(taken)).toBe(EAST.base_url);
      expect(paramOf(taken, 'region')).toBe('us-east-1');
    });

    it('stays where the credential has the same: both are named', () => {
      const typed = set(provide(holding(), 'bedrock'), 'region', 'us-east-1');
      const after = choose(typed, EAST);
      expect(sameAddress(at(after), bedrock('us-east-1'))).toBe(true);
      expect(after.filled).toMatchObject({ from: 'parameter', name: 'east' });
      expect(after.offered).toBeUndefined();
      // What was typed is not taken away with the credential.
      const gone = drop(after);
      expect(sameAddress(at(gone), bedrock('us-east-1'))).toBe(true);
      expect(paramOf(gone, 'region')).toBe('us-east-1');
      expect(gone.filled).not.toHaveProperty('name');
      expect(at(choose(after, WEST))).toBe(bedrock('us-east-1'));
    });

    it('is not looked at where the credential has an address of its own', () => {
      const empty = choose(provide(holding(), 'bedrock'), PRIVATE);
      expect(at(empty)).toBe(PRIVATE.base_url);
      expect(paramOf(empty, 'region')).toBeUndefined();
      const typed = choose(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), PRIVATE);
      expect(at(typed)).toBe(PRIVATE.base_url);
      expect(paramOf(typed, 'region')).toBe('us-east-1');
      expect(typed.offered).toBeUndefined();
    });

    it.each<[string, Addressed]>([
      ['typed before', set(provide(holding(), 'bedrock'), 'region', 'us-east-1')],
      ['there', holding({ provider: 'bedrock', endpoint: addressOf(VPC), params: '{"provider":{"region":"us-east-1"}}' })],
    ])('stays when the reader leaves an address that was taken, where it was %s', (_, before) => {
      const taken = accepted(FIELDS, choose(write(before, 'https://hand.example'), EAST), PROVIDERS);
      expect(taken.filled).toEqual(from('east', EAST.base_url));
      for (const after of [drop(taken), provide(taken, 'openai'), choose(taken, credential('bare', 'bedrock', null))]) {
        expect(paramOf(after, 'region')).toBe('us-east-1');
        expect(at(after)).not.toBe(EAST.base_url);
      }
      const next = choose(taken, WEST);
      expect(at(next)).toBe(bedrock('us-east-1'));
      expect(next.offered).toEqual(offer('west', WEST.base_url));
    });

    it('goes with an address that was taken where that one brought it', () => {
      for (const region of ['', 'eu-west-1']) {
        const taken = accepted(FIELDS, choose(write(set(provide(holding(), 'bedrock'), 'region', region), VPC), EAST), PROVIDERS);
        expect(paramOf(taken, 'region')).toBe('us-east-1');
        expect(paramOf(drop(taken), 'region')).toBeUndefined();
        expect(at(choose(taken, WEST))).toBe(WEST.base_url);
      }
    });

    it.each([
      ['https://aiplatform.googleapis.com/', 'global'],
      ['https://aiplatform.eu.rep.googleapis.com/', 'eu'],
      ['https://us-central1-aiplatform.googleapis.com/', 'us-central1'],
    ])('is %s for %s of Vertex, and the other way round', (address, location) => {
      const of = credential('g', 'vertex_ai', address);
      const empty = choose(set(provide(holding(), 'vertex_ai'), 'project', 'p-1'), of);
      expect(at(empty)).toBe(address);
      expect(paramsIn(empty.values['params'] ?? '')).toEqual({ project: 'p-1', location });
      const typed = choose(set(provide(holding(), 'vertex_ai'), 'location', 'asia-east1'), of);
      expect(at(typed)).toBe('https://asia-east1-aiplatform.googleapis.com');
      expect(typed.offered).toEqual(offer('g', address));
    });

    it('is no name of a multi-region in the address of a region', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const after = choose(set(provide(holding(), 'vertex_ai'), 'location', 'us'), of);
      expect(at(after)).toBe('https://aiplatform.us.rep.googleapis.com');
    });
  });

  describe('D8: a parameter with a part of it changes', () => {
    it('follows each time, until another address is written by hand', () => {
      const first = set(provide(holding(), 'bedrock'), 'region', 'eu-west-1');
      expect(at(first)).toBe(bedrock('eu-west-1'));
      expect(first.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
      const second = set(first, 'region', 'us-east-1');
      expect(at(second)).toBe(bedrock('us-east-1'));
      const written = write(second, VPC);
      expect(at(set(written, 'region', 'eu-west-1'))).toBe(VPC);
    });

    it.each<[string, Addressed]>([
      ['written by hand', write(provide(holding(), 'bedrock'), bedrock('us-east-1'))],
      ['the one a deployment had', holding({ provider: 'bedrock', endpoint: addressOf(`${bedrock('us-east-1')}/`), params: '{"provider":{"region":"us-east-1"}}' })],
      ['the one of a credential', choose(provide(holding(), 'bedrock'), EAST)],
      ['chosen before there was a region', write(provide(holding(), 'bedrock'), 'https://bedrock-runtime.{region}.amazonaws.com')],
    ])('follows where the address was %s', (_, before) => {
      const after = set(before, 'region', 'eu-west-1');
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
    });

    it('stays the one that was written or chosen where the parameter says the same', () => {
      const chosen = write(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), 'https://bedrock-runtime.{region}.amazonaws.com');
      const again = set(set(chosen, 'region', ''), 'region', 'us-east-1');
      expect(at(again)).toBe(bedrock('us-east-1'));
      const after = choose(again, PRIVATE);
      expect(at(after)).toBe(bedrock('us-east-1'));
      expect(after.offered).toEqual(offer('private', PRIVATE.base_url));
    });

    it('has the address of the credential offered, until it is that again', () => {
      const moved = set(choose(provide(holding(), 'bedrock'), EAST), 'region', 'eu-west-1');
      expect(moved.offered).toEqual(offer('east', EAST.base_url));
      const back = set(moved, 'region', 'us-east-1');
      expect(back.offered).toBeUndefined();
      expect(back.filled).toEqual({ address: bedrock('us-east-1'), from: 'parameter', name: 'east' });
      // What is typed is of the reader now: another credential does not change it.
      const next = choose(moved, WEST);
      expect(at(next)).toBe(bedrock('eu-west-1'));
      expect(paramOf(next, 'region')).toBe('eu-west-1');
      expect(next.offered).toEqual(offer('west', WEST.base_url));
    });

    it.each([
      ['emptied', ''],
      ['written over', bedrock('us-west-2')],
    ])('has the address of the credential offered too after that one was %s', (_, written) => {
      const before = write(choose(provide(holding(), 'bedrock'), EAST), written);
      expect(before.offered).toBeUndefined();
      const after = set(before, 'region', 'eu-west-1');
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.offered).toEqual(offer('east', EAST.base_url));
      // Of a credential or a provider that is gone nothing is said.
      expect(set(drop(before), 'region', 'eu-west-1').offered).toBeUndefined();
      expect(set(provide(provide(before, 'openai'), 'bedrock'), 'region', 'eu-west-1').offered).toBeUndefined();
    });

    it('has no address offered of a credential for the provider that was there before', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const written = write(choose(provide(holding(), 'vertex_ai'), of), 'https://aiplatform.eu.rep.googleapis.com');
      const after = provide(written, 'vertex_ai_agent_engine');
      expect(at(after)).toBe('https://aiplatform.eu.rep.googleapis.com');
      expect(set(after, 'location', 'us').offered).toBeUndefined();
      expect(set(written, 'location', 'us').offered).toEqual(offer('g', of.base_url));
    });

    it.each([
      ['global', 'https://aiplatform.googleapis.com'],
      ['eu', 'https://aiplatform.eu.rep.googleapis.com'],
      ['us', 'https://aiplatform.us.rep.googleapis.com'],
      ['US', 'https://aiplatform.us.rep.googleapis.com'],
      ['us-central1', 'https://us-central1-aiplatform.googleapis.com'],
    ])('has %s at %s', (location, address) => {
      expect(at(set(provide(holding(), 'vertex_ai'), 'location', location))).toBe(address);
      // From whichever address, and letter by letter.
      let typed = set(provide(holding(), 'vertex_ai'), 'location', 'asia-east1');
      for (let end = 1; end <= location.length; end += 1) {
        typed = set(typed, 'location', location.slice(0, end));
        // Vertex has no such host: these three are called at another one, also where they are the start of a region.
        expect(at(typed)).not.toMatch(/\/\/(global|us|eu)-aiplatform/i);
      }
      expect(at(typed)).toBe(address);
      expect(at(set(write(provide(holding(), 'vertex_ai'), 'https://aiplatform.eu.rep.googleapis.com'), 'location', location))).toBe(address);
    });

    it('is part of the official address that is chosen after it, and no other parameter is', () => {
      const typed = write(set(provide(holding(), 'mantle'), 'region', 'us-east-1'), 'https://bedrock-mantle.{region}.api.aws/openai/v1');
      expect(at(typed)).toBe('https://bedrock-mantle.us-east-1.api.aws/openai/v1');
      expect(at(set(typed, 'region', 'eu-west-1'))).toBe('https://bedrock-mantle.eu-west-1.api.aws/openai/v1');
      const us = set(provide(holding(), 'vertex_ai'), 'location', 'us');
      expect(at(write(us, 'https://{location}-aiplatform.googleapis.com'))).toBe('https://aiplatform.us.rep.googleapis.com');
      expect(at(write(provide(holding(), 'azure_ai'), FOUNDRY))).toBe(FOUNDRY);
    });

    it('leaves its name where it is taken away or cannot be a part, and only in an address it made', () => {
      const typed = set(provide(holding(), 'bedrock'), 'region', 'us-east-1');
      for (const value of ['', 'us east', 'us/east']) {
        const after = set(typed, 'region', value);
        expect(at(after)).toBe('https://bedrock-runtime.{region}.amazonaws.com');
        expect(at(set(after, 'region', 'eu-west-1'))).toBe(bedrock('eu-west-1'));
      }
      const stored = holding({ provider: 'bedrock', endpoint: addressOf(bedrock('us-east-1')), params: '{"provider":{"region":"us-east-1"}}' });
      expect(at(set(stored, 'region', ''))).toBe(bedrock('us-east-1'));
      const from_ = choose(provide(holding(), 'bedrock'), EAST);
      expect(at(set(from_, 'region', ''))).toBe(EAST.base_url);
      expect(set(from_, 'region', '').filled).toEqual(from('east', EAST.base_url, 'region'));
    });

    it('leaves the address alone when it is another parameter, or the region of the deployment', () => {
      const before = write(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), bedrock('us-west-2'));
      expect(at(set(before, 'guardrail_id', 'g-1'))).toBe(bedrock('us-west-2'));
      expect(at(change(before, 'region', 'eu-west-1'))).toBe(bedrock('us-west-2'));
      const other = write(provide(holding(), 'openai'), 'https://proxy.example');
      expect(at(set(other, 'region', 'us-east-1'))).toBe('https://proxy.example');
    });
  });

  describe('D6: what the reader changes', () => {
    const stored = holding({ provider: 'bedrock', endpoint: addressOf(bedrock('us-east-1')), credential_id: EAST.id });

    it('asks a credential for its address when that is another provider or credential', () => {
      expect(provide(stored, 'openai').asks).toBe(true);
      expect(change(stored, 'credential_id', WEST.id).asks).toBe(true);
      expect(set(provide(stored, 'openai'), 'guardrail_id', 'g-1').asks).toBe(true);
    });

    it('does nothing when the same is chosen again', () => {
      const offered = choose(write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO);
      expect(change(offered, 'credential_id', CONTOSO.id)).toEqual(offered);
      const filled = choose(provide(holding(), 'azure_ai'), CONTOSO);
      expect(change(filled, 'credential_id', CONTOSO.id)).toEqual(filled);
      expect(provide(filled, 'azure_ai')).toEqual(filled);
      expect(change(stored, 'credential_id', EAST.id)).toEqual(stored);
    });

    it('does not when it is anything else', () => {
      expect(set(stored, 'region', 'eu-west-1').asks).toBe(false);
      expect(write(stored, VPC).asks).toBe(false);
      expect(change(stored, 'region', 'eu-west-1').asks).toBe(false);
    });

    it('asks for it when the address is a URL again after a service of the cluster, and not before', () => {
      const chosen = choose(change(stored, 'endpoint', SERVICE), WEST);
      expect(chosen.asks).toBe(false);
      expect(write(chosen, '').asks).toBe(true);
      const there = change(choose(provide(holding(), 'bedrock'), EAST), 'endpoint', SERVICE);
      expect(there.asks).toBe(false);
      expect(write(there, '').asks).toBe(true);
      expect(write(holding({ provider: 'openai', endpoint: SERVICE, credential_id: PROXY.id }), 'https://api.openai.com/v1').asks).toBe(true);
    });
  });

  describe('after it was written as JSON', () => {
    const made = choose(provide(holding(), 'azure_ai'), CONTOSO);
    const json = (rest: Record<string, string>) => rewritten(FIELDS, made, { ...made.values, ...rest });

    it('is still the one the form filled in while the JSON says the same of it', () => {
      const zone = addressOf(CONTOSO.base_url ?? '', { zone: 'z-1' });
      for (const rest of [{}, { region: 'eu-west-1' }, { endpoint: zone }, { params: '{"max_call_seconds":60}' }]) {
        expect(json(rest)).toEqual({ ...made, values: { ...made.values, ...rest } });
      }
      expect(at(choose(json({ region: 'eu-west-1' }), FABRIKAM))).toBe(FABRIKAM.base_url);
    });

    it.each<[string, Record<string, string>]>([
      ['address', { endpoint: addressOf('https://proxy.example') }],
      ['type of address', { endpoint: JSON.stringify({ kind: 'k8s_service', base_url: CONTOSO.base_url }) }],
      ['provider', { provider: 'openai' }],
      ['credential', { credential_id: FABRIKAM.id }],
      ['parameter', { params: withParam('', 'region', 'eu-west-1') }],
    ])('is the one of the reader once the JSON has another %s', (_what, rest) => {
      expect(json(rest)).toEqual(untouched({ ...made.values, ...rest }));
    });

    it('is filled in where there is none once its credential or its provider is chosen again', () => {
      const left = json({ endpoint: '' });
      expect(left.asks).toBe(false);
      for (const name of ['credential_id', 'provider']) {
        const again = change(left, name, left.values[name] ?? '');
        expect(again.asks).toBe(true);
        expect(at(carried(FIELDS, again, CONTOSO, PROVIDERS))).toBe(CONTOSO.base_url);
      }
      // Where there is one, or a service, what is chosen again changes nothing.
      for (const endpoint of [addressOf('https://proxy.example'), SERVICE]) {
        const there = json({ endpoint });
        expect(change(there, 'credential_id', CONTOSO.id)).toEqual(there);
      }
    });

    it('stays where a service of the cluster was written with it', () => {
      const back = write(json({ endpoint: SERVICE }), 'https://proxy.example');
      expect(back.filled).toBeUndefined();
      const after = carried(FIELDS, back, CONTOSO, PROVIDERS);
      expect(at(after)).toBe('https://proxy.example');
      expect(after.offered).toEqual(offer('contoso', CONTOSO.base_url));
    });
  });

  describe('after it was saved', () => {
    const sent = choose(provide(holding(), 'azure_ai'), CONTOSO);

    it('is the one of the deployment, whatever else was typed since', () => {
      for (const held of [sent, change(sent, 'region', 'eu-west-1')]) {
        const after = settled(FIELDS, held, sent.values);
        expect(after).toEqual(untouched(held.values));
        const next = choose(after, FABRIKAM);
        expect(at(next)).toBe(CONTOSO.base_url);
        expect(next.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
      }
    });

    it('is still told apart from the one of a credential that was chosen since', () => {
      const before = settled(FIELDS, change(sent, 'credential_id', FABRIKAM.id), sent.values);
      expect(before.asks).toBe(true);
      const after = carried(FIELDS, before, FABRIKAM, PROVIDERS);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
      const written = write(sent, 'https://proxy.example');
      const offered = choose(written, FABRIKAM);
      expect(settled(FIELDS, offered, written.values).offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
    });

    it('is what it was where it is another by now', () => {
      const held = choose(sent, FABRIKAM);
      expect(settled(FIELDS, held, sent.values)).toEqual(held);
    });
  });

  describe('with a part that is no parameter too', () => {
    const open = 'https://{bucket}.s3.{region}.amazonaws.com';
    const bucket = (...params: string[]) => [named('bucket', provider(region('regional', open)), { deployment_fields: params.map(param) })];
    const entered = (fields: readonly Field[], values: Record<string, string>, providers: readonly Provider[]) => {
      const endpoint = fields.find(({ type }) => type === 'endpoint');
      if (endpoint === undefined) throw new Error('no field');
      return at(addressed(fields, endpoint, { provider: 'bucket' }, holding({ provider: 'bucket', ...values }), providers));
    };

    it('leaves that part as it is', () => {
      const params = '{"provider":{"region":"eu-west-1"}}';
      expect(entered(FIELDS, { params, endpoint: addressOf(open) }, bucket('region'))).toBe('https://{bucket}.s3.eu-west-1.amazonaws.com');
      expect(entered(FIELDS, { params, endpoint: addressOf('https://b.s3.{region}.amazonaws.com') }, bucket('region'))).toBe('https://b.s3.eu-west-1.amazonaws.com');
    });

    it('has every part filled in by hand in a form without the parameters', () => {
      const fields = FIELDS.filter(({ type }) => type !== 'provider_params');
      const half = 'https://b.s3.{region}.amazonaws.com';
      expect(entered(fields, { endpoint: addressOf(half) }, bucket('bucket', 'region'))).toBe(half);
    });
  });

  it('is of no concern to a form without one', () => {
    const fields = FIELDS.filter(({ type }) => type !== 'endpoint');
    const held = holding({ provider: 'openai', credential_id: EAST.id });
    const [credentialField] = fields.filter(({ name }) => name === 'credential_id');
    if (credentialField === undefined) throw new Error('no field');
    expect(addressed(fields, credentialField, {}, held, PROVIDERS)).toEqual(held);
    expect(carried(fields, held, EAST, PROVIDERS)).toEqual(held);
  });
});
