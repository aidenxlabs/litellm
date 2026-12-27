import { useRef, useState } from 'react';
import type { FocusEvent, KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { NavLink, useLocation } from 'react-router-dom';

import { useAuth, useMe } from '../auth/AuthProvider';
import { Icon } from '../components/Icon';
import { Text } from '../components/Text';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { accountPages, flaggedPages, heldPages, listedInNav, navGroups } from '../routes';
import type { NavGroupId, PageEntry } from '../routes';

/** The roles a grant may name, the widest first. */
const ROLES = [
  'platform_admin',
  'platform_viewer',
  'billing_admin',
  'org_admin',
  'team_admin',
  'project_admin',
  'member',
  'viewer',
] as const;

/** The left side of the console: the brand, a search over the pages, the groups of pages and the
 * account area. It lists the pages whose permissions the caller holds, whose feature flag is on and
 * that the `nav_visibility` list binding the caller (from `me`) names. In a narrow window it is a bar
 * with a menu button that opens all of it over the page. */
export function Nav({ config }: { config: UiConfigState }) {
  const { t } = useTranslation();
  const { signOut } = useAuth();
  const { can, me } = useMe();
  const { pathname } = useLocation();
  const menu = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [openGroups, setOpenGroups] = useState<ReadonlySet<NavGroupId>>(new Set());
  const [openedFor, setOpenedFor] = useState<string | undefined>(undefined);
  const brand = typeof config === 'object' ? config.brand : undefined;
  const flags: Record<string, boolean> = typeof config === 'object' ? config.features : {};

  const listed = (ids: readonly string[]): PageEntry[] =>
    heldPages(ids, can).filter((page) => {
      const flag = flaggedPages.get(page.id);
      return (flag === undefined || flags[flag] === true) && listedInNav(me?.navigation, page.id);
    });
  const groups = navGroups
    .map(({ id, icon, pages }) => ({ id, icon, listed: listed(pages) }))
    .filter((group) => group.listed.length > 0);

  // Opening a page opens its group; what the reader opened or closed besides stays as it is.
  const here = groups.find((group) => group.listed.some((page) => page.path === pathname))?.id;
  const place = `${pathname} ${here ?? ''}`;
  if (place !== openedFor) {
    setOpenedFor(place);
    if (here !== undefined) setOpenGroups(new Set([...openGroups, here]));
  }

  const wanted = query.trim().toLowerCase();
  const searching = wanted !== '';
  const shown = searching
    ? groups
        .map((group) => ({
          ...group,
          listed: group.listed.filter((page) => t(`nav.${page.id}`).toLowerCase().includes(wanted)),
        }))
        .filter((group) => group.listed.length > 0)
    : groups;

  function toggle(id: NavGroupId) {
    const next = new Set(openGroups);
    if (!next.delete(id)) next.add(id);
    setOpenGroups(next);
  }

  function close() {
    if (!open) return;
    setOpen(false);
    menu.current?.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === 'Escape') close();
  }

  /** The open menu covers the page: focus that leaves it closes it. */
  function onBlur(event: FocusEvent) {
    if (event.relatedTarget !== null && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
  }

  const link = (page: PageEntry) => (
    <NavLink to={page.path} end onClick={close}>
      {t(`nav.${page.id}`)}
    </NavLink>
  );
  const roles = ROLES.filter((role) => me?.grants.some((grant) => grant.role === role));

  return (
    <nav className="sidebar" aria-label={t('shell.navigation')} data-open={open} onKeyDown={onKeyDown} onBlur={onBlur}>
      <div className="sidebar-head">
        <button
          ref={menu}
          type="button"
          className="menu"
          aria-label={t('shell.menu')}
          aria-expanded={open}
          aria-controls="sidebar-body"
          onClick={() => setOpen(!open)}
        >
          <Icon name={open ? 'close' : 'menu'} />
        </button>
        {brand?.logo_url ? <img src={brand.logo_url} alt={t('shell.logo')} /> : <p>{t('app.title')}</p>}
      </div>
      <div id="sidebar-body" className="sidebar-body">
        <div className="sidebar-search">
          <Icon name="search" />
          <input
            type="search"
            aria-label={t('shell.findPage')}
            placeholder={t('shell.findPage')}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>
        <div className="sidebar-groups">
          {shown.map((group) => (
            <div key={group.id}>
              {searching ? (
                <p id={`nav-group-${group.id}`}>
                  <Icon name={group.icon} />
                  {t(`shell.navGroup.${group.id}`)}
                </p>
              ) : (
                <button
                  type="button"
                  id={`nav-group-${group.id}`}
                  aria-expanded={openGroups.has(group.id)}
                  aria-controls={`nav-pages-${group.id}`}
                  onClick={() => toggle(group.id)}
                >
                  <Icon name={group.icon} />
                  {t(`shell.navGroup.${group.id}`)}
                  <Icon name="chevron" />
                </button>
              )}
              <ul
                id={`nav-pages-${group.id}`}
                aria-labelledby={`nav-group-${group.id}`}
                hidden={!searching && !openGroups.has(group.id)}
              >
                {group.listed.map((page) => (
                  <li key={page.id}>{link(page)}</li>
                ))}
              </ul>
            </div>
          ))}
          {searching && shown.length === 0 ? <p role="status">{t('shell.noPage')}</p> : null}
        </div>
        <div role="group" className="sidebar-account" aria-label={t('shell.account')}>
          <p>{roles.length === 0 ? t('roles.none') : roles.map((role) => t(`roles.${role}`)).join(', ')}</p>
          {listed(accountPages).map((page) => (
            <div key={page.id}>{link(page)}</div>
          ))}
          <button type="button" onClick={() => void signOut()}>
            {t('shell.signOut')}
          </button>
          {me?.user_id ? (
            <code>
              <Text>{me.user_id}</Text>
            </code>
          ) : null}
        </div>
      </div>
    </nav>
  );
}
