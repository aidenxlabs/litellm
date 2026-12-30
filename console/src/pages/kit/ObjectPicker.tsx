import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { Text } from '../../components/Text';
import { keySearch, keyStart, withoutKeys } from './cells';
import { useLoad } from './useLoad';
import { isEmail } from './write';

interface Source {
  path: string;
  /** The permission its list needs. */
  needs: string;
  /** The gateway searches the list; the others are read once and searched here. */
  searched?: true;
}

/** What can be chosen by its name: where the gateway lists it. */
const SOURCES = {
  team: { path: '/admin/v1/teams', needs: 'teams:read', searched: true },
  user: { path: '/admin/v1/users', needs: 'users:read', searched: true },
  org: { path: '/admin/v1/organizations', needs: 'organizations:read' },
  project: { path: '/admin/v1/projects', needs: 'projects:read' },
  credential: { path: '/admin/v1/credentials', needs: 'credentials:read' },
  model_group: { path: '/admin/v1/model-groups', needs: 'models:read' },
  deployment: { path: '/admin/v1/deployments', needs: 'models:read' },
  key: { path: '/admin/v1/keys', needs: 'keys:read', searched: true },
  access_group: { path: '/admin/v1/access-groups', needs: 'access_groups:read' },
  limit_policy_template: { path: '/admin/v1/limit-policy-templates', needs: 'limits:read' },
  tag: { path: '/admin/v1/tags', needs: 'tags:read' },
  identity_provider: { path: '/admin/v1/identity-providers', needs: 'identity_providers:read' },
  alert_channel: { path: '/admin/v1/alert-channels', needs: 'alerts:read' },
  guardrail: { path: '/admin/v1/guardrails', needs: 'guardrails:read' },
  policy: { path: '/admin/v1/policies', needs: 'policies:read' },
  prompt: { path: '/admin/v1/prompts', needs: 'prompts:read' },
  tool: { path: '/admin/v1/tools', needs: 'tools:read' },
  mcp_server: { path: '/admin/v1/mcp-servers', needs: 'mcp_servers:read' },
  mcp_openapi_spec: { path: '/admin/v1/mcp-openapi-specs', needs: 'mcp_openapi_specs:read' },
  mcp_stdio_spec: { path: '/admin/v1/mcp-stdio-specs', needs: 'mcp_stdio_specs:read' },
  router_profile: { path: '/admin/v1/router-profiles', needs: 'router_profiles:read' },
  search_tool: { path: '/admin/v1/search-tools', needs: 'search_tools:read' },
  vector_store: { path: '/admin/v1/vector-stores', needs: 'vector_stores:read' },
  agent: { path: '/admin/v1/agents', needs: 'agents:read' },
  workflow_run: { path: '/admin/v1/workflows/runs', needs: 'workflows:read' },
} satisfies Readonly<Record<string, Source>>;

/** What a field of one id stands for. */
export type ObjectKind = keyof typeof SOURCES;

const sourceOf = (kind: ObjectKind): Source => SOURCES[kind];

const FIELDS: ReadonlyMap<string, ObjectKind> = new Map([
  ['team_id', 'team'],
  ['user_id', 'user'],
  ['owner_user_id', 'user'],
  ['created_by_user_id', 'user'],
  ['org_id', 'org'],
  ['owner_org_id', 'org'],
  ['project_id', 'project'],
  ['credential_id', 'credential'],
  ['model_group_id', 'model_group'],
  ['owner_org', 'org'],
  ['grantee_org_id', 'org'],
  ['grantee_team_id', 'team'],
  ['grantee_project_id', 'project'],
  ['group_id', 'model_group'],
  ['key_id', 'key'],
  ['api_key_id', 'key'],
  ['agent_id', 'agent'],
  ['guardrail_id', 'guardrail'],
  ['idp_id', 'identity_provider'],
  ['policy_id', 'policy'],
  ['prompt_id', 'prompt'],
  ['server_id', 'mcp_server'],
  ['spec_id', 'mcp_openapi_spec'],
  ['openapi_spec_id', 'mcp_openapi_spec'],
  ['stdio_spec_id', 'mcp_stdio_spec'],
  ['tool_id', 'tool'],
]);

/** What an id is of by the type the gateway states beside it; the types that are not here have no list to
 * choose from. */
const TYPES: ReadonlyMap<string, ObjectKind> = new Map([
  ...(Object.keys(SOURCES) as ObjectKind[]).map((kind) => [kind, kind] as const),
  // The audit log has words of its own for these.
  ['organization', 'org'],
  ['limit_template', 'limit_policy_template'],
]);

/** The field that says what the id beside it is of. */
const TYPED_BY: ReadonlyMap<string, string> = new Map([
  ['scope_id', 'scope_type'],
  ['grantee_id', 'grantee_kind'],
  ['actor_id', 'actor_kind'],
  ['target_id', 'target_kind'],
]);

/** `values` with the field `name` set to `value`: an id is of the type it was chosen for, and goes with it. */
export function withValue(values: Readonly<Record<string, string>>, name: string, value: string): Record<string, string> {
  const stale = [...TYPED_BY].filter(([id, type]) => type === name && id in values).map(([id]) => [id, '']);
  return { ...values, ...Object.fromEntries(stale), [name]: value };
}

const LISTS: ReadonlyMap<string, ObjectKind> = new Map([
  ...(Object.keys(SOURCES) as ObjectKind[]).map((kind) => [SOURCES[kind].path, kind] as const),
  // What is reported of a guardrail is under another address than the guardrail itself.
  ['/admin/v1/analytics/guardrails', 'guardrail'],
]);

/** What the field `name` holds the id of, when it can be chosen by its name. A field that is only called
 * `id` is one of the list it stands below in `path`, or of the filter it is the value of; what a scope is
 * follows the type that is stated beside it, in `values`, or is written in `path`, and so does who is granted
 * something, and who did what to what in the audit log. */
export function objectKindOf(
  name: string,
  path = '',
  values: Readonly<Record<string, unknown>> = {},
): ObjectKind | undefined {
  const type = TYPED_BY.get(name);
  if (type !== undefined) return TYPES.get(String(values[type] ?? new RegExp(`[?&]${type}=(\\w+)`).exec(path)?.[1]));
  const [list, rest] = path.split(`/{${name}}`);
  return (
    FIELDS.get(name) ??
    (rest === undefined ? undefined : LISTS.get(list ?? '')) ??
    FIELDS.get(new RegExp(`[?&](\\w+)=\\{${name}\\}`).exec(path)?.[1] ?? '')
  );
}

/** The key of what the field `name` is called: one that is only an `id` is called what it is the id of. */
export const fieldText = (name: string, kind: ObjectKind | undefined): string =>
  kind !== undefined && ['id', 'scope_id', 'grantee_id'].includes(name) ? `objects.${kind}` : `fields.${name}`;

/** Whether what is asked for in `path` is a team that somebody is to be added to. */
export const addsMember = (path: string): boolean => /^\/admin\/v1\/(teams\/\{\w+\}\/members|invitations)\b/.test(path);

/** Where the gateway lists the objects of `kind`. */
export const listPathOf = (kind: ObjectKind): string => sourceOf(kind).path;

/** The permission that the list of the objects of `kind` needs. */
export const listNeeds = (kind: ObjectKind): string => sourceOf(kind).needs;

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
  /** What else it is found by. */
  also?: readonly string[];
}

interface Named extends KnownObject {
  /** What tells two of the same name apart. */
  detail: string;
  /** How the secret of a key starts, by which it is found too. */
  start: string;
  /** A team the gateway keeps for itself, which takes no members. */
  system: boolean;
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
  const id = text('id') || text('run_id');
  const email = text('email');
  const start = kind === 'key' && text('prefix') !== '' ? keyStart(text('prefix')) : '';
  // What has no name of its own is known by what it is: a deployment by its model, a channel by its kind.
  const said = text('upstream_model') || text('workflow_type') || (kind === 'alert_channel' ? text('kind') : '');
  const name = text('display_name') || text('name') || email || start || said || id;
  return { id, name, detail: email === '' || email === name ? id : email, start, system: row['is_system'] === true };
}

async function readObjects(kind: ObjectKind, search: string, signal: AbortSignal): Promise<Found> {
  const query = new URLSearchParams({ limit: String(LISTED) });
  if (search !== '') query.set('q', search);
  type Rows = Readonly<Record<string, unknown>>[];
  const { data } = await request<{ items?: Rows; data?: Rows; next_cursor?: string | null }>(
    'GET',
    `${listPathOf(kind)}?${query.toString()}`,
    { signal },
  );
  const rows = data.items ?? data.data ?? [];
  return { items: rows.map((row) => named(kind, row)), more: typeof data.next_cursor === 'string', search };
}

/** The names of the objects of `kinds` by their ids, which no two objects share, as far as the first page
 * of each list has them. A list the caller may not read is not asked for, and one that cannot be read
 * names nothing: an id without a name is shown as it is. Another `round` reads them
 * again: what was written since can have made new objects. */
export function useObjectNames(kinds: readonly ObjectKind[], round = 0): ReadonlyMap<string, string> {
  const { can } = useMe();
  const wanted = kinds.filter((kind) => can(listNeeds(kind)));
  const { state, reload } = useLoad(
    async (signal) => {
      const lists = await Promise.all(wanted.map((kind) => readObjects(kind, '', signal).catch(() => NOTHING)));
      return lists.flatMap(({ items }) => items);
    },
    wanted.join(' '),
  );
  const read = useRef(round);
  useEffect(() => {
    if (read.current === round) return;
    read.current = round;
    reload();
  }, [round, reload]);
  return useMemo(
    () => new Map(state.status === 'ready' ? state.data.map(({ id, name }) => [id, name]) : []),
    [state],
  );
}

/** Whether a key is one for the input method that composes what is typed, and none for the field. Safari
 * says so of the key that ends it by its code alone. */
export const isComposing = ({ nativeEvent }: KeyboardEvent): boolean =>
  nativeEvent.isComposing || nativeEvent.keyCode === 229;

/** A provider of the gateway. */
export interface Provider {
  id: string;
  display_name: string;
  /** The address every customer of it calls, when there is one. */
  base_url: string | null;
  /** The other names the gateway takes for it. */
  aliases: readonly string[];
}

/** The providers of the gateway by their names, for a form that asks for one. There are none to choose from
 * until they are read, nor when they cannot be. */
export function useProviders(wanted: boolean): readonly Provider[] | undefined {
  const { state } = useLoad(async (signal) => {
    if (!wanted) return undefined;
    const { data } = await request<{ providers: Provider[] }>('GET', '/admin/v1/meta/providers', { signal });
    return data.providers.toSorted((one, other) => one.display_name.localeCompare(other.display_name));
  }, String(wanted));
  return state.status === 'ready' ? state.data : undefined;
}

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
 * before those it lists or, with `only`, are all there is, and the gateway is not asked. A provider is only
 * ever one of those. An id of theirs can be the start of another, so none is taken for chosen while it is typed.
 *
 * With `members` the team is for somebody to be added to, and those that take nobody are not listed. With
 * `byEmail` the email of who is no user yet is as good as an entry. */
export function ObjectPicker({
  kind,
  id,
  value,
  onChange,
  onChoose,
  known,
  members = false,
  byEmail = false,
  required,
  invalid,
  describedBy,
  placeholder,
}: {
  kind: ObjectKind | 'provider';
  id: string;
  value: string;
  onChange: (value: string) => void;
  onChoose?: ((id: string) => void) | undefined;
  known?: { items: readonly KnownObject[]; only: boolean } | undefined;
  members?: boolean;
  byEmail?: boolean;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
  placeholder?: string | undefined;
}) {
  const { t } = useTranslation();
  const { can } = useMe();
  const source = kind === 'provider' ? undefined : sourceOf(kind);
  const searched = source?.searched ?? false;
  const [open, setOpen] = useState(onChoose !== undefined);
  // The list is read when it is first opened, not with the form.
  const [opened, setOpened] = useState(open);
  const [failed, setFailed] = useState(false);
  // The entry the arrow keys are at, by its id: an answer can have others before it.
  const [marked, setMarked] = useState<string | undefined>(undefined);
  // Whether Enter waits for the answer to what was typed.
  const [entered, setEntered] = useState(false);
  const [chosen, setChosen] = useState<Named | undefined>(undefined);
  const [typing, setTyping] = useState(false);
  const list = useRef<HTMLUListElement>(null);
  const field = useRef<HTMLInputElement>(null);

  const held = typing ? undefined : chosen?.id === value ? chosen : known?.items.find(({ id: own }) => own === value);
  const whole = held !== undefined || WHOLE_ID.test(value);
  const names = useObjectNames(whole && held === undefined && kind !== 'provider' ? [kind] : []);
  const name = held?.name ?? names.get(value);
  // Of a secret that is pasted no more is searched for, here or by the gateway, than its start.
  const typed = whole ? '' : kind === 'key' ? keySearch(value) : withoutKeys(value.trim());
  const search = usePaused(searched ? typed : '', open);
  const asks = source !== undefined && known?.only !== true && can(source.needs) && !failed;
  const listed = asks || known !== undefined;
  const { state } = useLoad(
    async (signal) => {
      if (kind === 'provider' || !asks || !opened) return NOTHING;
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
  const all = [
    ...unlisted.map((item) => ({ ...item, detail: item.name === item.id ? '' : item.id, start: '', system: false })),
    ...found.items.filter((item) => !(members && item.system)),
  ];
  const items = all.filter((item) =>
    [item.name, item.detail, item.id, item.start, ...(item.also ?? [])].join('\n').toLowerCase().includes(wanted),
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
    setTyping(false);
    onChange(item.id);
    setOpen(false);
    setMarked(undefined);
  }

  /** The one entry that has what was typed for a name. */
  function meant(): Named | undefined {
    const same = typed === '' ? [] : items.filter((item) => [item.name, item.id, ...(item.also ?? [])].some((own) => own.toLowerCase() === wanted));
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
        placeholder={listed ? placeholder : undefined}
        value={name ?? value}
        onChange={(event) => {
          const text = event.target.value;
          const pasted = WHOLE_ID.test(text.trim());
          setTyping(!pasted);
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
                : items.length > 0
                  ? null
                  : byEmail && settled && isEmail(typed)
                    ? t('pickers.newUser')
                    : t(all.length === 0 && typed === '' ? 'pickers.empty' : 'pickers.none')}
          </p>
        </div>
      ) : null}
    </>
  );
}
