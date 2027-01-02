import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { initI18n } from '../../i18n';
import { strictI18n } from '../../test/harness';
import { JsonView, OnlyInJson, ViewSwitch, firstMistake, foundOf, useFormOrJson } from './FormOrJson';
import type { Found, TwoViews } from './FormOrJson';
import { LimitPolicyInput } from './LimitPolicyInput';
import { ListInput } from './ListInput';
import { bodyOf } from './write';

vi.mock('../../auth/AuthProvider', () => ({ useMe: () => ({ me: undefined, can: () => true }) }));

type Doc = Record<string, unknown>;

const isObject = (doc: unknown): doc is Doc => typeof doc === 'object' && doc !== null && !Array.isArray(doc);
const NO_OBJECT: Found = { path: '', message: 'It must be a JSON object.' };

const leaveForm = vi.fn(() => true);
const judge = vi.fn((doc: unknown): Found | undefined => {
  if (!isObject(doc)) return NO_OBJECT;
  return ['number', 'undefined'].includes(typeof doc['limit']) ? undefined : { path: 'limit', message: 'It must be a number.' };
});
const take = vi.fn();
const sent = vi.fn();
const isName = (path: string) => path === 'name';

/** A form of a name and a limit, for the organization `org`, which a request may name but not change. One of the name
 * that is `saved` already has nothing to send. */
function Fake({
  org = 'acme',
  saved,
  waiting,
  notes,
  covers,
  readOnly = false,
}: {
  org?: string;
  saved?: string;
  waiting?: boolean;
  notes?: readonly string[];
  covers?: (path: string) => boolean;
  readOnly?: boolean;
}) {
  const [name, setName] = useState('');
  const [limit, setLimit] = useState('');
  const [text, setText] = useState<string | undefined>(undefined);
  const views = useFormOrJson({
    document: { ...(name === '' ? {} : { name }), ...(limit === '' ? {} : { limit: Number(limit) }) },
    text,
    onText: setText,
    leaveForm,
    judge,
    refuse: (doc) => {
      if (!isObject(doc)) return NO_OBJECT;
      if (saved !== undefined && doc['name'] === saved) return { path: '', message: 'It is saved.' };
      return (doc['org_id'] ?? org) === org ? undefined : { path: 'org_id', message: 'It is set already.' };
    },
    take: (doc) => {
      take(doc);
      const held = doc as { name?: string; limit?: number };
      setName(held.name ?? '');
      setLimit(held.limit === undefined ? '' : String(held.limit));
    },
  });
  return (
    <form
      aria-label="New"
      onSubmit={(event) => {
        event.preventDefault();
        sent(views.read());
      }}
    >
      <ViewSwitch of={views} {...(waiting === undefined ? {} : { waiting })} />
      {views.view === 'json' ? (
        <JsonView of={views} id="doc" label="Request" covers={covers} readOnly={readOnly} {...(notes === undefined ? {} : { notes })} />
      ) : (
        <>
          <label htmlFor="name">Name</label>
          <input id="name" value={name} onChange={(event) => setName(event.target.value)} />
          <label htmlFor="limit">Limit</label>
          <input id="limit" type="number" value={limit} onChange={(event) => setLimit(event.target.value)} />
          <OnlyInJson entries={[{ path: 'params.x' }]} onOpen={() => views.show('json')} />
        </>
      )}
      <button type="submit">Send</button>
      <button type="button" onClick={views.cover}>
        Sent
      </button>
      <button type="button" onClick={() => setText(undefined)}>
        Give up
      </button>
    </form>
  );
}

const button = (name: string) => screen.getByRole('button', { name });
const press = (name: string) => userEvent.click(button(name));
const editor = () => screen.getByLabelText<HTMLTextAreaElement>('Request');
const write = (value: string) => fireEvent.change(editor(), { target: { value } });
/** Longer than the editor waits before it says what is wrong with a text that nobody tried to send. */
const pause = () => act(() => new Promise((done) => setTimeout(done, 600)));
const covered = () => [...document.querySelectorAll('[data-covered]')].map((part) => part.textContent);
const inForm = () => expect(button('Form')).toHaveAttribute('aria-pressed', 'true');
const inJson = () => expect(button('JSON')).toHaveAttribute('aria-pressed', 'true');

const live = runtime.fetch;

beforeEach(async () => {
  await strictI18n();
  vi.resetAllMocks();
  runtime.fetch = async () =>
    new Response(JSON.stringify({ items: [], next_cursor: null }), { status: 200, headers: { 'content-type': 'application/json' } });
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

describe('a form that is JSON too', () => {
  it('starts_as_a_form_and_shows_what_it_would_send', async () => {
    render(<Fake />);
    expect(within(screen.getByRole('group', { name: 'View' })).getAllByRole('button').map(({ textContent }) => textContent)).toEqual(['Form', 'JSON']);
    inForm();
    expect(button('JSON')).toHaveAttribute('aria-pressed', 'false');
    await userEvent.type(screen.getByLabelText('Name'), 'ci-bot');
    await userEvent.type(screen.getByLabelText('Limit'), '5');
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith({ doc: { name: 'ci-bot', limit: 5 } });

    await press('JSON');
    inJson();
    expect(button('Form')).toHaveAttribute('aria-pressed', 'false');
    expect(screen.queryByLabelText('Name')).toBeNull();
    expect(editor()).toHaveValue(JSON.stringify({ name: 'ci-bot', limit: 5 }, null, 2));
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith({ doc: { name: 'ci-bot', limit: 5 } });
  });

  it('an_untouched_document_goes_back_without_being_read', async () => {
    render(<Fake />);
    await userEvent.type(screen.getByLabelText('Name'), 'ci-bot');
    await press('JSON');
    await press('Form');
    inForm();
    expect(screen.getByLabelText('Name')).toHaveValue('ci-bot');
    // Nor is one that is again what it was.
    await press('JSON');
    const { value } = editor();
    write('{');
    write(value);
    await press('Form');
    inForm();
    expect(judge).not.toHaveBeenCalled();
    expect(take).not.toHaveBeenCalled();
  });

  it('nothing_is_said_of_what_the_form_itself_made', async () => {
    judge.mockReturnValue({ path: '', message: 'It cannot be shown.' });
    render(<Fake />);
    await press('JSON');
    await pause();
    expect(screen.queryByText(/It cannot be shown/)).toBeNull();
    expect(judge).not.toHaveBeenCalled();
    // It goes back, so there is nothing to warn of. What is written is another matter.
    write('{"limit": 1}');
    await screen.findByText('Line 1, column 1: It cannot be shown.');
    await press('Give up');
    await pause();
    expect(screen.queryByText(/It cannot be shown/)).toBeNull();
    await press('Form');
    inForm();
  });

  it('what_does_not_fit_is_said_with_what_would', async () => {
    const { t } = await initI18n('en', true);
    expect(foundOf({ path: 'session.idle_s', expected: 'number' }, t)).toEqual({
      path: 'session.idle_s',
      message: 'The form cannot show session.idle_s: it must be a number.',
    });
    expect(foundOf({ path: '', expected: 'object' }, t)).toEqual({ path: '', message: 'The document must be a JSON object.' });
  });

  it('a_form_that_says_nothing_has_to_make_a_document_of_that', () => {
    const nothing = bodyOf({ method: 'PATCH', path: '/x', fields: [{ name: 'name' }] }, {});
    // @ts-expect-error it is undefined, which JSON has no text for
    const document: TwoViews['document'] = nothing;
    expect(document).toBeUndefined();
  });

  it('what_was_written_goes_into_the_form', async () => {
    render(<Fake />);
    await press('JSON');
    write('{"name": "ci-bot", "limit": 7}');
    await press('Form');
    inForm();
    expect(take.mock.calls).toEqual([[{ name: 'ci-bot', limit: 7 }]]);
    expect(screen.getByLabelText('Limit')).toHaveValue(7);
    await press('JSON');
    expect(editor()).toHaveValue(JSON.stringify({ name: 'ci-bot', limit: 7 }, null, 2));
  });

  it('a_mistake_keeps_the_form_open', async () => {
    render(<Fake />);
    leaveForm.mockReturnValueOnce(false);
    await press('JSON');
    expect(leaveForm).toHaveBeenCalledTimes(1);
    inForm();
    expect(screen.getByLabelText('Name')).toBeInTheDocument();
    expect(screen.queryByLabelText('Request')).toBeNull();
    // The view that is open is not left.
    await press('Form');
    expect(leaveForm).toHaveBeenCalledTimes(1);
  });

  it('what_was_said_of_one_view_is_over_once_the_other_is_shown', async () => {
    /** Each view as it was drawn, with whether the last refusal was still said of it. */
    const drawn: string[] = [];
    function Refused() {
      const [text, setText] = useState<string | undefined>(undefined);
      const [refused, refuse] = useState(false);
      const views = useFormOrJson({ document: {}, text, onText: setText, leaveForm, judge, take, onShow: () => refuse(false) });
      drawn.push(refused ? `${views.view}, refused` : views.view);
      return (
        <>
          <ViewSwitch of={views} />
          {views.view === 'json' ? <JsonView of={views} id="doc" label="Request" /> : null}
          <button type="button" onClick={() => refuse(true)}>
            Refuse
          </button>
        </>
      );
    }
    render(<Refused />);
    /** What is drawn from now on when `name` is pressed after a refusal. */
    async function after(name: string) {
      await press('Refuse');
      drawn.length = 0;
      await press(name);
      return new Set(drawn);
    }
    // It is gone with the first look at the other view, not a moment later.
    expect(await after('JSON')).toEqual(new Set(['json']));
    // So it is when nothing was written there.
    expect(await after('Form')).toEqual(new Set(['form']));
    // While the reader is kept where they are, it stays.
    leaveForm.mockReturnValueOnce(false);
    expect(await after('JSON')).toEqual(new Set());
    await press('JSON');
    write('[]');
    expect(await after('Form')).toEqual(new Set(['json, refused']));
    write('{"limit":1}');
    expect(await after('Form')).toEqual(new Set(['form']));
    expect(take).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['{', 'Line 1, column 2: the { on line 1 is never closed.'],
    ['[]', 'Line 1, column 1: It must be a JSON object.'],
    ['"a"', 'Line 1, column 1: It must be a JSON object.'],
    ['', 'This is not valid JSON.'],
  ])('text_that_is_no_object_stays_as_json %j', async (text, said) => {
    render(<Fake />);
    await press('JSON');
    write(text);
    expect(screen.queryByRole('alert')).toBeNull();
    await press('Form');
    inJson();
    expect(screen.getByRole('alert')).toHaveTextContent(said);
    expect(editor()).toHaveValue(text);
    // To write on takes it back; to send it says it again.
    write(`${text} `);
    expect(screen.queryByRole('alert')).toBeNull();
    write(text);
    expect(screen.queryByRole('alert')).toBeNull();
    await press('Send');
    expect(sent.mock.calls).toEqual([[undefined]]);
    expect(screen.getByRole('alert')).toHaveTextContent(said);
    expect(editor()).toHaveValue(text);
    expect(take).not.toHaveBeenCalled();
  });

  it('what_the_form_cannot_show_stays_as_json_and_says_where', async () => {
    render(<Fake />);
    await press('JSON');
    const text = '{\n  "name": "ci-bot",\n  "limit": "5"\n}';
    write(text);
    // It is said once the reader pauses, and as an alert once the form is asked for.
    await screen.findByText('Line 3, column 12: It must be a number.');
    expect(screen.queryByRole('alert')).toBeNull();
    await press('Form');
    inJson();
    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Line 3, column 12: It must be a number.');
    expect(editor()).toHaveValue(text);
    expect(take).not.toHaveBeenCalled();
    await userEvent.click(within(alert).getByRole('button'));
    expect(editor()).toHaveFocus();
    expect(editor().selectionStart).toBe(text.indexOf('"5"'));
    await press('Give up');
    expect(screen.queryByRole('alert')).toBeNull();
    expect(editor()).toHaveValue('{}');
  });

  it('what_may_not_be_sent_is_not_read', async () => {
    const { rerender } = render(<Fake />);
    await press('JSON');
    // It is sent whatever the form can show.
    write('{"limit": "5"}');
    await press('Send');
    expect(sent.mock.calls).toEqual([[{ doc: { limit: '5' } }]]);
    expect(screen.queryByRole('alert')).toBeNull();
    write('{"limit": "5", "org_id": "other"}');
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith(undefined);
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 26: It is set already.');
    // What the form cannot show is said when the form is asked for, in the place of that.
    await press('Form');
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 11: It must be a number.');
    await press('Send');
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 26: It is set already.');
    // To write on takes it back, whatever is written.
    const { value } = editor();
    write('{}');
    write(value);
    await pause();
    expect(screen.queryByText(/It is set already/)).toBeNull();
    await press('Send');
    // It is refused for what is chosen beside it, and no longer than that.
    rerender(<Fake org="other" />);
    expect(screen.queryByRole('alert')).toBeNull();
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith({ doc: { limit: '5', org_id: 'other' } });
  });

  it('what_the_form_makes_can_be_refused_too', async () => {
    render(<Fake saved="ci-bot" />);
    await userEvent.type(screen.getByLabelText('Name'), 'ci-bot');
    // In the view of the form there is no place to say it: that is up to the form.
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith({ doc: { name: 'ci-bot' } });
    await press('JSON');
    await press('Send');
    expect(sent).toHaveBeenLastCalledWith(undefined);
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 1: It is saved.');
    await press('Form');
    inForm();
    await press('JSON');
    await pause();
    expect(screen.queryByText(/It is saved/)).toBeNull();
    // Nor is what is said of a text said of another in its place, which nobody tried to send.
    write('{"name": "ci-bot", "limit": 1}');
    await press('Send');
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 1: It is saved.');
    await press('Give up');
    await pause();
    expect(screen.queryByText(/It is saved/)).toBeNull();
  });

  it('secrets_are_covered_until_they_are_asked_for', async () => {
    const { rerender } = render(<Fake />);
    await userEvent.type(screen.getByLabelText('Name'), 's3cret');
    await press('JSON');
    expect(screen.queryByRole('button', { name: 'Show secrets' })).toBeNull();
    expect(covered()).toEqual([]);

    rerender(<Fake covers={isName} />);
    const isCovered = () => {
      expect(button('Show secrets')).toHaveAttribute('aria-pressed', 'false');
      expect(covered()).toEqual(['"s3cret"']);
    };
    isCovered();
    const show = async () => {
      await press('Show secrets');
      expect(button('Show secrets')).toHaveAttribute('aria-pressed', 'true');
      expect(covered()).toEqual([]);
    };
    await show();
    await press('Show secrets');
    isCovered();
    await show();
    await press('Form');
    await press('JSON');
    isCovered();
    await show();
    await press('Sent');
    isCovered();

    // Nothing is quoted of a text with a mistake.
    write('{"name": s3cret}');
    await press('Form');
    expect(screen.getByRole('alert')).toHaveTextContent('Line 1, column 10: this is not valid JSON.');
    write('');
    await press('Send');
    expect(screen.getByRole('alert')).toHaveTextContent('This is not valid JSON.');
  });

  it('what_may_only_be_read_is_not_written', async () => {
    render(<Fake readOnly covers={isName} />);
    await userEvent.type(screen.getByLabelText('Name'), 's3cret');
    await press('JSON');
    expect(editor()).toHaveAttribute('readonly');
    expect(screen.queryByRole('button', { name: 'Format' })).toBeNull();
    // Whoever may read it may see the secrets in it.
    expect(covered()).toEqual(['"s3cret"']);
    await press('Show secrets');
    expect(covered()).toEqual([]);
  });

  it('the_switch_keeps_the_focus_and_the_notes_are_tied_to_the_editor', async () => {
    const { container } = render(<Fake covers={isName} notes={['Sent with it: org_id.', 'What is left out stays.']} />);
    await press('JSON');
    expect(button('JSON')).toHaveFocus();
    expect(editor()).toHaveAccessibleDescription('Sent with it: org_id. What is left out stays.');
    write('{"limit": "5"}');
    await press('Form');
    expect(button('Form')).toHaveFocus();
    expect(editor()).toHaveAccessibleDescription(
      'Sent with it: org_id. What is left out stays. Line 1, column 11: It must be a number.',
    );
    const found = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    expect(found.violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
    write('{"limit": 5}');
    await press('Form');
    inForm();
    expect(button('Form')).toHaveFocus();
    // The button that opened the JSON is gone with the form it was in.
    await press('Edit as JSON');
    inJson();
    expect(button('JSON')).toHaveFocus();
  });

  it('waiting_holds_the_way_back', async () => {
    const { rerender } = render(<Fake waiting />);
    await press('JSON');
    inJson();
    expect(button('Form')).toBeDisabled();
    expect(button('JSON')).toBeEnabled();
    rerender(<Fake waiting={false} />);
    await press('Form');
    inForm();
  });

  it('what_has_no_control_is_listed_by_its_path', async () => {
    const open = vi.fn();
    const { container, rerender } = render(<OnlyInJson entries={[]} onOpen={open} />);
    expect(container).toBeEmptyDOMElement();
    rerender(<OnlyInJson entries={[{ path: 'ptu_count' }, { path: 'params.x', text: 'kit.wholeDocument' }]} onOpen={open} />);
    expect(screen.getAllByRole('listitem').map(({ textContent }) => textContent)).toEqual([
      'ptu_count',
      'params.xThe whole document, as the gateway stores it.',
    ]);
    await press('Edit as JSON');
    expect(open).toHaveBeenCalledTimes(1);
  });
});

const formOf = () => screen.getByRole<HTMLFormElement>('form', { name: 'New' });

describe('the first mistake of a form', () => {
  it('first_mistake_is_no_field_that_is_left_empty', () => {
    render(
      <form aria-label="New">
        <label>
          Name
          <input required />
        </label>
        <LimitPolicyInput label="Limits" value="" onChange={vi.fn()} required removable={false} ofTag={false} invalid={false} />
      </form>,
    );
    expect(formOf().checkValidity()).toBe(false);
    expect(firstMistake(formOf())).toBeUndefined();
  });

  it('first_mistake_is_no_choice_of_which_none_is_made', () => {
    const choices = (marked: boolean) => (
      <form aria-label="New">
        <fieldset data-empty={marked ? '' : undefined}>
          <input type="checkbox" aria-label="Chat" ref={(box) => box?.setCustomValidity('Choose at least one.')} />
        </fieldset>
      </form>
    );
    const { rerender } = render(choices(true));
    expect(formOf().checkValidity()).toBe(false);
    expect(firstMistake(formOf())).toBeUndefined();
    rerender(choices(false));
    expect(firstMistake(formOf())).toBe(screen.getByLabelText('Chat'));
  });

  it('first_mistake_is_the_control_that_is_not_finished', async () => {
    function Filled() {
      const [groups, setGroups] = useState('');
      const [limits, setLimits] = useState('');
      return (
        <form aria-label="New">
          <LimitPolicyInput label="Limits" value={limits} onChange={setLimits} required={false} removable={false} ofTag={false} invalid={false} />
          <ListInput name="groups" label="Groups" source={{ names: 'model_group' }} value={groups} onChange={setGroups} required={false} invalid={false} />
          <input type="number" aria-label="Weight" />
        </form>
      );
    }
    render(<Filled />);
    expect(firstMistake(formOf())).toBeUndefined();
    // jsdom takes no text that is no number, and so has nothing to say of one.
    const weight = screen.getByLabelText<HTMLInputElement>('Weight');
    Object.defineProperty(weight, 'validity', { value: { badInput: true } });
    expect(firstMistake(formOf())).toBe(weight);
    // A text that is not added yet stands before it.
    const groups = screen.getByLabelText('Groups');
    await userEvent.type(groups, 'gp');
    await waitFor(() => expect(firstMistake(formOf())).toBe(groups));
    // So does a resource that is not chosen yet.
    await press('Add a resource');
    const resource = within(screen.getByRole('group', { name: 'Resource 1' }));
    expect(firstMistake(formOf())).toBe(resource.getByLabelText('Model group'));
  });
});
