import { cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { request, runtime } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { signIn, strictI18n } from '../test/harness';
import { definePageCases, offeredIn, openAs, openCreate, openFilter, openRow, say, sectionOf, setFilter, settled, watchReplies } from '../test/pages';
import { panelsOf } from './kit/types';
import { specs } from './registry';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

const PAGES = [
  'models-and-endpoints',
  'router-settings',
  'cost-tracking',
  'caching',
  'api-reference',
  'transform-request',
] as const;

/** Written by the planted credential and typed into its form: nothing the page shows may hold it. */
const CANARY = 'sk-console-canary-0123456789';

interface Item {
  id: string;
  name?: string;
  owner_org_id?: string | null;
}

const items = async (path: string): Promise<Item[]> =>
  (await request<{ items: Item[] }>('GET', path)).data.items;

describe('models', () => {
  for (const id of PAGES) describe(id, () => definePageCases(id));

  it('pages_models::the_team_of_a_preview_is_chosen_by_its_name', async () => {
    const { gateway } = await openAs('org_admin', 'transform-request');
    const asked: unknown[] = [];
    const live = runtime.fetch;
    runtime.fetch = (input, init) => {
      if (String(input).endsWith('/admin/v1/me/playground-keys')) asked.push(JSON.parse(String(init?.body)));
      return live(input, init);
    };
    const { data: own } = await request<{ name: string }>('GET', `/admin/v1/teams/${gateway.org_admin.team_id}`);
    const field = await screen.findByRole('combobox', { name: say('fields.team_id') });
    await userEvent.click(field);
    await userEvent.click(await screen.findByRole('option', { name: new RegExp(`^${own.name}`) }));
    expect(field).toHaveValue(own.name);
    await userEvent.click(screen.getByRole('button', { name: say('actions.preview') }));
    await waitFor(() => expect(asked).toEqual([{ team_id: gateway.org_admin.team_id }]));
  });

  it('pages_models::credential_payload_never_renders', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    await request('POST', '/admin/v1/credentials', {
      body: { name: 'planted-credential', kind: 'api_key', payload: { api_key: CANARY } },
      idempotencyKey: crypto.randomUUID(),
    });
    cleanup();
    await openAs('admin', 'models-and-endpoints');
    const replies = watchReplies();
    const section = await sectionOf('models-and-endpoints', 'credentials_without_payload_readback');
    await settled(section);
    await within(section).findByText('planted-credential');
    // The payload is typed into a masked field, sent once, and gone from the form and the page.
    const panel = await openCreate(section);
    const user = userEvent.setup();
    const typed = 'sk-typed-in-the-form-9876543210';
    await user.type(within(panel).getByLabelText(say('fields.name')), 'typed-credential');
    await user.click(await within(panel).findByRole('radio', { name: say('options.kind.api_key') }));
    const payload = await within(panel).findByLabelText(say('fields.credential.api_key'), { selector: 'input[type="password"]' });
    expect(payload).toHaveAttribute('type', 'password');
    await user.type(payload, typed);
    await user.click(within(panel).getByRole('button', { name: say('actions.create') }));
    await within(section).findByText('typed-credential', { selector: 'td button' });
    expect(payload).not.toBeInTheDocument();
    const text = document.body.textContent ?? '';
    for (const secret of [CANARY, typed, ...replies.secrets()]) expect(text).not.toContain(secret);
    // Nor does the gateway return it: a credential read by id carries metadata only.
    const created = (await items('/admin/v1/credentials')).find((c) => c.name === 'typed-credential');
    const read = await request<Record<string, unknown>>('GET', `/admin/v1/credentials/${created?.id ?? ''}`);
    expect(JSON.stringify(read.data)).not.toContain(typed);
  });

  it('pages_models::a_deployment_is_made_of_what_the_gateway_offers_of_its_provider', async () => {
    const name = `served-${crypto.randomUUID()}`;
    const upstream = `upstream-${crypto.randomUUID()}`;
    await openAs('admin', 'models-and-endpoints', async () => {
      await request('POST', '/admin/v1/model-groups', { body: { name }, idempotencyKey: crypto.randomUUID() });
    });
    const { data: known } = await request<{ providers: { id: string; display_name: string }[] }>('GET', '/admin/v1/meta/providers');
    const user = userEvent.setup();
    const section = await sectionOf('models-and-endpoints', 'group_and_deployment_crud_enable_disable');
    // The first list is that of the groups.
    const create = await waitFor(() => {
      const [, button] = offeredIn(section, 'create');
      if (button === undefined) throw new Error('nothing makes a deployment');
      return button;
    });
    await user.click(create);
    const panel = within(await within(section).findByRole('group', { name: say('actions.create') }));
    const provider = await panel.findByRole('combobox', { name: say('fields.provider') });
    await user.click(provider);
    const listed = within(screen.getByRole('listbox', { name: say('pickers.provider') })).getAllByRole('option');
    expect(listed.length).toBe(known.providers.length);
    expect(listed.map((option) => option.textContent)).toContain('OpenAI openai, aiohttp_openai, text-completion-openai');
    await user.click(screen.getByRole('option', { name: /^OpenAI openai,/ }));
    expect(panel.getByRole('textbox', { name: say('fields.address') })).toHaveValue('https://api.openai.com/v1');
    const group = panel.getByRole('combobox', { name: say('fields.group_id') });
    await user.type(group, name);
    await user.click(await screen.findByRole('option', { name: new RegExp(`^${name}`) }));
    await user.type(panel.getByLabelText(say('fields.upstream_model')), upstream);
    await user.click(panel.getByRole('button', { name: say('actions.create') }));
    await within(section).findByText(upstream, { selector: 'td' });
    const { data: made } = await request<{ items: { provider: string; endpoint: unknown; upstream_model: string }[] }>(
      'GET',
      '/admin/v1/deployments?limit=200',
    );
    expect(made.items.find((one) => one.upstream_model === upstream)).toMatchObject({
      provider: 'openai',
      endpoint: { kind: 'url', base_url: 'https://api.openai.com/v1' },
    });
  });

  it('pages_models::org_admin_sees_only_private_groups_and_global_read_only', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const made = async (name: string, owner?: string) =>
      (
        await request<{ id: string }>('POST', '/admin/v1/model-groups', {
          body: { name, ...(owner === undefined ? {} : { owner_org_id: owner }) },
          idempotencyKey: crypto.randomUUID(),
        })
      ).data.id;
    const globalGroup = await made('global-group-for-org-admin');
    await made('private-group-of-org', gateway.org_admin.org_id);
    cleanup();
    clearBrowserCookies();
    await openAs('org_admin', 'models-and-endpoints');
    const section = await sectionOf('models-and-endpoints', 'group_and_deployment_crud_enable_disable');
    await within(section).findByText('private-group-of-org');
    // Every group the console lists is the organization's own or global; none is another's.
    const listed = await items('/admin/v1/model-groups');
    for (const item of listed) expect([null, gateway.org_admin.org_id]).toContain(item.owner_org_id ?? null);
    // A global group is read-only to an organization administrator: the gateway refuses the write.
    const refused = await request('DELETE', `/admin/v1/model-groups/${globalGroup}`).catch((error: unknown) => error);
    expect([403, 404]).toContain((refused as { status?: number }).status);
    cleanup();
    clearBrowserCookies();
    const again = connectGateway();
    await signIn(again.admin);
    expect((await items('/admin/v1/model-groups')).some((item) => item.id === globalGroup)).toBe(true);
  });


  it('pages_models::router_profile_validate_itemizes_every_rule_and_an_org_admin_cannot_write_a_global_profile', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const report = await request<{ valid: boolean; issues: { path: string; code: string }[] }>(
      'POST',
      '/admin/v1/router-profiles/validate',
      { body: { kind: 'semantic', config: { routes: [], embedding_model: 'no-such-group' }, default_target: 'no-such-group' } },
    );
    expect(report.data.valid).toBe(false);
    expect(report.data.issues.map((issue) => issue.path)).toEqual(expect.arrayContaining(['routes', 'embedding_model', 'default_target']));
    expect((await items('/admin/v1/router-profiles')).length).toBe(0);
    cleanup();
    clearBrowserCookies();
    await openAs('org_admin', 'models-and-endpoints');
    const section = await sectionOf('models-and-endpoints', 'smart_router_config_test_validate');
    await settled(section);
    expect(offeredIn(section, 'create').length).toBeGreaterThan(0);
    const refused = await request('POST', '/admin/v1/router-profiles', {
      body: { name: 'global-router', kind: 'adaptive', config: {} },
      idempotencyKey: crypto.randomUUID(),
    }).catch((error: unknown) => error);
    expect((refused as { status?: number }).status).toBe(403);
  });

  it('price_overrides::an_edit_under_an_organization_filter_changes_that_organization_only', async () => {
    const key = `priced-${crypto.randomUUID()}`;
    const common = { input_cost_per_token: 0.000001, output_cost_per_token: 0.000002 };
    const { gateway } = await openAs('admin', 'cost-tracking', async ({ org_admin: { org_id } }) => {
      const make = (path: string, body: object) =>
        request<{ id: string }>('POST', path, { body, idempotencyKey: crypto.randomUUID() });
      // An organization prices only a model it has a deployment of its own of.
      const group = await make('/admin/v1/model-groups', { name: key, owner_org_id: org_id });
      await make('/admin/v1/deployments', {
        group_id: group.data.id,
        provider: 'openai',
        endpoint: { kind: 'url', base_url: 'https://api.example.com' },
        upstream_model: key,
      });
      await make('/admin/v1/price-overrides', { key, price: common });
      await make('/admin/v1/price-overrides', { key, price: { output_cost_per_token: 0.000005 }, org_id });
    });
    const org = gateway.org_admin.org_id;
    const priceAt = async (query: string) =>
      (await request<{ items: { key: string; price: unknown }[] }>('GET', `/admin/v1/price-overrides${query}`)).data.items.find(
        (entry) => entry.key === key,
      )?.price;
    const user = userEvent.setup();
    const section = await sectionOf('cost-tracking', 'price_overrides');
    const offered = (panel: HTMLElement) =>
      ['edit', 'edit_org'].filter((name) => within(panel).queryByRole('form', { name: say(`actions.${name}`) }) !== null);
    const actionsOf = (panel: HTMLElement) =>
      ['remove', 'remove_org'].filter(
        (name) => within(panel).queryByRole('button', { name: `${say(`actions.${name}`)} ${key}` }) !== null,
      );
    const priceIn = (form: HTMLElement) => within(form).getByLabelText(say('fields.price'));

    // An organization that is typed but not chosen does not change what the rows are.
    await openFilter(section, 'org_id');
    await user.keyboard(org.slice(0, -1));
    const panel = await openRow(section, key);
    expect(offered(panel)).toEqual(['edit']);
    expect(actionsOf(panel)).toEqual(['remove']);
    const own = within(panel).getByRole('form', { name: say('actions.edit') });
    fireEvent.change(priceIn(own), { target: { value: '{"output_cost_per_token" 0.5}' } });
    await user.click(within(own).getByRole('button', { name: say('actions.edit') }));
    expect(within(own).getByRole('alert')).toHaveTextContent('Line 1, column 26: a colon is missing after "output_cost_per_token".');
    fireEvent.change(priceIn(own), { target: { value: '{"output_cost_per_token": 0.5}' } });
    expect(within(own).queryByRole('alert')).toBeNull();

    // Chosen, the open row is the organization's: its price, and nothing of what was typed before.
    await setFilter(section, 'org_id', org);
    const form = await within(section).findByRole('form', { name: say('actions.edit_org') });
    const beside = form.closest<HTMLElement>('[role="group"]') ?? form;
    expect(offered(beside)).toEqual(['edit_org']);
    expect(actionsOf(beside)).toEqual(['remove_org']);
    expect(JSON.parse((priceIn(form) as HTMLTextAreaElement).value)).toEqual({ output_cost_per_token: 0.000005 });
    fireEvent.change(priceIn(form), { target: { value: '{"output_cost_per_token": 0.000009}' } });
    await user.click(within(form).getByRole('button', { name: say('actions.edit_org') }));
    await within(form).findByText(say('kit.saved'));
    expect(await priceAt(`?org_id=${org}`)).toEqual({ output_cost_per_token: 0.000009 });
    expect(await priceAt('')).toEqual(common);

    await user.click(within(beside).getByRole('button', { name: `${say('actions.remove_org')} ${key}` }));
    await user.click(screen.getByRole('button', { name: say('dialog.confirm') }));
    await waitFor(async () => expect(await priceAt(`?org_id=${org}`)).toBeUndefined());
    expect(await priceAt('')).toEqual(common);
  });

  it('pages_models::router_test_routing_posts_to_the_live_route_and_is_not_marked_unavailable', () => {
    const panels = panelsOf(specs['models-and-endpoints']?.['smart_router_config_test_validate']);
    const test = panels.find((panel) => panel.kind === 'form' && panel.action === 'test_routing');
    expect(test?.kind).toBe('form');
    if (test?.kind !== 'form') return;
    expect(test.submit.method).toBe('POST');
    expect(test.submit.path).toBe('/admin/v1/router-profiles/test-routing');
    expect(test.submit.fields?.filter((field) => field.required === true).map((field) => field.name)).toEqual(['model', 'team_id']);
    // A team administrator may test in their own team, so the control waits on no permission of the console.
    expect(test.submit.needs).toBeUndefined();
  });

  it('pages_models::api_reference_renders_documents_as_text_with_no_remote_assets', async () => {
    const { view } = await openAs('admin', 'api-reference');
    const section = await sectionOf('api-reference', 'admin_and_data_plane_documents');
    const admin = await within(section).findByRole('group', { name: say('widgets.api_reference_admin') });
    const dataPlane = await within(section).findByRole('group', { name: say('widgets.api_reference_data_plane') });
    within(admin).getByText('LiteLLM gateway management API, version 1');
    await waitFor(() => expect(within(admin).queryAllByRole('row').length).toBeGreaterThan(1));
    await waitFor(() => expect(within(dataPlane).queryAllByRole('row').length).toBeGreaterThan(1));
    expect(within(admin).getAllByText('/admin/v1/keys').length).toBeGreaterThan(0);
    // An operation without a summary is told by its name, in words.
    expect(within(admin).getByText('Agent identity providers list')).toBeInTheDocument();
    // The whole document is available as text, and markup in it stays text.
    const user = userEvent.setup();
    await user.click(within(admin).getByRole('button', { name: say('actions.show_document') }));
    const raw = admin.querySelector('pre');
    expect(raw?.textContent ?? '').toContain('"openapi"');
    expect(raw?.querySelector('*')).toBeNull();
    // Nothing is loaded from elsewhere: no image, frame, embed or script, and no link to another origin.
    expect(view.container.querySelectorAll('img, iframe, object, embed, script, link, video, audio, source').length).toBe(0);
    const remote = [...view.container.querySelectorAll('[src], [href]')].filter((element) =>
      /^(https?:)?\/\//.test(element.getAttribute('src') ?? element.getAttribute('href') ?? ''),
    );
    expect(remote).toEqual([]);
    expect(screen.queryByText(say('shell.failed'))).toBeNull();
  });
});
