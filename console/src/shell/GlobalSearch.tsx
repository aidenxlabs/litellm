import { useId, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';

import { useNarrow } from '../components/DataTable';
import { Icon } from '../components/Icon';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { accountPages, navGroups } from '../routes';
import { useListed } from './Nav';

/** The search in the bar: the pages of the caller whose name holds what is typed. The arrow keys choose,
 * Enter opens, Escape empties it. In a narrow window it is a button that opens it over the whole bar. */
export function GlobalSearch({ config }: { config: UiConfigState }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const listed = useListed(config);
  const narrow = useNarrow();
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [focused, setFocused] = useState(false);
  const [query, setQuery] = useState('');
  const [at, setAt] = useState(0);

  const wanted = query.trim().toLowerCase();
  const places = [
    ...navGroups.map((group) => ({ icons: group.pages, group: t(`shell.navGroup.${group.id}`), pages: listed(Object.keys(group.pages)) })),
    { icons: {}, group: t('shell.account'), pages: listed(accountPages) },
  ];
  const found = places.flatMap(({ icons, group, pages }) =>
    pages
      .map((page) => ({ id: page.id, path: page.path, name: t(`nav.${page.id}`), icon: icons[page.id] ?? 'person', group }))
      .filter((page) => page.name.toLowerCase().includes(wanted)),
  );
  const shown = focused && wanted !== '';

  /** Empties the search and, where it covers the bar, gives the bar back. */
  function close() {
    setQuery('');
    setAt(0);
    if (!narrow) return;
    flushSync(() => setOpen(false));
    opener.current?.focus();
  }

  function go(path: string) {
    close();
    void navigate(path);
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.stopPropagation();
      event.preventDefault();
      close();
    } else if (!shown || found.length === 0) {
      return;
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      setAt((at + (event.key === 'ArrowDown' ? 1 : -1) + found.length) % found.length);
    } else if (event.key === 'Enter') {
      const page = found[at];
      if (page !== undefined) go(page.path);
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
        placeholder={t('shell.search')}
        value={query}
        onChange={(event) => {
          setQuery(event.target.value);
          setAt(0);
        }}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        onKeyDown={onKeyDown}
      />
      {narrow ? (
        <button type="button" className="icon-button" aria-label={t('shell.closeSearch')} onClick={close}>
          <Icon name="close" />
        </button>
      ) : null}
      {shown ? (
        // The field keeps the focus while the list is used.
        <div className="picker" onMouseDown={(event) => event.preventDefault()}>
          {found.length === 0 ? null : (
            <div id={`${id}-list`} role="listbox" aria-label={t('shell.search')}>
              <div role="group" aria-labelledby={`${id}-pages`}>
                <p id={`${id}-pages`}>{t('shell.pages')}</p>
                {found.map((page, index) => (
                  <div
                    key={page.id}
                    id={`${id}-${String(index)}`}
                    role="option"
                    aria-selected={index === at}
                    data-at={index === at ? true : undefined}
                    onClick={() => go(page.path)}
                  >
                    <Icon name={page.icon} />
                    <span>{page.name}</span>
                    <span className="hint">{page.group}</span>
                  </div>
                ))}
              </div>
            </div>
          )}
          <p role="status">{found.length === 0 ? t('shell.noPage') : null}</p>
        </div>
      ) : null}
    </div>
  );
}
