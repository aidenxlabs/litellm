import type { WindowSpec } from './types';
import type { Values } from './write';

const DAY_MS = 86_400_000;

const day = (at: Date): string => at.toISOString().slice(0, 10);

const two = (value: number): string => String(value).padStart(2, '0');

/** `instant` as the clock of the reader has it, to the second and in the form a browser holds it in: without the
 * seconds where there are none. '' for what is no instant. */
export function localOf(instant: string): string {
  const at = new Date(instant);
  if (Number.isNaN(at.getTime())) return '';
  const date = [String(at.getFullYear()).padStart(4, '0'), two(at.getMonth() + 1), two(at.getDate())].join('-');
  const seconds = at.getSeconds() === 0 ? '' : `:${two(at.getSeconds())}`;
  return `${date}T${two(at.getHours())}:${two(at.getMinutes())}${seconds}`;
}

/** The instant, in UTC, at which the clock of the reader has `local`; '' for ''. */
export const instantOf = (local: string): string => (local === '' ? '' : `${new Date(local).toISOString().slice(0, 19)}Z`);

/** The default `from` and `to` of a window: the last `days`, of days today and those before it. */
export function defaultWindow(spec: WindowSpec, now: Date = new Date()): Values {
  if (spec.timestamps === true) {
    return {
      from: new Date(now.getTime() - spec.days * DAY_MS).toISOString(),
      to: now.toISOString(),
    };
  }
  return {
    from: day(new Date(now.getTime() - (spec.days - 1) * DAY_MS)),
    to: day(now),
  };
}

/** The time ranges a list offers by name, in days; `dates` are two the reader types. */
const RANGES = { hour: 1 / 24, day: 1, week: 7, month: 30 } as const;

type Range = keyof typeof RANGES;
export type WindowPreset = Range | 'dates';

/** The ranges a read that covers `spec` may be asked for. One of days has none shorter than a week. */
export function presetsOf(spec: WindowSpec): readonly WindowPreset[] {
  const ranges = (Object.keys(RANGES) as Range[]).filter(
    (range) => RANGES[range] <= spec.maxDays && (spec.timestamps === true || RANGES[range] >= RANGES.week),
  );
  return [...ranges, 'dates'];
}

/** The `from` and `to` of a range that ends now; of `dates`, which the reader types, the ones the
 * window starts with. */
export function windowOf(preset: WindowPreset, spec: WindowSpec, now: Date): Values {
  return defaultWindow(preset === 'dates' ? spec : { ...spec, days: RANGES[preset] }, now);
}

/** The range that `chosen` is: what the reader chose, or else what the window starts with. */
export function presetIn(spec: WindowSpec, chosen: Values): WindowPreset {
  if (chosen['from'] !== undefined) return 'dates';
  const named = presetsOf(spec).find((preset) =>
    chosen['range'] === undefined ? preset !== 'dates' && RANGES[preset] === spec.days : preset === chosen['range'],
  );
  return named ?? 'dates';
}

/** The `from` and `to` to read for what the reader chose, as of `now`. */
export function windowNow(spec: WindowSpec | undefined, chosen: Values, now: Date = new Date()): Values {
  if (spec === undefined) return {};
  return chosen['from'] === undefined ? windowOf(presetIn(spec, chosen), spec, now) : chosen;
}

/** The query of a read over `spec` for what the reader chose, under the names the read has for it. A read of
 * days that leaves its `to` out is asked for the day after the one chosen, so that this one is in it. */
export function windowQuery(spec: WindowSpec | undefined, chosen: Values = {}): Values {
  if (spec === undefined) return {};
  const { from = '', to = '' } = windowNow(spec, chosen);
  const counted = spec.timestamps === true || spec.inclusive === true;
  const end = counted ? to : day(new Date(instant(spec, to) + DAY_MS));
  return { [spec.names?.from ?? 'from']: from, [spec.names?.to ?? 'to']: end };
}

export type WindowFault = 'invalid' | 'order' | 'long' | 'wide';

const DAY_FORM = /^\d{4}-\d{2}-\d{2}$/;

function instant(spec: WindowSpec, raw: string | undefined): number {
  const text = (raw ?? '').trim();
  if (spec.timestamps !== true && !DAY_FORM.test(text)) return Number.NaN;
  return Date.parse(text);
}

/** Whether `days` are more than `spec` has without a filter that narrows the read, and `filters` has none. */
const needsFilter = (spec: WindowSpec, days: number, filters: Values): boolean =>
  spec.narrowBeyond !== undefined &&
  days > spec.narrowBeyond.days &&
  !spec.narrowBeyond.filters.some((name) => (filters[name] ?? '').trim() !== '');

/** Why a window would be refused by the gateway, or undefined when it would not: the same rules
 * as the server (a day or an instant, an instant `to` after `from` and a day `to` not before it, at most
 * `maxDays`, both days counted, and no more than `narrowBeyond` has when `filters` does not narrow the read). */
export function windowFault(spec: WindowSpec, values: Values, filters: Values = {}): WindowFault | undefined {
  const from = instant(spec, values['from']);
  const to = instant(spec, values['to']);
  if (Number.isNaN(from) || Number.isNaN(to)) return 'invalid';
  const ofDays = spec.timestamps !== true;
  if (ofDays ? to < from : to <= from) return 'order';
  const days = (to - from) / DAY_MS + (ofDays ? 1 : 0);
  if (days > spec.maxDays) return 'long';
  return needsFilter(spec, days, filters) ? 'wide' : undefined;
}

/** Whether the range `preset` can be read with `filters`. */
export const presetFits = (spec: WindowSpec, preset: WindowPreset, filters: Values): boolean =>
  preset === 'dates' || !needsFilter(spec, RANGES[preset], filters);

/** What was `chosen`, or the longest range there is without a filter when `filters` does not allow it. */
export function windowWithin(spec: WindowSpec, chosen: Values, filters: Values): Values {
  const now = new Date();
  if (windowFault(spec, windowNow(spec, chosen, now), filters) !== 'wide') return chosen;
  const range = presetsOf(spec).findLast((preset) => preset !== 'dates' && presetFits(spec, preset, filters));
  return range === undefined ? {} : { range };
}
