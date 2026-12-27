import { createContext, useContext, useEffect, useId, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { Icon } from './Icon';
import { Text } from './Text';

/** Closes the panel that is open and says whether it did. */
type Slot = { current: (() => boolean) | undefined };

const Beside = createContext<Slot | undefined>(undefined);

/** What shares the room for one panel: a section of a page. */
export function SidePanelScope({ children }: { children: ReactNode }) {
  const slot = useRef<(() => boolean) | undefined>(undefined);
  return <Beside value={slot}>{children}</Beside>;
}

/** Runs `open`, which opens a panel, once the one that is open is closed; not at all when that one
 * has to stay. */
export function useSidePanel(): (open: () => void) => void {
  const slot = useContext(Beside);
  return (open) => {
    if (slot?.current === undefined || slot.current()) open();
  };
}

interface SidePanelProps {
  title: string;
  /** What is said of it beside the title. */
  mark?: ReactNode;
  /** What opened the panel: it has the focus again once the panel is gone. */
  opener: HTMLElement | null;
  /** The panel shows something that would be lost with it: it does not close, and says why. */
  hold?: boolean;
  onClose: () => void;
  children: ReactNode;
}

/** A panel at the right of the page. It is not modal: what is beside it stays in use. Focus moves to
 * its title on open; Escape closes it, unless something on top of it took the key. */
export function SidePanel({ title, mark, opener, hold = false, onClose, children }: SidePanelProps) {
  const { t } = useTranslation();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  // Whether the reader tried to close the panel while it holds something.
  const [refused, setRefused] = useState(false);

  useEffect(() => {
    heading.current?.focus();
    return () => {
      if (opener?.isConnected === true) opener.focus();
    };
  }, [opener]);

  useEffect(() => {
    if (!hold) setRefused(false);
  }, [hold]);

  function close(): boolean {
    if (hold) setRefused(true);
    else onClose();
    return !hold;
  }

  const slot = useContext(Beside);
  useEffect(() => {
    if (slot === undefined) return undefined;
    slot.current = close;
    return () => {
      slot.current = undefined;
    };
  });

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // A panel of a section that is not shown is not what the reader wants to close.
      const shown = root.current !== null && root.current.closest('[hidden]') === null;
      if (event.key === 'Escape' && !event.defaultPrevented && shown) close();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  });

  return (
    <div className="side-panel">
      <div ref={root} role="group" aria-labelledby={id}>
        <div className="side-panel-head">
          <h2 ref={heading} id={id} tabIndex={-1}>
            <Text>{title}</Text>
          </h2>
          {mark}
          <button type="button" className="icon-button" aria-label={t('actions.close')} onClick={close}>
            <Icon name="close" />
          </button>
        </div>
        {refused ? <p role="alert">{t('kit.secretHeld')}</p> : null}
        {children}
      </div>
    </div>
  );
}
