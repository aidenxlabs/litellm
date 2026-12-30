import { useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent as KeyPress } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';

import { request } from '../api/request';
import { useMe } from '../auth/AuthProvider';
import type { Caller } from '../auth/AuthProvider';
import { useNarrow } from '../components/DataTable';
import { Icon } from '../components/Icon';
import type { IconName } from '../components/Icon';
import { Text } from '../components/Text';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { keySearch, keyStart } from '../pages/kit/cells';
import { openAddress, sectionAddress } from '../pages/kit/listAddress';
import { isComposing, keepInView, usePaused } from '../pages/kit/ObjectPicker';
import { useLoad } from '../pages/kit/useLoad';
import { accountPages, navGroups } from '../routes';
import type { PageEntry } from '../routes';
import { useListed } from './Nav';

/** How many teams, and how many keys, the gateway is asked for. */
const FEW = 5;
/** Fewer characters than this are too few to ask the gateway for. */
const ENOUGH = 2;

/** One thing the search found: what it is called, what tells it from another of that name, and where the
 * console shows it. */
interface Found {
  key: string;
  name: string;
  hint: string;
  icon: IconName;
  path: string;
}

/** A team or a key, as its list names it. */
interface Row {
  id: string;
  name: string | null;
  prefix?: string | null;
}

/** The first rows of the list at `path` that the gateway finds for `search`, once it has stayed the same
 * for a moment. Until they are there, those of the search before are searched here. */
function useRows(path: string, search: string): { rows: readonly Row[]; waiting: boolean; failed: boolean } {
  const minLength = /[\p{Script=Han}]/u.test(search) ? 1 : ENOUGH;
  const wanted = search.length < minLength ? '' : search;
  const asked = usePaused(wanted, true);
  const { state } = useLoad(async (signal) => {
    if (asked === '') return { asked, rows: [] };
    const query = new URLSearchParams({ q: asked, limit: String(FEW) }).toString();
    const { data } = await request<{ items: readonly Row[] }>('GET', `${path}?${query}`, { signal });
    return { asked, rows: data.items };
  }, `${path} ${asked}`);
  const [held, setHeld] = useState<{ asked: string; rows: readonly Row[] }>({ asked: '', rows: [] });
  if (state.status === 'ready' && state.data !== held) setHeld(state.data);

  if (wanted === '') return { rows: [], waiting: false, failed: false };
  if (state.status === 'error' && asked === wanted) return { rows: [], waiting: false, failed: true };
  const answered = held.asked === wanted;
  const holds = (row: Row) => `${row.name ?? ''}\n${row.prefix ?? ''}`.toLowerCase().includes(wanted.toLowerCase());
  return { rows: answered ? held.rows : held.rows.filter(holds), waiting: !answered, failed: false };
}

/** What was typed, but of a key no more than the start the gateway keeps of it: the rest does not even stay
 * in the field. */
const withoutSecret = (typed: string): string => (typed.trim().startsWith('sk-') ? `sk-${keySearch(typed)}` : typed);

/** Whether a character pressed at `target` is typed there. */
const isTyping = (target: EventTarget | null): boolean =>
  target instanceof Element &&
  target.closest("input:not([type='checkbox'], [type='radio']), textarea, select, [contenteditable]") !== null;

/** The sections of a page that have something for the caller. */
export type SectionsFor = (page: PageEntry, caller: Caller) => readonly string[];

/** The search in the bar: the pages of the caller and their sections, by their names, and the teams and
 * keys the gateway finds. The arrow keys choose, Enter opens, Escape empties it, and `/` goes to it. In a
 * narrow window it is a button that opens it over the whole bar. */
export function GlobalSearch({ config, sectionsFor }: { config: UiConfigState; sectionsFor: SectionsFor }) {
  const { t } = useTranslation();
  const caller = useMe();
  const navigate = useNavigate();
  const listed = useListed(config);
  const narrow = useNarrow();
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [focused, setFocused] = useState(false);
  const [query, setQuery] = useState('');
  // The entry the arrow keys chose, by its key: more is found while they are used.
  const [chosen, setChosen] = useState<string | undefined>(undefined);

  const typed = query.trim();
  const wanted = typed.toLowerCase();
  const places = [
    ...navGroups.map((group) => ({ icons: group.pages, group: t(`shell.navGroup.${group.id}`), pages: listed(Object.keys(group.pages)) })),
    { icons: {}, group: t('shell.account'), pages: listed(accountPages) },
  ].flatMap(({ icons, group, pages }) => pages.map((page) => ({ page, group, icon: icons[page.id] ?? ('person' as const) })));
  const isNamed = ({ name }: Found) => name.toLowerCase().includes(wanted);
  const pages = places.map(({ page, group, icon }): Found => ({ key: page.id, name: t(`nav.${page.id}`), hint: group, icon, path: page.path }));
  const sections = places.flatMap(({ page, icon }) =>
    sectionsFor(page, caller).map(
      (fn): Found => ({
        key: `${page.id}.${fn}`,
        name: t(`pages.${page.id}.${fn}`),
        hint: t(`nav.${page.id}`),
        icon,
        path: page.path + sectionAddress(fn),
      }),
    ),
  );

  // A list is searched for whoever finds its page here: what is found opens there.
  const [teamsPage, keysPage] = ['teams', 'api-keys'].map((name) => places.find(({ page }) => page.id === name));
  const teams = useRows('/admin/v1/teams', teamsPage === undefined ? '' : typed);
  const keys = useRows('/admin/v1/keys', keysPage === undefined ? '' : keySearch(typed));
  const inList = (place: { page: PageEntry; icon: IconName } | undefined, rows: readonly Row[]): Found[] =>
    place === undefined
      ? []
      : rows.map((row) => {
          const start = keyStart(row.prefix ?? null);
          const name = row.name || start || row.id;
          return { key: row.id, name, hint: name === start ? '' : start || row.id, icon: place.icon, path: place.page.path + openAddress(row.id) };
        });

  const parts = [
    { name: t('shell.pages'), found: pages.filter(isNamed) },
    { name: t('shell.navGroup.settings'), found: sections.filter(isNamed) },
    { name: t('nav.teams'), found: inList(teamsPage, teams.rows), failed: teams.failed },
    { name: t('nav.api-keys'), found: inList(keysPage, keys.rows), failed: keys.failed, note: t('shell.keysFoundBy') },
  ];
  const filled = parts.filter(({ found }) => found.length > 0);
  const found = filled.flatMap((part) => part.found);
  const at = Math.max(0, found.findIndex(({ key }) => key === chosen));
  const failed = parts.filter((part) => part.failed === true);
  const shown = focused && wanted !== '';

  // The entry the arrow keys are at stays in view.
  useEffect(() => {
    const entry = list.current?.querySelector('[data-at]');
    if (list.current !== null && entry instanceof HTMLElement) keepInView(list.current, entry);
  }, [at]);

  // Not where it is a character of what is typed, nor from under something that is over the page.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== '/' || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      if (isTyping(event.target) || document.querySelector('[aria-modal="true"]') !== null) return;
      event.preventDefault();
      if (narrow) flushSync(() => setOpen(true));
      field.current?.focus();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [narrow]);

  /** Empties the search and, where it covers the bar, gives the bar back. */
  function close() {
    setQuery('');
    setChosen(undefined);
    if (!narrow) return;
    flushSync(() => setOpen(false));
    opener.current?.focus();
  }

  function go(path: string) {
    close();
    void navigate(path);
  }

  function onKeyDown(event: KeyPress) {
    if (isComposing(event)) return;
    if (event.key === 'Escape') {
      event.stopPropagation();
      event.preventDefault();
      close();
    } else if (!shown || found.length === 0) {
      return;
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      setChosen(found[(at + (event.key === 'ArrowDown' ? 1 : -1) + found.length) % found.length]?.key);
    } else if (event.key === 'Enter') {
      const entry = found[at];
      if (entry !== undefined) go(entry.path);
    }
  }

  if (narrow && !open) {
    return (
      <div role="search" className="search">
        <button
          ref={opener}
          type="button"
          className="icon-button"
          aria-label={t('shell.openSearch')}
          onClick={() => {
            flushSync(() => setOpen(true));
            field.current?.focus();
          }}
        >
          <Icon name="search" />
        </button>
      </div>
    );
  }
  return (
    <div role="search" className="search" data-open={narrow ? true : undefined}>
      <Icon name="search" />
      <input
        ref={field}
        type="text"
        role="combobox"
        autoComplete="off"
        spellCheck={false}
        aria-label={t('shell.search')}
        aria-autocomplete="list"
        aria-expanded={shown && found.length > 0}
        aria-controls={shown && found.length > 0 ? `${id}-list` : undefined}
        aria-activedescendant={shown && found[at] !== undefined ? `${id}-${String(at)}` : undefined}
        aria-keyshortcuts="/"
        placeholder={t('shell.search')}
        value={query}
        onChange={(event) => {
          setQuery(withoutSecret(event.target.value));
          setChosen(undefined);
        }}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onKeyDown={onKeyDown}
      />
      {narrow || query !== '' ? null : <kbd aria-hidden="true">/</kbd>}
      {narrow ? (
        <button type="button" className="icon-button" aria-label={t('shell.closeSearch')} onClick={close}>
          <Icon name="close" />
        </button>
      ) : null}
      {shown ? (
        // The field keeps the focus while the list is used.
        <div className="picker" onMouseDown={(event) => event.preventDefault()}>
          {found.length === 0 ? null : (
            <div ref={list} id={`${id}-list`} role="listbox" aria-label={t('shell.search')}>
              {filled.map((part) => (
                <div key={part.name} role="group" aria-label={part.name}>
                  <p>
                    {part.name}
                    {part.note === undefined ? null : <span className="hint">{part.note}</span>}
                  </p>
                  {part.found.map((entry) => (
                    <div
                      key={entry.key}
                      id={`${id}-${String(found.indexOf(entry))}`}
                      role="option"
                      aria-selected={found[at] === entry}
                      data-at={found[at] === entry ? true : undefined}
                      onClick={() => go(entry.path)}
                    >
                      <Icon name={entry.icon} />
                      <Text>{entry.name}</Text>
                      <span className="hint">
                        <Text>{entry.hint}</Text>
                      </span>
                    </div>
                  ))}
                </div>
              ))}
            </div>
          )}
          <div role="status">
            {failed.map(({ name }) => (
              <p key={name}>{t('shell.partFailed', { part: name })}</p>
            ))}
            {found.length > 0 || failed.length > 0 ? null : (
              <p>{t(teams.waiting || keys.waiting ? 'shell.loading' : 'shell.nothingFound')}</p>
            )}
          </div>
        </div>
      ) : null}
    </div>
  );
}
