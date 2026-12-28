import { describe, expect, it } from 'vitest';

import { readAddress, sectionAddress, writeAddress } from './listAddress';
import type { ListPanel } from './types';
import { windowFault } from './window';

const keys: ListPanel = {
  kind: 'list',
  path: '/admin/v1/keys',
  detail: { path: '/admin/v1/keys/{id}' },
  search: 'key',
  filters: ['q', { name: 'state', options: ['active', 'revoked'] }, 'team_id'],
};
const logs: ListPanel = {
  kind: 'list',
  path: '/admin/v1/request-logs',
  detail: { path: '/admin/v1/request-logs/{request_id}' },
  window: { days: 1, maxDays: 31, timestamps: true },
  filters: ['outcome'],
};
/** As the request logs are: a week, or more for one team or one tool. */
const narrowed: ListPanel = {
  ...logs,
  window: { days: 1, maxDays: 31, timestamps: true, narrowBeyond: { days: 7, filters: ['team_id', 'tool'] } },
  filters: ['outcome', 'team_id', 'tool'],
};
const read = (query: string, panel: ListPanel) => readAddress(new URLSearchParams(query), panel);

describe('the address of a list', () => {
  it('has the filters and the open row, and nothing the list does not know', () => {
    expect(read('team_id=T&bogus=1&open=K', keys)).toEqual({ filters: { team_id: 'T' }, window: {}, open: 'K' });
    expect(read('state=active&team_id=+', keys).filters).toEqual({ state: 'active' });
    expect(read('state=melted', keys).filters).toEqual({});
  });

  it('never keeps more of a key than its start', () => {
    expect(read(`q=sk-1a2b3c4d-${'x'.repeat(32)}`, keys).filters).toEqual({ q: '1a2b3c4d' });
  });

  it('opens no row of a list whose rows cannot be read one by one', () => {
    const { detail: _detail, ...deleted } = keys;
    expect(read('open=K', deleted).open).toBeUndefined();
  });

  it('has a range of the list or two dates the gateway takes', () => {
    expect(read('range=week', logs).window).toEqual({ range: 'week' });
    expect(read('range=dates', logs).window).toEqual({});
    expect(read('range=century', logs).window).toEqual({});
    const dates = { from: '2026-12-01T00:00:00Z', to: '2026-12-02T00:00:00Z' };
    expect(read(new URLSearchParams(dates).toString(), logs).window).toEqual(dates);
    expect(read('from=2026-01-01T00:00:00Z&to=2026-12-02T00:00:00Z', logs).window).toEqual({});
    expect(read('range=week', keys).window).toEqual({});
  });

  it('has a long range only with a filter that narrows the list enough', () => {
    expect(read('range=week', narrowed).window).toEqual({ range: 'week' });
    expect(read('range=month', narrowed).window).toEqual({ range: 'week' });
    expect(read('range=month&outcome=success', narrowed).window).toEqual({ range: 'week' });
    expect(read('range=month&team_id=+', narrowed).window).toEqual({ range: 'week' });
    expect(read('range=month&team_id=T', narrowed).window).toEqual({ range: 'month' });
    const dates = (to: string) => ({ from: '2026-12-01T00:00:00Z', to });
    const written = (to: string, more = '') => read(`${new URLSearchParams(dates(to)).toString()}${more}`, narrowed).window;
    expect(written('2026-12-08T00:00:00Z')).toEqual(dates('2026-12-08T00:00:00Z'));
    expect(written('2026-12-08T00:00:01Z')).toEqual({ range: 'week' });
    expect(written('2026-12-08T00:00:01Z', '&tool=t')).toEqual(dates('2026-12-08T00:00:01Z'));
  });

  it('is written with a range its filters allow', () => {
    const after = (filters: Record<string, string>) =>
      writeAddress(new URLSearchParams('range=month&team_id=T'), narrowed, { filters, window: { range: 'month' }, open: undefined }).toString();
    expect(after({ team_id: 'T' })).toBe('team_id=T&range=month');
    expect(after({ team_id: '', outcome: 'success' })).toBe('outcome=success&range=week');
  });

  it('is written over what the list had there and leaves the rest', () => {
    const before = new URLSearchParams('section=crud&team_id=T&q=old&open=K');
    const after = writeAddress(before, keys, { filters: { q: 'new', state: ' ' }, window: {}, open: undefined });
    expect(after.toString()).toBe('section=crud&q=new');
    expect(before.get('q')).toBe('old');
    const state = { filters: { outcome: 'success' }, window: { range: 'hour' }, open: 'R' };
    expect(readAddress(writeAddress(new URLSearchParams(), logs, state), logs)).toEqual(state);
  });

  it('of a section is the section alone', () => {
    expect(sectionAddress('audit_logs')).toBe('?section=audit_logs');
  });
});

describe('two dates', () => {
  const fault = (to: string, filters?: Record<string, string>) => {
    if (narrowed.window === undefined) throw new Error('no window');
    return windowFault(narrowed.window, { from: '2026-12-01T00:00:00Z', to }, filters);
  };

  it('need a filter when they are too far apart without one', () => {
    expect(fault('2026-12-08T00:00:00Z')).toBeUndefined();
    expect(fault('2026-12-08T00:00:01Z')).toBe('wide');
    expect(fault('2026-12-08T00:00:01Z', { outcome: 'success' })).toBe('wide');
    expect(fault('2026-12-08T00:00:01Z', { team_id: 'T' })).toBeUndefined();
    expect(fault('2027-01-02T00:00:00Z', { team_id: 'T' })).toBe('long');
    expect(fault('2027-01-02T00:00:00Z')).toBe('long');
  });
});
