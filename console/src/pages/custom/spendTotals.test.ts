import { describe, expect, it } from 'vitest';

import type { Me } from '../../api/client';
import {
  OTHER,
  byDay,
  daysOf,
  grantedTeams,
  listedId,
  perThousand,
  periodOf,
  restByDay,
  scopeChoice,
  sumOf,
  withRest,
} from './spendTotals';
import type { SpendRow } from './spendTotals';

const row = (period_start: string, cost: string, more: Partial<SpendRow> = {}): SpendRow => ({
  scope_id: 'org',
  period_start,
  cost,
  requests: 1,
  resource_kind: null,
  resource_id: null,
  provider: null,
  user_id: null,
  ...more,
});

describe('listedId', () => {
  it('writes a UUID as the lists of the gateway do', () => {
    expect(listedId('01a2bac7-bf48-8082-e120-83e361b02157')).toBe('01MAXCFFT8G21E2843WDGV08AQ');
    expect(listedId('00000000-0000-0000-0000-000000000000')).toBe('0'.repeat(26));
    expect(listedId('ffffffff-ffff-ffff-ffff-ffffffffffff')).toBe(`7${'Z'.repeat(25)}`);
  });

  it('leaves an id alone that is written so', () => {
    expect(listedId('01MAXCFFT8G21E2843WDGV08AQ')).toBe('01MAXCFFT8G21E2843WDGV08AQ');
  });
});

describe('periodOf', () => {
  const now = new Date('2026-12-28T15:00:00Z');

  it('ends after today, in UTC', () => {
    expect(periodOf('month', now)).toEqual({ from: '2026-12-01', to: '2026-12-29' });
    expect(periodOf('week', now)).toEqual({ from: '2026-12-22', to: '2026-12-29' });
    expect(periodOf('days30', now)).toEqual({ from: '2026-11-29', to: '2026-12-29' });
  });

  it('has the first day of a new month in it', () => {
    expect(periodOf('month', new Date('2027-01-01T00:30:00Z'))).toEqual({ from: '2027-01-01', to: '2027-01-02' });
    // Still December in UTC, whatever the clock of the reader says.
    expect(periodOf('month', new Date('2027-01-01T00:30:00+02:00'))).toEqual({ from: '2026-12-01', to: '2027-01-01' });
  });

  it('takes the last day that was chosen in', () => {
    expect(periodOf({ from: '2026-12-30', to: '2026-12-31' }, now)).toEqual({ from: '2026-12-30', to: '2027-01-01' });
  });

  it('names each of its days', () => {
    expect(daysOf({ from: '2026-12-30', to: '2027-01-02' })).toEqual(['2026-12-30', '2026-12-31', '2027-01-01']);
  });
});

describe('totals', () => {
  it('adds up to the last digit', () => {
    const rows = [row('2026-12-01', '0.1', { requests: 2 }), row('2026-12-02', '0.2', { requests: 3 })];
    expect(sumOf(rows)).toEqual({ cost: '0.3', requests: 5 });
    expect(sumOf([])).toEqual({ cost: '0', requests: 0 });
  });

  it('says what the parts leave of the total', () => {
    expect(withRest([{ cost: '10', requests: 1 }, { cost: '20', requests: 2 }], { cost: '35', requests: 4 })).toEqual({
      cost: '5',
      requests: 1,
    });
    expect(withRest([{ cost: '10', requests: 1 }], { cost: '10.00', requests: 1 })).toBeUndefined();
    // More was spent while the parts were read than when the total was: there is nothing to name.
    expect(withRest([{ cost: '11', requests: 2 }], { cost: '10', requests: 1 })).toBeUndefined();
  });

  it('names the requests that are left, though they cost nothing', () => {
    expect(withRest([{ cost: '10', requests: 1 }], { cost: '10', requests: 4 })).toEqual({ cost: '0', requests: 3 });
    expect(withRest([], { cost: '0', requests: 0 })).toBeUndefined();
    // Neither of the two is less than nothing.
    expect(withRest([{ cost: '11', requests: 1 }], { cost: '10', requests: 3 })).toEqual({ cost: '0', requests: 2 });
    expect(withRest([{ cost: '1', requests: 9 }], { cost: '10', requests: 3 })).toEqual({ cost: '9', requests: 0 });
  });

  it('has a cost of a thousand requests when there was one', () => {
    expect(perThousand('3', 0)).toBeUndefined();
    expect(perThousand('1284', 163_016)).toBe('7.876527');
    expect(perThousand('0.000001', 2)).toBe('0.0005');
  });
});

describe('byDay', () => {
  const days = ['2026-12-01', '2026-12-02'];
  const key = (of: SpendRow) => of.provider ?? OTHER;

  it('keeps the two that cost the most and adds the others up', () => {
    const rows = [
      row('2026-12-01', '1', { provider: 'a' }),
      row('2026-12-01', '5', { provider: 'b' }),
      row('2026-12-02', '3', { provider: 'c' }),
      row('2026-12-02', '1', { provider: 'd' }),
      row('2026-12-02', '0.5', { provider: 'b' }),
      row('2026-12-02', '0.25'),
    ];
    expect(byDay(rows, key, days)).toEqual({
      days,
      series: [
        { key: 'b', values: ['5', '0.5'] },
        { key: 'c', values: ['0', '3'] },
        { key: OTHER, values: ['1', '1.25'] },
      ],
    });
  });

  it('has no others when there are none, and no series without spend', () => {
    expect(byDay([row('2026-12-01', '1', { provider: 'a' })], key, days).series).toEqual([{ key: 'a', values: ['1', '0'] }]);
    expect(byDay([row('2026-12-01', '0', { provider: 'a' })], key, days).series).toEqual([]);
  });

  it('tells what of each day the parts leave', () => {
    const total = [row('2026-12-01', '5'), row('2026-12-02', '1')];
    const parts = [row('2026-12-01', '1'), row('2026-12-01', '1.5'), row('2026-12-02', '1')];
    expect(restByDay(parts, total).map(({ period_start, cost }) => [period_start, cost])).toEqual([['2026-12-01', '2.5']]);
  });
});

describe('scopeChoice', () => {
  const grants = (...roles: string[]) => roles.map((role) => ({ role })) as unknown as Me['grants'];

  it('is the widest a role gives', () => {
    for (const role of ['platform_admin', 'platform_viewer', 'org_admin']) expect(scopeChoice(grants(role))).toBe('org');
    for (const role of ['team_admin', 'viewer']) expect(scopeChoice(grants(role))).toBe('teams');
    expect(scopeChoice(grants('member'))).toBe('me');
    expect(scopeChoice(grants('billing_admin'))).toBe('ids');
    expect(scopeChoice(grants('member', 'team_admin'))).toBe('teams');
    expect(scopeChoice(grants('billing_admin', 'org_admin'))).toBe('org');
    expect(scopeChoice(grants('team_admin', 'billing_admin'))).toBe('ids');
    // Neither a project's administrator nor a caller without a role sees more than their own.
    expect(scopeChoice(grants('project_admin'))).toBe('me');
    expect(scopeChoice([])).toBe('me');
  });
});

describe('grantedTeams', () => {
  it('are those of a role that reads what a team spends, once and not again where they are listed', () => {
    const of = (role: string, type: string, id: string) => ({ role, scope: { type, id } });
    const grants = [
      of('org_admin', 'org', 'a'),
      of('team_admin', 'team', 'ant'),
      of('viewer', 'team', 'bee'),
      of('member', 'team', 'cat'),
      of('project_admin', 'project', 'dog'),
    ] as Me['grants'];
    expect(grantedTeams(grants, [])).toEqual(['ant', 'bee']);
    expect(grantedTeams(grants, ['ant', 'eel'])).toEqual(['bee']);
    expect(grantedTeams([], ['ant'])).toEqual([]);
  });
});
