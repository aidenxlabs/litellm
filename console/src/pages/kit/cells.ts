import { money } from './decimal';

export const capital = (words: string): string => words.charAt(0).toUpperCase() + words.slice(1);

/** The words of a field name that a reader sees written otherwise. */
const WORDS: ReadonlyMap<string, string> = new Map([
  ['id', 'ID'],
  ['ids', 'IDs'],
  ['org', 'organization'],
  ['api', 'API'],
  ['doc', 'document'],
  ['http', 'HTTP'],
  ['ip', 'IP'],
  ['mcp', 'MCP'],
  ['url', 'URL'],
  ['us', '(µs)'],
  ['dau', 'daily active users'],
  ['wau', 'weekly active users'],
  ['mau', 'monthly active users'],
]);

/** The words of a name of the gateway's, like `team_id`. */
export const wordsOf = (name: string): string => name.split('_').map((word) => WORDS.get(word) ?? word).join(' ');
/** Such a name as one writes it where it stands alone. */
export const inWords = (name: string): string => capital(wordsOf(name));

/** What the gateway keeps of a key in the clear: this many characters after `sk-`. */
const KEPT = 8;

/** A key as a reader knows it: its start, which is all there is of it. */
export const keyStart = (prefix: string | null): string => (prefix === null ? '' : `sk-${prefix}…`);

/** What to search the keys for when `text` was typed or pasted: of a key only the part the gateway can
 * find it by, and nothing else of it. */
export function keySearch(text: string): string {
  const typed = text.trim();
  return typed.startsWith('sk-') ? typed.slice('sk-'.length).slice(0, KEPT) : typed;
}

const WHOLE_KEY = /(sk-[0-9A-Za-z]{8})-[0-9A-Za-z]{32}/g;

/** `text` with every whole key in it cut to its start, which is no secret. */
export const withoutKeys = (text: string): string => text.replace(WHOLE_KEY, '$1');

/** How long before its end a key is said to expire soon. */
const SOON_MS = 7 * 86_400_000;

/** What a reader has to know of a key at `now`: its state, but that an active one ends soon or has ended.
 * The gateway writes the end of a key down only some time after it. */
export function keyStatus(key: { state: string; expires_at: string | null }, now: Date): string {
  if (key.state !== 'active' || key.expires_at === null) return key.state;
  const left = Date.parse(key.expires_at) - now.getTime();
  if (left <= 0) return 'expired';
  return left <= SOON_MS ? 'expires_soon' : 'active';
}

type Row = Readonly<Record<string, unknown>>;

/** A key of a list in the fields a reader knows it by. What it was used for is there once `row` says it. */
export function keyRow(row: Row, now: Date, words: { serviceAccount: string; neverUsed: string }): Row {
  const text = (name: string) => (typeof row[name] === 'string' ? row[name] : null);
  const start = keyStart(text('prefix'));
  const state = text('state');
  const spent = text('spend_month');
  return {
    ...row,
    name: text('name') || start,
    key: start,
    owner: text('owner_user_id') ?? (text('owner_service_account_id') === null ? null : words.serviceAccount),
    status: state === null ? null : keyStatus({ state, expires_at: text('expires_at') }, now),
    // Without a log of the last use there is only its day.
    ...(spent === null
      ? {}
      : {
          last_used_at: text('last_used_at') ?? text('last_used_on') ?? words.neverUsed,
          spend_this_month: money(spent),
        }),
  };
}

/** The time `at` as a clock here shows it, with its day when that is not the day of `now`. */
export function clock(at: string, now: Date, language: string): string {
  const then = new Date(at);
  const time = { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' } as const;
  if (then.toDateString() === now.toDateString()) return then.toLocaleTimeString(language, time);
  const year = then.getFullYear() === now.getFullYear() ? {} : ({ year: 'numeric' } as const);
  return then.toLocaleString(language, { month: 'short', day: 'numeric', ...year, ...time });
}

/** How long `ms` milliseconds are: in seconds once there is a whole one. */
export function spanOf(ms: number, language: string): string {
  const [value, unit] = ms < 1000 ? [ms, 'millisecond'] : [ms / 1000, 'second'];
  return new Intl.NumberFormat(language, { style: 'unit', unit, maximumFractionDigits: 1 }).format(value);
}

const UNITS: readonly (readonly [Intl.RelativeTimeFormatUnit, number])[] = [
  ['year', 365 * 86_400_000],
  ['day', 86_400_000],
  ['hour', 3_600_000],
  ['minute', 60_000],
];

/** How far `at` is from `now`, in the largest unit it has a whole one of: the past is negative, and less
 * than a minute is none. */
export function relativeTime(at: string, now: Date): { unit: Intl.RelativeTimeFormatUnit; value: number } {
  const span = Date.parse(at) - now.getTime();
  for (const [unit, ms] of UNITS) {
    if (Math.abs(span) >= ms) return { unit, value: Math.trunc(span / ms) };
  }
  return { unit: 'second', value: 0 };
}
