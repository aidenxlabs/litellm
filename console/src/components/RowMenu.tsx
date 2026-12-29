import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';

import { Icon } from './Icon';
import type { IconName } from './Icon';
import { Text } from './Text';

export interface MenuItem {
  key: string;
  label: string;
  /** What a screen reader says instead, when the label alone does not tell the rows apart. */
  name?: string;
  danger?: boolean;
  /** Whether it is what is chosen now, where the menu chooses one of its items. */
  checked?: boolean;
  onSelect: () => void;
}

/** The actions of one row behind a “…” button, or what else can be chosen behind one that says `text`.
 * Arrow keys, Home and End move in the menu; Escape, a click elsewhere and scrolling its button away close
 * it. Without items there is no button. */
export function RowMenu({
  label,
  text,
  icon,
  items,
}: {
  label: string;
  text?: string;
  icon?: IconName;
  items: readonly MenuItem[];
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);

  // The table around the menu scrolls and would cut it off, so it stands on the window instead,
  // below its button or, for want of room, above it.
  useLayoutEffect(() => {
    if (!open || button.current === null || menu.current === null) return;
    const at = button.current.getBoundingClientRect();
    const own = menu.current.getBoundingClientRect();
    const top = at.bottom + own.height > window.innerHeight ? at.top - own.height : at.bottom;
    menu.current.style.top = `${String(Math.max(0, top))}px`;
    // It ends where a “…” does, which stands at the end of its row, and starts where a text does.
    const left = text === undefined ? at.right - own.width : Math.min(at.left, window.innerWidth - own.width);
    menu.current.style.left = `${String(Math.max(0, left))}px`;
    focusItem(Math.max(0, items.findIndex(({ checked }) => checked === true)));
  }, [open]);

  useEffect(() => {
    if (!open) return undefined;
    const outside = (event: Event) => {
      if (event.target instanceof Node && menu.current?.parentElement?.contains(event.target) === true) return;
      setOpen(false);
    };
    const dismiss = () => setOpen(false);
    // A scroll is told of a moment after it was made: one made before the menu opened does not close it,
    // nor does the scrolling of a long menu.
    const place = () => {
      const at = button.current?.getBoundingClientRect();
      return `${String(at?.left)} ${String(at?.top)}`;
    };
    const opened = place();
    const moved = () => {
      if (place() !== opened) dismiss();
    };
    document.addEventListener('pointerdown', outside);
    window.addEventListener('scroll', moved, true);
    window.addEventListener('resize', dismiss);
    return () => {
      document.removeEventListener('pointerdown', outside);
      window.removeEventListener('scroll', moved, true);
      window.removeEventListener('resize', dismiss);
    };
  }, [open]);

  function focusItem(at: number) {
    const all = menu.current?.querySelectorAll<HTMLElement>('[role^="menuitem"]') ?? [];
    all[(at + all.length) % all.length]?.focus({ preventScroll: true });
  }

  function close() {
    button.current?.focus({ preventScroll: true });
    setOpen(false);
  }

  function onKeyDown(event: KeyboardEvent) {
    const at = items.findIndex((_item, index) => menu.current?.children[index] === document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[event.key];
    if (to !== undefined) {
      event.preventDefault();
      focusItem(to);
    } else if (event.key === 'Escape') {
      // Only the menu closes, not what it stands on.
      event.stopPropagation();
      close();
    } else if (event.key === 'Tab') close();
  }

  if (items.length === 0) return null;
  return (
    <div className="row-menu">
      <button
        ref={button}
        type="button"
        className={text === undefined ? 'icon-button' : undefined}
        aria-label={text === undefined ? label : undefined}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        {text === undefined ? null : (
          <span>
            <Text>{text}</Text>
          </span>
        )}
        <Icon name={icon ?? (text === undefined ? 'more' : 'chevron')} />
      </button>
      {open ? (
        <div ref={menu} role="menu" aria-label={label} onKeyDown={onKeyDown}>
          {items.map((item) => (
            <button
              key={item.key}
              type="button"
              role={item.checked === undefined ? 'menuitem' : 'menuitemradio'}
              aria-checked={item.checked}
              tabIndex={-1}
              className={item.danger === true ? 'danger' : undefined}
              aria-label={item.name}
              onClick={() => {
                close();
                item.onSelect();
              }}
            >
              <Text>{item.label}</Text>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}
