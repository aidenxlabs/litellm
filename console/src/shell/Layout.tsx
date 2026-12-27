import { useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { Outlet } from 'react-router-dom';

import { useMe } from '../auth/AuthProvider';
import { Icon } from '../components/Icon';
import { Text } from '../components/Text';
import { getFullUiConfig } from '../pages/custom/uiConfig';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { Notice } from '../pages/kit/Failure';
import { navGroups, pageOpens } from '../routes';
import { ErrorBoundary } from './ErrorBoundary';
import { LicenseBanner } from './LicenseBanner';
import { Nav } from './Nav';
import { SkipLink } from './SkipLink';

/** The frame of every signed-in page: skip link, navigation at the side, one `main` landmark. The
 * navigation comes first in the markup, so that it follows the skip link in the tab order. The
 * gateway's banner and the license notice are in `main` before the page; the style sheet shows them
 * below the page's title. `assistant` has its place beside `main`. The public UI config it reads once gives the brand and the feature flags. */
export function Layout({ assistant }: { assistant: ReactNode }) {
  const [config, setConfig] = useState<UiConfigState>(undefined);

  useEffect(() => {
    let live = true;
    getFullUiConfig()
      .then((reply) => {
        if (live) setConfig(reply.data);
      })
      .catch(() => {
        if (live) setConfig('failed');
      });
    return () => {
      live = false;
    };
  }, []);

  const banner = typeof config === 'object' ? config.brand.banner : undefined;
  return (
    <>
      <SkipLink />
      <div className="shell">
        <Nav config={config} />
        <main id="main" tabIndex={-1}>
          <div className="banners">
            {banner ? (
              <p role="note" className="banner">
                <Text>{banner}</Text>
              </p>
            ) : null}
            <LicenseBanner />
          </div>
          <ErrorBoundary>
            <Outlet />
          </ErrorBoundary>
        </main>
        {assistant}
      </div>
    </>
  );
}

/** The title of page `id`, after the name of the group the navigation lists it in. */
export function PageTitle({ id }: { id: string }) {
  const { t } = useTranslation();
  const group = navGroups.find(({ pages }) => id in pages);
  return (
    <div className="page-title">
      {group === undefined ? null : (
        <p>
          {t(`shell.navGroup.${group.id}`)}
          <Icon name="chevron" />
        </p>
      )}
      <h1 id={`${id}-title`}>{t(`nav.${id}`)}</h1>
    </div>
  );
}

/** Opens page `id` only when the `page_access` list binding the caller (from `me`, user ruling 83)
 * opens it. This only shapes what the console shows: every call the page makes is still authorized
 * by the server on its own permission (design §8.25.1). Until `me` is known, or when its lists could
 * not be read, no page opens (fail closed). */
export function PageGate({ id, children }: { id: string; children: ReactNode }) {
  const { t } = useTranslation();
  const { me } = useMe();
  if (pageOpens(me?.navigation, id)) return children;
  if (me === undefined) return <p role="status">{t('shell.loading')}</p>;
  const unread = me.navigation === undefined || me.navigation === null;
  return (
    <Notice level={unread ? 'error' : 'neutral'} role="alert">
      {t(unread ? 'shell.failed' : 'shell.pageClosed')}
    </Notice>
  );
}
