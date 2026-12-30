import { useEffect, useId, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { JsonEditor } from '../../components/Json';
import { compare } from './decimal';
import { ObjectPicker, WHOLE_ID } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';

type Doc = Readonly<Record<string, unknown>>;

const COUNTS = ['rpm', 'tpm', 'tpd', 'max_concurrency', 'enqueued_tokens'] as const;
const AMOUNTS = ['hard_limit', 'soft_limit'] as const;
const PERIODS = ['day', 'week', 'month', 'total'];
const BASES = ['total', 'input', 'output'];
const ENFORCED = ['always', 'on_upstream_pressure'];
/** The units of a routing budget's period, as they are written behind their number. */
const UNITS = ['s', 'm', 'h', 'd', 'mo'];

/** What can have limits of its own (`ResourceKind`). The gateway lists some of them; of the others an id is typed. */
const RESOURCES: Readonly<Record<string, ObjectKind | undefined>> = {
  model_group: 'model_group',
  mcp_server: 'mcp_server',
  mcp_tool: undefined,
  search_tool: 'search_tool',
  vector_store: 'vector_store',
  guardrail: 'guardrail',
  agent: 'agent',
  passthrough: undefined,
  container: undefined,
  sandbox_profile: undefined,
};

/** The limits of the whole or of one resource, each as it is typed. */
interface Limits {
  amounts: Readonly<Record<(typeof AMOUNTS)[number], string>>;
  counts: Readonly<Record<(typeof COUNTS)[number], string>>;
  period: string;
  basis: string;
  enforce: string;
  cached: boolean;
  /** What the form has no field for, which stays. */
  budgetRest: Doc;
  rateRest: Doc;
}

interface Row {
  /** Tells the rows apart while they are filled in. */
  key: number;
  kind: string;
  id: string;
  limits: Limits;
}

interface Draft {
  whole: Limits;
  rows: readonly Row[];
  routing: { amount: string; count: string; unit: string };
  rest: Doc;
}

const NONE: Limits = {
  amounts: { hard_limit: '', soft_limit: '' },
  counts: { rpm: '', tpm: '', tpd: '', max_concurrency: '', enqueued_tokens: '' },
  period: 'month',
  basis: 'total',
  enforce: 'always',
  cached: false,
  budgetRest: {},
  rateRest: {},
};

/** What says of a policy that there is none. */
const REMOVED = 'null';

const isDoc = (value: unknown): value is Doc => typeof value === 'object' && value !== null && !Array.isArray(value);
const isSet = (value: unknown): boolean => value !== undefined && value !== null;

/** Thrown for a document that is no limit policy. */
class NotAPolicy extends Error {}

function docOf(value: unknown): Doc {
  if (!isSet(value)) return {};
  if (!isDoc(value)) throw new NotAPolicy();
  return value;
}

/** The text of a value that is an amount, a number or a word; '' for none. */
function textOf(value: unknown): string {
  if (!isSet(value)) return '';
  if (typeof value !== 'string' && typeof value !== 'number') throw new NotAPolicy();
  return String(value);
}

function without(doc: Doc, names: readonly string[]): Doc {
  return Object.fromEntries(Object.entries(doc).filter(([name]) => !names.includes(name)));
}

function limitsOf(budget: unknown, rate: unknown): Limits {
  const [money, rates] = [docOf(budget), docOf(rate)];
  const cached = rates['count_cache_read'] ?? false;
  if (typeof cached !== 'boolean') throw new NotAPolicy();
  return {
    amounts: { hard_limit: textOf(money['hard_limit']), soft_limit: textOf(money['soft_limit']) },
    counts: {
      rpm: textOf(rates['rpm']),
      tpm: textOf(rates['tpm']),
      tpd: textOf(rates['tpd']),
      max_concurrency: textOf(rates['max_concurrency']),
      enqueued_tokens: textOf(rates['enqueued_tokens']),
    },
    period: textOf(money['period']) || NONE.period,
    basis: textOf(rates['tpm_basis']) || NONE.basis,
    enforce: textOf(rates['enforce']) || NONE.enforce,
    cached,
    budgetRest: without(money, [...AMOUNTS, 'period']),
    rateRest: without(rates, [...COUNTS, 'tpm_basis', 'enforce', 'count_cache_read']),
  };
}

/** The limits by resource of a list of `[resource, limits]`, where a resource is its id by its kind. */
function pairsOf(value: unknown): ReadonlyMap<string, unknown> {
  if (!isSet(value)) return new Map();
  if (!Array.isArray(value)) throw new NotAPolicy();
  return new Map(
    value.map((pair: unknown) => {
      const [resource, limits] = Array.isArray(pair) ? (pair as unknown[]) : [];
      const [entry, more] = isDoc(resource) ? Object.entries(resource) : [];
      if (entry === undefined || more !== undefined || typeof entry[1] !== 'string') throw new NotAPolicy();
      return [`${entry[0]} ${entry[1]}`, limits];
    }),
  );
}

/** What the form shows of the policy `text`; undefined for what is none. */
function draftOf(text: string, ofTag: boolean): Draft | undefined {
  try {
    const doc = docOf(text.trim() === '' ? undefined : (JSON.parse(text) as unknown));
    const [budgets, rates] = [pairsOf(doc['resource_budgets']), pairsOf(doc['resource_rates'])];
    const routing = ofTag ? docOf(doc['routing_budget']) : {};
    const [, count = '1', unit = 'mo'] = /^(\d+)(s|m|h|d|mo)$/.exec(textOf(routing['period'])) ?? [];
    return {
      whole: limitsOf(doc['budget'], doc['rate']),
      rows: [...new Set([...budgets.keys(), ...rates.keys()])].map((resource, key) => {
        const [kind = '', id = ''] = resource.split(' ');
        return { key, kind, id, limits: limitsOf(budgets.get(resource), rates.get(resource)) };
      }),
      routing: { amount: textOf(routing['max_budget']), count, unit },
      rest: without(doc, ['budget', 'rate', 'resource_budgets', 'resource_rates', ...(ofTag ? ['routing_budget'] : [])]),
    };
  } catch (error) {
    if (error instanceof NotAPolicy || error instanceof SyntaxError) return undefined;
    throw error;
  }
}

const filled = (texts: Readonly<Record<string, string>>): [string, string][] =>
  Object.entries(texts)
    .map(([name, text]): [string, string] => [name, text.trim()])
    .filter(([, text]) => text !== '');

/** The object of `held`, or undefined for one that has nothing. */
const some = (held: Doc): Doc | undefined => (Object.keys(held).length === 0 ? undefined : held);

function budgetOf({ amounts, period, budgetRest }: Limits): Doc | undefined {
  const set = some({ ...budgetRest, ...Object.fromEntries(filled(amounts)) });
  return set === undefined ? undefined : { ...set, period };
}

function rateOf({ counts, basis, enforce, cached, rateRest }: Limits): Doc | undefined {
  const set = some({ ...rateRest, ...Object.fromEntries(filled(counts).map(([name, text]) => [name, Number(text)])) });
  if (set === undefined) return undefined;
  return {
    ...set,
    ...(basis === NONE.basis ? {} : { tpm_basis: basis }),
    ...(enforce === NONE.enforce ? {} : { enforce }),
    ...(cached ? { count_cache_read: true } : {}),
  };
}

/** The policy of `draft` as JSON; '' while it limits nothing: an empty one would take every limit away. */
function policyOf({ whole, rows, routing, rest }: Draft): string {
  const each = (of: (limits: Limits) => Doc | undefined) =>
    rows.flatMap(({ kind, id, limits }) => {
      const set = of(limits);
      return set === undefined ? [] : [[{ [kind]: id }, set]];
    });
  const [budget, rate, budgets, rates] = [budgetOf(whole), rateOf(whole), each(budgetOf), each(rateOf)];
  const policy = some({
    ...rest,
    ...(budget === undefined ? {} : { budget }),
    ...(rate === undefined ? {} : { rate }),
    ...(budgets.length === 0 ? {} : { resource_budgets: budgets }),
    ...(rates.length === 0 ? {} : { resource_rates: rates }),
    ...(routing.amount.trim() === ''
      ? {}
      : { routing_budget: { max_budget: routing.amount.trim(), period: `${routing.count}${routing.unit}` } }),
  });
  return policy === undefined ? '' : JSON.stringify(policy, null, 2);
}

const isAmount = (text: string): boolean => /^\d+(\.\d+)?$/.test(text.trim());

/** Keeps the form from being sent `because` of what the first field in it holds; '' for nothing. */
function Checked({ because, children }: { because: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    box.current?.querySelector('input')?.setCustomValidity(because);
  });
  return <div ref={box}>{children}</div>;
}

/** A labelled choice of `options`. One the console does not know yet is shown and kept all the same. */
function Choice({
  label,
  text,
  options,
  value,
  onChange,
}: {
  label: string;
  /** The text of an option is `<text>.<option>`. */
  text: string;
  options: readonly string[];
  value: string;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <div>
      <label htmlFor={id}>{label}</label>
      <select id={id} value={value} onChange={(event) => onChange(event.target.value)}>
        {[...new Set([...options, value])].map((option) => (
          <option key={option} value={option}>
            {options.includes(option) ? t(`${text}.${option}`) : option}
          </option>
        ))}
      </select>
    </div>
  );
}

function Amount({ label, value, because, onChange }: { label: string; value: string; because: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  const id = useId();
  return (
    <Checked because={value.trim() === '' || isAmount(value) ? because : t('limits.wrong.amount')}>
      <label htmlFor={id}>{label}</label>
      <input id={id} type="text" inputMode="decimal" autoComplete="off" value={value} onChange={(event) => onChange(event.target.value)} />
    </Checked>
  );
}

function Count({
  label,
  value,
  min = 0,
  required = false,
  onChange,
}: {
  label: string;
  value: string;
  min?: number;
  required?: boolean;
  onChange: (value: string) => void;
}) {
  const id = useId();
  return (
    <div>
      <label htmlFor={id}>{label}</label>
      <input id={id} type="number" min={min} step={1} required={required} value={value} onChange={(event) => onChange(event.target.value)} />
    </div>
  );
}

/** The fields of the limits of the whole or of one resource; `because` is what is wrong with having none. */
function LimitFields({ limits, because = '', onChange }: { limits: Limits; because?: string; onChange: (limits: Limits) => void }) {
  const { t } = useTranslation();
  const id = useId();
  const { amounts, counts } = limits;
  const above =
    isAmount(amounts.soft_limit) && isAmount(amounts.hard_limit) && compare(amounts.soft_limit.trim(), amounts.hard_limit.trim()) > 0;
  const amount = (name: (typeof AMOUNTS)[number], wrong: string) => (
    <Amount
      label={t(`create_key.limits.${name}`)}
      value={amounts[name]}
      because={wrong}
      onChange={(value) => onChange({ ...limits, amounts: { ...amounts, [name]: value } })}
    />
  );
  return (
    <>
      <div className="limits">
        {amount('hard_limit', because)}
        {amount('soft_limit', above ? t('create_key.wrong.soft_limit') : '')}
        <Choice
          label={t('create_key.limits.period')}
          text="options.period"
          options={PERIODS}
          value={limits.period}
          onChange={(period) => onChange({ ...limits, period })}
        />
      </div>
      <div className="limits">
        {COUNTS.map((name) => (
          <Count
            key={name}
            label={t(name === 'enqueued_tokens' ? 'limits.enqueued_tokens' : `create_key.limits.${name}`)}
            value={counts[name]}
            onChange={(value) => onChange({ ...limits, counts: { ...counts, [name]: value } })}
          />
        ))}
        <Choice
          label={t('limits.basis')}
          text="limits.basis"
          options={BASES}
          value={limits.basis}
          onChange={(basis) => onChange({ ...limits, basis })}
        />
        <Choice
          label={t('limits.enforce')}
          text="limits.enforce"
          options={ENFORCED}
          value={limits.enforce}
          onChange={(enforce) => onChange({ ...limits, enforce })}
        />
      </div>
      <div className="check">
        <input id={id} type="checkbox" checked={limits.cached} onChange={(event) => onChange({ ...limits, cached: event.target.checked })} />
        <label htmlFor={id}>{t('limits.cached')}</label>
      </div>
    </>
  );
}

function ResourceFields({
  row,
  number,
  twice,
  onChange,
  onRemove,
}: {
  row: Row;
  number: number;
  /** Whether a row above has the same resource. */
  twice: boolean;
  onChange: (row: Row) => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const listed = RESOURCES[row.kind];
  const change = (value: string) => onChange({ ...row, id: value });
  const wrong = row.id.trim() !== '' && !WHOLE_ID.test(row.id) ? t('limits.wrong.id') : twice ? t('limits.wrong.twice') : '';
  const limited = budgetOf(row.limits) !== undefined || rateOf(row.limits) !== undefined;
  return (
    <fieldset>
      <legend>{t('limits.resource', { number })}</legend>
      <div className="limits">
        <Choice
          label={t('fields.resource_kind')}
          text="limits.kind"
          options={Object.keys(RESOURCES)}
          value={row.kind}
          onChange={(kind) => onChange({ ...row, kind, id: '' })}
        />
        <Checked because={wrong}>
          <label htmlFor={id}>{t(listed === undefined ? 'fields.id' : `objects.${listed}`)}</label>
          {listed === undefined ? (
            <input id={id} type="text" autoComplete="off" spellCheck={false} required value={row.id} onChange={(event) => change(event.target.value.trim())} />
          ) : (
            <ObjectPicker
              key={listed}
              kind={listed}
              id={id}
              value={row.id}
              onChange={change}
              required
              invalid={false}
              placeholder={t('kit.chooseOne')}
            />
          )}
        </Checked>
      </div>
      <LimitFields limits={row.limits} because={limited ? '' : t('limits.wrong.none')} onChange={(limits) => onChange({ ...row, limits })} />
      <button type="button" aria-label={t('limits.removeResource', { number })} onClick={onRemove}>
        {t('limits.remove')}
      </button>
    </fieldset>
  );
}

function RoutingFields({ routing, onChange }: { routing: Draft['routing']; onChange: (routing: Draft['routing']) => void }) {
  const { t } = useTranslation();
  const { amount } = routing;
  const zero = isAmount(amount) && compare(amount.trim(), '0') === 0;
  return (
    <fieldset>
      <legend>{t('limits.routing')}</legend>
      <p className="hint">{t('limits.routing_hint')}</p>
      <div className="limits">
        <Amount
          label={t('limits.routing_amount')}
          value={amount}
          because={zero ? t('limits.wrong.zero') : ''}
          onChange={(value) => onChange({ ...routing, amount: value })}
        />
        <Count
          label={t('limits.routing_every')}
          value={routing.count}
          min={1}
          required={amount.trim() !== ''}
          onChange={(count) => onChange({ ...routing, count })}
        />
        <Choice label={t('limits.unit')} text="limits.unit" options={UNITS} value={routing.unit} onChange={(unit) => onChange({ ...routing, unit })} />
      </div>
    </fieldset>
  );
}

/** The control of a limit policy, whose value is the policy as JSON: '' for one that is not filled in, and
 * `null` where the reader takes every limit away, which only a field that is `removable` can say. It is a form,
 * or the JSON itself: of that the form keeps what it has no field for. A tag has a routing budget too. */
export function LimitPolicyInput({
  label,
  value,
  onChange,
  required,
  removable,
  ofTag,
  invalid,
  note,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  required: boolean;
  removable: boolean;
  ofTag: boolean;
  invalid: boolean;
  /** Said of the field, under it. */
  note?: string | undefined;
}) {
  const { t } = useTranslation();
  const id = useId();
  const [asJson, setAsJson] = useState(false);
  // What the policy was before it was taken away.
  const [before, setBefore] = useState('');
  // A row that is not filled in yet is no part of the value. A value that was not made here replaces it all.
  const [held, setHeld] = useState(() => ({ value, draft: draftOf(value, ofTag) }));
  if (held.value !== value) setHeld({ value, draft: draftOf(value, ofTag) });
  const { draft } = held;
  const removed = removable && value === REMOVED;

  function change(next: Draft) {
    const made = policyOf(next);
    setHeld({ value: made, draft: next });
    onChange(made);
  }

  const form = (of: Draft) => {
    const { rows } = of;
    const same = (row: Row, index: number) =>
      rows.slice(0, index).some((other) => other.kind === row.kind && other.id !== '' && other.id.toUpperCase() === row.id.toUpperCase());
    return (
      <>
        <p className="hint">{t('limits.hint')}</p>
        <LimitFields limits={of.whole} onChange={(whole) => change({ ...of, whole })} />
        {rows.map((row, index) => (
          <ResourceFields
            key={row.key}
            row={row}
            number={index + 1}
            twice={same(row, index)}
            onChange={(next) => change({ ...of, rows: rows.map((other) => (other === row ? next : other)) })}
            onRemove={() => change({ ...of, rows: rows.filter((other) => other !== row) })}
          />
        ))}
        <button
          type="button"
          onClick={() =>
            change({ ...of, rows: [...rows, { key: Math.max(-1, ...rows.map(({ key }) => key)) + 1, kind: 'model_group', id: '', limits: NONE }] })
          }
        >
          {t('limits.addResource')}
        </button>
        {ofTag ? <RoutingFields routing={of.routing} onChange={(routing) => change({ ...of, routing })} /> : null}
      </>
    );
  };

  const shown = asJson || draft === undefined ? undefined : draft;
  return (
    <fieldset className="limit-policy">
      <legend>{label}</legend>
      {removable ? (
        <div className="check">
          <input
            id={`${id}-removed`}
            type="checkbox"
            checked={removed}
            onChange={(event) => {
              setBefore(value);
              onChange(event.target.checked ? REMOVED : before);
            }}
          />
          <label htmlFor={`${id}-removed`}>{t('limits.removeAll')}</label>
        </div>
      ) : null}
      {removed ? null : (
        <>
          {shown !== undefined ? (
            form(shown)
          ) : (
            <div>
              <label htmlFor={id}>{label}</label>
              <JsonEditor id={id} value={value} onChange={onChange} required={required} describedBy={draft === undefined ? `${id}-shape` : undefined} />
              {draft === undefined ? (
                <p id={`${id}-shape`} className="hint">
                  {t('limits.notAPolicy')}
                </p>
              ) : null}
            </div>
          )}
          <button type="button" disabled={draft === undefined} onClick={() => setAsJson(shown !== undefined)}>
            {t(shown === undefined ? 'limits.asForm' : 'limits.asJson')}
          </button>
        </>
      )}
      {note === undefined ? null : <p className="hint">{note}</p>}
      {invalid ? <p role="alert">{t(value === '' ? 'limits.wrong.empty' : 'kit.invalidField', { field: label })}</p> : null}
    </fieldset>
  );
}
