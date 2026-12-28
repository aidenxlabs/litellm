import type { WindowSpec } from './types';
import type { Values } from './write';

const DAY_MS = 86_400_000;

const day = (at: Date): string => at.toISOString().slice(0, 10);

/** The default `from` and `to` of a window: the last `days`, of days today and those before it. A day
 * window with an exclusive end ends tomorrow, so that today is part of it. */
export function defaultWindow(spec: WindowSpec, now: Date = new Date()): Values {
  if (spec.timestamps === true) {
    return {
      from: new Date(now.getTime() - spec.days * DAY_MS).toISOString(),
      to: now.toISOString(),
    };
  }
  return {
    from: day(new Date(now.getTime() - (spec.days - 1) * DAY_MS)),
    to: day(spec.inclusive === true ? now : new Date(now.getTime() + DAY_MS)),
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

export type WindowFault = 'invalid' | 'order' | 'long';

const DAY_FORM = /^\d{4}-\d{2}-\d{2}$/;

function instant(spec: WindowSpec, raw: string | undefined): number {
  const text = (raw ?? '').trim();
  if (spec.timestamps !== true && !DAY_FORM.test(text)) return Number.NaN;
  return Date.parse(text);
}

/** Why a window would be refused by the gateway, or undefined when it would not: the same rules
 * as the server (a day or an instant, `to` after `from`, at most `maxDays`). */
export function windowFault(spec: WindowSpec, values: Values): WindowFault | undefined {
  const from = instant(spec, values['from']);
  const to = instant(spec, values['to']);
  if (Number.isNaN(from) || Number.isNaN(to)) return 'invalid';
  const inclusive = spec.inclusive === true && spec.timestamps !== true;
  if (inclusive ? to < from : to <= from) return 'order';
  const days = (to - from) / DAY_MS + (inclusive ? 1 : 0);
  return days > spec.maxDays ? 'long' : undefined;
}
