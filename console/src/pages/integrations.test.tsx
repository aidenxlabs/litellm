import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { request, runtime } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { renderApp, signIn, strictI18n } from '../test/harness';
import {
  definePageCases,
  entryOf,
  headings,
  openAs,
  openCreate,
  openRow,
  plantSecrets,
  rowAction,
  say,
  sectionOf,
  settled,
  stubRows,
  watchReplies,
  watchWrites,
} from '../test/pages';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

const PAGES = ['logging-and-alerts', 'guardrails', 'policies', 'prompts', 'mcp-servers', 'vector-stores'] as const;

interface Kind {
  id: string;
  schema?: { properties?: Record<string, { type?: string }>; required?: string[] };
}

describe('integrations', () => {
  for (const id of PAGES) describe(id, () => definePageCases(id));

  it('pages_integrations::every_kind_and_every_scope_is_offered', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const kinds = (await request<{ data: Kind[] }>('GET', '/admin/v1/integration-kinds')).data.data.map(({ id }) => id);
    renderApp('/logging-and-alerts');
    const section = await sectionOf('logging-and-alerts', 'callback_instances_crud_and_test');
    const offers = (label: string) =>
      within(within(section).getByLabelText(say(label))).getAllByRole('option').map((option) => (option as HTMLOptionElement).value);
    await within(section).findByLabelText(say('fields.kind'));
    expect(offers('fields.kind').filter((kind) => kind !== '')).toEqual(kinds);
    expect(offers('fields.scope_type')).toEqual(['global', 'org', 'team', 'key']);
  });

  it('pages_integrations::destination_and_vendor_secrets_never_render_or_reload', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const planted = await plantSecrets(gateway);
    const replies = watchReplies();
    renderApp('/logging-and-alerts');
    for (const fn of entryOf('logging-and-alerts').functions) await settled(await sectionOf('logging-and-alerts', fn));
    const text = document.body.textContent ?? '';
    for (const value of [...planted, ...replies.secrets()]) expect(text).not.toContain(value);
  });

  it('pages_integrations::forms_are_generated_from_the_integration_kinds_schema_and_show_field_paths_on_422', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const kinds = (await request<{ data: Kind[] }>('GET', '/admin/v1/integration-kinds')).data.data;
    // The generic API destination: the gateway needs an `endpoint` of it. The
    // kinds' schemas declare properties and no `required` list, so the field the gateway refuses
    // a request for is named by its own validation.
    const kind = kinds.find((candidate) => candidate.id === 'generic_api');
    expect(kind).toBeDefined();
    const properties = Object.keys(kind?.schema?.properties ?? {});
    const required = ['endpoint'];
    renderApp('/logging-and-alerts');
    const section = await sectionOf('logging-and-alerts', 'callback_instances_crud_and_test');
    const user = userEvent.setup();
    await user.selectOptions(await within(section).findByLabelText(say('fields.kind')), kind?.id ?? '');
    // One labelled control per property the kind's schema declares, and no other config field.
    for (const property of properties) {
      expect(within(section).getByLabelText(property)).toBeInTheDocument();
    }
    // What is no JSON in a field that takes an object is said here; nothing is sent.
    await user.type(within(section).getByLabelText(say('fields.name')), 'schema-form-test');
    const headers = within(section).getByLabelText('headers');
    const sent = watchWrites();
    fireEvent.change(headers, { target: { value: '{"x-team": a}' } });
    await user.click(within(section).getByRole('button', { name: say('actions.create') }));
    expect(within(section).getByRole('alert')).toHaveTextContent(/^Line 1, column 12: a goes in double quotes/);
    expect(sent).toEqual([]);
    fireEvent.change(headers, { target: { value: '{"x-team": "a"}' } });
    expect(within(section).queryByRole('alert')).toBeNull();
    // A request missing its required fields is refused with the path of the field.
    await user.click(within(section).getByRole('button', { name: say('actions.create') }));
    const refused = await within(section).findByRole('alert');
    expect(refused.getAttribute('data-field-path') ?? '').toMatch(new RegExp(`${required[0] ?? ''}$`));
    expect(within(section).getByLabelText(required[0] ?? '')).toBeInvalid();
    expect(sent.map(({ body }) => (body as { config: unknown }).config)).toEqual([{ headers: { 'x-team': 'a' } }]);
  });

  it('pages_integrations::store_ingest_search_and_guardrail_dry_runs_are_forms_of_their_management_routes', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    renderApp('/vector-stores');
    const ingest = await sectionOf('vector-stores', 'rag_ingest');
    expect(within(ingest).getByRole('button', { name: say('actions.ingest') })).toBeInTheDocument();
    expect(within(ingest).getByLabelText(say('fields.file_url'))).toBeInTheDocument();
    const search = await sectionOf('vector-stores', 'retrieval_test');
    expect(within(search).getByRole('button', { name: say('actions.search') })).toBeInTheDocument();
    expect(within(search).getByLabelText(say('fields.query'))).toBeInTheDocument();
    const credentials = await sectionOf('vector-stores', 'credentials_selector');
    await settled(credentials);
    cleanup();
    renderApp('/guardrails');
    for (const fn of ['cel_rule_test', 'realtime_test']) {
      const section = await sectionOf('guardrails', fn);
      expect(within(section).getByRole('button', { name: say('actions.test') })).toBeInTheDocument();
      expect(within(section).getByLabelText(say('fields.draft'))).toBeInTheDocument();
    }
  });

  it('mcp_servers::saving_without_static_headers_asks_first_and_names_them', async () => {
    const name = `headers_${crypto.randomUUID().replaceAll('-', '_')}`;
    await openAs('admin', 'mcp-servers', async () => {
      await request('POST', '/admin/v1/mcp-servers', {
        body: {
          name,
          transport: 'http',
          url: 'https://mcp.example.com/mcp',
          auth: { kind: 'none' },
          static_headers: { 'x-team': 'a', 'x-env': 'b' },
          default_cost_per_query: '0',
        },
        idempotencyKey: crypto.randomUUID(),
      });
    });
    interface Server {
      id: string;
      name: string;
      alias: string | null;
      static_header_names: string[];
      version: number;
    }
    const read = async () => {
      const { data } = await request<{ items: Server[] }>('GET', '/admin/v1/mcp-servers');
      const server = data.items.find((entry) => entry.name === name);
      if (server === undefined) throw new Error(`${name} is not listed`);
      return server;
    };
    const { id, version } = await read();
    const user = userEvent.setup();
    const panel = await openRow(await sectionOf('mcp-servers', 'server_crud_import_discover_openapi'), id);
    const form = await within(panel).findByRole('form', { name: say('actions.save') });
    // The names are there before anything is pressed; the values are nowhere.
    expect(form).toHaveTextContent('x-team');
    expect(form).toHaveTextContent('x-env');
    const sent = watchWrites();
    const save = async () => {
      const button = within(form).getByRole('button', { name: say('actions.save') });
      // What was saved is read again first, and until then the form does not send.
      await waitFor(() => expect(button).toBeEnabled());
      await user.click(button);
    };
    await user.type(within(form).getByLabelText(say('fields.alias')), 'hdr');
    await save();
    const dialog = await screen.findByRole('dialog');
    expect(dialog).toHaveTextContent('x-team');
    expect(dialog).toHaveTextContent('x-env');
    expect(sent).toEqual([]);
    await user.click(within(dialog).getByRole('button', { name: say('dialog.cancel') }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(sent).toEqual([]);
    expect(within(form).getByLabelText(say('fields.alias'))).toHaveValue('hdr');

    await save();
    await user.click(await screen.findByRole('button', { name: say('dialog.confirm') }));
    await within(form).findByText(say('kit.saved'));
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ path: `/admin/v1/mcp-servers/${id}`, ifMatch: `"${String(version)}"` });
    expect(sent[0]?.body).toMatchObject({ name, alias: 'hdr', auth: { kind: 'none' } });
    expect(sent[0]?.body).not.toHaveProperty('static_headers');
    expect(await read()).toMatchObject({ alias: 'hdr', static_header_names: [] });

    // With headers to send, or none to lose, there is nothing to ask.
    fireEvent.change(within(form).getByLabelText(say('fields.static_headers')), { target: { value: '{"x-new": "1"}' } });
    await save();
    await waitFor(async () => expect((await read()).static_header_names).toEqual(['x-new']));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('mcp_servers::what_the_gateway_never_changes_is_sent_and_not_offered', async () => {
    const name = `fixed_${crypto.randomUUID().replaceAll('-', '_')}`;
    const made = { name, transport: 'http', url: 'https://mcp.example.com/mcp', auth: { kind: 'none' }, default_cost_per_query: '0' };
    let id = '';
    await openAs('admin', 'mcp-servers', async () => {
      const path = '/admin/v1/mcp-servers';
      id = (await request<{ id: string }>('POST', path, { body: made, idempotencyKey: crypto.randomUUID() })).data.id;
      // The gateway takes another name and keeps the one there is.
      const { data } = await request<{ version: number }>('GET', `${path}/${id}`);
      const other = { ...made, name: `${name}_2`, transport: 'sse' };
      await request('PUT', `${path}/${id}`, { body: other, ifMatch: `"${String(data.version)}"` });
      expect((await request('GET', `${path}/${id}`)).data).toMatchObject({ name, transport: 'http' });
    });
    const panel = await openRow(await sectionOf('mcp-servers', 'server_crud_import_discover_openapi'), id);
    const form = await within(panel).findByRole('form', { name: say('actions.save') });
    for (const field of ['name', 'owner_org', 'transport', 'stdio_spec_id', 'openapi_spec_id']) {
      expect(within(form).queryByLabelText(say(`fields.${field}`)), field).toBeNull();
    }
    const sent = watchWrites();
    await userEvent.type(within(form).getByLabelText(say('fields.alias')), 'fxd');
    await userEvent.click(within(form).getByRole('button', { name: say('actions.save') }));
    await within(form).findByText(say('kit.saved'));
    expect(sent.map((write) => write.body)).toEqual([expect.objectContaining({ name, transport: 'http', alias: 'fxd' })]);
  });

  it('tool_policies::a_tool_offers_set_or_replace_by_what_it_has', async () => {
    const tool = { name: 'row', kind: 'mcp', server_id: null, owner_org: null };
    await openAs('admin', 'tool-policies', () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) =>
        init?.method === 'PUT' ? Promise.resolve(new Response(null, { status: 204 })) : live(input, init);
      stubRows('/admin/v1/tools', [
        { ...tool, id: 'tool-bare', policy: null },
        { ...tool, id: 'tool-held', policy: { policy: 'blocked', version: 7 } },
      ]);
      return Promise.resolve();
    });
    const section = await sectionOf('tool-policies', 'registry_and_default_policy');
    const sent = watchWrites();
    const user = userEvent.setup();
    for (const { id, has, lacks, holds, ifMatch } of [
      { id: 'tool-bare', has: 'set_policy', lacks: 'replace_policy', holds: '', ifMatch: null },
      { id: 'tool-held', has: 'replace_policy', lacks: 'set_policy', holds: 'blocked', ifMatch: '"7"' },
    ]) {
      const panel = await openRow(section, id);
      const form = await within(panel).findByRole('form', { name: say(`actions.${has}`) });
      expect(within(panel).queryByRole('form', { name: say(`actions.${lacks}`) })).toBeNull();
      const policy = within(form).getByLabelText(say('fields.policy'));
      expect(policy).toHaveValue(holds);
      await user.selectOptions(policy, 'allow');
      await user.click(within(form).getByRole('button', { name: say(`actions.${has}`) }));
      await waitFor(() =>
        expect(sent.at(-1)).toEqual({ path: `/admin/v1/tools/${id}/policy`, body: { policy: 'allow' }, ifMatch }),
      );
    }
    expect(sent).toHaveLength(2);
  });

  it('guardrails::a_driver_is_shown_and_opened_by_its_name', async () => {
    await openAs('admin', 'guardrails');
    const section = await sectionOf('guardrails', 'provider_param_schema');
    await settled(section);
    const { data } = await request<{ data: { name: string }[] }>('GET', '/admin/v1/guardrail-drivers');
    const names = data.data.map(({ name }) => name);
    expect(names.length).toBeGreaterThan(0);
    const openers = within(section).getAllByRole('button', { name: new RegExp(`^${say('actions.details')}`) });
    expect(openers.map((opener) => opener.textContent)).toEqual(names);
    expect(openers.map((opener) => opener.getAttribute('aria-label'))).toEqual(
      names.map((name) => `${say('actions.details')} ${name}`),
    );
  });

  const CONSENTS = '/admin/v1/plugin-consents';

  /** A guardrail of the whole gateway; its id. */
  const newGuardrail = async (name: string): Promise<string> => {
    const body = { name, driver: 'banned_keywords', modes: ['pre_call'], params: { keywords: ['row'] } };
    const made = await request<{ id: string }>('POST', '/admin/v1/guardrails', { body, idempotencyKey: crypto.randomUUID() });
    return made.data.id;
  };

  /** The consents on the guardrails page, once they were read. */
  const consentsShown = async (): Promise<HTMLElement> => {
    const section = await sectionOf('guardrails', 'instance_crud');
    const consents = await within(section).findByRole('region', { name: say('blocks.plugin-consents') });
    await settled(consents);
    return consents;
  };

  it('guardrails::an_organization_consent_is_granted_listed_and_withdrawn', async () => {
    const name = `consent-${crypto.randomUUID()}`;
    let target_id = '';
    const { gateway } = await openAs('admin', 'guardrails', async () => {
      target_id = await newGuardrail(name);
    });
    const { org_id } = gateway.org_admin;
    const consents = await consentsShown();
    expect(headings(consents)).toEqual([
      'Organization',
      'Target kind',
      'Target',
      'Data categories',
      'Consented',
      'Consented by',
      say('kit.actions'),
    ]);
    const sent = watchWrites();
    const user = userEvent.setup();
    const form = await openCreate(consents);
    fireEvent.change(within(form).getByLabelText(say('fields.org_id')), { target: { value: org_id } });
    await user.selectOptions(within(form).getByLabelText(say('fields.target_kind')), 'guardrail');
    // Which guardrail is chosen by its name.
    await user.type(within(form).getByRole('combobox', { name: say('fields.target_id') }), name);
    await user.click(await within(form).findByRole('option', { name: (text) => text.startsWith(name) }));
    await user.click(
      within(within(form).getByRole('group', { name: say('fields.data_categories') })).getByLabelText(say('options.data_categories.content')),
    );
    await user.click(within(form).getByRole('button', { name: say('actions.create') }));
    const consent = { org_id, target_kind: 'guardrail', target_id, data_categories: ['content'] };
    await waitFor(() => expect(sent).toEqual([{ path: CONSENTS, body: consent, ifMatch: null }]));

    // Its row says of which organization and guardrail it is, by their names.
    const row = (await within(consents).findByRole('cell', { name })).closest('tr') as HTMLElement;
    expect(within(row).getByRole('cell', { name: say('options.target_kind.guardrail') })).toBeInTheDocument();
    expect(within(row).getByRole('cell', { name: 'content' })).toBeInTheDocument();

    await user.click(await rowAction(consents, 'delete', `${target_id} ${org_id}`));
    expect(sent).toHaveLength(1);
    await user.click(await screen.findByRole('button', { name: say('dialog.confirm') }));
    await waitFor(() => expect(within(consents).queryByRole('cell', { name })).toBeNull());
    expect(sent.slice(1)).toEqual([{ path: `${CONSENTS}/${org_id}/guardrail/${target_id}`, body: undefined, ifMatch: null }]);
    const left = (await request<{ data: { target_id: string }[] }>('GET', CONSENTS)).data.data;
    expect(left.filter((one) => one.target_id === target_id)).toEqual([]);
  });

  it('guardrails::a_reader_sees_the_consents_and_no_button_to_change_them', async () => {
    const name = `read-${crypto.randomUUID()}`;
    const lost = ['integrations:write'];
    const asked: string[] = [];
    await openAs('admin', 'guardrails', async ({ org_admin: { org_id } }) => {
      const target_id = await newGuardrail(name);
      await request('PUT', CONSENTS, { body: { org_id, target_kind: 'guardrail', target_id, data_categories: ['content'] } });
      const live = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const { pathname } = new URL(String(input));
        asked.push(pathname);
        const reply = await live(input, init);
        if (pathname !== '/admin/v1/me') return reply;
        const me = (await reply.json()) as { permissions: string[] };
        return Response.json({ ...me, permissions: me.permissions.filter((one) => !lost.includes(one)) });
      };
    });
    const consents = await consentsShown();
    expect(await within(consents).findByRole('cell', { name })).toBeInTheDocument();
    expect(within(consents).queryByRole('button', { name: say('actions.create') })).toBeNull();
    expect(within(consents).queryAllByRole('button', { name: (text) => text.startsWith(say('kit.actions')) })).toEqual([]);

    // Whoever may not read them is not shown the list, and it is not asked for.
    cleanup();
    lost.push('integrations:read');
    asked.length = 0;
    renderApp('/guardrails');
    await settled(await sectionOf('guardrails', 'instance_crud'));
    expect(screen.queryByRole('region', { name: say('blocks.plugin-consents') })).toBeNull();
    expect(asked).toContain('/admin/v1/guardrails');
    expect(asked).not.toContain(CONSENTS);
  });

  it('guardrails::the_drivers_say_which_data_they_need', async () => {
    await openAs('admin', 'guardrails');
    const section = await sectionOf('guardrails', 'provider_param_schema');
    await settled(section);
    expect(headings(section)).toContain('Data categories');
    const row = within(section).getByRole('button', { name: `${say('actions.details')} banned_keywords` }).closest('tr');
    expect(within(row as HTMLElement).getByRole('cell', { name: 'content' })).toBeInTheDocument();
  });

  it('pages_integrations::a_policy_template_is_listed_by_its_title', async () => {
    await openAs('admin', 'policies');
    const section = await sectionOf('policies', 'templates_enrich_suggest_test');
    await within(section).findByText('Baseline PII Protection');
    expect(headings(section)).toEqual(['Title', 'Description', 'Complexity', 'Guardrails', 'ID']);
  });

  it('pages_integrations::a_kind_is_asked_for_before_one_is_chosen', async () => {
    await openAs('admin', 'logging-and-alerts');
    const section = await sectionOf('logging-and-alerts', 'callback_instances_crud_and_test');
    expect(await within(section).findByLabelText(say('fields.kind'))).toHaveDisplayValue(say('kit.chooseOne'));
  });

  it('pages_integrations::whom_an_integration_is_for_is_chosen_by_name', async () => {
    await openAs('org_admin', 'logging-and-alerts');
    const section = await sectionOf('logging-and-alerts', 'callback_instances_crud_and_test');
    const scope = await within(section).findByLabelText<HTMLSelectElement>(say('fields.scope_type'));
    // One for the whole gateway is not theirs to make.
    expect([...scope.options].map((option) => option.text)).toEqual(['org', 'team', 'key'].map((of) => say(`options.scope_type.${of}`)));
    expect(within(section).getByRole('combobox', { name: say('objects.org') })).not.toHaveValue('');
    expect(within(section).getByRole('combobox', { name: say('fields.credential_id') })).toHaveValue('');
    await userEvent.selectOptions(scope, 'team');
    expect(within(section).getByRole('combobox', { name: say('objects.team') })).toHaveValue('');
    cleanup();
    await openAs('admin', 'logging-and-alerts');
    const all = await sectionOf('logging-and-alerts', 'callback_instances_crud_and_test');
    expect(await within(all).findByLabelText(say('fields.scope_type'))).toHaveDisplayValue(say('options.scope_type.global'));
  });

  it('pages_integrations::the_servers_of_the_catalog_are_listed_by_their_titles', async () => {
    await openAs('admin', 'mcp-servers');
    const section = await sectionOf('mcp-servers', 'server_crud_import_discover_openapi');
    const catalog = within(section).getByRole('region', { name: say('blocks.mcp-catalog/discover') });
    await settled(catalog);
    expect(headings(catalog)).toEqual(['Title', 'Description', 'Category', 'Transport', 'Auth', 'Homepage', 'ID']);
  });

  it('alert_detectors::the_settings_of_an_organization_are_saved_for_that_organization', async () => {
    // The gateway's own settings of a detector and an organization's share its name.
    const own = { detector: 'hanging', org_id: null, settings: { every_s: 60, after_s: 300 } };
    const theirs = { detector: 'hanging', org_id: 'org-of-the-row', settings: { every_s: 60, after_s: 900 } };
    await openAs('admin', 'logging-and-alerts', () => {
      const live = runtime.fetch;
      runtime.fetch = (input, init) =>
        init?.method === 'PATCH' ? Promise.resolve(new Response('{}', { status: 200 })) : live(input, init);
      stubRows('/admin/v1/alert-detectors', [own, theirs], 'detector');
      return Promise.resolve();
    });
    const section = await sectionOf('logging-and-alerts', 'alert_settings_thresholds_dedup_silence');
    const sent = watchWrites();
    for (const row of [theirs, own]) {
      const panel = await openRow(section, row.org_id === null ? 'hanging' : 'org-of-the-row');
      const settings = await within(panel).findByLabelText(say('fields.settings'));
      expect(JSON.parse((settings as HTMLTextAreaElement).value)).toEqual(row.settings);
      fireEvent.change(settings, { target: { value: '{"every_s": 30, "after_s": 600}' } });
      await userEvent.click(within(panel).getByRole('button', { name: say('actions.save') }));
      await waitFor(() =>
        expect(sent.at(-1)).toEqual({
          path: '/admin/v1/alert-detectors/hanging',
          body: { org_id: row.org_id, settings: { every_s: 30, after_s: 600 } },
          ifMatch: null,
        }),
      );
    }
    expect(sent).toHaveLength(2);
  });
});
