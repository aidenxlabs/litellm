import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n, strictI18nFor } from '../../test/harness';
import { ProviderPicker } from './ProviderPicker';
import type { Provider, ProviderRetirement } from './ProviderPicker';
import type { Load } from './useLoad';

const provider = (id: string, display_name: string, aliases: readonly string[] = []): Provider => ({
  id,
  display_name,
  base_url: null,
  aliases,
  credentials: [],
  deployment_fields: [],
  caller_credential: 'deployment',
  regions: [],
  retirement: null,
});

const DEFAULT_PROVIDERS: readonly Provider[] = [
  provider('vertex_ai', 'Google Vertex AI', ['google_vertex']),
  provider('openai', 'OpenAI'),
  provider('azure_openai', 'Azure OpenAI', ['azure']),
  provider('bedrock', 'Amazon Bedrock', ['bedrock_converse']),
  provider('bedrock_agents', 'Bedrock Agents'),
];
const NAMES = ['Amazon Bedrock', 'Azure OpenAI', 'Bedrock Agents', 'Google Vertex AI', 'OpenAI'];

const live = runtime.fetch;
let asked: string[] = [];
let served: readonly Provider[] = DEFAULT_PROVIDERS;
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
  providers,
  describedBy,
}: {
  start?: string;
  required?: boolean;
  invalid?: boolean;
  placeholder?: string;
  onChoose?: (id: string) => void;
  providers?: Load<readonly Provider[]>;
  describedBy?: string;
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
        providers={providers}
        required={required}
        invalid={invalid}
        placeholder={placeholder}
        describedBy={describedBy}
      />
      <span data-testid="current-value">{value}</span>
    </div>
  );
}

const field = () => screen.getByLabelText<HTMLInputElement>('Provider');
const names = () => screen.queryAllByRole('option').map((el) => el.firstChild?.textContent);
const currentValue = () => screen.getByTestId('current-value').textContent;

describe('ProviderPicker', () => {
  it('fetches providers lazily on open, sorts by name with ids and aliases, and chooses canonical id', async () => {
    const user = userEvent.setup();
    render(<Harness required placeholder="Choose one" />);

    expect(asked).toEqual([]);
    expect(field()).toHaveAttribute('role', 'combobox');
    expect(field()).toHaveAttribute('placeholder', 'Choose one');

    await user.click(field());
    expect(asked).toEqual(['/admin/v1/meta/providers']);
    await waitFor(() => expect(names()).toEqual(NAMES));
    expect(screen.getByRole('option', { name: 'Azure OpenAI azure_openai, azure' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: 'OpenAI openai' })).toBeInTheDocument();

    await user.click(screen.getByRole('option', { name: /azure_openai/ }));
    expect(currentValue()).toBe('azure_openai');
    expect(field()).toHaveValue('Azure OpenAI');
    expect(screen.queryByRole('listbox')).toBeNull();
  });

  it('lists every provider when reopened on a chosen id, then filters by name, id and alias as typed', async () => {
    const user = userEvent.setup();
    render(<Harness start="openai" />);

    await user.click(field());
    await waitFor(() => expect(names()).toEqual(NAMES));
    expect(field()).toHaveValue('OpenAI');
    expect(screen.getByRole('option', { name: 'OpenAI openai' })).toHaveAttribute('aria-selected', 'true');

    await user.clear(field());
    await user.type(field(), 'CONVERSE');
    expect(names()).toEqual(['Amazon Bedrock']);

    await user.clear(field());
    await user.type(field(), 'google v');
    expect(names()).toEqual(['Google Vertex AI']);

    await user.clear(field());
    await user.type(field(), 'vertex_');
    expect(names()).toEqual(['Google Vertex AI']);

    await user.clear(field());
    await user.type(field(), 'nobody');
    expect(names()).toEqual([]);
    expect(screen.getByRole('status')).toHaveTextContent('Nothing matches.');
    expect(screen.getByRole('status').textContent).not.toContain('paste');

    cleanup();
    served = [];
    render(<Harness />);
    await user.click(field());
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('There are none yet.'));
  });

  it('navigates with arrow keys, ignores IME Enter, normalizes unique exact name, id or alias on Enter and blur, and contains Escape', async () => {
    const user = userEvent.setup();
    const onParentEscape = vi.fn();
    render(
      <div onKeyDown={(e) => { if (!e.defaultPrevented && e.key === 'Escape') onParentEscape(); }}>
        <Harness />
      </div>,
    );

    // ArrowDown opens and highlights first entry; IME Enter is ignored; real Enter selects.
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    await waitFor(() => expect(names()).toHaveLength(5));
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    fireEvent.keyDown(field(), { key: 'Enter', keyCode: 229 });
    expect(currentValue()).toBe('');
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(currentValue()).toBe('bedrock');

    // Unique exact alias normalizes on blur.
    await user.clear(field());
    await user.type(field(), 'google_vertex');
    fireEvent.blur(field());
    expect(currentValue()).toBe('vertex_ai');
    expect(field()).toHaveValue('Google Vertex AI');

    // So does a name, however it is written.
    await user.clear(field());
    await user.type(field(), 'azure openai');
    fireEvent.blur(field());
    expect(currentValue()).toBe('azure_openai');

    // Ambiguous substring stays as typed on blur.
    await user.clear(field());
    await user.type(field(), 'bed');
    expect(names()).toEqual(['Amazon Bedrock', 'Bedrock Agents']);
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

    await waitFor(() => expect(names()).toHaveLength(5));
    await user.type(field(), 'azure');
    await user.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith('azure_openai');
  });

  it('does not auto-select a sole provider on empty Enter, and trims unlisted text in standalone mode', async () => {
    served = [provider('openai', 'OpenAI')];
    const user = userEvent.setup();
    const chosen = vi.fn();
    render(<Harness onChoose={chosen} />);

    await waitFor(() => expect(names()).toEqual(['OpenAI']));
    const emptyEnter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    field().dispatchEvent(emptyEnter);
    expect(emptyEnter.defaultPrevented).toBe(false);
    expect(chosen).not.toHaveBeenCalled();

    await user.type(field(), '  legacy_provider  ');
    await user.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith('legacy_provider');
  });

  it('takes the providers a form has read, and asks for none itself', async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Harness start="openai" providers={{ status: 'loading' }} />);
    expect(field()).toHaveAttribute('role', 'combobox');
    expect(field()).toHaveValue('openai');

    // What was chosen before has its name without the list being opened.
    rerender(<Harness start="openai" providers={{ status: 'ready', data: DEFAULT_PROVIDERS }} />);
    expect(field()).toHaveValue('OpenAI');
    await user.click(field());
    expect(names()).toHaveLength(5);

    rerender(<Harness start="openai" providers={{ status: 'error', error: new Error('no') }} />);
    expect(field()).not.toHaveAttribute('role', 'combobox');
    expect(asked).toEqual([]);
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

describe('a provider whose service ends', () => {
  const ending = (id: string, display_name: string, retirement: ProviderRetirement): Provider => ({ ...provider(id, display_name), retirement });
  const ENDING: readonly Provider[] = [
    ending('clarifai', 'Clarifai', { kind: 'unreachable', checked: '2026-12-30' }),
    ending('github', 'GitHub Models', { kind: 'announced', on: '2026-07-30' }),
    ending('google_pse', 'Google PSE', { kind: 'announced', on: '2027-01-01' }),
    ending('lambda_ai', 'Lambda AI', { kind: 'announced', on: null }),
    provider('openai', 'OpenAI'),
  ];

  const today = (now: string) => vi.useFakeTimers({ toFake: ['Date'], now: new Date(now) });
  afterEach(() => {
    vi.useRealTimers();
  });

  it.each([
    ['google_pse', '2026-12-31T23:59:59Z', 'Shuts down on 2027-01-01', '将于 2027-01-01 停用'],
    ['google_pse', '2027-01-01T00:00:00Z', 'Shut down', '已停服'],
    ['google_pse', '2027-03-01T12:00:00Z', 'Shut down', '已停服'],
    ['github', '2026-12-31T12:00:00Z', 'Shut down', '已停服'],
    ['lambda_ai', '2026-12-31T12:00:00Z', 'Shut down by the provider', '官方已停服'],
    [
      'clarifai',
      '2026-12-31T12:00:00Z',
      'The API can no longer be reached (checked 2026-12-30)',
      '接口已无法访问（2026-12-30 核对）',
    ],
  ])('is said to: %s at %s', async (id, now, english, chinese) => {
    today(now);
    render(<Harness start={id} providers={{ status: 'ready', data: ENDING }} />);
    expect(field()).toHaveAccessibleDescription(english);
    cleanup();
    await strictI18nFor('zh-CN');
    render(<Harness start={id} providers={{ status: 'ready', data: ENDING }} />);
    expect(field()).toHaveAccessibleDescription(chinese);
  });

  it('is listed and can be chosen all the same, and is said to end once it is', async () => {
    today('2026-12-31T12:00:00Z');
    served = ENDING;
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(field());
    await waitFor(() => expect(names()).toEqual(ENDING.map(({ display_name }) => display_name)));
    expect(screen.queryByText('Shut down')).toBeNull();

    await user.click(screen.getByRole('option', { name: /^GitHub Models/ }));
    expect(currentValue()).toBe('github');
    expect(screen.getByText('Shut down')).toBeInTheDocument();

    await user.click(field());
    await user.click(screen.getByRole('option', { name: /^OpenAI/ }));
    expect(currentValue()).toBe('openai');
    expect(screen.queryByText('Shut down')).toBeNull();
    expect(field()).not.toHaveAttribute('aria-describedby');
  });

  it('is said to beside what else describes the field', () => {
    today('2026-12-31T12:00:00Z');
    render(
      <>
        <p id="own">For chat only.</p>
        <Harness start="github" describedBy="own" providers={{ status: 'ready', data: ENDING }} />
      </>,
    );
    expect(field()).toHaveAccessibleDescription('For chat only. Shut down');
  });
});
