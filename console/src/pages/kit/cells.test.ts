import { describe, expect, it } from 'vitest';

import { keySearch, keyStart, keyStatus, relativeTime } from './cells';

describe('a key', () => {
  it('is shown by its start', () => {
    expect(keyStart('1a2b3c4d')).toBe('sk-1a2b3c4d…');
    expect(keyStart(null)).toBe('');
  });

  it('is searched by the eight characters the gateway has of it', () => {
    expect(keySearch(`sk-1a2b3c4d-${'x'.repeat(32)}`)).toBe('1a2b3c4d');
    expect(keySearch(' sk-1a2b ')).toBe('1a2b');
    expect(keySearch('mobile')).toBe('mobile');
    expect(keySearch('mobile-production')).toBe('mobile-production');
  });
});

describe('the status of a key', () => {
  const now = new Date('2026-12-27T12:00:00Z');
  const cases: [string, string | null, string][] = [
    ['active', null, 'active'],
    ['active', '2027-01-03T11:00:00Z', 'expires_soon'],
    ['active', '2027-01-03T12:00:00Z', 'expires_soon'],
    ['active', '2027-01-03T12:00:01Z', 'active'],
    // The gateway writes that a key has expired some time after it did.
    ['active', '2026-12-27T12:00:00Z', 'expired'],
    ['expired', '2026-12-01T00:00:00Z', 'expired'],
    ['blocked', '2026-12-01T00:00:00Z', 'blocked'],
    ['rotating', '2026-12-28T00:00:00Z', 'rotating'],
    ['revoked', '2026-12-28T00:00:00Z', 'revoked'],
    ['pending_claim', null, 'pending_claim'],
  ];
  it.each(cases)('%s until %s is %s', (state, expires_at, status) => {
    expect(keyStatus({ state, expires_at }, now)).toBe(status);
  });
});

describe('a time beside now', () => {
  const now = new Date('2026-12-27T12:00:00Z');
  const cases: [string, Intl.RelativeTimeFormatUnit, number][] = [
    ['2026-12-27T11:59:31Z', 'second', 0],
    ['2026-12-27T12:00:20Z', 'second', 0],
    ['2026-12-27T11:58:00Z', 'minute', -2],
    ['2026-12-27T11:00:01Z', 'minute', -59],
    ['2026-12-27T08:00:00Z', 'hour', -4],
    ['2026-12-26T12:00:00Z', 'day', -1],
    ['2027-03-01T12:00:00Z', 'day', 64],
    ['2024-12-26T12:00:00Z', 'year', -2],
  ];
  it.each(cases)('%s is told in the largest whole %s', (at, unit, value) => {
    expect(relativeTime(at, now)).toEqual({ unit, value });
  });
});
