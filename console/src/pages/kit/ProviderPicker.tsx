import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { Text } from '../../components/Text';
import { isComposing, keepInView } from './ObjectPicker';
import { useLoad } from './useLoad';

export interface ProviderEntry {
  id: string;
  aliases: readonly string[];
}

export interface ProviderPickerProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
  onChoose?: ((id: string) => void) | undefined;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
  placeholder?: string | undefined;
}

const ROUTE = '/admin/v1/meta/providers';

async function readProviders(signal: AbortSignal): Promise<readonly ProviderEntry[]> {
  const { data } = await request<{ providers?: ProviderEntry[] }>('GET', ROUTE, { signal });
  return [...(data.providers ?? [])].sort((a, b) => a.id.localeCompare(b.id));
}

/** A searchable combobox over the gateway's registered model providers (`GET /admin/v1/meta/providers`),
 * matching both canonical adapter `id` and its `aliases`. Falls back to a plain text input on load failure. */
export function ProviderPicker({
  id,
  value,
  onChange,
  onChoose,
  required,
  invalid,
  describedBy,
  placeholder,
}: ProviderPickerProps) {
  const { t } = useTranslation();
  const alone = onChoose !== undefined;
  const [open, setOpen] = useState(alone);
  // Read lazily on first open rather than on form mount.
  const [opened, setOpened] = useState(alone);
  const [failed, setFailed] = useState(false);
  const [typing, setTyping] = useState(false);
  const [marked, setMarked] = useState<string | undefined>(undefined);
  const [entered, setEntered] = useState(false);
  const list = useRef<HTMLUListElement>(null);
  const field = useRef<HTMLInputElement>(null);

  const listed = !failed;
  const { state } = useLoad(
    async (signal) => {
      if (!listed || !opened) return [] as readonly ProviderEntry[];
      try {
        return await readProviders(signal);
      } catch (error) {
        if (!signal.aborted) setFailed(true);
        throw error;
      }
    },
    listed && opened ? ROUTE : '',
  );

  const all = state.status === 'ready' ? state.data : [];
  // Reopening when `value` is already a listed id shows every provider so another can be chosen.
  const selected = !typing && value !== '' && all.some((item) => item.id === value);
  const wanted = selected ? '' : value.trim().toLowerCase();
  const items =
    wanted === ''
      ? all
      : all.filter(
          (item) =>
            item.id.toLowerCase().includes(wanted) ||
            item.aliases.some((alias) => alias.toLowerCase().includes(wanted)),
        );
  const at = items.findIndex((item) => item.id === marked);
  const shown = listed && open;

  useEffect(() => {
    const box = list.current;
    const entry = box?.children[at];
    if (box !== null && entry instanceof HTMLElement) keepInView(box, entry);
  }, [at]);

  function show() {
    setOpen(true);
    setOpened(true);
  }

  function choose(item: ProviderEntry) {
    setTyping(false);
    onChange(item.id);
    setOpen(false);
    setMarked(undefined);
  }

  /** The single provider whose `id` or `aliases` exactly equals what was typed. */
  function meant(): ProviderEntry | undefined {
    if (wanted === '') return undefined;
    const same = items.filter(
      (item) =>
        item.id.toLowerCase() === wanted ||
        item.aliases.some((alias) => alias.toLowerCase() === wanted),
    );
    return same.length === 1 ? same[0] : undefined;
  }

  useEffect(() => {
    if (!entered || state.status === 'loading') return;
    setEntered(false);
    const item = listed ? (meant() ?? (wanted !== '' && items.length === 1 ? items[0] : undefined)) : undefined;
    if (item !== undefined) choose(item);
    onChoose?.(item?.id ?? value.trim());
  });

  function onKeyDown(event: KeyboardEvent) {
    if (!listed || isComposing(event)) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      if (!shown) show();
      else if (items.length > 0) {
        setMarked(items[(Math.max(at, step === 1 ? -1 : 0) + step + items.length) % items.length]?.id);
      }
    } else if (event.key === 'Enter' && shown) {
      if (alone && state.status === 'loading' && wanted !== '') {
        event.preventDefault();
        setEntered(true);
        return;
      }
      const item = items[at] ?? meant() ?? (alone && wanted !== '' && items.length === 1 ? items[0] : undefined);
      if (item !== undefined || (alone && wanted !== '')) event.preventDefault();
      if (item === undefined) {
        if (alone && wanted !== '') onChoose?.(value.trim());
        return;
      }
      choose(item);
      onChoose?.(item.id);
    } else if (event.key === 'Escape' && shown && !alone) {
      event.preventDefault();
      setOpen(false);
    }
  }

  return (
    <>
      <input
        ref={field}
        id={id}
        type="text"
        autoComplete="off"
        spellCheck={false}
        placeholder={listed ? placeholder : undefined}
        value={value}
        onChange={(event) => {
          setTyping(true);
          onChange(event.target.value);
          setMarked(undefined);
          setEntered(false);
          show();
        }}
        onClick={show}
        onKeyDown={onKeyDown}
        onBlur={() => {
          if (alone) return;
          const item = shown ? meant() : undefined;
          if (item !== undefined) choose(item);
          setTyping(false);
          setOpen(false);
        }}
        required={required}
        aria-invalid={invalid}
        aria-describedby={describedBy}
        {...(listed
          ? {
              role: 'combobox',
              'aria-autocomplete': 'list' as const,
              'aria-expanded': shown,
              'aria-controls': shown ? `${id}-list` : undefined,
              'aria-activedescendant': shown && items[at] !== undefined ? `${id}-${String(at)}` : undefined,
            }
          : {})}
      />
      {shown ? (
        <div className="picker" onMouseDown={(event) => event.preventDefault()}>
          <ul ref={list} id={`${id}-list`} role="listbox" aria-label={t('pickers.provider')}>
            {items.map((item, index) => (
              <li
                key={item.id}
                id={`${id}-${String(index)}`}
                role="option"
                aria-selected={item.id === value}
                data-at={index === at ? true : undefined}
                onClick={() => {
                  choose(item);
                  onChoose?.(item.id);
                }}
              >
                <Text>{item.id}</Text>
                {item.aliases.length > 0 ? (
                  <>
                    {' '}
                    <span className="hint">
                      <Text>{item.aliases.join(', ')}</Text>
                    </span>
                  </>
                ) : null}
              </li>
            ))}
          </ul>
          <p role="status" className="hint">
            {state.status === 'loading' && items.length === 0
              ? t('shell.loading')
              : items.length > 0
                ? null
                : t(all.length === 0 && wanted === '' ? 'pickers.empty' : 'pickers.noProvider')}
          </p>
        </div>
      ) : null}
    </>
  );
}
