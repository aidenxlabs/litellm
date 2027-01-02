import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n } from '../../test/harness';
import { firstMistake } from './FormOrJson';
import { ListInput } from './ListInput';
import type { ListSource } from './types';
import { entriesOf, heldList } from './write';

let granted: (permission: string) => boolean = () => true;
vi.mock('../../auth/AuthProvider', () => ({ useMe: () => ({ me: undefined, can: (permission: string) => granted(permission) }) }));

const SUPPORT = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const SALES = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const ELSEWHERE = '01ARZ3NDEKTSV4RRFFQ69G5FA3';

let asked: string[] = [];
let failing = false;
let more = false;
const live = runtime.fetch;

const ROWS: Readonly<Record<string, readonly Readonly<Record<string, string>>[]>> = {
  '/admin/v1/model-groups': [
    { id: '1', name: 'gpt-4o', kind: 'exact' },
    { id: '2', name: 'claude', kind: 'exact' },
    // Another organization has one of the same name.
    { id: '3', name: 'gpt-4o', kind: 'exact' },
    { id: '4', name: 'openai/*', kind: 'wildcard' },
    { id: '5', name: 'by-task', kind: 'smart_router' },
  ],
  '/admin/v1/teams': [
    { id: SUPPORT, name: 'support' },
    { id: SALES, name: 'sales' },
  ],
};

beforeEach(async () => {
  await strictI18n();
  granted = () => true;
  asked = [];
  failing = false;
  more = false;
  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    asked.push(url.pathname + url.search);
    const q = url.searchParams.get('q') ?? '';
    const items = (ROWS[url.pathname] ?? []).filter((row) => row['name']?.includes(q));
    const body = failing ? { error: { code: 'internal', message: 'boom', details: null } } : { items, next_cursor: more ? 'next' : null };
    return new Response(JSON.stringify(body), { status: failing ? 500 : 200, headers: { 'content-type': 'application/json' } });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

const sent = vi.fn();
beforeEach(() => sent.mockReset());

function Harness({ source, start = [], required = false }: { source: ListSource; start?: readonly string[]; required?: boolean }) {
  const [value, setValue] = useState(heldList(start));
  return (
    <form
      aria-label="New"
      onSubmit={(event) => {
        event.preventDefault();
        sent(value === '' ? '' : entriesOf(value));
      }}
    >
      <ListInput name="aliases" label="Entries" source={source} value={value} onChange={setValue} required={required} invalid={false} />
      <button type="submit">Save</button>
    </form>
  );
}

const field = () => screen.getByLabelText<HTMLInputElement>('Entries');
const chips = () => within(screen.getByRole('list', { name: 'Entries: added' })).queryAllByRole('listitem').map((item) => item.firstChild?.textContent);
const none = () => expect(screen.queryByRole('list', { name: 'Entries: added' })).toBeNull();
const options = () => screen.queryAllByRole('option').map((option) => option.firstChild?.textContent);
const save = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole('button', { name: 'Save' }));

describe('a list of any texts', () => {
  it('takes one with Enter, keeps what has a comma whole, and drops one by its button', async () => {
    const user = userEvent.setup();
    render(<Harness source="free" />);
    none();
    await user.type(field(), ' a, b {Enter}');
    await user.type(field(), 'c{Enter}');
    expect(chips()).toEqual(['a, b', 'c']);
    expect(field()).toHaveValue('');
    expect(sent).not.toHaveBeenCalled();

    await user.click(screen.getByRole('button', { name: 'Remove a, b' }));
    expect(chips()).toEqual(['c']);
    expect(field()).toHaveFocus();
    await save(user);
    expect(sent).toHaveBeenCalledWith(['c']);
  });

  it('takes what is still in the field when the reader goes on', async () => {
    const user = userEvent.setup();
    render(<Harness source="free" />);
    await user.type(field(), 'left behind');
    await save(user);
    expect(sent).toHaveBeenCalledWith(['left behind']);
  });

  it('makes an entry of every line that is pasted, and takes nothing twice', async () => {
    const user = userEvent.setup();
    render(<Harness source="free" start={['b']} />);
    await user.click(field());
    await user.paste('a\r\n b \n\nc, d\na');
    expect(chips()).toEqual(['b', 'a', 'c, d']);
    await user.type(field(), 'a{Enter}');
    expect(chips()).toEqual(['b', 'a', 'c, d']);
    expect(field()).toHaveValue('');
  });

  it('sends the form with Enter in an empty field', async () => {
    const user = userEvent.setup();
    render(<Harness source="free" start={['a']} />);
    await user.type(field(), '{Enter}');
    expect(sent).toHaveBeenCalledWith(['a']);
  });

  it('needs one entry where it is required, and no text in the field once it has one', async () => {
    const user = userEvent.setup();
    render(<Harness source="free" required />);
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(field()).toBeRequired();
    await user.type(field(), 'a{Enter}');
    expect(field()).not.toBeRequired();
    await save(user);
    expect(sent).toHaveBeenCalledWith(['a']);
  });
});

describe('a list of texts that can have several lines', () => {
  it('takes each as it was typed or pasted, by its button', async () => {
    const user = userEvent.setup();
    render(<Harness source="long" />);
    await user.type(field(), 'one, two{Enter}three');
    await user.click(screen.getByRole('button', { name: 'Add' }));
    await user.click(field());
    await user.paste('four\nfive');
    await save(user);
    expect(sent).toHaveBeenCalledWith(['one, two\nthree', 'four\nfive']);
  });
});

describe('a list of names the gateway has', () => {
  it('reads them when it is opened, offers each once and not again once it is taken', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ names: 'model_group' }} start={['retired']} />);
    expect(asked).toEqual([]);
    expect(chips()).toEqual(['retired']);
    await user.click(field());
    await waitFor(() => expect(options()).toEqual(['by-task', 'claude', 'gpt-4o', 'openai/*']));
    expect(asked).toEqual(['/admin/v1/model-groups?limit=200']);
    await user.click(screen.getByRole('option', { name: 'gpt-4o' }));
    expect(chips()).toEqual(['retired', 'gpt-4o']);
    expect(options()).toEqual(['by-task', 'claude', 'openai/*']);
    await save(user);
    expect(sent).toHaveBeenCalledWith(['retired', 'gpt-4o']);
  });

  it('offers only the model groups of the kind it is for', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ names: 'model_group', only: 'smart_router' }} />);
    await user.click(field());
    await waitFor(() => expect(options()).toEqual(['by-task']));
  });

  it('takes a name it does not list with Enter, but does not go on with half a one', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ names: 'model_group' }} />);
    await user.click(field());
    await waitFor(() => expect(options()).toHaveLength(4));
    await user.type(field(), 'gpt');
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(field().validationMessage).toBe('Press Enter to add it, or clear it.');
    none();

    await user.type(field(), '-5{Enter}');
    expect(chips()).toEqual(['gpt-5']);
    expect(field().validationMessage).toBe('');
    // The whole name of an entry needs no Enter.
    await user.type(field(), 'claude');
    await save(user);
    expect(sent).toHaveBeenCalledWith(['gpt-5', 'claude']);
  });

  it('is typed where the caller may not read them, and where they cannot be read', async () => {
    const user = userEvent.setup();
    granted = (permission) => permission !== 'models:read';
    render(<Harness source={{ names: 'model_group' }} start={['old']} />);
    expect(field()).not.toHaveAttribute('role');
    await user.type(field(), 'gpt-4o{Enter}');
    expect(asked).toEqual([]);
    await save(user);
    expect(sent).toHaveBeenCalledWith(['old', 'gpt-4o']);

    cleanup();
    granted = () => true;
    failing = true;
    render(<Harness source={{ names: 'model_group' }} />);
    await user.click(field());
    await waitFor(() => expect(field()).not.toHaveAttribute('role'));
    await user.type(field(), 'gpt-4o{Enter}');
    expect(chips()).toEqual(['gpt-4o']);
  });

  it('says when there are more than it lists', async () => {
    const user = userEvent.setup();
    more = true;
    render(<Harness source={{ names: 'model_group' }} />);
    await user.click(field());
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Only the first 200 are listed'));
  });
});

describe('a list of ids', () => {
  it('shows each by its name, and offers the others', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ ids: 'team' }} start={[SUPPORT, ELSEWHERE]} />);
    await waitFor(() => expect(chips()).toEqual(['support', ELSEWHERE]));
    await user.click(field());
    await waitFor(() => expect(options()).toEqual(['sales']));
    await user.click(screen.getByRole('option', { name: /^sales/ }));
    expect(chips()).toEqual(['support', ELSEWHERE, 'sales']);
    expect(field()).toHaveValue('');
    await save(user);
    expect(sent).toHaveBeenCalledWith([SUPPORT, ELSEWHERE, SALES]);
  });

  it('takes a whole id that is pasted, several of them too, and no other text', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ ids: 'team' }} />);
    await user.click(field());
    await user.paste(ELSEWHERE);
    expect(chips()).toEqual([ELSEWHERE]);
    await user.paste(`${SUPPORT}\n${ELSEWHERE}\n${SALES}\n`);
    await waitFor(() => expect(chips()).toEqual([ELSEWHERE, 'support', 'sales']));

    await user.type(field(), 'nobody{Enter}');
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    expect(field().validationMessage).toBe('Choose one from the list, or paste a whole ID. Or clear it.');
    await user.clear(field());
    await save(user);
    expect(sent).toHaveBeenCalledWith([ELSEWHERE, SUPPORT, SALES]);
  });

  it('takes the one that has the name that is typed when the reader goes on', async () => {
    const user = userEvent.setup();
    render(<Harness source={{ ids: 'team' }} />);
    await user.type(field(), 'sales');
    await waitFor(() => expect(options()).toEqual(['sales']));
    await save(user);
    expect(sent).toHaveBeenCalledWith([SALES]);
  });

  it('takes whole ids where the caller may not read the list', async () => {
    const user = userEvent.setup();
    granted = () => false;
    render(<Harness source={{ ids: 'team' }} />);
    await user.click(field());
    await user.paste(SALES);
    expect(asked).toEqual([]);
    await save(user);
    expect(sent).toHaveBeenCalledWith([SALES]);
  });
});

describe('a list of some of the values there are', () => {
  const HARNESSES: ListSource = { options: ['inference', 'mcp', 'admin:read'], text: 'create_key.scope' };

  it('is a check box for each, and one for a value that is there and not known', async () => {
    const user = userEvent.setup();
    render(<Harness source={HARNESSES} start={['mcp', 'brand_new']} />);
    const group = within(screen.getByRole('group', { name: 'Entries' }));
    expect(group.getAllByRole('checkbox').map((box) => (box as HTMLInputElement).checked)).toEqual([false, true, false, true]);
    await user.click(group.getByRole('checkbox', { name: 'Call models' }));
    await user.click(group.getByRole('checkbox', { name: 'Use MCP servers' }));
    await save(user);
    expect(sent).toHaveBeenCalledWith(['brand_new', 'inference']);
  });

  it('needs one of them where it is required', async () => {
    const user = userEvent.setup();
    render(<Harness source={HARNESSES} required />);
    await save(user);
    expect(sent).not.toHaveBeenCalled();
    await user.click(screen.getByRole('checkbox', { name: "Read the gateway's settings and data" }));
    await save(user);
    expect(sent).toHaveBeenCalledWith(['admin:read']);
  });

  it('none_chosen_is_only_empty', async () => {
    const user = userEvent.setup();
    const form = () => screen.getByRole<HTMLFormElement>('form', { name: 'New' });
    const { unmount } = render(<Harness source={HARNESSES} required />);
    const first = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Call models' });
    expect(first.validity.customError).toBe(true);
    expect(first.closest('[data-empty]')).not.toBeNull();
    expect(firstMistake(form())).toBeUndefined();
    await user.click(screen.getByRole('checkbox', { name: "Read the gateway's settings and data" }));
    expect(form().checkValidity()).toBe(true);
    expect(document.querySelector('[data-empty]')).toBeNull();
    await user.click(screen.getByRole('checkbox', { name: "Read the gateway's settings and data" }));
    expect(form().checkValidity()).toBe(false);
    expect(firstMistake(form())).toBeUndefined();
    unmount();

    // A text that is not added yet is one the reader would lose.
    render(<Harness source={{ names: 'model_group' }} required />);
    expect(firstMistake(form())).toBeUndefined();
    await user.type(field(), 'gpt');
    await waitFor(() => expect(field().validity.customError).toBe(true));
    expect(document.querySelector('[data-empty]')).toBeNull();
    expect(firstMistake(form())).toBe(field());
  });
});
