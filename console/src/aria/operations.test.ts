import { describe, expect, it } from 'vitest';

import { OperationError, prepare, toolsFor } from './operations';

const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';

describe('aria operations contract', () => {
  it('prepares get_spend with default user/me scope, YYYY-MM-DD window and resource group_by', () => {
    const prepared = prepare('get_spend', { group_by: 'model' });
    const url = new URL(prepared.path, 'http://gateway.test');
    expect(url.pathname).toBe('/admin/v1/spend');
    expect(url.searchParams.get('scope_type')).toBe('user');
    expect(url.searchParams.get('scope_id')).toBe('me');
    // Thirty days, today the last of them: the gateway leaves the day it is given as the end out.
    const day = (ahead: number) => new Date(Date.now() + ahead * 86_400_000).toISOString().slice(0, 10);
    expect(url.searchParams.get('from')).toBe(day(-29));
    expect(url.searchParams.get('to')).toBe(day(1));
    expect(url.searchParams.get('group_by')).toBe('resource');
  });

  it('accepts explicit spend scope and granularity and rejects incomplete non-user scopes', () => {
    const prepared = prepare('get_spend', {
      scope_type: 'team',
      scope_id: TEAM,
      from: '2026-12-01',
      to: '2026-12-29',
      granularity: 'day',
    });
    const url = new URL(prepared.path, 'http://gateway.test');
    expect(url.searchParams.get('scope_type')).toBe('team');
    expect(url.searchParams.get('scope_id')).toBe(TEAM);
    expect(url.searchParams.get('granularity')).toBe('day');

    expect(() => prepare('get_spend', { scope_type: 'team' })).toThrowError(OperationError);
    expect(() => prepare('get_spend', { scope_id: TEAM })).toThrowError(OperationError);
  });

  it('prepares get_analytics with default YYYY-MM-DD window and optional report query parameters', () => {
    const prepared = prepare('get_analytics', { report: 'requests', group_by: 'route_family' });
    const url = new URL(prepared.path, 'http://gateway.test');
    expect(url.pathname).toBe('/admin/v1/analytics/requests');
    expect(url.searchParams.get('from')).toMatch(/^\d{4}-\d{2}-\d{2}$/);
    expect(url.searchParams.get('to')).toMatch(/^\d{4}-\d{2}-\d{2}$/);
    expect(url.searchParams.get('group_by')).toBe('route_family');
  });

  it('prepares list_request_logs with default RFC 3339 window and real backend filters', () => {
    const prepared = prepare('list_request_logs', { outcome: 'error', provider: 'openai', limit: 20 });
    const url = new URL(prepared.path, 'http://gateway.test');
    expect(url.pathname).toBe('/admin/v1/request-logs');
    expect(url.searchParams.get('from')).toMatch(/^\d{4}-\d{2}-\d{2}T/);
    expect(url.searchParams.get('to')).toMatch(/^\d{4}-\d{2}-\d{2}T/);
    expect(url.searchParams.get('outcome')).toBe('error');
    expect(url.searchParams.get('provider')).toBe('openai');
    expect(url.searchParams.get('limit')).toBe('20');

    expect(() => prepare('list_request_logs', { model: 'gpt-4o' })).toThrowError(/unknown argument: model/);
  });

  it('includes scopes on create_key with a default of ["inference"] and array tool schema', () => {
    const defaulted = prepare('create_key', { team_id: TEAM, name: 'ci-runner' });
    expect(defaulted.body).toEqual({ team_id: TEAM, name: 'ci-runner', scopes: ['inference'] });

    const explicit = prepare('create_key', { team_id: TEAM, name: 'ops-key', scopes: ['inference', 'mcp'] });
    expect(explicit.body).toEqual({ team_id: TEAM, name: 'ops-key', scopes: ['inference', 'mcp'] });

    expect(() => prepare('create_key', { team_id: TEAM, name: 'bad', scopes: 'inference' })).toThrowError(OperationError);

    const createKeyTool = toolsFor(() => true).find((tool) => tool.function.name === 'create_key');
    expect(createKeyTool?.function.parameters.properties['scopes']).toMatchObject({
      type: 'array',
      items: { type: 'string' },
    });
  });

  it('requires period and a decimal string amount on create_budget_adjustment', () => {
    const prepared = prepare('create_budget_adjustment', {
      scope_type: 'team',
      scope_id: TEAM,
      period: 'month',
      amount: '25.00',
      reason: 'quarterly top-up',
    });
    expect(prepared.body).toEqual({
      scope_type: 'team',
      scope_id: TEAM,
      period: 'month',
      amount: '25.00',
      reason: 'quarterly top-up',
    });

    expect(() =>
      prepare('create_budget_adjustment', {
        scope_type: 'team',
        scope_id: TEAM,
        amount: '25.00',
        reason: 'missing period',
      }),
    ).toThrowError(/missing argument: period/);

    expect(() =>
      prepare('create_budget_adjustment', {
        scope_type: 'team',
        scope_id: TEAM,
        period: 'month',
        amount: 25,
        reason: 'float instead of decimal string',
      }),
    ).toThrowError(/argument amount must be string/);
  });
});
