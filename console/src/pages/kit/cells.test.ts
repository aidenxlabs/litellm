import { describe, expect, it } from 'vitest';

import { clock, inWords, keySearch, keyStart, keyStatus, relativeTime, spanOf, withoutKeys } from './cells';

describe('a name of the gateway', () => {
  it.each([
    ['team_id', 'Team ID'],
    ['mcp_server', 'MCP server'],
    ['owner_org_id', 'Owner organization ID'],
    ['latency_us', 'Latency (µs)'],
    ['dau', 'Daily active users'],
    ['doc_kind', 'Document kind'],
    ['agent_identity_providers_list', 'Agent identity providers list'],
  ])('%s is written %s', (name, words) => {
    expect(inWords(name)).toBe(words);
  });
});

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

  it('is cut to its start wherever it stands, and nothing else is', () => {
    const rest = 'x'.repeat(32);
    expect(withoutKeys(`sk-1a2b3c4d-${rest}`)).toBe('sk-1a2b3c4d');
    expect(withoutKeys(`Bearer sk-1a2b3c4d-${rest}, sk-5e6f7a8b-${rest}`)).toBe('Bearer sk-1a2b3c4d, sk-5e6f7a8b');
    for (const name of ['sk-platform-team', 'mobile', '']) expect(withoutKeys(name)).toBe(name);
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

describe('the time of an entry', () => {
  // What a clock on the wall of the reader shows, wherever that is.
  const now = new Date(2026, 11, 28, 15, 0, 0);
  const at = (...parts: [number, number, number, number, number, number]) => clock(new Date(...parts).toISOString(), now, 'en');

  it('is of the clock, with its day when that is not today', () => {
    expect(at(2026, 11, 28, 14, 58, 7)).toBe('14:58:07');
    expect(at(2026, 11, 28, 0, 0, 5)).toBe('00:00:05');
    expect(at(2026, 11, 27, 23, 59, 59)).toBe('Dec 27, 23:59:59');
    expect(at(2025, 11, 28, 14, 58, 7)).toBe('Dec 28, 2025, 14:58:07');
  });
});

describe('how long something took', () => {
  it('is told in milliseconds under a second', () => {
    expect(spanOf(0, 'en')).toBe('0 ms');
    expect(spanOf(999, 'en')).toBe('999 ms');
    expect(spanOf(1000, 'en')).toBe('1 sec');
    expect(spanOf(1240, 'en')).toBe('1.2 sec');
    expect(spanOf(75_000, 'en')).toBe('75 sec');
  });
});
