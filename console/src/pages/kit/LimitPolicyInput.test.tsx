import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n } from '../../test/harness';
import { LimitPolicyInput } from './LimitPolicyInput';

let granted: (permission: string) => boolean = () => true;
vi.mock('../../auth/AuthProvider', () => ({ useMe: () => ({ me: undefined, can: (permission: string) => granted(permission) }) }));

const CHAT = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const SEARCH = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const TOOL = '01ARZ3NDEKTSV4RRFFQ69G5FA3';
const live = runtime.fetch;
const sent = vi.fn();

beforeEach(async () => {
  await strictI18n();
  granted = () => true;
  sent.mockReset();
  runtime.fetch = async (input) => {
    const { pathname } = new URL(String(input), 'http://gateway.test');
    const items =
      pathname === '/admin/v1/model-groups' ? [{ id: CHAT, name: 'chat' }] : pathname === '/admin/v1/mcp-servers' ? [{ id: SEARCH, name: 'search' }] : [];
    return new Response(JSON.stringify({ items, next_cursor: null }), { status: 200, headers: { 'content-type': 'application/json' } });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

function Harness({ start, required, removable, ofTag }: { start: string; required: boolean; removable: boolean; ofTag: boolean }) {
  const [value, setValue] = useState(start);
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        sent(value === '' ? undefined : JSON.parse(value));
      }}
    >
      <LimitPolicyInput label="Limits" value={value} onChange={setValue} required={required} removable={removable} ofTag={ofTag} invalid={false} />
      <button type="submit">Save</button>
      <output data-testid="value">{value}</output>
    </form>
  );
}

function open(given: { start?: unknown; required?: boolean; removable?: boolean; ofTag?: boolean } = {}) {
  const { start, required = false, removable = false, ofTag = false } = given;
  render(<Harness start={start === undefined ? '' : JSON.stringify(start)} required={required} removable={removable} ofTag={ofTag} />);
  return userEvent.setup();
}

const field = (name: string | RegExp) => screen.getByLabelText<HTMLInputElement>(name);
const own = (name: string) => within(screen.getByRole('group', { name }));
const held = () => {
  const text = screen.getByTestId('value').textContent;
  return text === '' ? undefined : (JSON.parse(text) as unknown);
};
const save = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole('button', { name: 'Save' }));

describe('the limits of a policy', () => {
  it('are sent as the gateway has them, and only those that are filled in', async () => {
    const user = open();
    await user.type(field('Budget'), '100.10');
    expect(held()).toEqual({ budget: { hard_limit: '100.10', period: 'month' } });
    await user.type(field('Warn me at'), '80');
    await user.selectOptions(field('Budget period'), 'day');
    await user.type(field('Requests a minute'), '60');
    await user.type(field('Tokens a minute'), '1000');
    await user.type(field('Tokens a day'), '20000');
    await user.type(field('Requests at the same time'), '4');
    await user.type(field('Tokens waiting in batches'), '500');
    await user.selectOptions(field('What counts as a token'), 'output');
    await user.selectOptions(field('When the rates apply'), 'on_upstream_pressure');
    await user.click(field('Count tokens read from a cache'));
    await save(user);
    expect(sent).toHaveBeenCalledWith({
      budget: { hard_limit: '100.10', soft_limit: '80', period: 'day' },
      rate: {
        rpm: 60,
        tpm: 1000,
        tpd: 20000,
        max_concurrency: 4,
        enqueued_tokens: 500,
        tpm_basis: 'output',
        enforce: 'on_upstream_pressure',
        count_cache_read: true,
      },
    });
  });

  it('are nothing at all when none is set, whatever else is chosen', async () => {
    const user = open();
    await user.selectOptions(field('Budget period'), 'day');
    await user.selectOptions(field('What counts as a token'), 'input');
    expect(held()).toBeUndefined();
    await user.type(field('Budget'), '0');
    expect(held()).toEqual({ budget: { hard_limit: '0', period: 'day' } });
    await user.clear(field('Budget'));
    expect(held()).toBeUndefined();
    expect(screen.getByText(/0 forbids every call/)).toBeInTheDocument();
  });

  it('are shown as they are, and stay so until one is changed', async () => {
    const start = {
      budget: { hard_limit: '12.5', soft_limit: null, period: 'week', note: 'kept' },
      rate: { rpm: null, tpm: 9, tpm_basis: 'total', max_concurrency: null, tpd: null, enforce: 'always', count_cache_read: false },
      resource_budgets: [],
      resource_rates: [],
      routing_budget: { max_budget: '3', period: '1d' },
      later: { any: 1 },
    };
    const user = open({ start });
    expect(field('Budget')).toHaveValue('12.5');
    expect(field('Budget period')).toHaveValue('week');
    expect(field('Tokens a minute')).toHaveValue(9);
    expect(held()).toEqual(start);
    await user.type(field('Requests a minute'), '7');
    expect(held()).toEqual({
      budget: { hard_limit: '12.5', period: 'week', note: 'kept' },
      rate: { rpm: 7, tpm: 9 },
      routing_budget: { max_budget: '3', period: '1d' },
      later: { any: 1 },
    });
  });

  it('that the gateway would refuse are refused here', async () => {
    const user = open();
    const refused = async (name: string, text: string) => {
      const input = field(name);
      await user.clear(input);
      await user.type(input, text);
      await save(user);
      expect(sent).not.toHaveBeenCalled();
      expect(input).toBeInvalid();
      await user.clear(input);
    };
    await refused('Budget', '-1');
    await refused('Budget', 'ten');
    await refused('Requests a minute', '-1');
    await refused('Requests a minute', '1.5');
    await user.type(field('Budget'), '9.99');
    await refused('Warn me at', '10');
    await user.type(field('Warn me at'), '9.99');
    await save(user);
    expect(sent).toHaveBeenCalledWith({ budget: { hard_limit: '9.99', soft_limit: '9.99', period: 'month' } });
  });
});

describe('the limits of one resource', () => {
  it('are for one that is chosen by its name', async () => {
    const user = open();
    await user.click(screen.getByRole('button', { name: 'Add a resource' }));
    const row = own('Resource 1');
    await user.click(row.getByLabelText('Model group'));
    await user.click(await screen.findByRole('option', { name: /^chat/ }));
    await user.type(row.getByLabelText('Budget'), '20');
    await user.type(row.getByLabelText('Requests a minute'), '5');
    await save(user);
    expect(sent).toHaveBeenCalledWith({
      resource_budgets: [[{ model_group: CHAT }, { hard_limit: '20', period: 'month' }]],
      resource_rates: [[{ model_group: CHAT }, { rpm: 5 }]],
    });
  });

  it('are refused without the resource, without a limit, and twice for the same', async () => {
    const user = open({ start: { resource_budgets: [[{ model_group: CHAT }, { hard_limit: '1', period: 'month' }]] } });
    await user.click(screen.getByRole('button', { name: 'Add a resource' }));
    const row = own('Resource 2');
    await user.type(row.getByLabelText('Budget'), '2');
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(row.getByLabelText('Model group')).toBeInvalid();

    await user.type(row.getByLabelText('Model group'), 'cha');
    fireEvent.blur(row.getByLabelText('Model group'));
    await save(user);
    expect(sent).not.toHaveBeenCalled();

    await user.clear(row.getByLabelText('Model group'));
    await user.type(row.getByLabelText('Model group'), 'chat');
    await user.tab();
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(row.getByLabelText<HTMLInputElement>('Model group').validationMessage).toBe('This resource is already in the list.');

    await user.selectOptions(row.getByLabelText('Resource kind'), 'mcp_server');
    await user.click(row.getByLabelText('MCP server'));
    await user.click(await screen.findByRole('option', { name: /^search/ }));
    await user.clear(row.getByLabelText('Budget'));
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(row.getByLabelText<HTMLInputElement>('Budget').validationMessage).toBe('Set at least one limit for the resource.');
    await user.type(row.getByLabelText('Tokens a day'), '8');
    await save(user);
    expect(sent).toHaveBeenCalledWith({
      resource_budgets: [[{ model_group: CHAT }, { hard_limit: '1', period: 'month' }]],
      resource_rates: [[{ mcp_server: SEARCH }, { tpd: 8 }]],
    });
  });

  it('go with it', async () => {
    const user = open({
      start: {
        resource_budgets: [[{ model_group: CHAT }, { hard_limit: '1', period: 'month' }]],
        resource_rates: [[{ mcp_server: SEARCH }, { rpm: 1 }]],
      },
    });
    expect(await screen.findByDisplayValue('chat')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Remove resource 1' }));
    expect(held()).toEqual({ resource_rates: [[{ mcp_server: SEARCH }, { rpm: 1 }]] });
    expect(own('Resource 1').getByLabelText('MCP server')).toBeInTheDocument();
  });

  it('take an id where the gateway lists none, or none to this caller', async () => {
    granted = () => false;
    const user = open();
    await user.click(screen.getByRole('button', { name: 'Add a resource' }));
    const row = own('Resource 1');
    expect(row.getByLabelText('Model group')).not.toHaveAttribute('role');
    await user.selectOptions(row.getByLabelText('Resource kind'), 'mcp_tool');
    await user.type(row.getByLabelText('Identifier'), 'half');
    await user.type(row.getByLabelText('Budget'), '3');
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    await user.clear(row.getByLabelText('Identifier'));
    await user.type(row.getByLabelText('Identifier'), TOOL);
    await save(user);
    expect(sent).toHaveBeenCalledWith({ resource_budgets: [[{ mcp_tool: TOOL }, { hard_limit: '3', period: 'month' }]] });
  });
});

describe('the routing budget', () => {
  it('is only asked for of a tag', async () => {
    open();
    expect(screen.queryByRole('group', { name: 'Routing budget' })).toBeNull();
    cleanup();
    const user = open({ ofTag: true });
    const routing = own('Routing budget');
    await user.type(routing.getByLabelText('Amount'), '0');
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    await user.clear(routing.getByLabelText('Amount'));
    await user.type(routing.getByLabelText('Amount'), '7.5');
    await user.clear(routing.getByLabelText('Every'));
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    await user.type(routing.getByLabelText('Every'), '30');
    await user.selectOptions(routing.getByLabelText('Unit'), 'd');
    await save(user);
    expect(sent).toHaveBeenCalledWith({ routing_budget: { max_budget: '7.5', period: '30d' } });
  });

  it('is read back from a tag', () => {
    open({ ofTag: true, start: { routing_budget: { max_budget: '4', period: '2mo' } } });
    const routing = own('Routing budget');
    expect(routing.getByLabelText('Amount')).toHaveValue('4');
    expect(routing.getByLabelText('Every')).toHaveValue(2);
    expect(routing.getByLabelText('Unit')).toHaveValue('mo');
  });
});

describe('taking every limit away', () => {
  it('is said, not done by leaving the form empty', async () => {
    open();
    expect(screen.queryByLabelText('Remove every limit')).toBeNull();
    cleanup();
    const user = open({ removable: true, required: true });
    await user.type(field('Budget'), '5');
    await user.click(field('Remove every limit'));
    expect(screen.queryByLabelText('Budget')).toBeNull();
    await save(user);
    expect(sent).toHaveBeenCalledWith(null);
    await user.click(field('Remove every limit'));
    expect(field('Budget')).toHaveValue('5');
  });
});

describe('the policy as JSON', () => {
  it('is the same one, and what the form does not know stays in it', async () => {
    const user = open();
    await user.type(field('Budget'), '5');
    await user.click(screen.getByRole('button', { name: 'Edit as JSON' }));
    const text = field('Limits');
    expect(JSON.parse(text.value)).toEqual({ budget: { hard_limit: '5', period: 'month' } });
    fireEvent.change(text, { target: { value: '{"budget":{"hard_limit":"6","period":"month"},"later":1}' } });
    await user.click(screen.getByRole('button', { name: 'Edit in the form' }));
    expect(field('Budget')).toHaveValue('6');
    await user.type(field('Budget'), '0');
    expect(held()).toEqual({ budget: { hard_limit: '60', period: 'month' }, later: 1 });
  });

  it('that is broken, or of another shape, does not go back into the form', async () => {
    const user = open();
    await user.click(screen.getByRole('button', { name: 'Edit as JSON' }));
    fireEvent.change(field('Limits'), { target: { value: '{"budget":' } });
    expect(screen.getByRole('button', { name: 'Edit in the form' })).toBeDisabled();
    expect(screen.getByText('The form cannot show this text: it is no limit policy.')).toBeInTheDocument();
    cleanup();

    const start = { resource_budgets: { not: 'a list' } };
    open({ start });
    await waitFor(() => expect(field('Limits').value).toBe(JSON.stringify(start)));
    expect(held()).toEqual(start);
  });
});
