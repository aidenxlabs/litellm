import type { TFunction } from 'i18next';
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { FocusEvent, FormEvent, KeyboardEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useLocation } from 'react-router-dom';

import { useMe } from '../../auth/AuthProvider';
import { Icon } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import { Text } from '../../components/Text';
import { keySearch } from './cells';
import { filterName } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { ObjectPicker, WHOLE_ID, listNeeds, objectKindOf, useObjectNames } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';
import type { Filter, ListPanel } from './types';
import { presetFits, presetIn, presetsOf, windowFault, windowNow, windowWithin } from './window';
import type { Values } from './write';

/** What a filter holds the id of where a field of its name is no choice elsewhere. */
const KINDS: ReadonlyMap<string, ObjectKind> = new Map([
  ['key_id', 'key'],
  ['api_key_id', 'key'],
  ['grantee_org_id', 'org'],
  ['grantee_team_id', 'team'],
  ['grantee_project_id', 'project'],
]);

const kindOf = (name: string): ObjectKind | undefined => KINDS.get(name) ?? objectKindOf(name);

/** Whether `value` can be asked for: an object only by its whole id. */
const isWhole = (name: string, value: string): boolean =>
  value === '' || kindOf(name) === undefined || WHOLE_ID.test(value);

/** The name of a filter, which can be shorter than that of the field it is sent as. */
const filterLabel = (t: TFunction, name: string): string => t([`filters.${name}`, `fields.${name}`]);

/** What opens below its button, over what is there. Its button and Escape close it, which gives the button
 * the focus, and so does going elsewhere, by a click or with the focus. */
function useHanging() {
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
  const close = () => {
    button.current?.focus();
    setOpen(false);
  };
  const around = {
    ref: box,
    onKeyDown: (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !open) return;
      // It closes this, not the panel beside the list.
      event.preventDefault();
      close();
    },
    onBlur: ({ relatedTarget, currentTarget }: FocusEvent) => {
      if (relatedTarget instanceof Node && !currentTarget.contains(relatedTarget)) setOpen(false);
    },
  };
  return { open, setOpen, close, button, around };
}

/** The name and the control of a filter. With `onChoose` it is the only one that is asked for. */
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
  const kind = kindOf(name);
  return (
    <div>
      <label htmlFor={id}>{filterLabel(t, name)}</label>
      {kind === undefined ? (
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

/** What hangs below the button of a filter and asks for its value. It takes the focus, and what is in the
 * field gives way to what is typed. It stays within the row, whose end may be near. */
function HangingForm({ id, onSubmit, children }: { id: string; onSubmit: () => void; children: ReactNode }) {
  const form = useRef<HTMLFormElement>(null);
  useLayoutEffect(() => {
    const own = form.current;
    const row = own?.closest('.list-bar');
    if (own === null || row === null || row === undefined) return;
    const over = own.getBoundingClientRect().right - row.getBoundingClientRect().right;
    if (over > 0) own.style.left = `${String(-over)}px`;
    const field = own.querySelector('input');
    field?.focus();
    field?.select();
  }, []);
  return (
    <form
      ref={form}
      id={id}
      className="filter-form"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      {children}
    </form>
  );
}

/** A filter in the row: its name or, once it is set, its value too with a button that takes it off. One of a
 * few values is chosen from a menu, an object from its list; a text is typed. */
function FilterBox({ filter, value, onSet }: { filter: Filter; value: string; onSet: (value: string) => void }) {
  const { t } = useTranslation();
  const { can } = useMe();
  const id = useId();
  const { open, setOpen, close, button, around } = useHanging();
  const [draft, setDraft] = useState(value);
  const [wrong, setWrong] = useState(false);
  const name = filterName(filter);
  const kind = kindOf(name);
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
      {value === '' ? null : (
        <button
          type="button"
          className="icon-button"
          aria-label={t('kit.removeFilter', { name: label })}
          onClick={({ currentTarget }) => {
            // This button goes with the value.
            currentTarget.closest('.filter')?.querySelector('button')?.focus();
            onSet('');
          }}
        >
          <Icon name="close" />
        </button>
      )}
      {open ? (
        <HangingForm id={id} onSubmit={() => set(draft.trim())}>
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
          {kind !== undefined && can(listNeeds(kind)) ? null : <button type="submit">{t('actions.filter')}</button>}
        </HangingForm>
      ) : null}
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

/** The columns to choose from, behind a button. */
function ColumnPicker({ columns, onToggle }: { columns: readonly ColumnChoice[]; onToggle: (name: string) => void }) {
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
  panel: Omit<Addressed, 'detail'>;
  state: Omit<ListState, 'open'>;
  onChange: (next: Omit<ListState, 'open'>) => void;
  /** The columns the reader may hide, if any. */
  columns?: readonly ColumnChoice[];
  onToggle?: (name: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const id = useId();
  const row = useRef<HTMLDivElement>(null);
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
  if (declared.length === 0 && spec === undefined && columns.length === 0) return null;

  /** Asks for the list with what is `set` anew, and with the text as it stands. */
  function commit(set: Values, window: Values = chosen) {
    const search = panel.search === 'key' ? keySearch(text) : text.trim();
    setText(search);
    setFault(undefined);
    onChange({ filters: { ...filters, q: search, ...set }, window });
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
  const wide = spec?.narrowBeyond;
  const allowing = {
    days: wide?.days,
    names: new Intl.ListFormat(i18n.language, { type: 'disjunction' }).format((wide?.filters ?? []).map((name) => filterLabel(t, name))),
  };
  return (
    <div ref={row} className="list-bar" role="search" aria-label={t('kit.filter')}>
      {declared.length === 0 ? null : <Icon name="filter" />}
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
      {others.map((filter) => (
        <FilterBox
          key={filterName(filter)}
          filter={filter}
          value={valueOf(filter)}
          onSet={(value) => commit({ [filterName(filter)]: value })}
        />
      ))}
      {others.every((filter) => valueOf(filter) === '') ? null : (
        <button
          type="button"
          className="text"
          onClick={() => {
            // This button goes with the filters.
            row.current?.querySelector<HTMLElement>('.filter button')?.focus();
            setText('');
            onChange({ filters: {}, window: chosen });
          }}
        >
          {t('kit.clearFilters')}
        </button>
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
        </form>
      )}
      {wide === undefined ? null : (
        <div role="status">{shortened ? <p className="hint">{t('kit.windowShortened', allowing)}</p> : null}</div>
      )}
    </div>
  );
}
