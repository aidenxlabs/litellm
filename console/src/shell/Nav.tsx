import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, useLocation } from 'react-router-dom';

import { useMe } from '../auth/AuthProvider';
import { useNarrow } from '../components/DataTable';
import { Icon } from '../components/Icon';
import type { IconName } from '../components/Icon';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { sectionAddress } from '../pages/kit/listAddress';
import { flaggedPages, heldPages, listedInNav, navGroups, pageOpens, pages } from '../routes';
import type { PageEntry } from '../routes';
import { moved, readFavourites, readVisits, visited, writeFavourites, writeVisits } from './navMemory';
import type { Favourite, Visit } from './navMemory';

/** The page whose sections are remembered apart: each of them is a setting of its own. */
const SETTINGS = 'admin-panel';

/** Where a key is made, for whoever may make one for others and for whoever only sees their own. */
const KEY_PAGES = ['api-keys', 'chat-api-keys'];

type Listed = (ids: readonly string[]) => PageEntry[];

/** Picks, of the pages named, those the console lists to the caller: they hold the permissions of the
 * page, its feature flag is on and the `nav_visibility` list binding the caller (from `me`) names it. */
export function useListed(config: UiConfigState): Listed {
  const { can, me } = useMe();
  const flags: Record<string, boolean> = typeof config === 'object' ? config.features : {};
  return (ids) =>
    heldPages(ids, can).filter((page) => {
      const flag = flaggedPages.get(page.id);
      return (flag === undefined || flags[flag] === true) && listedInNav(me?.navigation, page.id);
    });
}

/** The page at `pathname` with its section, when a group of the navigation lists it to the caller. */
function visitOf(pathname: string, search: string, listed: Listed): Visit | undefined {
  const page = pages.find((entry) => entry.path === pathname);
  if (page === undefined || !navGroups.some((group) => page.id in group.pages) || listed([page.id]).length === 0) return undefined;
  if (page.id !== SETTINGS) return { page: page.id };
  const asked = new URLSearchParams(search).get('section');
  const section = page.functions.find((name) => name === asked) ?? page.functions[0];
  return section === undefined ? { page: page.id } : { page: page.id, section };
}

/** The menu of the console, over the page while `open`: the pages of the caller, in groups. It also keeps
 * which pages were opened last. */
export function Nav({ open, onClose, config }: { open: boolean; onClose: () => void; config: UiConfigState }) {
  const { me } = useMe();
  const { pathname, search } = useLocation();
  const listed = useListed(config);
  const user = me?.user_id ?? 'anonymous';
  const { page, section } = visitOf(pathname, search, listed) ?? {};
  useEffect(() => {
    if (page === undefined) return;
    writeVisits(user, visited(readVisits(user), section === undefined ? { page } : { page, section }));
  }, [user, page, section]);
  return open ? <Menu user={user} listed={listed} onClose={onClose} /> : null;
}

/** What belongs to a row: beside it, at its height, and inside the window; in a narrow window the style
 * sheet puts it below the row instead. */
function Beside({ name, children }: { name: string; children: ReactNode }) {
  const box = useRef<HTMLUListElement>(null);
  useLayoutEffect(() => {
    const place = () => {
      const row = box.current?.parentElement;
      if (box.current === null || row === null || row === undefined) return;
      const top = Math.min(row.getBoundingClientRect().top, window.innerHeight - box.current.offsetHeight - 8);
      box.current.style.top = `${String(Math.max(8, top))}px`;
    };
    place();
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => {
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
    };
  });
  return (
    <ul ref={box} className="menu-pages" aria-label={name}>
      {children}
    </ul>
  );
}

const keyOf = (entry: Favourite): string => ('page' in entry ? `page-${entry.page}` : `group-${entry.group}`);

/** The rows of the menu. A row marked by `data-row` is a stop of the arrow keys; its value, when it has
 * one, names what it opens. */
function Menu({ user, listed, onClose }: { user: string; listed: Listed; onClose: () => void }) {
  const { t } = useTranslation();
  const { can, me } = useMe();
  const { pathname } = useLocation();
  const narrow = useNarrow();
  const menu = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const pencil = useRef<HTMLButtonElement>(null);
  const starred = useRef<string>(undefined);
  const [all, setAll] = useState(false);
  const [editing, setEditing] = useState(false);
  const [shown, setShown] = useState<string>();
  const [favourites, setFavourites] = useState(() => readFavourites(user));
  const [visits] = useState(() => readVisits(user));

  useLayoutEffect(() => close.current?.focus(), []);

  // The page that is open, or its group, is in view when the menu opens; after that the list stays where
  // the reader scrolls it.
  useLayoutEffect(() => {
    const [box, current] = [list.current, list.current?.querySelector('[aria-current="page"], [data-current]')];
    if (box === null) return;
    box.scrollTop = 0;
    if (current === null || current === undefined) return;
    const [around, at] = [box.getBoundingClientRect(), current.getBoundingClientRect()];
    if (at.top < around.top || at.bottom > around.bottom) {
      box.scrollTop = at.top - around.top - (around.height - at.height) / 2;
    }
  }, [all]);

  // A group that changes its place takes the focus along; what is gone leaves it to the menu.
  useLayoutEffect(() => {
    if (starred.current === undefined || menu.current?.contains(document.activeElement) === true) return;
    (menu.current?.querySelector<HTMLElement>(`[data-star="${starred.current}"]`) ?? menu.current)?.focus();
  }, [favourites]);

  const groups = navGroups
    .map(({ id, icon, pages: icons }) => ({
      id,
      icon,
      icons,
      name: t(`shell.navGroup.${id}`),
      listed: listed(Object.keys(icons)),
    }))
    .filter((group) => group.listed.length > 0);
  type Group = (typeof groups)[number];
  const groupOf = (entry: Favourite) => ('group' in entry ? groups.find((group) => group.id === entry.group) : undefined);
  const pageOf = (entry: Favourite) => ('page' in entry ? listed([entry.page])[0] : undefined);
  const isFavourite = (entry: Favourite) => favourites.some((held) => keyOf(held) === keyOf(entry));

  // What the caller may not see now stays kept, behind what is shown.
  const mine = favourites.filter((entry) => groupOf(entry) !== undefined || pageOf(entry) !== undefined);
  const unseen = favourites.filter((entry) => !mine.includes(entry));
  const others = groups.filter(({ id }) => id !== 'workspace' && !isFavourite({ group: id }));
  const own = groups.find(({ id }) => id === 'workspace');
  const recent = visits.filter((visit) => listed([visit.page]).length > 0);
  const keyPage = can('keys:write')
    ? heldPages(KEY_PAGES, can).find((page) => pageOpens(me?.navigation, page.id))
    : undefined;

  function keep(next: readonly Favourite[]) {
    setFavourites(next);
    writeFavourites(user, next);
  }

  function star(entry: Favourite) {
    starred.current = keyOf(entry);
    keep(isFavourite(entry) ? favourites.filter((held) => keyOf(held) !== keyOf(entry)) : [...favourites, entry]);
  }

  /** Opens what belongs to row `key`, and closes that of another. In a narrow window only a press does. */
  function reach(key?: string) {
    if (!narrow) setShown(key);
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (menu.current === null || !(event.target instanceof HTMLElement)) return;
    const from = event.target;
    const level = from.closest('.menu-pages');
    const row = from.closest('li')?.querySelector<HTMLElement>('[data-row]') ?? from;
    if (event.key === 'Escape') {
      // Only the menu closes, not what it stands on.
      event.stopPropagation();
      if (shown === undefined) return onClose();
      level?.closest('li')?.querySelector<HTMLElement>('[data-row]')?.focus();
      setShown(undefined);
    } else if (event.key === 'Tab') {
      const stops = [...menu.current.querySelectorAll<HTMLElement>('a[href], button')];
      if (from !== (event.shiftKey ? stops[0] : stops.at(-1)) && !(event.shiftKey && from === menu.current)) return;
      event.preventDefault();
      stops.at(event.shiftKey ? -1 : 0)?.focus();
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const rows = [...menu.current.querySelectorAll<HTMLElement>('[data-row]')].filter((one) => one.closest('.menu-pages') === level);
      rows[rows.indexOf(row) + (event.key === 'ArrowDown' ? 1 : -1)]?.focus();
    } else if (event.key === 'ArrowRight' && row.dataset['row']) {
      event.preventDefault();
      flushSync(() => setShown(row.dataset['row']));
      row.closest('li')?.querySelector<HTMLElement>('.menu-pages [data-row]')?.focus();
    } else if (event.key === 'ArrowLeft' && level !== null) {
      event.preventDefault();
      level.closest('li')?.querySelector<HTMLElement>('[data-row]')?.focus();
    }
  }

  const starOf = (entry: Favourite, name: string) => (
    <button
      type="button"
      className="icon-button star"
      aria-label={t('shell.favourite', { name })}
      aria-pressed={isFavourite(entry)}
      data-star={keyOf(entry)}
      onClick={() => star(entry)}
    >
      <Icon name={isFavourite(entry) ? 'starFilled' : 'star'} />
    </button>
  );

  /** What the pencil offers for favourite `at` instead of its star. */
  const editOf = (at: number, name: string) => (
    <span className="menu-edit">
      {([-1, 1] as const).map((by) => (
        <button
          key={by}
          type="button"
          className={by === -1 ? 'icon-button up' : 'icon-button down'}
          aria-label={t(by === -1 ? 'shell.moveUp' : 'shell.moveDown', { name })}
          aria-disabled={mine[at + by] === undefined}
          onClick={() => keep([...moved(mine, at, by), ...unseen])}
        >
          <Icon name="chevron" />
        </button>
      ))}
      <button
        type="button"
        className="icon-button"
        aria-label={t('shell.removeFavourite', { name })}
        onClick={() => {
          pencil.current?.focus();
          keep(favourites.filter((entry) => entry !== mine[at]));
        }}
      >
        <Icon name="close" />
      </button>
    </span>
  );

  const pageRow = (page: PageEntry, icon: IconName, beside?: ReactNode) => (
    <>
      <NavLink to={page.path} end data-row="" onClick={onClose}>
        <Icon name={icon} />
        {t(`nav.${page.id}`)}
      </NavLink>
      {beside}
    </>
  );
  const pagesOf = (group: Group) =>
    group.listed.map((page) => (
      <li key={page.id}>
        {pageRow(page, group.icons[page.id] ?? group.icon, starOf({ page: page.id }, t(`nav.${page.id}`)))}
      </li>
    ));

  /** A row with a list of its own: `key` names it, `beside` stands between its name and its arrow. */
  const opening = (key: string, name: string, icon: IconName, current: boolean, items: ReactNode, beside?: ReactNode) => (
    <li key={key} onFocus={() => reach(key)} onMouseEnter={() => reach(key)}>
      <button
        type="button"
        data-row={key}
        data-current={current ? true : undefined}
        aria-expanded={shown === key}
        onClick={() => setShown(narrow && shown === key ? undefined : key)}
      >
        <Icon name={icon} />
        {name}
        <Icon name="chevron" />
      </button>
      {beside}
      {shown === key ? <Beside name={name}>{items}</Beside> : null}
    </li>
  );
  const groupRow = (group: Group, beside?: ReactNode) =>
    opening(
      `group-${group.id}`,
      group.name,
      group.icon,
      group.listed.some((page) => page.path === pathname),
      pagesOf(group),
      beside,
    );
  const plainRow = (page: PageEntry, beside?: ReactNode) => {
    const icon = navGroups.find((group) => page.id in group.pages)?.pages[page.id] ?? 'document';
    return (
      <li key={page.id} onFocus={() => reach()} onMouseEnter={() => reach()}>
        {pageRow(page, icon, beside)}
      </li>
    );
  };

  const favouriteRow = (entry: Favourite, at: number) => {
    const [group, page] = [groupOf(entry), pageOf(entry)];
    const name = group?.name ?? t(`nav.${page?.id ?? ''}`);
    const beside = editing ? editOf(at, name) : starOf(entry, name);
    if (group !== undefined) return groupRow(group, beside);
    return page === undefined ? null : plainRow(page, beside);
  };

  const recentRow = ({ page, section }: Visit) => {
    const group = navGroups.find(({ pages: held }) => page in held);
    const setting = section !== undefined && pages.some((entry) => entry.id === page && entry.functions.includes(section));
    return (
      <li key={page}>
        <Link
          to={{ pathname: pages.find((entry) => entry.id === page)?.path ?? '/', search: setting ? sectionAddress(section) : '' }}
          data-row=""
          onClick={onClose}
        >
          <span>{t(setting ? `pages.${page}.${section}` : `nav.${page}`)}</span>
          <span className="hint">{setting ? t(`nav.${page}`) : group === undefined ? null : t(`shell.navGroup.${group.id}`)}</span>
        </Link>
      </li>
    );
  };

  return (
    <nav className="menu" aria-label={t('shell.navigation')}>
      <div className="scrim" onClick={onClose} />
      <div ref={menu} role="dialog" aria-modal="true" aria-label={t('shell.menu')} tabIndex={-1} onKeyDown={onKeyDown}>
        <div className="menu-head">
          <button ref={close} type="button" className="icon-button" aria-label={t('shell.closeMenu')} onClick={onClose}>
            <Icon name="close" />
          </button>
          <p>{t('app.title')}</p>
        </div>
        <div ref={list} className="menu-rows">
          {all ? (
            groups.map((group) => (
              <div key={group.id}>
                <p id={`menu-${group.id}`} className="menu-title">
                  {group.name}
                </p>
                <ul aria-labelledby={`menu-${group.id}`}>{pagesOf(group)}</ul>
              </div>
            ))
          ) : groups.length === 0 ? null : (
            <>
              <ul>
                {listed(['home']).map((page) => plainRow(page))}
                {own === undefined ? null : groupRow(own)}
                {recent.length === 0 ? null : opening('recent', t('shell.recent'), 'clock', false, recent.map(recentRow))}
              </ul>
              {mine.length === 0 ? null : (
                <>
                  <div className="menu-title">
                    <p id="menu-favourites">{t('shell.favourites')}</p>
                    <button
                      ref={pencil}
                      type="button"
                      className="icon-button"
                      aria-label={t('shell.editFavourites')}
                      aria-pressed={editing}
                      onClick={() => setEditing(!editing)}
                    >
                      <Icon name="pencil" />
                    </button>
                  </div>
                  <ul aria-labelledby="menu-favourites">{mine.map(favouriteRow)}</ul>
                </>
              )}
              {others.length === 0 ? null : (
                <>
                  <p id="menu-others" className="menu-title">
                    {t('shell.allGroups')}
                  </p>
                  <ul aria-labelledby="menu-others">{others.map((group) => groupRow(group, starOf({ group: group.id }, group.name)))}</ul>
                </>
              )}
            </>
          )}
          <div className="menu-foot">
            {groups.length === 0 ? null : (
              <button
                type="button"
                data-row=""
                aria-expanded={all}
                onClick={() => {
                  setShown(undefined);
                  setAll(!all);
                }}
              >
                <Icon name="grid" />
                {t('shell.allPages')}
              </button>
            )}
            {keyPage === undefined ? null : (
              <Link className="button" data-row="" to={`${keyPage.path}?new=1`} onClick={onClose}>
                <Icon name="key" />
                {t('create_key.title')}
              </Link>
            )}
          </div>
        </div>
      </div>
    </nav>
  );
}
