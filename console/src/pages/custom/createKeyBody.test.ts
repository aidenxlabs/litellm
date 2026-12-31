import { describe, expect, it } from 'vitest';

import type { Grant } from '../../api/client';
import { NEW_KEY, draftOf, keyBody, lastDay, mayOwn, misread, problemsOf, teamBudget } from './createKeyBody';
import type { Balance, KeyDraft } from './createKeyBody';

const today = new Date('2026-12-27T15:30:00Z');
const named: KeyDraft = { ...NEW_KEY, name: 'ci', team: 'T1' };

const balance = (held: Partial<Balance>): Balance => ({
  resource_kind: null,
  period: 'month',
  hard_limit: null,
  settled: '0',
  reserved: '0',
  adjustments: '0',
  ...held,
});

describe('the body of a new key', () => {
  it('says only what was chosen', () => {
    expect(keyBody({ ...named, expiry: 'never' }, today)).toEqual({
      name: 'ci',
      team_id: 'T1',
      scopes: ['inference'],
    });
  });

  it('ends a key after its last day, which is a whole one', () => {
    expect(keyBody({ ...named, expiry: { days: 90 } }, today)['expires_at']).toBe('2027-03-28T00:00:00Z');
    expect(lastDay({ days: 90 }, today)).toBe('2027-03-27');
    expect(keyBody({ ...named, expiry: { date: '2026-12-31' } }, today)['expires_at']).toBe('2027-01-01T00:00:00Z');
    expect(lastDay({ date: '2026-12-31' }, today)).toBe('2026-12-31');
    expect(lastDay('never', today)).toBeUndefined();
  });

  it('counts the days in UTC, wherever the reader is', () => {
    expect(lastDay({ days: 30 }, new Date('2026-12-27T23:59:59Z'))).toBe('2027-01-26');
    expect(lastDay({ days: 30 }, new Date('2026-12-28T00:00:00Z'))).toBe('2027-01-27');
  });

  it('is of 90 days and may call models until something else is chosen', () => {
    expect(NEW_KEY.expiry).toEqual({ days: 90 });
    expect(NEW_KEY.scopes).toEqual(['inference']);
    expect(NEW_KEY.models).toBe('all');
  });

  it('has no limits until one is filled in, and a budget of nothing is one', () => {
    expect(keyBody({ ...named, limits: {} }, today)).not.toHaveProperty('limit_policy');
    expect(keyBody({ ...named, limits: { period: 'day' } }, today)).not.toHaveProperty('limit_policy');
    expect(keyBody({ ...named, limits: { hard_limit: '0' } }, today)['limit_policy']).toEqual({
      budget: { hard_limit: '0', period: 'month' },
    });
    expect(
      keyBody({ ...named, limits: { hard_limit: '20.50', soft_limit: '15', period: 'week', rpm: '60', max_concurrency: '4' } }, today)[
        'limit_policy'
      ],
    ).toEqual({
      budget: { hard_limit: '20.50', soft_limit: '15', period: 'week' },
      rate: { rpm: 60, max_concurrency: 4 },
    });
  });

  it('names the models, the lists, the project and the owner that were chosen', () => {
    expect(
      keyBody(
        {
          ...named,
          expiry: 'never',
          owner: { kind: 'service_account', id: 'S1' },
          models: ['gpt-4o', ' claude ', ''],
          lists: { allowed_tags: ['prod', ''], policies: [''] },
          project: 'P1',
        },
        today,
      ),
    ).toEqual({
      name: 'ci',
      team_id: 'T1',
      owner: { service_account_id: 'S1' },
      scopes: ['inference'],
      allowed_models: ['gpt-4o', 'claude'],
      allowed_tags: ['prod'],
      project_id: 'P1',
    });
    expect(keyBody({ ...named, owner: { kind: 'user', id: 'U1' } }, today)['owner']).toEqual({ user_id: 'U1' });
    expect(keyBody(named, today)).not.toHaveProperty('allowed_models');
    expect(keyBody(named, today)).not.toHaveProperty('owner');
  });
});

describe('what is wrong with a new key', () => {
  it('names each field that is missing', () => {
    expect([...problemsOf({ ...NEW_KEY, scopes: [] }, today).keys()]).toEqual(['name', 'team_id', 'scopes']);
    expect([...problemsOf({ ...named, name: '  ' }, today).keys()]).toEqual(['name']);
    expect([...problemsOf({ ...named, owner: { kind: 'user', id: '' } }, today).keys()]).toEqual(['owner']);
    expect([...problemsOf({ ...named, models: [' '] }, today).keys()]).toEqual(['allowed_models']);
    expect(problemsOf(named, today).size).toBe(0);
  });

  it('refuses a last day that is over and takes today', () => {
    expect(problemsOf({ ...named, expiry: { date: '2026-12-26' } }, today).has('expires_at')).toBe(true);
    expect(problemsOf({ ...named, expiry: { date: '' } }, today).has('expires_at')).toBe(true);
    expect(problemsOf({ ...named, expiry: { date: '2026-12-27' } }, today).size).toBe(0);
  });

  it('refuses a limit that is no amount or no whole number, and a warning above the budget', () => {
    const wrong = (limits: KeyDraft['limits']) => [...problemsOf({ ...named, limits }, today).keys()];
    expect(wrong({ hard_limit: '1e3' })).toEqual(['limit_policy.budget.hard_limit']);
    expect(wrong({ hard_limit: '-1' })).toEqual(['limit_policy.budget.hard_limit']);
    expect(wrong({ rpm: '1.5' })).toEqual(['limit_policy.rate.rpm']);
    expect(wrong({ tpd: '99999999999999999999' })).toEqual(['limit_policy.rate.tpd']);
    expect(wrong({ hard_limit: '10', soft_limit: '10.01' })).toEqual(['limit_policy.budget.soft_limit']);
    expect(wrong({ hard_limit: '10', soft_limit: '10.0' })).toEqual([]);
    expect(wrong({ soft_limit: '5' })).toEqual([]);
  });
});

describe('a document read as a form', () => {
  it('comes back as it was written', () => {
    const draft: KeyDraft = {
      ...named,
      owner: { kind: 'user', id: 'U1' },
      scopes: ['inference', 'mcp'],
      models: ['gpt-4o'],
      expiry: { date: '2027-02-10' },
      limits: { hard_limit: '20', soft_limit: '15', period: 'day', tpm: '1000' },
      lists: { default_tags: ['a', 'b'] },
      project: 'P1',
    };
    expect(draftOf(keyBody(draft, today), today)).toEqual({ draft, onlyInJson: [] });
    expect(draftOf(keyBody(named, today), today)).toEqual({ draft: named, onlyInJson: [] });
  });

  it('reads what is missing, null or empty as nothing chosen', () => {
    const body = { name: 'ci', team_id: 'T1', scopes: ['mcp'], expires_at: null, limit_policy: null, allowed_models: [] };
    expect(draftOf(body, today).draft).toEqual({ ...named, scopes: ['mcp'], expiry: 'never' });
  });

  it('keeps what only the document can say, and names it', () => {
    const body = {
      ...keyBody(named, today),
      allowed_cidrs: ['10.0.0.0/8'],
      limit_policy: { budget: { hard_limit: '5', period: 'month' }, rate: { enforce: 'on_upstream_pressure' }, resource_budgets: [] },
    };
    const { draft, onlyInJson } = draftOf(body, today);
    expect(onlyInJson).toEqual(['allowed_cidrs', 'limit_policy.rate.enforce', 'limit_policy.resource_budgets']);
    expect(keyBody(draft, today)).toEqual(body);
    expect(keyBody({ ...draft, limits: {} }, today)['limit_policy']).toEqual({
      rate: { enforce: 'on_upstream_pressure' },
      resource_budgets: [],
    });
  });

  it('keeps an end within a day as it is written', () => {
    const body = { ...keyBody(named, today), expires_at: '2027-01-05T12:00:00+02:00' };
    const { draft } = draftOf(body, today);
    expect(draft.expiry).toEqual({ at: '2027-01-05T12:00:00+02:00' });
    expect(keyBody(draft, today)).toEqual(body);
    expect(lastDay(draft.expiry, today)).toBe('2027-01-05');
  });

  it('says which field a form cannot show', () => {
    const body = keyBody(named, today);
    expect(misread(body)).toBeUndefined();
    expect(misread([])).toEqual({ path: '', expected: 'object' });
    expect(misread({ ...body, name: 5 })).toEqual({ path: 'name', expected: 'text' });
    expect(misread({ ...body, scopes: 'inference' })).toEqual({ path: 'scopes', expected: 'list' });
    expect(misread({ ...body, expires_at: 'soon' })).toEqual({ path: 'expires_at', expected: 'time' });
    expect(misread({ ...body, owner: { user_id: 'U1', service_account_id: 'S1' } })).toEqual({ path: 'owner', expected: 'owner' });
    expect(misread({ ...body, owner: {} })).toEqual({ path: 'owner', expected: 'owner' });
    expect(misread({ ...body, limit_policy: { budget: { hard_limit: 5 } } })).toEqual({
      path: 'limit_policy.budget.hard_limit',
      expected: 'decimal',
    });
  });

  it('takes the same instants for an end as any other form', () => {
    const endsAt = (expires_at: string) => misread({ ...keyBody(named, today), expires_at });
    for (const end of ['2027-03-28T00:00:00Z', '2027-03-28T08:30:00.5+08:00', '2027-03-28T00:00Z']) expect(endsAt(end), end).toBeUndefined();
    for (const end of ['2027-02-30T00:00:00Z', '2027-03-28T24:00:00Z', '2027-03-28']) {
      expect(endsAt(end), end).toEqual({ path: 'expires_at', expected: 'time' });
    }
  });
});

describe('what is left of the budget of a team', () => {
  it('is that of the period with the least left', () => {
    const balances = [
      balance({ hard_limit: '500', settled: '462' }),
      balance({ period: 'day', hard_limit: '20', settled: '18', reserved: '1' }),
      balance({ period: 'week', hard_limit: '1', settled: '1', resource_kind: 'model_group' }),
    ];
    expect(teamBudget(balances)).toEqual({ used: '19', limit: '20', left: '1', period: 'day' });
  });

  it('counts an adjustment as the gateway does', () => {
    expect(teamBudget([balance({ hard_limit: '100', settled: '40', adjustments: '-10' })])).toEqual({
      used: '50',
      limit: '100',
      left: '50',
      period: 'month',
    });
  });

  it('is unknown without a limit', () => {
    expect(teamBudget([balance({ settled: '5' })])).toBeUndefined();
    expect(teamBudget([])).toBeUndefined();
  });
});

describe('whether a key of a team may be the caller’s own', () => {
  const may = (grants: Grant[], project = '') => mayOwn(grants, 'T1', 'O1', project);

  it('is by a role in the team, in its organization or in the project chosen', () => {
    expect(may([{ role: 'member', scope: { type: 'team', id: 'T1' } }])).toBe(true);
    expect(may([{ role: 'org_admin', scope: { type: 'org', id: 'O1' } }])).toBe(true);
    expect(may([{ role: 'member', scope: { type: 'project', id: 'P1' } }], 'P1')).toBe(true);
  });

  it('is not by a role elsewhere', () => {
    expect(may([{ role: 'platform_admin', scope: { type: 'platform' } }])).toBe(false);
    expect(may([{ role: 'member', scope: { type: 'team', id: 'T2' } }])).toBe(false);
    expect(may([{ role: 'org_admin', scope: { type: 'org', id: 'O2' } }])).toBe(false);
    expect(may([{ role: 'member', scope: { type: 'project', id: 'P1' } }], 'P2')).toBe(false);
    expect(mayOwn([{ role: 'org_admin', scope: { type: 'org', id: 'O1' } }], 'T1', undefined, '')).toBe(false);
  });
});
