import { useEffect, useRef, useState } from 'react';
import type { FocusEvent, KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router-dom';

import type { Assistant } from '../aria/Aria';
import { useAuth, useMe } from '../auth/AuthProvider';
import { useNarrow } from '../components/DataTable';
import { Icon } from '../components/Icon';
import { Text } from '../components/Text';
import type { UiConfigState } from '../pages/custom/uiConfig';
import { accountPages } from '../routes';
import { GlobalSearch } from './GlobalSearch';
import type { SectionsFor } from './GlobalSearch';
import { LanguageSwitch } from './LanguageSwitch';
import { useListed } from './Nav';

/** Every role, the widest first: a caller with several is named by all of them in this order. */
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

interface TopBarProps {
  config: UiConfigState;
  /** Opens the menu; it is given the button, which has the focus again once the menu is closed. */
  onMenu: (opener: HTMLElement) => void;
  assistant: Assistant;
  sectionsFor: SectionsFor;
}

/** The bar above every signed-in page: the menu, the brand, the search, the assistant, the reference of
 * the API and the account. */
export function TopBar({ config, onMenu, assistant, sectionsFor }: TopBarProps) {
  const { t } = useTranslation();
  const listed = useListed(config);
  const narrow = useNarrow();
  const brand = typeof config === 'object' ? config.brand : undefined;
  const { open, disabled, setOpen, setDisabled } = assistant;
  return (
    <header className="top-bar">
      <button
        type="button"
        className="icon-button"
        aria-label={t('shell.openMenu')}
        aria-haspopup="dialog"
        onClick={(event) => onMenu(event.currentTarget)}
      >
        <Icon name="menu" />
      </button>
      {brand?.logo_url ? <img src={brand.logo_url} alt={t('shell.logo')} /> : <p>{t('app.title')}</p>}
      <GlobalSearch config={config} sectionsFor={sectionsFor} />
      {disabled ? (
        <button type="button" className="icon-button" aria-label={t('aria.enable')} onClick={() => setDisabled(false)}>
          <Icon name="spark" />
        </button>
      ) : (
        <button
          type="button"
          className="icon-button"
          aria-label={t(open ? 'aria.close' : 'aria.open')}
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          <Icon name="spark" />
        </button>
      )}
      {narrow
        ? null
        : listed(['api-reference']).map((page) => (
            <Link key={page.id} to={page.path} className="icon-button" aria-label={t(`nav.${page.id}`)}>
              <Icon name="code" />
            </Link>
          ))}
      <LanguageSwitch />
      <Account config={config} />
    </header>
  );
}

/** Who is signed in, behind a button with the initial of their role: the role, the user id, which the
 * master key has not, their pages and the way out. */
function Account({ config }: { config: UiConfigState }) {
  const { t, i18n } = useTranslation();
  const { signOut } = useAuth();
  const { me } = useMe();
  const listed = useListed(config);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const held = ROLES.filter((role) => me?.grants.some((grant) => grant.role === role));
  const role =
    held.length === 0
      ? t('roles.none')
      : new Intl.ListFormat(i18n.language, { type: 'unit', style: 'short' }).format(
          held.map((name) => t(`roles.${name}`)),
        );

  useEffect(() => {
    if (!open) return undefined;
    const outside = (event: Event) => {
      if (!(event.target instanceof Node && box.current?.contains(event.target) === true)) setOpen(false);
    };
    document.addEventListener('pointerdown', outside);
    return () => document.removeEventListener('pointerdown', outside);
  }, [open]);

  function onKeyDown(event: KeyboardEvent) {
    if (event.key !== 'Escape' || !open) return;
    event.stopPropagation();
    button.current?.focus();
    setOpen(false);
  }

  function onBlur(event: FocusEvent) {
    if (event.relatedTarget !== null && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
  }

  return (
    <div ref={box} className="account" onKeyDown={onKeyDown} onBlur={onBlur}>
      <button
        ref={button}
        type="button"
        className="icon-button"
        aria-label={t('shell.accountOf', { role })}
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <span className="avatar">{Array.from(role)[0] ?? ''}</span>
      </button>
      {open ? (
        <div role="group" aria-label={t('shell.account')}>
          <p>{role}</p>
          {me?.user_id ? (
            <code>
              <Text>{me.user_id}</Text>
            </code>
          ) : null}
          {listed(accountPages).map((page) => (
            <Link key={page.id} to={page.path} onClick={() => setOpen(false)}>
              {t(`nav.${page.id}`)}
            </Link>
          ))}
          <button type="button" onClick={() => void signOut()}>
            {t('shell.signOut')}
          </button>
        </div>
      ) : null}
    </div>
  );
}
