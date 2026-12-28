import { createContext, useCallback, useContext, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { Link, NavLink, useLocation } from 'react-router-dom';

import { Icon } from '../components/Icon';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { sectionAddress } from '../pages/kit/listAddress';
import { same } from '../pages/kit/settingDraft';
import { navGroups, pages } from '../routes';
import { useListed } from './Nav';

/** What is to know of a section of a page before it is opened. */
export interface SectionMark {
  key: string;
  title: string;
  /** The heading it is listed under, if any. */
  group: string | undefined;
  /** The licensed feature it lacks, if any. */
  locked: string | undefined;
  /** It has changes that were not saved. */
  unsaved: boolean;
  shown: boolean;
}

interface Marks {
  pageId: string;
  sections: readonly SectionMark[];
}

const NONE: Marks = { pageId: '', sections: [] };

/** The sections the page that is open has beside it instead of in it. The page writes them, the column
 * reads them. */
export const SectionMarks = createContext<Marks & { publish: (pageId: string, sections: readonly SectionMark[]) => void }>({
  ...NONE,
  publish: () => undefined,
});

export function SectionMarksScope({ children }: { children: ReactNode }) {
  const [marks, setMarks] = useState(NONE);
  const publish = useCallback((pageId: string, sections: readonly SectionMark[]) => {
    const next = { pageId, sections };
    setMarks((held) => (same(held, next) ? held : next));
  }, []);
  const value = useMemo(() => ({ ...marks, publish }), [marks, publish]);
  return <SectionMarks value={value}>{children}</SectionMarks>;
}

/** `sections` under their headings, in the order they come. */
export function underHeadings(sections: readonly SectionMark[]): { heading: string | undefined; sections: SectionMark[] }[] {
  return [...new Set(sections.map((section) => section.group))].map((heading) => ({
    heading,
    sections: sections.filter((section) => section.group === heading),
  }));
}

/** The links to sections of the page that is open. */
export function SectionLinks({ sections }: { sections: readonly SectionMark[] }) {
  const { t } = useTranslation();
  return (
    <ul>
      {sections.map((section) => (
        <li key={section.key}>
          <Link to={{ search: sectionAddress(section.key) }} aria-current={section.shown ? 'true' : undefined}>
            {section.title}
          </Link>
          {section.unsaved ? <span className="unsaved">{t('kit.unsaved')}</span> : null}
          {section.locked === undefined ? null : (
            <span role="img" aria-label={t('kit.licenseLocked', { feature: section.locked })}>
              <Icon name="lock" />
            </span>
          )}
        </li>
      ))}
    </ul>
  );
}

/** The column beside the page: the pages of its group that the console lists to the caller, and below the
 * one that is open the sections it has there. A page of no group has no column; a narrow window has no
 * room for it. */
export function GroupNav({ config }: { config: UiConfigState }) {
  const { t } = useTranslation();
  const { pathname } = useLocation();
  const listed = useListed(config);
  const { pageId, sections } = useContext(SectionMarks);
  const open = pages.find((page) => page.path === pathname);
  const group = open === undefined ? undefined : navGroups.find((entry) => open.id in entry.pages);
  const rows = group === undefined ? [] : listed(Object.keys(group.pages));
  if (group === undefined || rows.length === 0) return null;
  return (
    <nav className="group-nav" aria-labelledby="group-nav-title">
      <p id="group-nav-title">
        <Icon name={group.icon} />
        {t(`shell.navGroup.${group.id}`)}
      </p>
      <ul>
        {rows.map((page) => (
          <li key={page.id}>
            <NavLink to={page.path} end>
              <Icon name={group.pages[page.id] ?? group.icon} />
              {t(`nav.${page.id}`)}
            </NavLink>
            {page.id !== pageId || sections.length === 0 ? null : (
              <nav aria-label={t('kit.sections')}>
                {underHeadings(sections).map(({ heading, sections: under }) => (
                  <div key={heading ?? ''}>
                    {heading === undefined ? null : <p>{heading}</p>}
                    <SectionLinks sections={under} />
                  </div>
                ))}
              </nav>
            )}
          </li>
        ))}
      </ul>
    </nav>
  );
}
