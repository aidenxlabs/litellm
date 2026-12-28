import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useLocation } from 'react-router-dom';

import { useMe } from '../../auth/AuthProvider';
import { Icon } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import { Text } from '../../components/Text';
import { keySearch } from './cells';
import { filterName } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { ObjectPicker, objectKindOf, useObjectNames } from './ObjectPicker';
import type { Filter, ListPanel } from './types';
import { presetFits, presetIn, presetsOf, windowFault, windowNow, windowWithin } from './window';
import type { Values } from './write';

/** A filter that is set, in words, with the button that takes it off. */
function FilterTag({ filter, value, onRemove }: { filter: Filter; value: string; onRemove: () => void }) {
  const { t } = useTranslation();
  const name = filterName(filter);
  const kind = objectKindOf(name);
  const names = useObjectNames(kind === undefined ? [] : [kind]);
  const label = t(`fields.${name}`);
  const shown = typeof filter === 'string' ? (names.get(value) ?? value) : t(`options.${name}.${value}`);
  return (
    <span className="chip">
      <Text>{`${label}: ${shown}`}</Text>
      <button type="button" className="icon-button" aria-label={t('kit.removeFilter', { name: label })} onClick={onRemove}>
        <Icon name="close" />
      </button>
    </span>
  );
}

/** The control of the filter that is being added. It takes the focus: the reader has just asked for it. */
function FilterField({ filter, value, onChange }: { filter: Filter; value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const name = filterName(filter);
  const kind = objectKindOf(name);
  useEffect(() => box.current?.querySelector<HTMLElement>('input, select')?.focus(), [name]);
  return (
    <div ref={box}>
      <label htmlFor={id}>{t(`fields.${name}`)}</label>
      {typeof filter !== 'string' ? (
        <select id={id} value={value} onChange={(event) => onChange(event.target.value)}>
          {filter.options.map((option) => (
            <option key={option} value={option}>
              {t(`options.${name}.${option}`)}
            </option>
          ))}
        </select>
      ) : kind === undefined ? (
        <input id={id} type="text" value={value} onChange={(event) => onChange(event.target.value)} />
      ) : (
        <ObjectPicker id={id} kind={kind} value={value} onChange={onChange} required={false} invalid={false} />
      )}
    </div>
  );
}

const HIDDEN = 'litellm.console.columns.';

/** The hidden columns of the lists of one page, by the path of the list. */
function readHidden(key: string): Readonly<Record<string, readonly string[]>> {
  try {
    const held: unknown = JSON.parse(window.localStorage.getItem(key) ?? '{}');
    return Object.fromEntries(
      Object.entries(held ?? {}).map(([path, names]) => [
        path,
        Array.isArray(names) ? names.filter((name) => typeof name === 'string') : [],
      ]),
    );
  } catch {
    // No storage, or something else under this name: every column is shown.
    return {};
  }
}

/** The columns the caller does not want to see in the list at `path` of this page: `extra` until there is a
 * choice. Only a convenience: it is kept in this browser and is not shared with anyone. */
export function useHiddenColumns(path: string, extra: readonly string[] = []): [readonly string[], (hidden: readonly string[]) => void] {
  const { me } = useMe();
  const { pathname } = useLocation();
  const key = `${HIDDEN}${pathname.slice(1)}.${me?.user_id ?? ''}`;
  const [hidden, setHidden] = useState(() => readHidden(key)[path] ?? extra);
  return [
    hidden,
    (next) => {
      setHidden(next);
      try {
        window.localStorage.setItem(key, JSON.stringify({ ...readHidden(key), [path]: next }));
      } catch {
        // Storage can be unavailable (private window) or full; the choice then lasts for this page only.
      }
    },
  ];
}

/** A column that can be hidden. */
export interface ColumnChoice {
  name: string;
  label: string;
  shown: boolean;
}

/** The columns to choose from, behind a button. Escape and a click elsewhere close it. */
function ColumnPicker({ columns, onToggle }: { columns: readonly ColumnChoice[]; onToggle: (name: string) => void }) {
  const { t } = useTranslation();
  const id = useId();
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return undefined;
    const outside = (event: Event) => {
      if (!(event.target instanceof Node && box.current?.contains(event.target))) setOpen(false);
    };
    document.addEventListener('pointerdown', outside);
    return () => document.removeEventListener('pointerdown', outside);
  }, [open]);
  return (
    <div
      ref={box}
      className="list-columns"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !open) return;
        // It closes this, not the panel beside the list.
        event.preventDefault();
        setOpen(false);
        button.current?.focus();
      }}
    >
      <button
        ref={button}
        type="button"
        className="icon-button"
        aria-label={t('kit.columns')}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen(!open)}
      >
        <Icon name="columns" />
      </button>
      {open ? (
        <fieldset id={id}>
          <legend>{t('kit.columns')}</legend>
          {columns.map(({ name, label, shown }) => (
            <label key={name}>
              <input type="checkbox" checked={shown} onChange={() => onToggle(name)} />
              <Text>{label}</Text>
            </label>
          ))}
        </fieldset>
      ) : null}
    </div>
  );
}

/** How many rows a page has: the first is what the gateway returns unasked. */
export const PAGE_SIZES = [50, 100, 200] as const;
export type PageSize = (typeof PAGE_SIZES)[number];

/** Which rows of a list are shown, and the ways to the ones before and after them. The gateway does not
 * say how many there are in all. */
export function PageBar({
  from,
  to,
  size,
  onSize,
  onPrevious,
  onNext,
}: {
  from: number;
  to: number;
  size: PageSize;
  /** Absent where the length of a page is not the reader's to choose. */
  onSize: ((size: PageSize) => void) | undefined;
  onPrevious: (() => void) | undefined;
  onNext: (() => void) | undefined;
}) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <div className="table-foot">
      {onSize === undefined ? null : (
        <div>
          <label htmlFor={id}>{t('kit.pageSize')}</label>
          <select
            id={id}
            value={size}
            onChange={(event) => onSize(PAGE_SIZES.find((one) => String(one) === event.target.value) ?? size)}
          >
            {PAGE_SIZES.map((one) => (
              <option key={one} value={one}>
                {one}
              </option>
            ))}
          </select>
        </div>
      )}
      <p aria-live="polite">{t('kit.range', { from, to })}</p>
      <button
        type="button"
        className="icon-button back"
        aria-label={t('kit.previousPage')}
        disabled={onPrevious === undefined}
        onClick={onPrevious}
      >
        <Icon name="chevron" />
      </button>
      <button
        type="button"
        className="icon-button"
        aria-label={t('kit.nextPage')}
        disabled={onNext === undefined}
        onClick={onNext}
      >
        <Icon name="chevron" />
      </button>
    </div>
  );
}

/** The filters `shortcuts` set, each by its name. */
const namesIn = (shortcuts: ListPanel['shortcuts'] = []): readonly string[] => [
  ...new Set(shortcuts.flatMap((shortcut) => Object.keys(shortcut.filters))),
];

/** The filters that are one click away. One takes the place of another, and the first takes them off; what
 * else the list is narrowed by stays. */
export function Shortcuts({
  shortcuts,
  filters,
  onChange,
}: {
  shortcuts: NonNullable<ListPanel['shortcuts']>;
  filters: Values;
  onChange: (filters: Values) => void;
}) {
  const { t } = useTranslation();
  const none: Values = Object.fromEntries(namesIn(shortcuts).map((name) => [name, '']));
  return (
    <div role="group" className="shortcuts" aria-label={t('kit.shortcuts')}>
      {[{ key: 'all', filters: {} }, ...shortcuts].map((shortcut) => {
        const set: Values = { ...none, ...shortcut.filters };
        return (
          <button
            key={shortcut.key}
            type="button"
            aria-pressed={Object.entries(set).every(([name, value]) => (filters[name] ?? '') === value)}
            onClick={() => onChange({ ...filters, ...set })}
          >
            {t(`shortcuts.${shortcut.key}`)}
          </button>
        );
      })}
    </div>
  );
}

/** What a list or a report is narrowed by, in one row: the text it is searched for, the filters that are
 * set, one more, the time range, and which columns it shows. Nothing is asked of the gateway before the reader applies it, nor
 * for a time range the gateway would refuse. */
export function ListBar({
  panel,
  state,
  onChange,
  columns = [],
  onToggle = () => undefined,
}: {
  panel: Omit<Addressed, 'detail'> & Pick<ListPanel, 'shortcuts'>;
  state: Omit<ListState, 'open'>;
  onChange: (next: Omit<ListState, 'open'>) => void;
  /** The columns the reader may hide, if any. */
  columns?: readonly ColumnChoice[];
  onToggle?: (name: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const id = useId();
  const { filters, window: chosen } = state;
  const declared = panel.filters ?? [];
  const spec = panel.window?.fixed === true ? undefined : panel.window;

  const applied = filters['q'] ?? '';
  const [text, setText] = useState(applied);
  // What is applied also changes without this row: by Back, or by the button of a list with no match.
  const [known, setKnown] = useState(applied);
  if (known !== applied) {
    setKnown(applied);
    setText(applied);
  }
  const [adding, setAdding] = useState<{ filter: Filter; value: string } | undefined>(undefined);
  // The dates being typed; those that are applied are in `chosen`.
  const [draft, setDraft] = useState<Values | undefined>(undefined);
  const dates = draft ?? (chosen['from'] === undefined ? undefined : chosen);
  const [fault, setFault] = useState<ReturnType<typeof windowFault>>(undefined);
  // The range goes back to a shorter one when the last filter that allowed it is taken off, wherever that
  // was done.
  const [seen, setSeen] = useState(state);
  const [shortened, setShortened] = useState(false);
  if (seen !== state) {
    setSeen(state);
    setShortened(spec !== undefined && windowWithin(spec, seen.window, filters) !== seen.window);
  }
  if (declared.length === 0 && spec === undefined && columns.length === 0) return null;

  function apply(event: FormEvent) {
    event.preventDefault();
    const search = panel.search === 'key' ? keySearch(text) : text.trim();
    const name = adding === undefined ? undefined : filterName(adding.filter);
    // A whole key in the place of its id finds nothing, and does not belong in an address.
    const value = name === 'key_id' ? keySearch(adding?.value ?? '') : (adding?.value ?? '');
    const next = { ...filters, q: search, ...(name === undefined ? {} : { [name]: value }) };
    const found = spec === undefined || draft === undefined ? undefined : windowFault(spec, draft, next);
    setFault(found);
    if (found !== undefined) return;
    setText(search);
    setAdding(undefined);
    setDraft(undefined);
    onChange({ filters: next, window: draft ?? chosen });
  }

  function choose(range: string) {
    setFault(undefined);
    if (spec === undefined) return;
    if (range === 'dates') {
      setDraft(windowNow(spec, chosen));
      return;
    }
    setDraft(undefined);
    onChange({ filters, window: range === presetIn(spec, {}) ? {} : { range } });
  }

  const isSet = (filter: Filter) => (filters[filterName(filter)] ?? '') !== '';
  const others = declared.filter((filter) => filterName(filter) !== 'q');
  // What a shortcut set can be set otherwise without taking it off first.
  const quick = namesIn(panel.shortcuts);
  const wide = spec?.narrowBeyond;
  const allowing = {
    days: wide?.days,
    names: new Intl.ListFormat(i18n.language, { type: 'disjunction' }).format((wide?.filters ?? []).map((name) => t(`fields.${name}`))),
  };
  return (
    <form className="list-bar" role="search" aria-label={t('kit.filter')} onSubmit={apply}>
      {declared.length === 0 ? null : (
        <span className="list-name">
          <Icon name="filter" />
          {t('kit.filter')}
        </span>
      )}
      {others.filter(isSet).map((filter) => (
        <FilterTag
          key={filterName(filter)}
          filter={filter}
          value={filters[filterName(filter)] ?? ''}
          onRemove={() => onChange({ filters: { ...filters, [filterName(filter)]: '' }, window: chosen })}
        />
      ))}
      {others.length === declared.length ? null : (
        <div className="list-search">
          <label htmlFor={`${id}-q`} className="visually-hidden">
            {t('fields.q')}
          </label>
          <input
            id={`${id}-q`}
            type="text"
            autoComplete="off"
            spellCheck={false}
            placeholder={t(panel.search === undefined ? 'fields.q' : `search.${panel.search}`)}
            value={text}
            onChange={(event) => setText(event.target.value)}
          />
        </div>
      )}
      <RowMenu
        label={t('kit.addFilter')}
        text={t('kit.addFilter')}
        items={others
          .filter((filter) => !isSet(filter) || quick.includes(filterName(filter)))
          .map((filter) => ({
            key: filterName(filter),
            label: t(`fields.${filterName(filter)}`),
            onSelect: () =>
              setAdding({
                filter,
                value: filters[filterName(filter)] || (typeof filter === 'string' ? '' : (filter.options[0] ?? '')),
              }),
          }))}
      />
      {spec === undefined ? null : (
        <div className="list-range">
          <label htmlFor={`${id}-range`} className="visually-hidden">
            {t('kit.window')}
          </label>
          <select
            id={`${id}-range`}
            value={draft === undefined ? presetIn(spec, chosen) : 'dates'}
            onChange={(event) => choose(event.target.value)}
          >
            {presetsOf(spec).map((preset) => {
              const range = t(`window.${preset}`);
              const fits = presetFits(spec, preset, filters);
              return (
                <option key={preset} value={preset} disabled={!fits}>
                  {fits ? range : t('kit.rangeNeedsFilter', { range })}
                </option>
              );
            })}
          </select>
        </div>
      )}
      {columns.length === 0 ? null : <ColumnPicker columns={columns} onToggle={onToggle} />}
      {adding === undefined ? null : (
        <div className="list-more">
          <FilterField
            filter={adding.filter}
            value={adding.value}
            onChange={(value) => setAdding({ filter: adding.filter, value })}
          />
          <button type="submit">{t('actions.filter')}</button>
          <button type="button" className="text" onClick={() => setAdding(undefined)}>
            {t('dialog.cancel')}
          </button>
        </div>
      )}
      {spec === undefined || dates === undefined ? null : (
        <div className="list-more">
          {(['from', 'to'] as const).map((name) => (
            <div key={name}>
              <label htmlFor={`${id}-${name}`}>{t(`fields.${name}`)}</label>
              <input
                id={`${id}-${name}`}
                type="text"
                value={dates[name] ?? ''}
                aria-invalid={fault !== undefined}
                onChange={(event) => setDraft({ ...dates, [name]: event.target.value })}
              />
            </div>
          ))}
          <button type="submit">{t('actions.apply_window')}</button>
          {fault === undefined ? null : (
            <p role="alert">
              {fault === 'long'
                ? t('kit.windowTooLong', { days: spec.maxDays })
                : fault === 'wide'
                  ? t('kit.windowTooWide', allowing)
                  : fault === 'order'
                    ? t('kit.windowOrder')
                    : t('kit.windowInvalid')}
            </p>
          )}
        </div>
      )}
      {wide === undefined ? null : (
        <div role="status">{shortened ? <p className="hint">{t('kit.windowShortened', allowing)}</p> : null}</div>
      )}
    </form>
  );
}
