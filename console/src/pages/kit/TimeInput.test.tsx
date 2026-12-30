import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { strictI18n } from '../../test/harness';
import { TimeInput } from './TimeInput';
import { instantOf, localOf } from './window';

const zone = process.env['TZ'];

beforeEach(async () => {
  await strictI18n();
  process.env['TZ'] = 'Asia/Shanghai';
});

afterEach(() => {
  cleanup();
  if (zone === undefined) delete process.env['TZ'];
  else process.env['TZ'] = zone;
});

function Harness({ start = '', instant = false, required = false }: { start?: string; instant?: boolean; required?: boolean }) {
  const [value, setValue] = useState(start);
  return (
    <>
      <label htmlFor="when">When</label>
      <TimeInput id="when" value={value} onChange={setValue} instant={instant} required={required} invalid={false} />
      <span data-testid="value">{value}</span>
    </>
  );
}

const field = () => screen.getByLabelText<HTMLInputElement>('When');
const held = () => screen.getByTestId('value').textContent;

describe('an instant', () => {
  it('is shown as the reader’s clock has it, and is what it was until it is changed', async () => {
    render(<Harness instant start="2027-03-28T16:30:05.123456Z" />);
    expect(field()).toHaveAttribute('type', 'datetime-local');
    expect(field()).toHaveValue('2027-03-29T00:30:05');
    expect(held()).toBe('2027-03-28T16:30:05.123456Z');
    expect(screen.getByText('In your time zone, Asia/Shanghai.')).toBeInTheDocument();
    expect(field()).toHaveAccessibleDescription('In your time zone, Asia/Shanghai.');
  });

  it('goes out in UTC, whichever offset it came with', async () => {
    const user = userEvent.setup();
    render(<Harness instant start="2027-03-28T10:00:00-05:00" />);
    expect(field()).toHaveValue('2027-03-28T23:00');
    await user.clear(field());
    await user.type(field(), '2027-03-29T07:15');
    expect(held()).toBe('2027-03-28T23:15:00Z');
  });

  it('is nothing once it is cleared', () => {
    render(<Harness instant start="2027-03-28T16:30:05Z" />);
    fireEvent.change(field(), { target: { value: '' } });
    expect(held()).toBe('');
  });

  it('that cannot be read is kept, and the field is empty', () => {
    render(<Harness instant start="soon" />);
    expect(field()).toHaveValue('');
    expect(held()).toBe('soon');
  });
});

describe('a day', () => {
  it('is one of no zone', async () => {
    const user = userEvent.setup();
    render(<Harness start="2027-03-28" required />);
    expect(field()).toHaveAttribute('type', 'date');
    expect(field()).toHaveValue('2027-03-28');
    expect(field()).toBeRequired();
    expect(screen.queryByText(/time zone/)).toBeNull();
    await user.clear(field());
    await user.type(field(), '2027-04-01');
    expect(held()).toBe('2027-04-01');
  });
});

describe('the clock of the reader', () => {
  it('and the instant it shows are each made of the other, also where the clocks change', () => {
    process.env['TZ'] = 'America/New_York';
    expect(localOf('2027-03-14T06:59:59Z')).toBe('2027-03-14T01:59:59');
    expect(localOf('2027-03-14T07:00:00Z')).toBe('2027-03-14T03:00');
    expect(instantOf('2027-03-14T03:00')).toBe('2027-03-14T07:00:00Z');
    expect(instantOf('2027-07-01T00:00:30')).toBe('2027-07-01T04:00:30Z');
    expect(instantOf('')).toBe('');
    expect(localOf('')).toBe('');
  });
});
