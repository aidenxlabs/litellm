import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n } from '../../test/harness';
import { ProviderPicker } from './ProviderPicker';

interface Entry {
  id: string;
  aliases: readonly string[];
}

const DEFAULT_PROVIDERS: readonly Entry[] = [
  { id: 'vertex_ai', aliases: ['google_vertex'] },
  { id: 'openai', aliases: [] },
  { id: 'azure_openai', aliases: ['azure'] },
  { id: 'bedrock', aliases: ['bedrock_converse'] },
  { id: 'bedrock_agents', aliases: [] },
];

const live = runtime.fetch;
let asked: string[] = [];
let served: readonly Entry[] = DEFAULT_PROVIDERS;
let status = 200;

beforeEach(async () => {
  await strictI18n();
  asked = [];
  served = DEFAULT_PROVIDERS;
  status = 200;
  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    asked.push(`${url.pathname}${url.search}`);
    if (url.pathname === '/admin/v1/meta/providers') {
      const body = status === 200 ? { providers: served } : { error: { code: 'internal', message: 'boom', details: null } };
      return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
    }
    return new Response('{}', { status: 404 });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

function Harness({
  start = '',
  required = false,
  invalid = false,
  placeholder,
  onChoose,
}: {
  start?: string;
  required?: boolean;
  invalid?: boolean;
  placeholder?: string;
  onChoose?: (id: string) => void;
}) {
  const [value, setValue] = useState(start);
  return (
    <div>
      <label htmlFor="provider-field">Provider</label>
      <ProviderPicker
        id="provider-field"
        value={value}
        onChange={setValue}
        onChoose={onChoose}
        required={required}
        invalid={invalid}
        placeholder={placeholder}
      />
      <span data-testid="current-value">{value}</span>
    </div>
  );
}

const field = () => screen.getByLabelText<HTMLInputElement>('Provider');
const optionIds = () => screen.queryAllByRole('option').map((el) => el.firstChild?.textContent);
const currentValue = () => screen.getByTestId('current-value').textContent;

describe('ProviderPicker', () => {
  it('fetches providers lazily on open, sorts by id with aliases, and chooses canonical id', async () => {
    const user = userEvent.setup();
    render(<Harness required placeholder="Choose one" />);

    expect(asked).toEqual([]);
    expect(field()).toHaveAttribute('role', 'combobox');
    expect(field()).toHaveAttribute('placeholder', 'Choose one');

    await user.click(field());
    expect(asked).toEqual(['/admin/v1/meta/providers']);
    await waitFor(() =>
      expect(optionIds()).toEqual(['azure_openai', 'bedrock', 'bedrock_agents', 'openai', 'vertex_ai']),
    );
    expect(screen.getByRole('option', { name: /azure_openai/ })).toHaveTextContent('azure_openai azure');
    expect(screen.getByRole('option', { name: /^openai$/ })).toHaveTextContent('openai');

    await user.click(screen.getByRole('option', { name: /azure_openai/ }));
    expect(currentValue()).toBe('azure_openai');
    expect(field()).toHaveValue('azure_openai');
    expect(screen.queryByRole('listbox')).toBeNull();
  });

  it('lists every provider when reopened on a chosen id, then filters by id and alias as typed', async () => {
    const user = userEvent.setup();
    render(<Harness start="openai" />);

    await user.click(field());
    await waitFor(() =>
      expect(optionIds()).toEqual(['azure_openai', 'bedrock', 'bedrock_agents', 'openai', 'vertex_ai']),
    );
    expect(screen.getByRole('option', { name: /^openai$/ })).toHaveAttribute('aria-selected', 'true');

    await user.clear(field());
    await user.type(field(), 'CONVERSE');
    expect(optionIds()).toEqual(['bedrock']);

    await user.clear(field());
    await user.type(field(), 'nobody');
    expect(optionIds()).toEqual([]);
    expect(screen.getByRole('status')).toHaveTextContent('Nothing matches.');
    expect(screen.getByRole('status').textContent).not.toContain('paste');

    cleanup();
    served = [];
    render(<Harness />);
    await user.click(field());
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('There are none yet.'));
  });

  it('navigates with arrow keys, ignores IME Enter, normalizes unique exact id or alias on Enter and blur, and contains Escape', async () => {
    const user = userEvent.setup();
    const onParentEscape = vi.fn();
    render(
      <div onKeyDown={(e) => { if (!e.defaultPrevented && e.key === 'Escape') onParentEscape(); }}>
        <Harness />
      </div>,
    );

    // ArrowDown opens and highlights first entry; IME Enter is ignored; real Enter selects.
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    await waitFor(() => expect(optionIds()).toHaveLength(5));
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    fireEvent.keyDown(field(), { key: 'Enter', keyCode: 229 });
    expect(currentValue()).toBe('');
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(currentValue()).toBe('azure_openai');

    // Unique exact alias normalizes on blur.
    await user.clear(field());
    await user.type(field(), 'google_vertex');
    fireEvent.blur(field());
    expect(currentValue()).toBe('vertex_ai');
    expect(field()).toHaveValue('vertex_ai');

    // Ambiguous substring stays as typed on blur.
    await user.clear(field());
    await user.type(field(), 'bed');
    expect(optionIds()).toEqual(['bedrock', 'bedrock_agents']);
    fireEvent.blur(field());
    expect(currentValue()).toBe('bed');

    // Escape closes the open listbox and calls preventDefault so an enclosing drawer stays open.
    await user.click(field());
    expect(screen.getByRole('listbox')).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(onParentEscape).not.toHaveBeenCalled();
  });

  it('opens immediately and commits through onChoose when used as a standalone chooser', async () => {
    const user = userEvent.setup();
    const chosen = vi.fn();
    render(<Harness onChoose={chosen} />);

    await waitFor(() => expect(optionIds()).toHaveLength(5));
    await user.type(field(), 'azure');
    await user.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith('azure_openai');
  });

  it('does not auto-select a sole provider on empty Enter, and trims unlisted text in standalone mode', async () => {
    served = [{ id: 'openai', aliases: [] }];
    const user = userEvent.setup();
    const chosen = vi.fn();
    render(<Harness onChoose={chosen} />);

    await waitFor(() => expect(optionIds()).toEqual(['openai']));
    const emptyEnter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    field().dispatchEvent(emptyEnter);
    expect(emptyEnter.defaultPrevented).toBe(false);
    expect(chosen).not.toHaveBeenCalled();

    await user.type(field(), '  legacy_provider  ');
    await user.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith('legacy_provider');
  });

  it('falls back to a plain text input when the provider list request fails', async () => {
    status = 500;
    const user = userEvent.setup();
    render(<Harness placeholder="Choose one" />);

    await user.click(field());
    await waitFor(() => expect(field()).not.toHaveAttribute('role', 'combobox'));
    expect(screen.queryByRole('listbox')).toBeNull();

    await user.type(field(), 'custom_provider');
    expect(currentValue()).toBe('custom_provider');
  });
});
