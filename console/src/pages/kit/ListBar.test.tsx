import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n } from '../../test/harness';
import { ListBar } from './ListBar';
import type { ColumnChoice } from './ListBar';
import { ObjectPicker } from './ObjectPicker';
import type { KnownObject, ObjectKind } from './ObjectPicker';
import type { ListPanel } from './types';
import { instantOf, localOf } from './window';
import type { Values } from './write';

let granted: (permission: string) => boolean = () => true;
vi.mock('../../auth/AuthProvider', () => ({ useMe: () => ({ me: undefined, can: (permission: string) => granted(permission) }) }));

const SUPPORT = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const SALES = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const PROD = '01ARZ3NDEKTSV4RRFFQ69G5FB1';
const REST = 'x'.repeat(32);

/** The gateway: its lists, and every address it was asked for. `hold` keeps the answers to a search back. */
let asked: string[] = [];
let hold: Promise<unknown> | undefined;
type Row = Readonly<Record<string, string>>;
let rows: Record<string, readonly Row[]> = {};
/** How many rows an answer has at most. */
let most = 200;
const live = runtime.fetch;

beforeEach(async () => {
  await strictI18n();
  granted = () => true;
  asked = [];
  hold = undefined;
  most = 200;
  rows = {
    '/admin/v1/teams': [{ id: SUPPORT, name: 'support' }, { id: SALES, name: 'sales' }],
    '/admin/v1/keys': [{ id: PROD, name: 'prod', prefix: '1a2b3c4d' }],
    '/admin/v1/users': [{ id: SALES, email: 'ann@example.test' }],
    '/admin/v1/organizations': [{ id: SUPPORT, name: 'acme' }],
  };
  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    asked.push(url.pathname + url.search);
    const q = url.searchParams.get('q');
    if (q !== null) await hold;
    const items = (rows[url.pathname] ?? []).filter((row) => q === null || Object.values(row).some((text) => text.includes(q)));
    const page = { items: items.slice(0, most), next_cursor: items.length > most ? 'more' : null };
    return new Response(JSON.stringify(page), { status: 200, headers: { 'content-type': 'application/json' } });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

const options = () => screen.queryAllByRole('option').map((option) => option.firstChild?.textContent);

describe('a field where one object is chosen and nothing else', () => {
  function Chooser({
    kind,
    start = '',
    known,
    onChoose,
  }: {
    kind: ObjectKind;
    start?: string;
    known?: { items: readonly KnownObject[]; only: boolean };
    onChoose: (id: string) => void;
  }) {
    const [value, setValue] = useState(start);
    return (
      <>
        <label htmlFor="one">One</label>
        <ObjectPicker
          id="one"
          kind={kind}
          value={value}
          onChange={setValue}
          onChoose={onChoose}
          known={known}
          required={false}
          invalid={false}
        />
      </>
    );
  }
  const field = () => screen.getByLabelText<HTMLInputElement>('One');

  it('lists the objects from the start and tells once which was chosen', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    await waitFor(() => expect(options()).toEqual(['support', 'sales']));
    await userEvent.click(screen.getByRole('option', { name: /^sales/ }));
    expect(chosen).toHaveBeenCalledExactlyOnceWith(SALES);
  });

  it('says that there is none yet where the gateway has none, and that none matches where it has others', async () => {
    render(<Chooser kind="agent" onChoose={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('There are none yet.'));
    cleanup();
    render(<Chooser kind="team" onChoose={vi.fn()} />);
    await waitFor(() => expect(options()).toEqual(['support', 'sales']));
    await userEvent.type(field(), 'nobody');
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Nothing matches.'));
  });

  /** Types `text` and Enter while the answer to the search is still on its way; what lets it come. */
  async function early(text: string) {
    let answer = () => undefined as void;
    hold = new Promise<void>((done) => (answer = done));
    await waitFor(() => expect(options()).not.toEqual([]));
    await userEvent.type(field(), text);
    fireEvent.keyDown(field(), { key: 'Enter' });
    await waitFor(() => expect(asked.some((url) => url.includes(`q=${text}`))).toBe(true));
    return () => act(async () => answer());
  }

  it('takes Enter for the only one that is left, once the gateway has said so', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    const answer = await early('supp');
    expect(options()).toEqual(['support']);
    expect(chosen).not.toHaveBeenCalled();
    await answer();
    await waitFor(() => expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT));
  });

  it('takes none for Enter while there is another it may be for', async () => {
    const chosen = vi.fn();
    rows['/admin/v1/keys'] = [{ id: PROD, name: 'prod', prefix: '1a2b3c4d' }, { id: SALES, name: 'spare' }, { id: SUPPORT, name: 'prod' }];
    most = 2;
    render(<Chooser kind="key" onChoose={chosen} />);
    // The first page has one of that name; the search finds the other.
    const answer = await early('prod');
    expect(options()).toEqual(['prod']);
    expect(chosen).not.toHaveBeenCalled();
    await answer();
    await waitFor(() => expect(options()).toEqual(['prod', 'prod']));
    // What was typed is told as it is: it is no id.
    expect(chosen).toHaveBeenCalledExactlyOnceWith('prod');
    cleanup();
    chosen.mockClear();
    // The organizations are not searched by the gateway: there may be more than were listed.
    rows['/admin/v1/organizations'] = [{ id: SUPPORT, name: 'acme' }, { id: SALES, name: 'acme' }];
    most = 1;
    render(<Chooser kind="org" onChoose={chosen} />);
    await waitFor(() => expect(options()).toEqual(['acme']));
    await userEvent.type(field(), 'acme');
    await userEvent.keyboard('{Enter}');
    await waitFor(() => expect(chosen).toHaveBeenCalledExactlyOnceWith('acme'));
  });

  it('has nothing to do with the Enter of an input method', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    await waitFor(() => expect(options()).toHaveLength(2));
    fireEvent.keyDown(field(), { key: 'ArrowDown' });
    fireEvent.keyDown(field(), { key: 'Enter', keyCode: 229 });
    expect(chosen).not.toHaveBeenCalled();
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT);
  });

  it('keeps the entry the arrow keys are at when the answer has others before it', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    let answer = () => undefined as void;
    hold = new Promise<void>((done) => (answer = done));
    await waitFor(() => expect(options()).toHaveLength(2));
    await userEvent.type(field(), 's');
    await userEvent.keyboard('{ArrowDown}');
    rows['/admin/v1/teams'] = [{ id: PROD, name: 'spare' }, { id: SUPPORT, name: 'support' }, { id: SALES, name: 'sales' }];
    await waitFor(() => expect(asked.some((url) => url.includes('q=s'))).toBe(true));
    await act(async () => answer());
    await waitFor(() => expect(options()).toEqual(['spare', 'support', 'sales']));
    await userEvent.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT);
  });

  it('takes a whole id that is pasted, and nothing when the reader leaves', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    await userEvent.type(field(), 'sales');
    fireEvent.blur(field());
    expect(chosen).not.toHaveBeenCalled();
    cleanup();
    render(<Chooser kind="team" onChoose={chosen} />);
    await userEvent.click(field());
    await userEvent.paste(` ${SUPPORT} `);
    expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT);
  });

  it('keeps its list when the focus goes elsewhere, and chooses nothing by itself', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="team" onChoose={chosen} />);
    await userEvent.type(field(), 'sales');
    await waitFor(() => expect(options()).toEqual(['sales']));
    fireEvent.blur(field());
    expect(options()).toEqual(['sales']);
    // It is still what was typed, not the team of that name.
    await userEvent.type(field(), 'x');
    expect(field()).toHaveValue('salesx');
    expect(chosen).not.toHaveBeenCalled();
  });

  it('lists what the page knows without asking the gateway, where there is nothing else', async () => {
    granted = () => false;
    const chosen = vi.fn();
    const items = [{ id: SUPPORT, name: 'support' }, { id: SALES, name: SALES }];
    render(<Chooser kind="team" known={{ items, only: true }} onChoose={chosen} />);
    expect(options()).toEqual(['support', SALES]);
    // One without a name of its own says its id once.
    expect(screen.getAllByRole('option')[1]?.textContent.trim()).toBe(SALES);
    await userEvent.type(field(), 'supp');
    expect(options()).toEqual(['support']);
    await userEvent.keyboard('{Enter}');
    expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT);
    expect(field()).toHaveValue('support');
    expect(asked).toEqual([]);
  });

  it('adds what the page knows to what the gateway lists, each once', async () => {
    const items = [{ id: PROD, name: 'mine' }, { id: SALES, name: SALES }];
    render(<Chooser kind="team" known={{ items, only: false }} onChoose={vi.fn()} />);
    await waitFor(() => expect(options()).toEqual(['mine', 'support', 'sales']));
  });

  it('finds a key by a pasted secret and sends no more of it than its start', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="key" onChoose={chosen} />);
    await userEvent.click(field());
    await userEvent.paste(`sk-1a2b3c4d-${REST}`);
    await waitFor(() => expect(asked).toContain('/admin/v1/keys?limit=200&q=1a2b3c4d'));
    await waitFor(() => expect(options()).toEqual(['prod']));
    expect(asked.join()).not.toContain(REST);
    fireEvent.keyDown(field(), { key: 'Enter' });
    await waitFor(() => expect(chosen).toHaveBeenCalledExactlyOnceWith(PROD));
  });

  it('sends no more than the start of a secret where something else is asked for', async () => {
    render(<Chooser kind="team" onChoose={vi.fn()} />);
    await userEvent.click(field());
    await userEvent.paste(`sk-1a2b3c4d-${REST}`);
    await waitFor(() => expect(asked).toContain('/admin/v1/teams?limit=200&q=sk-1a2b3c4d'));
    expect(asked.join()).not.toContain(REST);
  });
});

describe('what a list is narrowed by, in one row', () => {
  type Panel = Pick<ListPanel, 'filters' | 'more' | 'window' | 'search'>;
  const KEYS: Panel = {
    search: 'key',
    filters: ['q', { name: 'state', options: ['active', 'expired', 'blocked'] }, 'team_id', 'tool'],
    window: { days: 1, maxDays: 31, timestamps: true },
  };
  const changed = vi.fn();

  /** The row above something else, and somebody who holds what was chosen. */
  function Bar({ panel = KEYS, start = {} }: { panel?: Panel; start?: Values }) {
    const [state, setState] = useState<{ filters: Values; window: Values }>({ filters: start, window: {} });
    const [, again] = useState(0);
    return (
      <>
        <ListBar
          panel={panel}
          state={state}
          onChange={(next) => {
            changed(next);
            setState(next);
          }}
        />
        <button type="button" onClick={() => again((n) => n + 1)}>Elsewhere</button>
      </>
    );
  }

  beforeEach(() => changed.mockClear());

  const button = (name: string | RegExp) => screen.getByRole('button', { name });
  const press = (name: string | RegExp) => userEvent.click(button(name));
  /** What was chosen last, without the filters that are not set. */
  const now = () => {
    const last = changed.mock.lastCall?.[0] as { filters: Values; window: Values } | undefined;
    return { ...Object.fromEntries(Object.entries(last?.filters ?? {}).filter(([, value]) => value !== '')), ...last?.window };
  };
  const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);

  it('sets one of a few values with one choice, and another in its place', async () => {
    render(<Bar />);
    expect(screen.getByRole('search').tagName).toBe('DIV');
    expect(screen.queryByRole('button', { name: /Add filter|Clear all/ })).toBeNull();
    await press('Status');
    const choices = () => screen.getAllByRole('menuitemradio').map((one) => [one.textContent, one.getAttribute('aria-checked')]);
    expect(choices()).toEqual([['Active', 'false'], ['Expired', 'false'], ['Blocked', 'false']]);
    await userEvent.click(screen.getByRole('menuitemradio', { name: 'Expired' }));
    expect(now()).toEqual({ state: 'expired' });
    expect(button('Status: Expired')).toHaveFocus();
    await press('Status: Expired');
    expect(choices()).toEqual([['Active', 'false'], ['Expired', 'true'], ['Blocked', 'false']]);
    expect(screen.getByRole('menuitemradio', { name: 'Expired' })).toHaveFocus();
    await userEvent.keyboard('{ArrowDown}{Enter}');
    expect(now()).toEqual({ state: 'blocked' });
    expect(changed).toHaveBeenCalledTimes(2);
  });

  it('sets an object by its name with one choice, and shows it by its name', async () => {
    render(<Bar />);
    await press('Team');
    expect(field('Team')).toHaveFocus();
    expect(button('Team')).toHaveAttribute('aria-expanded', 'true');
    expect(screen.queryByRole('button', { name: 'Apply' })).toBeNull();
    await userEvent.click(await screen.findByRole('option', { name: /^support/ }));
    expect(now()).toEqual({ team_id: SUPPORT });
    await waitFor(() => expect(button('Team: support')).toHaveFocus());
    expect(screen.queryByRole('listbox')).toBeNull();
    // Typing takes the place of what is there.
    await press('Team: support');
    await waitFor(() => expect(field('Team')).toHaveValue('support'));
    await userEvent.keyboard('sales');
    expect(field('Team')).toHaveValue('sales');
    expect(changed).toHaveBeenCalledTimes(1);
    await userEvent.keyboard('{Enter}');
    await waitFor(() => expect(now()).toEqual({ team_id: SALES }));
  });

  it('offers the tags the gateway knows, and takes any other', async () => {
    rows['/admin/v1/tags'] = [{ id: PROD, name: 'production' }, { id: SALES, name: 'staging' }];
    const TAGGED: Panel = { filters: ['tag'] };
    render(<Bar panel={TAGGED} />);
    await press('Tag');
    expect(field('Tag')).toHaveAttribute('role', 'combobox');
    await waitFor(() => expect(within(screen.getByRole('listbox')).getAllByRole('option').map((one) => one.textContent)).toEqual(['production', 'staging']));
    await userEvent.click(screen.getByRole('option', { name: 'staging' }));
    expect(now()).toEqual({ tag: 'staging' });
    await press('Tag: staging');
    // A tag of a request need not be one that the gateway knows, not even when it is the start of one.
    await userEvent.keyboard('prod{Enter}');
    expect(now()).toEqual({ tag: 'prod' });
    cleanup();

    granted = () => false;
    render(<Bar panel={TAGGED} />);
    await press('Tag');
    expect(field('Tag')).not.toHaveAttribute('role');
    await userEvent.keyboard('nightly');
    await press('Apply');
    expect(now()).toEqual({ tag: 'nightly' });
  });

  it('asks for a day with the control of one', async () => {
    render(<Bar panel={{ filters: ['start_date', 'end_date'] }} start={{ start_date: '2026-12-01' }} />);
    await press('Start date: 2026-12-01');
    expect(field('Start date')).toHaveAttribute('type', 'date');
    expect(field('Start date')).toHaveValue('2026-12-01');
    fireEvent.change(field('Start date'), { target: { value: '2026-12-05' } });
    await press('Apply');
    expect(now()).toEqual({ start_date: '2026-12-05' });
  });

  it('asks for a time range of instants as the clock of the reader has them, and keeps those that stay', async () => {
    const from = '2026-12-01T10:00:00.123Z';
    render(<Bar />);
    await userEvent.selectOptions(field('Time range'), 'Choose dates');
    expect(field('From')).toHaveAttribute('type', 'datetime-local');
    cleanup();

    changed.mockClear();
    const Held = () => {
      const [state, setState] = useState<{ filters: Values; window: Values }>({ filters: {}, window: { from, to: '2026-12-02T10:00:00Z' } });
      return <ListBar panel={KEYS} state={state} onChange={(next) => { changed(next); setState(next); }} />;
    };
    render(<Held />);
    expect(field('From').value).toBe(localOf(from));
    fireEvent.change(field('To'), { target: { value: '2026-12-03T08:30' } });
    await press('Apply dates');
    expect(now()).toEqual({ from, to: instantOf('2026-12-03T08:30') });
    fireEvent.change(field('To'), { target: { value: '' } });
    changed.mockClear();
    await press('Apply dates');
    expect(changed).not.toHaveBeenCalled();
  });

  it('asks for a time range of days with the control of a day', async () => {
    render(<Bar panel={{ window: { days: 7, maxDays: 31 } }} />);
    await userEvent.selectOptions(field('Time range'), 'Choose dates');
    expect(field('From')).toHaveAttribute('type', 'date');
    fireEvent.change(field('From'), { target: { value: '2026-12-01' } });
    fireEvent.change(field('To'), { target: { value: '2026-12-09' } });
    await press('Apply dates');
    expect(now()).toEqual({ from: '2026-12-01', to: '2026-12-09' });
  });

  it('sends nothing for a name that is no object, and says so', async () => {
    render(<Bar />);
    await press('Team');
    await userEvent.keyboard('nobody{Enter}');
    expect(await screen.findByRole('alert')).toHaveTextContent('Choose one from the list, or paste a whole ID.');
    expect(field('Team')).toHaveAttribute('aria-invalid', 'true');
    expect(changed).not.toHaveBeenCalled();
    await userEvent.keyboard('x');
    expect(screen.queryByRole('alert')).toBeNull();
    cleanup();
    // Who may not read the teams has the field alone.
    granted = (permission) => permission !== 'teams:read';
    asked = [];
    render(<Bar />);
    await press('Team');
    await userEvent.keyboard('support');
    await press('Apply');
    expect(screen.getByRole('alert')).toBeInTheDocument();
    await userEvent.clear(field('Team'));
    await userEvent.click(field('Team'));
    await userEvent.paste(SUPPORT);
    expect(now()).toEqual({ team_id: SUPPORT });
    expect(asked).toEqual([]);
  });

  it('sets a text with Enter or its button, and none takes it off', async () => {
    render(<Bar />);
    await press('Tool');
    await userEvent.keyboard(' search {Enter}');
    expect(now()).toEqual({ tool: 'search' });
    expect(button('Tool: search')).toHaveFocus();
    await press('Tool: search');
    await userEvent.keyboard('fetch');
    await press('Apply');
    expect(now()).toEqual({ tool: 'fetch' });
    await press('Tool: fetch');
    await userEvent.clear(field('Tool'));
    await userEvent.keyboard('{Enter}');
    expect(now()).toEqual({});
    expect(button('Tool')).toHaveFocus();
  });

  it('takes one off, or all of them with the text, and keeps the time range', async () => {
    render(<Bar start={{ q: 'ci', state: 'active', team_id: SUPPORT }} />);
    await userEvent.selectOptions(field('Time range'), 'week');
    await press('Remove filter: Team');
    expect(now()).toEqual({ q: 'ci', state: 'active', range: 'week' });
    expect(button('Team')).toHaveFocus();
    await press('Clear all');
    expect(now()).toEqual({ range: 'week' });
    expect(field('Search')).toHaveValue('');
    expect(button('Status')).toHaveFocus();
    expect(screen.queryByRole('button', { name: 'Clear all' })).toBeNull();
  });

  it('asks for no more than the start of a key, whichever field it was pasted in', async () => {
    render(<Bar panel={{ filters: ['q', 'tool'] }} />);
    await userEvent.click(field('Search'));
    await userEvent.paste(`sk-1a2b3c4d-${REST}`);
    await press('Tool');
    await userEvent.paste(`sk-5e6f7a8b-${REST}`);
    await userEvent.keyboard('{Enter}');
    expect(now()).toEqual({ q: 'sk-1a2b3c4d', tool: 'sk-5e6f7a8b' });
  });

  it('closes what is open for a filter that is taken off', async () => {
    render(<Bar start={{ tool: 'search' }} />);
    await press('Tool: search');
    await press('Remove filter: Tool');
    expect(now()).toEqual({});
    expect(screen.queryByRole('form')).toBeNull();
    expect(button('Tool')).toHaveFocus();
  });

  it('closes without setting anything', async () => {
    render(<Bar />);
    const typed = async () => {
      await press('Tool');
      await userEvent.keyboard('search');
    };
    const outer = vi.fn();
    document.addEventListener('keydown', outer);
    await typed();
    expect(screen.getByRole('form')).toHaveAccessibleName('Filter by Tool');
    // Escape that is for the input method takes back what it was composing, and nothing else.
    fireEvent.keyDown(field('Tool'), { key: 'Escape', keyCode: 229 });
    expect(field('Tool')).toHaveValue('search');
    await userEvent.keyboard('{Escape}');
    document.removeEventListener('keydown', outer);
    // What the row stands beside does not close with it.
    expect((outer.mock.lastCall?.[0] as KeyboardEvent).defaultPrevented).toBe(true);
    expect(button('Tool')).toHaveFocus();
    expect(screen.queryByLabelText('Tool')).toBeNull();
    await typed();
    expect(field('Tool')).toHaveValue('search');
    fireEvent.pointerDown(document.body);
    expect(screen.queryByLabelText('Tool')).toBeNull();
    await typed();
    await userEvent.tab();
    expect(button('Apply')).toHaveFocus();
    await userEvent.tab();
    expect(screen.queryByLabelText('Tool')).toBeNull();
    expect(changed).not.toHaveBeenCalled();
  });

  it('sets what is typed in the search with whatever is set, and never a whole key', async () => {
    render(<Bar />);
    await userEvent.click(field('Search'));
    await userEvent.paste(`sk-1a2b3c4d-${REST}`);
    await press('Status');
    await userEvent.click(screen.getByRole('menuitemradio', { name: 'Active' }));
    expect(now()).toEqual({ q: '1a2b3c4d', state: 'active' });
    expect(field('Search')).toHaveValue('1a2b3c4d');
    await userEvent.type(field('Search'), 'x');
    await userEvent.selectOptions(field('Time range'), 'week');
    expect(now()).toEqual({ q: '1a2b3c4dx', state: 'active', range: 'week' });
  });

  it('keeps what is typed while the list is read again', async () => {
    render(<Bar />);
    await press('Tool');
    await userEvent.keyboard('sea');
    act(() => screen.getByText('Elsewhere').click());
    expect(field('Tool')).toHaveValue('sea');
  });

  it('is not there for a list that is not narrowed by anything, whatever columns it has', () => {
    const columns: readonly ColumnChoice[] = [{ name: 'note', label: 'Note', shown: true }];
    render(<ListBar panel={{}} state={{ filters: {}, window: {} }} onChange={changed} columns={columns} />);
    expect(screen.queryByRole('search')).toBeNull();
  });

  it('chooses a key by its name, and a grant by whom it is to', async () => {
    render(<Bar panel={{ filters: ['key_id', 'grantee_org_id', 'http_status'] }} />);
    const names = within(screen.getByRole('search')).getAllByRole('button').map((one) => one.textContent);
    expect(names).toEqual(['Key', 'Organization', 'HTTP status']);
    await press('Key');
    await userEvent.click(await screen.findByRole('option', { name: /^prod/ }));
    expect(now()).toEqual({ key_id: PROD });
    await waitFor(() => expect(button('Key: prod')).toBeInTheDocument());
    await press('Organization');
    await userEvent.click(await screen.findByRole('option', { name: /^acme/ }));
    expect(now()).toEqual({ key_id: PROD, grantee_org_id: SUPPORT });
  });

  describe('with more filters than the row has room for', () => {
    const LOGS: Panel = {
      filters: ['team_id', { name: 'outcome', options: ['success', 'upstream_error'] }, 'user_id', 'provider', { name: 'source', options: ['probe', 'manual'] }],
      more: [
        { key: 'sender', filters: ['user_id'] },
        { key: 'answer', filters: ['provider', 'source'] },
      ],
    };
    const buttons = () => within(screen.getByRole('search')).getAllByRole('button').map((one) => one.textContent || one.getAttribute('aria-label'));
    const form = () => screen.getByRole('form');

    it('asks for several of the others at once', async () => {
      render(<Bar panel={LOGS} />);
      expect(buttons()).toEqual(['Team', 'Result', 'More filters']);
      await press('More filters');
      expect(form()).toHaveAccessibleName('More filters');
      expect(form()).toHaveFocus();
      expect(within(form()).getAllByRole('group').map((group) => group.querySelector('legend')?.textContent)).toEqual([
        'Who sent it',
        'How it was answered',
      ]);
      expect(within(form()).queryByLabelText('Team')).toBeNull();
      await userEvent.type(field('Provider'), 'openai');
      await userEvent.selectOptions(field('Source'), 'Probe');
      expect(changed).not.toHaveBeenCalled();
      await userEvent.click(within(form()).getByRole('button', { name: 'Apply' }));
      expect(now()).toEqual({ provider: 'openai', source: 'probe' });
      expect(changed).toHaveBeenCalledOnce();
      expect(buttons()).toEqual([
        'Team',
        'Result',
        'Provider: openai',
        'Remove filter: Provider',
        'Source: Probe',
        'Remove filter: Source',
        'More filters (2)',
        'Clear all',
      ]);
      expect(button('More filters (2)')).toHaveFocus();
      // What is set can be changed where it is shown, taken off there, or here.
      await press('Remove filter: Provider');
      expect(button('More filters (1)')).toHaveFocus();
      await press('More filters (1)');
      expect(field('Source')).toHaveValue('probe');
      await userEvent.selectOptions(field('Source'), 'Any');
      await userEvent.click(within(form()).getByRole('button', { name: 'Apply' }));
      expect(now()).toEqual({});
    });

    it('sends none of them while one is no object, and none that was given up', async () => {
      render(<Bar panel={LOGS} start={{ provider: 'openai' }} />);
      await press('More filters (1)');
      await userEvent.clear(field('Provider'));
      await userEvent.type(field('User'), 'nobody{Escape}');
      // Escape closed the list of users alone.
      await userEvent.click(within(form()).getByRole('button', { name: 'Apply' }));
      expect(within(form()).getByRole('alert')).toHaveTextContent('Choose one from the list, or paste a whole ID.');
      expect(field('User')).toHaveFocus();
      expect(changed).not.toHaveBeenCalled();
      // What is wrong is said until it is put right.
      await userEvent.type(field('Provider'), 'o');
      expect(within(form()).getByRole('alert')).toBeInTheDocument();
      await userEvent.type(field('User'), 'x');
      expect(within(form()).queryByRole('alert')).toBeNull();
      await userEvent.click(within(form()).getByRole('button', { name: 'Cancel' }));
      expect(screen.queryByRole('form')).toBeNull();
      expect(button('More filters (1)')).toHaveFocus();
      expect(changed).not.toHaveBeenCalled();
      await press('More filters (1)');
      expect(field('Provider')).toHaveValue('openai');
    });

    it('leaves alone what the address had, though it is no whole id', async () => {
      render(<Bar panel={LOGS} start={{ user_id: 'me' }} />);
      await press('More filters (1)');
      await userEvent.type(field('Provider'), 'openai{Enter}');
      expect(now()).toEqual({ user_id: 'me', provider: 'openai' });
    });

    it('has one button for all of them in a narrow window, if they are more than two', async () => {
      const wide = window.matchMedia;
      window.matchMedia = (media) => Object.assign(wide(media), { matches: true });
      try {
        render(<Bar panel={LOGS} start={{ team_id: SUPPORT }} />);
        await waitFor(() => expect(buttons()).toEqual(['Team: support', 'Remove filter: Team', 'Filters (1)', 'Clear all']));
        await press('Filters (1)');
        const labels = [...form().querySelectorAll('label')].map((label) => label.textContent);
        expect(labels).toEqual(['Team', 'Result', 'User', 'Provider', 'Source']);
        await userEvent.selectOptions(field('Result'), 'Provider error');
        await userEvent.type(field('Provider'), 'openai{Enter}');
        expect(now()).toEqual({ team_id: SUPPORT, outcome: 'upstream_error', provider: 'openai' });
        cleanup();
        render(<Bar panel={{ filters: ['q', 'org_id', { name: 'state', options: ['active'] }] }} />);
        expect(buttons()).toEqual(['Organization', 'Status']);
      } finally {
        window.matchMedia = wide;
      }
    });

    it('offers gateway model providers in both a standalone provider filter and MoreFilters without requiring a ULID', async () => {
      const baseFetch = runtime.fetch;
      runtime.fetch = async (input, init) => {
        const url = new URL(String(input), 'http://gateway.test');
        if (url.pathname === '/admin/v1/meta/providers') {
          asked.push(url.pathname);
          return new Response(
            JSON.stringify({
              providers: [
                { id: 'anthropic', display_name: 'Anthropic', base_url: 'https://api.anthropic.com', aliases: [], credentials: [], deployment_fields: [], caller_credential: 'deployment' },
                { id: 'azure_openai', display_name: 'Azure OpenAI', base_url: null, aliases: ['azure'], credentials: [], deployment_fields: [], caller_credential: 'deployment' },
              ],
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          );
        }
        return baseFetch(input, init);
      };

      render(<Bar panel={{ filters: ['provider'] }} />);
      await press('Provider');
      expect(field('Provider')).toHaveFocus();
      expect(field('Provider')).toHaveAttribute('role', 'combobox');
      expect(screen.queryByRole('button', { name: 'Apply' })).toBeNull();
      await userEvent.click(await screen.findByRole('option', { name: /anthropic/ }));
      expect(now()).toEqual({ provider: 'anthropic' });
      await waitFor(() => expect(button('Provider: anthropic')).toHaveFocus());
      cleanup();

      changed.mockClear();
      render(<Bar panel={LOGS} />);
      await press('More filters');
      const providerInput = within(form()).getByLabelText('Provider');
      expect(providerInput).toHaveAttribute('role', 'combobox');
      await userEvent.click(providerInput);
      await userEvent.click(await within(form()).findByRole('option', { name: /azure_openai/ }));
      await userEvent.click(within(form()).getByRole('button', { name: 'Apply' }));
      expect(now()).toEqual({ provider: 'azure_openai' });

      await press('More filters (1)');
      const reopenedInput = within(form()).getByLabelText('Provider');
      await userEvent.clear(reopenedInput);
      await userEvent.type(reopenedInput, 'legacy_retired_provider');
      await userEvent.click(within(form()).getByRole('button', { name: 'Apply' }));
      expect(now()).toEqual({ provider: 'legacy_retired_provider' });
    });
  });
});
