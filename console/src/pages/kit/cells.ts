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
