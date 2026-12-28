import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { Text } from '../../components/Text';
import { keySearch, keyStart, withoutKeys } from './cells';
import { useLoad } from './useLoad';

/** What a field of one id stands for. A key is chosen only where a list is narrowed by it. */
export type ObjectKind = 'team' | 'user' | 'org' | 'project' | 'credential' | 'model_group' | 'key';

interface Source {
  path: string;
  /** The permission its list needs. */
  needs: string;
  /** The gateway searches the list; the others are read once and searched here. */
  searched: boolean;
}

const SOURCES: Readonly<Record<ObjectKind, Source>> = {
  team: { path: '/admin/v1/teams', needs: 'teams:read', searched: true },
  user: { path: '/admin/v1/users', needs: 'users:read', searched: true },
  org: { path: '/admin/v1/organizations', needs: 'organizations:read', searched: false },
  project: { path: '/admin/v1/projects', needs: 'projects:read', searched: false },
  credential: { path: '/admin/v1/credentials', needs: 'credentials:read', searched: false },
  model_group: { path: '/admin/v1/model-groups', needs: 'models:read', searched: false },
  key: { path: '/admin/v1/keys', needs: 'keys:read', searched: true },
};

const FIELDS: ReadonlyMap<string, ObjectKind> = new Map([
  ['team_id', 'team'],
  ['user_id', 'user'],
  ['org_id', 'org'],
  ['owner_org_id', 'org'],
  ['project_id', 'project'],
  ['credential_id', 'credential'],
  ['model_group_id', 'model_group'],
]);

/** What the field `name` holds the id of, when it can be chosen by its name. */
export const objectKindOf = (name: string): ObjectKind | undefined => FIELDS.get(name);

/** The permission that the list of the objects of `kind` needs. */
export const listNeeds = (kind: ObjectKind): string => SOURCES[kind].needs;

/** The most one read of a list returns. */
const LISTED = 200;
/** How long the reader has to stop typing before the gateway is asked. */
const PAUSE_MS = 250;
/** What an id looks like: anything else in a field of one is a name still being typed. */
export const WHOLE_ID = /^[0-9A-HJKMNP-TV-Z]{26}$/i;

/** An object that a page knows of by itself. */
export interface KnownObject {
  id: string;
  name: string;
}

interface Named extends KnownObject {
  /** What tells two of the same name apart. */
  detail: string;
  /** How the secret of a key starts, by which it is found too. */
  start: string;
}

interface Found {
  items: readonly Named[];
  /** The list goes on after these. */
  more: boolean;
  /** What was searched for. */
  search: string | undefined;
}

const NOTHING: Found = { items: [], more: false, search: undefined };

function named(kind: ObjectKind, row: Readonly<Record<string, unknown>>): Named {
  const text = (field: string) => (typeof row[field] === 'string' ? row[field] : '');
  const id = text('id');
  const email = text('email');
  const start = kind === 'key' && text('prefix') !== '' ? keyStart(text('prefix')) : '';
  const name = text('display_name') || text('name') || email || start || id;
  return { id, name, detail: email === '' || email === name ? id : email, start };
}

async function readObjects(kind: ObjectKind, search: string, signal: AbortSignal): Promise<Found> {
  const query = new URLSearchParams({ limit: String(LISTED) });
  if (search !== '') query.set('q', search);
  const { data } = await request<{ items: Readonly<Record<string, unknown>>[]; next_cursor?: string | null }>(
    'GET',
    `${SOURCES[kind].path}?${query.toString()}`,
    { signal },
  );
  return { items: data.items.map((row) => named(kind, row)), more: typeof data.next_cursor === 'string', search };
}

/** The names of the objects of `kinds` by their ids, which no two objects share, as far as the first page
 * of each list has them. A list the caller may not read is not asked for, and one that cannot be read
 * names nothing: an id without a name is shown as it is. */
export function useObjectNames(kinds: readonly ObjectKind[]): ReadonlyMap<string, string> {
  const { can } = useMe();
  const wanted = kinds.filter((kind) => can(SOURCES[kind].needs));
  const { state } = useLoad(
    async (signal) => {
      const lists = await Promise.all(wanted.map((kind) => readObjects(kind, '', signal).catch(() => NOTHING)));
      return lists.flatMap(({ items }) => items);
    },
    wanted.join(' '),
  );
  return useMemo(
    () => new Map(state.status === 'ready' ? state.data.map(({ id, name }) => [id, name]) : []),
    [state],
  );
}

/** Whether a key is one for the input method that composes what is typed, and none for the field. Safari
 * says so of the key that ends it by its code alone. */
export const isComposing = ({ nativeEvent }: KeyboardEvent): boolean =>
  nativeEvent.isComposing || nativeEvent.keyCode === 229;

/** `value` once it has stayed the same for a moment; it is not followed while `on` is false. */
export function usePaused(value: string, on: boolean): string {
  const [held, setHeld] = useState(value);
  useEffect(() => {
    if (!on) return undefined;
    const timer = setTimeout(() => setHeld(value), PAUSE_MS);
    return () => clearTimeout(timer);
  }, [value, on]);
  return held;
}

/** Scrolls the list `box` no further than it takes to show all of `entry`. */
export function keepInView(box: HTMLElement, entry: HTMLElement): void {
  const above = entry.offsetTop - box.offsetTop;
  if (above < box.scrollTop) box.scrollTop = above;
  else if (above + entry.offsetHeight > box.scrollTop + box.clientHeight) {
    box.scrollTop = above + entry.offsetHeight - box.clientHeight;
  }
}

/** The control of a field that holds one id: the reader finds the object by its name, or pastes the id.
 * What is typed is the value until an entry is chosen, so nothing typed is dropped unsaid. For a caller
 * who may not read the list, and when it cannot be read, it is a plain text field.
 *
 * With `onChoose` it is there to choose one and be done: the list is open from the start, and `onChoose` is
 * told of the entry or the whole id that was chosen, but not of a name the reader leaves behind.
 *
 * `known` are objects the page knows of by itself, which the gateway may not list to the caller: they stand
 * before those it lists or, with `only`, are all there is, and the gateway is not asked. */
export function ObjectPicker({
  kind,
  id,
  value,
  onChange,
  onChoose,
  known,
  required,
  invalid,
  describedBy,
}: {
  kind: ObjectKind;
  id: string;
  value: string;
  onChange: (value: string) => void;
  onChoose?: ((id: string) => void) | undefined;
  known?: { items: readonly KnownObject[]; only: boolean } | undefined;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
}) {
  const { t } = useTranslation();
  const { can } = useMe();
  const { needs, searched } = SOURCES[kind];
  const [open, setOpen] = useState(onChoose !== undefined);
  // The list is read when it is first opened, not with the form.
  const [opened, setOpened] = useState(open);
  const [failed, setFailed] = useState(false);
  // The entry the arrow keys are at, by its id: an answer can have others before it.
  const [marked, setMarked] = useState<string | undefined>(undefined);
  // Whether Enter waits for the answer to what was typed.
  const [entered, setEntered] = useState(false);
  const [chosen, setChosen] = useState<Named | undefined>(undefined);
  const list = useRef<HTMLUListElement>(null);
  const field = useRef<HTMLInputElement>(null);

  const whole = WHOLE_ID.test(value);
  const names = useObjectNames(whole && chosen?.id !== value ? [kind] : []);
  const name =
    chosen?.id === value ? chosen.name : (known?.items.find(({ id: own }) => own === value)?.name ?? names.get(value));
  // Of a secret that is pasted no more is searched for, here or by the gateway, than its start.
  const typed = whole ? '' : kind === 'key' ? keySearch(value) : withoutKeys(value.trim());
  const search = usePaused(searched ? typed : '', open);
  const asks = known?.only !== true && can(needs) && !failed;
  const listed = asks || known !== undefined;
  const { state } = useLoad(
    async (signal) => {
      if (!asks || !opened) return NOTHING;
      try {
        return await readObjects(kind, search, signal);
      } catch (error) {
        if (!signal.aborted) setFailed(true);
        throw error;
      }
    },
    asks && opened ? `${kind} ${search}` : '',
  );
  // Until the gateway has answered a search, what it listed before is searched here.
  const [found, setFound] = useState(NOTHING);
  if (state.status === 'ready' && state.data !== found) setFound(state.data);
  const wanted = typed.toLowerCase();
  const unlisted = (known?.items ?? []).filter(({ id: own }) => !found.items.some((item) => item.id === own));
  const all = [...unlisted.map((item) => ({ ...item, detail: item.name === item.id ? '' : item.id, start: '' })), ...found.items];
  const items = all.filter((item) =>
    `${item.name}\n${item.detail}\n${item.id}\n${item.start}`.toLowerCase().includes(wanted),
  );
  const at = items.findIndex((item) => item.id === marked);
  const shown = listed && open;

  // The name of what is chosen comes after the field is there: it gives way to what is typed as its id did.
  const alone = onChoose !== undefined;
  useEffect(() => {
    if (alone && name !== undefined && document.activeElement === field.current) field.current?.select();
  }, [alone, name]);

  // The entry the arrow keys are at stays in view.
  useEffect(() => {
    const box = list.current;
    const entry = box?.children[at];
    if (box !== null && entry instanceof HTMLElement) keepInView(box, entry);
  }, [at]);

  function show() {
    setOpen(true);
    setOpened(true);
  }

  function choose(item: Named) {
    setChosen(item);
    onChange(item.id);
    setOpen(false);
    setMarked(undefined);
  }

  /** The one entry whose name is what was typed. */
  function meant(): Named | undefined {
    const same = typed === '' ? [] : items.filter((item) => item.name.toLowerCase() === wanted);
    return same.length === 1 ? same[0] : undefined;
  }

  // Where choosing is all there is to it, Enter takes the entry by that name or the only one that is left: once
  // the gateway has searched for all of what was typed, and only if it has listed every one there is.
  const settled = found.search === (searched ? typed : '');
  useEffect(() => {
    if (!entered || (asks && !settled)) return;
    setEntered(false);
    const item = listed && !found.more ? (meant() ?? (items.length === 1 ? items[0] : undefined)) : undefined;
    if (item !== undefined) choose(item);
    onChoose?.(item?.id ?? value);
  });

  function onKeyDown(event: KeyboardEvent) {
    if (!listed || isComposing(event)) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      if (!shown) show();
      else if (items.length > 0) setMarked(items[(Math.max(at, step === 1 ? -1 : 0) + step + items.length) % items.length]?.id);
    } else if (event.key === 'Enter' && shown) {
      const item = items[at] ?? (alone ? undefined : meant());
      // The key chooses; it does not send the form.
      if (item !== undefined || (alone && typed !== '')) event.preventDefault();
      if (item === undefined) return setEntered(alone && typed !== '');
      choose(item);
      onChoose?.(item.id);
    } else if (event.key === 'Escape' && shown && !alone) {
      // Only the list closes, not what it stands on.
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
        value={name ?? value}
        onChange={(event) => {
          const text = event.target.value;
          const pasted = WHOLE_ID.test(text.trim());
          onChange(pasted ? text.trim() : text);
          setMarked(undefined);
          setEntered(false);
          if (!pasted) return show();
          setOpen(false);
          onChoose?.(text.trim());
        }}
        onClick={show}
        onKeyDown={onKeyDown}
        onBlur={() => {
          if (alone) return;
          const item = shown ? meant() : undefined;
          if (item !== undefined) choose(item);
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
          <ul ref={list} id={`${id}-list`} role="listbox" aria-label={t(`pickers.${kind}`)}>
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
                <Text>{item.name}</Text> <span className="hint"><Text>{item.detail}</Text></span>
              </li>
            ))}
          </ul>
          <p role="status" className="hint">
            {state.status === 'loading' && items.length === 0
              ? t('shell.loading')
              : found.more
                ? t('pickers.first', { n: LISTED })
                : items.length === 0
                  ? t('pickers.none')
                  : null}
          </p>
        </div>
      ) : null}
    </>
  );
}
