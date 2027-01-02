import { Fragment, createContext, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { Dispatch, FormEvent, KeyboardEvent, ReactNode, RefObject, SetStateAction } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';
import { Link, useSearchParams } from 'react-router-dom';

import { request, runtime } from '../../api/request';
import { readCsrfToken } from '../../auth/csrf';
import { useMe } from '../../auth/AuthProvider';
import { ConfirmDialog } from '../../components/ConfirmDialog';
import { JsonEditor, JsonInline, JsonText, JsonValue } from '../../components/Json';
import type { Covers } from '../../components/jsonCheck';
import { TableCaption, TableScroll, useNarrow } from '../../components/DataTable';
import { Icon } from '../../components/Icon';
import type { IconName } from '../../components/Icon';
import { RowMenu } from '../../components/RowMenu';
import type { MenuItem } from '../../components/RowMenu';
import { SidePanel, useSidePanel } from '../../components/SidePanel';
import { Copy, Text } from '../../components/Text';
import { ApiError, toApiError } from '../../api/errors';
import { heldPages, pageOpens } from '../../routes';
import { Block, TitleActions, TitleSlot } from '../../shell/Layout';
import { Failure, Notice, Reason, absentText } from './Failure';
import { JsonView, OnlyInJson, ViewSwitch, foundIn, showMistake, useFormOrJson } from './FormOrJson';
import { IntegrationForm } from './IntegrationForm';
import { outcomeText, outcomeTone } from '../custom/requestOutcome';
import type { LogRow } from '../custom/requestOutcome';
import { capital, clock, inWords, keyRow, keyStart, relativeTime, spanOf, wordsOf } from './cells';
import { wholeMoney } from './decimal';
import { ColumnPicker, ListBar, PAGE_SIZES, PageBar, Shortcuts, isNarrowed, useHiddenColumns, useOwnOrganization } from './ListBar';
import type { PageSize } from './ListBar';
import { LimitPolicyInput } from './LimitPolicyInput';
import { ListInput } from './ListInput';
import { SourcePicker } from './NamePicker';
import { openAddress, readAddress, writeAddress } from './listAddress';
import type { Addressed, ListState } from './listAddress';
import { ObjectPicker, WHOLE_ID, addsMember, fieldText, listNeeds, objectKindOf, useObjectNames, withValue } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';
import { ModelPicker, ProviderPicker, useProviders } from './ProviderPicker';
import type { CredentialOffer, DeploymentField, Provider, ProviderRegion } from './ProviderPicker';
import { SecretOnce } from './SecretOnce';
import { SectionScope, SettingForm, isConflict, useUnsaved } from './SettingForm';
import { isDoc, readAt, replay, same } from './settingDraft';
import { TimeInput } from './TimeInput';
import { useLoad } from './useLoad';
import type { Load } from './useLoad';
import { blockTitle, isThere, leadPanel } from './types';
import type {
  Field,
  FieldType,
  Filter,
  FormPanel,
  LinkPanel,
  ListPanel,
  Panel,
  PathOptions,
  ReportPanel,
  RowAction,
  RowDetail,
  RowForm,
  RowTab,
  SettingPanel,
  Submit,
  UploadPanel,
} from './types';
import { windowQuery } from './window';
import {
  ADDRESS,
  DAY,
  FieldError,
  accepted,
  addressIn,
  addressOf,
  addressed,
  applicable,
  applies,
  bodyFields,
  bodyOf,
  carried,
  contradicts,
  documentOf,
  fieldsIn,
  fillPath,
  filledIn,
  filledNow,
  fixedIn,
  hasTwoViews,
  heardLate,
  isEmail,
  isPart,
  isSecret,
  isService,
  keptNames,
  officialOf,
  paramsIn,
  paramsOf,
  pathParams,
  perform,
  placeholdersOf,
  prefill,
  providerNamed,
  readAfter,
  readOf,
  restOf,
  rewritten,
  rowBody,
  rowDocument,
  settled,
  sharedParts,
  takeBody,
  takeRow,
  unfit,
  untouched,
  versionOf,
  withAddress,
  withParam,
  withUsers,
  writtenBody,
} from './write';
import type { Addressed as AddressedForm, Body, Misfit, Read, ReadCredential, Taken, Taking, Values } from './write';
import { WidgetView } from '../widgets/WidgetView';

type Row = Record<string, unknown>;

/** Whether the caller is offered a write: it holds the permission it needs. */
function useOffered() {
  const { can } = useMe();
  return (submit: { needs?: string | undefined }) => submit.needs === undefined || can(submit.needs);
}

/** The way to the page where something new is made. */
function LinkView({ panel }: { panel: LinkPanel }) {
  const { t } = useTranslation();
  const offered = useOffered();
  return offered(panel) ? (
    <Link className="button text" to={panel.to}>
      <Icon name="plus" />
      {t(`actions.${panel.action}`)}
    </Link>
  ) : null;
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

const isPlain = (value: unknown): boolean => typeof value !== 'object' || value === null;

/** The columns of `rows`: those that are `wanted` or, when the page names none, what the rows hold as text,
 * with what they are of before how much it is. A column that is empty in every row is left out. */
function columnsOf(rows: readonly Row[], wanted: readonly string[] | undefined): string[] {
  if (wanted !== undefined) return [...wanted];
  const isFilled = (name: string) => rows.some((row) => scalar(row[name]) !== '');
  const isNumber = (name: string) => rows.every((row) => /^(-?\d+(\.\d+)?)?$/.test(scalar(row[name])));
  const names = Object.keys(rows[0] ?? {}).filter((name) => rows.every((row) => isPlain(row[name])) && isFilled(name));
  return [...names.filter((name) => !isNumber(name)), ...names.filter(isNumber)].slice(0, 8);
}

/** The name of a field, unlike an id, a day or a model that a value is kept by. */
const FIELD = /^[a-z][a-z0-9_]*$/;

/** The table of the `rows` of a report. They have no details to open, so all that they hold is in it, what
 * they are of before how much it is: an object that has the same fields in every row as a column of each.
 * A column that is empty in every row is left out. */
function reportTable(rows: readonly Row[]): { rows: Row[]; columns: string[] } {
  const held = [...new Set(rows.flatMap(Object.keys))];
  const alike = (name: string): readonly string[] | undefined => {
    const fields = rows.map((row) => (isRow(row[name]) ? Object.keys(row[name]) : []));
    const [first = []] = fields;
    const isSame = (of: readonly string[]) => of.length === first.length && of.every((field) => first.includes(field));
    return first.length > 0 && first.every((field) => FIELD.test(field)) && fields.every(isSame) ? first : undefined;
  };
  const parts = held.map((name) => ({ name, fields: alike(name) }));
  const taken = parts.flatMap(({ name, fields }) => fields ?? [name]);
  const columns = parts.flatMap(({ name, fields }) => {
    if (fields === undefined) return [{ name, of: (row: Row) => row[name] }];
    return fields.map((field) => ({
      name: taken.filter((other) => other === field).length > 1 ? `${name}_${field}` : field,
      of: (row: Row) => (isRow(row[name]) ? row[name][field] : undefined),
    }));
  });
  const flat = rows.map((row): Row => Object.fromEntries(columns.map(({ name, of }) => [name, of(row)])));
  const isFilled = (value: unknown) => (isPlain(value) ? scalar(value) !== '' : Object.keys(value as object).length > 0);
  const isNumber = (name: string) => flat.every((row) => /^(-?\d+(\.\d+)?)?$/.test(scalar(row[name])));
  const names = columns.map(({ name }) => name).filter((name) => flat.some((row) => isFilled(row[name])));
  return { rows: flat, columns: [...names.filter((name) => !isNumber(name)), ...names.filter(isNumber)] };
}

/** What someone may do, by what they may do it to: `names` are permissions, each a resource and an action. */
function PermissionTable({ label, names }: { label: string; names: readonly string[] }) {
  const { t, i18n } = useTranslation();
  const zh = i18n.language.startsWith('zh');
  const separator = zh ? '、' : ', ';
  const allowed = new Map<string, string[]>();
  for (const name of names) {
    const [resource = '', action = ''] = name.split(':');
    const actionKey = `permission_actions.${action}`;
    const actionLabel = i18n.exists(actionKey) ? t(actionKey) : action.replaceAll('_', ' ');
    allowed.set(resource, [...(allowed.get(resource) ?? []), actionLabel]);
  }
  return (
    <TableScroll label={label}>
      <table aria-label={label}>
        <thead>
          <tr>
            <th scope="col">{t('kit.resource')}</th>
            <th scope="col">{t('kit.allowed')}</th>
          </tr>
        </thead>
        <tbody>
          {[...allowed].map(([resource, actions]) => {
            const resourceKey = `resources.${resource}`;
            const resourceLabel = i18n.exists(resourceKey) ? t(resourceKey) : inWords(resource);
            const joined = actions.join(separator);
            return (
              <tr key={resource}>
                <td>
                  <Text>{resourceLabel}</Text>
                </td>
                <td>
                  <Text>{zh ? joined : capital(joined)}</Text>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </TableScroll>
  );
}

/** Whether `list` is one of permissions: each is a resource and an action. */
const arePermissions = (list: readonly unknown[]): boolean =>
  list.every((one) => typeof one === 'string' && /^[a-z_]+:[a-z_]+$/.test(one));

function useDocHeading() {
  const { t, i18n } = useTranslation();
  return (name: string): string => {
    const columnKey = `columns.${name}`;
    if (i18n.exists(columnKey)) return t(columnKey);
    if (!i18n.language.startsWith('en')) {
      const fieldKey = `fields.${name}`;
      if (i18n.exists(fieldKey)) return t(fieldKey);
      const base = name.replace(/_(id|at)$/, '');
      const objectKey = `objects.${base}`;
      if (i18n.exists(objectKey)) return t(objectKey);
    }
    return inWords(name);
  };
}

/** One value of a document. */
function DocumentValue({ name, value }: { name: string; value: unknown }) {
  const { t, i18n } = useTranslation();
  const plain = usePlain();
  const docHeading = useDocHeading();
  if (Array.isArray(value) && value.length > 0 && value.every(isPlain)) {
    if (arePermissions(value)) return <PermissionTable label={docHeading(name)} names={value.map(String)} />;
    return (
      <ul>
        {value.map((one, at) => (
          <li key={at}>
            <Text>{scalar(one)}</Text>
          </li>
        ))}
      </ul>
    );
  }
  if (isPlain(value) || Object.keys(value as object).length === 0) {
    if (!i18n.language.startsWith('en') && isState(name) && typeof value === 'string' && value !== '') {
      const stateKey = `states.${value}`;
      if (i18n.exists(stateKey)) return <Text>{t(stateKey)}</Text>;
    }
    return <Text>{plain(name, value) || t('kit.none')}</Text>;
  }
  return <JsonValue value={value} />;
}

/** A reply that is one document, not a list: each field and its value. */
function ReplyDocument({ data }: { data: unknown }) {
  const docHeading = useDocHeading();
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
            <Text>{docHeading(name)}</Text>
          </dt>
          <dd>
            <DocumentValue name={name} value={value} />
          </dd>
        </div>
      ))}
    </dl>
  );
}

export function FieldInput({
  field,
  value,
  onChange,
  invalid,
  note,
  kind = objectKindOf(field.name),
  members = false,
  byEmail = false,
  providers,
  kinds,
  beside = {},
  before,
  written,
  host = false,
  onHost = () => undefined,
  address,
}: {
  field: Field;
  value: string;
  onChange: (value: string) => void;
  invalid: boolean;
  /** Said of the field, under it. */
  note?: string | undefined;
  /** What it holds the id of, where more than its name says so; null for what is no id of the gateway. */
  kind?: ObjectKind | null | undefined;
  /** Whether it is a team that somebody is to be added to. */
  members?: boolean;
  /** Whether the email of a user is taken too. */
  byEmail?: boolean;
  /** The providers a `provider` is one of, as far as the form has read them. */
  providers?: Load<readonly Provider[]> | undefined;
  /** What a credential of each kind holds, as far as the form has read it. */
  kinds?: Load<readonly PayloadKind[]> | undefined;
  /** What the form holds of its other fields. */
  beside?: Values;
  /** What a form of something that is there started with. */
  before?: Values | undefined;
  /** What was written as JSON, while its provider is the one that was written. */
  written?: Values | undefined;
  /** Whether its payload is the identity of the gateway's own host. The form holds that, as it holds the values: the
   * control is not on show all the time. */
  host?: boolean;
  onHost?: (on: boolean) => void;
  /** What the form says of the address of an `endpoint`. */
  address?: AddressBeside;
}): ReactNode {
  const { t } = useTranslation();
  const id = useId();
  const chosen = (field.type ?? 'text') === 'text' ? (kind ?? undefined) : undefined;
  const label = t(fieldText(field.label ?? field.name, chosen));
  // Half a provider, while it is typed, is none.
  const listed = listedOf(providers);
  const provider = listed?.some((one) => one.id === beside['provider']) === true ? beside['provider'] : undefined;
  const alone = field.type === 'model' && field.ofProvider === true && listed !== undefined && provider === undefined;
  const hint = byEmail ? t('kit.byEmail') : (note ?? (alone ? t('kit.providerFirst') : undefined));
  const common = {
    'aria-invalid': invalid,
    'aria-describedby': hint === undefined ? undefined : `${id}-hint`,
    required: field.required === true,
  };
  const picked = {
    id,
    value,
    onChange,
    required: common.required,
    invalid,
    describedBy: common['aria-describedby'],
    placeholder: t(field.unset ?? (field.required === true ? 'kit.chooseOne' : 'kit.notSet')),
  };
  if (field.type === 'endpoint') {
    const chosenProvider = listed?.find((one) => one.id === beside['provider']);
    return <EndpointInput label={label} value={value} onChange={onChange} invalid={invalid} provider={chosenProvider} beside={address} />;
  }
  if (field.type === 'address') {
    // A credential that is there may name its provider by another of its names.
    const bound = providerNamed(listed, beside['allowed_provider']);
    const standsIn =
      bound === undefined ? undefined : bound.base_url === null ? t('kit.addressSuggested') : t('kit.addressDefault', { address: bound.base_url });
    const said = [note, standsIn, t('kit.addressCarried')].filter((text) => text !== undefined).join(' ');
    return <AddressInput provider={bound} value={value} onChange={onChange} required={common.required} invalid={invalid} note={said} />;
  }
  if (field.type === 'payload') {
    return (
      <PayloadInput
        field={field}
        label={label}
        value={value}
        onChange={onChange}
        invalid={invalid}
        providers={providers}
        kinds={kinds}
        beside={beside}
        host={host}
        onHost={onHost}
      />
    );
  }
  if (field.type === 'credential_kind') {
    return <CredentialKindInput field={field} label={label} value={value} onChange={onChange} invalid={invalid} ways={waysOf(beside, providers, kinds)} />;
  }
  if (field.type === 'provider_params') {
    return (
      <ProviderParamsInput
        name={field.name}
        value={value}
        onChange={onChange}
        providers={listed}
        beside={beside}
        before={before}
        written={written}
      />
    );
  }
  if (field.type === 'pairs') return <PairsInput value={value} onChange={onChange} />;
  if (field.type === 'list') {
    return (
      <ListInput
        name={field.name}
        label={label}
        // A list the gateway describes, as those of a credential, says of no list that its entries are out of.
        source={field.source ?? 'free'}
        value={value}
        onChange={onChange}
        required={common.required}
        invalid={invalid}
        note={note}
      />
    );
  }
  if (field.type === 'limits') {
    return (
      <LimitPolicyInput
        label={label}
        value={value}
        onChange={onChange}
        required={common.required}
        removable={field.clears === true}
        ofTag={field.ofTag === true}
        invalid={invalid}
        note={note}
      />
    );
  }
  let input: ReactNode;
  switch (field.type ?? 'text') {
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
    case 'long':
      input = (
        <textarea id={id} className="lines" value={value} onChange={(event) => onChange(event.target.value)} {...common} />
      );
      break;
    case 'json':
      input = (
        <JsonEditor
          id={id}
          value={value}
          onChange={onChange}
          required={common.required}
          describedBy={common['aria-describedby']}
          wrong={invalid ? t('kit.invalidField', { field: label }) : undefined}
        />
      );
      break;
    case 'secret_text':
      input = (
        <textarea
          id={id}
          className="masked"
          autoComplete="off"
          spellCheck={false}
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
    case 'day':
    case 'time':
      input = (
        <TimeInput
          id={id}
          value={value}
          onChange={onChange}
          instant={field.type === 'time'}
          required={common.required}
          invalid={invalid}
          describedBy={common['aria-describedby']}
        />
      );
      break;
    case 'name':
      input =
        typeof field.source === 'object' && 'names' in field.source ? (
          <SourcePicker {...picked} source={field.source} />
        ) : (
          <input id={id} type="text" value={value} onChange={(event) => onChange(event.target.value)} {...common} />
        );
      break;
    case 'model':
      input = <ModelPicker {...picked} provider={provider ?? (field.ofProvider === true ? undefined : '')} />;
      break;
    case 'provider':
      input = <ProviderPicker {...picked} providers={providers} />;
      break;
    case 'choice': {
      const known = field.options ?? [];
      // A value the console does not know yet is shown and kept all the same.
      const options = value === '' || known.includes(value) ? known : [...known, value];
      input = (
        <select id={id} value={value} onChange={(event) => onChange(event.target.value)} {...common}>
          {field.required !== true ? <option value="">{t('kit.notSet')}</option> : null}
          {field.required === true && value === '' ? <option value="">{t('kit.chooseOne')}</option> : null}
          {options.map((option) => (
            <option key={option} value={option}>
              {known.includes(option) ? t(`options.${field.name}.${option}`) : option}
            </option>
          ))}
        </select>
      );
      break;
    }
    default:
      input =
        chosen === undefined ? (
          <input id={id} type="text" value={value} onChange={(event) => onChange(event.target.value)} {...common} />
        ) : (
          <ObjectPicker
            key={chosen}
            {...picked}
            kind={chosen}
            members={members}
            byEmail={byEmail}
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
      {invalid && field.type !== 'json' ? (
        <p role="alert">
          {t('kit.invalidField', { field: label })}
          {field.type === 'provider' ? ` ${t('kit.fromList')}` : chosen === undefined ? null : ` ${t('kit.wholeId')}`}
        </p>
      ) : null}
    </div>
  );
}

/** The `fields` of a document that is one value of a form. That value is the document as JSON, with `fixed` in
 * it and with what it has that no field shows, and '' while there is nothing but what is fixed. */
function DocumentFields({
  fields,
  fixed,
  value,
  onChange,
  noteOf,
}: {
  fields: readonly Field[];
  fixed?: Readonly<Record<string, unknown>>;
  value: string;
  onChange: (value: string) => void;
  /** What is said of a field, under it. */
  noteOf?: (field: Field) => string | undefined;
}) {
  // What is typed is kept as it is: the document has no half a list. A value that was not made here replaces it.
  const [draft, setDraft] = useState(() => ({ value, values: fieldsIn(fields, value) }));
  if (draft.value !== value) setDraft({ value, values: fieldsIn(fields, value) });
  return applicable(fields, draft.values).map((field) => (
    <FieldInput
      key={field.name}
      field={field}
      value={draft.values[field.name] ?? ''}
      onChange={(next) => {
        const values = { ...draft.values, [field.name]: next };
        const left = applicable(fields, values);
        const gone = applicable(fields, draft.values).filter((one) => !left.includes(one));
        const made = documentOf(fields, values, fixed, restOf(fields, value, gone.map(({ name }) => name)));
        setDraft({ value: made, values });
        onChange(made);
      }}
      invalid={false}
      note={noteOf?.(field)}
      kind={null}
    />
  ));
}

/** What an address was made of: the official one it is, if any, and what was typed for the parts of that. */
interface AddressDraft {
  provider: Provider | undefined;
  value: string;
  region: ProviderRegion | undefined;
  parts: Values;
}

function draftOf(provider: Provider | undefined, value: string): AddressDraft {
  const official = provider === undefined ? undefined : officialOf(provider, value);
  return { provider, value, region: official?.region, parts: official?.parts ?? {} };
}

/** The address a `provider` is called at: one of its official ones, with the parts that differ between its
 * customers filled in, or any other. A part that is still missing stands in it as `{name}`. */
export function AddressInput({
  provider,
  value,
  onChange,
  required,
  invalid,
  note,
  asked = [],
}: {
  provider: Provider | undefined;
  value: string;
  onChange: (value: string) => void;
  required: boolean;
  /** Whether it was refused: what is wrong with it is marked. */
  invalid: boolean;
  /** Said of the address by the form, before what is said of the provider's. */
  note?: string | undefined;
  /** The parts that the form has a field of their own for. */
  asked?: readonly string[] | undefined;
}) {
  const { t, i18n } = useTranslation();
  const id = useId();
  // What is typed for a part is kept as it is, also where it cannot be one.
  const [draft, setDraft] = useState(() => draftOf(provider, value));
  if (draft.provider !== provider || draft.value !== value) setDraft(draftOf(provider, value));
  const { region, parts } = draft;
  const regions = provider?.regions ?? [];
  const template = region?.base_url ?? '';
  const names = placeholdersOf(template).filter((name) => !asked.includes(name));
  const isWrong = (name: string) => (invalid || (parts[name] ?? '') !== '') && !isPart(template, name, parts[name] ?? '');
  const own = `addressNotes.${provider?.id ?? ''}`;
  const notes = [note, i18n.exists(own) ? t(own) : undefined].filter((text) => text !== undefined);

  function fill(chosen: ProviderRegion, filled: Values) {
    const fitting = Object.entries(filled).filter(([name, part]) => isPart(chosen.base_url, name, part));
    const made = filledIn(chosen.base_url, Object.fromEntries(fitting));
    setDraft({ provider, value: made, region: chosen, parts: filled });
    onChange(made);
  }

  return (
    <>
      {regions.length === 0 ? null : (
        <div>
          <label htmlFor={id}>{t('fields.official_address')}</label>
          <select
            id={id}
            value={region?.id ?? ''}
            onChange={(event) => {
              const chosen = regions.find((one) => one.id === event.target.value);
              if (chosen === undefined) onChange('');
              else fill(chosen, {});
            }}
          >
            {regions.map((one) => (
              <option key={one.id} value={one.id}>
                {`${one.name} · ${one.id}`}
              </option>
            ))}
            <option value="">{t('kit.customAddress')}</option>
          </select>
        </div>
      )}
      {region === undefined
        ? null
        : names.map((name) => (
            <FieldInput
              key={name}
              field={{ name, label: `address_part.${name}`, required: true }}
              value={parts[name] ?? ''}
              onChange={(next) => fill(region, { ...parts, [name]: next })}
              invalid={isWrong(name)}
              note={isWrong(name) ? t('kit.onlyThisPart') : undefined}
              kind={null}
            />
          ))}
      <FieldInput
        field={{ name: 'base_url', label: 'address', required }}
        value={value}
        onChange={onChange}
        invalid={invalid && !names.some(isWrong)}
        note={notes.length === 0 ? undefined : notes.join(' ')}
        kind={null}
      />
    </>
  );
}

const SERVICE: readonly Field[] = [
  { name: 'scheme', type: 'choice', options: ['http', 'https'], required: true },
  { name: 'service_host', required: true },
  { name: 'port', type: 'number', required: true },
  { name: 'allowed_cidrs', type: 'list', required: true },
  { name: 'path_prefix' },
  { name: 'selection', type: 'choice', options: ['round_robin', 'session_affinity'] },
  { name: 'refresh_secs', type: 'number' },
  { name: 'idle_evict_secs', type: 'number' },
  { name: 'dns_timeout_ms', type: 'number' },
];
const ENDPOINT_KIND: Field = { name: 'endpoint_kind', type: 'choice', options: ['url', 'k8s_service'], required: true };
const NO_SERVICE = JSON.stringify({ kind: 'k8s_service' });

/** What the form of a deployment says beside its address. */
interface AddressBeside {
  /** The parts of the address that the form has a field of their own for. */
  asked: readonly string[];
  /** Said of the address itself. */
  note: string | undefined;
  /** What the address has to do with the credential. */
  said: string | undefined;
  /** Takes the address of the credential, where that is another. */
  onAccept: (() => void) | undefined;
}

/** Where a deployment is: at a URL, which most `provider`s have one of for everybody, or behind a service of the
 * gateway's own cluster, which no organization can name. */
function EndpointInput({
  label,
  value,
  onChange,
  invalid,
  provider,
  beside,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  invalid: boolean;
  provider: Provider | undefined;
  beside: AddressBeside | undefined;
}) {
  const { t } = useTranslation();
  const { organization } = useMe();
  const id = useId();
  const said = useRef<HTMLParagraphElement>(null);
  const service = isService(value);
  /** Makes it one of `kind`: what the other has a control for is gone, and what had none there stays. */
  function change(kind: string) {
    const other = service ? SERVICE : ADDRESS;
    const rest = restOf(other, value, other.map(({ name }) => name));
    if (kind === 'k8s_service') onChange(JSON.stringify({ ...rest, kind }));
    else onChange(addressOf(addressIn(value) || (provider?.base_url ?? ''), rest));
  }
  return (
    <fieldset>
      <legend>{label}</legend>
      {organization !== undefined && !service ? null : (
        <FieldInput
          field={ENDPOINT_KIND}
          value={service ? 'k8s_service' : 'url'}
          onChange={change}
          invalid={false}
        />
      )}
      {service ? (
        <DocumentFields
          key="service"
          fields={SERVICE}
          fixed={{ kind: 'k8s_service' }}
          value={value}
          onChange={(next) => onChange(next === '' ? NO_SERVICE : next)}
        />
      ) : (
        <AddressInput
          provider={provider}
          value={addressIn(value)}
          onChange={(address) => onChange(withAddress(value, address))}
          required
          invalid={invalid}
          note={beside?.note}
          asked={beside?.asked}
        />
      )}
      {beside?.said === undefined ? null : (
        <div>
          <p id={id} role="status" tabIndex={-1} ref={said} className="hint">
            {beside.said}
          </p>
          {beside.onAccept === undefined ? null : (
            <button
              type="button"
              aria-describedby={id}
              onClick={() => {
                // The button is gone once it was used, and the focus with it.
                said.current?.focus();
                beside.onAccept?.();
              }}
            >
              {t('actions.use_credential_address')}
            </button>
          )}
        </div>
      )}
    </fieldset>
  );
}

/** One field of the payload of a credential, as the gateway describes it. */
interface PayloadField {
  name: string;
  input: 'text' | 'long' | 'list' | 'pairs' | 'choice';
  /** Whether it has to be there; `own_identity` is what the identity of the gateway's own host stands for. */
  need: 'required' | 'own_identity' | 'optional';
  secret: boolean;
  options: readonly string[];
  /** The option of another field that it goes with. */
  only_with: { field: string; option: string } | null;
}

/** What a credential of a kind holds. */
interface PayloadKind {
  kind: string;
  /** Whether a new one can be made. */
  creatable: boolean;
  /** Whether no organization can own one. */
  gateway_only: boolean;
  /** Whether something other than a provider uses one. */
  general: boolean;
  /** Whether it is only sent to the origins it names. */
  needs_origins: boolean;
  fields: readonly PayloadField[];
}

const KINDS = '/admin/v1/meta/credential-kinds';

/** What a credential of each kind holds; it is not read until it is `wanted`. */
function useKinds(wanted: boolean): Load<readonly PayloadKind[]> {
  return useLoad(
    async (signal) => (wanted ? (await request<{ kinds: PayloadKind[] }>('GET', KINDS, { signal })).data.kinds : []),
    wanted ? KINDS : '',
  ).state;
}

const isFilled = (value: string | undefined): boolean => (value ?? '').trim() !== '';

/** What a credential can be: of these kinds; of any, where the gateway does not say (`unread`); or not known while
 * that is read, or while half a provider is typed (`unnamed`). */
type Ways = { status: 'loading' | 'unread' | 'unnamed' } | { status: 'ready'; kinds: readonly string[] };

/** What a credential of the provider and the organization in `values` can be. Without a provider it is one for
 * something else that the gateway calls, unless the providers cannot be read. */
function waysOf(values: Values, providers: Load<readonly Provider[]> | undefined, kinds: Load<readonly PayloadKind[]> | undefined): Ways {
  const name = values['allowed_provider'];
  if (kinds === undefined || kinds.status === 'loading' || (isFilled(name) && providers?.status === 'loading')) return { status: 'loading' };
  const known = kinds.status === 'ready' ? kinds.data : undefined;
  // Nobody makes one here, or none for an organization.
  const isClosed = ({ creatable, gateway_only }: PayloadKind) => !creatable || (gateway_only && isFilled(values['owner_org_id']));
  const listed = isFilled(name) ? listedOf(providers) : undefined;
  if (listed !== undefined) {
    const offers = listed.find(({ id }) => id === name)?.credentials;
    if (offers === undefined) return { status: 'unnamed' };
    const closed = known?.filter(isClosed).map(({ kind }) => kind) ?? [];
    return { status: 'ready', kinds: offers.map(({ kind }) => kind).filter((kind) => !closed.includes(kind)) };
  }
  if (known === undefined) return { status: 'unread' };
  const open = known.filter((one) => !isClosed(one) && (one.general || providers?.status === 'error'));
  return { status: 'ready', kinds: open.map(({ kind }) => kind) };
}

/** The kind a credential is of, out of the `ways` it can be: the one that is `chosen`, or the only one there is. */
function kindOutOf(ways: Ways, chosen = ''): string {
  if (ways.status === 'unread') return chosen;
  if (ways.status !== 'ready') return '';
  return ways.kinds.includes(chosen) ? chosen : ways.kinds.length === 1 ? (ways.kinds[0] ?? '') : '';
}

/** What a credential is, out of the `ways` it can be. Where there is one, nothing is asked. */
function CredentialKindInput({
  field,
  label,
  value,
  onChange,
  invalid,
  ways,
}: {
  field: Field;
  label: string;
  value: string;
  onChange: (value: string) => void;
  invalid: boolean;
  ways: Ways;
}) {
  const { t } = useTranslation();
  const id = useId();
  if (ways.status === 'unread') {
    return <FieldInput field={{ ...field, type: 'text' }} value={value} onChange={onChange} invalid={invalid} />;
  }
  if (ways.status === 'ready' && ways.kinds.length === 1) return null;
  return (
    <fieldset>
      <legend className="required">{label}</legend>
      {ways.status === 'loading' ? <p className="hint">{t('shell.loading')}</p> : null}
      {ways.status === 'unnamed' ? <p className="hint">{t('kit.credentialFor')}</p> : null}
      {ways.status !== 'ready'
        ? null
        : ways.kinds.map((kind) => (
            <div key={kind} className="check">
              <input
                id={`${id}-${kind}`}
                type="radio"
                name={id}
                required
                checked={value === kind}
                onChange={() => onChange(kind)}
              />
              <label htmlFor={`${id}-${kind}`}>{t(`options.kind.${kind}`)}</label>
            </div>
          ))}
      {invalid ? <p role="alert">{t('kit.invalidField', { field: label })}</p> : null}
    </fieldset>
  );
}

/** What says why there is no credential to make for a provider, by whose its calls go out with. */
const NO_CREDENTIAL: Readonly<Record<Provider['caller_credential'], string>> = {
  deployment: 'kit.noCredential',
  personal_connection: 'kit.ownAccounts',
  delegated_oauth: 'kit.callerAuthorization',
};

/** The document of a payload with nothing in it: the credential is the identity of the gateway's own host,
 * which no organization can have. */
const OF_THE_HOST = '{}';

/** Whether the identity of the host stands for a field of a payload. */
const isKey = ({ secret, need }: Pick<PayloadField, 'secret' | 'need'>): boolean => secret || need === 'own_identity';

/** The `fields` of a payload as the form asks for them: of what its provider takes for one (`choices`) only that,
 * and nothing where that is a single value, which is `fixed`. Where the payload is that `ofHost`, its identity
 * stands for every secret. */
function payloadFields(fields: readonly PayloadField[], choices: CredentialOffer['choices'], ofHost: boolean) {
  const fixed = Object.fromEntries(Object.entries(choices).flatMap(([name, taken]) => (taken.length === 1 ? [[name, taken[0] ?? '']] : [])));
  const asked = fields.flatMap(({ name, input, need, secret, options, only_with }): Field[] => {
    const settled = only_with === null ? undefined : fixed[only_with.field];
    if (name in fixed || (ofHost && isKey({ secret, need })) || (settled !== undefined && settled !== only_with?.option)) return [];
    const taken = choices[name];
    const type: FieldType = taken !== undefined ? 'choice' : !secret ? input : input === 'text' ? 'password' : input === 'long' ? 'secret_text' : input;
    return [
      {
        name,
        label: `credential.${name}`,
        type,
        required: need !== 'optional',
        options: taken ?? options,
        ...(only_with === null || settled !== undefined ? {} : { onlyWith: only_with }),
      },
    ];
  });
  return { asked, fixed };
}

/** The kind of the credential that is `beside` its payload, as the gateway describes it, and what its provider takes of
 * that kind. */
function kindBeside(beside: Values, providers: Load<readonly Provider[]> | undefined, kinds: Load<readonly PayloadKind[]> | undefined) {
  const kind = beside['kind'] ?? '';
  return {
    known: kinds?.status === 'ready' ? kinds.data.find((one) => one.kind === kind) : undefined,
    offer: providerNamed(listedOf(providers), beside['allowed_provider'])?.credentials.find((one) => one.kind === kind),
  };
}

/** The fields of the payload of the credential that is `beside` it, the keys that the identity of the host can stand
 * for among them, and what is fixed in it. Undefined while the payload is one text, as nobody knows what is in it. */
function payloadOf(beside: Values, providers: Load<readonly Provider[]>, kinds: Load<readonly PayloadKind[]>) {
  const { known, offer } = kindBeside(beside, providers, kinds);
  if (known === undefined && (kinds.status !== 'ready' || isFilled(beside['kind']))) return undefined;
  return payloadFields(known?.fields ?? [], offer?.choices ?? {}, false);
}

/** What a credential holds, by the fields that the gateway names for its kind, as the provider and the owner that
 * are `beside` it have them. When it does not say, the payload is written as JSON, as masked as its fields would be. */
function PayloadInput({
  field,
  label,
  value,
  onChange,
  invalid,
  providers,
  kinds,
  beside,
  host,
  onHost,
}: {
  field: Field;
  label: string;
  value: string;
  onChange: (value: string) => void;
  invalid: boolean;
  providers: Load<readonly Provider[]> | undefined;
  kinds: Load<readonly PayloadKind[]> | undefined;
  beside: Values;
  /** Whether the reader said that it is the identity of the host. */
  host: boolean;
  onHost: (on: boolean) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const kind = beside['kind'] ?? '';
  const { known, offer } = kindBeside(beside, providers, kinds);
  const canBeHost = !isFilled(beside['owner_org_id']) && known?.fields.some(({ need }) => need === 'own_identity') === true;
  const keys = known?.fields.filter(isKey).map(({ name }) => name) ?? [];
  const hasKey = () => keys.some((name) => (readAt(JSON.parse(value), name) ?? null) !== null);
  // An empty payload says that it is, and a key that it is not. What goes with either says nothing, so that is held.
  const isHost = canBeHost && value !== '' && (value === OF_THE_HOST || (host && !hasKey()));
  useEffect(() => {
    if (host !== isHost) onHost(isHost);
  }, [host, isHost]);
  const fieldsOf = (ofHost: boolean) => payloadFields(known?.fields ?? [], offer?.choices ?? {}, ofHost);
  const { asked, fixed } = useMemo(() => fieldsOf(isHost), [known, offer, isHost]);
  if (kinds?.status === 'error' || (kinds?.status === 'ready' && kind !== '' && known === undefined)) {
    return <FieldInput field={{ ...field, type: 'secret_text' }} value={value} onChange={onChange} invalid={invalid} />;
  }
  return (
    <fieldset>
      <legend>{label}</legend>
      {kind === '' ? <p className="hint">{t('kit.kindFirst')}</p> : null}
      {kind !== '' && known === undefined ? <p className="hint">{t('shell.loading')}</p> : null}
      {canBeHost ? (
        <div className="check">
          <input
            id={id}
            type="checkbox"
            checked={isHost}
            onChange={({ target }) => {
              // What goes with the identity of the host goes with keys too, but no key with that.
              const { asked: both, fixed: settled } = fieldsOf(true);
              const left = documentOf(both, fieldsIn(both, value), settled, restOf(both, value, keys));
              onHost(target.checked);
              onChange(left === '' && target.checked ? OF_THE_HOST : left);
            }}
          />
          <label htmlFor={id}>{t('kit.hostIdentity')}</label>
        </div>
      ) : null}
      <DocumentFields
        key={`${kind} ${String(isHost)}`}
        fields={asked}
        fixed={fixed}
        value={value}
        onChange={(next) => onChange(next === '' && isHost ? OF_THE_HOST : next)}
        noteOf={(one) => (offer?.access_token === true && one.type === 'password' ? t('kit.accessToken') : undefined)}
      />
      {invalid ? <p role="alert">{t('kit.invalidField', { field: label })}</p> : null}
    </fieldset>
  );
}

/** The parameters in the document `params` that do not go with the `provider` of a deployment which was
 * `before`: those it has no use for, of what that one took and of what was filled in since. */
function unused(params: string, provider: Provider, before: { params: string; provider: Provider | undefined }): readonly string[] {
  const names = ({ deployment_fields }: Provider) => deployment_fields.map(({ name }) => name);
  const [taken, former, was] = [names(provider), before.provider === undefined ? [] : names(before.provider), paramsIn(before.params)];
  return Object.keys(paramsIn(params)).filter((name) => !taken.includes(name) && (former.includes(name) || !Object.hasOwn(was, name)));
}

/** `values` as they are sent: without the parameters that do not go with the provider. */
function withoutUnused(fields: readonly Field[], values: Values, before: Values, providers: readonly Provider[] | undefined): Values {
  const name = fields.find(({ type }) => type === 'provider_params')?.name;
  const provider = providerNamed(providers, values['provider']);
  if (name === undefined || provider === undefined) return values;
  const params = values[name] ?? '';
  const was = { params: before[name] ?? '', provider: providerNamed(providers, before['provider']) };
  return { ...values, [name]: unused(params, provider, was).reduce((held, one) => withParam(held, one, ''), params) };
}

/** What a deployment tells its provider, by the parameters that one has: what few of them need is folded away.
 * Whatever else the document holds stays in it, and is named. */
function ProviderParamsInput({
  name,
  value,
  onChange,
  providers,
  beside,
  before,
  written,
}: {
  name: string;
  value: string;
  onChange: (value: string) => void;
  providers: readonly Provider[] | undefined;
  beside: Values;
  before: Values | undefined;
  /** What was written as JSON is kept like what was there `before`, and stands for it here. */
  written: Values | undefined;
}) {
  const { t } = useTranslation();
  // What was filled in elsewhere is not folded away. The reader can do that, and what is filled in here changes nothing.
  const [seen, setSeen] = useState({ value, given: value });
  if (seen.value !== value) setSeen({ value, given: value });
  const provider = providerNamed(providers, beside['provider']);
  if (provider === undefined) return null;
  const held = paramsIn(value);
  const from = written ?? before;
  const was = { params: from?.[name] ?? '', provider: providerNamed(providers, from?.['provider']) };
  const dropped = unused(value, provider, was);
  const taken = provider.deployment_fields;
  const kept = Object.keys(held).filter((one) => !dropped.includes(one) && !taken.some((param) => param.name === one));
  if (taken.length + dropped.length + kept.length === 0) return null;
  // A deployment from before they were asked for can be changed in everything else.
  const asks = before === undefined || value !== (before[name] ?? '') || beside['provider'] !== before['provider'];
  const isOpen = (param: DeploymentField) => param.name in paramsIn(was.params) || param.name in paramsIn(seen.given);
  const folded = taken.filter(({ need }) => need === 'feature' || need === 'optional');
  const input = ({ name: one, input: type, options, need }: DeploymentField) => (
    <FieldInput
      key={one}
      field={{ name: one, label: `param.${one}`, type, options, required: asks && need === 'required' }}
      value={held[one] ?? ''}
      onChange={(next) => {
        const made = withParam(value, one, next);
        setSeen({ ...seen, value: made });
        onChange(made);
      }}
      invalid={false}
      note={need === 'conditional' || need === 'feature' ? t(`paramNotes.${one}`) : undefined}
      kind={null}
    />
  );
  return (
    <fieldset>
      <legend>{t('kit.paramsOf', { provider: provider.display_name })}</legend>
      {taken.filter((param) => !folded.includes(param)).map(input)}
      {folded.length === 0 ? null : (
        <details open={folded.some(isOpen)}>
          <summary>
            {t('kit.moreParams', { n: folded.length })}
            <Icon name="chevron" />
          </summary>
          <div>{folded.map(input)}</div>
        </details>
      )}
      {kept.length === 0 ? null : <p className="hint">{t('kit.paramsKept', { names: kept.join(', ') })}</p>}
      {dropped.length === 0 ? null : <p className="hint">{t('kit.paramsDropped', { names: dropped.join(', ') })}</p>}
    </fieldset>
  );
}

const PAIR_NAME: Field = { name: 'name', label: 'secret_name', required: true };
const PAIR_VALUE: Field = { name: 'value', label: 'secret_value', type: 'password', required: true };
const NO_PAIR: readonly (readonly [string, string])[] = [['', '']];

/** Secrets by their names. The value is their object as JSON, without those that are still blank, and '' while one
 * of them is only half filled in or has the name of another, which is a mistake of its control. */
function PairsInput({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  const box = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState(() => ({ value, pairs: pairsIn(value) }));
  if (draft.value !== value) setDraft({ value, pairs: pairsIn(value) });
  const taken = (at: number) => draft.pairs.slice(0, at).some(([name]) => isFilled(name) && name === draft.pairs[at]?.[0]);
  // What is wrong with each of the controls, in their order.
  const wrong = draft.pairs.flatMap(([name, held], at) => [
    taken(at) ? t('kit.secretTwice') : held !== '' && !isFilled(name) ? t('kit.wholeSecret') : '',
    held === '' && isFilled(name) ? t('kit.wholeSecret') : '',
  ]);
  useEffect(() => {
    box.current?.querySelectorAll('input').forEach((input, at) => input.setCustomValidity(wrong[at] ?? ''));
  });
  function change(pairs: readonly (readonly [string, string])[]) {
    const filled = pairs.filter(([name, held]) => isFilled(name) || held !== '');
    const whole = filled.every(([name, held]) => isFilled(name) && held !== '') && new Set(filled.map(([name]) => name)).size === filled.length;
    const made = whole && filled.length > 0 ? JSON.stringify(Object.fromEntries(filled)) : '';
    setDraft({ value: made, pairs });
    onChange(made);
  }
  return (
    <div ref={box} className="pairs">
      {draft.pairs.map(([name, held], at) => (
        <div key={at} role="group" aria-label={t('kit.secretAt', { at: at + 1 })}>
          <FieldInput
            field={PAIR_NAME}
            value={name}
            onChange={(next) => change(draft.pairs.with(at, [next, held]))}
            invalid={taken(at)}
            kind={null}
          />
          <FieldInput field={PAIR_VALUE} value={held} onChange={(next) => change(draft.pairs.with(at, [name, next]))} invalid={false} />
          {draft.pairs.length === 1 ? null : (
            <button type="button" onClick={() => change(draft.pairs.toSpliced(at, 1))}>
              {t('actions.remove')}
            </button>
          )}
        </div>
      ))}
      <button type="button" onClick={() => change([...draft.pairs, ...NO_PAIR])}>
        {t('actions.add_another')}
      </button>
    </div>
  );
}

const pairsIn = (text: string): readonly (readonly [string, string])[] =>
  text === '' ? NO_PAIR : Object.entries(JSON.parse(text) as Record<string, string>);

/** `held` after its `changed` became what it is in `values`, with what goes along with it. What a credential
 * holds is of the provider and the kind it was filled in for, and its address of the provider. The identity of the
 * `host` is of no organization. */
function followed(
  fields: readonly Field[],
  changed: Field,
  held: AddressedForm,
  values: Values,
  providers: Load<readonly Provider[]>,
  kinds: Load<readonly PayloadKind[]>,
  host: boolean,
): AddressedForm {
  const before = held.values;
  const next = { ...held, values };
  const payload = fields.find(({ type }) => type === 'payload')?.name;
  const kind = fields.find(({ type }) => type === 'credential_kind')?.name;
  if (payload === undefined || kind === undefined) return addressed(fields, changed, before, next, listedOf(providers));
  const address = fields.find(({ type }) => type === 'address')?.name;
  const owned = changed.name === 'owner_org_id';
  if (values[changed.name] === before[changed.name] || (changed.type !== 'provider' && changed.name !== kind && !owned)) return next;
  // The only kind there was for one owner stays the one it is when there are more for another.
  const only = owned ? kindOutOf(waysOf(before, providers, kinds), values[kind]) : '';
  const chosen = only === '' ? (values[kind] ?? '') : only;
  const ways = waysOf(values, providers, kinds);
  const lost = ways.status === 'ready' && chosen !== '' && !ways.kinds.includes(chosen);
  const left = changed.type === 'provider' && address !== undefined ? { [address]: '' } : {};
  const kept = owned && !lost && !(host && isFilled(values['owner_org_id']));
  return { ...held, values: { ...values, [kind]: lost ? '' : chosen, ...(kept ? {} : { [payload]: '' }), ...left } };
}

/** Reads the credential that is chosen for a deployment, where that is asked for, and has `update` take in its
 * address. Only what is said of the credential that is chosen now counts. `reading` says that it is not there yet.
 * While the form `isWritten` over as JSON, an answer waits: it is for what the form holds, and not for what is written.
 * An address that was refused is no longer `setInvalid` once it is another. */
function useCredentialAddress(
  fields: readonly Field[],
  held: AddressedForm,
  providers: Load<readonly Provider[]>,
  isWritten: boolean,
  update: (next: (held: AddressedForm) => AddressedForm) => void,
  setInvalid: Dispatch<SetStateAction<string | undefined>>,
): { beside: AddressBeside; reading: boolean; takeIn: (values: Values, made: Values) => AddressedForm } {
  const { t } = useTranslation();
  const chosen = held.values['credential_id'] ?? '';
  const id = held.asks && WHOLE_ID.test(chosen) ? chosen : '';
  const { state } = useLoad(async (signal) => {
    if (id === '') return undefined;
    const { data } = await request<ReadCredential>('GET', fillPath('/admin/v1/credentials/{id}', { id }), { signal });
    return { id, credential: data };
  }, id);
  // For a moment after another is chosen, the answer that is there is still the one of the last.
  const credential = state.status === 'ready' && state.data?.id === id ? state.data.credential : undefined;
  const listed = listedOf(providers);
  /** Whether there is an answer that the form did not take in yet. */
  const waits = useRef(false);
  useLayoutEffect(() => {
    waits.current = credential !== undefined;
  }, [credential, listed, held.values['provider']]);
  // Before anything is shown of the answer: the form can be sent again with it.
  useLayoutEffect(() => {
    if (credential === undefined || isWritten || !waits.current) return;
    waits.current = false;
    update((now) => carried(fields, now, credential, listed));
  }, [credential, listed, held.values['provider'], isWritten]);
  const endpoint = fields.find(({ type }) => type === 'endpoint')?.name ?? '';
  const there = held.values[endpoint] ?? '';
  useEffect(() => setInvalid((wrong) => (wrong === endpoint ? undefined : wrong)), [there]);

  const provider = providerNamed(listed, held.values['provider']);
  const asked = provider === undefined ? [] : sharedParts(fields, provider);
  const params = paramsOf(fields, held.values);
  const missing = placeholdersOf(addressIn(there)).filter((name) => asked.includes(name));
  const empty = missing.filter((name) => !isFilled(params[name]));
  const notes = [
    ...(empty.length === 0 ? [] : [t('kit.partOfParameter', { names: empty.map((name) => t(`fields.param.${name}`)).join(', ') })]),
    ...(empty.length === missing.length ? [] : [t('kit.onlyThisPart')]),
  ];
  const from = filledNow(fields, held)?.name;
  const reading = id !== '' && (providers.status === 'loading' || (credential === undefined && state.status !== 'error'));
  // Whose address it is cannot be told where the providers could not be read.
  const isUnknown = credential !== undefined && listed === undefined && isFilled(held.values['provider']);
  const said = () => {
    if (reading) return t('kit.addressReading');
    if (id !== '' && state.status === 'error') return t('kit.addressUnread');
    if (held.offered !== undefined) return t('kit.addressDiffers', held.offered);
    if (from !== undefined) return t('kit.addressFrom', { name: from });
    return isUnknown ? t('kit.addressUnread') : undefined;
  };
  return {
    beside: {
      asked,
      note: notes.length === 0 ? undefined : notes.join(' '),
      said: said(),
      onAccept: held.offered === undefined ? undefined : () => update((now) => accepted(fields, now, listed)),
    },
    reading,
    /** What the form holds once `values` came into it out of the JSON that was written over what it `made`. An answer
     * that came meanwhile fills nothing in any more: its address is offered beside the one there is. Where there is
     * none, that credential is read again when it is chosen again. */
    takeIn: (values, made) => {
      const next = rewritten(fields, { ...held, values: made }, values);
      // Where the JSON says something else of it, nothing is asked for any more.
      const isLate = next.asks && credential !== undefined && waits.current;
      const { filled, carries, offered, asks } = isLate ? heardLate(fields, next, credential, listed) : next;
      return { values, filled, carries, offered, asks: asks && credential === undefined };
    },
  };
}

/** Refuses a name that is still being typed where one of `fields` asks for the id of an object, or for one of
 * the `providers`. */
function requireWholeIds(fields: readonly Field[], values: Values, providers: readonly Provider[] | undefined, path = ''): void {
  for (const field of fields) {
    const value = values[field.name] ?? '';
    if (field.type === 'provider' && value.trim() !== '' && providers?.some(({ id }) => id === value) === false) {
      throw new FieldError(field.name);
    }
    if ((field.type ?? 'text') !== 'text' || value.trim() === '' || WHOLE_ID.test(value)) continue;
    if (objectKindOf(field.name, path, values) !== undefined) throw new FieldError(field.name);
  }
}

const asksProvider = (fields: readonly Field[]): boolean =>
  fields.some(({ type }) => type === 'provider' || type === 'address' || type === 'payload' || type === 'provider_params');

const asksPayload = (fields: readonly Field[]): boolean => fields.some(({ type }) => type === 'payload');

/** The providers, once they are read. */
const listedOf = (providers: Load<readonly Provider[]> | undefined): readonly Provider[] | undefined =>
  providers?.status === 'ready' ? providers.data : undefined;

/** The `fields` of a form with what `values` hold, as they are where it makes a credential: of the only kind
 * there is, with the addresses that kind needs, or none beyond the provider that takes no credential, and why
 * (`none`). An address is asked for only of a provider that takes one. Those of any other form are as they were. */
function credentialForm(
  t: TFunction,
  fields: readonly Field[],
  values: Values,
  providers: Load<readonly Provider[]>,
  kinds: Load<readonly PayloadKind[]>,
): { fields: readonly Field[]; values: Values; notes: Readonly<Record<string, string | undefined>>; none?: string } {
  const at = fields.findIndex(({ type }) => type === 'credential_kind');
  const asked = fields[at];
  if (asked === undefined) return { fields, values, notes: {} };
  const ways = waysOf(values, providers, kinds);
  const kind = kindOutOf(ways, values[asked.name]);
  const provider = listedOf(providers)?.find(({ id }) => id === values['allowed_provider']);
  const named = provider === undefined ? undefined : t('kit.onlyForProvider', { provider: provider.display_name });
  if (provider !== undefined && ways.status === 'ready' && ways.kinds.length === 0) {
    const none = t(NO_CREDENTIAL[provider.caller_credential], { provider: provider.display_name });
    return { fields: fields.slice(0, at).filter(({ type }) => type !== 'address'), values, notes: {}, none };
  }
  const needsOrigins = kinds.status === 'ready' && kinds.data.find((one) => one.kind === kind)?.needs_origins === true;
  return {
    // What it holds is not asked for before it is known what that can be.
    fields: fields
      .filter(({ type }) => type !== 'payload' || ways.status === 'ready' || ways.status === 'unread')
      .filter(({ type }) => type !== 'address' || provider !== undefined)
      .map((field) => (field.name === 'allowed_origins' ? { ...field, required: needsOrigins } : field)),
    values: { ...values, [asked.name]: kind },
    notes: { allowed_provider: named, allowed_origins: needsOrigins ? t('kit.needsOrigins') : undefined },
  };
}

/** The first of the `fields` of a document that has something in `doc` it cannot hold, or that is wrong `within` it. */
function misfitIn(fields: readonly Field[], doc: Body, within?: Taking['within']): Misfit | undefined {
  for (const field of fields) {
    const value = doc[field.name] ?? null;
    const expected = value === null ? undefined : unfit(field, value);
    if (expected !== undefined) return { path: field.name, expected };
    const inner = isDoc(value) ? within?.(field, value) : undefined;
    if (inner !== undefined) return inner;
  }
  return undefined;
}

/** What is wrong inside of an address, of what a credential holds, or of the parameters of a deployment, by what is
 * `beside` it. A field that has no control as things are is looked into as well: it has one as soon as another kind or
 * option is chosen, and then it is too late to say so. */
const withinOf =
  (beside: Values, providers: Load<readonly Provider[]>, kinds: Load<readonly PayloadKind[]>): NonNullable<Taking['within']> =>
  (field, value) => {
    const inside = (found: Misfit | undefined): Misfit | undefined => found && { ...found, path: `${field.name}.${found.path}` };
    switch (field.type) {
      case 'endpoint':
        if (value['kind'] !== 'url' && value['kind'] !== 'k8s_service') return inside({ path: 'kind', expected: 'address_kind' });
        return inside(misfitIn([...ADDRESS.map((field): Field => ({ ...field, type: 'address' })), ...SERVICE], value));
      case 'payload': {
        const holds = payloadOf(beside, providers, kinds);
        if (holds === undefined) return undefined;
        const changed = contradicts(holds.fixed, value);
        return inside(changed === undefined ? misfitIn(holds.asked, value) : { path: changed, expected: 'fixed' });
      }
      case 'provider_params': {
        const params = value['provider'] ?? null;
        if (params === null) return undefined;
        if (!isDoc(params)) return inside({ path: 'provider', expected: 'object' });
        const odd = Object.keys(params).find((name) => typeof params[name] !== 'string');
        return odd === undefined ? undefined : inside({ path: `provider.${odd}`, expected: 'text' });
      }
      default:
        return undefined;
    }
  };

/** The paths of what a `field` of `submit` holds inside of its value `raw` and has no control for, with what is
 * `beside` it. */
function looseIn(
  submit: Submit,
  field: Field,
  raw: string,
  beside: Values,
  providers: Load<readonly Provider[]>,
  kinds: Load<readonly PayloadKind[]>,
): readonly string[] {
  const loose = (fields: readonly Field[], fixed: readonly string[]) =>
    keptNames(submit, restOf(fields, raw)).filter((name) => !fixed.includes(name));
  let names: readonly string[] = [];
  if (field.type === 'endpoint') names = loose(isService(raw) ? SERVICE : ADDRESS, ['kind']);
  if (field.type === 'payload') {
    // One text shows all there is.
    const holds = payloadOf(beside, providers, kinds);
    if (holds !== undefined) names = loose(holds.asked, Object.keys(holds.fixed));
  }
  if (field.type === 'provider_params') {
    // The control names what the provider has no use for itself. Without one there is no control.
    const provider = providerNamed(listedOf(providers), beside['provider']);
    const params = paramsIn(raw);
    const isBlank = (name: string) => !isFilled(params[name]) && provider?.deployment_fields.some((asked) => asked.name === name);
    const unseen = Object.keys(params).filter((name) => provider === undefined || isBlank(name));
    names = [...unseen.map((name) => `provider.${name}`), ...loose([], ['provider'])];
  }
  return names.map((name) => `${field.name}.${name}`);
}

/** The member `payload` of the credential in `values`, with only what has no control there; none where all of it has. */
function unseenIn(
  payload: string,
  values: Values,
  providers: Load<readonly Provider[]>,
  kinds: Load<readonly PayloadKind[]>,
): Body {
  const raw = values[payload] ?? '';
  const beside = { ...values, kind: kindOutOf(waysOf(values, providers, kinds), values['kind']) };
  const holds = raw === '' ? undefined : payloadOf(beside, providers, kinds);
  if (holds === undefined) return {};
  const rest = restOf(holds.asked, raw);
  // Where there is no control an empty one is not seen either: it is the identity of the host.
  return holds.asked.length > 0 && Object.keys(rest).length === 0 ? {} : { [payload]: rest };
}

/** The types of the fields that are lost once the credential in `values` is another than the one that was there `before`:
 * what it holds is of its provider and its kind, and its address of its provider. While either is chosen for the first
 * time nothing is lost, and what is only the start of a name of a provider is none: one is what the gateway lists, and
 * what was `written` as JSON, whether it is listed or not. */
function lostWith(
  before: Values,
  values: Values,
  providers: readonly Provider[] | undefined,
  written: Values | undefined,
): readonly (FieldType | undefined)[] {
  const [provider, kind] = [before['allowed_provider'], before['kind']];
  const isNamed = isFilled(provider) && (provider === written?.['allowed_provider'] || providers?.some(({ id }) => id === provider) === true);
  if (isNamed && provider !== values['allowed_provider']) return ['payload', 'address'];
  return isFilled(kind) && kind !== values['kind'] ? ['payload'] : [];
}

/** Which paths in the JSON of a request hold secrets; undefined when none can. Of what a credential of the `kind`
 * holds, everything is one that the gateway does not say is none; and all of it while the `kind` is not known, as for
 * ''. */
export function coversOf(submit: Submit, kinds: Load<readonly PayloadKind[]>, kind: string): Covers | undefined {
  const named = submit.secrets ?? [];
  const secrets = bodyFields(submit).filter(isSecret);
  if (named.length + secrets.length === 0) return undefined;
  const known = kinds.status === 'ready' ? kinds.data.find((one) => one.kind === kind) : undefined;
  const isIn = (path: string) => (above: string) => path === above || path.startsWith(`${above}.`);
  return (path, isObject) => {
    if (named.some(isIn(path))) return true;
    const field = secrets.find(({ name }) => isIn(path)(name));
    if (field?.type !== 'payload' || known === undefined) return field !== undefined;
    const [, member] = path.slice(field.name.length).split('.');
    // Whatever stands in the place of its object is the secret itself.
    return member === undefined ? !isObject : known.fields.find(({ name }) => name === member)?.secret !== false;
  };
}

/** The members of `doc` that are texts, as the fields of a form have them. */
const textsIn = (doc: Body): Values =>
  Object.fromEntries(Object.entries(doc).filter((entry): entry is [string, string] => typeof entry[1] === 'string'));

/** The JSON object in `text`; undefined while there is none. */
function docIn(text: string): Body | undefined {
  try {
    const doc: unknown = JSON.parse(text);
    return isDoc(doc) ? doc : undefined;
  } catch {
    return undefined;
  }
}

/** The types of the fields whose control remembers more than the form holds of it: what is typed and is no entry yet, a
 * row that is half filled in, or how it is shown. */
const REMEMBERING: readonly (FieldType | undefined)[] = ['limits', 'list', 'payload', 'time'];

/** What a form holds: its fields, with the address of a deployment and where that is from, and what is kept beside them. */
interface Entry extends Taken, AddressedForm {}

/** `held` without what was kept for a field that is filled in by now. */
function withoutFilled<T extends Taken>(submit: Submit, held: T): T {
  const isIn = (name: string) => bodyFields(submit).some((field) => field.name === name) && isFilled(held.values[name]);
  return { ...held, kept: Object.fromEntries(Object.entries(held.kept).filter(([name]) => !isIn(name))) };
}

/** What a form is made of: its request, and what the gateway says of providers and of credentials. */
interface Asking {
  t: TFunction;
  submit: Submit;
  providers: Load<readonly Provider[]>;
  kinds: Load<readonly PayloadKind[]>;
}

/** Whether what can be in the request is not known yet. */
const isReading = ({ submit: { fields = [] }, providers, kinds }: Asking): boolean =>
  (asksProvider(fields) && providers.status === 'loading') || (asksPayload(fields) && kinds.status === 'loading');

const misfitOf = (found: Taken | Misfit): Misfit | undefined => ('path' in found ? found : undefined);

/** Why `doc` is not sent: something in it is not what is `settled`. */
function rewrittenIn(settled: Body, doc: Body): Misfit | undefined {
  const path = contradicts(settled, doc);
  return path === undefined ? undefined : { path, expected: 'fixed' };
}

/** What a form makes so far, or the field whose text is no value yet. */
function soFar(make: () => Body): { body: Body; wrong?: string } {
  try {
    return { body: make() };
  } catch (error) {
    if (!(error instanceof FieldError)) throw error;
    return { body: {}, wrong: error.field };
  }
}

/** What `take` makes of a document with the fields that are on show while the form holds `values`, or cannot show of it. */
function taken<T extends Taken>(
  { t, submit, providers, kinds }: Asking,
  values: Values,
  take: (shown: readonly Field[]) => T | Misfit,
): T | Misfit {
  const declared = submit.fields ?? [];
  const { fields: asked, values: beside } = credentialForm(t, declared, values, providers, kinds);
  // Which parameters there are is up to the provider.
  const known = providerNamed(listedOf(providers), beside['provider']) !== undefined;
  const found = take(asked.filter(({ type }) => type !== 'provider_params' || known));
  const payload = declared.find(({ type }) => type === 'payload');
  const raw = payload === undefined || 'path' in found ? '' : (found.values[payload.name] ?? '');
  if (payload === undefined || 'path' in found || raw === '' || raw === OF_THE_HOST) return found;
  // What is fixed in it is so, also where it was left out.
  const { fixed = {} } = payloadOf(beside, providers, kinds) ?? {};
  return { ...found, values: { ...found.values, [payload.name]: JSON.stringify({ ...(JSON.parse(raw) as Body), ...fixed }) } };
}

/** The body `doc` as the form has it once `take` put it in there. What the form knows besides it is `beyond`. */
function entered<T extends Taken>(of: Asking, doc: Body, beyond: Values, take: (how: Taking) => T | Misfit): T | Misfit {
  const { t, submit, providers, kinds } = of;
  const declared = submit.fields ?? [];
  const values = { ...beyond, ...textsIn(doc) };
  const kind = declared.find(({ type }) => type === 'credential_kind')?.name;
  const ways = waysOf(values, providers, kinds);
  if (kind !== undefined && isFilled(values[kind]) && ways.status !== 'loading' && kindOutOf(ways, values[kind]) !== values[kind]) {
    return { path: kind, expected: 'credential_kind' };
  }
  const within = withinOf(credentialForm(t, declared, values, providers, kinds).values, providers, kinds);
  // Parameters are names and texts whatever the provider is, and nobody looks into them when one is chosen.
  const params = declared.filter(({ type }) => type === 'provider_params');
  return misfitIn(params, doc, within) ?? taken(of, values, (shown) => take({ shown, within }));
}

/** The form after `changed` was set to `value`, with what goes along with it. What was kept goes into the fields that
 * are there for it by now, and is gone where the reader filled one in. `written` is what the JSON said when it last went
 * into the form. */
function after(
  of: Asking,
  before: Entry,
  changed: Field,
  value: string,
  { host, written }: { host: boolean; written?: Values | undefined },
): Entry {
  const { submit, providers, kinds } = of;
  const declared = submit.fields ?? [];
  const along = followed(declared, changed, before, withValue(before.values, changed.name, value), providers, kinds, host);
  const next: Record<string, string> = { ...along.values };
  const payload = declared.find(({ type }) => type === 'payload')?.name;
  const lost = lostWith(before.values, next, listedOf(providers), written);
  const kept: [name: string, value: unknown][] = [];
  const isChosen = changed.type === 'provider' || changed.type === 'credential_kind';
  const unseen = payload === undefined || !isChosen ? {} : unseenIn(payload, before.values, providers, kinds);
  const beside = withoutFilled(submit, { values: next, kept: { ...before.kept, ...unseen } });
  for (const [name, one] of Object.entries(beside.kept)) {
    const field = bodyFields(submit).find((asked) => asked.name === name);
    if (field !== undefined && lost.includes(field.type)) continue;
    const found = taken(of, next, (shown) => takeBody(submit, { [name]: one }, { shown }));
    if ('values' in found && Object.hasOwn(found.values, name)) next[name] = found.values[name] ?? '';
    else kept.push([name, one]);
  }
  return { ...along, values: next, kept: Object.fromEntries(kept) };
}

/** The field that is still marked as no value once `changed` was, out of what the form held `before`: a mark goes with the
 * value it was for, whatever took that away. */
const stillMarked =
  (changed: Field, before: Values, now: Values) =>
  (marked: string | undefined): string | undefined =>
    marked === undefined || marked === changed.name || (before[marked] ?? '') !== (now[marked] ?? '') ? undefined : marked;

/** What was `written` as JSON while the provider in `values` is the one it was written for: until the reader chooses
 * another one, its parameters stay as they were written. */
const standing = (written: Values | undefined, values: Values): Values | undefined =>
  written?.['provider'] === values['provider'] ? written : undefined;

/** The way out of the view of a form, which is `ref`. What is wrong there is shown and has the focus: a mistake of a
 * control, or the field whose text is no value (`wrong`), once `mark` has marked it. */
function useWayOut(wrong: string | undefined, mark: (name: string) => void) {
  const ref = useRef<HTMLFormElement>(null);
  /** Set anew each time the field that is marked is to have the focus. */
  const [pointed, setPointed] = useState<object | undefined>(undefined);
  useEffect(() => {
    if (pointed !== undefined) ref.current?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }, [pointed]);
  function leaveForm(): boolean {
    if (showMistake(ref.current)) return false;
    if (wrong === undefined) return true;
    mark(wrong);
    setPointed({});
    return false;
  }
  return { ref, leaveForm };
}

/** How often (`round`) the form `ref` started anew, each time with new controls for what they remember themselves. */
function useRounds(ref: RefObject<HTMLFormElement | null>) {
  /** With the control that had the focus then, and its label. */
  const [round, setRound] = useState<{ count: number; focused?: { control: HTMLInputElement; label: string | undefined } | undefined }>({
    count: 0,
  });
  const controls = () => [...(ref.current?.querySelectorAll<HTMLInputElement>('input, select, textarea') ?? [])];
  const labelOf = (control: HTMLInputElement) => control.labels?.[0]?.textContent ?? undefined;
  // The focus goes on to the control in the place of one that is gone.
  useEffect(() => {
    const { focused } = round;
    if (focused === undefined || focused.control.isConnected) return;
    controls().find((control) => control.type === focused.control.type && labelOf(control) === focused.label)?.focus();
  }, [round]);
  function startAnew() {
    const control = controls().find((one) => one === document.activeElement);
    setRound(({ count }) => ({ count: count + 1, focused: control && { control, label: labelOf(control) } }));
  }
  return { round: round.count, startAnew };
}

/** A write form: its fields or its request as JSON, one button, the failure in words, a returned secret shown once. */
export function WriteForm({
  actionKey,
  submit,
  onDone,
  onSecret,
  lead = false,
  context = {},
  given: chosen = {},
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
  const id = useId();
  const { organization, reads } = useMe();
  /** Only a role of the whole gateway makes users. */
  const byEmail = (field: Field) => field.byEmail === true && reads(['platform', 'users:write']);
  const given =
    organization === undefined
      ? chosen
      : { org_id: organization, owner_org_id: organization, owner_org: organization, ...chosen };
  /** What the fields hold, and what was written as JSON that none of those on show can hold. */
  const [entry, setEntry] = useState<Entry>(() => ({ ...untouched(given), kept: {} }));
  /** What is written as JSON; undefined while it is what the form makes. */
  const [text, setText] = useState<string | undefined>(undefined);
  /** What the JSON said when it last went into the form. */
  const [written, setWritten] = useState<Values | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [invalid, setInvalid] = useState<string | undefined>(undefined);
  const [secret, setShown] = useState<string | undefined>(undefined);
  const [done, setDone] = useState<unknown>(undefined);
  const [busy, setBusy] = useState(false);
  // Two clicks can come before the first is drawn.
  const sending = useRef(false);
  const [host, setHost] = useState(false);
  const declared = submit.fields ?? [];
  const providers = useProviders(asksProvider(declared));
  const kinds = useKinds(asksPayload(declared));
  const address = useCredentialAddress(
    declared,
    entry,
    providers,
    text !== undefined,
    (next) => setEntry((now) => withoutFilled(submit, { ...now, ...next(now) })),
    setInvalid,
  );
  const asking: Asking = { t, submit, providers, kinds };
  const credential = credentialForm(t, declared, entry.values, providers, kinds);
  const fields = credential.fields.filter((field) => !(field.name in context));
  const held = credential.values;
  useUnsaved(secret !== undefined);

  const inBody = bodyFields(submit).map(({ name }) => name);
  /** What the form holds that is not part of the request: its path, and what the caller is of. */
  const beyond = Object.fromEntries(Object.entries(entry.values).filter(([name]) => !inBody.includes(name)));
  /** What the row decides of the request: it goes along with it, and is not in its JSON. */
  const decided: Body = Object.fromEntries((submit.rowFields ?? []).map((name) => [name, { ...entry.values, ...context }[name]]));
  const base = standing(written, held);
  /** What the provider has a use for of `values`. */
  const used = (values: Values): Values => withoutUnused(fields, values, base ?? {}, listedOf(providers));

  /** The body the form makes of `values`. A `partial` one leaves out what has to be there and is not. */
  const bodyWith = (values: Values, partial: boolean): Body | undefined =>
    bodyOf({ ...submit, fields: credential.fields }, used(values), { partial, kept: entry.kept });

  const { body: made, wrong } = soFar(() => bodyWith(held, true) ?? {});

  /** The body `doc` as the form has it once it is in there. */
  const read = (doc: Body) => entered(asking, doc, beyond, (how) => takeBody(submit, doc, { ...how, settled: decided }));

  const { ref: form, leaveForm } = useWayOut(wrong, setInvalid);
  const { round, startAnew } = useRounds(form);

  const views = useFormOrJson({
    document: made,
    text,
    onText: setText,
    leaveForm,
    judge: (doc) => foundIn(t, doc, (body) => misfitOf(read(body))),
    refuse: (doc) => foundIn(t, doc, (body) => rewrittenIn(decided, body)),
    take: (doc) => {
      // Nothing was found wrong with it.
      const { values, kept } = read(doc as Body) as Taken;
      setEntry({ ...address.takeIn({ ...beyond, ...values }, used(held)), kept });
      setWritten(values);
    },
    // What was said of one view is over once the other is on show.
    onShow: () => {
      setFailure(undefined);
      setInvalid(undefined);
    },
  });
  const asJson = views.view === 'json';
  // What the JSON does not hold is asked for above it.
  const above = fields.filter(({ name }) => !inBody.includes(name));

  /** The kind of credential that is written; '' while there is none. */
  function kindWritten(): string {
    const values = { ...beyond, ...textsIn((text === undefined ? made : docIn(text)) ?? {}) };
    return kindOutOf(waysOf(values, providers, kinds), values['kind']);
  }
  const kind = asJson ? kindWritten() : '';
  const covers = useMemo(() => coversOf(submit, kinds, kind), [submit, kinds, kind]);

  function setSecret(next: string | undefined) {
    setShown(next);
    onSecret?.(next !== undefined);
  }

  async function run(event: FormEvent) {
    event.preventDefault();
    if (sending.current) return;
    const doc = views.read()?.doc;
    // Why it cannot be sent is said by its view.
    if (!isDoc(doc)) return;
    sending.current = true;
    setFailure(undefined);
    setInvalid(undefined);
    setBusy(true);
    try {
      const asked = asJson ? above : fields;
      requireWholeIds(asked.filter((field) => !(byEmail(field) && isEmail(held[field.name] ?? ''))), held, listedOf(providers), submit.path);
      const sent = await withUsers(asked.filter(byEmail), held);
      // Whoever was made a user stays one, and is the one who is chosen, when the write itself is refused.
      const found = asked.filter(({ name }) => sent[name] !== held[name]).map(({ name }) => name);
      setEntry((now) => {
        // Another one may have been chosen since.
        const still = found.filter((name) => now.values[name] === held[name]);
        return { ...now, values: { ...now.values, ...Object.fromEntries(still.map((name) => [name, sent[name] ?? ''])) } };
      });
      // What is written as JSON is sent as it is, but for an id in the place of each email, which stays in the text.
      const body = asJson ? { ...doc, ...(await withUsers(declared.filter(byEmail), textsIn(doc))) } : bodyWith(sent, false);
      const outcome = await perform(submit, sent, context, { body, ifMatch: undefined });
      setSecret(outcome.secret);
      setDone(outcome.secret === undefined ? outcome.data : undefined);
      setEntry({ ...untouched(given), kept: {} });
      setText(undefined);
      setWritten(undefined);
      setHost(false);
      startAnew();
      views.cover();
      onDone();
    } catch (error) {
      if (error instanceof FieldError) setInvalid(error.field);
      else setFailure(error);
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }

  const input = (field: Field) => (
    <FieldInput
      key={REMEMBERING.includes(field.type) ? `${field.name} ${String(round)}` : field.name}
      field={field}
      value={held[field.name] ?? ''}
      onChange={(value) => {
        const changed = (before: Entry) => after(asking, before, field, value, { host, written });
        setInvalid(stillMarked(field, entry.values, changed(entry).values));
        setEntry(changed);
      }}
      invalid={invalid === field.name}
      note={credential.notes[field.name]}
      kind={objectKindOf(field.name, submit.path, held)}
      members={addsMember(submit.path)}
      byEmail={byEmail(field)}
      providers={providers}
      kinds={kinds}
      beside={held}
      written={base}
      host={host}
      onHost={setHost}
      address={address.beside}
    />
  );
  const people = declared.filter(byEmail).map(({ name }) => name);
  const notes = [
    ...(submit.rowFields === undefined ? [] : [t('kit.sentAlong', { names: submit.rowFields.join(', ') })]),
    ...(people.length === 0 ? [] : [t('kit.emailAsId', { names: people.join(', ') })]),
  ];
  const onlyInJson = [
    ...keptNames(submit, entry.kept),
    ...fields.flatMap((field) => looseIn(submit, field, held[field.name] ?? '', held, providers, kinds)),
  ];

  return (
    <form ref={form} onSubmit={(event) => void run(event)} aria-label={t(`actions.${actionKey}`)}>
      {hasTwoViews(submit) ? (
        <header className="form-head">
          <ViewSwitch of={views} waiting={isReading(asking)} />
        </header>
      ) : null}
      {(asJson ? above : fields).map(input)}
      {asJson ? <JsonView of={views} id={id} label={t('fields.body')} notes={notes} covers={covers} /> : null}
      {asJson ? null : <OnlyInJson entries={onlyInJson.map((path) => ({ path }))} onOpen={() => views.show('json')} />}
      {asJson || credential.none === undefined ? null : <p role="status" className="hint">{credential.none}</p>}
      <footer className="form-foot">
        {asJson || credential.none === undefined ? (
          <button type="submit" className={lead ? 'primary' : undefined} disabled={busy || (text === undefined && (address.reading || (asJson && wrong !== undefined))) || secret !== undefined}>
            {t(`actions.${actionKey}`)}
          </button>
        ) : null}
        {failure === undefined ? null : <Failure error={failure} />}
        {secret === undefined ? null : (
          <SecretOnce secret={secret} onDismiss={() => setSecret(undefined)} />
        )}
      </footer>
      {done === undefined || done === null || done === '' ? null : <ReplyDocument data={done} />}
    </form>
  );
}

/** Asks for the `{name}` segments of `path`, unless they are all `given`, and shows below them what is read
 * or written there. An object or an option is taken as soon as it is chosen, and another can take its place;
 * a text is taken when the reader says so. While something below would be lost with it, what is chosen stays. */
function ParamGate({
  path,
  params = {},
  given = {},
  children,
}: {
  path: string;
  params?: PathOptions | undefined;
  given?: Values | undefined;
  children: (context: Values) => ReactNode;
}) {
  const { t } = useTranslation();
  const { can, organization } = useMe();
  const beside = useSidePanel();
  const names = pathParams(path);
  const kindOf = (name: string, values: Values) =>
    params[name] === undefined ? objectKindOf(name, path, values) : undefined;
  const start: Values =
    organization === undefined
      ? {}
      : Object.fromEntries(names.flatMap((name) => (kindOf(name, {}) === 'org' ? [[name, organization]] : [])));
  const [typed, setTyped] = useState<Values>(start);
  const [chosen, setChosen] = useState<Values | undefined>(() =>
    names.length > 0 && names.every((name) => name in start) ? start : undefined,
  );
  const [wrong, setWrong] = useState<string | undefined>(undefined);
  const [unsaved, setUnsaved] = useState(false);
  if (names.every((name) => name in given)) return <>{children(given)}</>;

  const isListed = (name: string, values: Values) => {
    const kind = kindOf(name, values);
    return kind !== undefined && can(listNeeds(kind));
  };
  /** Whether a value of `name` is there: of an object no less than its whole id, or `me` for user spend. */
  const isSet = (name: string, values: Values) => {
    const value = (values[name] ?? '').trim();
    const kind = kindOf(name, values);
    if (kind === undefined) return value !== '';
    return WHOLE_ID.test(value) || (kind === 'user' && path.startsWith('/admin/v1/spend') && value === 'me');
  };
  /** The values that can be asked for by now: which scope it is comes after its type. */
  const askedFor = (values: Values) =>
    names.filter((name) => name !== 'scope_id' || !names.includes('scope_type') || isSet('scope_type', values));
  /** Whether one of them is a text, of which only the reader knows when it is whole. */
  const isTyped = (values: Values) =>
    askedFor(values).some((name) => params[name] === undefined && !isListed(name, values));

  function take(values: Values) {
    // A panel that is open is of what was chosen before; one that shows a secret stays, and so does that.
    beside(() => {
      setTyped(values);
      setChosen(values);
    });
  }

  function change(name: string, value: string) {
    setWrong(undefined);
    const next = withValue(typed, name, value);
    if (!isTyped(next) && names.every((one) => isSet(one, next))) take(next);
    else setTyped(next);
  }

  return (
    <>
      <form
        className="chooser"
        aria-label={t('kit.chooser')}
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          const missing = names.find((name) => !isSet(name, typed));
          setWrong(missing);
          if (missing === undefined) take(typed);
        }}
        onBlur={({ currentTarget, relatedTarget }) => {
          // The row says what is shown below it: a name that is left half typed gives way to it.
          if (chosen === undefined || currentTarget.contains(relatedTarget)) return;
          setTyped((held) => (isTyped(held) || names.every((name) => isSet(name, held)) ? held : chosen));
        }}
      >
        <fieldset disabled={unsaved}>
          {askedFor(typed).map((name) => (
            <FieldInput
              key={name}
              field={{ name, required: true, ...(params[name] === undefined ? {} : { type: 'choice', options: params[name] }) }}
              value={typed[name] ?? ''}
              onChange={(value) => change(name, value)}
              invalid={wrong === name}
              kind={kindOf(name, typed)}
              members={addsMember(path)}
            />
          ))}
          {isTyped(typed) ? <button type="submit">{t('actions.load')}</button> : null}
        </fieldset>
        {unsaved ? <p className="hint">{t('kit.chooserHeld')}</p> : null}
        {chosen === undefined ? <p className="hint">{t('kit.chooserEmpty')}</p> : null}
      </form>
      {chosen === undefined ? null : (
        <SectionScope onUnsaved={setUnsaved}>
          <Fragment key={JSON.stringify(chosen)}>{children(chosen)}</Fragment>
        </SectionScope>
      )}
    </>
  );
}

/** The states the gateway names whose meaning the console colours, by tone. */
const TONES = {
  ok: ['active', 'approved', 'verified', 'succeeded', 'completed', 'ready', 'healthy', 'connected'],
  warning: ['pending', 'pending_claim', 'expires_soon', 'rotating', 'queued', 'running', 'degraded'],
  danger: ['blocked', 'expired', 'failed', 'rejected', 'error', 'unhealthy'],
} as const;

function statusTone(value: string): 'ok' | 'warning' | 'danger' | 'neutral' {
  for (const tone of ['ok', 'warning', 'danger'] as const) {
    if ((TONES[tone] as readonly string[]).includes(value)) return tone;
  }
  return 'neutral';
}

const SIGNS = { ok: 'ok', warning: 'warning', danger: 'error', neutral: 'info' } as const;

const isState = (name: string): boolean => name === 'state' || name === 'status';

/** The columns that hold an amount of money. */
const AMOUNTS: ReadonlySet<string> = new Set([
  'cost',
  'metered_only_cost',
  'cost_per_request',
  'max_cost_per_request',
  'default_cost_per_query',
  'monthly_fee',
  'hard_limit',
  'soft_limit',
  'settled',
  'reserved',
  'spend_this_month',
]);

/** What a request came to, in the column `result`. */
const RESULTS = ['ok', 'warning', 'danger'] as const;

/** One value of a row: a state is a sign and its words, a time is how far it is from now. Of a request it is
 * the time on the clock, how long it took and the sign of what came of it; its status is a number. */
function Cell({ name, value }: { name: string; value: string }) {
  const { t, i18n } = useTranslation();
  const result = name === 'result' ? RESULTS.find((one) => one === value) : undefined;
  if (result !== undefined) {
    return (
      <span className="status" data-tone={result}>
        <Icon name={SIGNS[result]} />
        <span className="visually-hidden">{t(`result.${result}`)}</span>
      </span>
    );
  }
  if (name === 'took' && /^\d+$/.test(value)) return <Text>{spanOf(Number(value), i18n.language)}</Text>;
  if (isState(name) && !/^\d*$/.test(value)) {
    const tone = statusTone(value);
    const stateKey = `states.${value}`;
    return (
      <span className="status" data-tone={tone}>
        <Icon name={SIGNS[tone]} />
        <Text>{i18n.exists(stateKey) ? t(stateKey) : capital(value.replaceAll('_', ' '))}</Text>
      </span>
    );
  }
  // A day without a time of day is no more exact than it is written.
  if (/(^|_)at$|^time$/.test(name) && !DAY.test(value) && !Number.isNaN(Date.parse(value))) {
    const language = i18n.language;
    const now = new Date();
    const far = relativeTime(value, now);
    return (
      <time dateTime={value} title={new Date(value).toLocaleString(language, { dateStyle: 'medium', timeStyle: 'long' })}>
        {name === 'time'
          ? clock(value, now, language)
          : new Intl.RelativeTimeFormat(language, { numeric: 'auto', style: 'short' }).format(far.value, far.unit)}
      </time>
    );
  }
  return <Text>{value}</Text>;
}

/** What a row is called: what it has in the fields that name it. */
const labelOf = (row: Row, idFields: readonly string[]): string =>
  idFields
    .map((name) => scalar(row[name]))
    .filter((part) => part !== '')
    .join(' ');

/** What tells a row from the others; a row without a name is told by all it holds. */
const idOf = (row: Row, idFields: readonly string[]): string => labelOf(row, idFields) || JSON.stringify(row);

/** What a button of a row is called: what it does, then the name of the row, if it has one beside its id,
 * and its id. */
const calledOf = (does: string, name: string, id: string): string => [does, name, id].filter((part) => part !== '').join(' ');

/** Whether the section a panel is in is the one that is shown: the address speaks of no other. */
export const SectionShown = createContext(true);

/** What the reader chose of a list or a report, and how to change it. The one that is `addressed` keeps it
 * in the address while its section is shown: another filter takes the place of the last one there, and an
 * opened row is a step the reader can go back from. */
function useListState(
  panel: Addressed,
  addressed: boolean,
  declared: readonly Filter[] | undefined = panel.filters,
): [ListState, (next: Partial<ListState>, step?: 'push' | 'replace') => void] {
  const [params, setParams] = useSearchParams();
  const shown = useContext(SectionShown);
  const [held, setHeld] = useState('');
  const written = (state: ListState) => writeAddress(new URLSearchParams(), panel, state, declared).toString();
  const now = addressed && shown ? written(readAddress(params, panel)) : held;
  if (now !== held) setHeld(now);
  const own = useOwnOrganization(panel);
  const state = useMemo(() => {
    const read = readAddress(new URLSearchParams(now), panel);
    return own === undefined ? read : { ...read, filters: { org_id: own, ...read.filters } };
  }, [now, own, panel]);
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
      if (at.inAddress) at.setParams((before) => writeAddress(before, panel, whole, declared), { replace: step === 'replace' });
      else setHeld(written(whole));
    },
  ];
}

/** The columns whose values are names of the gateway's, which are shown in words. */
const CODED = /(^|_)(role|outcome|visibility)$|_kind$/;

/** What `value` of the field `name` reads as when it is not a list or an object that holds something. */
function usePlain() {
  const { t, i18n } = useTranslation();
  return (name: string, value: unknown): string => {
    if (typeof value === 'boolean') return t(value ? 'kit.yes' : 'kit.no');
    if (!isPlain(value)) return t('kit.none');
    const text = scalar(value);
    if (text === '' || isState(name)) return text;
    const known = `options.${name}.${text}`;
    if (i18n.exists(known)) return t(known);
    if (!i18n.language.startsWith('en') && /(^|_)role$/.test(name) && i18n.exists(`roles.${text}`)) {
      return t(`roles.${text}`);
    }
    return CODED.test(name) && /^[a-z]+(_[a-z]+)*$/.test(text) ? inWords(text) : text;
  };
}

/** The heading of the column or series `name`: its words. That it holds an id or a time is left out,
 * unless another one of `all` would read the same. */
function useHeading() {
  const { t, i18n } = useTranslation();
  return (name: string, all: readonly string[] = []): string => {
    const short = (of: string) => of.replace(/_(id|at)$/, '');
    const alike = all.some((other) => other !== name && short(other) === short(name));
    const target = alike ? name : short(name);
    const columnKey = `columns.${target}`;
    if (i18n.exists(columnKey)) return t(columnKey);
    if (!i18n.language.startsWith('en')) {
      for (const candidate of [`fields.${target}`, `objects.${target}`, `fields.${name}`]) {
        if (i18n.exists(candidate)) return t(candidate);
      }
    }
    return inWords(target);
  };
}

function RowsTable({
  caption,
  rows,
  columns,
  opens = columns[0],
  idFields,
  empty,
  open,
  onOpen,
  menuOf,
  shownAs = (row) => row,
  names,
  words = {},
  below = [],
  pick,
  whole = false,
}: {
  caption: string;
  rows: readonly Row[];
  columns: readonly string[];
  /** The column that opens the row, when it is not the first. */
  opens?: string | undefined;
  idFields: readonly string[];
  /** Said in the place of the rows when there are none. */
  empty?: ReactNode;
  /** The row whose details are open. */
  open?: string | undefined;
  /** Makes the cell of a row in `opens` the button that opens its details: the row's name, or what tells it
   * from the others when it has none. */
  onOpen?: (row: Row, at: number, opener: HTMLElement) => void;
  menuOf?: ((row: Row) => readonly MenuItem[]) | undefined;
  /** What the cells of a row are filled from, when it is not the row as it was read. */
  shownAs?: (row: Row) => Row;
  /** The columns that show names, and the name of each id. */
  names?: { columns: readonly string[]; of: ReadonlyMap<string, string> };
  words?: ListPanel['words'];
  /** The columns whose values stand below the one that opens the row instead of beside it. */
  below?: readonly string[] | undefined;
  /** The rows that are selected, and what to do when that changes: a box before each row. */
  pick?: { ids: ReadonlySet<string>; onPick: (ids: ReadonlySet<string>) => void; nameOf: (row: Row) => string } | undefined;
  /** Whether a cell holds every entry of a list, where no details do. */
  whole?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const heading = useHeading();
  const picked = rows.filter((row) => pick?.ids.has(idOf(row, idFields)) === true).length;
  const plain = usePlain();
  const valueOf = (row: Row, name: string): string => {
    const held = shownAs(row)[name];
    if (Array.isArray(held) && held.length > 0) {
      // Of permissions a row tells what they are for.
      const allowed = arePermissions(held);
      const zh = i18n.language.startsWith('zh');
      const separator = zh ? '、' : ', ';
      const texts = allowed
        ? [
            ...new Set(
              held.map((one) => {
                const resource = String(one).replace(/:.*/, '');
                const resourceKey = `resources.${resource}`;
                return ! i18n.language.startsWith('en') && i18n.exists(resourceKey) ? t(resourceKey) : wordsOf(resource);
              }),
            ),
          ]
        : held.map(scalar);
      const start = texts.slice(0, NAMED).join(separator);
      const names = allowed && !zh ? capital(start) : start;
      return texts.length > NAMED ? t('kit.andMore', { names, n: texts.length - NAMED }) : names;
    }
    const known = names?.columns.includes(name) === true ? names.of.get(scalar(held)) : undefined;
    return known || plain(words[name] ?? name, held);
  };
  const shownIn = (row: Row, name: string): ReactNode => {
    const held = shownAs(row)[name];
    const isJson = Array.isArray(held) ? held.length > 0 && (whole || !held.every(isPlain)) : !isPlain(held) && Object.keys(held as object).length > 0;
    return isJson ? <JsonInline text={scalar(held)} /> : <Cell name={name} value={valueOf(row, name)} />;
  };
  const called = (does: string, row: Row): string => {
    const [id, name] = [labelOf(row, idFields), opens === undefined ? '' : valueOf(row, opens)];
    return calledOf(does, opens === idFields[0] && name.toLowerCase() === id.toLowerCase() ? '' : name, id);
  };
  const opener = (row: Row, at: number, name: string): ReactNode => {
    const value = valueOf(row, name);
    if (onOpen === undefined) return shownIn(row, name);
    const label = labelOf(row, idFields);
    return (
      <button
        type="button"
        className="link-button"
        aria-label={called(t('actions.details'), row)}
        onClick={(event) => onOpen(row, at, event.currentTarget)}
      >
        {value === '' ? label || t('actions.details') : shownIn(row, name)}
      </button>
    );
  };
  const cell = (row: Row, at: number, name: string): ReactNode => {
    if (name !== opens) return shownIn(row, name);
    const more = below.filter((other) => valueOf(row, other) !== '');
    return (
      <>
        {opener(row, at, name)}
        {more.length === 0 ? null : (
          <p>
            {more.map((other, nth) => (
              <Fragment key={other}>
                {nth === 0 ? null : ', '}
                {shownIn(row, other)}
              </Fragment>
            ))}
          </p>
        )}
      </>
    );
  };
  const kindOf = (name: string) => {
    if (AMOUNTS.has(name)) return 'amount';
    if (name === 'result') return 'sign';
    return name === 'name' || names?.columns.includes(name) === true ? 'named' : undefined;
  };
  return (
    <TableScroll label={caption}>
      <table>
        <TableCaption>{caption}</TableCaption>
        {columns.length === 0 ? null : (
          <thead>
            <tr>
              {pick === undefined ? null : (
                <th scope="col" className="row-pick">
                  <input
                    type="checkbox"
                    aria-label={t('kit.selectAll')}
                    disabled={rows.length === 0}
                    checked={picked > 0 && picked === rows.length}
                    ref={(box) => {
                      if (box !== null) box.indeterminate = picked > 0 && picked < rows.length;
                    }}
                    onChange={({ target }) =>
                      pick.onPick(new Set(target.checked ? rows.map((row) => idOf(row, idFields)) : []))
                    }
                  />
                </th>
              )}
              {columns.map((name) => (
                <th key={name} scope="col" className={kindOf(name)}>
                  <span className={name === 'result' ? 'visually-hidden' : undefined}>
                    <Text>{heading(name, columns)}</Text>
                  </span>
                </th>
              ))}
              {menuOf === undefined ? null : (
                <th scope="col" className="row-actions">
                  <span className="visually-hidden">{t('kit.actions')}</span>
                </th>
              )}
            </tr>
          </thead>
        )}
        <tbody>
          {rows.length === 0 ? (
            <tr>
              <td colSpan={Math.max(1, columns.length + (menuOf === undefined ? 0 : 1) + (pick === undefined ? 0 : 1))}>
                {empty ?? t('table.empty')}
              </td>
            </tr>
          ) : (
            rows.map((row, at) => (
              <tr
                key={labelOf(row, idFields) || String(at)}
                data-open={open === idOf(row, idFields) || pick?.ids.has(idOf(row, idFields)) === true ? 'true' : undefined}
              >
                {pick === undefined ? null : (
                  <td className="row-pick">
                    <input
                      type="checkbox"
                      aria-label={t('kit.selectRow', { name: pick.nameOf(row) })}
                      checked={pick.ids.has(idOf(row, idFields))}
                      onChange={({ target }) => {
                        const ids = new Set(pick.ids);
                        if (target.checked) ids.add(idOf(row, idFields));
                        else ids.delete(idOf(row, idFields));
                        pick.onPick(ids);
                      }}
                    />
                  </td>
                )}
                {columns.map((name) => (
                  <td key={name} className={kindOf(name)}>
                    {cell(row, at, name)}
                  </td>
                ))}
                {menuOf === undefined ? null : (
                  <td className="row-actions">
                    <RowMenu label={called(t('kit.actions'), row)} items={menuOf(row)} />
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

/** What tells the rows of a report apart: nothing they hold, as several can be of one object. */
const BY_PLACE: readonly string[] = [];

/** What the ids in the field `name` of `rows` are of: some are of the same in every row, of others the row
 * says it, or the `path` it was read from. */
const kindsIn = (rows: readonly Row[], name: string, path?: string): ObjectKind[] =>
  rows.flatMap((row) => (scalar(row[name]) === '' ? [] : (objectKindOf(name, path, row) ?? [])));

/** The series of a reply value: rows, or the `items` of an object that holds them. */
function seriesOf(value: unknown): Row[] | undefined {
  if (Array.isArray(value)) return value.every(isRow) ? (value as Row[]) : undefined;
  if (isRow(value) && Array.isArray(value['items'])) return value['items'].filter(isRow);
  return undefined;
}

/** A report reply: every series as a table of its own, every other field as text. */
function ReplyTables({ data, caption }: { data: unknown; caption: string }) {
  const heading = useHeading();
  const whole = seriesOf(data);
  const fields = whole === undefined && isRow(data) ? Object.entries(data) : [];
  const series =
    whole !== undefined
      ? [[caption, whole] as const]
      : fields.flatMap(([name, value]) => {
          const rows = seriesOf(value);
          return rows === undefined ? [] : [[heading(name), rows] as const];
        });
  const tables = series.map(([name, rows]) => [name, reportTable(rows)] as const);
  const all = tables.flatMap(([, table]) => table.rows);
  const titled = [...new Set(all.flatMap(Object.keys))].filter((name) => kindsIn(all, name).length > 0);
  const titles = useObjectNames([...new Set(titled.flatMap((name) => kindsIn(all, name)))].sort());
  if (whole === undefined && !isRow(data)) return <ReplyDocument data={data} />;
  const scalars = Object.fromEntries(fields.filter(([, value]) => seriesOf(value) === undefined));
  return (
    <>
      {Object.keys(scalars).length === 0 ? null : <ReplyDocument data={scalars} />}
      {tables.map(([name, { rows, columns }]) => (
        <RowsTable key={name} caption={name} rows={rows} columns={columns} idFields={BY_PLACE} names={{ columns: titled, of: titles }} whole />
      ))}
    </>
  );
}

const BODY_CHARS = 20_000;

/** What a row form holds: what it was filled with, and what the reader made of it. */
interface RowEdit extends Entry {
  read: Read;
  before: Values;
  /** The fields the gateway does not return that the reader replaces. */
  replaced: ReadonlySet<string>;
  /** Whether the reader said that a credential is the identity of the host. */
  host: boolean;
  /** What is written as JSON; undefined while it is what the form makes. */
  text?: string | undefined;
  /** What the JSON said when it last went into the form. */
  written?: Values | undefined;
}

const filled = (form: RowForm, read: Read): RowEdit => {
  const before = prefill(form, read.doc);
  return { ...untouched(before), read, before, kept: {}, replaced: new Set(), host: false };
};

/** The JSON of a row that nobody changed. */
const unchanged = (form: RowForm, read: Read): Body => rowDocument(form, read.doc, filled(form, read));

/** What `values` hold otherwise than they did `before`. */
const changedFrom = (before: Values, values: Values): Values =>
  Object.fromEntries(Object.entries(values).filter(([name, value]) => value !== (before[name] ?? '')));

/** What is written as `text`, which began as `base`, on top of what the row holds by now, `fresh`. What is not whole yet
 * stays as it is, and so does what says the same already. */
function laidOver(text: string, base: Body, fresh: Body): string {
  const doc = docIn(text);
  if (doc === undefined) return text;
  const next = replay(base, doc, fresh);
  return same(next, doc) ? text : JSON.stringify(next, null, 2);
}

/** `edit` on top of a later read. When the read changed what the reader changed too, the edit stays at
 * the version it was made at: saving it is answered with a conflict. So does a text that is not whole, as nobody
 * knows what it changes. */
function refilled(form: RowForm, edit: RowEdit, read: Read): RowEdit {
  const next = filled(form, read);
  const [base, fresh] = [unchanged(form, edit.read), unchanged(form, read)];
  // A list that a PUT did not write has no entries, whether the read says so or has none.
  const moved = (names: readonly string[]) =>
    names.some((name) => !same(base[name] ?? readOf(form, edit.read.doc, name) ?? null, fresh[name] ?? readOf(form, read.doc, name) ?? null));
  const changed = Object.keys(changedFrom(edit.before, edit.values));
  const onto = (values: Values): Values => ({ ...next.before, ...Object.fromEntries(changed.map((name) => [name, values[name] ?? ''])) });
  const again = { values: onto(edit.values), written: edit.written && onto(edit.written) };
  if (edit.text !== undefined) {
    const doc = docIn(edit.text);
    if (doc === undefined) return edit;
    // To leave something out of a PATCH is to leave it alone.
    const isLost = (name: string) => form.submit.method === 'PUT' && form.keeps?.includes(name) !== true;
    const names = Object.keys({ ...base, ...doc }).filter((name) => (Object.hasOwn(doc, name) ? !same(base[name], doc[name]) : isLost(name)));
    if (moved(names)) return edit;
    // The address of the credential that was chosen in the form is still asked for. What was said of it already holds
    // while the address of the row, its provider and its parameters are the same.
    const { filled: own, carries, offered } = rewritten(form.submit.fields ?? [], edit, again.values);
    return { ...next, ...again, filled: own, carries, offered, asks: edit.asks, text: laidOver(edit.text, base, fresh), host: edit.host };
  }
  if (moved([...changed, ...Object.keys(edit.kept)])) return edit;
  return { ...edit, ...again, read, before: next.before };
}

/** What a row form holds once it was saved: the row as it is `now`, and on top of that what the reader changed in
 * `held` since the document `doc` was `sent`. */
function carriedOn(form: RowForm, held: RowEdit, sent: RowEdit, doc: Body, now: RowEdit): RowEdit {
  if (held.text !== undefined) {
    if (held.text === sent.text) return now;
    // What was left out of both is left out still.
    const fresh = unchanged(form, now.read);
    return { ...now, text: laidOver(held.text, { ...fresh, ...doc }, fresh) };
  }
  const changed = changedFrom(sent.values, held.values);
  const { filled: own, carries, offered, asks } = settled(form.submit.fields ?? [], held, sent.values);
  return {
    ...now,
    filled: own,
    carries,
    offered,
    asks,
    values: { ...now.values, ...changed },
    kept: Object.fromEntries(Object.entries(held.kept).filter(([name, value]) => !same(sent.kept[name], value))),
    replaced: new Set([...held.replaced].filter((name) => name in changed || !sent.replaced.has(name))),
    host: held.host && Object.keys(changed).length > 0,
  };
}

/** Whether nothing is set in `value`, whatever is in it. */
const isUnset = (value: unknown): boolean =>
  value === null || value === '' || value === false || (typeof value === 'object' && Object.values(value).every(isUnset));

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
  /** The fields that were left blank and are not cleared by that. */
  const [uncleared, setUncleared] = useState<readonly string[]>([]);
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

  const { submit } = form;
  const fields = submit.fields ?? [];
  const providers = useProviders(asksProvider(fields));
  const kinds = useKinds(asksPayload(fields));
  const of: Asking = { t, submit, providers, kinds };
  const address = useCredentialAddress(
    fields,
    edit,
    providers,
    edit.text !== undefined,
    (next) => setEdit((held) => withoutFilled(submit, { ...held, ...next(held) })),
    setInvalid,
  );
  const clears = form.confirmClear;
  const names = clears === undefined ? undefined : readAt(edit.read.doc, clears.held);
  const losing = Array.isArray(names) ? names.map(String).join(', ') : '';
  // What a row is, and whose, does not change with its payload, so no form asks for it again.
  const about = Object.fromEntries(['kind', 'allowed_provider', 'owner_org_id'].map((name) => [name, scalar(readAt(edit.read.doc, name))]));
  const beside: Values = { ...about, ...edit.values };
  /** What the row decides of the request: it goes along with it, and is not in its JSON. */
  const decided: Body = Object.fromEntries((submit.rowFields ?? []).map((name) => [name, context[name]]));
  const base = standing(edit.written, edit.values);
  const values = withoutUnused(fields, edit.values, base ?? edit.before, listedOf(providers));
  const { body: made, wrong } = soFar(() => rowDocument(form, edit.read.doc, { ...edit, values }));

  /** The body `doc` as the form has it once it is in there. */
  function taking(doc: Body) {
    // What is not written is as it was.
    const beyond = Object.fromEntries(Object.entries({ ...about, ...edit.before }).filter(([name]) => !Object.hasOwn(doc, name)));
    return entered(of, doc, beyond, (how) => takeRow(form, edit.read.doc, doc, { ...how, settled: decided }));
  }

  const { ref, leaveForm } = useWayOut(wrong, setInvalid);
  const { round, startAnew } = useRounds(ref);
  // What is typed by the time that an answer comes.
  const latest = useRef(edit);
  useEffect(() => {
    latest.current = edit;
  }, [edit]);
  const views = useFormOrJson({
    document: made,
    text: edit.text,
    onText: (text) => {
      setSaid(undefined);
      setEdit((held) => ({ ...held, text }));
    },
    leaveForm,
    judge: (doc) => foundIn(t, doc, (body) => misfitOf(taking(body))),
    refuse: (doc) =>
      foundIn(t, doc, (body) => rewrittenIn({ ...fixedIn(form, edit.read.doc), ...decided }, body)) ??
      (writtenBody(form, edit.read.doc, doc as Body) === undefined ? { path: '', message: t('kit.nothingToSave') } : undefined),
    take: (doc) => {
      // Nothing was found wrong with it.
      const found = taking(doc as Body) as Exclude<ReturnType<typeof taking>, Misfit>;
      setEdit((held) => ({ ...held, ...found, ...address.takeIn(found.values, values), written: found.values }));
    },
    // What was said of one view is over once the other is on show, but for a conflict: that is one in both.
    onShow: () => {
      setFailure((held: unknown) => (isConflict(held) ? held : undefined));
      setInvalid(undefined);
      setSaid(undefined);
      setUncleared([]);
    },
  });
  const asJson = views.view === 'json';
  const kind = about['kind'] ?? '';
  const covers = useMemo(() => coversOf(submit, kinds, kind), [submit, kinds, kind]);

  function change(field: Field, value: string) {
    const { name } = field;
    setSaid(undefined);
    setInvalid(stillMarked(field, edit.values, after(of, edit, field, value, edit).values));
    setUncleared((held) => held.filter((other) => other !== name));
    setEdit((held) => ({ ...held, ...after(of, held, field, value, held) }));
  }

  function choose(name: string, replace: boolean) {
    setSaid(undefined);
    setEdit((held) => {
      const others = <T,>(entries: Iterable<T>, nameOf: (entry: T) => string) => [...entries].filter((entry) => nameOf(entry) !== name);
      return {
        ...held,
        replaced: new Set([...others(held.replaced, (one) => one), ...(replace ? [name] : [])]),
        kept: Object.fromEntries(others(Object.entries(held.kept), ([one]) => one)),
      };
    });
  }

  /** What the fields of the form make: the request, and the fields that it does not clear. */
  function madeOfFields() {
    requireWholeIds(fields.filter(({ name }) => edit.values[name] !== edit.before[name]), edit.values, listedOf(providers));
    return rowBody(form, edit.before, values, edit.replaced, { kept: writtenBody(form, edit.read.doc, edit.kept) ?? {} });
  }

  /** Saves what is typed or written; what that would remove is asked about first, unless it was `confirmed`. */
  async function save(confirmed: boolean) {
    setAsking(false);
    const doc = views.read()?.doc;
    // Why it cannot be sent is said by its view.
    if (!isDoc(doc)) return;
    setFailure(undefined);
    setInvalid(undefined);
    setSaid(undefined);
    setBusy(true);
    try {
      const { body, kept: left } = asJson ? { body: writtenBody(form, edit.read.doc, doc), kept: [] } : madeOfFields();
      if (clears !== undefined && losing !== '' && !confirmed && (body?.[clears.field] ?? null) === null) {
        setAsking(true);
        return;
      }
      setUncleared(left);
      if (body === undefined) {
        setSaid('kit.nothingToSave');
        return;
      }
      const done = await perform(submit, {}, context, { body, ifMatch: versionOf(form, edit.read) });
      // What was sent is what the gateway holds now; what was not is as it was.
      const now = filled(form, readAfter(form, edit.read, body, done));
      // The reader may be back in the form, with what was sent as JSON.
      const found = edit.text === undefined ? undefined : taking(doc);
      const sent = found === undefined || 'path' in found ? edit : { ...edit, ...found };
      setEdit((held) => carriedOn(form, held, sent, doc, now));
      // Limits that were written as JSON are a form again, unless the reader is at them still.
      if (Object.keys(changedFrom(sent.values, latest.current.values)).length === 0) startAnew();
      views.cover();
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
    if (uncleared.includes(field.name)) return t('kit.notCleared');
    return field.name === clears?.field && losing !== '' ? t('kit.heldNames', { names: losing }) : undefined;
  };
  const whole = submit.method === 'PUT';
  const keeps = form.keeps ?? [];
  const unread = [...(form.unread ?? []), ...fields.filter(isSecret).map(({ name }) => name), ...(submit.secrets ?? [])];
  const notes = [
    ...(submit.rowFields === undefined ? [] : [t('kit.sentAlong', { names: submit.rowFields.join(', ') })]),
    ...(whole ? [] : [t('kit.unwrittenStays')]),
    ...(whole && fields.some(({ name, required }) => required !== true && !keeps.includes(name)) ? [t('kit.unwrittenLost')] : []),
    ...(keeps.length === 0 ? [] : [t('kit.unwrittenKept', { names: keeps.join(', ') })]),
    ...(whole || unread.length === 0 ? [] : [t('kit.unwrittenUnread', { names: unread.join(', ') })]),
    ...(clears === undefined || losing === '' ? [] : [t('kit.unwrittenHeld', { field: clears.field, names: losing })]),
  ];
  /** The paths of what a `field` holds and has no control for, but for what was read and sets nothing. */
  function looseOf(field: Field): readonly string[] {
    const raw = edit.values[field.name] ?? '';
    const holds = { [field.name]: docIn(raw) };
    const says = (path: string) => !isUnset(readAt(holds, path)) || !same(readAt(edit.read.doc, path), readAt(holds, path));
    return looseIn(submit, field, raw, beside, providers, kinds).filter(says);
  }
  const onlyInJson = [...keptNames(submit, edit.kept), ...fields.flatMap(looseOf)];
  return (
    <form
      ref={ref}
      onSubmit={(event) => {
        event.preventDefault();
        void save(false);
      }}
      aria-label={t(`actions.${form.action}`)}
    >
      {hasTwoViews(submit) ? (
        <header className="form-head">
          <ViewSwitch of={views} waiting={isReading(of)} />
        </header>
      ) : null}
      {form.notice === undefined ? null : <p className="hint">{t(form.notice)}</p>}
      {!asJson && whole && fields.some((field) => field.required !== true) ? <p className="hint">{t('kit.savesEveryField')}</p> : null}
      {(asJson ? [] : fields).map((field) => {
        if (form.fixed?.includes(field.name) === true) return null;
        // Of what a control remembers, only how limits are shown is over with a save. The row still has the other values:
        // a list knows the names of what was chosen for it, and what is typed there meanwhile is no entry yet.
        const input = (
          <FieldInput
            key={field.type === 'limits' ? `${field.name} ${String(round)}` : field.name}
            field={field}
            value={edit.values[field.name] ?? ''}
            onChange={(value) => change(field, value)}
            invalid={invalid === field.name}
            note={noteOf(field)}
            providers={providers}
            kinds={kinds}
            beside={beside}
            before={edit.before}
            written={base}
            host={edit.host}
            onHost={(host) => setEdit((held) => ({ ...held, host }))}
            address={address.beside}
          />
        );
        if (form.unread?.includes(field.name) !== true) return input;
        const chosen = edit.replaced.has(field.name);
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
      {asJson ? <JsonView of={views} id={id} label={t('fields.body')} notes={notes} covers={covers} /> : null}
      {asJson ? null : <OnlyInJson entries={onlyInJson.map((path) => ({ path }))} onOpen={() => views.show('json')} />}
      <footer className="form-foot">
        <button type="submit" className={lead ? 'primary' : undefined} disabled={busy || rereading || (edit.text === undefined && (address.reading || (asJson && wrong !== undefined)))}>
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

/** What a reader asks of a request: what happened to it and why, the key it came with, and what it was. All
 * the gateway keeps of it is folded away below. `told` is the request as its list shows it. */
function RequestFacts({ doc, told, names }: { doc: Row; told: Row; names: ReadonlyMap<string, string> }) {
  const { t, i18n } = useTranslation();
  const { me, can } = useMe();
  const log = doc as LogRow;
  const said = outcomeText(log);
  const tone = outcomeTone(log);
  const refused = log.rejected_key ?? undefined;
  const team = scalar(refused?.team_id ?? doc['team_id']);
  // A key the gateway does not show any more has no page: neither one it says is deleted nor one that no
  // list has.
  const used = scalar(doc['key_id']);
  const key = refused === undefined ? (names.has(used) ? used : '') : refused.reason === 'deleted' ? '' : scalar(refused.id);
  const page = heldPages(['api-keys'], can).find(({ id }) => pageOpens(me?.navigation, id));
  const cost = scalar(doc['cost_display']);
  const start = keyStart(log.key_prefix ?? null);
  const facts: readonly (readonly [string, string])[] = [
    ['request', scalar(doc['route_family'])],
    ['model', scalar(told['model'])],
    ['status', scalar(told['status'])],
    ['key', scalar(told['key'])],
    ['team', names.get(team) ?? team],
    ['took', typeof told['took'] === 'number' ? spanOf(told['took'], i18n.language) : ''],
    ['cost', cost === '' ? '' : wholeMoney(cost)],
  ];
  return (
    <>
      <Notice level={tone === 'danger' ? 'error' : tone}>
        <strong>
          <Text>{t(said.key, said.values)}</Text>
        </strong>
        {refused === undefined ? (
          log.error_message && said.values['message'] === undefined ? (
            <p>
              <Text>{log.error_message}</Text>
            </p>
          ) : null
        ) : (
          <p>{t('logs.key_start_only', { key: start })}</p>
        )}
      </Notice>
      {key === '' || page === undefined ? null : (
        <Link className={refused === undefined ? 'button' : 'button primary'} to={page.path + openAddress(key)}>
          <Text>{t('logs.open_key', { name: scalar(told['key']) })}</Text>
        </Link>
      )}
      <dl className="facts">
        {facts.map(([name, value]) => (
          <div key={name}>
            <dt>{t(`logs.fact.${name}`)}</dt>
            <dd>
              <Text>{value || '—'}</Text>
            </dd>
          </div>
        ))}
        <div>
          <dt>{t('logs.fact.request_id')}</dt>
          <dd>
            <code>
              <Text>{scalar(doc['request_id'])}</Text>
            </code>
            <Copy text={scalar(doc['request_id'])} label={t('logs.copy_request_id')} bare />
          </dd>
        </div>
      </dl>
      <details>
        <summary>
          {t('logs.all_fields')}
          <Icon name="chevron" />
        </summary>
        <ReplyDocument data={doc} />
      </details>
    </>
  );
}

/** A row's own document with the forms that write it, and its body for a caller who may read bodies:
 * always text, cut at a fixed length. A list without a single read shows what the row holds. */
function RowDetailView({
  detail,
  about = (doc) => <ReplyDocument data={doc} />,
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
  /** What is shown of the document of the row. */
  about?: ((doc: unknown) => ReactNode) | undefined;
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
      {about(read.doc)}
      {mine.filter(isWhole).map(viewOf)}
      {bodyRoute === undefined ? null : (
        <button type="button" onClick={() => void readBody(bodyRoute)}>
          {t('actions.view_body')}
        </button>
      )}
      {failure === undefined ? null : <Failure error={failure} />}
      {shown === undefined ? null : <JsonText text={shown} />}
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
  addressed,
  given,
}: {
  panel: ListPanel;
  addressed: boolean;
  given: Values | undefined;
}) {
  return (
    <ParamGate path={panel.path} params={panel.params} given={given}>
      {(context) => <ListData panel={panel} addressed={addressed} context={context} />}
    </ParamGate>
  );
}

/** The cursor a reply names for its next page. */
function nextCursor(data: unknown): string | undefined {
  const held = isRow(data) ? data['next_cursor'] : undefined;
  return typeof held === 'string' && held !== '' ? held : undefined;
}

/** A page after the first: the read it goes on from, the cursor it starts at, and its first row. */
interface Turn {
  path: string;
  cursor: string;
  from: number;
}

/** A list with this many columns lets the reader choose which of them it shows. */
const CHOOSE_FROM = 5;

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

/** How many requests the key `id` answered this day (UTC): said once it is known, to who may know it. */
function AnsweredToday({ id }: { id: string }) {
  const { t, i18n } = useTranslation();
  const heading = useHeading();
  const { can } = useMe();
  const may = can('spend:read');
  const { state } = useLoad(
    async (signal) => {
      if (!may) return undefined;
      const now = Date.now();
      const day = (at: number) => new Date(at).toISOString().slice(0, 10);
      const query = { scope_type: 'key', scope_id: id, from: day(now), to: day(now + 86_400_000), limit: '200' };
      const { data } = await request<{ items: { requests: number }[]; next_cursor?: string | null }>(
        'GET',
        withQuery('/admin/v1/spend', query),
        { signal },
      );
      // A key that used more models than one page holds: a part of the number is not the number.
      return typeof data.next_cursor === 'string' ? undefined : data.items.reduce((sum, { requests }) => sum + requests, 0);
    },
    `${String(may)} ${id}`,
  );
  if (state.status !== 'ready' || state.data === undefined) return null;
  return <p>{t('kit.answeredToday', { n: new Intl.NumberFormat(i18n.language).format(state.data) })}</p>;
}

/** How many writes an action on several rows makes at once. */
const AT_ONCE = 4;
/** How many of several are written out before the others are only counted. */
const NAMED = 5;
/** The columns of what a list `shows` that are made of another field, which holds the id. */
const MADE_OF: Readonly<Record<NonNullable<ListPanel['shows']>, Readonly<Record<string, string>>>> = {
  key: { owner: 'owner_user_id' },
  request: { key: 'key_id' },
};
const ACTION_ICONS: Readonly<Record<string, IconName>> = { block: 'block', revoke: 'trash' };

/** What a second read says of the rows of a page, by their ids: nothing yet of an id it was not asked for,
 * and no entry for one it does not know. When the page is read again, what was said stays until it is said
 * anew. */
function useJoined(joined: ListPanel['joined'], rows: readonly Row[] | undefined, idField: string) {
  const [round, setRound] = useState(0);
  const [said, setSaid] = useState<{ of: ReadonlyMap<string, Row | undefined>; failed: boolean }>({
    of: new Map(),
    failed: false,
  });
  useEffect(() => {
    if (joined === undefined || rows === undefined || rows.length === 0) return undefined;
    const controller = new AbortController();
    const ids = rows.map((row) => scalar(row[idField]));
    const answer = (entries: readonly Row[], failed: boolean) => {
      if (controller.signal.aborted) return;
      const known = new Map(entries.map((entry) => [scalar(entry[joined.key]), entry]));
      setSaid({ of: new Map(ids.map((id) => [id, known.get(id)])), failed });
    };
    request<unknown>('GET', withQuery(joined.path, { ids: ids.join(',') }), { signal: controller.signal }).then(
      ({ data }) => answer(rowsOf(data, undefined) ?? [], false),
      () => answer([], true),
    );
    return () => controller.abort();
  }, [joined, rows, idField, round]);
  return { ...said, retry: () => setRound((n) => n + 1) };
}

function filtersFor<T extends Pick<ListPanel, 'filters'>>(panel: T, context: Values): T {
  if (panel.filters === undefined || !panel.filters.some((f) => typeof f !== 'string' && f.optionsFor !== undefined)) {
    return panel;
  }
  const filters = panel.filters.flatMap((filter): Filter[] => {
    if (typeof filter === 'string' || filter.optionsFor === undefined) return [filter];
    const options = filter.optionsFor(context);
    return options.length === 0 ? [] : [{ name: filter.name, options }];
  });
  return { ...panel, filters };
}

function ListData({
  panel,
  addressed,
  context,
}: {
  panel: ListPanel;
  addressed: boolean;
  context: Readonly<Record<string, string>>;
}) {
  const { t, i18n } = useTranslation();
  const heading = useHeading();
  const { can } = useMe();
  const offered = useOffered();
  const beside = useSidePanel();
  const base = fillPath(panel.path, context);
  const scoped = useMemo(() => filtersFor(panel, context), [panel, context]);
  const [chosen, choose] = useListState(scoped, addressed, panel.filters);
  const { filters: applied, window: span, open } = chosen;
  const own = useOwnOrganization(panel);
  const [size, setSize] = useState<PageSize>(PAGE_SIZES[0]);
  const limit: Values = size === PAGE_SIZES[0] ? {} : { limit: String(size) };
  const query = withQuery(base, { ...span, ...applied, ...limit });
  // The pages that were turned to after the first one, each by the cursor the one before it ended with.
  // They are of one query: another one starts at its first page, and so does this one when it is asked again.
  const [turned, setTurned] = useState<{ query: string; pages: readonly Turn[] }>({ query, pages: [] });
  if (turned.query !== query) setTurned({ query, pages: [] });
  const pages = turned.query === query ? turned.pages : [];
  const cursor = pages.at(-1)?.cursor ?? '';
  // What was read stays with the filters it was read with: they say which organization a row is of. A
  // time range is of the moment its first page is read, so that reading it again finds what came since.
  const { state, reload, rereading } = useLoad(
    async (signal) => {
      const path = pages.at(-1)?.path ?? withQuery(base, { ...windowQuery(panel.window, span), ...applied, ...limit });
      const { data: reply } = await request<unknown>('GET', withQuery(path, { cursor }), { signal });
      return { query, path, pages, reply, filters: applied };
    },
    withQuery(query, { cursor }),
    panel.poll === undefined ? undefined : panel.poll * 1000,
  );
  const [read, setRead] = useState(state.status === 'ready' ? state.data : undefined);
  if (state.status === 'ready' && state.data !== read) setRead(state.data);
  // While the reader turns to another page, the one before it stays.
  const turning = state.status === 'loading' && read?.query === query;
  const [shown, setShown] = useState<Beside | undefined>(undefined);
  // What is shown by the time a write is answered.
  const latest = useRef(shown);
  useEffect(() => {
    latest.current = shown;
  });
  // How often the row that is shown was written or found out of date: its details are read again.
  const [written, setWritten] = useState(0);
  // How often a form beside the list was sent: what it made can be something the list has to name.
  const [sent, setSent] = useState(0);
  // The secrets row actions returned, and whether the form beside the list shows one.
  const [secrets, setSecrets] = useState<readonly string[]>([]);
  const [formHolds, setFormHolds] = useState(false);
  // The action that waits for a yes: of the menu of one row, or of all that are selected.
  const [asking, setAsking] = useState<
    { action: RowAction; rows: readonly Row[]; filters: Values; together: boolean } | undefined
  >(undefined);
  // What is selected is on the page that is shown: another page starts without.
  const place = withQuery(query, { cursor });
  const [picks, setPicks] = useState<{ of: string; ids: ReadonlySet<string> }>({ of: place, ids: new Set() });
  if (picks.of !== place) setPicks({ of: place, ids: new Set() });
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<
    { action: string; done: number; failed: readonly { name: string; error: unknown }[] } | undefined
  >(undefined);
  const said = useRef<HTMLDivElement>(null);
  useEffect(() => {
    // The button that was used is off by now, and the focus with it.
    if (document.activeElement === document.body) said.current?.focus();
  }, [result]);
  const [failure, setFailure] = useState<unknown>(undefined);
  const idField = panel.idField ?? 'id';
  const { scopeField } = panel;
  const idFields = useMemo(() => (scopeField === undefined ? [idField] : [idField, scopeField]), [idField, scopeField]);
  useEffect(() => {
    // A later page that has lost its last row is not left empty: the one before it is the last now.
    if (state.status !== 'ready' || state.data.pages.length === 0) return;
    if (rowsOf(state.data.reply, panel.items)?.length === 0) {
      setTurned({ query: state.data.query, pages: state.data.pages.slice(0, -1) });
    }
  }, [state, panel.items]);

  const single = panel.detail !== undefined;
  /** The row whose details are open is told by the address where a row can be read by its id; a form never is. */
  const close = () => {
    if (single && shown?.kind !== 'form') choose({ open: undefined });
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
    const { reply, filters, pages: before } = state.data;
    const rows = rowsOf(reply, panel.items) ?? [];
    const same = held?.id === wanted ? held : undefined;
    const is = (row: Row | undefined) => row !== undefined && idOf(row, idFields) === wanted;
    const at = same?.at !== undefined && is(rows[same.at]) ? same.at : rows.findIndex(is);
    const row = rows[at];
    if (row !== undefined) {
      setShown({ kind: 'row', id: wanted, at, row, read: true, filters, opener: same?.opener ?? null });
    } else if (same === undefined) {
      setShown({ kind: 'row', id: wanted, at: undefined, row: { [idField]: wanted }, read: false, filters, opener: null });
    } else if (same.at !== undefined && nextCursor(reply) === undefined && before.length === 0) {
      // The panel follows its row; once the whole list is there without it, the row is gone.
      close();
    } else if (same.at !== undefined && single) {
      // It is on another page, if on any: what it is now, its own read says.
      setShown({ ...same, at: undefined });
      setWritten((n) => n + 1);
    }
  }, [state, open, panel.items, idFields]);

  async function run(action: RowAction, row: Row, filters: Values) {
    setAsking(undefined);
    setFailure(undefined);
    setResult(undefined);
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

  /** One write for each row, a few at a time; what failed stays selected. */
  async function runTogether(action: RowAction, chosenRows: readonly Row[], filters: Values) {
    setAsking(undefined);
    setFailure(undefined);
    setResult(undefined);
    setBusy(true);
    const errors = new Map<Row, unknown>();
    const waiting = [...chosenRows];
    const work = async () => {
      for (let row = waiting.shift(); row !== undefined; row = waiting.shift()) {
        try {
          await perform(action, {}, { ...filters, ...context, ...row });
        } catch (error) {
          errors.set(row, error);
        }
      }
    };
    await Promise.all(Array.from({ length: AT_ONCE }, work));
    const failed = chosenRows.filter((row) => errors.has(row));
    setBusy(false);
    setPicks((held) => (held.of === place ? { of: place, ids: new Set(failed.map((row) => idOf(row, idFields))) } : held));
    setResult({
      action: action.key,
      done: chosenRows.length - failed.length,
      failed: failed.map((row) => ({ name: nameOf(row), error: errors.get(row) })),
    });
    const open = latest.current;
    if (open?.kind === 'row' && chosenRows.some((row) => idOf(row, idFields) === open.id)) setWritten((n) => n + 1);
    reload();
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
          name: calledOf(label, idField === 'name' ? '' : scalar(shownAs(row)['name']), labelOf(row, idFields)),
          danger: action.confirm === true,
          onSelect: () =>
            action.confirm === true
              ? setAsking({ action, rows: [row], filters, together: false })
              : void run(action, row, filters),
        };
      });
  // The filters a row's forms depend on: under others the same id is another row.
  const scopeOf = (filters: Values): string =>
    (panel.rowForms ?? []).map(({ when }) => (when?.filter === undefined ? '' : (filters[when.filter.name] ?? ''))).join(' ');
  const forms = [
    ...(panel.create === undefined ? [] : [{ action: 'create', submit: panel.create }]),
    ...(panel.listForms ?? []),
  ].filter((form) => offered(form.submit));

  let empty: ReactNode;
  if (Object.entries(applied).some(([name, value]) => value.trim() !== '' && !(name === 'org_id' && value === own))) {
    empty = (
      <>
        <p>{t('kit.emptyFiltered')}</p>
        <button type="button" onClick={() => choose({ filters: {} })}>
          {t('actions.clear_filter')}
        </button>
      </>
    );
  } else if (panel.window !== undefined) empty = t('kit.emptyWindow');
  else if (panel.createAt !== undefined && offered(panel.createAt)) {
    empty = t('kit.emptyCreate', { action: t(`actions.${panel.createAt.action}`) });
  } else if (panel.create !== undefined && offered(panel.create)) {
    empty = t('kit.emptyCreate', { action: t('actions.create') });
  }

  const narrow = useNarrow();
  const hints = useId();
  const [hidden, setHidden] = useHiddenColumns(panel.path, panel.extra);
  const joined = panel.joined !== undefined && can(panel.joined.needs) ? panel.joined : undefined;
  const rows = useMemo(() => (read === undefined ? undefined : rowsOf(read.reply, panel.items)), [read, panel.items]);
  const { of: entries, failed: unjoined, retry } = useJoined(joined, rows, idField);
  /** A request in the fields a reader knows it by. The gateway names the key it refused, or has its start;
   * the others are named by the list of keys, and one that list does not have by its id. */
  const requestRow = (row: Row): Row => {
    const log = row as LogRow;
    const said = outcomeText(log);
    return {
      ...row,
      result: outcomeTone(log),
      time: row['started_at'],
      what_happened: t(said.key, said.values),
      key: log.rejected_key?.name || titles.get(scalar(row['key_id'])) || keyStart(log.key_prefix ?? null) || row['key_id'],
      model: row['requested_model'],
      status: row['http_status'],
      took: row['duration_ms'],
    };
  };
  /** A row as it is shown: with what was read beside it, or a dash where nothing is known of it. */
  const shownAs = (row: Row): Row => {
    const id = scalar(row[idField]);
    const whole = { ...row, ...entries.get(id) };
    const words = { serviceAccount: t('kit.serviceAccount'), neverUsed: t('kit.neverUsed') };
    const told =
      panel.shows === 'key' ? keyRow(whole, new Date(), words) : panel.shows === 'request' ? requestRow(whole) : whole;
    if (joined === undefined || !entries.has(id) || entries.get(id) !== undefined) return told;
    return { ...told, ...Object.fromEntries(joined.columns.map((name) => [name, '—'])) };
  };
  const plain = usePlain();
  const all = columnsOf(rows ?? [], panel.columns).filter(
    (name) => joined !== undefined || panel.joined?.columns.includes(name) !== true,
  );
  // The column that opens the row always stays, in a narrow window with those before it.
  const opens = panel.opens ?? all[0];
  const nameOf = (row: Row): string => {
    const shown = shownAs(row);
    return (
      scalar(shown['name']) ||
      labelOf(row, idFields) ||
      (opens === undefined ? '' : plain(panel.words?.[opens] ?? opens, shown[opens]))
    );
  };
  const namesOf = (of: readonly Row[]): string => {
    const names = of.slice(0, NAMED).map(nameOf).join(', ');
    return of.length > NAMED ? t('kit.andMore', { names, n: of.length - NAMED }) : names;
  };
  const picked = (rows ?? []).filter((row) => picks.ids.has(idOf(row, idFields)));
  const together = narrow
    ? []
    : (panel.select ?? []).flatMap((key) => {
        const action = actions.find((one) => one.key === key);
        if (action === undefined) return [];
        const unfit = picked.filter((row) => !applies(action.when, row, read?.filters ?? {}));
        return [{ action, unfit, label: t(`actions.${key}`), hint: `${hints}-${key}` }];
      });
  const optional = narrow || all.length < CHOOSE_FROM ? [] : all.filter((name) => name !== opens);
  const columns =
    narrow && (all.length > 2 || panel.secondary !== undefined)
      ? all.filter((name, at) => at <= all.indexOf(opens ?? '') || isState(name))
      : all.filter((name) => !optional.includes(name) || !hidden.includes(name));

  const kindsOf = (name: string) =>
    kindsIn(rows ?? [], (panel.shows === undefined ? undefined : MADE_OF[panel.shows][name]) ?? name, panel.path);
  const below = narrow ? panel.secondary : undefined;
  const titled = [...new Set([...columns, ...(below ?? [])])].filter((name) => kindsOf(name).length > 0);
  const titles = useObjectNames([...new Set(titled.flatMap(kindsOf))].sort(), sent);

  const absent = state.status === 'error' ? absentText(state.error, panel.absent) : undefined;
  if (absent !== undefined) return <p>{t(absent)}</p>;
  let body: ReactNode;
  if (state.status === 'error') {
    body = <Failure error={state.error} onRetry={reload} />;
  } else if (read === undefined || (state.status === 'loading' && !turning)) {
    body = <p role="status">{t('shell.loading')}</p>;
  } else {
    const { path, reply, filters, pages: before } = read;
    if (rows === undefined) {
      body = <ReplyDocument data={reply} />;
    } else {
      const next = nextCursor(reply);
      const from = before.at(-1)?.from ?? 1;
      // A list without pages has none to be longer, nor has one that says itself how long they are.
      const sized = isRow(reply) && 'next_cursor' in reply && !new URLSearchParams(base.split('?')[1]).has('limit');
      const flagged = panel.flag !== undefined && rows.some((row) => Boolean(row[panel.flag?.field ?? '']));
      body = (
        <>
          {panel.flag !== undefined && flagged ? (
            <Notice level="warning" data-notice={panel.flag.field}>
              {t(panel.flag.text)}
            </Notice>
          ) : null}
          {joined !== undefined && unjoined ? (
            <Notice level="warning" role="status">
              {t('kit.columnsFailed', { columns: joined.columns.map((name) => heading(name)).join(i18n.language.startsWith('zh') ? '、' : ', ') })}
              <button type="button" className="link-button" onClick={retry}>
                {t('actions.retry')}
              </button>
            </Notice>
          ) : null}
          <RowsTable
            caption={path}
            rows={rows}
            columns={columns}
            opens={opens}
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
            shownAs={shownAs}
            pick={together.length === 0 ? undefined : { ids: picks.ids, onPick: (ids) => setPicks({ of: place, ids }), nameOf }}
            names={{ columns: titled, of: titles }}
            words={panel.words}
            below={below}
          />
          {rows.length === 0 ? null : (
            <PageBar
              from={from}
              to={from + rows.length - 1}
              size={size}
              onSize={sized ? setSize : undefined}
              onPrevious={before.length === 0 ? undefined : () => setTurned({ query, pages: before.slice(0, -1) })}
              onNext={
                next === undefined
                  ? undefined
                  : () => setTurned({ query, pages: [...before, { path, cursor: next, from: from + rows.length }] })
              }
            />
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
      about={
        panel.shows === 'request'
          ? (doc) => (isRow(doc) ? <RequestFacts doc={doc} told={shownAs(doc)} names={titles} /> : null)
          : undefined
      }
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
  const choices = {
    columns: optional.map((name) => ({ name, label: heading(name, all), shown: !hidden.includes(name) })),
    onToggle: (name: string) => setHidden(hidden.includes(name) ? hidden.filter((other) => other !== name) : [...hidden, name]),
  };
  const offers = (
    <>
      {panel.createAt === undefined ? null : <LinkView panel={panel.createAt} />}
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
      {together.map(({ action, unfit, label, hint }) => (
        <button
          key={action.key}
          type="button"
          className="text"
          disabled={busy || picked.length === 0 || unfit.length > 0}
          aria-describedby={unfit.length === 0 ? undefined : hint}
          onClick={() => setAsking({ action, rows: picked, filters: read?.filters ?? {}, together: true })}
        >
          <Icon name={ACTION_ICONS[action.key] ?? 'more'} />
          {label}
        </button>
      ))}
      {together.length === 0 || picked.length === 0 ? null : (
        <span className="hint">{t('kit.selected', { n: picked.length })}</span>
      )}
      {isNarrowed(panel) || optional.length === 0 ? null : <ColumnPicker {...choices} />}
    </>
  );
  const items = shown?.kind === 'row' && shown.read ? itemsOf(shown.row, shown.filters) : [];
  const told = shown?.kind === 'row' ? shownAs(shown.row) : undefined;
  const one = asking?.rows[0];
  // An action that several rows can share says what it does; the others only ask.
  const explained = asking !== undefined && panel.select?.includes(asking.action.key) === true;
  let message = '';
  if (asking !== undefined && asking.rows.length > 1) {
    message = t('kit.confirmMany', { n: asking.rows.length, names: namesOf(asking.rows) });
  } else if (one !== undefined) {
    message = t('kit.confirmRow', { id: explained || panel.shows === 'key' ? nameOf(one) : labelOf(one, idFields) });
  }
  // The time a request came in names it; one that is only known by its id has none yet.
  const came = panel.shows === 'request' ? scalar(told?.['time']) : '';
  const stateField =
    told === undefined || panel.shows === 'request'
      ? undefined
      : ['status', 'state'].find((name) => scalar(told[name]) !== '');
  return (
    <>
      <TitleActions>{offers}</TitleActions>
      {shown?.kind === 'row' ? null : outcome}
      {result === undefined ? null : (
        <Notice level={result.failed.length === 0 ? 'ok' : 'warning'} role="status" tabIndex={-1} ref={said}>
          <p>
            {[
              ...(result.done === 0 ? [] : [t(`done.${result.action}`, { n: result.done })]),
              ...(result.failed.length === 0 ? [] : [t('kit.failedCount', { n: result.failed.length })]),
            ].join(', ')}
          </p>
          {result.failed.length === 0 ? null : (
            <ul>
              {result.failed.map(({ name, error }, at) => (
                <li key={`${String(at)} ${name}`}>
                  <Text>{`${name}: `}</Text>
                  <Reason error={error} />
                </li>
              ))}
            </ul>
          )}
          <button type="button" className="icon-button" aria-label={t('actions.close')} onClick={() => setResult(undefined)}>
            <Icon name="close" />
          </button>
        </Notice>
      )}
      {panel.shortcuts === undefined ? null : (
        <Shortcuts shortcuts={panel.shortcuts} filters={applied} onChange={(filters) => choose({ filters })} />
      )}
      <div className="list" aria-busy={turning}>
        <ListBar panel={scoped} state={chosen} onChange={choose} {...choices} />
        {together.map(({ action, unfit, hint }) =>
          unfit.length === 0 ? null : (
            <p key={hint} id={hint} className="hint">
              {t(`unfit.${action.key}`, { names: namesOf(unfit) })}
            </p>
          ),
        )}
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
            onDone={() => {
              setSent((n) => n + 1);
              reload();
            }}
            onSecret={setFormHolds}
            lead
            context={context}
          />
        </SidePanel>
      ) : null}
      {shown?.kind === 'row' ? (
        <SidePanel
          key={shown.id}
          title={
            came === ''
              ? t('kit.detailOf', { name: nameOf(shown.row) })
              : t('logs.request_at', { time: clock(came, new Date(), i18n.language) })
          }
          mark={stateField === undefined ? null : <Cell name={stateField} value={scalar(told?.[stateField])} />}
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
        message={message}
        confirmLabel={t('dialog.confirm')}
        cancelLabel={t('dialog.cancel')}
        onConfirm={() => {
          if (asking === undefined || one === undefined) return;
          if (asking.together) void runTogether(asking.action, asking.rows, asking.filters);
          else void run(asking.action, one, asking.filters);
        }}
        onCancel={() => setAsking(undefined)}
      >
        {explained ? (
          <>
            <p>{t(`consequences.${asking.action.key}`)}</p>
            {panel.shows === 'key' && asking.rows.length === 1 ? <AnsweredToday id={scalar(one?.[idField])} /> : null}
          </>
        ) : null}
      </ConfirmDialog>
    </>
  );
}

function ReportView({ panel, given }: { panel: ReportPanel; given: Values | undefined }) {
  return (
    <ParamGate path={panel.path} params={panel.params} given={given}>
      {(context) => <ReportData panel={panel} context={context} />}
    </ParamGate>
  );
}

function ReportData({ panel, context }: { panel: ReportPanel; context: Readonly<Record<string, string>> }) {
  const { t } = useTranslation();
  const base = fillPath(panel.path, context);
  const [chosen, choose] = useListState(panel, false);
  const { filters, window: span } = chosen;
  const { state, reload } = useLoad(
    async (signal) => {
      const path = withQuery(base, { ...windowQuery(panel.window, span), ...filters });
      return { path, reply: (await request<unknown>('GET', path, { signal })).data };
    },
    withQuery(base, { ...span, ...filters }),
  );
  const absent = state.status === 'error' ? absentText(state.error, panel.absent) : undefined;
  if (absent !== undefined) return <p>{t(absent)}</p>;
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

function SettingView({ panel, lead, given }: { panel: SettingPanel; lead: boolean; given: Values | undefined }) {
  const writable = useOffered()(panel);
  return (
    <ParamGate path={panel.path} given={given}>
      {(context) => <SettingForm panel={panel} path={fillPath(panel.path, context)} writable={writable} lead={lead} />}
    </ParamGate>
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
  if (!offered(panel)) return null;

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
 * and a form starts with them; those in `context` were chosen above the panel, and a form has no field of
 * them. */
export function PanelView({
  panel,
  lead,
  addressed = false,
  context,
  given = context,
  onDone = () => undefined,
}: {
  panel: Panel;
  lead: boolean;
  addressed?: boolean;
  context?: Values | undefined;
  given?: Values | undefined;
  /** Told that the form was sent. */
  onDone?: () => void;
}) {
  const { t } = useTranslation();
  const offered = useOffered();
  switch (panel.kind) {
    case 'list':
      return <ListView panel={panel} addressed={addressed} given={given} />;
    case 'setting':
      return <SettingView panel={panel} lead={lead} given={context} />;
    case 'form':
      return offered(panel.submit) ? (
        <WriteForm
          actionKey={panel.action}
          submit={panel.submit}
          onDone={onDone}
          lead={lead}
          given={given ?? {}}
          context={context ?? {}}
        />
      ) : null;
    case 'upload':
      return <UploadView panel={panel} />;
    case 'integration_form':
      return <IntegrationForm panel={panel} lead={lead} />;
    case 'note':
      return <p>{t(panel.text)}</p>;
    case 'link':
      return <LinkView panel={panel} />;
    case 'report':
      return <ReportView panel={panel} given={given} />;
    case 'widget':
      return <WidgetView panel={panel} />;
  }
}

/** What a panel asks for before it can be shown, as the kinds of objects or the names; '' when it is nothing. */
function askedBy(panel: Panel): string {
  const path =
    panel.kind === 'form' ? panel.submit.path : 'path' in panel && panel.kind !== 'upload' ? panel.path : '';
  return pathParams(path)
    .map((name) => `${name}:${objectKindOf(name, path) ?? ''}`)
    .join(' ');
}

/** The panels of a section, each with its title when there are several. What several of them are of is asked
 * for once, above the first of them. */
export function SectionPanels({ panels, addressed }: { panels: readonly Panel[]; addressed: boolean }) {
  const { t } = useTranslation();
  const caller = useMe();
  const several = panels.filter((panel) => isThere(panel, caller) && blockTitle(panel) !== undefined).length > 1;
  const lead = leadPanel(panels);
  const firstList = panels.findIndex((panel) => panel.kind === 'list');
  const view = (at: number, context?: Values) => {
    const panel = panels[at];
    if (panel === undefined || !isThere(panel, caller)) return null;
    const shown = <PanelView key={at} panel={panel} lead={at === lead} addressed={addressed && at === firstList} context={context} />;
    const title = several ? blockTitle(panel) : undefined;
    return title === undefined ? (
      shown
    ) : (
      <Block key={at} title={t(title)}>
        {shown}
      </Block>
    );
  };
  const asked = panels.map((panel) => (isThere(panel, caller) ? askedBy(panel) : ''));
  return panels.map((panel, at) => {
    const together = asked.flatMap((what, other) => (what !== '' && what === asked[at] ? [other] : []));
    if (together.length < 2) return view(at);
    if (together[0] !== at) return null;
    return (
      <ParamGate
        key={at}
        path={panel.kind === 'form' ? panel.submit.path : 'path' in panel ? panel.path : ''}
        params={'params' in panel ? panel.params : undefined}
      >
        {(context) => together.map((one) => view(one, context))}
      </ParamGate>
    );
  });
}
