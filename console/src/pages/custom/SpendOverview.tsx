import { useId, useState } from 'react';
import type { ReactNode } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router-dom';

import type { Me } from '../../api/client';
import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { BarChart } from '../../components/BarChart';
import { TableCaption, TableScroll } from '../../components/DataTable';
import { Icon } from '../../components/Icon';
import { Meter } from '../../components/Meter';
import { Text } from '../../components/Text';
import { pageOpens } from '../../routes';
import { TitleActions } from '../../shell/Layout';
import { compare, money, share } from '../kit/decimal';
import { Failure } from '../kit/Failure';
import { openAddress, sectionAddress } from '../kit/listAddress';
import { WHOLE_ID, useObjectNames } from '../kit/ObjectPicker';
import type { WindowSpec } from '../kit/types';
import { useLoad } from '../kit/useLoad';
import { defaultWindow, windowFault } from '../kit/window';
import type { WindowFault } from '../kit/window';
import { teamBudget } from './createKeyBody';
import type { Balance, TeamBudget } from './createKeyBody';
import {
  OTHER,
  byDay,
  daysOf,
  grantedTeams,
  listedId,
  perThousand,
  periodOf,
  restByDay,
  scopeChoice,
  sumOf,
  withRest,
} from './spendTotals';
import type { Period, PeriodKind, SpendRow, Total } from './spendTotals';

/** The most rows one read returns. */
const LISTED = 200;
/** How many reads are under way at most: the gateway counts what a caller asks for in a minute. */
const AT_ONCE = 4;
/** The most teams that are read one by one. */
const COMPARED = 20;
/** The days a reader may choose. */
const DATES: WindowSpec = { days: 31, maxDays: 31 };

const PERIODS = ['month', 'week', 'days30', 'dates'] as const;

/** Whose spend is shown. */
interface Scope {
  type: 'org' | 'team' | 'user';
  id: string;
}

type Split = 'team' | 'model' | 'provider' | 'member';

/** How the gateway groups the spend of one scope for a split; teams are scopes of their own. */
const GROUPS: Readonly<Record<Exclude<Split, 'team'>, string>> = {
  model: 'resource',
  provider: 'provider',
  member: 'user',
};

interface Place {
  id: string;
  name: string;
}

/** The key of all that is spent on something else than a model. */
const SERVICES = 'services';

const KEYS: Readonly<Record<Split, (row: SpendRow) => string>> = {
  team: (row) => row.scope_id,
  model: ({ resource_kind: kind, resource_id: id }) =>
    kind === null || id === null ? OTHER : kind === 'model_group' ? listedId(id) : SERVICES,
  provider: (row) => row.provider ?? OTHER,
  member: (row) => row.user_id ?? OTHER,
};

/** A limit in as few characters as it takes. */
const limitText = (amount: string): string => money(amount).replace(/\.00$/, '');

interface Page<T> {
  items: T[];
  next_cursor?: string | null;
}

/** Every row of the list at `path`: a sum of some of them would be none. */
export async function readAll<T>(path: string, query: Readonly<Record<string, string>>, signal: AbortSignal): Promise<T[]> {
  const rows: T[] = [];
  let more: Readonly<Record<string, string>> | undefined = {};
  while (more !== undefined) {
    const asked = new URLSearchParams({ ...query, limit: String(LISTED), ...more });
    const page: Page<T> = (await request<Page<T>>('GET', `${path}?${asked.toString()}`, { signal })).data;
    rows.push(...page.items);
    more = typeof page.next_cursor === 'string' ? { cursor: page.next_cursor } : undefined;
  }
  return rows;
}

/** `work` for each of `items`, a few at a time and in their order; none is begun after one has failed. */
async function forEach<T, R>(items: readonly T[], work: (item: T) => Promise<R>): Promise<R[]> {
  const done = new Map<number, R>();
  const waiting = [...items.entries()];
  const turn = async () => {
    for (let next = waiting.shift(); next !== undefined; next = waiting.shift()) {
      const [at, item] = next;
      try {
        done.set(at, await work(item));
      } catch (error) {
        waiting.length = 0;
        throw error;
      }
    }
  };
  await Promise.all(Array.from({ length: AT_ONCE }, turn));
  return [...done].sort(([a], [b]) => a - b).map(([, result]) => result);
}

const byName = (a: Place, b: Place): number => a.name.localeCompare(b.name);

const readOrgs = async (signal: AbortSignal): Promise<Place[]> =>
  (await readAll<Place>('/admin/v1/organizations', {}, signal)).sort(byName);

const readTeams = async (query: Readonly<Record<string, string>>, signal: AbortSignal): Promise<Place[]> =>
  (await readAll<Place>('/admin/v1/teams', query, signal)).sort(byName);

const readSpend = ({ type, id }: Scope, period: Period, group: string, signal: AbortSignal): Promise<SpendRow[]> =>
  readAll('/admin/v1/spend', { scope_type: type, scope_id: id, ...period, group_by: group }, signal);

const readBalances = ({ type, id }: Scope, signal: AbortSignal): Promise<Balance[]> =>
  readAll('/admin/v1/budget-balances', { scope_type: type, scope_id: id }, signal);

/** What one team of an organization spent, and the budget it has. */
interface TeamSpend extends Place {
  rows: readonly SpendRow[];
  budget: TeamBudget | undefined;
}

interface Spending {
  split: Split;
  teams: readonly TeamSpend[];
  /** The spend of the scope in the parts it is split into. */
  parts: readonly SpendRow[];
  /** The spend of the scope itself. */
  total: readonly SpendRow[];
  budgets: readonly Balance[];
}

/** A part of the whole in a table. */
interface Line extends Total {
  key: string;
  name: ReactNode;
  budget?: TeamBudget | undefined;
}

/** What each part of the scope spent, and in the end what the scope did. */
function SpendTable({
  caption,
  first,
  lines,
  whole,
  budgets,
}: {
  caption: string;
  /** What the parts are. */
  first: string;
  lines: readonly Line[];
  whole: Line;
  budgets: boolean;
}) {
  const { t, i18n } = useTranslation();
  const count = new Intl.NumberFormat(i18n.language);
  const cells = (line: Line) => (
    <>
      <td className="amount">{money(line.cost)}</td>
      <td className="amount">{share(line.cost, whole.cost)}</td>
      <td className="amount">{count.format(line.requests)}</td>
      {budgets ? (
        <td className="budget">
          {line.budget === undefined ? (
            '—'
          ) : (
            <Meter
              used={line.budget.used}
              limit={line.budget.limit}
              label={t('spend.budgetUsed')}
              text={t(`spend.budget.${line.budget.period}`, {
                share: share(line.budget.used, line.budget.limit),
                limit: limitText(line.budget.limit),
              })}
            />
          )}
        </td>
      ) : null}
    </>
  );
  return (
    <TableScroll label={caption}>
      <table className="spend-table">
        <TableCaption>{caption}</TableCaption>
        <thead>
          <tr>
            <th scope="col">{first}</th>
            <th scope="col" className="amount">
              {t('spend.spend')}
            </th>
            <th scope="col" className="amount">
              {t('spend.share')}
            </th>
            <th scope="col" className="amount">
              {t('spend.requests')}
            </th>
            {budgets ? <th scope="col">{t('spend.budgetUsed')}</th> : null}
          </tr>
        </thead>
        <tbody>
          {lines.map((line) => (
            <tr key={line.key}>
              <td>{line.name}</td>
              {cells(line)}
            </tr>
          ))}
        </tbody>
        <tfoot>
          <tr>
            <th scope="row">{whole.name}</th>
            {cells(whole)}
          </tr>
        </tfoot>
      </table>
    </TableScroll>
  );
}

/** The figures, the chart and the table of what `scope` spent in `period`. `teams` are those to compare. All
 * but `split` stays the same as long as it is shown. */
function SpendOf({
  scope,
  name,
  period,
  split: wanted,
  teams,
  budgeted,
  children,
}: {
  scope: Scope;
  /** What the scope is called in the table. */
  name: string;
  period: Period;
  split: Split;
  teams: readonly Place[];
  /** The period is the one a monthly budget is for. */
  budgeted: boolean;
  /** What stands in the place of the table. */
  children: ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const { me } = useMe();
  const names = useObjectNames(wanted === 'model' ? ['model_group'] : wanted === 'member' ? ['user'] : []);
  const { state, reload, rereading } = useLoad(async (signal): Promise<Spending> => {
    // For another split too: beside a newer total, older teams would leave a rest that no one spent.
    const compared = await forEach(teams, async (team): Promise<TeamSpend> => {
      const of: Scope = { type: 'team', id: team.id };
      const rows = await readSpend(of, period, GROUPS.provider, signal);
      return { ...team, rows, budget: teamBudget(await readBalances(of, signal)) };
    });
    const budgets = scope.type === 'user' ? [] : await readBalances(scope, signal);
    const own = wanted === 'model' || wanted === 'member' ? await readSpend(scope, period, GROUPS[wanted], signal) : [];
    // Last: what is spent while the parts are read is then in the total, never only in them.
    const total = await readSpend(scope, period, GROUPS.provider, signal);
    return {
      split: wanted,
      teams: compared,
      parts: wanted === 'team' ? compared.flatMap(({ rows }) => rows) : wanted === 'provider' ? total : own,
      total,
      budgets,
    };
  }, wanted);

  const refresh = (
    <TitleActions>
      <button type="button" className="text" disabled={rereading} onClick={reload}>
        <Icon name="refresh" />
        {t('actions.reload')}
      </button>
    </TitleActions>
  );
  if (state.status === 'loading') {
    return (
      <>
        {refresh}
        <p role="status" className="spend-wait">
          {t('shell.loading')}
        </p>
      </>
    );
  }
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;

  const { split, teams: compared, parts, total, budgets } = state.data;
  const whole = sumOf(total);
  const monthly = teamBudget(budgets.filter((one) => budgeted && one.period === 'month'));
  const days = daysOf(period);
  const people = split === 'team' || split === 'member';
  const teamNames = new Map(compared.map((team) => [team.id, team.name]));
  const nameOf = (key: string): string => {
    if (key === OTHER) return t(people ? 'spend.everyoneElse' : 'spend.everythingElse');
    if (key === SERVICES) return t('spend.services');
    return teamNames.get(key) ?? names.get(key) ?? key;
  };
  const { series } = byDay([...parts, ...restByDay(parts, total)], KEYS[split], days);
  const thousand = perThousand(whole.cost, whole.requests);
  const range = new Intl.DateTimeFormat(i18n.language, { day: 'numeric', month: 'long', timeZone: 'UTC' });
  const linked = pageOpens(me?.navigation, 'teams');

  const lines = (of: readonly Line[], rest: string): Line[] => {
    const left = withRest(of, whole);
    const sorted = [...of].sort((a, b) => compare(b.cost, a.cost) || nameOf(a.key).localeCompare(nameOf(b.key)));
    return left === undefined ? sorted : [...sorted, { ...left, key: OTHER, name: rest }];
  };
  const members = [...new Set(parts.map(KEYS.member))].filter((key) => key !== OTHER);

  return (
    <>
      {refresh}
      <dl className="figures">
        <div>
          <dt>{t('spend.spend')}</dt>
          <dd>
            <strong>{money(whole.cost)}</strong>
            {monthly === undefined ? null : (
              <>
                {' '}
                <span className="hint">{t('spend.budgeted', { limit: limitText(monthly.limit) })}</span>
              </>
            )}
          </dd>
        </div>
        <div>
          <dt>{t('spend.requests')}</dt>
          <dd>
            <strong>{new Intl.NumberFormat(i18n.language).format(whole.requests)}</strong>{' '}
            <span className="hint">{range.formatRange(new Date(days[0] ?? ''), new Date(days.at(-1) ?? ''))}</span>
          </dd>
        </div>
        <div>
          <dt>{t('spend.perThousand')}</dt>
          <dd>
            <strong>{thousand === undefined ? '—' : money(thousand)}</strong>
          </dd>
        </div>
      </dl>
      {series.length === 0 ? (
        <p className="spend-none">{t('spend.nothing')}</p>
      ) : (
        <BarChart
          days={days}
          series={series.map((one) => ({ ...one, name: nameOf(one.key) }))}
          label={t('spend.byDay')}
          format={money}
        />
      )}
      {teams.length === 0 ? null : (
        <SpendTable
          caption={t('spend.byTeam')}
          first={t('fields.team_id')}
          lines={lines(
            compared.map((team) => ({
              ...sumOf(team.rows),
              key: team.id,
              name: linked ? <Link to={`/teams${openAddress(team.id)}`}>{team.name}</Link> : <Text>{team.name}</Text>,
              budget: team.budget,
            })),
            t('spend.teamsNotListed'),
          )}
          whole={{ ...whole, key: scope.id, name, budget: teamBudget(budgets) }}
          budgets
        />
      )}
      {split !== 'member' ? null : (
        <SpendTable
          caption={t('spend.byMember')}
          first={t('roles.member')}
          lines={lines(
            members.map((key) => ({
              ...sumOf(parts.filter((row) => row.user_id === key)),
              key,
              name: <Text>{nameOf(key)}</Text>,
            })),
            t('spend.noMember'),
          )}
          whole={{ ...whole, key: scope.id, name: <Text>{name}</Text> }}
          budgets={false}
        />
      )}
      {children}
    </>
  );
}

/** A control of the overview with its label. */
function Choice({ label, children }: { label: string; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div>
      <label htmlFor={id}>{label}</label>
      {children(id)}
    </div>
  );
}

const splitsOf = (scope: Scope | undefined, compared: boolean): readonly Split[] => {
  if (scope?.type === 'team') return ['model', 'provider', 'member'];
  return compared ? ['team', 'model', 'provider'] : ['model', 'provider'];
};

const faultText = (fault: WindowFault, t: TFunction): string =>
  fault === 'long'
    ? t('kit.windowTooLong', { days: DATES.maxDays })
    : t(fault === 'order' ? 'kit.windowOrder' : 'kit.windowInvalid');

function Overview({ me }: { me: Me }) {
  const { t } = useTranslation();
  const reach = scopeChoice(me.grants);
  const { state: orgs } = useLoad(async (signal) => (reach === 'org' ? readOrgs(signal) : []), reach);
  const [org, setOrg] = useState<string | undefined>(undefined);
  const orgId = org ?? (orgs.status === 'ready' ? orgs.data[0]?.id : undefined);
  const { state: read } = useLoad(async (signal) => {
    const none: Place[] = [];
    if (reach === 'ids' || reach === 'me' || (reach === 'org' && orgId === undefined)) return { of: orgId, items: none, beside: none };
    const items = orgId === undefined ? none : await readTeams({ org_id: orgId }, signal);
    const own = grantedTeams(me.grants, items.map(({ id }) => id));
    const granted = own.length === 0 ? none : (await readTeams({}, signal)).filter(({ id }) => own.includes(id));
    return orgId === undefined ? { of: orgId, items: granted, beside: none } : { of: orgId, items, beside: granted };
  }, `${reach} ${orgId ?? ''}`);
  // Right after another organization is chosen, what was read is still of the one before.
  const teams = read.status === 'ready' && read.data.of !== orgId ? ({ status: 'loading' } as const) : read;

  const [team, setTeam] = useState('');
  const [typed, setTyped] = useState({ org: '', team: '' });
  const [kind, setKind] = useState<PeriodKind | 'dates'>('month');
  const [dates, setDates] = useState<Period>({ from: '', to: '' });
  const [wanted, setWanted] = useState<Split | undefined>(undefined);

  // Without a list to choose from, the reader says which by its id.
  const unlisted = reach === 'ids' || orgs.status === 'error' || teams.status === 'error';
  const listed = teams.status === 'ready' ? teams.data.items : [];
  // Those of a role of their own, in another organization than the one that is shown: they are no part of it.
  const offered = teams.status === 'ready' ? [...listed, ...teams.data.beside] : [];
  const chosen = team === '' && reach === 'teams' ? listed[0]?.id : team === '' ? undefined : team;
  const scopeNow = (): Scope | undefined => {
    if (reach === 'me') return { type: 'user', id: 'me' };
    if (unlisted) {
      if (WHOLE_ID.test(typed.team)) return { type: 'team', id: typed.team };
      return WHOLE_ID.test(typed.org) ? { type: 'org', id: typed.org } : undefined;
    }
    if (chosen !== undefined) return { type: 'team', id: chosen };
    return orgId === undefined || teams.status !== 'ready' ? undefined : { type: 'org', id: orgId };
  };
  const scope = scopeNow();
  const whole = reach === 'org' && !unlisted && scope?.type === 'org';
  const many = whole && listed.length > COMPARED;
  const splits = splitsOf(scope, whole && !many);
  const split = splits.find((one) => one === wanted) ?? splits[0] ?? 'model';
  const fault = kind === 'dates' ? windowFault(DATES, { from: dates.from, to: dates.to }) : undefined;
  const waiting = !unlisted && scope === undefined && (orgs.status === 'loading' || teams.status === 'loading');
  const period = fault === undefined ? periodOf(kind === 'dates' ? dates : kind, new Date()) : undefined;
  const compared = whole && !many ? listed : [];

  return (
    <div className="spend-overview">
      <TitleActions>
        <Link className="button text" to={sectionAddress('export_with_progress')}>
          <Icon name="download" />
          {t('actions.export')}
        </Link>
      </TitleActions>
      {reach === 'me' ? <h3>{t('spend.yours')}</h3> : null}
      <div className="spend-choices">
        {!unlisted && orgs.status === 'ready' && orgs.data.length > 1 ? (
          <Choice label={t('fields.org_id')}>
            {(id) => (
              <select
                id={id}
                value={orgId}
                onChange={(event) => {
                  setOrg(event.target.value);
                  setTeam('');
                }}
              >
                {orgs.data.map((one) => (
                  <option key={one.id} value={one.id}>
                    {one.name}
                  </option>
                ))}
              </select>
            )}
          </Choice>
        ) : null}
        {unlisted && reach !== 'teams' ? (
          <Choice label={t('spend.orgId')}>
            {(id) => (
              <input
                id={id}
                type="text"
                value={typed.org}
                onChange={(event) => setTyped({ ...typed, org: event.target.value.trim() })}
              />
            )}
          </Choice>
        ) : null}
        {unlisted ? (
          <Choice label={t('spend.teamId')}>
            {(id) => (
              <input
                id={id}
                type="text"
                value={typed.team}
                onChange={(event) => setTyped({ ...typed, team: event.target.value.trim() })}
              />
            )}
          </Choice>
        ) : reach === 'me' ? null : (
          <Choice label={t('fields.team_id')}>
            {(id) => (
              <select id={id} value={chosen ?? ''} onChange={(event) => setTeam(event.target.value)}>
                {reach === 'org' ? <option value="">{t('spend.allTeams')}</option> : null}
                {offered.map((one) => (
                  <option key={one.id} value={one.id}>
                    {one.name}
                  </option>
                ))}
              </select>
            )}
          </Choice>
        )}
        <Choice label={t('fields.period')}>
          {(id) => (
            <select
              id={id}
              value={kind}
              onChange={(event) => {
                const next = PERIODS.find((one) => one === event.target.value) ?? 'month';
                if (next === 'dates') {
                  const { from = '', to = '' } = defaultWindow(DATES);
                  setDates({ from, to });
                }
                setKind(next);
              }}
            >
              {PERIODS.map((one) => (
                <option key={one} value={one}>
                  {t(`spend.period.${one}`)}
                </option>
              ))}
            </select>
          )}
        </Choice>
        {kind === 'dates'
          ? (['from', 'to'] as const).map((end) => (
              <Choice key={end} label={t(`fields.${end}`)}>
                {(id) => (
                  <input
                    id={id}
                    type="date"
                    value={dates[end]}
                    onChange={(event) => setDates({ ...dates, [end]: event.target.value })}
                  />
                )}
              </Choice>
            ))
          : null}
        <Choice label={t('spend.splitBy')}>
          {(id) => (
            <select
              id={id}
              value={split}
              onChange={(event) => setWanted(splits.find((one) => one === event.target.value))}
            >
              {splits.map((one) => (
                <option key={one} value={one}>
                  {t(`spend.split.${one}`)}
                </option>
              ))}
            </select>
          )}
        </Choice>
      </div>
      {fault === undefined ? null : <p role="alert">{faultText(fault, t)}</p>}
      {waiting ? <p role="status">{t('shell.loading')}</p> : null}
      {scope === undefined && !waiting ? <p>{t(unlisted ? 'spend.nameScope' : 'spend.noPlace')}</p> : null}
      {scope === undefined || period === undefined ? null : (
        <SpendOf
          key={JSON.stringify([scope, period, compared.map(({ id }) => id)])}
          scope={scope}
          name={whole ? t('spend.allTeams') : (offered.find(({ id }) => id === scope.id)?.name ?? scope.id)}
          period={period}
          split={split}
          teams={compared}
          budgeted={kind === 'month'}
        >
          {many ? <p className="hint">{t('spend.manyTeams', { n: listed.length })}</p> : null}
        </SpendOf>
      )}
    </div>
  );
}

/** What is spent, by whom and on what, as far as the caller sees it. */
export function SpendOverview() {
  const { me } = useMe();
  return me === undefined ? null : <Overview me={me} />;
}
