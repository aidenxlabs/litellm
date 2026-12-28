import { useContext, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';

import { useMe } from '../../auth/AuthProvider';
import { Icon } from '../../components/Icon';
import { SidePanelScope } from '../../components/SidePanel';
import { PageTitle, TitleSlot } from '../../shell/Layout';
import { RequirePermission } from '../../shell/RequirePermission';
import { publicPageIds } from '../../routes';
import type { PageEntry } from '../../routes';
import { sectionAddress } from './listAddress';
import { PanelView, SectionShown } from './Panels';
import { SectionScope, SettingsPage } from './SettingForm';
import { leadPanel, panelsOf, widenedBy } from './types';
import type { ListPanel, PageSpec, SectionGroup } from './types';

export interface SectionItem {
  key: string;
  title: string;
  /** The licensed feature the section lacks, if any. */
  locked?: string | undefined;
  body: ReactNode;
}

/** The sections of a page, one at a time, with a directory of them. The address names the one shown
 * (`?section=`); without one, or with one the page does not have, it is the first. What else the address
 * says is of that section, and does not go along to another. A section is
 * rendered when it is first opened and only hidden after that: it keeps what was typed and reads
 * its data once. Its title is not repeated below the tab that says it. */
export function Sections({
  pageId,
  items,
  groups,
}: {
  pageId: string;
  items: readonly SectionItem[];
  groups?: readonly SectionGroup[] | undefined;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const asked = params.get('section');
  const shown = (items.find((item) => item.key === asked) ?? items[0])?.key ?? '';
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set([shown]));
  if (!opened.has(shown)) setOpened(new Set([...opened, shown]));

  // The sections with settings that were changed and not saved.
  const [unsaved, setUnsaved] = useState<ReadonlySet<string>>(new Set());
  const mark = (key: string, on: boolean) =>
    setUnsaved((held) => new Set([...held].filter((other) => other !== key).concat(on ? [key] : [])));

  const slot = useContext(TitleSlot);
  const heading = useRef<HTMLHeadingElement>(null);
  const last = useRef(shown);
  useEffect(() => {
    if (last.current === shown) return;
    last.current = shown;
    heading.current?.focus();
  }, [shown]);

  const listed = (groups ?? [{ title: undefined, keys: items.map((item) => item.key) }]).map((group) => ({
    title: group.title,
    items: group.keys.flatMap((key) => items.filter((item) => item.key === key)),
  }));
  const option = (item: SectionItem) => (
    <option key={item.key} value={item.key}>
      {unsaved.has(item.key) ? t('kit.unsavedTitle', { title: item.title }) : item.title}
    </option>
  );
  return (
    <div className={groups === undefined ? 'sections' : 'sections grouped'}>
      <nav className="directory" aria-label={t('kit.sections')}>
        <select
          aria-label={t('kit.sections')}
          value={shown}
          onChange={(event) => void navigate({ search: sectionAddress(event.target.value) })}
        >
          {listed.map((group) =>
            group.title === undefined ? (
              group.items.map(option)
            ) : (
              <optgroup key={group.title} label={t(group.title)}>
                {group.items.map(option)}
              </optgroup>
            ),
          )}
        </select>
        {listed.map((group) => (
          <div key={group.title ?? ''}>
            {group.title === undefined ? null : <p>{t(group.title)}</p>}
            <ul>
              {group.items.map((item) => (
                <li key={item.key}>
                  <Link to={{ search: sectionAddress(item.key) }} aria-current={item.key === shown ? 'true' : undefined}>
                    {item.title}
                  </Link>
                  {unsaved.has(item.key) ? <span className="unsaved">{t('kit.unsaved')}</span> : null}
                  {item.locked === undefined ? null : (
                    <span role="img" aria-label={t('kit.licenseLocked', { feature: item.locked })}>
                      <Icon name="lock" />
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </div>
        ))}
      </nav>
      <SettingsPage>
        <div>
          {items
            .filter((item) => opened.has(item.key))
            .map((item) => (
              <section key={item.key} aria-labelledby={`${pageId}-${item.key}`} hidden={item.key !== shown}>
                <h2
                  ref={item.key === shown ? heading : undefined}
                  id={`${pageId}-${item.key}`}
                  className={groups === undefined ? 'visually-hidden' : undefined}
                  tabIndex={-1}
                >
                  {item.title}
                </h2>
                <SectionScope onUnsaved={(on) => mark(item.key, on)}>
                  <TitleSlot value={item.key === shown ? slot : null}>
                    <SectionShown value={item.key === shown}>
                      <SidePanelScope>{item.body}</SidePanelScope>
                    </SectionShown>
                  </TitleSlot>
                </SectionScope>
              </section>
            ))}
        </div>
      </SettingsPage>
    </div>
  );
}

/** A page made of its declared functions: a heading and the panels of each, in the order
 * `pages.json` lists them. A page with several shows one at a time; the public catalog, read by a
 * visitor as one page, shows all; with `list`, the page is that one list. The permission gate wraps the whole page; every panel shows its own
 * loading, empty and failure states. */
export function SpecPage({
  entry,
  spec,
  groups,
  list,
}: {
  entry: PageEntry;
  spec: PageSpec;
  groups?: readonly SectionGroup[] | undefined;
  list?: ListPanel | undefined;
}) {
  const { t } = useTranslation();
  const { licensed } = useMe();
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const items = entry.functions.map((name): SectionItem => {
    const panels = panelsOf(spec[name]);
    const firstList = panels.findIndex((panel) => panel.kind === 'list');
    return {
      key: name,
      title: t(`pages.${entry.id}.${name}`),
      locked: panels.map(widenedBy).find((feature) => feature !== undefined && !licensed(feature)),
      body: panels.map((panel, at) => (
        <PanelView
          key={`${name}-${at}`}
          panel={panel}
          lead={at === leadPanel(panels)}
          addressed={at === firstList && !publicPageIds.has(entry.id)}
        />
      )),
    };
  });
  const content = (
    <TitleSlot value={publicPageIds.has(entry.id) ? null : slot}>
      <PageTitle id={entry.id} slot={setSlot} />
      {list !== undefined ? (
        <SidePanelScope>
          <section aria-labelledby={`${entry.id}-title`}>
            <PanelView key={entry.id} panel={list} lead addressed />
          </section>
        </SidePanelScope>
      ) : items.length > 1 && !publicPageIds.has(entry.id) ? (
        <Sections key={entry.id} pageId={entry.id} items={items} groups={groups} />
      ) : (
        <SidePanelScope>
          {items.map((item) => (
            <section key={item.key} aria-labelledby={`${entry.id}-${item.key}`}>
              <h2 id={`${entry.id}-${item.key}`}>{item.title}</h2>
              {item.body}
            </section>
          ))}
        </SidePanelScope>
      )}
    </TitleSlot>
  );
  return entry.requires.reduceRight(
    (inner, name) => <RequirePermission name={name}>{inner}</RequirePermission>,
    content,
  );
}
