import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { Icon } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import { Text } from '../../components/Text';
import { keySearch } from './cells';
import { filterName } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { ObjectPicker, objectKindOf, useObjectNames } from './ObjectPicker';
import type { Filter } from './types';
import { presetIn, presetsOf, windowFault, windowNow } from './window';
import type { Values } from './write';

/** A filter that is set, in words, with the button that takes it off. */
function FilterTag({ filter, value, onRemove }: { filter: Filter; value: string; onRemove: () => void }) {
  const { t } = useTranslation();
  const name = filterName(filter);
  const kind = objectKindOf(name);
  const names = useObjectNames(kind ?? 'team', kind === undefined ? [] : [value]);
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

/** What a list or a report is narrowed by, in one row: the text it is searched for, the filters that are
 * set, one more, and the time range. Nothing is asked of the gateway before the reader applies it, nor
 * for a time range the gateway would refuse. */
export function ListBar({
  panel,
  state,
  onChange,
}: {
  panel: Omit<Addressed, 'detail'>;
  state: Omit<ListState, 'open'>;
  onChange: (next: Omit<ListState, 'open'>) => void;
}) {
  const { t } = useTranslation();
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
  if (declared.length === 0 && spec === undefined) return null;

  function apply(event: FormEvent) {
    event.preventDefault();
    const found = spec === undefined || draft === undefined ? undefined : windowFault(spec, draft);
    setFault(found);
    if (found !== undefined) return;
    const search = panel.search === 'key' ? keySearch(text) : text.trim();
    setText(search);
    setAdding(undefined);
    setDraft(undefined);
    onChange({
      filters: { ...filters, q: search, ...(adding === undefined ? {} : { [filterName(adding.filter)]: adding.value }) },
      window: draft ?? chosen,
    });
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
  return (
    <form className="list-bar" role="search" aria-label={t('kit.filter')} onSubmit={apply}>
      {declared.length === 0 ? null : <Icon name="filter" />}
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
          .filter((filter) => !isSet(filter))
          .map((filter) => ({
            key: filterName(filter),
            label: t(`fields.${filterName(filter)}`),
            onSelect: () => setAdding({ filter, value: typeof filter === 'string' ? '' : (filter.options[0] ?? '') }),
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
            {presetsOf(spec).map((preset) => (
              <option key={preset} value={preset}>
                {t(`window.${preset}`)}
              </option>
            ))}
          </select>
        </div>
      )}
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
                : fault === 'order'
                  ? t('kit.windowOrder')
                  : t('kit.windowInvalid')}
            </p>
          )}
        </div>
      )}
    </form>
  );
}
