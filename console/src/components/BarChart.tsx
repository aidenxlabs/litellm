import { useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { add } from '../pages/kit/decimal';
import { DataTable, useNarrow } from './DataTable';
import { Text } from './Text';

export interface BarSeries {
  key: string;
  name: string;
  /** One amount for each day. */
  values: readonly string[];
}

/** The height of the drawing, the room above and below it for half a line of text, and where the days start. */
const HEIGHT = 200;
const EDGE = 8;
const LEFT = 56;
/** What is left open between two parts of a bar. */
const GAP = 2;
/** How round the upper end of a bar is. */
const ROUND = 4;
/** How many days have room for their name below them. */
const NAMED = { wide: 16, narrow: 5 };

/** Four or five steps from nothing up to at least `most`, at round numbers. */
function stepsTo(most: number): number[] {
  const size = 10 ** Math.floor(Math.log10(most / 4));
  const step = size * ([1, 2, 2.5, 5].find((one) => one * size * 4 >= most) ?? 10);
  return Array.from({ length: Math.ceil(most / step) + 1 }, (_, at) => at * step);
}

/** What was spent each day, one bar for a day and in it one part for each of `series`. The drawing says how
 * much is more than which: the amounts are read day by day, with the pointer or the arrow keys, or all of
 * them in a table. */
export function BarChart({
  days,
  series,
  label,
  format,
}: {
  days: readonly string[];
  series: readonly BarSeries[];
  label: string;
  format: (amount: string) => string;
}) {
  const { t, i18n } = useTranslation();
  const narrow = useNarrow();
  const [asTable, setAsTable] = useState(false);
  // The day whose amounts are shown.
  const [read, setRead] = useState<number | undefined>(undefined);

  const dayName = (day: string, options: Intl.DateTimeFormatOptions) =>
    new Intl.DateTimeFormat(i18n.language, { ...options, timeZone: 'UTC' }).format(new Date(day));
  const short = (day: string) => dayName(day, { day: 'numeric', month: 'short' });
  const amountOf = (one: BarSeries, at: number) => one.values[at] ?? '0';
  const totals = days.map((_, at) => series.reduce((sum, one) => add(sum, amountOf(one, at)), '0'));

  // A drawing needs no more than numbers: what is read are the amounts themselves.
  const steps = stepsTo(Math.max(...totals.map(Number)));
  const top = steps.at(-1) ?? 1;
  const heightOf = (amount: string) => (Number(amount) / top) * HEIGHT;
  const axis = new Intl.NumberFormat(i18n.language, {
    style: 'currency',
    currency: 'USD',
    minimumFractionDigits: 0,
    maximumFractionDigits: 6,
    ...(top >= 10_000 ? { notation: 'compact' } : {}),
  });
  const every = Math.ceil(days.length / (narrow ? NAMED.narrow : NAMED.wide));

  function step(event: KeyboardEvent) {
    const last = days.length - 1;
    const at = read ?? last;
    const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: last }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    setRead(Math.min(last, Math.max(0, to)));
  }

  const parts = (at: number) => {
    let foot = HEIGHT;
    return series.map((one, order) => {
      const whole = heightOf(amountOf(one, at));
      const above = series.slice(order + 1).some((other) => Number(amountOf(other, at)) > 0);
      foot -= whole;
      const height = Math.max(0, whole - (above ? GAP : 0));
      return { key: one.key, order, above, height, y: foot + whole - height };
    });
  };

  const views = (
    <div role="group" aria-label={t('kit.view')} className="segments">
      {[false, true].map((table) => (
        <button key={String(table)} type="button" aria-pressed={asTable === table} onClick={() => setAsTable(table)}>
          {t(table ? 'chart.table' : 'chart.chart')}
        </button>
      ))}
    </div>
  );

  return (
    <div className="bar-chart">
      <div className="bar-head">
        <h3>{label}</h3>
        {views}
        {series.length < 2 || asTable ? null : (
          <ul aria-label={label}>
            {series.map((one, order) => (
              <li key={one.key} data-series={order + 1}>
                <Text>{one.name}</Text>
              </li>
            ))}
          </ul>
        )}
      </div>
      {asTable ? (
        <DataTable
          caption={label}
          rows={days.map((day, at) => ({ day, at }))}
          rowKey={({ day }) => day}
          empty=""
          columns={[
            { key: 'day', header: t('chart.day'), render: ({ day }) => dayName(day, { dateStyle: 'medium' }) },
            ...series.map((one) => ({
              key: one.key,
              header: one.name,
              render: ({ at }: { at: number }) => format(amountOf(one, at)),
            })),
            { key: 'total', header: t('chart.total'), render: ({ at }) => format(totals[at] ?? '0') },
          ]}
        />
      ) : (
        <div
          className="bar-plot"
          role="group"
          aria-label={label}
          tabIndex={0}
          onKeyDown={step}
          onFocus={() => setRead((at) => at ?? days.length - 1)}
          onBlur={() => setRead(undefined)}
          // A finger that is lifted has read the day, not left it.
          onPointerLeave={(event) => {
            if (event.pointerType === 'mouse') setRead(undefined);
          }}
        >
          <p role="status" className="visually-hidden">
            {read === undefined
              ? null
              : t('chart.read', {
                  day: dayName(days[read] ?? '', { dateStyle: 'long' }),
                  amounts: [
                    ...series.map((one) => `${one.name} ${format(amountOf(one, read))}`),
                    `${t('chart.total')} ${format(totals[read] ?? '0')}`,
                  ].join(', '),
                })}
          </p>
          <svg className="bar-grid" aria-hidden="true" width="100%" height={EDGE + HEIGHT + EDGE}>
            {steps.map((amount) => {
              const y = EDGE + HEIGHT - (amount / top) * HEIGHT;
              return (
                <g key={amount}>
                  <line x1={LEFT} x2="100%" y1={y + 0.5} y2={y + 0.5} />
                  <text x={LEFT - 8} y={y} dy="0.32em">
                    {axis.format(amount)}
                  </text>
                </g>
              );
            })}
          </svg>
          <div className="bars" aria-hidden="true">
            {days.map((day, at) => (
              <div key={day} data-read={at === read} onPointerEnter={() => setRead(at)}>
                <div>
                  <svg height={HEIGHT}>
                    {parts(at).map(({ key, order, above, height, y }) =>
                      height === 0 ? null : (
                        // The lower end of the round one is cut off by the drawing it is in.
                        <svg key={key} y={y} width="100%" height={height}>
                          <rect
                            data-series={order + 1}
                            width="100%"
                            height={above ? height : height + ROUND}
                            rx={above ? 0 : ROUND}
                          />
                        </svg>
                      ),
                    )}
                  </svg>
                  {at % every === 0 ? <span>{short(day)}</span> : null}
                </div>
                {at === read ? (
                  <dl data-side={at < days.length / 2 ? 'right' : 'left'}>
                    <dt>{dayName(day, { dateStyle: 'medium' })}</dt>
                    {series.map((one, order) => (
                      <dd key={one.key} data-series={order + 1}>
                        <strong>{format(amountOf(one, at))}</strong> <Text>{one.name}</Text>
                      </dd>
                    ))}
                    <dd>
                      <strong>{format(totals[at] ?? '0')}</strong> {t('chart.total')}
                    </dd>
                  </dl>
                ) : null}
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
