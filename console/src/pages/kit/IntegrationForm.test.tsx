import { readFileSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';

import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import { runtime } from '../../api/request';
import { renderApp, strictI18n } from '../../test/harness';
import { integrationBody, takeIntegration } from './IntegrationForm';
import type { Draft, Kind } from './IntegrationForm';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const CREDENTIAL = '01ARZ3NDEKTSV4RRFFQ69G5FA3';
const PATH = '/admin/v1/integrations';

/** Every kind of destination with the schema that the gateway gives out for it. */
const SCHEMAS = resolve('../crates/infra-integrations-core/schemas');
const KINDS = readdirSync(SCHEMAS).map((file) => ({
  id: file.replace('.schema.json', ''),
  schema: JSON.parse(readFileSync(`${SCHEMAS}/${file}`, 'utf8')) as Kind['schema'],
})) as Kind[];

const BLANK: Draft = { kind: '', name: '', scope: 'global', scopeId: '', credential: '', values: {} };

describe('the request of a destination', () => {
  const VALUES: Readonly<Record<string, unknown>> = {
    string: 'a, b',
    integer: 7,
    number: 0.5,
    boolean: false,
    array: ['usage', 'usage failed'],
    object: { 'x-team': 'a, b' },
  };

  it.each(KINDS)('of the kind $id comes out of the form as it went in', (kind) => {
    const config = Object.fromEntries(
      Object.entries(kind.schema?.properties ?? {}).map(([name, { type, enum: options }]) => [name, options?.at(-1) ?? VALUES[type ?? '']]),
    );
    const doc = { scope: { type: 'team', team_id: TEAM }, kind: kind.id, name: ' main ', config, credential_id: CREDENTIAL };
    const taken = takeIntegration(doc, KINDS);
    expect(taken).toMatchObject({ kept: {}, draft: { kind: kind.id, name: ' main ', scope: 'team', scopeId: TEAM, credential: CREDENTIAL } });
    expect(integrationBody((taken as { draft: Draft }).draft, KINDS)).toEqual(doc);
  });

  it('has what is filled in, and says nothing of what is not', () => {
    expect(integrationBody(BLANK, KINDS)).toEqual({ scope: { type: 'global' } });
    expect(integrationBody({ ...BLANK, values: { endpoint: 'https://a.test' } }, KINDS)).toEqual({ scope: { type: 'global' } });
    expect(integrationBody({ ...BLANK, kind: 'generic_api', scope: 'org', credential: ' ' }, KINDS)).toEqual({
      scope: { type: 'org' },
      kind: 'generic_api',
      config: {},
    });
    expect(integrationBody({ ...BLANK, scope: 'org', scopeId: ` ${ORG} `, credential: ` ${CREDENTIAL} ` }, KINDS)).toEqual({
      scope: { type: 'org', org_id: ORG },
      credential_id: CREDENTIAL,
    });
  });

  it('keeps what no control of the form would send again', () => {
    const doc = { kind: 's3_v2', enabled: false, content: null, name: '  ', credential_id: '', config: { bucket: 'a', region: ' ', sse: null, x: [1] } };
    expect(takeIntegration(doc, KINDS)).toEqual({
      draft: { ...BLANK, kind: 's3_v2', values: { bucket: 'a' } },
      kept: { enabled: false, content: null, name: '  ', credential_id: '', config: { region: ' ', sse: null, x: [1] } },
    });
    expect(takeIntegration({ kind: 'generic_api', config: { event_kinds: [] } }, KINDS)).toMatchObject({ kept: { config: { event_kinds: [] } } });
    for (const org_id of ['', ' ', null]) {
      expect(takeIntegration({ scope: { type: 'org', org_id } }, KINDS)).toEqual({ draft: { ...BLANK, scope: 'org' }, kept: { scope: { org_id } } });
    }
    // Without a kind there is nothing to show of what one is set up with.
    expect(takeIntegration({ config: { bucket: 5 } }, KINDS)).toEqual({ draft: BLANK, kept: { config: { bucket: 5 } } });
  });

  it.each<[doc: Record<string, unknown>, path: string, expected: string]>([
    [{ name: 5 }, 'name', 'text'],
    [{ kind: 'nothing' }, 'kind', 'offered'],
    // The form has one name for each kind.
    [{ kind: 'custom_callback_api' }, 'kind', 'offered'],
    [{ credential_id: ` ${CREDENTIAL}` }, 'credential_id', 'trimmed'],
    [{ scope: 'global' }, 'scope', 'object'],
    [{ scope: {} }, 'scope.type', 'offered'],
    [{ scope: { type: 'user', user_id: ORG } }, 'scope.type', 'offered'],
    [{ scope: { type: 'global', org_id: ORG } }, 'scope.org_id', 'absent'],
    [{ scope: { type: 'org', org_id: ORG, x: 1 } }, 'scope.x', 'absent'],
    [{ scope: { type: 'org', org_id: 5 } }, 'scope.org_id', 'text'],
    [{ scope: { type: 'org', org_id: `${ORG} ` } }, 'scope.org_id', 'trimmed'],
    [{ config: [] }, 'config', 'object'],
    [{ kind: 's3_v2', config: 'a' }, 'config', 'object'],
    [{ kind: 's3_v2', config: { bucket: 5 } }, 'config.bucket', 'text'],
    [{ kind: 's3_v2', config: { put_concurrency: '5' } }, 'config.put_concurrency', 'number'],
    [{ kind: 's3_v2', config: { hour_partition: 'true' } }, 'config.hour_partition', 'bool'],
    [{ kind: 'generic_api', config: { event_kinds: 'usage' } }, 'config.event_kinds', 'list'],
    [{ kind: 'generic_api', config: { event_kinds: ['usage', 'a,b'] } }, 'config.event_kinds.1', 'entry'],
    [{ kind: 'generic_api', config: { event_kinds: [' usage'] } }, 'config.event_kinds.0', 'entry'],
    [{ kind: 'generic_api', config: { event_kinds: ['usage', ''] } }, 'config.event_kinds.1', 'entry'],
  ])('%j cannot be shown for what is at %s', (doc, path, expected) => {
    expect(takeIntegration(doc, KINDS)).toEqual({ path, expected });
  });
});

describe('a destination as a form and as JSON', () => {
  const live = runtime.fetch;
  let caller: Me;
  /** The bodies that were sent, as they were. */
  let sent: string[];
  /** What the gateway says to the next one. */
  let reply: () => Response | Promise<Response>;

  const json = (body: unknown, status = 200) =>
    new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
  const refused = (field: string) => json({ error: { code: 'invalid_field', message: 'the value is not valid', field } }, 422);

  beforeEach(async () => {
    await strictI18n();
    sent = [];
    reply = () => json({ id: 'one' }, 201);
    caller = {
      caller: 'session',
      user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA9',
      grants: [{ role: 'platform_admin', scope: { type: 'platform' } }],
      orgs: [ORG],
      teams: [TEAM],
      navigation: { nav_visibility: [], page_access: [] },
      permissions: ['integrations:read', 'integrations:write', 'credentials:read', 'teams:read', 'organizations:read'],
    };
    runtime.fetch = async (input, init) => {
      const { pathname } = new URL(String(input), 'http://gateway.test');
      if (pathname === '/admin/v1/me') return json(caller);
      if (pathname === '/ui/v1/config') {
        return json({
          brand: { theme: null, banner: null, logo_url: null, favicon_url: null },
          features: {},
          login: { local: true },
          bootstrap: { initialized: true },
          public_catalog: false,
          data_plane_base_url: 'http://gateway.test',
          default_language: 'en',
        });
      }
      if (pathname === '/admin/v1/integration-kinds') return json({ data: KINDS });
      if (pathname === PATH && init?.method === 'POST') {
        sent.push(String(init.body));
        return reply();
      }
      return json({ items: [], next_cursor: null });
    };
  });

  afterEach(() => {
    cleanup();
    runtime.fetch = live;
  });

  type Form = ReturnType<typeof within>;

  async function open(): Promise<Form> {
    renderApp('/logging-and-alerts');
    return within(await screen.findByRole('form', { name: 'Create' }));
  }
  const view = (form: Form, name: 'Form' | 'JSON') => form.getByRole('button', { name });
  const see = (form: Form, name: 'Form' | 'JSON') => userEvent.click(view(form, name));
  const isOn = (form: Form, name: 'Form' | 'JSON') => expect(view(form, name)).toHaveAttribute('aria-pressed', 'true');
  const editor = (form: Form) => form.getByLabelText('Request (JSON)') as HTMLTextAreaElement;
  const write = (form: Form, value: unknown) =>
    fireEvent.change(editor(form), { target: { value: typeof value === 'string' ? value : JSON.stringify(value) } });
  const written = (form: Form) => JSON.parse(editor(form).value) as unknown;
  async function put(form: Form, value: unknown) {
    await see(form, 'JSON');
    write(form, value);
    await see(form, 'Form');
  }
  const button = (form: Form) => form.getByRole('button', { name: 'Create' });
  const send = (form: Form) => userEvent.click(button(form));
  /** Sends it whatever its button says: one that is drawn as disabled is not all that holds it back. */
  const sendAtOnce = () => fireEvent.submit(screen.getByRole('form', { name: 'Create' }));
  /** Sends it twice before anything is drawn again: the second time its button still says that it can be. */
  const sendTwice = () =>
    act(() => {
      sendAtOnce();
      expect(screen.getByRole('button', { name: 'Create' })).toBeEnabled();
      sendAtOnce();
    });
  const fill = (form: Form, name: string, value: string) => fireEvent.change(form.getByLabelText(name), { target: { value } });
  const choose = (form: Form, name: string, value: string) => userEvent.selectOptions(form.getByLabelText(name), value);
  const listed = () => [...document.querySelectorAll('.json-only li')].map((item) => item.textContent);
  const bodies = () => sent.map((body) => JSON.parse(body) as unknown);
  /** Holds back what the gateway says to the next one, until what it returns is called. */
  function holdBack() {
    let release: (answered: Response) => void = () => undefined;
    const answered = new Promise<Response>((done) => (release = done));
    reply = () => answered;
    return (response: Response) => act(async () => release(response));
  }

  const MAIN = { scope: { type: 'global' }, kind: 'generic_api', name: 'main', config: { endpoint: 'https://a.test' } };

  it('is sent as ever while it was never JSON', async () => {
    const form = await open();
    const button = form.getByRole('button', { name: 'Create' });
    expect(button).toBeEnabled();
    // Nothing can be made of no kind.
    await send(form);
    expect(sent).toEqual([]);

    await choose(form, 'Kind', 's3_v2');
    fill(form, 'bucket', 'a');
    await choose(form, 'Kind', 'generic_api');
    fill(form, 'endpoint', 'https://a.test');
    fill(form, 'event_kinds', 'usage, , usage_failed');
    fill(form, 'headers', '{"a": "b"}');
    await choose(form, 'Scope type', 'team');
    fill(form, 'Team', TEAM);
    fill(form, 'Credential (optional)', CREDENTIAL);
    await send(form);
    const config = '"config":{"endpoint":"https://a.test","event_kinds":["usage","usage_failed"],"headers":{"a":"b"}}';
    const scope = `"scope":{"type":"team","team_id":"${TEAM}"}`;
    // A name that is not there is for the gateway to refuse.
    await waitFor(() => expect(sent).toEqual([`{${scope},"kind":"generic_api","name":"",${config},"credential_id":"${CREDENTIAL}"}`]));
    expect(await form.findByRole('status')).toHaveTextContent('Created.');

    // Its kind, whom it is for and its credential are there for the next one.
    expect(form.getByLabelText('endpoint')).toHaveValue('');
    expect(form.getByLabelText('event_kinds')).toHaveValue('');
    expect(form.getByLabelText('Kind')).toHaveValue('generic_api');
    expect(form.getByLabelText('Team')).toHaveValue(TEAM);
    expect(form.getByLabelText('Credential (optional)')).toHaveValue(CREDENTIAL);
    fill(form, 'Name', 'main');
    fill(form, 'event_kinds', ',');
    await send(form);
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1]).toBe(`{${scope},"kind":"generic_api","name":"main","config":{"event_kinds":[]},"credential_id":"${CREDENTIAL}"}`);
    await waitFor(() => expect(form.getByLabelText('Name')).toHaveValue(''));
    expect(button).toHaveFocus();

    // Its button can always be pressed, and each time is one request. What is filled in meanwhile goes with it.
    const release = holdBack();
    await userEvent.dblClick(button);
    expect(button).toBeEnabled();
    expect(sent).toHaveLength(4);
    fill(form, 'Name', 'next');
    await release(json({ id: 'one' }, 201));
    expect(form.getByLabelText('Name')).toHaveValue('');
  });

  it('json_view::a_destination_goes_between_form_and_json_whole', async () => {
    const form = await open();
    isOn(form, 'Form');
    await see(form, 'JSON');
    expect(form.queryByLabelText('Kind')).toBeNull();
    expect(editor(form).value).toBe('{\n  "scope": {\n    "type": "global"\n  }\n}');
    await see(form, 'Form');

    await choose(form, 'Kind', 'generic_api');
    fill(form, 'Name', 'main');
    fill(form, 'endpoint', 'https://a.test');
    await see(form, 'JSON');
    expect(written(form)).toEqual(MAIN);
    const more = { enabled: false, content: null, event_kinds: ['usage'], config: { ...MAIN.config, headers: { a: 'b' }, event_kinds: [], x: 1, y: null } };
    write(form, { ...MAIN, ...more });
    await see(form, 'Form');
    isOn(form, 'Form');
    expect(form.getByLabelText('headers')).toHaveValue('{\n  "a": "b"\n}');
    expect(listed()).toEqual(['config.event_kinds', 'config.x', 'enabled', 'event_kinds']);

    // What else is changed takes nothing of it away, and what is filled in is what counts from then on.
    fill(form, 'Name', 'other');
    fill(form, 'event_kinds', 'usage');
    expect(listed()).toEqual(['config.x', 'enabled', 'event_kinds']);
    fill(form, 'event_kinds', '');
    expect(listed()).toEqual(['config.x', 'enabled', 'event_kinds']);
    fill(form, 'event_kinds', 'usage_failed');
    const whole = { ...MAIN, ...more, name: 'other', config: { ...more.config, event_kinds: ['usage_failed'] } };
    await userEvent.click(form.getByRole('button', { name: 'Edit as JSON' }));
    expect(written(form)).toEqual(whole);
    await see(form, 'Form');
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([whole]));
    // The next one has nothing of what was written for this one.
    await waitFor(() => expect(listed()).toEqual([]));
    await see(form, 'JSON');
    expect(written(form)).toEqual({ scope: { type: 'global' }, kind: 'generic_api', config: {} });
  });

  it('json_view::a_name_that_is_blank_is_kept_until_there_is_one', async () => {
    const form = await open();
    await put(form, { ...MAIN, name: ' ', credential_id: '' });
    expect(listed()).toEqual(['name', 'credential_id']);
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([{ ...MAIN, name: ' ', credential_id: '' }]));
    await put(form, { ...MAIN, name: ' ', credential_id: '' });
    fill(form, 'Name', 'main');
    fill(form, 'Credential (optional)', CREDENTIAL);
    expect(listed()).toEqual([]);
    await send(form);
    await waitFor(() => expect(bodies().at(-1)).toEqual({ ...MAIN, credential_id: CREDENTIAL }));
  });

  it('json_view::whom_a_destination_is_for_is_chosen_in_the_form_too', async () => {
    const form = await open();
    await put(form, { ...MAIN, scope: { type: 'org', org_id: '' } });
    expect(listed()).toEqual(['scope.org_id']);
    fill(form, 'Organization', ORG);
    expect(listed()).toEqual([]);
    await put(form, { ...MAIN, scope: { type: 'org', org_id: '' } });
    await choose(form, 'Scope type', 'team');
    expect(listed()).toEqual([]);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ ...MAIN, scope: { type: 'team' } });
    await see(form, 'Form');
    // The form is not sent before it is known whom it is for.
    await send(form);
    expect(form.getByRole('alert')).toHaveTextContent('Team is not valid.');
    expect(sent).toEqual([]);
    // It was said of the view that is left.
    await see(form, 'JSON');
    await see(form, 'Form');
    expect(form.queryByRole('alert')).toBeNull();
  });

  it('json_view::what_the_form_cannot_show_of_a_destination_stays_as_json', async () => {
    const form = await open();
    await see(form, 'JSON');
    async function stays(value: unknown, said: string) {
      write(form, value);
      await see(form, 'Form');
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toHaveTextContent(said);
      expect(editor(form)).toHaveValue(JSON.stringify(value));
    }
    await stays({ ...MAIN, config: { event_kinds: ['usage', 'a,b'] } }, 'Line 1, column 96: The form cannot show config.event_kinds.1: it must be a text that is not empty, with no comma in it and no spaces around it.');
    await stays({ ...MAIN, kind: 'nothing' }, 'The form cannot show kind: it must be one of those this form offers.');
    await stays({ ...MAIN, scope: { type: 'global', x: 1 } }, 'The form cannot show scope.x: it must be left out.');
    await stays({ ...MAIN, credential_id: ` ${CREDENTIAL}` }, 'The form cannot show credential_id: it must be a text without spaces around it.');
    await stays({ ...MAIN, config: { endpoint: 5 } }, 'The form cannot show config.endpoint: it must be a text.');
    // It can be sent all the same, and nothing is asked of it that the form asks for.
    const doc = { ...MAIN, kind: 'nothing', scope: { type: 'user', x: 1 } };
    write(form, doc);
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([doc]));
    await put(form, {});
    await choose(form, 'Scope type', 'team');
    await see(form, 'JSON');
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([doc, { scope: { type: 'team' } }]));
  });

  it('json_view::whoever_is_of_an_organization_starts_with_it', async () => {
    caller = { ...caller, grants: [{ role: 'org_admin', scope: { type: 'org', id: ORG } }] };
    const form = await open();
    await choose(form, 'Scope type', 'team');
    // What is not written is as the form has it from the start.
    for (const doc of [{ name: 'main' }, { name: 'main', scope: null }]) {
      await put(form, doc);
      isOn(form, 'Form');
      expect(form.getByLabelText('Scope type')).toHaveValue('org');
      expect(form.getByLabelText('Organization')).toHaveValue(ORG);
      await see(form, 'JSON');
      expect(written(form)).toEqual({ scope: { type: 'org', org_id: ORG }, name: 'main' });
      await see(form, 'Form');
      await choose(form, 'Scope type', 'team');
    }
    await put(form, MAIN);
    isOn(form, 'JSON');
    expect(form.getByRole('alert')).toHaveTextContent('The form cannot show scope.type: it must be one of those this form offers.');
  });

  it('json_view::an_option_that_a_kind_does_not_list_is_shown_and_kept', async () => {
    const form = await open();
    await put(form, { ...MAIN, config: { log_format: 'csv' } });
    expect(form.getByLabelText('log_format')).toHaveValue('csv');
    expect(listed()).toEqual([]);
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([{ ...MAIN, config: { log_format: 'csv' } }]));
  });

  it('json_view::the_first_choice_of_a_kind_of_destination_loses_nothing', async () => {
    const form = await open();
    const config = { bucket: 'a', put_concurrency: 'many', hour_partition: true, region: null, x: 1 };
    await put(form, { name: 'main', kind: '', config });
    expect(form.getByLabelText('Kind')).toHaveValue('');
    expect(listed()).toEqual(['kind', 'config.bucket', 'config.put_concurrency', 'config.hour_partition', 'config.x']);
    await choose(form, 'Kind', 's3_v2');
    expect(form.getByLabelText('bucket')).toHaveValue('a');
    expect(form.getByLabelText('hour_partition')).toBeChecked();
    expect(form.getByLabelText('put_concurrency')).toHaveValue(null);
    expect(listed()).toEqual(['config.put_concurrency', 'config.x']);
    fill(form, 'bucket', 'b');
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([{ scope: { type: 'global' }, name: 'main', kind: 's3_v2', config: { ...config, bucket: 'b' } }]));

    await choose(form, 'Kind', '');
    await put(form, { config: {} });
    expect(listed()).toEqual(['config']);
    await choose(form, 'Kind', 's3_v2');
    expect(listed()).toEqual([]);

    // A name that means something else to an object is one like any other.
    await choose(form, 'Kind', '');
    await put(form, '{"name": "main", "config": {"__proto__": {"a": 1}, "bucket": "a"}}');
    expect(listed()).toEqual(['config.__proto__', 'config.bucket']);
    await choose(form, 'Kind', 's3_v2');
    expect(listed()).toEqual(['config.__proto__']);
    await send(form);
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1]).toContain('"config":{"bucket":"a","__proto__":{"a":1}}');
  });

  it('json_view::another_kind_starts_with_nothing_of_the_last_one', async () => {
    const form = await open();
    await put(form, { ...MAIN, enabled: false, config: { endpoint: 'https://a.test', x: 1 } });
    expect(listed()).toEqual(['config.x', 'enabled']);
    await choose(form, 'Kind', 'langsmith');
    expect(form.getByLabelText('endpoint')).toHaveValue('');
    expect(listed()).toEqual(['enabled']);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ ...MAIN, enabled: false, kind: 'langsmith', config: {} });
    await see(form, 'Form');
    await choose(form, 'Kind', '');
    expect(listed()).toEqual(['enabled']);
    await see(form, 'JSON');
    expect(written(form)).toEqual({ scope: { type: 'global' }, name: 'main', enabled: false });
  });

  it('json_view::a_mistake_in_a_destination_keeps_its_form_open', async () => {
    const form = await open();
    await choose(form, 'Kind', 'generic_api');
    fill(form, 'headers', '{"a": ');
    await see(form, 'JSON');
    isOn(form, 'Form');
    expect(form.getByLabelText('headers')).toHaveFocus();
    expect(form.getByRole('alert')).toBeInTheDocument();
    fill(form, 'headers', '');
    await see(form, 'JSON');
    isOn(form, 'JSON');
    await see(form, 'Form');
    // The next try to leave with a mistake is told of like the first one.
    fill(form, 'headers', '{"a": ');
    expect(form.queryByRole('alert')).toBeNull();
    await see(form, 'JSON');
    isOn(form, 'Form');
    expect(form.getByRole('alert')).toBeInTheDocument();

    await choose(form, 'Kind', 's3_v2');
    const number = form.getByLabelText('put_concurrency');
    // As a browser has it of half a number; jsdom does not.
    Object.defineProperty(number, 'validity', { value: { badInput: true, customError: false, valueMissing: false }, configurable: true });
    await see(form, 'JSON');
    isOn(form, 'Form');
    expect(number).toHaveFocus();
  });

  it.each(['[]', 'null', '"a"', '', '{"kind": webhook}'])('json_view::nothing_is_sent_of_a_destination_that_is_no_object %j', async (text) => {
    const form = await open();
    await see(form, 'JSON');
    write(form, text);
    for (const next of [() => send(form), () => see(form, 'Form')]) {
      await next();
      isOn(form, 'JSON');
      expect(form.getByRole('alert')).toHaveTextContent(text === '' ? 'This is not valid JSON.' : /^Line 1, column \d+: /);
      if (['[]', 'null', '"a"'].includes(text)) expect(form.getByRole('alert')).toHaveTextContent('The document must be a JSON object.');
      expect(editor(form)).toHaveValue(text);
    }
    expect(sent).toEqual([]);
  });

  it('json_view::a_destination_written_as_json_is_sent_once', async () => {
    const form = await open();
    await see(form, 'JSON');
    write(form, MAIN);
    const release = holdBack();
    await userEvent.dblClick(button(form));
    expect(button(form)).toBeDisabled();
    sendAtOnce();
    await see(form, 'Form');
    expect(button(form)).toBeDisabled();
    sendAtOnce();
    await see(form, 'JSON');
    expect(bodies()).toEqual([MAIN]);
    await release(json({ id: 'one' }, 201));
    expect(await form.findByRole('status')).toHaveTextContent('Created.');
    expect(button(form)).toBeEnabled();
    // The next one is written where this one was, for the same kind.
    isOn(form, 'JSON');
    expect(written(form)).toEqual({ scope: { type: 'global' }, kind: 'generic_api', config: {} });
    const next = { kind: 'nothing', scope: { type: 'user' } };
    write(form, next);
    reply = () => json({ id: 'two' }, 201);
    await send(form);
    await waitFor(() => expect(bodies()).toEqual([MAIN, next]));
    // The form cannot show that one.
    await waitFor(() => expect(written(form)).toEqual({ scope: { type: 'global' }, kind: 'generic_api', config: {} }));
  });

  it('json_view::a_destination_sent_twice_before_that_is_drawn_is_sent_once', async () => {
    const form = await open();
    await see(form, 'JSON');
    write(form, MAIN);
    const release = holdBack();
    sendTwice();
    expect(button(form)).toBeDisabled();
    await release(json({ id: 'one' }, 201));
    expect(await form.findByRole('status')).toHaveTextContent('Created.');
    expect(bodies()).toEqual([MAIN]);
  });

  it('json_view::json_is_not_sent_while_the_form_is_on_its_way', async () => {
    const form = await open();
    await put(form, MAIN);
    const release = holdBack();
    await send(form);
    expect(button(form)).toBeEnabled();
    await see(form, 'JSON');
    expect(button(form)).toBeDisabled();
    sendAtOnce();
    expect(bodies()).toEqual([MAIN]);
    await release(json({ id: 'one' }, 201));
    expect(await form.findByRole('status')).toHaveTextContent('Created.');
    expect(button(form)).toBeEnabled();
    expect(written(form)).toEqual({ scope: { type: 'global' }, kind: 'generic_api', config: {} });
  });

  it('json_view::what_is_refused_of_a_destination_is_said_in_both_views', async () => {
    const form = await open();
    await see(form, 'JSON');
    write(form, MAIN);
    let release = holdBack();
    await send(form);
    // The view can be changed while it is on its way.
    await see(form, 'Form');
    await release(refused('config.endpoint'));
    expect(form.getByRole('alert')).toHaveTextContent('The gateway refused the field: config.endpoint');
    expect(form.getByLabelText('endpoint')).toHaveAttribute('aria-invalid', 'true');
    expect(form.getByLabelText('endpoint')).toHaveValue('https://a.test');
    expect(form.getByLabelText('Name')).toHaveValue('main');

    release = holdBack();
    await send(form);
    await see(form, 'JSON');
    await release(refused('config.endpoint'));
    expect(form.getByRole('alert')).toHaveTextContent('The gateway refused the field: config.endpoint');
    expect(written(form)).toEqual(MAIN);
    // It was said of the view that is left.
    await see(form, 'Form');
    expect(form.queryByRole('alert')).toBeNull();
    expect(form.getByLabelText('endpoint')).toHaveAttribute('aria-invalid', 'false');
  });

  it('forgets what was refused of one kind once another is chosen', async () => {
    const form = await open();
    await choose(form, 'Kind', 'generic_api');
    fill(form, 'Name', 'main');
    fill(form, 'endpoint', 'https://a.test');
    reply = () => refused('config.endpoint');
    await send(form);
    expect(await form.findByRole('alert')).toHaveTextContent('The gateway refused the field: config.endpoint');
    fill(form, 'Name', 'other');
    await choose(form, 'Scope type', 'team');
    expect(form.getByLabelText('endpoint')).toHaveAttribute('aria-invalid', 'true');
    await choose(form, 'Kind', 's3_v2');
    expect(form.getByLabelText('endpoint')).toHaveValue('');
    expect(form.getByLabelText('endpoint')).toHaveAttribute('aria-invalid', 'false');
    expect(form.queryByRole('alert')).toBeNull();

    // What is not of its kind is as refused as before.
    await choose(form, 'Scope type', 'global');
    fill(form, 'bucket', 'a');
    reply = () => refused('name');
    await send(form);
    expect(await form.findByRole('alert')).toHaveTextContent('The gateway refused the field: name');
    await choose(form, 'Kind', 'generic_api');
    expect(form.getByRole('alert')).toHaveTextContent('The gateway refused the field: name');
  });

  it('json_view::what_is_written_while_a_destination_is_on_its_way_stays', async () => {
    const form = await open();
    await see(form, 'JSON');
    write(form, MAIN);
    let release = holdBack();
    await send(form);
    write(form, { ...MAIN, name: 'next' });
    await release(json({ id: 'one' }, 201));
    expect(await form.findByRole('status')).toHaveTextContent('Created.');
    expect(written(form)).toEqual({ ...MAIN, name: 'next' });

    release = holdBack();
    await send(form);
    await see(form, 'Form');
    fill(form, 'Name', 'third');
    await release(json({ id: 'two' }, 201));
    expect(form.getByLabelText('Name')).toHaveValue('third');
    expect(form.getByLabelText('endpoint')).toHaveValue('https://a.test');

    // Only shown as a form meanwhile, it was sent and is gone.
    await see(form, 'JSON');
    write(form, { ...MAIN, name: 'fourth' });
    release = holdBack();
    await send(form);
    await see(form, 'Form');
    expect(form.getByLabelText('Name')).toHaveValue('fourth');
    await release(json({ id: 'three' }, 201));
    expect(form.getByLabelText('Name')).toHaveValue('');

    release = holdBack();
    await send(form);
    await see(form, 'JSON');
    write(form, MAIN);
    await release(json({ id: 'four' }, 201));
    expect(written(form)).toEqual(MAIN);
  });
});
