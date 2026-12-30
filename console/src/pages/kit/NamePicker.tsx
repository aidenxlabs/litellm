import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { useMe } from '../../auth/AuthProvider';
import { Text } from '../../components/Text';
import { isComposing, keepInView, listNeeds, readObjects } from './ObjectPicker';
import type { NameSource } from './types';
import { useLoad } from './useLoad';
import type { Load } from './useLoad';

/** An entry of the list. */
export interface NameOption {
  /** What the field holds once the entry is chosen. */
  value: string;
  /** What the entry is called. */
  name: string;
  /** What is said beside the name. */
  detail?: string | undefined;
  /** What else the entry is found by. */
  words?: readonly string[] | undefined;
}

/** The most entries that are drawn: typing finds the others. */
const DRAWN = 200;

const wordsOf = ({ value, name, words = [] }: NameOption): string[] =>
  [name, value, ...words].map((word) => word.toLowerCase());

const NO_NAMES: Load<readonly NameOption[]> = { status: 'ready', data: [] };

/** The names of `source`, each once, and whether the gateway has more of them; none are read until they are
 * `wanted`. For a caller who may not read them it is as if they could not be read. */
export function useNames(
  source: NameSource | undefined,
  wanted: boolean,
): { options: Load<readonly NameOption[]>; more: boolean } {
  const { can } = useMe();
  const readable = source !== undefined && can(listNeeds(source.names));
  const { state } = useLoad(
    async (signal) => (readable && wanted ? readObjects(source.names, '', signal) : undefined),
    readable && wanted ? source.names : '',
  );
  const only = source?.only;
  return useMemo(() => {
    if (source === undefined) return { options: NO_NAMES, more: false };
    if (!readable) return { options: { status: 'error', error: undefined }, more: false };
    if (state.status !== 'ready') return { options: state, more: false };
    const items = (state.data?.items ?? []).filter(({ kind }) => only === undefined || kind === only);
    const names = [...new Set(items.map(({ name }) => name))].sort((a, b) => a.localeCompare(b));
    return { options: { status: 'ready', data: names.map((name) => ({ value: name, name })) }, more: state.data?.more === true };
  }, [source, readable, state, only]);
}

/** The control of a field that holds one name of `source`, or any other. */
export function SourcePicker({
  source,
  ...field
}: { source: NameSource } & Pick<
  Parameters<typeof NamePicker>[0],
  'id' | 'value' | 'onChange' | 'onChoose' | 'required' | 'invalid' | 'describedBy' | 'placeholder'
>) {
  const { t } = useTranslation();
  const [opened, setOpened] = useState(field.onChoose !== undefined);
  const { options, more } = useNames(source, opened);
  return (
    <NamePicker {...field} label={t(`pickers.${source.names}`)} options={options} more={more} onOpen={() => setOpened(true)} free />
  );
}

/** The control of a field that holds one of `options`, which the reader finds by typing. What is typed is the
 * value until an entry is chosen. Where the options cannot be read it is a plain text field.
 *
 * With `free` a name that is no entry is as good as one, and stays as it is typed; without it what is typed in
 * full becomes the entry of that name.
 *
 * With `onChoose` it is there to choose one and be done: the list is open from the start, and `onChoose` is
 * told of the entry that was chosen, or of what Enter left. With `onAdd` what is chosen, or typed before
 * Enter, goes to a list that the field stands under, and the field is ready for the next. */
export function NamePicker({
  id,
  label,
  value,
  onChange,
  onChoose,
  onAdd,
  options,
  without = [],
  onOpen,
  free = false,
  more = false,
  required,
  invalid,
  describedBy,
  placeholder,
}: {
  id: string;
  /** What the entries are. */
  label: string;
  value: string;
  onChange: (value: string) => void;
  onChoose?: ((value: string) => void) | undefined;
  onAdd?: ((value: string) => void) | undefined;
  options: Load<readonly NameOption[]>;
  /** The values of the options that are not offered: the list has them. */
  without?: readonly string[] | undefined;
  /** Told when the list is opened for the first time: the options need not be read before. */
  onOpen?: (() => void) | undefined;
  free?: boolean | undefined;
  /** Whether there are more options than were read. */
  more?: boolean | undefined;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
  placeholder?: string | undefined;
}) {
  const { t } = useTranslation();
  const alone = onChoose !== undefined;
  const [open, setOpen] = useState(alone);
  const [opened, setOpened] = useState(alone);
  const [typing, setTyping] = useState(false);
  // The entry the arrow keys are at.
  const [marked, setMarked] = useState<string | undefined>(undefined);
  // Whether Enter waits for the options.
  const [entered, setEntered] = useState(false);
  const list = useRef<HTMLUListElement>(null);

  const listed = options.status !== 'error';
  const all = options.status === 'ready' ? options.data : [];
  // A field that holds an entry shows them all, so that another can be chosen.
  const selected = typing ? undefined : all.find((item) => item.value === value);
  const wanted = selected === undefined ? value.trim().toLowerCase() : '';
  const found = all.filter(
    (item) => !without.includes(item.value) && (wanted === '' || wordsOf(item).some((word) => word.includes(wanted))),
  );
  const items = found.slice(0, DRAWN);
  const at = items.findIndex((item) => item.value === marked);
  const shown = listed && open;

  // The entry the arrow keys are at stays in view.
  useEffect(() => {
    const box = list.current;
    const entry = box?.children[at];
    if (box !== null && entry instanceof HTMLElement) keepInView(box, entry);
  }, [at]);

  function show() {
    setOpen(true);
    if (opened) return;
    setOpened(true);
    onOpen?.();
  }

  function choose(item: NameOption) {
    setTyping(false);
    setMarked(undefined);
    if (onAdd !== undefined) return onAdd(item.value);
    onChange(item.value);
    setOpen(false);
    onChoose?.(item.value);
  }

  /** The one entry that has exactly what was typed for its name or one of its words. */
  function meant(): NameOption | undefined {
    if (wanted === '') return undefined;
    const same = found.filter((item) => wordsOf(item).includes(wanted));
    return same.length === 1 ? same[0] : undefined;
  }

  /** What Enter takes where choosing is all there is to it: also the only entry that is left, unless what is
   * typed is as good as one. */
  const only = () => meant() ?? (!free && wanted !== '' && found.length === 1 ? found[0] : undefined);

  useEffect(() => {
    if (!entered || options.status === 'loading') return;
    setEntered(false);
    const item = listed ? only() : undefined;
    if (item !== undefined) choose(item);
    else onChoose?.(value.trim());
  });

  function onEnter(event: KeyboardEvent) {
    const typed = value.trim();
    if (onAdd !== undefined) {
      const item = shown ? items[at] : undefined;
      if (item === undefined && typed === '') return;
      // The key adds; it does not send the form.
      event.preventDefault();
      if (item !== undefined) return choose(item);
      setTyping(false);
      return onAdd(typed);
    }
    if (!shown) return;
    if (alone && options.status === 'loading' && wanted !== '') {
      event.preventDefault();
      return setEntered(true);
    }
    const item = items[at] ?? (alone ? only() : free ? undefined : meant());
    if (item !== undefined || (alone && wanted !== '')) event.preventDefault();
    if (item !== undefined) choose(item);
    else if (alone && wanted !== '') onChoose(typed);
  }

  function onKeyDown(event: KeyboardEvent) {
    if (isComposing(event)) return;
    if (event.key === 'Enter') return onEnter(event);
    if (!listed) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      if (!shown) show();
      else if (items.length > 0) {
        setMarked(items[(Math.max(at, step === 1 ? -1 : 0) + step + items.length) % items.length]?.value);
      }
    } else if (event.key === 'Escape' && shown && !alone) {
      // Only the list closes, not what it stands on.
      event.preventDefault();
      setOpen(false);
    }
  }

  function status(): string | null {
    if (options.status === 'loading' && items.length === 0) return t('shell.loading');
    if (items.length === 0 && wanted !== '') return t(free ? 'pickers.asTyped' : 'pickers.noProvider');
    if (all.length === 0) return t('pickers.empty');
    return found.length > DRAWN || more ? t('pickers.first', { n: DRAWN }) : null;
  }

  return (
    <>
      <input
        id={id}
        type="text"
        autoComplete="off"
        spellCheck={false}
        placeholder={listed ? placeholder : undefined}
        value={selected?.name ?? value}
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
          const item = shown && (!free || onAdd !== undefined) ? meant() : undefined;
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
        // The field keeps the focus while the list is used.
        <div className="picker" onMouseDown={(event) => event.preventDefault()}>
          <ul ref={list} id={`${id}-list`} role="listbox" aria-label={label}>
            {items.map((item, index) => (
              <li
                key={item.value}
                id={`${id}-${String(index)}`}
                role="option"
                aria-selected={item.value === value}
                data-at={index === at ? true : undefined}
                onClick={() => choose(item)}
              >
                <Text>{item.name}</Text>
                {item.detail === undefined ? null : (
                  <>
                    {' '}
                    <span className="hint">
                      <Text>{item.detail}</Text>
                    </span>
                  </>
                )}
              </li>
            ))}
          </ul>
          <p role="status" className="hint">
            {status()}
          </p>
        </div>
      ) : null}
    </>
  );
}
