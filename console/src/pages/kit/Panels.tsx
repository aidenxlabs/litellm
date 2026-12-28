import { createContext, useContext, useEffect, useId, useMemo, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useSearchParams } from 'react-router-dom';

import { request, runtime } from '../../api/request';
import { readCsrfToken } from '../../auth/csrf';
import { useMe } from '../../auth/AuthProvider';
import { ConfirmDialog } from '../../components/ConfirmDialog';
import { TableCaption, TableScroll } from '../../components/DataTable';
import { Icon } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import type { MenuItem } from '../../components/RowMenu';
import { SidePanel, useSidePanel } from '../../components/SidePanel';
import { Text } from '../../components/Text';
import { ApiError, toApiError } from '../../api/errors';
import { TitleActions, TitleSlot } from '../../shell/Layout';
import { Failure, Notice } from './Failure';
import { IntegrationForm } from './IntegrationForm';
import { ListBar } from './ListBar';
import { readAddress, writeAddress } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { ObjectPicker, objectKindOf } from './ObjectPicker';
import { SecretOnce } from './SecretOnce';
import { SettingForm, isConflict } from './SettingForm';
import { readAt } from './settingDraft';
import { useLoad } from './useLoad';
import { leadPanel } from './types';
import type {
  Field,
  FormPanel,
  ListPanel,
  Panel,
  ReportPanel,
  RowAction,
  RowDetail,
  RowForm,
  RowTab,
  SettingPanel,
  Submit,
  UploadPanel,
} from './types';
import { windowNow } from './window';
import { FieldError, applies, fillPath, isSecret, pathParams, perform, prefill, rowBody, versionOf } from './write';
import type { Read, Values } from './write';
import { WidgetView } from '../widgets/WidgetView';

type Row = Record<string, unknown>;

/** Whether the caller is offered a write: it holds the permission it needs, and the licensed
 * feature it would widen is licensed. Narrowing writes (delete, disable) carry no `widens`. */
function useOffered() {
  const { can, licensed } = useMe();
  return (submit: { needs?: string | undefined; widens?: string | undefined }) =>
    (submit.needs === undefined || can(submit.needs)) &&
    (submit.widens === undefined || licensed(submit.widens));
}

/** The notice that a control is withheld for want of a licensed feature. It depends on the license
 * only, so it is shown before the page asks for the path values and whatever the read answers. */
function LicenseNotice({ feature }: { feature: string | undefined }) {
  const { t } = useTranslation();
  const { licensed } = useMe();
  return feature === undefined || licensed(feature) ? null : (
    <Notice level="warning" data-gated={feature}>
      {t('kit.licenseLocked', { feature })}
    </Notice>
  );
}

/** `path` with the filled-in query values added to whatever query it already has. */
function withQuery(path: string, query: Values): string {
  const params = new URLSearchParams();
  for (const [name, value] of Object.entries(query)) {
    if (value.trim() !== '') params.set(name, value.trim());
  }
  const encoded = params.toString();
  if (encoded === '') return path;
  return path.includes('?') ? `${path}&${encoded}` : `${path}?${encoded}`;
}

function scalar(value: unknown): string {
  if (value === null || value === undefined) return '';
  if (typeof value === 'object') return JSON.stringify(value);
  return String(value);
}

function isRow(value: unknown): value is Row {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function rowsOf(data: unknown, items: string | undefined): Row[] | undefined {
  if (Array.isArray(data)) return data.filter(isRow);
  if (!isRow(data)) return undefined;
  for (const name of [items, 'items', 'data']) {
    const held = name === undefined ? undefined : data[name];
    if (Array.isArray(held)) return held.filter(isRow);
  }
  return undefined;
}

function columnsOf(rows: readonly Row[], wanted: readonly string[] | undefined): string[] {
  if (wanted !== undefined) return [...wanted];
  const first = rows[0];
  if (first === undefined) return [];
  return Object.entries(first)
    .filter(([, value]) => typeof value !== 'object' || value === null)
    .map(([name]) => name)
    .slice(0, 8);
}

/** A reply that is one document, not a list: each field, shown as text. */
function ReplyDocument({ data }: { data: unknown }) {
  if (!isRow(data)) {
    return (
      <p>
        <Text>{scalar(data)}</Text>
      </p>
    );
  }
  return (
    <dl>
      {Object.entries(data).map(([name, value]) => (
        <div key={name}>
          <dt>
            <Text>{name}</Text>
          </dt>
          <dd>
            <Text>{scalar(value)}</Text>
          </dd>
        </div>
      ))}
    </dl>
  );
}

function FieldInput({
  field,
  value,
  onChange,
  invalid,
  perLine = false,
  note,
}: {
  field: Field;
  value: string;
  onChange: (value: string) => void;
  invalid: boolean;
  /** A list has one entry per line instead of commas between them. */
  perLine?: boolean;
  /** Said of the field, under it. */
  note?: string | undefined;
}) {
  const { t } = useTranslation();
  const id = useId();
  const label = t(`fields.${field.label ?? field.name}`);
  const hint = field.type === 'list' ? t(perLine ? 'kit.onePerLine' : 'kit.commaSeparated') : note;
  const common = {
    'aria-invalid': invalid,
    'aria-describedby': hint === undefined ? undefined : `${id}-hint`,
    required: field.required === true,
  };
  let input: ReactNode;
  const lines = field.type === 'list' && perLine;
  const kind = (field.type ?? 'text') === 'text' ? objectKindOf(field.name) : undefined;
  switch (lines ? 'json' : (field.type ?? 'text')) {
    case 'bool':
      input = (
        <input
          id={id}
          type="checkbox"
          aria-invalid={invalid}
          checked={value === 'true'}
          onChange={(event) => onChange(event.target.checked ? 'true' : 'false')}
        />
      );
      break;
    case 'json':
      input = (
        <textarea
          id={id}
          className={lines ? 'lines' : undefined}
          value={value}
          onChange={(event) => onChange(event.target.value)}
          {...common}
        />
      );
      break;
    case 'password':
    case 'secret_json':
      input = (
        <input
          id={id}
          type="password"
          autoComplete="new-password"
          value={value}
          onChange={(event) => onChange(event.target.value)}
          {...common}
        />
      );
      break;
    case 'number':
      input = (
        <input id={id} type="number" value={value} onChange={(event) => onChange(event.target.value)} {...common} />
      );
      break;
    default:
      input =
        kind === undefined ? (
          <input id={id} type="text" value={value} onChange={(event) => onChange(event.target.value)} {...common} />
        ) : (
          <ObjectPicker
            kind={kind}
            id={id}
            value={value}
            onChange={onChange}
            required={common.required}
            invalid={invalid}
            describedBy={common['aria-describedby']}
          />
        );
  }
  return (
    <div>
      <label htmlFor={id}>{label}</label>
      {input}
      {hint === undefined ? null : (
        <p id={`${id}-hint`} className="hint">
          {hint}
        </p>
      )}
      {invalid ? <p role="alert">{t('kit.invalidField', { field: label })}</p> : null}
    </div>
  );
}

/** A write form: its fields, one button, the failure in words, a returned secret shown once. */
export function WriteForm({
  actionKey,
  submit,
  onDone,
  onSecret,
  lead = false,
  context = {},
  given = {},
}: {
  actionKey: string;
  submit: Submit;
  onDone: () => void;
  /** Told whether the form shows a secret that was not copied yet. */
  onSecret?: (held: boolean) => void;
  /** Whether its button is the solid one of the section. */
  lead?: boolean;
  /** Path values already chosen (a list's `{id}`): the form does not ask for them again. */
  context?: Readonly<Record<string, string>>;
  /** What its fields start with; the reader may change it. */
  given?: Values;
}) {
  const { t } = useTranslation();
  const [values, setValues] = useState<Values>(given);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [invalid, setInvalid] = useState<string | undefined>(undefined);
  const [secret, setShown] = useState<string | undefined>(undefined);
  const [done, setDone] = useState<unknown>(undefined);
  const [busy, setBusy] = useState(false);

  function setSecret(next: string | undefined) {
    setShown(next);
    onSecret?.(next !== undefined);
  }

  async function run(event: FormEvent) {
    event.preventDefault();
    setFailure(undefined);
    setInvalid(undefined);
    setBusy(true);
    try {
      const outcome = await perform(submit, values, context);
      setSecret(outcome.secret);
      setDone(outcome.secret === undefined ? outcome.data : undefined);
      setValues(given);
      onDone();
    } catch (error) {
      if (error instanceof FieldError) setInvalid(error.field);
      else setFailure(error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <form onSubmit={(event) => void run(event)} aria-label={t(`actions.${actionKey}`)}>
      {(submit.fields ?? []).filter((field) => !(field.name in context)).map((field) => (
        <FieldInput
          key={field.name}
          field={field}
          value={values[field.name] ?? ''}
          onChange={(value) => setValues((held) => ({ ...held, [field.name]: value }))}
          invalid={invalid === field.name}
        />
      ))}
      <footer className="form-foot">
        <button type="submit" className={lead ? 'primary' : undefined} disabled={busy || secret !== undefined}>
          {t(`actions.${actionKey}`)}
        </button>
        {failure === undefined ? null : <Failure error={failure} />}
        {secret === undefined ? null : (
          <SecretOnce secret={secret} onDismiss={() => setSecret(undefined)} />
        )}
      </footer>
      {done === undefined || done === null || done === '' ? null : <ReplyDocument data={done} />}
    </form>
  );
}

/** Asks for the `{name}` segments of `path` before showing what is read or written there, unless they
 * are all `given`. */
function ParamGate({
  path,
  given = {},
  children,
}: {
  path: string;
  given?: Values | undefined;
  children: (context: Values) => ReactNode;
}) {
  const { t } = useTranslation();
  const names = pathParams(path);
  const [typed, setTyped] = useState<Values>({});
  const [chosen, setChosen] = useState<Values | undefined>(names.every((name) => name in given) ? given : undefined);
  if (chosen !== undefined) return <>{children(chosen)}</>;
  return (
    <form
      aria-label={t('actions.load')}
      onSubmit={(event) => {
        event.preventDefault();
        if (names.every((name) => (typed[name] ?? '').trim() !== '')) setChosen(typed);
      }}
    >
      {names.map((name) => (
        <FieldInput
          key={name}
          field={{ name, required: true }}
          value={typed[name] ?? ''}
          onChange={(value) => setTyped((held) => ({ ...held, [name]: value }))}
          invalid={false}
        />
      ))}
      <button type="submit">{t('actions.load')}</button>
    </form>
  );
}

/** The states the gateway names whose meaning the console colours, by tone. */
const TONES = {
  ok: ['active', 'approved', 'verified', 'succeeded', 'completed', 'ready', 'healthy', 'connected'],
  warning: ['pending', 'pending_claim', 'rotating', 'queued', 'running', 'degraded'],
  danger: ['blocked', 'failed', 'rejected', 'error', 'unhealthy'],
} as const;

function statusTone(value: string): 'ok' | 'warning' | 'danger' | 'neutral' {
  for (const tone of ['ok', 'warning', 'danger'] as const) {
    if ((TONES[tone] as readonly string[]).includes(value)) return tone;
  }
  return 'neutral';
}

/** One value of a row; a state is a badge. */
function Cell({ name, value }: { name: string; value: string }) {
  if ((name !== 'state' && name !== 'status') || value === '') return <Text>{value}</Text>;
  return (
    <span className="status" data-tone={statusTone(value)}>
      <Text>{value}</Text>
    </span>
  );
}

/** What a row is called: what it has in the fields that name it. */
const labelOf = (row: Row, idFields: readonly string[]): string =>
  idFields
    .map((name) => scalar(row[name]))
    .filter((part) => part !== '')
    .join(' ');

/** What tells a row from the others; a row without a name is told by all it holds. */
const idOf = (row: Row, idFields: readonly string[]): string => labelOf(row, idFields) || JSON.stringify(row);

/** Whether the section a panel is in is the one that is shown: the address speaks of no other. */
export const SectionShown = createContext(true);

/** What the reader chose of a list or a report, and how to change it. The one that is `addressed` keeps it
 * in the address while its section is shown: another filter takes the place of the last one there, and an
 * opened row is a step the reader can go back from. */
function useListState(
  panel: Addressed,
  addressed: boolean,
): [ListState, (next: Partial<ListState>, step?: 'push' | 'replace') => void] {
  const [params, setParams] = useSearchParams();
  const shown = useContext(SectionShown);
  const [held, setHeld] = useState('');
  const written = (state: ListState) => writeAddress(new URLSearchParams(), panel, state).toString();
  const now = addressed && shown ? written(readAddress(params, panel)) : held;
  if (now !== held) setHeld(now);
  const state = useMemo(() => readAddress(new URLSearchParams(now), panel), [now, panel]);
  // A change can come late, from a reply to what was sent: it is made to what is chosen by then, and not
  // at all once the reader has left the page.
  const latest = useRef<{ state: ListState; inAddress: boolean; setParams: typeof setParams } | undefined>(undefined);
  useEffect(() => {
    latest.current = { state, inAddress: addressed && shown, setParams };
    return () => {
      latest.current = undefined;
    };
  });
  return [
    state,
    (next, step = 'replace') => {
      const at = latest.current;
      if (at === undefined) return;
      const whole = { ...at.state, ...next };
      if (at.inAddress) at.setParams((before) => writeAddress(before, panel, whole), { replace: step === 'replace' });
      else setHeld(written(whole));
    },
  ];
}

/** The names a column shows for ids, by id. */
function useNames(names: ListPanel['names']): ReadonlyMap<string, string> {
  const { can } = useMe();
  const from = names !== undefined && can(names.needs) ? names.from : '';
  const { state } = useLoad(
    async (signal) => (from === '' ? [] : (rowsOf((await request<unknown>('GET', from, { signal })).data, undefined) ?? [])),
    from,
  );
  return useMemo(
    () => new Map(state.status === 'ready' ? state.data.map((row) => [scalar(row['id']), scalar(row['name'])]) : []),
    [state],
  );
}

/** The words of a field name that a reader sees written otherwise. */
const WORDS: ReadonlyMap<string, string> = new Map([
  ['id', 'ID'],
  ['ids', 'IDs'],
  ['org', 'organization'],
  ['api', 'API'],
  ['http', 'HTTP'],
  ['ip', 'IP'],
  ['mcp', 'MCP'],
  ['url', 'URL'],
]);

/** The heading of the column or series `name`: its words. That it holds an id or a time is left out,
 * unless another one of `all` would read the same. */
function headingOf(name: string, all: readonly string[] = []): string {
  const short = (of: string) => of.replace(/_(id|at)$/, '');
  const alike = all.some((other) => other !== name && short(other) === short(name));
  const words = (alike ? name : short(name)).split('_').map((word) => WORDS.get(word) ?? word);
  const heading = words.join(' ');
  return heading.charAt(0).toUpperCase() + heading.slice(1);
}

function RowsTable({
  caption,
  rows,
  columns,
  idFields,
  empty,
  open,
  onOpen,
  menuOf,
  names,
}: {
  caption: string;
  rows: readonly Row[];
  columns: readonly string[];
  idFields: readonly string[];
  /** Said in the place of the rows when there are none. */
  empty?: ReactNode;
  /** The row whose details are open. */
  open?: string | undefined;
  /** Makes the first cell of a row the button that opens its details. */
  onOpen?: (row: Row, at: number, opener: HTMLElement) => void;
  menuOf?: ((row: Row) => readonly MenuItem[]) | undefined;
  /** The column that shows names, and the name of each id. */
  names?: { column: string | undefined; of: ReadonlyMap<string, string> };
}) {
  const { t } = useTranslation();
  const cell = (row: Row, at: number, name: string): ReactNode => {
    const held = scalar(row[name]);
    const value = (name === names?.column ? names.of.get(held) : undefined) || held;
    if (onOpen === undefined || name !== columns[0]) return <Cell name={name} value={value} />;
    const named = [t('actions.details'), name === idFields[0] ? '' : value, labelOf(row, idFields)];
    return (
      <button
        type="button"
        className="link-button"
        aria-label={named.filter((part) => part !== '').join(' ')}
        onClick={(event) => onOpen(row, at, event.currentTarget)}
      >
        {value === '' ? t('actions.details') : <Cell name={name} value={value} />}
      </button>
    );
  };
  return (
    <TableScroll label={caption}>
      <table>
        <TableCaption>{caption}</TableCaption>
        <thead>
          <tr>
            {columns.map((name) => (
              <th key={name} scope="col">
                <Text>{headingOf(name, columns)}</Text>
              </th>
            ))}
            {menuOf === undefined ? null : (
              <th scope="col" className="row-actions">
                {t('kit.actions')}
              </th>
            )}
          </tr>
        </thead>
        <tbody>
          {rows.length === 0 ? (
            <tr>
              <td colSpan={Math.max(1, columns.length + (menuOf === undefined ? 0 : 1))}>
                {empty ?? t('table.empty')}
              </td>
            </tr>
          ) : (
            rows.map((row, at) => (
              <tr key={labelOf(row, idFields) || String(at)} data-open={open === idOf(row, idFields) ? 'true' : undefined}>
                {columns.map((name) => (
                  <td key={name}>{cell(row, at, name)}</td>
                ))}
                {menuOf === undefined ? null : (
                  <td className="row-actions">
                    <RowMenu label={`${t('kit.actions')} ${labelOf(row, idFields)}`} items={menuOf(row)} />
                  </td>
                )}
              </tr>
            ))
          )}
        </tbody>
      </table>
    </TableScroll>
  );
}

const BY_ID = ['id'] as const;

/** The series of a reply value: rows, or the `items` of an object that holds them. */
function seriesOf(value: unknown): Row[] | undefined {
  if (Array.isArray(value)) return value.every(isRow) ? (value as Row[]) : undefined;
  if (isRow(value) && Array.isArray(value['items'])) return value['items'].filter(isRow);
  return undefined;
}

/** A report reply: every series as a table of its own, every other field as text. */
function ReplyTables({ data, caption }: { data: unknown; caption: string }) {
  const whole = seriesOf(data);
  if (whole !== undefined) {
    return (
      <RowsTable
        caption={caption}
        rows={whole}
        columns={columnsOf(whole, undefined)}
        idFields={BY_ID}
      />
    );
  }
  if (!isRow(data)) return <ReplyDocument data={data} />;
  const series = Object.entries(data).flatMap(([name, value]) => {
    const rows = seriesOf(value);
    return rows === undefined ? [] : [[name, rows] as const];
  });
  const scalars = Object.fromEntries(Object.entries(data).filter(([, value]) => seriesOf(value) === undefined));
  return (
    <>
      {Object.keys(scalars).length === 0 ? null : <ReplyDocument data={scalars} />}
      {series.map(([name, rows]) => (
        <RowsTable
          key={name}
          caption={headingOf(name)}
          rows={rows}
          columns={columnsOf(rows, undefined)}
          idFields={BY_ID}
        />
      ))}
    </>
  );
}

const BODY_CHARS = 20_000;

/** What a row form holds: what it was filled with, and what the reader made of it. */
interface RowEdit {
  read: Read;
  before: Values;
  values: Values;
}

const filled = (form: RowForm, read: Read): RowEdit => {
  const before = prefill(form, read.doc);
  return { read, before, values: before };
};

/** `edit` on top of a later read. When the read changed what the reader typed over, the edit stays at
 * the version it was made at: saving it is answered with a conflict. */
function refilled(form: RowForm, edit: RowEdit, read: Read): RowEdit {
  const next = filled(form, read);
  const changed = Object.entries(edit.values).filter(([name, value]) => value !== (edit.before[name] ?? ''));
  if (changed.some(([name]) => (next.before[name] ?? '') !== (edit.before[name] ?? ''))) return edit;
  return { ...next, values: { ...next.before, ...Object.fromEntries(changed) } };
}

/** One form in the details of a row. It keeps what is typed while the row is read again. */
function RowFormView({
  form,
  read,
  context,
  lead,
  rereading,
  onReread,
}: {
  form: RowForm;
  read: Read;
  /** Everything the path needs. */
  context: Readonly<Record<string, unknown>>;
  lead: boolean;
  /** `read` is out of date: a save would go out at a version that is gone. */
  rereading: boolean;
  /** Reads the row and its list again. */
  onReread: () => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const [edit, setEdit] = useState<RowEdit>(() => filled(form, read));
  const [replaced, setReplaced] = useState<ReadonlySet<string>>(new Set());
  const [kept, setKept] = useState<readonly string[]>([]);
  const [said, setSaid] = useState<string | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [invalid, setInvalid] = useState<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  // Whether the reader is asked about what saving without a field removes.
  const [asking, setAsking] = useState(false);
  // Whether the next read takes the place of what was typed.
  const dropping = useRef(false);
  useEffect(() => {
    const drop = dropping.current;
    dropping.current = false;
    setEdit((held) => (drop ? filled(form, read) : refilled(form, held, read)));
    if (drop) setFailure(undefined);
  }, [form, read]);

  function change(name: string, value: string) {
    setSaid(undefined);
    setKept((held) => held.filter((other) => other !== name));
    setEdit((held) => ({ ...held, values: { ...held.values, [name]: value } }));
  }

  function choose(name: string, replace: boolean) {
    setSaid(undefined);
    setReplaced((held) => new Set(replace ? [...held, name] : [...held].filter((other) => other !== name)));
  }

  const fields = form.submit.fields ?? [];
  const clears = form.confirmClear;
  const names = clears === undefined ? undefined : readAt(edit.read.doc, clears.held);
  const losing = Array.isArray(names) ? names.map(String).join(', ') : '';

  /** Saves what is typed; what that would remove is asked about first, unless it was `confirmed`. */
  async function save(confirmed: boolean) {
    setAsking(false);
    setFailure(undefined);
    setInvalid(undefined);
    setSaid(undefined);
    setBusy(true);
    try {
      const { body, kept: left } = rowBody(form, edit.before, edit.values, replaced);
      if (clears !== undefined && losing !== '' && !confirmed && (edit.values[clears.field] ?? '').trim() === '') {
        setAsking(true);
        return;
      }
      setKept(left);
      if (body === undefined) {
        setSaid('kit.nothingToSave');
        return;
      }
      await perform(form.submit, {}, context, { body, ifMatch: versionOf(form, edit.read) });
      // What was sent is what the gateway holds now; what was kept is as it was.
      const now = { ...edit.values, ...Object.fromEntries(left.map((name) => [name, edit.before[name] ?? ''])) };
      for (const name of [...(form.unread ?? []), ...fields.filter(isSecret).map((field) => field.name)]) delete now[name];
      // What was typed since it was sent is an edit on top of that.
      const since = (held: Values) => Object.entries(held).filter(([name, value]) => value !== (edit.values[name] ?? ''));
      setEdit((held) => ({ ...held, before: now, values: { ...now, ...Object.fromEntries(since(held.values)) } }));
      setReplaced(new Set());
      setSaid('kit.saved');
      onReread();
    } catch (error) {
      if (error instanceof FieldError) setInvalid(error.field);
      else setFailure(error);
    } finally {
      setBusy(false);
    }
  }

  const noteOf = (field: Field): string | undefined => {
    if (kept.includes(field.name)) return t('kit.notCleared');
    return field.name === clears?.field && losing !== '' ? t('kit.heldNames', { names: losing }) : undefined;
  };
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        void save(false);
      }}
      aria-label={t(`actions.${form.action}`)}
    >
      {form.notice === undefined ? null : <p className="hint">{t(form.notice)}</p>}
      {form.submit.method === 'PUT' && fields.some((field) => field.required !== true) ? (
        <p className="hint">{t('kit.savesEveryField')}</p>
      ) : null}
      {fields.map((field) => {
        if (form.fixed?.includes(field.name) === true) return null;
        const input = (
          <FieldInput
            key={field.name}
            field={field}
            value={edit.values[field.name] ?? ''}
            onChange={(value) => change(field.name, value)}
            invalid={invalid === field.name}
            perLine
            note={noteOf(field)}
          />
        );
        if (form.unread?.includes(field.name) !== true) return input;
        const chosen = replaced.has(field.name);
        return (
          <fieldset key={field.name}>
            <legend>{t(`fields.${field.label ?? field.name}`)}</legend>
            <p className="hint">{t('kit.notReturned')}</p>
            {[false, true].map((replace) => (
              <div key={String(replace)} className="check">
                <input
                  id={`${id}-${field.name}-${String(replace)}`}
                  type="radio"
                  name={`${id}-${field.name}`}
                  checked={chosen === replace}
                  onChange={() => choose(field.name, replace)}
                />
                <label htmlFor={`${id}-${field.name}-${String(replace)}`}>
                  {t(replace ? 'kit.replace' : 'kit.keepCurrent')}
                </label>
              </div>
            ))}
            {chosen ? input : null}
          </fieldset>
        );
      })}
      <footer className="form-foot">
        <button type="submit" className={lead ? 'primary' : undefined} disabled={busy || rereading}>
          {t(`actions.${form.action}`)}
        </button>
        {said === undefined ? null : <p role="status">{t(said)}</p>}
        {failure === undefined ? null : <Failure error={failure} />}
        {isConflict(failure) ? (
          <button
            type="button"
            disabled={rereading}
            onClick={() => {
              dropping.current = true;
              onReread();
            }}
          >
            {t('kit.loadLatest')}
          </button>
        ) : null}
      </footer>
      <ConfirmDialog
        open={asking}
        title={t(`actions.${form.action}`)}
        message={t('kit.confirmClear', { names: losing })}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        onConfirm={() => void save(true)}
        onCancel={() => setAsking(false)}
      />
    </form>
  );
}

/** A row's own document with the forms that write it, and its body for a caller who may read bodies:
 * always text, cut at a fixed length. A list without a single read shows what the row holds. */
function RowDetailView({
  detail,
  row,
  id,
  context,
  filters,
  forms,
  round,
  rereading,
  onReread,
  onRead,
}: {
  detail: RowDetail | undefined;
  row: Row;
  id: unknown;
  /** The path values the list knows. */
  context: Readonly<Record<string, string>>;
  /** The filters the row was read with. */
  filters: Values;
  forms: readonly RowForm[];
  /** Another number reads the row again. */
  round: number;
  /** The list, and `row` with it, is being read again. */
  rereading: boolean;
  /** Reads the row and its list again. */
  onReread: () => void;
  /** Told what the row's own read says. */
  onRead: (doc: unknown) => void;
}) {
  const { t } = useTranslation();
  const { can } = useMe();
  const path = detail === undefined ? '' : fillPath(detail.path, { ...context, ...row });
  const own = useLoad<Read | undefined>(async (signal) => {
    if (path === '') return undefined;
    const { data, etag } = await request<unknown>('GET', path, { signal });
    return { doc: data, etag };
  }, path);
  const { state, reload } = own;
  const seen = useRef(round);
  useEffect(() => {
    if (seen.current === round) return;
    seen.current = round;
    reload();
  }, [round, reload]);
  const single = state.status === 'ready' ? state.data : undefined;
  useEffect(() => {
    if (single !== undefined) onRead(single.doc);
  }, [single]);
  const read = useMemo(() => single ?? { doc: row, etag: undefined }, [single, row]);
  const [shown, setShown] = useState<string | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const bodyRoute = detail?.body !== undefined && can(detail.body.needs) ? detail.body.path : undefined;

  async function readBody(route: string) {
    setFailure(undefined);
    try {
      const reply = await request<unknown>('GET', fillPath(route, { ...context, ...row }));
      setShown(JSON.stringify(reply.data, null, 2).slice(0, BODY_CHARS));
    } catch (error) {
      setFailure(error);
    }
  }

  /** The last segment of a form's path is the row, whatever the segment is called. */
  const contextOf = (form: RowForm) => ({
    ...filters,
    ...Object.fromEntries((form.submit.rowFields ?? []).map((name) => [name, row[name]])),
    ...context,
    [pathParams(form.submit.path.split('?')[0] ?? '').at(-1) ?? '']: id,
  });

  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
  const mine = forms.filter((form) => applies(form.when, read.doc, filters));
  const viewOf = (form: RowForm) => (
    <RowFormView
      key={form.action}
      form={form}
      read={read}
      context={contextOf(form)}
      lead={form === mine[0]}
      rereading={rereading || own.rereading}
      onReread={onReread}
    />
  );
  // A form that takes the whole body as JSON is not filled in: what the row holds stands above it.
  const isWhole = (form: RowForm) => form.submit.fields?.some((field) => field.name === 'body') === true;
  return (
    <>
      {mine.filter((form) => !isWhole(form)).map(viewOf)}
      <ReplyDocument data={read.doc} />
      {mine.filter(isWhole).map(viewOf)}
      {bodyRoute === undefined ? null : (
        <button type="button" onClick={() => void readBody(bodyRoute)}>
          {t('actions.view_body')}
        </button>
      )}
      {failure === undefined ? null : <Failure error={failure} />}
      {shown === undefined ? null : (
        <pre>
          <Text>{shown}</Text>
        </pre>
      )}
    </>
  );
}

/** The details of row `id` in tabs. A tab is made when it is first opened and only hidden after that:
 * it keeps what was typed and reads its data once. */
function RowTabs({
  tabs,
  id,
  details,
}: {
  tabs: readonly RowTab[];
  id: string;
  details: (forms: readonly RowForm[]) => ReactNode;
}) {
  const { t } = useTranslation();
  const base = useId();
  const bar = useRef<HTMLDivElement>(null);
  const [shown, setShown] = useState(0);
  const [opened, setOpened] = useState<ReadonlySet<number>>(new Set([0]));
  // How often a form was sent: what the panels beside it read is read again.
  const [written, setWritten] = useState(0);

  function show(at: number) {
    setShown(at);
    setOpened((held) => new Set([...held, at]));
  }

  function onKeyDown(event: KeyboardEvent) {
    const to = { ArrowLeft: shown - 1, ArrowRight: shown + 1, Home: 0, End: tabs.length - 1 }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    const at = (to + tabs.length) % tabs.length;
    show(at);
    bar.current?.querySelectorAll('button')[at]?.focus();
  }

  return (
    <>
      <div ref={bar} role="tablist" aria-label={t('actions.details')} onKeyDown={onKeyDown}>
        {tabs.map((tab, at) => (
          <button
            key={tab.key}
            id={`${base}-${tab.key}`}
            type="button"
            role="tab"
            aria-selected={at === shown}
            aria-controls={`${base}-${tab.key}-panel`}
            tabIndex={at === shown ? 0 : -1}
            onClick={() => show(at)}
          >
            {t(`tabs.${tab.key}`)}
          </button>
        ))}
      </div>
      {tabs.map((tab, at) => (
        <div
          key={tab.key}
          id={`${base}-${tab.key}-panel`}
          role="tabpanel"
          aria-labelledby={`${base}-${tab.key}`}
          hidden={at !== shown}
        >
          {!opened.has(at)
            ? null
            : tab.panels === undefined
              ? details(tab.forms ?? [])
              : tab.panels.map((panel, index) => (
                  <TitleSlot key={panel.kind === 'form' ? String(index) : `${String(index)}-${String(written)}`} value={null}>
                    <PanelView
                      panel={panel}
                      lead={index === leadPanel(tab.panels ?? [])}
                      given={tab.scope === undefined ? {} : { scope_type: tab.scope, scope_id: id }}
                      onDone={() => setWritten((n) => n + 1)}
                    />
                  </TitleSlot>
                ))}
        </div>
      ))}
    </>
  );
}

function ListView({
  panel,
  lead,
  addressed,
  given,
}: {
  panel: ListPanel;
  lead: boolean;
  addressed: boolean;
  given: Values | undefined;
}) {
  return (
    <>
      <LicenseNotice feature={panel.create?.widens} />
      <ParamGate path={panel.path} given={given}>
        {(context) => <ListData panel={panel} lead={lead} addressed={addressed} context={context} />}
      </ParamGate>
    </>
  );
}

/** The cursor a reply names for its next page. */
function nextCursor(data: unknown): string | undefined {
  const held = isRow(data) ? data['next_cursor'] : undefined;
  return typeof held === 'string' && held !== '' ? held : undefined;
}

/** What stands beside a list: the form of a new entry or another of its forms, or one row. */
type Beside =
  | { kind: 'form'; form: Omit<FormPanel, 'kind'>; opener: HTMLElement }
  | {
      kind: 'row';
      id: string;
      /** Its place in the list; none when the list that was read does not have it and it was asked for by
       * its id. */
      at: number | undefined;
      /** What is known of it: of one asked for by its id no more than that until it is read. */
      row: Row;
      read: boolean;
      filters: Values;
      opener: HTMLElement | null;
    };

function ListData({
  panel,
  lead,
  addressed,
  context,
}: {
  panel: ListPanel;
  lead: boolean;
  addressed: boolean;
  context: Readonly<Record<string, string>>;
}) {
  const { t } = useTranslation();
  const offered = useOffered();
  const beside = useSidePanel();
  const base = fillPath(panel.path, context);
  const [chosen, choose] = useListState(panel, addressed);
  const { filters: applied, window: span, open } = chosen;
  // What was read stays with the filters it was read with: they say which organization a row is of. A
  // time range is of the moment it is read, so that reading it again finds what came since.
  const { state, reload, rereading } = useLoad(
    async (signal) => {
      const path = withQuery(base, { ...windowNow(panel.window, span), ...applied });
      return { path, reply: (await request<unknown>('GET', path, { signal })).data, filters: applied };
    },
    withQuery(base, { ...span, ...applied }),
    panel.poll === undefined ? undefined : panel.poll * 1000,
  );
  const [shown, setShown] = useState<Beside | undefined>(undefined);
  // What is shown by the time a write is answered.
  const latest = useRef(shown);
  useEffect(() => {
    latest.current = shown;
  });
  // How often the row that is shown was written or found out of date: its details are read again.
  const [written, setWritten] = useState(0);
  // The secrets row actions returned, and whether the form beside the list shows one.
  const [secrets, setSecrets] = useState<readonly string[]>([]);
  const [formHolds, setFormHolds] = useState(false);
  const [asking, setAsking] = useState<{ action: RowAction; row: Row; filters: Values } | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  // The pages after the first, read by following the cursor; a fresh read drops them.
  const [extra, setExtra] = useState<{ rows: Row[]; next: string | undefined } | undefined>(undefined);
  const [moreFailure, setMoreFailure] = useState<unknown>(undefined);
  const titles = useNames(panel.names);
  const idField = panel.idField ?? 'id';
  const { scopeField } = panel;
  const idFields = useMemo(() => (scopeField === undefined ? [idField] : [idField, scopeField]), [idField, scopeField]);
  useEffect(() => {
    setExtra(undefined);
    setMoreFailure(undefined);
  }, [state]);

  const single = panel.detail !== undefined;
  /** The row whose details are open is told by the address where a row can be read by its id. */
  const close = () => {
    if (single) choose({ open: undefined });
    else setShown(undefined);
  };
  useEffect(() => {
    const held = shown?.kind === 'row' ? shown : undefined;
    const wanted = single ? open : held?.id;
    if (wanted === undefined) {
      if (held !== undefined) setShown(undefined);
      return;
    }
    if (state.status !== 'ready') return;
    const { reply, filters } = state.data;
    const rows = rowsOf(reply, panel.items) ?? [];
    const same = held?.id === wanted ? held : undefined;
    const is = (row: Row | undefined) => row !== undefined && idOf(row, idFields) === wanted;
    const at = same?.at !== undefined && is(rows[same.at]) ? same.at : rows.findIndex(is);
    const row = rows[at];
    if (row !== undefined) {
      setShown({ kind: 'row', id: wanted, at, row, read: true, filters, opener: same?.opener ?? null });
    } else if (same === undefined) {
      setShown({ kind: 'row', id: wanted, at: undefined, row: { [idField]: wanted }, read: false, filters, opener: null });
    } else if (same.at !== undefined && nextCursor(reply) === undefined) {
      // The panel follows its row; once the list is there without it, the row is gone.
      close();
    }
  }, [state, open, panel.items, idFields]);

  async function loadMore(path: string, cursor: string) {
    setMoreFailure(undefined);
    try {
      const reply = (await request<unknown>('GET', withQuery(path, { cursor }))).data;
      setExtra({ rows: [...(extra?.rows ?? []), ...(rowsOf(reply, panel.items) ?? [])], next: nextCursor(reply) });
    } catch (error) {
      setMoreFailure(error);
    }
  }

  async function run(action: RowAction, row: Row, filters: Values) {
    setAsking(undefined);
    setFailure(undefined);
    try {
      const { secret } = await perform(action, {}, { ...filters, ...context, ...row });
      if (secret !== undefined) setSecrets((held) => [...held, secret]);
      const its = (held: Beside | undefined) => held?.kind === 'row' && held.id === idOf(row, idFields);
      if (its(latest.current)) {
        if (action.method === 'DELETE') close();
        else setWritten((n) => n + 1);
      }
      reload();
    } catch (error) {
      setFailure(error);
    }
  }

  const actions = (panel.rowActions ?? []).filter(offered);
  const itemsOf = (row: Row, filters: Values): (MenuItem & { name: string })[] =>
    actions
      .filter((action) => applies(action.when, row, filters))
      .map((action) => {
        const label = t(`actions.${action.key}`);
        return {
          key: action.key,
          label,
          name: `${label} ${labelOf(row, idFields)}`,
          danger: action.confirm === true,
          onSelect: () =>
            action.confirm === true ? setAsking({ action, row, filters }) : void run(action, row, filters),
        };
      });
  // The filters a row's forms depend on: under others the same id is another row.
  const scopeOf = (filters: Values): string =>
    (panel.rowForms ?? []).map(({ when }) => (when?.filter === undefined ? '' : (filters[when.filter.name] ?? ''))).join(' ');
  const createAs = panel.createAs ?? 'create';
  const forms = [
    ...(panel.create === undefined ? [] : [{ action: createAs, submit: panel.create }]),
    ...(panel.listForms ?? []),
  ].filter((form) => offered(form.submit));

  let empty: ReactNode;
  if (Object.values(applied).some((value) => value.trim() !== '')) {
    empty = (
      <>
        <p>{t('kit.emptyFiltered')}</p>
        <button type="button" onClick={() => choose({ filters: {} })}>
          {t('actions.clear_filter')}
        </button>
      </>
    );
  } else if (panel.window !== undefined) empty = t('kit.emptyWindow');
  else if (panel.create !== undefined && offered(panel.create)) {
    empty = t('kit.emptyCreate', { action: t(`actions.${createAs}`) });
  }

  let body: ReactNode;
  if (state.status === 'loading') {
    body = <p role="status">{t('shell.loading')}</p>;
  } else if (state.status === 'error') {
    body = <Failure error={state.error} onRetry={reload} />;
  } else {
    const { path, reply, filters } = state.data;
    const first = rowsOf(reply, panel.items);
    if (first === undefined) {
      body = <ReplyDocument data={reply} />;
    } else {
      const rows = [...first, ...(extra?.rows ?? [])];
      const next = extra === undefined ? nextCursor(reply) : extra.next;
      const flagged = panel.flag !== undefined && rows.some((row) => Boolean(row[panel.flag?.field ?? '']));
      body = (
        <>
          {panel.flag !== undefined && flagged ? (
            <Notice level="warning" data-notice={panel.flag.field}>
              {t(panel.flag.text)}
            </Notice>
          ) : null}
          <RowsTable
            caption={path}
            rows={rows}
            columns={columnsOf(rows, panel.columns)}
            idFields={idFields}
            empty={empty}
            open={shown?.kind === 'row' ? shown.id : undefined}
            onOpen={(row, at, opener) =>
              beside(() => {
                const id = idOf(row, idFields);
                setShown({ kind: 'row', id, at, row, read: true, filters, opener });
                if (single) choose({ open: id }, 'push');
              })
            }
            menuOf={actions.length === 0 ? undefined : (row) => itemsOf(row, filters)}
            names={{ column: panel.names?.column, of: titles }}
          />
          {rows.length === 0 ? null : (
            <div className="table-foot">
              <p>{t(next === undefined ? 'kit.loaded' : 'kit.loadedMore', { n: rows.length })}</p>
              {next === undefined ? null : (
                <button type="button" onClick={() => void loadMore(path, next)}>
                  {t('actions.load_more')}
                </button>
              )}
            </div>
          )}
          {moreFailure === undefined || next === undefined ? null : (
            <Failure error={moreFailure} onRetry={() => void loadMore(path, next)} />
          )}
        </>
      );
    }
  }

  // What came of a row's action stands with the row while it is shown, else above the list.
  const outcome = (
    <>
      {secrets.map((secret) => (
        <SecretOnce
          key={secret}
          secret={secret}
          onDismiss={() => setSecrets((held) => held.filter((other) => other !== secret))}
        />
      ))}
      {failure === undefined ? null : <Failure error={failure} />}
    </>
  );
  const detailsOf = (of: Beside & { kind: 'row' }) => (rowForms: readonly RowForm[]) => (
    <RowDetailView
      key={scopeOf(of.filters)}
      detail={panel.detail}
      row={of.row}
      id={of.row[idField]}
      context={context}
      filters={of.filters}
      forms={rowForms.filter((form) => offered(form.submit))}
      round={written}
      rereading={rereading}
      onReread={() => {
        setWritten((n) => n + 1);
        reload();
      }}
      onRead={(doc) => {
        // The list does not hold this row: what it is, is what its own read says.
        setShown((held) =>
          held?.kind === 'row' && held.at === undefined && isRow(doc) ? { ...held, row: doc, read: true } : held,
        );
      }}
    />
  );
  const offers = (
    <>
      {forms.map((form) => (
        <button
          key={form.action}
          type="button"
          className="text"
          onClick={(event) => {
            const opener = event.currentTarget;
            beside(() => setShown({ kind: 'form', form, opener }));
          }}
        >
          {form.submit === panel.create ? <Icon name="plus" /> : null}
          {t(`actions.${form.action}`)}
        </button>
      ))}
      <button type="button" className="text" aria-busy={rereading} onClick={reload}>
        <Icon name="refresh" />
        {t('actions.reload')}
      </button>
    </>
  );
  const items = shown?.kind === 'row' && shown.read ? itemsOf(shown.row, shown.filters) : [];
  const stateField = shown?.kind === 'row' ? ['state', 'status'].find((name) => scalar(shown.row[name]) !== '') : undefined;
  return (
    <>
      {lead ? <TitleActions>{offers}</TitleActions> : <div className="toolbar">{offers}</div>}
      {shown?.kind === 'row' ? null : outcome}
      <div className="list">
        <ListBar panel={panel} state={chosen} onChange={choose} />
        {body}
      </div>
      {shown?.kind === 'form' ? (
        <SidePanel
          key={shown.form.action}
          title={t(`actions.${shown.form.action}`)}
          opener={shown.opener}
          hold={formHolds}
          onClose={close}
        >
          <WriteForm
            actionKey={shown.form.action}
            submit={shown.form.submit}
            onDone={reload}
            onSecret={setFormHolds}
            lead
            context={context}
          />
        </SidePanel>
      ) : null}
      {shown?.kind === 'row' ? (
        <SidePanel
          key={shown.id}
          title={t('kit.detailOf', { name: scalar(shown.row['name']) || labelOf(shown.row, idFields) })}
          mark={stateField === undefined ? null : <Cell name={stateField} value={scalar(shown.row[stateField])} />}
          opener={shown.opener}
          hold={secrets.length > 0}
          onClose={close}
        >
          {outcome}
          {items.length === 0 ? null : (
            <>
              <h3>{t('kit.actions')}</h3>
              <div className="panel-actions">
                {items.map((item) => (
                  <button
                    key={item.key}
                    type="button"
                    className={item.danger === true ? 'danger' : undefined}
                    aria-label={item.name}
                    onClick={item.onSelect}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
            </>
          )}
          {panel.tabs === undefined ? (
            detailsOf(shown)(panel.rowForms ?? [])
          ) : (
            <RowTabs tabs={panel.tabs} id={scalar(shown.row[idField])} details={detailsOf(shown)} />
          )}
        </SidePanel>
      ) : null}
      <ConfirmDialog
        open={asking !== undefined}
        title={asking === undefined ? '' : t(`actions.${asking.action.key}`)}
        message={asking === undefined ? '' : t('kit.confirmRow', { id: labelOf(asking.row, idFields) })}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        onConfirm={() => asking !== undefined && void run(asking.action, asking.row, asking.filters)}
        onCancel={() => setAsking(undefined)}
      />
    </>
  );
}

function ReportView({ panel, given }: { panel: ReportPanel; given: Values | undefined }) {
  return <ParamGate path={panel.path} given={given}>{(context) => <ReportData panel={panel} context={context} />}</ParamGate>;
}

function ReportData({ panel, context }: { panel: ReportPanel; context: Readonly<Record<string, string>> }) {
  const { t } = useTranslation();
  const base = fillPath(panel.path, context);
  const [chosen, choose] = useListState(panel, false);
  const { filters, window: span } = chosen;
  const { state, reload } = useLoad(
    async (signal) => {
      const path = withQuery(base, { ...windowNow(panel.window, span), ...filters });
      return { path, reply: (await request<unknown>('GET', path, { signal })).data };
    },
    withQuery(base, { ...span, ...filters }),
  );
  let body: ReactNode;
  if (state.status === 'loading') body = <p role="status">{t('shell.loading')}</p>;
  else if (state.status === 'error') body = <Failure error={state.error} onRetry={reload} />;
  else body = <ReplyTables data={state.data.reply} caption={state.data.path} />;
  return (
    <>
      <ListBar panel={panel} state={chosen} onChange={choose} />
      {body}
    </>
  );
}

function SettingView({ panel, lead }: { panel: SettingPanel; lead: boolean }) {
  const writable = useOffered()(panel);
  return (
    <>
      <LicenseNotice feature={panel.widens} />
      <ParamGate path={panel.path}>
        {(context) => <SettingForm panel={panel} path={fillPath(panel.path, context)} writable={writable} lead={lead} />}
      </ParamGate>
    </>
  );
}

/** Sends the chosen bitmap as the raw body. The gateway sniffs the bytes and refuses SVG and
 * oversize files; its answer is shown as it is. */
function UploadView({ panel }: { panel: UploadPanel }) {
  const { t } = useTranslation();
  const offered = useOffered();
  const id = useId();
  const [failure, setFailure] = useState<unknown>(undefined);
  const [stored, setStored] = useState(false);
  if (!offered(panel)) {
    return <LicenseNotice feature={panel.widens} />;
  }

  async function send(file: File) {
    setFailure(undefined);
    setStored(false);
    const headers = new Headers({ 'content-type': 'application/octet-stream' });
    const token = readCsrfToken();
    if (token !== undefined) headers.set('x-csrf-token', token);
    try {
      const resp = await runtime.fetch(`${runtime.base}${panel.path}`, {
        method: 'PUT',
        headers,
        credentials: 'same-origin',
        body: await file.arrayBuffer(),
      });
      if (!resp.ok) throw await toApiError(resp);
      setStored(true);
    } catch (error) {
      setFailure(error);
    }
  }

  return (
    <div>
      <label htmlFor={id}>{t(`uploads.${panel.path.split('/').pop() ?? 'file'}`)}</label>
      <input
        id={id}
        type="file"
        accept="image/png,image/jpeg,image/gif,image/webp,image/x-icon"
        onChange={(event) => {
          const file = event.target.files?.[0];
          if (file !== undefined) void send(file);
        }}
      />
      {stored ? (
        <Notice level="ok" role="status">
          {t('kit.uploaded')}
        </Notice>
      ) : null}
      {failure === undefined ? null : <Failure error={failure} />}
    </div>
  );
}

/** One panel of a section. `lead` gives its button the solid look; a page has one at most. A list that is
 * `addressed` keeps in the address what was chosen of it. The path values in `given` are not asked for,
 * and a form starts with them. */
export function PanelView({
  panel,
  lead,
  addressed = false,
  given,
  onDone = () => undefined,
}: {
  panel: Panel;
  lead: boolean;
  addressed?: boolean;
  given?: Values;
  /** Told that the form was sent. */
  onDone?: () => void;
}) {
  const { t } = useTranslation();
  const offered = useOffered();
  switch (panel.kind) {
    case 'list':
      return <ListView panel={panel} lead={lead} addressed={addressed} given={given} />;
    case 'setting':
      return <SettingView panel={panel} lead={lead} />;
    case 'form':
      if (offered(panel.submit)) {
        return <WriteForm actionKey={panel.action} submit={panel.submit} onDone={onDone} lead={lead} given={given ?? {}} />;
      }
      return <LicenseNotice feature={panel.submit.widens} />;
    case 'upload':
      return <UploadView panel={panel} />;
    case 'integration_form':
      return <IntegrationForm panel={panel} lead={lead} />;
    case 'note':
      return <p>{t(panel.text)}</p>;
    case 'report':
      return <ReportView panel={panel} given={given} />;
    case 'widget':
      return <WidgetView panel={panel} />;
  }
}

