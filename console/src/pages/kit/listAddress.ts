import { keySearch } from './cells';
import type { Filter, ListPanel } from './types';
import { presetsOf, windowFault, windowWithin } from './window';
import type { Values } from './write';

/** What a reader chose of a list: its filters, its time range (`range`, or `from` and `to`; empty is the
 * one the list starts with) and the row whose details are open. */
export interface ListState {
  filters: Values;
  window: Values;
  open: string | undefined;
}

/** What of a list its address depends on. */
export type Addressed = Pick<ListPanel, 'filters' | 'window' | 'detail' | 'search' | 'perOrganization'>;

export const filterName = (filter: Filter): string => (typeof filter === 'string' ? filter : filter.name);

const WINDOW = ['range', 'from', 'to'] as const;
const OPEN = 'open';

function windowIn(params: URLSearchParams, spec: Addressed['window'], filters: Values): Values {
  if (spec === undefined || spec.fixed === true) return {};
  const range = params.get('range');
  if (range !== null && range !== 'dates' && presetsOf(spec).some((preset) => preset === range)) {
    return windowWithin(spec, { range }, filters);
  }
  const dates = { from: params.get('from') ?? '', to: params.get('to') ?? '' };
  const fault = windowFault(spec, dates, filters);
  return fault === undefined || fault === 'wide' ? windowWithin(spec, dates, filters) : {};
}

/** What the address says of `panel`. What the list does not know is left out. */
export function readAddress(params: URLSearchParams, panel: Addressed): ListState {
  const given = (panel.filters ?? []).flatMap((filter) => {
    const name = filterName(filter);
    const text = (params.get(name) ?? '').trim();
    const value = name === 'q' && panel.search === 'key' ? keySearch(text) : text;
    return value !== '' && (typeof filter === 'string' || filter.options.includes(value)) ? [[name, value]] : [];
  });
  const filters = Object.fromEntries(given) as Values;
  return {
    filters,
    window: windowIn(params, panel.window, filters),
    open: panel.detail === undefined ? undefined : (params.get(OPEN) ?? undefined),
  };
}

/** `params` with what they say of `panel` replaced by `next`. A range its filters do not allow gives way to
 * one they do, so that it does not come back with the next filter. */
export function writeAddress(
  params: URLSearchParams,
  panel: Addressed,
  next: ListState,
  declared: readonly Filter[] | undefined = panel.filters,
): URLSearchParams {
  const written = new URLSearchParams(params);
  for (const name of [...(declared ?? []).map(filterName), ...WINDOW, OPEN]) written.delete(name);
  const span = panel.window === undefined ? next.window : windowWithin(panel.window, next.window, next.filters);
  const values = { ...next.filters, ...span, ...(next.open === undefined ? {} : { [OPEN]: next.open }) };
  for (const [name, value] of Object.entries(values)) {
    if (value.trim() !== '') written.set(name, value.trim());
  }
  return written;
}

/** The address of a page whose list has the details of `id` open. */
export const openAddress = (id: string): string => `?${new URLSearchParams({ [OPEN]: id }).toString()}`;

/** The address of section `key` of the page: what another section had there is not of this one. */
export const sectionAddress = (key: string): string => `?${new URLSearchParams({ section: key }).toString()}`;
