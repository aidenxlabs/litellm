import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { runtime } from '../../api/request';
import { strictI18n } from '../../test/harness';
import { ObjectPicker } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';

let granted: (permission: string) => boolean = () => true;
vi.mock('../../auth/AuthProvider', () => ({ useMe: () => ({ me: undefined, can: (permission: string) => granted(permission) }) }));

const SUPPORT = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const SALES = '01ARZ3NDEKTSV4RRFFQ69G5FA2';
const PROD = '01ARZ3NDEKTSV4RRFFQ69G5FB1';
const REST = 'x'.repeat(32);

/** The gateway: its lists, and every address it was asked for. `hold` keeps the answers to a search back. */
let asked: string[] = [];
let hold: Promise<unknown> | undefined;
const live = runtime.fetch;

beforeEach(async () => {
  await strictI18n();
  granted = () => true;
  asked = [];
  hold = undefined;
  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    asked.push(url.pathname + url.search);
    const q = url.searchParams.get('q');
    if (q !== null) await hold;
    const rows: Record<string, readonly Record<string, string>[]> = {
      '/admin/v1/teams': [{ id: SUPPORT, name: 'support' }, { id: SALES, name: 'sales' }],
      '/admin/v1/keys': [{ id: PROD, name: 'prod', prefix: '1a2b3c4d' }],
      '/admin/v1/users': [{ id: SALES, email: 'ann@example.test' }],
      '/admin/v1/organizations': [{ id: SUPPORT, name: 'acme' }],
    };
    const items = (rows[url.pathname] ?? []).filter((row) => q === null || Object.values(row).some((text) => text.includes(q)));
    return new Response(JSON.stringify({ items, next_cursor: null }), { status: 200, headers: { 'content-type': 'application/json' } });
  };
});

afterEach(() => {
  cleanup();
  runtime.fetch = live;
});

const options = () => screen.queryAllByRole('option').map((option) => option.firstChild?.textContent);

describe('a field where one object is chosen and nothing else', () => {
  function Chooser({ kind, start = '', onChoose }: { kind: ObjectKind; start?: string; onChoose: (id: string) => void }) {
    const [value, setValue] = useState(start);
    return (
      <>
        <label htmlFor="one">One</label>
        <ObjectPicker id="one" kind={kind} value={value} onChange={setValue} onChoose={onChoose} required={false} invalid={false} />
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

  it('takes Enter for the only one that is left, once the gateway has said so', async () => {
    const chosen = vi.fn();
    let answer = () => undefined as void;
    hold = new Promise<void>((done) => (answer = done));
    render(<Chooser kind="team" onChoose={chosen} />);
    await waitFor(() => expect(options()).toHaveLength(2));
    await userEvent.type(field(), 'supp');
    expect(options()).toEqual(['support']);
    // Another team by that name may still come, and Enter may be one of an input method.
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(chosen).not.toHaveBeenCalled();
    await act(async () => answer());
    await waitFor(() => {
      fireEvent.keyDown(field(), { key: 'Enter', keyCode: 229 });
      expect(chosen).not.toHaveBeenCalled();
      fireEvent.keyDown(field(), { key: 'Enter' });
      expect(chosen).toHaveBeenCalledExactlyOnceWith(SUPPORT);
    });
    expect(asked.some((url) => url.includes('q=supp'))).toBe(true);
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

  it('finds a key by a pasted secret and sends no more of it than its start', async () => {
    const chosen = vi.fn();
    render(<Chooser kind="key" onChoose={chosen} />);
    await userEvent.click(field());
    await userEvent.paste(`sk-1a2b3c4d-${REST}`);
    await waitFor(() => expect(asked).toContain('/admin/v1/keys?limit=200&q=1a2b3c4d'));
    await waitFor(() => expect(options()).toEqual(['prod']));
    expect(asked.join()).not.toContain(REST);
    await waitFor(() => {
      fireEvent.keyDown(field(), { key: 'Enter' });
      expect(chosen).toHaveBeenCalledWith(PROD);
    });
  });
});
