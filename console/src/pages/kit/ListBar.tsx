import type { TFunction } from 'i18next';
import { Fragment, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { FocusEvent, FormEvent, KeyboardEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useLocation } from 'react-router-dom';

import { useMe } from '../../auth/AuthProvider';
import { useNarrow } from '../../components/DataTable';
import { Icon } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import { Text } from '../../components/Text';
import { keySearch, withoutKeys } from './cells';
import { filterName } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { SourcePicker } from './NamePicker';
import { ObjectPicker, WHOLE_ID, isComposing, listNeeds, objectKindOf, useObjectNames } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';
import { ProviderPicker } from './ProviderPicker';
import { TimeInput } from './TimeInput';
import type { Filter, ListPanel, NameSource } from './types';
import { presetFits, presetIn, presetsOf, windowFault, windowNow, windowWithin } from './window';
import type { Values } from './write';

/** Whether `value` can be asked for: an object only by its whole id. */
const isWhole = (name: string, value: string): boolean =>
  value === '' || objectKindOf(name) === undefined || WHOLE_ID.test(value);

/** The name of a filter, which can be shorter than that of the field it is sent as. */
const filterLabel = (t: TFunction, name: string): string => t([`filters.${name}`, `fields.${name}`]);

/** What opens below its button, over what is there. Its button and Escape close it, which gives the button
 * the focus, and so does going elsewhere, by a click or with the focus; while it is `held` nothing does. */
export function useHanging(held = false) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open || held) return undefined;
    const outside = (event: Event) => {
      if (!(event.target instanceof Node && box.current?.contains(event.target))) setOpen(false);
    };
    document.addEventListener('pointerdown', outside);
    return () => document.removeEventListener('pointerdown', outside);
  }, [open, held]);
  const close = () => {
    button.current?.focus();
    setOpen(false);
  };
  const around = {
    ref: box,
    // A click between its fields is one in it.
    tabIndex: -1,
    onKeyDown: (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !open || event.defaultPrevented || isComposing(event)) return;
      // It closes this, not the panel beside the list.
      event.preventDefault();
      if (!held) close();
    },
    onBlur: ({ relatedTarget, currentTarget }: FocusEvent) => {
      if (!held && relatedTarget instanceof Node && !currentTarget.contains(relatedTarget)) setOpen(false);
    },
  };
  return { open, setOpen, close, button, around };
}

/** The filters whose value is a name the gateway lists, or another; and those whose value is a day. */
const NAMED: ReadonlyMap<string, NameSource> = new Map([['tag', { names: 'tag' }]]);
const DAYS: readonly string[] = ['start_date', 'end_date'];

/** The name and the control of a filter. With `onChoose` it is the only one that is asked for; without, one
 * of a few values can be none of them. */
function FilterField({
  filter,
  value,
  onChange,
  onChoose,
  wrong,
}: {
  filter: Filter;
  value: string;
  onChange: (value: string) => void;
  onChoose?: (value: string) => void;
  /** Whether the value was tried and is no object. */
  wrong: boolean;
}) {
  const { t } = useTranslation();
  const id = useId();
  const name = filterName(filter);
  const kind = objectKindOf(name);
  const source = NAMED.get(name);
  return (
    <div>
      <label htmlFor={id}>{filterLabel(t, name)}</label>
      {typeof filter !== 'string' ? (
        <select id={id} value={value} onChange={(event) => onChange(event.target.value)}>
          <option value="">{t('kit.any')}</option>
          {filter.options.map((option) => (
            <option key={option} value={option}>
              {t(`options.${name}.${option}`)}
            </option>
          ))}
        </select>
      ) : name === 'provider' ? (
        <ProviderPicker
          id={id}
          value={value}
          onChange={onChange}
          onChoose={onChoose}
          required={false}
          invalid={wrong}
          describedBy={wrong ? `${id}-wrong` : undefined}
        />
      ) : source !== undefined ? (
        <SourcePicker id={id} source={source} value={value} onChange={onChange} onChoose={onChoose} required={false} invalid={wrong} />
      ) : DAYS.includes(name) ? (
        <TimeInput id={id} value={value} onChange={onChange} instant={false} required={false} invalid={wrong} />
      ) : kind === undefined ? (
        <input id={id} type="text" autoComplete="off" value={value} onChange={(event) => onChange(event.target.value)} />
      ) : (
        <ObjectPicker
          id={id}
          kind={kind}
          value={value}
          onChange={onChange}
          onChoose={onChoose}
          required={false}
          invalid={wrong}
          describedBy={wrong ? `${id}-wrong` : undefined}
        />
      )}
      {wrong ? (
        <p id={`${id}-wrong`} role="alert">
          {t('kit.wholeId')}
        </p>
      ) : null}
    </div>
  );
}

/** What hangs below a button of the row and asks for values. It stays within the row, whose end may be near.
 * Its one field takes the focus, and what is in it gives way to what is typed; where there are `several`, the
 * form takes the focus itself. */
function HangingForm({
  id,
  label,
  several = false,
  onSubmit,
  children,
}: {
  id: string;
  label: string;
  several?: boolean;
  onSubmit: () => void;
  children: ReactNode;
}) {
  const form = useRef<HTMLFormElement>(null);
  useLayoutEffect(() => {
    const own = form.current;
    const row = own?.closest('.list-bar');
    if (own === null || row === null || row === undefined) return;
    const over = own.getBoundingClientRect().right - row.getBoundingClientRect().right;
    if (over > 0) own.style.setProperty('--over', `${String(over)}px`);
    // It can be higher than a phone: it opens in place, and the reader goes down in it.
    if (several) return own.focus({ preventScroll: true });
    const field = own.querySelector('input');
    field?.focus();
    field?.select();
  }, []);
  return (
    <form
      ref={form}
      id={id}
      className="filter-form"
      aria-label={label}
      tabIndex={-1}
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      {children}
    </form>
  );
}

/** A filter in the row: its name or, once it is set, its value too with a button that takes it off, unless it
 * is `kept`: then there is always one. One of a few values is chosen from a menu, an object from its list; a
 * text is typed. */
function FilterBox({
  filter,
  value,
  kept,
  onSet,
}: {
  filter: Filter;
  value: string;
  kept: boolean;
  onSet: (value: string) => void;
}) {
  const { t } = useTranslation();
  const { can } = useMe();
  const id = useId();
  const { open, setOpen, close, button, around } = useHanging();
  const [draft, setDraft] = useState(value);
  const [wrong, setWrong] = useState(false);
  const name = filterName(filter);
  const kind = objectKindOf(name);
  const names = useObjectNames(kind === undefined || value === '' ? [] : [kind]);
  const label = filterLabel(t, name);
  const shown = () => (typeof filter === 'string' ? (names.get(value) ?? value) : t(`options.${name}.${value}`));
  const said = value === '' ? label : `${label}: ${shown()}`;

  function set(next: string) {
    if (!isWhole(name, next)) return setWrong(true);
    close();
    onSet(next);
  }

  return (
    <div className="filter" data-set={value === '' ? undefined : true} title={value === '' ? undefined : said} {...around}>
      {typeof filter === 'string' ? (
        <button
          ref={button}
          type="button"
          aria-expanded={open}
          aria-controls={open ? id : undefined}
          onClick={() => {
            setDraft(value);
            setWrong(false);
            setOpen(!open);
          }}
        >
          <span>
            <Text>{said}</Text>
          </span>
          <Icon name="chevron" />
        </button>
      ) : (
        <RowMenu
          label={label}
          text={said}
          items={filter.options.map((option) => ({
            key: option,
            label: t(`options.${name}.${option}`),
            checked: option === value,
            onSelect: () => onSet(option),
          }))}
        />
      )}
      {value === '' || kept ? null : (
        <button
          type="button"
          className="icon-button"
          aria-label={t('kit.removeFilter', { name: label })}
          onClick={({ currentTarget }) => {
            // This button goes with the value.
            currentTarget.closest('.filter')?.querySelector('button')?.focus();
            setOpen(false);
            onSet('');
          }}
        >
          <Icon name="close" />
        </button>
      )}
      {open ? (
        <HangingForm id={id} label={t('kit.filterBy', { name: label })} onSubmit={() => set(draft.trim())}>
          <FilterField
            filter={filter}
            value={draft}
            onChange={(next) => {
              setDraft(next);
              setWrong(false);
            }}
            onChoose={set}
            wrong={wrong}
          />
          {name === 'provider' || (kind !== undefined && can(listNeeds(kind))) ? null : <button type="submit">{t('actions.filter')}</button>}
        </HangingForm>
      ) : null}
    </div>
  );
}

/** The filters that have no place of their own in the row, behind one button that says how many of them are
 * set. They are asked for together, or not at all while one of them is no object. */
function MoreFilters({
  label,
  groups,
  values,
  onSet,
}: {
  label: string;
  groups: readonly { key?: string; filters: readonly Filter[] }[];
  values: Values;
  onSet: (values: Values) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const { open, setOpen, close, button, around } = useHanging();
  const [draft, setDraft] = useState<Values>({});
  const [wrong, setWrong] = useState<readonly string[]>([]);
  // How often it was refused: each time the first field that is wrong takes the focus.
  const [refused, setRefused] = useState(0);
  useEffect(() => {
    if (refused > 0) document.getElementById(id)?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }, [id, refused]);
  const names = groups.flatMap(({ filters }) => filters.map(filterName));
  const n = names.filter((name) => (values[name] ?? '') !== '').length;

  function apply() {
    const next = Object.fromEntries(names.map((name) => [name, (draft[name] ?? '').trim()]));
    // What the list is narrowed by already came with the address: it is not for the others to wait for.
    const unknown = names.filter((name) => next[name] !== values[name] && !isWhole(name, next[name] ?? ''));
    setWrong(unknown);
    if (unknown.length > 0) return setRefused((times) => times + 1);
    close();
    onSet(next);
  }

  return (
    <div className="filter filter-more" {...around}>
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => {
          setDraft(values);
          setWrong([]);
          setOpen(!open);
        }}
      >
        <span>{n === 0 ? label : t('kit.filtersSet', { label, n })}</span>
        <Icon name="chevron" />
      </button>
      {open ? (
        <HangingForm id={id} label={label} several onSubmit={apply}>
          {groups.map(({ key, filters }) => {
            const fields = filters.map((filter) => {
              const name = filterName(filter);
              return (
                <FilterField
                  key={name}
                  filter={filter}
                  value={draft[name] ?? ''}
                  onChange={(value) => {
                    setDraft((held) => ({ ...held, [name]: value }));
                    setWrong((held) => held.filter((other) => other !== name));
                  }}
                  wrong={wrong.includes(name)}
                />
              );
            });
            if (key === undefined) return <Fragment key="row">{fields}</Fragment>;
            return (
              <fieldset key={key}>
                <legend>{t(`filterGroups.${key}`)}</legend>
                {fields}
              </fieldset>
            );
          })}
          <div className="filter-foot">
            <button type="submit">{t('actions.filter')}</button>
            <button type="button" className="text" onClick={close}>
              {t('dialog.cancel')}
            </button>
          </div>
        </HangingForm>
      ) : null}
    </div>
  );
}

/** How many filters stand in the row of a narrow window by themselves. */
const FEW = 2;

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

/** The columns to choose from, behind a button. */
/** Which columns a list shows: a button, and below it a box for each of them. */
export function ColumnPicker({ columns, onToggle }: { columns: readonly ColumnChoice[]; onToggle: (name: string) => void }) {
  const { t } = useTranslation();
  const id = useId();
  const { open, setOpen, button, around } = useHanging();
  return (
    <div className="list-columns" {...around}>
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

/** The organization that `panel` is read of while the reader chose none: their own, where the gateway tells
 * nothing of all of them to somebody without a role of the whole gateway. */
export function useOwnOrganization({ perOrganization }: Pick<ListPanel, 'perOrganization'>): string | undefined {
  const { organization } = useMe();
  return perOrganization === true ? organization : undefined;
}

/** Whether there is anything to narrow a list or a report by. */
export const isNarrowed = ({ filters = [], window }: Pick<ListPanel, 'filters' | 'window'>) =>
  filters.length > 0 || (window !== undefined && window.fixed !== true);

/** What a list or a report is narrowed by, in one row: the text it is searched for, its filters, the time
 * range, and which columns it shows. What is chosen is asked for at once and what is typed once it is sent,
 * with the text of the search as it stands then; a time range the gateway would refuse is not. */
export function ListBar({
  panel,
  state,
  onChange,
  columns = [],
  onToggle = () => undefined,
}: {
  panel: Omit<Addressed, 'detail'> & Pick<ListPanel, 'more'>;
  state: Omit<ListState, 'open'>;
  onChange: (next: Omit<ListState, 'open'>) => void;
  /** The columns the reader may hide, if any. */
  columns?: readonly ColumnChoice[];
  onToggle?: (name: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const id = useId();
  const row = useRef<HTMLDivElement>(null);
  const narrow = useNarrow();
  const own = useOwnOrganization(panel);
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
  if (!isNarrowed(panel)) return null;

  /** Asks for the list with what is `set` anew, and with the text as it stands: never with a whole key, which
   * would be in the address too. */
  function commit(set: Values, window: Values = chosen) {
    const search = panel.search === 'key' ? keySearch(text) : withoutKeys(text.trim());
    setText(search);
    setFault(undefined);
    const safe = Object.fromEntries(Object.entries(set).map(([name, value]) => [name, withoutKeys(value)]));
    onChange({ filters: { ...filters, q: search, ...safe }, window });
  }

  function applyDates(event: FormEvent) {
    event.preventDefault();
    const found = spec === undefined || draft === undefined ? undefined : windowFault(spec, draft, filters);
    if (found !== undefined) return setFault(found);
    setDraft(undefined);
    commit({}, draft);
  }

  function choose(range: string) {
    setFault(undefined);
    if (spec === undefined) return;
    if (range === 'dates') {
      setDraft(windowNow(spec, chosen));
      return;
    }
    setDraft(undefined);
    commit({}, range === presetIn(spec, {}) ? {} : { range });
  }

  const others = declared.filter((filter) => filterName(filter) !== 'q');
  const valueOf = (filter: Filter): string => filters[filterName(filter)] ?? '';
  const isKept = (filter: Filter): boolean => own !== undefined && filterName(filter) === 'org_id';
  const grouped = (panel.more ?? []).map(({ key, filters: names }) => ({
    key,
    filters: others.filter((filter) => names.includes(filterName(filter))),
  }));
  const direct = others.filter((filter) => !grouped.some((group) => group.filters.includes(filter)));
  const together = narrow && others.length > FEW;
  const groups = together ? [{ filters: direct }, ...grouped] : grouped;
  // What is set stands in the row, wherever it was set; the rest of it only where there is room.
  const staying = together ? [] : direct;
  const boxes = [...staying, ...others.filter((filter) => !staying.includes(filter) && valueOf(filter) !== '')];
  /** Gives the focus to what is still there once `gone` was taken off, or all of them were. */
  const focusOn = (gone?: Filter) => {
    if (gone === undefined ? !together : staying.includes(gone)) return;
    row.current?.querySelector<HTMLElement>('.filter-more > button')?.focus();
  };
  const wide = spec?.narrowBeyond;
  const allowing = {
    days: wide?.days,
    names: new Intl.ListFormat(i18n.language, { type: 'disjunction' }).format((wide?.filters ?? []).map((name) => filterLabel(t, name))),
  };
  return (
    <div ref={row} className="list-bar" role="search" aria-label={t('kit.filter')}>
      {declared.length === 0 ? null : (
        <div className="list-filters">
          <Icon name="filter" />
          {others.length === declared.length ? null : (
            <form
              className="list-search"
              onSubmit={(event) => {
                event.preventDefault();
                commit({});
              }}
            >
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
            </form>
          )}
          {boxes.map((filter) => (
            <FilterBox
              key={filterName(filter)}
              filter={filter}
              value={valueOf(filter)}
              kept={isKept(filter)}
              onSet={(value) => {
                if (value === '') focusOn(filter);
                commit({ [filterName(filter)]: value });
              }}
            />
          ))}
          {groups.length === 0 ? null : (
            <MoreFilters
              label={t(together ? 'kit.allFilters' : 'kit.moreFilters')}
              groups={groups}
              values={filters}
              onSet={commit}
            />
          )}
          {others.every((filter) => valueOf(filter) === '' || isKept(filter)) ? null : (
            <button
              type="button"
              className="text"
              onClick={() => {
                // This button goes with the filters.
                row.current?.querySelector<HTMLElement>('.filter button')?.focus();
                focusOn();
                setText('');
                onChange({ filters: {}, window: chosen });
              }}
            >
              {t('kit.clearFilters')}
            </button>
          )}
        </div>
      )}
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
      {spec === undefined || dates === undefined ? null : (
        <form className="list-more" onSubmit={applyDates}>
          {(['from', 'to'] as const).map((name) => (
            <div key={name}>
              <label htmlFor={`${id}-${name}`}>{t(`fields.${name}`)}</label>
              <TimeInput
                id={`${id}-${name}`}
                value={dates[name] ?? ''}
                onChange={(value) => setDraft({ ...dates, [name]: value })}
                instant={spec.timestamps === true}
                required={false}
                invalid={fault !== undefined}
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
        </form>
      )}
      {wide === undefined ? null : (
        <div role="status">{shortened ? <p className="hint">{t('kit.windowShortened', allowing)}</p> : null}</div>
      )}
    </div>
  );
}
