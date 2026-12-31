import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import type { ComponentProps } from 'react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import { strictI18n } from '../test/harness';
import { JsonEditor, JsonInline, JsonText, JsonValue } from './Json';

const NO_COMMA = '{\n  "name": "ci-bot",\n  "team_id": "01MA"\n  "scopes": []\n}';
const SAID = 'Line 4, column 3: a comma is missing before "scopes".';

type Props = Partial<ComponentProps<typeof JsonEditor>>;

/** The editor with its label and somebody who holds its text. */
function Held({ start, ...rest }: { start: string } & Props) {
  const [text, setText] = useState(start);
  return (
    <>
      <label htmlFor="doc">Doc</label>
      <JsonEditor id="doc" value={text} onChange={setText} {...rest} />
    </>
  );
}

const box = () => screen.getByLabelText<HTMLTextAreaElement>('Doc');
const write = (value: string) => fireEvent.change(box(), { target: { value } });
const pause = () => act(() => vi.advanceTimersByTime(500));
const format = () => screen.queryByRole('button', { name: 'Format' });
const marked = () => [...document.querySelectorAll('.json-line[data-tone]')].map((line) => [line.textContent, line.getAttribute('data-tone')]);

beforeAll(strictI18n);
beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('JsonEditor', () => {
  it('says what is wrong once the reader pauses, marks the line, and takes it back when it is right', () => {
    render(<Held start="{}" />);
    write(NO_COMMA);
    expect(screen.queryByText(SAID)).toBeNull();
    pause();
    expect(screen.getByText(SAID)).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(marked()).toEqual([['  "scopes": []\n', 'error']]);
    expect(box()).toHaveAttribute('aria-invalid', 'true');
    expect(box()).toHaveAccessibleDescription(SAID);
    // From then on it follows what is typed.
    write(`\n${NO_COMMA}`);
    expect(screen.getByText(SAID.replace('4', '5'))).toBeInTheDocument();
    write('{"a": 1}');
    expect(document.querySelector('#doc-wrong')).toBeNull();
    expect(marked()).toEqual([]);
    expect(box()).toHaveAttribute('aria-invalid', 'false');
    expect(box()).not.toHaveAttribute('aria-describedby');
  });

  it('says at once, as an alert, what a try to send it found', () => {
    render(<Held start={NO_COMMA} wrong="No good." describedBy="hint" />);
    expect(screen.getByRole('alert')).toHaveTextContent(SAID);
    expect(screen.queryByText('No good.')).toBeNull();
    expect(box().getAttribute('aria-describedby')).toBe('hint doc-wrong');
    cleanup();
    render(<Held start="" wrong="No good." />);
    expect(screen.getByRole('alert')).toHaveTextContent('No good.');
  });

  it('waits for a pause again once the text is changed, whatever its page still says of it', () => {
    const { unmount } = render(<Held start={NO_COMMA} wrong="No good." />);
    expect(screen.getByRole('alert')).toHaveTextContent(SAID);
    pause();
    write(`\n${NO_COMMA}`);
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByText(SAID.replace('4', '5'))).toBeInTheDocument();
    unmount();

    // A form that was tried once calls a field wrong with the very letter that makes it no JSON.
    function Tried() {
      const [text, setText] = useState('');
      return <JsonEditor id="doc" value={text} onChange={setText} wrong={text === '{' ? 'No good.' : undefined} />;
    }
    render(<Tried />);
    fireEvent.change(document.querySelector('textarea') as HTMLElement, { target: { value: '{' } });
    expect(document.querySelector('#doc-wrong')).toBeNull();
    pause();
    expect(screen.getByText('Line 1, column 2: the { on line 1 is never closed.')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('waits for a pause before an error takes the place of a warning', () => {
    render(<Held start={'{"a": 1, "a": 2}'} />);
    expect(document.querySelector('[data-tone="warning"]')).not.toBeNull();
    write('{"a": 1, "a": 2,}');
    expect(document.querySelector('[data-tone]')).toBeNull();
    pause();
    expect(screen.getByText('Line 1, column 16: remove the comma before }.')).toBeInTheDocument();
  });

  it('starts the next line below this one, and leaves the other keys and the input method alone', () => {
    const typed = vi.fn(() => true);
    document.execCommand = typed;
    try {
      render(<Held start="{" />);
      box().setSelectionRange(1, 1);
      // Safari tells only by its code of the Enter that ends what an input method composes.
      expect(fireEvent.keyDown(box(), { key: 'Enter', keyCode: 229 })).toBe(true);
      expect(fireEvent.keyDown(box(), { key: 'Enter', isComposing: true })).toBe(true);
      expect(fireEvent.keyDown(box(), { key: 'Tab' })).toBe(true);
      expect(typed).not.toHaveBeenCalled();
      expect(fireEvent.keyDown(box(), { key: 'Enter' })).toBe(false);
      expect(typed).toHaveBeenCalledExactlyOnceWith('insertText', false, '\n  ');
    } finally {
      Reflect.deleteProperty(document, 'execCommand');
    }
  });

  it('has the browser type what it lays out, but not so many lines that the page would stand still', () => {
    const typed = vi.fn(() => true);
    document.execCommand = typed;
    try {
      render(<Held key="few" start="[1]" />);
      fireEvent.click(format() as HTMLElement);
      expect(typed).toHaveBeenCalledExactlyOnceWith('insertText', false, '[\n  1\n]');
      cleanup();
      const many = Array.from({ length: 1000 }, (_, at) => at);
      render(<Held key="many" start={JSON.stringify(many)} />);
      fireEvent.click(format() as HTMLElement);
      expect(typed).toHaveBeenCalledOnce();
      expect(box()).toHaveValue(JSON.stringify(many, null, 2));
    } finally {
      Reflect.deleteProperty(document, 'execCommand');
    }
  });

  it('says nothing of an empty text of its own accord', () => {
    render(<Held start="" />);
    pause();
    expect(document.querySelector('#doc-wrong')).toBeNull();
    expect(format()).toBeDisabled();
  });

  it('points at the value its page has something to say of', () => {
    const judge = (value: unknown) =>
      typeof (value as { on?: unknown }).on === 'boolean' ? undefined : { path: 'on.off', message: 'It must be true or false.' };
    const { rerender } = render(<Held key="a" start={'{\n  "on": 5\n}'} judge={judge} />);
    pause();
    expect(screen.getByText('Line 2, column 9: It must be true or false.')).toBeInTheDocument();
    expect(marked()).toEqual([['  "on": 5\n', 'warning']]);
    expect(box()).toHaveAttribute('aria-invalid', 'false');
    rerender(<Held key="b" start={'{\n  "on": 5\n}'} judge={judge} wrong="It must be true or false." />);
    expect(screen.getByRole('alert')).toHaveTextContent('Line 2, column 9: It must be true or false.');
    expect(marked()).toEqual([['  "on": 5\n', 'error']]);
  });

  it('warns of a name that is given twice', () => {
    render(<Held start={'{"a": 1,\n"a": 2}'} />);
    pause();
    expect(screen.getByText('Line 2, column 1: "a" was already given on line 1: only the last one counts.')).toBeInTheDocument();
    expect(marked()).toEqual([['"a": 2}', 'warning']]);
    expect(box()).toHaveAttribute('aria-invalid', 'false');
  });

  it('takes the reader to what is wrong', () => {
    render(<Held start={NO_COMMA} />);
    pause();
    fireEvent.click(screen.getByRole('button', { name: SAID }));
    expect(box()).toHaveFocus();
    expect(box().selectionStart).toBe(NO_COMMA.indexOf('"scopes"'));
  });

  it('lays the text out, and not while something is wrong with it', () => {
    render(<Held start={'{"id":12345678901234567890}'} />);
    fireEvent.click(screen.getByRole('button', { name: 'Format' }));
    expect(box()).toHaveValue('{\n  "id": 12345678901234567890\n}');
    write('{');
    expect(format()).toBeDisabled();
  });

  it('follows a text that is changed from outside', () => {
    const change = () => undefined;
    const { rerender } = render(<JsonEditor id="doc" value="{" onChange={change} />);
    expect(document.querySelector('#doc-wrong')).not.toBeNull();
    rerender(<JsonEditor id="doc" value={'{"a": 1}'} onChange={change} />);
    expect(document.querySelector('textarea')).toHaveValue('{"a": 1}');
    expect(document.querySelector('#doc-wrong')).toBeNull();
  });

  it('only shows a text that cannot be changed', () => {
    render(<Held start={'{"a": 1, "a": 2}'} readOnly />);
    pause();
    expect(box()).toHaveAttribute('readonly');
    expect(format()).toBeNull();
    expect(document.querySelector('#doc-wrong')).toBeNull();
  });

  it('has the tools of its page before its own, for a text that cannot be changed too', () => {
    const tools = <button type="button">Copy</button>;
    const buttons = () => screen.queryAllByRole('button').map(({ textContent }) => textContent);
    const { rerender } = render(<Held start="{}" tools={tools} />);
    expect(buttons()).toEqual(['Copy', 'Format']);
    rerender(<Held start="{}" tools={tools} readOnly />);
    expect(buttons()).toEqual(['Copy']);
    rerender(<Held start="{}" readOnly />);
    expect(document.querySelector('.json-bar')).toBeNull();
  });

  it('colors a text that is not meant to be JSON, and checks nothing', () => {
    render(<Held start={'{"verdict": "a" | "b"}'} check={false} />);
    pause();
    expect(document.querySelector('[data-kind="name"]')).toHaveTextContent('"verdict"');
    expect(document.querySelector('#doc-wrong')).toBeNull();
    expect(format()).toBeNull();
  });
});

describe('a JsonEditor that covers a part of its text', () => {
  const covers = (path: string) => path === 'password' || path === 'headers';
  const lines = () => document.querySelector('pre') as HTMLElement;
  const covered = () => [...document.querySelectorAll('[data-covered]')].map((part) => part.textContent);
  /** The page without the box and the lines behind it, with everything that its elements say of themselves. */
  const around = () => {
    const page = document.body.cloneNode(true) as HTMLElement;
    for (const part of page.querySelectorAll('textarea, pre')) part.remove();
    return page.innerHTML;
  };

  it.each([
    ['{"password": s1"}', 14],
    ['{"password": "s1}', 14],
    ['{"a": "x, "password": "s1"}', 12],
    ['{"password": "s1" "s1"}', 19],
    ['{"s1" 1}', 7],
    ['{"password": "\\s1"}', 15],
    ['{"password": 1, "password": s1}', 29],
  ])('a_covered_text_is_not_quoted_in_what_is_said: %s', (text, column) => {
    const said = `Line 1, column ${column}: this is not valid JSON.`;
    render(<Held start="{}" covers={covers} />);
    write(text);
    expect(around()).not.toContain('s1');
    pause();
    expect(screen.getByRole('button', { name: said })).toBeInTheDocument();
    expect(box()).toHaveAccessibleDescription(said);
    expect(around()).not.toContain('s1');
    cleanup();
    render(<Held start={text} covers={covers} wrong="No good." />);
    expect(screen.getByRole('alert')).toHaveTextContent(said);
    expect(around()).not.toContain('s1');
  });

  it('covered_parts_keep_their_text', () => {
    const text = '{\n  "name": "a",\n  "password": "a,\\"{ b",\n  "headers": {\n    "x": [1, true]\n  }\n}';
    const { rerender } = render(<Held start={text} covers={covers} />);
    expect(lines().textContent).toBe(text);
    expect(covered()).toEqual(['"a,\\"{ b"', '1', 'true']);
    // A line that is as it was is covered or shown anew when the text around it changes, without a pause.
    write(text.replace('headers', 'header'));
    expect(covered()).toEqual(['"a,\\"{ b"']);
    // One bracket too few, and no value is known not to be a secret.
    write(text.slice(0, -1));
    expect(covered()).toEqual(['"a"', '"a,\\"{ b"', '1', 'true']);
    write(text.replace('"a",', '"a,'));
    expect(lines().textContent).toBe(box().value);
    expect(covered()).toEqual(['"a,\n', '"password"', '"a,\\"{ b"', '"headers"', '"x"', '1', 'true']);
    rerender(<Held start={text} />);
    expect(covered()).toEqual([]);
    expect(lines().textContent).toBe(box().value);
  });

  it('a_text_too_long_to_color_is_covered_whole', () => {
    const long = `{"a": "${'x'.repeat(99_992)}"}`;
    expect(long).toHaveLength(100_001);
    const { rerender } = render(<Held start={long} covers={covers} />);
    expect(covered()).toEqual([`${long}\n`]);
    expect(lines().textContent).toBe(`${long}\n`);
    rerender(<Held start={long} />);
    expect(covered()).toEqual([]);
  });

  it('covers a text that is not checked too', () => {
    render(<Held start={'{"password": "s1" | 5, "a": 1}'} covers={covers} check={false} />);
    expect(covered()).toEqual(['"s1"', '|', '5', '"a"', '1']);
  });
});

describe('a view of JSON', () => {
  const text = '{\n  "a": "<img src=x onerror=alert(1)>",\n\n  "b": [1, null]\n}';

  it('holds the text as it is, with its parts told apart and nothing in it markup', () => {
    render(<JsonText text={text} label="Reply" />);
    const view = screen.getByLabelText('Reply');
    expect(view.textContent).toBe(text);
    expect(view.querySelector('img')).toBeNull();
    expect([...view.querySelectorAll('[data-kind]')].map((part) => part.getAttribute('data-kind'))).toEqual(
      ['mark', 'name', 'mark', 'text', 'mark', 'name', 'mark', 'mark', 'number', 'mark', 'word', 'mark', 'mark'],
    );
  });

  it('shows a very long text without color', () => {
    const long = `["${'x'.repeat(2_000_000)}"]`;
    const { container } = render(<JsonText text={long} />);
    expect(container.querySelector('pre')?.textContent).toBe(long);
    expect(container.querySelector('pre *')).toBeNull();
  });

  it('keeps a line in a line', () => {
    const { container } = render(<JsonInline text='["a"]' />);
    expect(container.querySelector('pre')).toBeNull();
    expect(container.textContent).toBe('["a"]');
    expect(container.querySelector('[data-kind="text"]')).toHaveTextContent('"a"');
  });

  it('gives a value lines of its own once it is too long for one', () => {
    const { container, rerender } = render(<JsonValue value={{ a: 'x'.repeat(52) }} />);
    expect(container.querySelector('pre')).toBeNull();
    rerender(<JsonValue value={{ a: 'x'.repeat(53) }} />);
    expect(container.querySelector('pre')?.textContent).toBe(`{\n  "a": "${'x'.repeat(53)}"\n}`);
  });
});
