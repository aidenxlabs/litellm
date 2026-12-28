import { createContext, useContext, useEffect, useId, useState } from 'react';
import type { ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { Outlet } from 'react-router-dom';

import { Aria, useAssistant } from '../aria/Aria';
import { useMe } from '../auth/AuthProvider';
import { Text } from '../components/Text';
import { getFullUiConfig } from '../pages/custom/uiConfig';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { Notice } from '../pages/kit/Failure';
import { navGroups, pageOpens } from '../routes';
import { ErrorBoundary } from './ErrorBoundary';
import type { SectionsFor } from './GlobalSearch';
import { GroupNav, SectionMarksScope } from './GroupNav';
import { Nav } from './Nav';
import { SkipLink } from './SkipLink';
import { TopBar } from './TopBar';

/** The frame of every signed-in page: skip link, the bar with the button of the menu, the column with the
 * pages of the group that is open, one `main` landmark.
 * `sectionsFor` says which sections of a page the search offers. The gateway's banner is in `main` before the page; the style sheet shows it below the page's title. The assistant has its place beside `main`. The public UI config it reads once
 * gives the brand and the feature flags. */
export function Layout({ sectionsFor }: { sectionsFor: SectionsFor }) {
  const [config, setConfig] = useState<UiConfigState>(undefined);
  // The button that opened the menu, while the menu is open.
  const [opener, setOpener] = useState<HTMLElement | null>(null);
  const assistant = useAssistant();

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
      <TopBar config={config} onMenu={setOpener} assistant={assistant} sectionsFor={sectionsFor} />
      <Nav
        open={opener !== null}
        onClose={() => {
          opener?.focus();
          setOpener(null);
        }}
        config={config}
      />
      <div className="shell">
        <SectionMarksScope>
          <GroupNav config={config} />
          <main id="main" tabIndex={-1}>
            <div className="banners">
              {banner ? (
                <p role="note" className="banner">
                  <Text>{banner}</Text>
                </p>
              ) : null}
            </div>
            <ErrorBoundary>
              <Outlet />
            </ErrorBoundary>
          </main>
        </SectionMarksScope>
        <Aria assistant={assistant} />
      </div>
    </>
  );
}

/** Where a page keeps what its title offers; null for what has no title of its own to stand beside: a
 * section that is not shown, or a panel. */
export const TitleSlot = createContext<HTMLElement | null>(null);

/** What a list offers, beside the title of the page or of the block it is in; where it stands when there is
 * no such place. */
export function TitleActions({ children }: { children: ReactNode }) {
  const slot = useContext(TitleSlot);
  return slot === null ? <div className="toolbar">{children}</div> : createPortal(children, slot);
}

/** One of several blocks of a section: its title with what its list offers beside it, and below them the block. */
export function Block({ title, children }: { title: string; children: ReactNode }) {
  const id = useId();
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  return (
    <section className="block" aria-labelledby={id}>
      <div className="block-title">
        <h3 id={id}>{title}</h3>
        <div ref={setSlot} className="title-actions" />
      </div>
      <TitleSlot value={slot}>{children}</TitleSlot>
    </section>
  );
}

/** The title of page `id`, below the name of its group: where the column beside the page says that name,
 * it is only read out. `slot` is given the element for the `TitleActions` of the page. */
export function PageTitle({ id, slot }: { id: string; slot?: (element: HTMLElement | null) => void }) {
  const { t } = useTranslation();
  const group = navGroups.find(({ pages }) => id in pages);
  return (
    <div className="page-title">
      {group === undefined ? null : <p>{t(`shell.navGroup.${group.id}`)}</p>}
      <h1 id={`${id}-title`}>{t(`nav.${id}`)}</h1>
      {slot === undefined ? null : <div ref={slot} className="title-actions" />}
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
