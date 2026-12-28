import type { Grant } from '../../api/client';
import { add, compare, subtract } from '../kit/decimal';
import { misfit, parseField, readAt, undeclared } from '../kit/settingDraft';
import type { SettingField } from '../kit/types';

/** When a key ends: after some days, after a day, at a moment only a document can say, or never. */
export type Expiry = 'never' | { days: number } | { date: string } | { at: string };

export type KeyOwner = { kind: 'me' } | { kind: 'user' | 'service_account'; id: string };

export const AMOUNTS = ['hard_limit', 'soft_limit'] as const;
export const RATES = ['rpm', 'tpm', 'tpd', 'max_concurrency'] as const;
export const LISTS = ['allowed_tags', 'default_tags', 'policies', 'allowed_prompts', 'allowed_search_tools'] as const;

export type Limits = Partial<Record<(typeof AMOUNTS)[number] | (typeof RATES)[number] | 'period', string>>;

/** A new key as the form holds it. Amounts, numbers and the lines of a list are as they were typed. */
export interface KeyDraft {
  name: string;
  team: string;
  owner: KeyOwner;
  scopes: readonly string[];
  models: 'all' | readonly string[];
  expiry: Expiry;
  limits: Limits;
  lists: Partial<Record<(typeof LISTS)[number], readonly string[]>>;
  project: string;
  /** What the form has no field for: it stays as the document has it. */
  rest: Readonly<Record<string, unknown>>;
}

export const NEW_KEY: KeyDraft = {
  name: '',
  team: '',
  owner: { kind: 'me' },
  scopes: ['inference'],
  models: 'all',
  expiry: { days: 90 },
  limits: {},
  lists: {},
  project: '',
  rest: {},
};

/** How long a key lasts when no day is chosen, in days. */
export const TERMS: readonly number[] = [30, 90];
/** The period of a budget that names none. */
export const PERIOD = 'month';

const DAY_MS = 86_400_000;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/i;
const WHOLE = /^\d+$/;

/** Every field of the body the form shows, by its path there. */
export const KEY_FIELDS: readonly SettingField[] = [
  { path: 'name', type: 'text', text: 'fields.name' },
  { path: 'team_id', type: 'text', text: 'fields.team_id' },
  { path: 'owner.user_id', type: 'text', text: 'create_key.owner' },
  { path: 'owner.service_account_id', type: 'text', text: 'create_key.owner' },
  { path: 'scopes', type: 'list', text: 'create_key.scopes' },
  { path: 'allowed_models', type: 'list', text: 'create_key.models' },
  { path: 'expires_at', type: 'text', text: 'create_key.expires' },
  { path: 'limit_policy.budget.period', type: 'text', text: 'create_key.limits.period' },
  ...AMOUNTS.map((name): SettingField => ({ path: `limit_policy.budget.${name}`, type: 'decimal', text: `create_key.limits.${name}` })),
  ...RATES.map((name): SettingField => ({ path: `limit_policy.rate.${name}`, type: 'number', text: `create_key.limits.${name}` })),
  ...LISTS.map((name): SettingField => ({ path: name, type: 'list', text: `fields.${name}` })),
  { path: 'project_id', type: 'text', text: 'fields.project_id' },
];

const COVERED = KEY_FIELDS.map(({ path }) => path);

const isDoc = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const filled = (lines: readonly string[]): string[] => lines.map((line) => line.trim()).filter((line) => line !== '');

const typed = (value: string | undefined): string => (value ?? '').trim();

const dayOf = (at: Date): string => at.toISOString().slice(0, 10);

/** The day `days` after the one that starts `day`, both in UTC. */
const after = (day: string, days: number): string => dayOf(new Date(Date.parse(`${day}T00:00:00Z`) + days * DAY_MS));

/** The last day a key works, in UTC; undefined for one without an end. */
export function lastDay(expiry: Expiry, today: Date): string | undefined {
  if (expiry === 'never') return undefined;
  if ('days' in expiry) return after(dayOf(today), expiry.days);
  return 'date' in expiry ? expiry.date : dayOf(new Date(expiry.at));
}

/** A key works through the whole of its last day: it ends as the next one starts. */
function endOf(expiry: Expiry, today: Date): string | undefined {
  if (expiry !== 'never' && 'at' in expiry) return expiry.at;
  const last = lastDay(expiry, today);
  return last === undefined || !DATE.test(last) ? undefined : `${after(last, 1)}T00:00:00Z`;
}

/** The object of what is set in `held`; undefined when nothing is. */
function setOnly(held: Readonly<Record<string, unknown>>): Record<string, unknown> | undefined {
  const entries = Object.entries(held).filter(([, value]) => value !== undefined);
  return entries.length === 0 ? undefined : Object.fromEntries(entries);
}

/** `doc` with what only `rest` has. */
function joined(doc: Readonly<Record<string, unknown>>, rest: Readonly<Record<string, unknown>>): Record<string, unknown> {
  const next: Record<string, unknown> = { ...doc };
  for (const [name, value] of Object.entries(rest)) {
    const held = next[name];
    next[name] = isDoc(held) && isDoc(value) ? joined(held, value) : value;
  }
  return next;
}

/** What of `doc` none of the form's fields is or is in. */
function beyond(doc: Readonly<Record<string, unknown>>, above = ''): Record<string, unknown> {
  const kept: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(doc)) {
    const path = `${above}${name}`;
    if (COVERED.includes(path)) continue;
    if (!COVERED.some((known) => known.startsWith(`${path}.`))) {
      kept[name] = value;
    } else if (isDoc(value)) {
      const below = beyond(value, `${path}.`);
      if (Object.keys(below).length > 0) kept[name] = below;
    }
  }
  return kept;
}

function ownerOf(owner: KeyOwner): Record<string, string> | undefined {
  switch (owner.kind) {
    case 'me':
      return undefined;
    case 'user':
      return { user_id: owner.id };
    case 'service_account':
      return { service_account_id: owner.id };
  }
}

/** The request that makes the key of `draft`: what was not chosen is not in it. */
export function keyBody(draft: KeyDraft, today: Date): Record<string, unknown> {
  const { limits } = draft;
  const amounts = setOnly(Object.fromEntries(AMOUNTS.map((name) => [name, typed(limits[name]) || undefined])));
  const rates = RATES.map((name) => [name, typed(limits[name]) === '' ? undefined : Number(limits[name])] as const);
  const list = (name: (typeof LISTS)[number]) => {
    const lines = filled(draft.lists[name] ?? []);
    return lines.length === 0 ? undefined : lines;
  };
  const body = setOnly({
    name: draft.name.trim(),
    team_id: draft.team,
    owner: ownerOf(draft.owner),
    scopes: draft.scopes,
    allowed_models: draft.models === 'all' ? undefined : filled(draft.models),
    expires_at: endOf(draft.expiry, today),
    limit_policy: setOnly({
      budget: amounts === undefined ? undefined : { ...amounts, period: limits.period ?? PERIOD },
      rate: setOnly(Object.fromEntries(rates)),
    }),
    ...Object.fromEntries(LISTS.map((name) => [name, list(name)])),
    project_id: draft.project || undefined,
  });
  return joined(body ?? {}, draft.rest);
}

/** What keeps the key of `draft` from being made: the path of each field, with the `create_key.wrong`
 * text that says why. */
export function problemsOf(draft: KeyDraft, today: Date): ReadonlyMap<string, string> {
  const wrong = new Map<string, string>();
  const { expiry, limits, owner } = draft;
  if (draft.name.trim() === '') wrong.set('name', 'name');
  if (draft.team === '') wrong.set('team_id', 'team');
  if (owner.kind !== 'me' && owner.id === '') wrong.set('owner', owner.kind);
  if (draft.scopes.length === 0) wrong.set('scopes', 'scopes');
  if (draft.models !== 'all' && filled(draft.models).length === 0) wrong.set('allowed_models', 'models');
  if (expiry !== 'never' && 'date' in expiry && (!DATE.test(expiry.date) || expiry.date < dayOf(today))) {
    wrong.set('expires_at', 'date');
  }
  const amount = (name: (typeof AMOUNTS)[number]): string | undefined => {
    const parsed = parseField({ path: name, type: 'decimal', text: '', optional: true }, limits[name] ?? '');
    const value = parsed.ok ? parsed.value : '-';
    if (value === undefined) return undefined;
    if (typeof value === 'string' && !value.startsWith('-')) return value;
    wrong.set(`limit_policy.budget.${name}`, 'amount');
    return undefined;
  };
  const [hard, soft] = [amount('hard_limit'), amount('soft_limit')];
  if (hard !== undefined && soft !== undefined && compare(soft, hard) > 0) {
    wrong.set('limit_policy.budget.soft_limit', 'soft_limit');
  }
  for (const name of RATES) {
    const text = typed(limits[name]);
    if (text !== '' && !(WHOLE.test(text) && Number.isSafeInteger(Number(text)))) {
      wrong.set(`limit_policy.rate.${name}`, 'whole');
    }
  }
  return wrong;
}

/** The first field of `body` the form cannot show the value of, and what it takes instead. */
export function misread(body: unknown): { path: string; expected: string } | undefined {
  const found = misfit(KEY_FIELDS, body, false);
  if (found !== undefined) return found;
  const [user, account] = [readAt(body, 'owner.user_id'), readAt(body, 'owner.service_account_id')];
  if (isDoc(readAt(body, 'owner')) && (typeof user === 'string') === (typeof account === 'string')) {
    return { path: 'owner', expected: 'owner' };
  }
  const end = readAt(body, 'expires_at');
  if (typeof end === 'string' && !(TIME.test(end) && !Number.isNaN(Date.parse(end)))) {
    return { path: 'expires_at', expected: 'time' };
  }
  return undefined;
}

function expiryOf(end: unknown, today: Date): Expiry {
  if (typeof end !== 'string') return 'never';
  const at = Date.parse(end);
  if (at % DAY_MS !== 0) return { at: end };
  const date = after(dayOf(new Date(at)), -1);
  const days = TERMS.find((term) => after(dayOf(today), term) === date);
  return days === undefined ? { date } : { days };
}

/** The form of a `body` that `misread` finds nothing wrong with, and the paths of what it has no field
 * for. */
export function draftOf(body: unknown, today: Date): { draft: KeyDraft; onlyInJson: readonly string[] } {
  const text = (path: string): string => {
    const value = readAt(body, path);
    return value === undefined || value === null ? '' : String(value);
  };
  const list = (path: string): readonly string[] => {
    const value = readAt(body, path);
    return Array.isArray(value) ? value.map(String) : [];
  };
  const [user, account, models] = [text('owner.user_id'), text('owner.service_account_id'), list('allowed_models')];
  const owner = readAt(body, 'owner');
  const limits: Limits = {};
  for (const name of [...AMOUNTS, 'period'] as const) {
    const value = text(`limit_policy.budget.${name}`);
    if (value !== '') limits[name] = value;
  }
  for (const name of RATES) {
    const value = text(`limit_policy.rate.${name}`);
    if (value !== '') limits[name] = value;
  }
  return {
    draft: {
      name: text('name'),
      team: text('team_id'),
      owner: !isDoc(owner)
        ? { kind: 'me' }
        : typeof owner['user_id'] === 'string'
          ? { kind: 'user', id: user }
          : { kind: 'service_account', id: account },
      scopes: list('scopes'),
      models: models.length === 0 ? 'all' : models,
      expiry: expiryOf(readAt(body, 'expires_at'), today),
      limits,
      lists: Object.fromEntries(LISTS.map((name) => [name, list(name)] as const).filter(([, lines]) => lines.length > 0)),
      project: text('project_id'),
      rest: isDoc(body) ? beyond(body) : {},
    },
    onlyInJson: undeclared(body, COVERED),
  };
}

/** What of a balance of a team is read here. */
export interface Balance {
  resource_kind: string | null;
  period: string;
  hard_limit: string | null;
  settled: string;
  reserved: string;
  adjustments: string;
}

export interface TeamBudget {
  used: string;
  limit: string;
  left: string;
  period: string;
}

/** The budget of the team as a whole with the least left, counted as the gateway counts it when it
 * decides on a call; undefined when it has none. */
export function teamBudget(balances: readonly Balance[]): TeamBudget | undefined {
  const budgets = balances.flatMap((of): TeamBudget[] => {
    if (of.resource_kind !== null || of.hard_limit === null) return [];
    const used = subtract(add(of.settled, of.reserved), of.adjustments);
    return [{ used, limit: of.hard_limit, left: subtract(of.hard_limit, used), period: of.period }];
  });
  return budgets.reduce<TeamBudget | undefined>(
    (least, one) => (least === undefined || compare(one.left, least.left) < 0 ? one : least),
    undefined,
  );
}

/** Whether the caller may own a key of `team`: the gateway asks for a role in the team, in its
 * organization or in the project of the key. */
export function mayOwn(grants: readonly Grant[], team: string, orgOfTeam: string | undefined, project: string): boolean {
  return grants.some(({ scope }) => {
    switch (scope.type) {
      case 'platform':
        return false;
      case 'org':
        return scope.id === orgOfTeam;
      case 'team':
        return scope.id === team;
      case 'project':
        return scope.id === project;
    }
  });
}
