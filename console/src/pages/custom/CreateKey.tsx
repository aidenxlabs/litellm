import { useEffect, useId, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';
import { Link, useBlocker, useLocation, useNavigate } from 'react-router-dom';

import { getUiConfig } from '../../api/client';
import type { Me } from '../../api/client';
import { ApiError, request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { ConfirmDialog } from '../../components/ConfirmDialog';
import { Icon } from '../../components/Icon';
import { JsonEditor } from '../../components/Json';
import { Meter } from '../../components/Meter';
import { Copy, Text } from '../../components/Text';
import { money } from '../kit/decimal';
import { Failure, Notice } from '../kit/Failure';
import { ObjectPicker, WHOLE_ID, useObjectNames } from '../kit/ObjectPicker';
import { SecretOnce } from '../kit/SecretOnce';
import { placeRefusals, same } from '../kit/settingDraft';
import { useLoad } from '../kit/useLoad';
import { KEY_PLACEHOLDER } from '../widgets/ClientConfig';
import {
  AMOUNTS,
  KEY_FIELDS,
  LISTS,
  NEW_KEY,
  PERIOD,
  RATES,
  TERMS,
  draftOf,
  keyBody,
  lastDay,
  mayOwn,
  misread,
  problemsOf,
  teamBudget,
} from './createKeyBody';
import type { Balance, KeyDraft, KeyOwner } from './createKeyBody';

/** The most one read of a list returns. */
const LISTED = 200;

/** The scope a key needs to call a model. */
const CALLS = 'inference';
const SCOPES = [CALLS, 'mcp'];
const MORE_SCOPES = ['admin:read', 'admin:write', 'guardrails:apply', 'guardrails:review', 'workflows:write'];

const PERIODS = ['day', 'week', 'month', 'total'];

/** The parts of the form that are folded away, and the fields in each. */
const FOLDS = {
  limits: (path: string) => path.startsWith('limit_policy.'),
  tags: (path: string) => path === 'project_id' || (LISTS as readonly string[]).includes(path),
};
type Folds = Readonly<Record<keyof typeof FOLDS, boolean>>;

/** The fields whose wrong value a document could not say: it would leave them out, or mean something else. */
const unsayable = (path: string): boolean =>
  path === 'allowed_models' || path === 'expires_at' || FOLDS.limits(path);

const read = async <T,>(path: string, signal: AbortSignal): Promise<T> => (await request<T>('GET', path, { signal })).data;

const readAll = async <T,>(path: string, signal: AbortSignal): Promise<readonly T[]> =>
  (await read<{ items: T[] }>(`${path}${path.includes('?') ? '&' : '?'}limit=${String(LISTED)}`, signal)).items;

/** Asks before the reader leaves the page while `active`, by a link, by the buttons of the browser or by
 * closing the tab. The way to sign in is never held up. `release` lets the next step through. */
function useLeaveGuard(active: boolean) {
  const released = useRef(false);
  const blocker = useBlocker(
    ({ currentLocation, nextLocation }) =>
      active &&
      !released.current &&
      nextLocation.pathname !== '/login' &&
      `${nextLocation.pathname}${nextLocation.search}` !== `${currentLocation.pathname}${currentLocation.search}`,
  );
  useEffect(() => {
    if (!active) return undefined;
    const ask = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener('beforeunload', ask);
    return () => window.removeEventListener('beforeunload', ask);
  }, [active]);
  return {
    blocker,
    release: () => {
      released.current = true;
    },
  };
}

/** A key that was made: its secret, this once, and a first request to try it with. The request has a
 * placeholder where the secret goes. */
function KeyMade({ secret, callsModels, onDone }: { secret: string; callsModels: boolean; onDone: () => void }) {
  const { t } = useTranslation();
  const { state } = useLoad(async (signal) => (await getUiConfig(signal)).data.data_plane_base_url, 'gateway');
  // A gateway that names no address of its own is where the console is.
  const base = state.status === 'ready' ? state.data.replace(/\/+$/, '') || window.location.origin : undefined;
  const command = `curl ${base ?? ''}/v1/models \\\n  -H "Authorization: Bearer ${KEY_PLACEHOLDER}"`;
  return (
    <SecretOnce secret={secret} onDismiss={onDone}>
      <Copy text={secret} label={t('create_key.copy_key')} />
      {base === undefined ? null : (
        <dl>
          <div>
            <dt>{t('create_key.gateway')}</dt>
            <dd>
              <Text>{base}</Text>
            </dd>
          </div>
        </dl>
      )}
      {base === undefined || !callsModels ? null : (
        <div>
          <h2>{t('create_key.try')}</h2>
          <p className="hint">{t('create_key.try_hint', { placeholder: KEY_PLACEHOLDER })}</p>
          <pre tabIndex={0}>{command}</pre>
          <Copy text={command} label={t('create_key.copy_try')} />
        </div>
      )}
    </SecretOnce>
  );
}

const scopeText = (scope: string, t: TFunction): string =>
  SCOPES.includes(scope) || MORE_SCOPES.includes(scope) ? t(`create_key.scope.${scope.replace(':', '_')}`) : scope;

/** `day` as it is read; undefined for what is none. */
const dayText = (day: string | undefined, language: string): string | undefined =>
  day === undefined || Number.isNaN(Date.parse(day))
    ? undefined
    : new Intl.DateTimeFormat(language, { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(day));

/** A control of the form with its label, its hint and what is wrong with it. */
function Field({
  id,
  label,
  hint,
  wrong,
  children,
}: {
  id: string;
  label: string;
  hint?: string | undefined;
  wrong?: string | undefined;
  children: (held: { id: string; 'aria-invalid': boolean; 'aria-describedby': string | undefined }) => ReactNode;
}) {
  const told = [hint === undefined ? '' : `${id}-hint`, wrong === undefined ? '' : `${id}-wrong`].filter(Boolean);
  return (
    <div>
      <label htmlFor={id}>{label}</label>
      {children({ id, 'aria-invalid': wrong !== undefined, 'aria-describedby': told.join(' ') || undefined })}
      {hint === undefined ? null : (
        <p id={`${id}-hint`} className="hint">
          {hint}
        </p>
      )}
      <Wrong id={id} text={wrong} />
    </div>
  );
}

function Wrong({ id, text }: { id: string; text: string | undefined }) {
  return text === undefined ? null : (
    <p id={`${id}-wrong`} role="alert">
      <Text>{text}</Text>
    </p>
  );
}

/** A choice of several, each a check box. */
function Checks({
  options,
  chosen,
  label,
  onChange,
}: {
  options: readonly string[];
  chosen: readonly string[];
  label: (option: string) => string;
  onChange: (chosen: readonly string[]) => void;
}) {
  return (
    <ul className="choices">
      {options.map((option) => (
        <li key={option}>
          <label>
            <input
              type="checkbox"
              checked={chosen.includes(option)}
              onChange={(event) =>
                onChange(event.target.checked ? [...chosen, option] : chosen.filter((other) => other !== option))
              }
            />
            <Text>{label(option)}</Text>
          </label>
        </li>
      ))}
    </ul>
  );
}

/** A part of the form that is folded away, with what is in it beside its title. */
function Fold({
  title,
  told,
  open,
  onOpen,
  children,
}: {
  title: string;
  told: string;
  open: boolean;
  onOpen: (open: boolean) => void;
  children: ReactNode;
}) {
  return (
    <details open={open} onToggle={(event) => onOpen(event.currentTarget.open)}>
      <summary>
        <span>{title}</span>
        <span className="hint">
          <Text>{told}</Text>
        </span>
        <Icon name="chevron" />
      </summary>
      <div className="fold">{children}</div>
    </details>
  );
}

/** Whether the caller can be the owner of a key of `team`; the `create_key.owner` text that says why not.
 * What is not known is left to the gateway. */
function refusedToMe(me: Me, draft: KeyDraft, team: { known: boolean; org: string | undefined }): string | undefined {
  if (me.user_id === null) return 'nobody';
  if (!WHOLE_ID.test(draft.team) || !team.known) return undefined;
  if (mayOwn(me.grants, draft.team, team.org, draft.project)) return undefined;
  const unsure = team.org === undefined && me.grants.some(({ scope }) => scope.type === 'org');
  return unsure ? undefined : 'not_a_member';
}

interface Member {
  user_id: string;
  project_id: string | null;
}

interface ServiceAccount {
  id: string;
  name: string;
  team_id: string;
  status: string;
}

/** Who can own the key besides the caller: the members of the team, or its service accounts. */
function OwnerPicker({
  id,
  kind,
  draft,
  value,
  onChange,
  wrong,
}: {
  id: string;
  kind: 'user' | 'service_account';
  draft: KeyDraft;
  value: string;
  onChange: (id: string) => void;
  wrong: string | undefined;
}) {
  const { t } = useTranslation();
  const names = useObjectNames(kind === 'user' ? ['user'] : []);
  const { team, project } = draft;
  const whole = WHOLE_ID.test(team);
  const { state, reload } = useLoad(
    async (signal): Promise<readonly { id: string; name: string | undefined }[]> => {
      if (!whole) return [];
      if (kind === 'service_account') {
        const accounts = await readAll<ServiceAccount>('/admin/v1/service-accounts', signal);
        return accounts.filter((account) => account.team_id === team && account.status === 'active');
      }
      const members = await readAll<Member>(`/admin/v1/teams/${team}/members`, signal);
      const able = members.filter((member) => member.project_id === null || member.project_id === project);
      return [...new Set(able.map((member) => member.user_id))].map((user) => ({ id: user, name: undefined }));
    },
    `${kind} ${team} ${project}`,
  );
  if (!whole) {
    return (
      <>
        <p className="hint">{t('create_key.owner.team_first')}</p>
        <Wrong id={id} text={wrong} />
      </>
    );
  }
  const offered = state.status === 'ready' ? state.data : [];
  // What a document named is shown, whether it is offered or not.
  const options = value === '' || offered.some((one) => one.id === value) ? offered : [...offered, { id: value, name: undefined }];
  return (
    <>
      <Field
        id={id}
        label={t(kind === 'user' ? 'create_key.member' : 'create_key.account')}
        hint={state.status === 'ready' && offered.length === 0 ? t(`create_key.owner.no_${kind}`) : undefined}
        wrong={wrong}
      >
        {(held) => (
          <select {...held} required value={value} onChange={(event) => onChange(event.target.value)}>
            <option value="">{t(state.status === 'loading' ? 'shell.loading' : 'kit.chooseOne')}</option>
            {options.map((one) => (
              <option key={one.id} value={one.id}>
                {one.name ?? names.get(one.id) ?? one.id}
              </option>
            ))}
          </select>
        )}
      </Field>
      {state.status === 'error' ? <Failure error={state.error} onRetry={reload} /> : null}
    </>
  );
}

/** The models of a key that may not call all of its team: a choice of the model groups, or their names
 * from whoever may not read those. */
interface Project {
  id: string;
  name: string;
  team_id: string;
}

/** The projects of the chosen team, for whoever may list projects; plain input otherwise. */
function ProjectPicker({
  id,
  team,
  value,
  onChange,
  invalid,
  describedBy,
}: {
  id: string;
  team: string;
  value: string;
  onChange: (project: string) => void;
  invalid: boolean;
  describedBy: string | undefined;
}) {
  const { can } = useMe();
  const whole = WHOLE_ID.test(team);
  const listed = can('projects:read');
  const { state } = useLoad(
    async (signal) =>
      whole && listed
        ? (await readAll<Project>('/admin/v1/projects', signal)).filter((project) => project.team_id === team)
        : [],
    `projects ${team}`,
  );
  const known = !listed ? undefined : { items: whole && state.status === 'ready' ? state.data : [], only: true };
  return (
    <ObjectPicker
      kind="project"
      id={id}
      value={value}
      onChange={onChange}
      known={known}
      required={false}
      invalid={invalid}
      describedBy={describedBy}
    />
  );
}
function ModelNames({ id, chosen, onChange, wrong }: {
  id: string;
  chosen: readonly string[];
  onChange: (models: readonly string[]) => void;
  wrong: string | undefined;
}) {
  const { t } = useTranslation();
  const { can } = useMe();
  const listed = can('models:read');
  const { state, reload } = useLoad(
    async (signal) => (listed ? (await readAll<{ name: string }>('/admin/v1/model-groups', signal)).map(({ name }) => name) : []),
    'model-groups',
  );
  if (!listed) {
    return (
      <Field id={id} label={t('create_key.models.names')} hint={t('create_key.models.names_hint')} wrong={wrong}>
        {(held) => (
          <textarea
            {...held}
            className="lines"
            value={chosen.join('\n')}
            onChange={(event) => onChange(event.target.value.split('\n'))}
          />
        )}
      </Field>
    );
  }
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
  const options = [...new Set([...state.data, ...chosen])];
  return (
    <fieldset id={id} tabIndex={-1} aria-describedby={wrong === undefined ? undefined : `${id}-wrong`}>
      <legend>{t('create_key.models.names')}</legend>
      {options.length === 0 ? <p className="hint">{t('create_key.models.none')}</p> : null}
      <Checks options={options} chosen={chosen} label={(name) => name} onChange={onChange} />
      <Wrong id={id} text={wrong} />
    </fieldset>
  );
}

/** What is known of the chosen team: which organization it is of, its name and what is left of its budget.
 * What cannot be read is not said. */
function useTeam(team: string) {
  const { can } = useMe();
  const whole = WHOLE_ID.test(team);
  const { state: details } = useLoad(
    async (signal) =>
      whole && can('teams:read') ? read<{ name: string; org_id: string }>(`/admin/v1/teams/${team}`, signal) : undefined,
    team,
  );
  const { state: balances } = useLoad(
    async (signal) =>
      whole && can('limits:read')
        ? readAll<Balance>(`/admin/v1/budget-balances?scope_type=team&scope_id=${team}`, signal)
        : [],
    team,
  );
  const held = details.status === 'ready' ? details.data : undefined;
  return {
    known: details.status !== 'loading',
    org: held?.org_id,
    name: held?.name ?? (whole ? team : undefined),
    budget: balances.status === 'ready' ? teamBudget(balances.data) : undefined,
  };
}

/** The fields of a new key. `wrong` says what is wrong with them, by their path in the request. */
function KeyForm({
  id,
  owner,
  draft,
  teams,
  mine,
  today,
  wrong,
  folds,
  onFold,
  onChange: change,
}: {
  id: string;
  owner: 'choose' | 'me';
  draft: KeyDraft;
  /** The teams to choose from, for a caller who may not read the list of all of them. */
  teams: readonly string[] | undefined;
  /** Why the caller cannot be the owner, if so. */
  mine: string | undefined;
  today: Date;
  wrong: ReadonlyMap<string, string>;
  folds: Folds;
  onFold: (name: keyof Folds, open: boolean) => void;
  onChange: (part: Partial<KeyDraft>) => void;
}) {
  const { t, i18n } = useTranslation();
  const { can } = useMe();
  const { expiry, limits, lists } = draft;
  const last = lastDay(expiry, today);
  const ends = dayText(last, i18n.language);
  const term = expiry === 'never' ? 'never' : 'days' in expiry ? String(expiry.days) : 'date' in expiry ? 'date' : 'at';
  const scopeName = (scope: string) => scopeText(scope, t);
  const setLimits = [...AMOUNTS, ...RATES].filter((name) => (limits[name] ?? '').trim() !== '');
  const setLists = LISTS.filter((name) => (lists[name] ?? []).some((line) => line.trim() !== ''));
  const setTags = [...setLists.map((name) => t(`fields.${name}`)), ...(draft.project === '' ? [] : [t('fields.project_id')])];
  const ownerRadio = (kind: KeyOwner['kind'], hint: string | undefined, disabled = false) => (
    <label className="radio">
      <input
        type="radio"
        name={`${id}-owner`}
        checked={draft.owner.kind === kind && !disabled}
        disabled={disabled}
        aria-describedby={hint === undefined ? undefined : `${id}-owner-${kind}`}
        onChange={() => change({ owner: kind === 'me' ? { kind } : { kind, id: '' } })}
      />
      <span>
        {t(`create_key.owner.${kind}`)}
      </span>
    </label>
  );
  const ownerHint = (kind: KeyOwner['kind'], hint: string | undefined) =>
    hint === undefined ? null : (
      <p id={`${id}-owner-${kind}`} className="hint">
        {hint}
      </p>
    );
  const picker = (kind: 'user' | 'service_account') =>
    draft.owner.kind !== kind ? null : (
      <OwnerPicker
        id={`${id}-owner`}
        kind={kind}
        draft={draft}
        value={draft.owner.id}
        onChange={(chosen) => change({ owner: { kind, id: chosen } })}
        wrong={wrong.get('owner')}
      />
    );
  const myHint = mine === undefined ? undefined : t(`create_key.owner.${mine}`);

  return (
    <>
      <Field id={`${id}-name`} label={t('fields.name')} hint={t('create_key.name_hint')} wrong={wrong.get('name')}>
        {(held) => (
          <input
            {...held}
            type="text"
            autoComplete="off"
            required
            value={draft.name}
            onChange={(event) => change({ name: event.target.value })}
          />
        )}
      </Field>
      <Field
        id={`${id}-team_id`}
        label={t('fields.team_id')}
        hint={teams === undefined ? t('create_key.team_hint') : undefined}
        wrong={wrong.get('team_id')}
      >
        {(held) =>
          teams === undefined || teams.length === 0 ? (
            <ObjectPicker
              kind="team"
              id={held.id}
              value={draft.team}
              onChange={(value) => change({ team: value })}
              required
              invalid={held['aria-invalid']}
              describedBy={held['aria-describedby']}
            />
          ) : (
            <select {...held} required value={draft.team} onChange={(event) => change({ team: event.target.value })}>
              {draft.team === '' ? <option value="">{t('kit.chooseOne')}</option> : null}
              {[...new Set([...teams, draft.team])]
                .filter((one) => one !== '')
                .map((one) => (
                  <option key={one} value={one}>
                    {one}
                  </option>
                ))}
            </select>
          )
        }
      </Field>
      {owner === 'me' ? null : (
        <fieldset
          id={draft.owner.kind === 'me' ? `${id}-owner` : undefined}
          tabIndex={-1}
          aria-describedby={draft.owner.kind === 'me' && wrong.has('owner') ? `${id}-owner-wrong` : undefined}
        >
          <legend>{t('create_key.owner')}</legend>
          {ownerRadio('me', myHint, mine !== undefined)}
          {ownerHint('me', myHint)}
          {can('memberships:read') || draft.owner.kind === 'user' ? ownerRadio('user', undefined) : null}
          {picker('user')}
          {can('service_accounts:read') || draft.owner.kind === 'service_account' ? (
            <>
              {ownerRadio('service_account', t('create_key.owner.program'))}
              {ownerHint('service_account', t('create_key.owner.program'))}
            </>
          ) : null}
          {picker('service_account')}
          {draft.owner.kind === 'me' ? <Wrong id={`${id}-owner`} text={wrong.get('owner')} /> : null}
        </fieldset>
      )}
      <fieldset
        id={`${id}-scopes`}
        tabIndex={-1}
        aria-describedby={wrong.has('scopes') ? `${id}-scopes-wrong` : undefined}
      >
        <legend>{t('create_key.scopes')}</legend>
        <Checks options={SCOPES} chosen={draft.scopes} label={scopeName} onChange={(scopes) => change({ scopes })} />
        <Wrong id={`${id}-scopes`} text={wrong.get('scopes')} />
        <details>
          <summary>
            <span>{t('create_key.scopes.more')}</span>
            <span className="hint">{t('create_key.scopes.more_hint')}</span>
            <Icon name="chevron" />
          </summary>
          <div className="fold">
            <Checks
              options={[...new Set([...MORE_SCOPES, ...draft.scopes])].filter((scope) => !SCOPES.includes(scope))}
              chosen={draft.scopes}
              label={scopeName}
              onChange={(scopes) => change({ scopes })}
            />
          </div>
        </details>
      </fieldset>
      <Field id={`${id}-models`} label={t('create_key.models')}>
        {(held) => (
          <select
            {...held}
            value={draft.models === 'all' ? 'all' : 'choose'}
            onChange={(event) => change({ models: event.target.value === 'all' ? 'all' : [] })}
          >
            <option value="all">{t('create_key.models.all')}</option>
            <option value="choose">{t('create_key.models.choose')}</option>
          </select>
        )}
      </Field>
      {draft.models === 'all' ? null : (
        <ModelNames
          id={`${id}-allowed_models`}
          chosen={draft.models}
          onChange={(models) => change({ models })}
          wrong={wrong.get('allowed_models')}
        />
      )}
      <div className="pair">
        <Field
          id={`${id}-expires`}
          label={t('create_key.expires')}
          hint={
            expiry === 'never'
              ? t('create_key.no_end_hint')
              : ends === undefined
                ? undefined
                : t('create_key.last_day_hint', { day: ends })
          }
        >
          {(held) => (
            <select
              {...held}
              value={term}
              onChange={({ target: { value } }) =>
                change({
                  expiry: value === 'never' ? 'never' : value === 'date' ? { date: last ?? '' } : { days: Number(value) },
                })
              }
            >
              {TERMS.map((days) => (
                <option key={days} value={String(days)}>
                  {t('create_key.expires.days', { n: days })}
                </option>
              ))}
              <option value="never">{t('create_key.expires.never')}</option>
              <option value="date">{t('create_key.expires.date')}</option>
              {term === 'at' ? <option value="at">{t('create_key.expires.at')}</option> : null}
            </select>
          )}
        </Field>
        {term !== 'date' ? null : (
          <Field id={`${id}-expires_at`} label={t('create_key.last_day')} wrong={wrong.get('expires_at')}>
            {(held) => (
              <input
                {...held}
                type="date"
                required
                min={today.toISOString().slice(0, 10)}
                value={last ?? ''}
                onChange={(event) => change({ expiry: { date: event.target.value } })}
              />
            )}
          </Field>
        )}
      </div>
      <Fold
        title={t('create_key.limits')}
        told={
          setLimits.length === 0
            ? t('create_key.limits.none')
            : setLimits.map((name) => `${t(`create_key.limits.${name}`)} ${limits[name] ?? ''}`).join(', ')
        }
        open={folds.limits}
        onOpen={(open) => onFold('limits', open)}
      >
        {AMOUNTS.map((name) => (
          <Field
            key={name}
            id={`${id}-limit_policy.budget.${name}`}
            label={t(`create_key.limits.${name}`)}
            hint={t(`create_key.limits.${name}_hint`)}
            wrong={wrong.get(`limit_policy.budget.${name}`)}
          >
            {(held) => (
              <input
                {...held}
                type="text"
                inputMode="decimal"
                autoComplete="off"
                value={limits[name] ?? ''}
                onChange={(event) => change({ limits: { ...limits, [name]: event.target.value } })}
              />
            )}
          </Field>
        ))}
        <Field
          id={`${id}-limit_policy.budget.period`}
          label={t('create_key.limits.period')}
          wrong={wrong.get('limit_policy.budget.period')}
        >
          {(held) => (
            <select
              {...held}
              value={limits.period ?? PERIOD}
              onChange={(event) => change({ limits: { ...limits, period: event.target.value } })}
            >
              {[...new Set([...PERIODS, limits.period ?? PERIOD])].map((period) => (
                <option key={period} value={period}>
                  {PERIODS.includes(period) ? t(`options.period.${period}`) : period}
                </option>
              ))}
            </select>
          )}
        </Field>
        {RATES.map((name) => (
          <Field
            key={name}
            id={`${id}-limit_policy.rate.${name}`}
            label={t(`create_key.limits.${name}`)}
            wrong={wrong.get(`limit_policy.rate.${name}`)}
          >
            {(held) => (
              <input
                {...held}
                type="text"
                inputMode="numeric"
                autoComplete="off"
                value={limits[name] ?? ''}
                onChange={(event) => change({ limits: { ...limits, [name]: event.target.value } })}
              />
            )}
          </Field>
        ))}
      </Fold>
      <Fold
        title={t('create_key.tags')}
        told={setTags.length === 0 ? t('create_key.tags.none') : setTags.join(', ')}
        open={folds.tags}
        onOpen={(open) => onFold('tags', open)}
      >
        {LISTS.map((name) => (
          <Field key={name} id={`${id}-${name}`} label={t(`fields.${name}`)} hint={t('kit.onePerLine')} wrong={wrong.get(name)}>
            {(held) => (
              <textarea
                {...held}
                className="lines"
                value={(lists[name] ?? []).join('\n')}
                onChange={(event) =>
                  change({ lists: { ...lists, [name]: event.target.value === '' ? [] : event.target.value.split('\n') } })
                }
              />
            )}
          </Field>
        ))}
        <Field id={`${id}-project_id`} label={t('fields.project_id')} wrong={wrong.get('project_id')}>
          {(held) => (
            <ProjectPicker
              id={held.id}
              team={draft.team}
              value={draft.project}
              onChange={(project) => change({ project })}
              invalid={held['aria-invalid']}
              describedBy={held['aria-describedby']}
            />
          )}
        </Field>
      </Fold>
    </>
  );
}

/** What the key of `draft` will be, in words, and what is left of the budget of its team. */
function KeyCard({
  draft,
  team,
  mine,
  today,
}: {
  draft: KeyDraft;
  team: ReturnType<typeof useTeam>;
  mine: string | undefined;
  today: Date;
}) {
  const { t, i18n } = useTranslation();
  const names = useObjectNames(draft.owner.kind === 'user' ? ['user'] : []);
  const { owner: who } = draft;
  const others = draft.scopes.filter((scope) => scope !== CALLS);
  const whoName =
    who.kind === 'me'
      ? mine === undefined
        ? t('create_key.owner.me')
        : undefined
      : who.id === ''
        ? undefined
        : (names.get(who.id) ?? who.id);
  const ends = dayText(lastDay(draft.expiry, today), i18n.language);
  return (
    <aside aria-label={t('create_key.card')}>
      <h2>{t('create_key.card')}</h2>
      <dl>
        <div>
          <dt>{t('create_key.card.owner')}</dt>
          <dd>
            <Text>
              {team.name === undefined
                ? (whoName ?? t('create_key.card.unchosen'))
                : t('create_key.card.owner_in', { owner: whoName ?? t('create_key.card.unchosen'), team: team.name })}
            </Text>
          </dd>
        </div>
        <div>
          <dt>{t('create_key.card.can')}</dt>
          <dd>
            <Text>
              {!draft.scopes.includes(CALLS)
                ? t('create_key.card.no_models')
                : draft.models === 'all'
                  ? t('create_key.models.all')
                  : draft.models.filter((name) => name.trim() !== '').join(', ') || t('create_key.card.unchosen')}
            </Text>
            {others.map((scope) => (
              <p key={scope}>
                <Text>{scopeText(scope, t)}</Text>
              </p>
            ))}
          </dd>
        </div>
        <div>
          <dt>{t('create_key.card.until')}</dt>
          <dd>{draft.expiry === 'never' ? t('create_key.card.no_end') : (ends ?? t('create_key.card.unchosen'))}</dd>
        </div>
      </dl>
      {team.budget === undefined ? null : (
        <>
          <Meter used={team.budget.used} limit={team.budget.limit} label={t('create_key.card.budget')} />
          <p className="hint">
            {PERIODS.includes(team.budget.period)
              ? t(`create_key.card.left.${team.budget.period}`, { left: money(team.budget.left) })
              : null}
          </p>
        </>
      )}
      <p className="hint">{t('create_key.card.secret')}</p>
    </aside>
  );
}

/** The JSON object `text` is, or the text that says why it is none. */
function documentOf(text: string): { ok: true; value: Record<string, unknown> } | { ok: false; why: string } {
  try {
    const value: unknown = JSON.parse(text);
    return typeof value === 'object' && value !== null && !Array.isArray(value)
      ? { ok: true, value: value as Record<string, unknown> }
      : { ok: false, why: 'kit.wrongDocument' };
  } catch {
    return { ok: false, why: 'kit.invalidJson' };
  }
}

/** The key a document says; undefined when the form cannot show it. */
function readable(text: string, today: Date): KeyDraft | undefined {
  const doc = documentOf(text);
  return doc.ok && misread(doc.value) === undefined ? draftOf(doc.value, today).draft : undefined;
}

/** A draft being written as a document: its text, and the text the form made of it. */
interface Written {
  text: string;
  from: string;
}

/** The page where a key is made. On the page of one's own keys the owner is `me` and is not asked for. */
export function CreateKey({ owner }: { owner: 'choose' | 'me' }) {
  const { t } = useTranslation();
  const { me, can } = useMe();
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const id = useId();
  // The days that are shown are the ones that are sent, however long the page stays open.
  const [today] = useState(() => new Date());
  const teams = can('teams:read') ? undefined : (me?.teams ?? []);
  const [start] = useState<KeyDraft>(() => ({ ...NEW_KEY, team: teams?.length === 1 ? (teams[0] ?? '') : '' }));
  const [draft, setDraft] = useState(start);
  const [written, setWritten] = useState<Written | undefined>(undefined);
  const [unreadable, setUnreadable] = useState<string | undefined>(undefined);
  const [onlyInJson, setOnlyInJson] = useState<readonly string[]>([]);
  // Whether the reader tried to send the form or to leave it for the document: from then on it says what
  // is wrong.
  const [tried, setTried] = useState(false);
  const [folds, setFolds] = useState<Folds>({ limits: false, tags: false });
  const [failure, setFailure] = useState<{ error: unknown; body: Record<string, unknown> } | undefined>(undefined);
  const [made, setMade] = useState<{ id: string; secret: string; callsModels: boolean } | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  // Two clicks can come before the first is drawn.
  const sending = useRef(false);
  // A request that is sent again as it was keeps its key: the gateway answers it once.
  const last = useRef<{ key: string; body: string } | undefined>(undefined);
  // The field to point at. A new object each time: the same field can be pointed at again.
  const [pointed, setPointed] = useState<{ path: string } | undefined>(undefined);
  useEffect(() => {
    if (pointed !== undefined) document.getElementById(`${id}-${pointed.path}`)?.focus();
  }, [id, pointed]);

  // The card tells of the document while there is one, once it can be read.
  const shown = (written === undefined ? undefined : readable(written.text, today)) ?? draft;
  const team = useTeam(shown.team);
  const mine = me === undefined ? undefined : refusedToMe(me, shown, team);

  const issued = failure?.error instanceof ApiError && failure.error.code === 'secret_already_issued' ? failure.error : undefined;
  const unsaved = !same(draft, start) || (written !== undefined && written.text !== written.from);
  const { blocker, release } = useLeaveGuard(made !== undefined || (unsaved && issued === undefined));

  /** What is wrong with the form, by the path of the field. */
  function problems(): ReadonlyMap<string, string> {
    const found = new Map([...problemsOf(draft, today)].map(([path, why]) => [path, t(`create_key.wrong.${why}`)]));
    if (draft.team !== '' && !WHOLE_ID.test(draft.team)) found.set('team_id', t('create_key.wrong.team'));
    if (draft.project !== '' && !WHOLE_ID.test(draft.project)) found.set('project_id', t('create_key.wrong.project'));
    if (mine !== undefined && draft.owner.kind === 'me') {
      if (owner === 'choose') found.set('owner', t('create_key.wrong.owner'));
      else if (!found.has('team_id')) found.set('team_id', t(`create_key.owner.${mine}`));
    }
    return found;
  }

  const refusals = failure?.error instanceof ApiError ? failure.error.refusals : [];
  const placed = placeRefusals(refusals, written === undefined ? KEY_FIELDS : []);
  const wrong = new Map<string, string>(
    [...placed.beside].map(([path, reason]) => [path.startsWith('owner.') ? 'owner' : path, reason]),
  );
  if (tried) for (const [path, text] of problems()) wrong.set(path, text);

  /** Shows the first of the fields at `paths`, unfolding what it is in. */
  function point(paths: readonly string[]) {
    const order = ['name', 'team_id', 'owner', ...KEY_FIELDS.map(({ path }) => path)];
    const first = order.find((path) => paths.includes(path));
    if (first === undefined) return;
    setFolds((held) => ({
      limits: held.limits || paths.some(FOLDS.limits),
      tags: held.tags || paths.some(FOLDS.tags),
    }));
    setPointed({ path: first });
  }

  function change(part: Partial<KeyDraft>) {
    setFailure(undefined);
    setDraft((held) => {
      const next = { ...held, ...part };
      if (next.team === held.team) return next;
      // Whoever and whichever project was chosen is of the team that was chosen.
      return {
        ...next,
        ...(next.owner.kind === 'me' ? {} : { owner: { ...next.owner, id: '' } as KeyOwner }),
        ...('project' in part ? {} : { project: '' }),
      };
    });
  }

  /** The document that was written; undefined, and said why, when it is none. */
  function parsed(text: string): Record<string, unknown> | undefined {
    const doc = documentOf(text);
    setUnreadable(doc.ok ? undefined : t(doc.why));
    return doc.ok ? doc.value : undefined;
  }

  function showDocument() {
    const stuck = [...problems().keys()].filter(unsayable);
    if (stuck.length > 0) {
      setTried(true);
      point(stuck);
      return;
    }
    const text = JSON.stringify(keyBody(draft, today), null, 2);
    setFailure(undefined);
    setWritten({ text, from: text });
  }

  /** Why the form cannot show `doc`, and which part of it. */
  function judge(doc: unknown): { path: string; message: string } | undefined {
    if (typeof doc !== 'object' || doc === null || Array.isArray(doc)) return { path: '', message: t('kit.wrongDocument') };
    const found = misread(doc);
    if (found === undefined) return undefined;
    return { path: found.path, message: t('kit.wrongType', { path: found.path, expected: t(`kit.expected.${found.expected}`) }) };
  }

  function showForm() {
    if (written === undefined) return;
    const doc = parsed(written.text);
    if (doc === undefined) return;
    const found = judge(doc);
    if (found !== undefined) {
      setUnreadable(found.message);
      return;
    }
    const next = draftOf(doc, today);
    // The page of one's own keys has no field for an owner either.
    const hidden = owner === 'me' && next.draft.owner.kind !== 'me' ? ['owner'] : [];
    setFailure(undefined);
    setDraft(next.draft);
    setOnlyInJson([...next.onlyInJson, ...hidden]);
    setWritten(undefined);
  }

  async function send(body: Record<string, unknown>) {
    if (sending.current) return;
    sending.current = true;
    const text = JSON.stringify(body);
    if (last.current?.body !== text) last.current = { key: crypto.randomUUID(), body: text };
    setBusy(true);
    setFailure(undefined);
    try {
      const { data } = await request<{ key_id: string; secret: string }>('POST', '/admin/v1/keys', {
        body,
        idempotencyKey: last.current.key,
      });
      const scopes = body['scopes'];
      setMade({ id: data.key_id, secret: data.secret, callsModels: Array.isArray(scopes) && scopes.includes(CALLS) });
      setPointed({ path: 'title' });
    } catch (error) {
      setFailure({ error, body });
      if (error instanceof ApiError && written === undefined) {
        point([...placeRefusals(error.refusals, KEY_FIELDS).beside.keys()].map((path) => (path.startsWith('owner.') ? 'owner' : path)));
      }
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (written !== undefined) {
      const doc = parsed(written.text);
      if (doc !== undefined) void send(doc);
      return;
    }
    const found = problems();
    setTried(true);
    if (found.size > 0) point([...found.keys()]);
    else void send(keyBody(draft, today));
  }

  const leaving = (
    <ConfirmDialog
      open={blocker.state === 'blocked'}
      title={t('create_key.leave')}
      message={t(made === undefined ? 'create_key.leave.unsaved' : 'create_key.leave.secret')}
      confirmLabel={t('create_key.leave.confirm')}
      cancelLabel={t('create_key.leave.cancel')}
      onConfirm={() => blocker.proceed?.()}
      onCancel={() => blocker.reset?.()}
    />
  );
  const heading = (
    <h1 id={`${id}-title`} tabIndex={-1}>
      {t('create_key.title')}
    </h1>
  );

  if (made !== undefined) {
    return (
      <>
        <div className="page-title">{heading}</div>
        <div className="key-made">
          <KeyMade
            secret={made.secret}
            callsModels={made.callsModels}
            onDone={() => {
              release();
              void navigate({ search: new URLSearchParams({ open: made.id }).toString() }, { replace: true });
            }}
          />
        </div>
        {leaving}
      </>
    );
  }

  const editor = written === undefined ? null : (
    <div>
      <label htmlFor={`${id}-document`}>{t('kit.document')}</label>
      <JsonEditor
        id={`${id}-document`}
        tall
        value={written.text}
        onChange={(text) => {
          setFailure(undefined);
          setUnreadable(undefined);
          setWritten({ ...written, text });
        }}
        wrong={unreadable}
        judge={judge}
      />
    </div>
  );

  const issuedId = (issued?.details as { key_id?: unknown } | null | undefined)?.key_id;
  const refused = failure?.error instanceof ApiError && failure.error.status === 403 && failure.error.code === 'forbidden';
  const wider =
    failure?.error instanceof ApiError &&
    failure.error.status === 422 &&
    refusals.length === 0 &&
    failure.body['limit_policy'] !== undefined;
  const said = failure === undefined ? null : issued !== undefined ? (
    <Notice level="warning" role="alert">
      <p>{t('create_key.already')}</p>
      {typeof issuedId === 'string' ? (
        <Link to={{ search: new URLSearchParams({ open: issuedId }).toString() }}>{t('create_key.open')}</Link>
      ) : null}
    </Notice>
  ) : refused ? (
    <Notice level="error" role="alert">
      {t('create_key.refused')}
    </Notice>
  ) : placed.beside.size > 0 && placed.rest.length === 0 ? null : (
    <>
      <Failure error={failure.error} refusals={placed.rest} />
      {wider ? <p role="alert">{t('create_key.wider')}</p> : null}
    </>
  );

  return (
    <>
      <div className="page-title">
        <Link className="button icon-button" to={pathname} aria-label={t('create_key.back')}>
          <Icon name="arrowLeft" />
        </Link>
        {heading}
        <div className="title-actions">
          <div role="group" aria-label={t('kit.view')} className="segments">
            <button type="button" aria-pressed={written === undefined} onClick={showForm}>
              {t('kit.form')}
            </button>
            <button
              type="button"
              aria-pressed={written !== undefined}
              onClick={() => {
                if (written === undefined) showDocument();
              }}
            >
              {t('kit.json')}
            </button>
          </div>
        </div>
      </div>
      <div className="new-key">
        <form aria-label={t('create_key.title')} noValidate onSubmit={submit}>
          {said}
          {editor ?? (
            <KeyForm
              id={id}
              owner={owner}
              draft={draft}
              teams={teams}
              mine={mine}
              today={today}
              wrong={wrong}
              folds={folds}
              onFold={(name, open) => setFolds((held) => (held[name] === open ? held : { ...held, [name]: open }))}
              onChange={change}
            />
          )}
          {written !== undefined || onlyInJson.length === 0 ? null : (
            <p className="hint">
              <Text>{`${t('kit.onlyInJson')} ${onlyInJson.join(', ')}`}</Text>
            </p>
          )}
          <div className="form-foot">
            <button type="submit" className="primary" disabled={busy}>
              {t('actions.create')}
            </button>
            <Link className="button text" to={pathname}>
              {t('dialog.cancel')}
            </Link>
          </div>
        </form>
        <KeyCard draft={shown} team={team} mine={mine} today={today} />
      </div>
      {leaving}
    </>
  );
}
