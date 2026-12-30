import { cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { strictI18n } from '../../test/harness';
import { NamePicker } from './NamePicker';
import type { NameOption } from './NamePicker';
import type { Load } from './useLoad';

const plain = (...names: string[]): NameOption[] => names.map((name) => ({ value: name, name }));
const ready = (data: readonly NameOption[]): Load<readonly NameOption[]> => ({ status: 'ready', data });

const MODELS = ready(plain('gpt-4o', 'gpt-4o-mini', 'mistral-small'));

beforeEach(async () => {
  await strictI18n();
});

afterEach(cleanup);

function Harness({
  start = '',
  options = MODELS,
  free = true,
  onOpen,
  onAdd,
}: {
  start?: string;
  options?: Load<readonly NameOption[]>;
  free?: boolean;
  onOpen?: () => void;
  onAdd?: (value: string) => void;
}) {
  const [value, setValue] = useState(start);
  return (
    <form onSubmit={(event) => event.preventDefault()}>
      <label htmlFor="model">Model</label>
      <NamePicker
        id="model"
        label="Models"
        value={value}
        onChange={setValue}
        options={options}
        free={free}
        onOpen={onOpen}
        onAdd={
          onAdd === undefined
            ? undefined
            : (added) => {
                onAdd(added);
                setValue('');
              }
        }
        required={false}
        invalid={false}
      />
      <span data-testid="value">{value}</span>
      <button type="submit">Save</button>
    </form>
  );
}

const field = () => screen.getByLabelText<HTMLInputElement>('Model');
const listed = () => screen.queryAllByRole('option').map((option) => option.firstChild?.textContent);
const said = () => screen.getByRole('status').textContent;
const value = () => screen.getByTestId('value').textContent;

describe('NamePicker', () => {
  it('says that it was opened once, and lists all there is although it holds a value', async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    render(<Harness start="mistral-small" onOpen={onOpen} />);
    expect(onOpen).not.toHaveBeenCalled();

    await user.click(field());
    await user.click(field());
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('listbox', { name: 'Models' })).toBeInTheDocument();
    expect(listed()).toEqual(['gpt-4o', 'gpt-4o-mini', 'mistral-small']);
    expect(screen.getByRole('option', { name: 'mistral-small' })).toHaveAttribute('aria-selected', 'true');
  });

  it('narrows the list by what is typed, and takes an entry with the arrow keys and Enter', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.type(field(), 'GPT');
    expect(listed()).toEqual(['gpt-4o', 'gpt-4o-mini']);
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(field()).toHaveAttribute('aria-activedescendant', 'model-1');
    await user.keyboard('{Enter}');
    expect(value()).toBe('gpt-4o-mini');
    expect(screen.queryByRole('listbox')).toBeNull();
  });

  it('keeps what is typed as it is where any name will do', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.type(field(), 'GPT-4O');
    await user.tab();
    expect(value()).toBe('GPT-4O');

    await user.clear(field());
    await user.type(field(), 'my-own-model');
    expect(listed()).toEqual([]);
    expect(said()).toBe('Not in the list. It is used as you typed it.');
    await user.tab();
    expect(value()).toBe('my-own-model');
  });

  it('turns a name that is typed in full into its value where only an entry will do', async () => {
    const user = userEvent.setup();
    render(<Harness free={false} options={ready([{ value: 'openai', name: 'OpenAI', detail: 'openai, azure', words: ['azure'] }])} />);
    await user.type(field(), 'AZURE');
    expect(listed()).toEqual(['OpenAI']);
    await user.tab();
    expect(value()).toBe('openai');
    expect(field()).toHaveValue('OpenAI');
  });

  it('shows the name of a value that is no entry any more as it is', () => {
    render(<Harness start="retired-model" />);
    expect(field()).toHaveValue('retired-model');
  });

  it('is a plain text field when the entries cannot be read', async () => {
    const user = userEvent.setup();
    render(<Harness options={{ status: 'error', error: new Error('no') }} />);
    expect(field()).not.toHaveAttribute('role');
    await user.type(field(), 'gpt');
    expect(screen.queryByRole('listbox')).toBeNull();
    expect(value()).toBe('gpt');
  });

  it('draws no more than 200 entries and says so; typing finds the others', async () => {
    const user = userEvent.setup();
    render(<Harness options={ready(plain(...Array.from({ length: 250 }, (_, n) => `model-${String(n).padStart(3, '0')}`)))} />);
    await user.click(field());
    expect(listed()).toHaveLength(200);
    expect(said()).toBe('Only the first 200 are listed');
    await user.type(field(), 'model-24');
    expect(listed()).toHaveLength(10);
    expect(listed()[9]).toBe('model-249');
    expect(said()).toBe('');
  });

  it('adds to a list: an entry, or with Enter what is typed, and stays open for the next', async () => {
    const user = userEvent.setup();
    const onAdd = vi.fn();
    render(<Harness onAdd={onAdd} />);
    expect(screen.queryByRole('listbox')).toBeNull();
    await user.click(field());
    await user.click(screen.getByRole('option', { name: 'gpt-4o' }));
    expect(onAdd).toHaveBeenLastCalledWith('gpt-4o');
    expect(field()).toHaveValue('');
    expect(screen.getByRole('listbox')).toBeInTheDocument();

    // One entry is left of what was typed, and it is not what was typed.
    await user.type(field(), 'mistral{Enter}');
    expect(onAdd).toHaveBeenLastCalledWith('mistral');
    await user.type(field(), '  gpt-4o-mini {Enter}');
    expect(onAdd).toHaveBeenLastCalledWith('gpt-4o-mini');
    expect(onAdd).toHaveBeenCalledTimes(3);
  });

  it('adds nothing with Enter in an empty field, which then sends the form', async () => {
    const user = userEvent.setup();
    const onAdd = vi.fn();
    const sent = vi.fn();
    render(
      <div onSubmit={sent}>
        <Harness onAdd={onAdd} />
      </div>,
    );
    await user.click(field());
    await user.keyboard('{Enter}');
    expect(onAdd).not.toHaveBeenCalled();
    expect(sent).toHaveBeenCalledTimes(1);
    await user.type(field(), 'gpt-4o{Enter}');
    expect(onAdd).toHaveBeenCalledTimes(1);
    expect(sent).toHaveBeenCalledTimes(1);
  });
});
