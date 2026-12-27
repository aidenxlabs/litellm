import { useTranslation } from 'react-i18next';
import { NavLink } from 'react-router-dom';

import { useMe } from '../auth/AuthProvider';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { flaggedPages, listedInNav, visiblePages } from '../routes';

const GROUPS = ['top', 'dashboard'] as const;

/** Navigation lists the pages whose permissions the caller holds and that the `nav_visibility`
 * list binding it (from `me`) names: the caller's own pages, then the management pages. */
export function Nav({ config }: { config: UiConfigState }) {
  const { t } = useTranslation();
  const { can, me } = useMe();
  const flags: Record<string, boolean> = typeof config === 'object' ? config.features : {};

  const groups = GROUPS.map((group) => ({
    group,
    listed: visiblePages(group, can)
      .filter((page) => {
        const flag = flaggedPages.get(page.id);
        return flag === undefined || flags[flag] === true;
      })
      .filter((page) => listedInNav(me?.navigation, page.id)),
  })).filter(({ listed }) => listed.length > 0);

  return (
    <nav className="sidebar" aria-label={t('shell.navigation')}>
      {groups.map(({ group, listed }) => (
        <div key={group}>
          <p id={`nav-group-${group}`}>{t(`shell.navGroup.${group}`)}</p>
          <ul aria-labelledby={`nav-group-${group}`}>
            {listed.map((page) => (
              <li key={page.id}>
                <NavLink to={page.path} end>
                  {t(`nav.${page.id}`)}
                </NavLink>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </nav>
  );
}
