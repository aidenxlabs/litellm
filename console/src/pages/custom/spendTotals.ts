import type { Me } from '../../api/client';
import { add, compare, divide, subtract } from '../kit/decimal';

/** Whole UTC days from `from` up to and without `to`, as the gateway reads a span of spend. */
export interface Period {
  from: string;
  to: string;
}

export type PeriodKind = 'month' | 'week' | 'days30';

/** The spend and the requests of one day in one grouping, as `/admin/v1/spend` lists them. */
export interface SpendRow {
  scope_id: string;
  period_start: string;
  cost: string;
  requests: number;
  resource_kind: string | null;
  resource_id: string | null;
  provider: string | null;
  user_id: string | null;
}

export interface Total {
  cost: string;
  requests: number;
}

const DAY_MS = 86_400_000;

const dayAt = (ms: number): string => new Date(ms).toISOString().slice(0, 10);

/** The days of a period that ends today, or of the two days a reader chose, both of them included. */
export function periodOf(kind: PeriodKind | Period, now: Date): Period {
  if (typeof kind === 'object') return { from: kind.from, to: dayAt(Date.parse(kind.to) + DAY_MS) };
  const to = dayAt(now.getTime() + DAY_MS);
  switch (kind) {
    case 'month':
      return { from: `${dayAt(now.getTime()).slice(0, 8)}01`, to };
    case 'week':
      return { from: dayAt(now.getTime() - 6 * DAY_MS), to };
    case 'days30':
      return { from: dayAt(now.getTime() - 29 * DAY_MS), to };
  }
}

export function daysOf({ from, to }: Period): string[] {
  const days = [];
  for (let at = Date.parse(from); at < Date.parse(to); at += DAY_MS) days.push(dayAt(at));
  return days;
}

export const sumOf = (parts: readonly Total[]): Total =>
  parts.reduce<Total>((sum, { cost, requests }) => ({ cost: add(sum.cost, cost), requests: sum.requests + requests }), {
    cost: '0',
    requests: 0,
  });

/** What `parts` leave of `total`, be it money or only requests that cost nothing; undefined when that is
 * nothing. */
export function withRest(parts: readonly Total[], total: Total): Total | undefined {
  const sum = sumOf(parts);
  const left = subtract(total.cost, sum.cost);
  const cost = compare(left, '0') > 0 ? left : '0';
  const requests = Math.max(0, total.requests - sum.requests);
  return cost === '0' && requests === 0 ? undefined : { cost, requests };
}

/** What a thousand requests cost; undefined when there was none. */
export const perThousand = (cost: string, requests: number): string | undefined =>
  requests === 0 ? undefined : divide(cost, `${String(requests)}e-3`);

const UUID = /^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/i;
const DIGITS = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

/** The id of a resource as every list of the gateway has it, a ULID. In the totals of what was spent the
 * same id is written as a UUID. */
export function listedId(id: string): string {
  if (!UUID.test(id)) return id;
  const bits = BigInt(`0x${id.replaceAll('-', '')}`);
  return Array.from({ length: 26 }, (_, at) => DIGITS.charAt(Number((bits >> BigInt(5 * (25 - at))) & 31n))).join('');
}

/** The key of what has no series of its own. */
export const OTHER = '';

export interface Series {
  key: string;
  /** One amount for each day. */
  values: readonly string[];
}

/** The spend of `rows` by day: a series for each of the two keys that cost the most, and one for all the
 * others together, which is where a row without a key belongs. */
export function byDay(
  rows: readonly SpendRow[],
  keyOf: (row: SpendRow) => string,
  days: readonly string[],
): { days: readonly string[]; series: readonly Series[] } {
  const spent = (of: readonly SpendRow[]) => sumOf(of).cost;
  const keys = [...new Set(rows.map(keyOf))].filter((key) => key !== OTHER);
  const most = keys
    .map((key) => ({ key, cost: spent(rows.filter((row) => keyOf(row) === key)) }))
    .sort((a, b) => compare(b.cost, a.cost))
    .slice(0, 2)
    .map(({ key }) => key);
  const series = [...most, OTHER].map((key): Series => {
    const own = rows.filter((row) => (key === OTHER ? !most.includes(keyOf(row)) : keyOf(row) === key));
    return { key, values: days.map((day) => spent(own.filter((row) => row.period_start === day))) };
  });
  return { days, series: series.filter(({ values }) => values.some((value) => compare(value, '0') > 0)) };
}

/** What of each day of `total` is in none of `parts`: rows that say no more than that. */
export function restByDay(parts: readonly SpendRow[], total: readonly SpendRow[]): SpendRow[] {
  return [...new Set(total.map((row) => row.period_start))].flatMap((day) => {
    const of = (rows: readonly SpendRow[]) => rows.filter((row) => row.period_start === day);
    const rest = withRest(of(parts), sumOf(of(total)));
    if (rest === undefined) return [];
    const unknown = { scope_id: OTHER, resource_kind: null, resource_id: null, provider: null, user_id: null };
    return [{ ...unknown, ...rest, period_start: day }];
  });
}

/** How far a caller sees who spends: whole organizations; the teams it holds a role in; itself; or anything
 * it knows the id of, without a list to choose from. */
export type ScopeChoice = 'org' | 'ids' | 'teams' | 'me';

const REACH: Readonly<Record<string, ScopeChoice>> = {
  platform_admin: 'org',
  platform_viewer: 'org',
  org_admin: 'org',
  billing_admin: 'ids',
  team_admin: 'teams',
  viewer: 'teams',
};

const WIDEST: readonly ScopeChoice[] = ['org', 'ids', 'teams'];

/** The widest view one of the roles in `grants` gives. */
export function scopeChoice(grants: Me['grants']): ScopeChoice {
  const held = grants.map(({ role }) => REACH[role]);
  return WIDEST.find((choice) => held.includes(choice)) ?? 'me';
}

/** The teams one of the roles in `grants` gives the spend of, without those already `listed`. */
export const grantedTeams = (grants: Me['grants'], listed: readonly string[]): string[] =>
  grants.flatMap(({ role, scope }) =>
    REACH[role] === 'teams' && scope.type === 'team' && !listed.includes(scope.id) ? [scope.id] : [],
  );
