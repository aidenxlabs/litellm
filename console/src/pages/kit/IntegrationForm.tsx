import { useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError } from '../../api/errors';
import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { JsonEditor } from '../../components/Json';
import { checkJson } from '../../components/jsonCheck';
import { Text } from '../../components/Text';
import { Failure, Notice } from './Failure';
import { JsonView, OnlyInJson, ViewSwitch, foundIn, showMistake, useFormOrJson } from './FormOrJson';
import { ObjectPicker, WHOLE_ID, fieldText } from './ObjectPicker';
import { isDoc, writeAt } from './settingDraft';
import type { Field, FieldType, IntegrationFormPanel, Submit } from './types';
import { useLoad } from './useLoad';
import { entriesOf, foundAt, keptBeside, keptPaths, spacedIn, takeBody, typed, withKept } from './write';
import type { Body, Misfit, Taken, Values } from './write';

interface Property {
  type?: string;
  enum?: string[];
  items?: { type?: string };
}

interface Schema {
  properties?: Record<string, Property>;
  required?: string[];
}

export interface Kind {
  id: string;
  family?: string;
  schema?: Schema;
}

const SCOPES = ['global', 'org', 'team', 'key'] as const;

/** What the form holds: each value as it stands in its control. */
export interface Draft {
  kind: string;
  name: string;
  scope: (typeof SCOPES)[number];
  /** The id of what the destination is for; '' when it is for all. */
  scopeId: string;
  credential: string;
  /** What the kind is set up with. */
  values: Values;
}

/** The form, with what was written as JSON that none of its controls holds. */
interface Entry {
  draft: Draft;
  kept: Body;
}

/** The request, with the fields that are texts of its own. */
const CREATE: Submit = {
  method: 'POST',
  path: '/admin/v1/integrations',
  fields: [{ name: 'name' }, { name: 'kind' }, { name: 'credential_id' }],
};
/** What the form takes apart of the request. */
const PARTS = ['scope', 'config'];

const TYPES: Readonly<Record<string, FieldType>> = { boolean: 'bool', integer: 'number', number: 'number', array: 'list', object: 'json' };

/** Whether `raw` is no JSON where the schema takes an object. */
const unreadable = (property: Property, raw: string): boolean =>
  property.enum === undefined && property.type === 'object' && raw.trim() !== '' && checkJson(raw).problem !== undefined;

/** What a kind with this `schema` is set up with, as fields. */
const fieldsOf = (schema: Schema = {}): readonly Field[] =>
  Object.entries(schema.properties ?? {}).map(([name, { type = '' }]) => ({ name, type: TYPES[type] ?? 'text' }));

/** The entries of a list, which its control holds with commas between them. */
const listed = (raw: string): readonly string[] =>
  raw
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry !== '');

/** Whom the destination is for, as far as that is known. */
const scopeOf = ({ scope, scopeId }: Draft): Body =>
  scope === 'global' || scopeId.trim() === '' ? { type: scope } : { type: scope, [`${scope}_id`]: scopeId.trim() };

/** The request that the form makes so far: what is not filled in is not in it, and neither is a text that is
 * `unreadable`. What the kind is set up with is typed as its schema says; a value that does not fit it is left for the
 * gateway to refuse, with the field path. */
export function integrationBody(of: Draft, kinds: readonly Kind[]): Body {
  const chosen = kinds.find(({ id }) => id === of.kind);
  const config = fieldsOf(chosen?.schema).flatMap((field) => {
    const raw = of.values[field.name] ?? '';
    if (raw.trim() === '' || unreadable(chosen?.schema?.properties?.[field.name] ?? {}, raw)) return [];
    return [[field.name, field.type === 'list' ? listed(raw) : typed(field, raw)]];
  });
  return {
    scope: scopeOf(of),
    ...(chosen === undefined ? {} : { kind: chosen.id }),
    ...(of.name === '' ? {} : { name: of.name }),
    ...(chosen === undefined ? {} : { config: Object.fromEntries(config) as Body }),
    ...(of.credential.trim() === '' ? {} : { credential_id: of.credential.trim() }),
  };
}

/** The form with this `draft`: what that says of the request is no longer `kept`. */
const entered = (draft: Draft, kept: Body, kinds: readonly Kind[]): Entry => ({ draft, kept: keptBeside(integrationBody(draft, kinds), kept) });

/** What the controls of a kind with this `schema` hold of `config`, or the first member they cannot show. */
function takeConfig(schema: Schema | undefined, config: Body): Taken | Misfit {
  const fields = fieldsOf(schema);
  const found = takeBody({ method: 'POST', path: '', fields }, config);
  if ('path' in found) return foundAt('config', found);
  const values: Record<string, string> = { ...found.values };
  for (const { name } of fields.filter(({ name, type }) => type === 'list' && name in values)) {
    const entries = entriesOf(values[name] ?? '');
    const at = entries.findIndex((entry) => listed(entry)[0] !== entry);
    if (at >= 0) return { path: `config.${name}.${String(at)}`, expected: 'entry' };
    values[name] = entries.join(', ');
  }
  return { values, kept: found.kept };
}

/** What the form holds of whom the destination is for. */
function takeScope(scope: unknown): (Pick<Draft, 'scope' | 'scopeId'> & { kept: Body }) | Misfit {
  if (!isDoc(scope)) return { path: 'scope', expected: 'object' };
  const type = SCOPES.find((one) => one === scope['type']);
  if (type === undefined) return { path: 'scope.type', expected: 'offered' };
  const id = `${type}_id`;
  const extra = Object.keys(scope).find((name) => name !== 'type' && (type === 'global' || name !== id));
  if (extra !== undefined) return { path: `scope.${extra}`, expected: 'absent' };
  const found = takeBody({ method: 'POST', path: '', fields: [{ name: id }], body: { type } }, scope);
  const wrong = 'path' in found ? found : spacedIn(found.values);
  if (wrong !== undefined) return foundAt('scope', wrong);
  const { values, kept } = found as Taken;
  return { scope: type, scopeId: values[id] ?? '', kept };
}

/** The request `doc` as the form has it, or the first member it cannot show. Without a `scope` it is for all. */
export function takeIntegration(doc: Body, kinds: readonly Kind[]): Entry | Misfit {
  const found = takeBody(CREATE, doc);
  if ('path' in found) return found;
  const { kind = '', name = '', credential_id: credential = '' } = found.values;
  const chosen = kinds.find(({ id }) => id === kind);
  if (kind !== '' && chosen === undefined) return { path: 'kind', expected: 'offered' };
  const wrong = spacedIn({ credential_id: credential });
  if (wrong !== undefined) return wrong;
  const whom = takeScope(doc['scope'] ?? { type: 'global' });
  if ('path' in whom) return whom;
  const written = doc['config'] ?? {};
  if (!isDoc(written)) return { path: 'config', expected: 'object' };
  const config = chosen === undefined ? { values: {}, kept: written } : takeConfig(chosen.schema, written);
  if ('path' in config) return config;
  const { kept: scope, ...rest } = whom;
  return entered(
    { kind, name, credential, ...rest, values: config.values },
    { ...found.kept, scope, ...(isDoc(doc['config']) ? { config: config.kept } : {}) },
    kinds,
  );
}

/** The form once `kind` is chosen in it. Another kind is set up with nothing of the last one; the first one takes what
 * was written for it, as far as its controls can show that. */
function withKind({ draft, kept }: Entry, kind: string, kinds: readonly Kind[]): Entry {
  const written = draft.kind === '' && isDoc(kept['config']) ? kept['config'] : {};
  const { schema } = kinds.find(({ id }) => id === kind) ?? {};
  const held = Object.entries(written).map(([name, value]): Taken => {
    const found = takeConfig(schema, { [name]: value });
    return 'path' in found ? { values: {}, kept: { [name]: value } } : found;
  });
  const values = Object.fromEntries(held.flatMap((one) => Object.entries(one.values)));
  const config = Object.fromEntries(held.flatMap((one) => Object.entries(one.kept)));
  const left = writeAt(kept, 'config', Object.keys(config).length === 0 ? undefined : config) as Body;
  return entered({ ...draft, kind, values }, left, kinds);
}

function refuses(path: string | undefined, name: string): boolean {
  if (path === undefined) return false;
  const bare = path.replace(/^config\./, '');
  return bare === name || bare.startsWith(`${name}.`) || bare.startsWith(`${name}[`);
}

function SchemaField({
  id,
  name,
  property,
  required,
  value,
  invalid,
  wrong,
  onChange,
}: {
  id: string;
  name: string;
  property: Property;
  required: boolean;
  value: string;
  invalid: boolean;
  /** Why the form was not sent: the text is no JSON. */
  wrong: string | undefined;
  onChange: (value: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const common = { id, 'aria-invalid': invalid, required };
  const labelKey = `fields.${name}`;
  const labelText = !i18n.language.startsWith('en') && i18n.exists(labelKey) ? t(labelKey) : name;
  let input;
  if (property.enum !== undefined) {
    // A value that the kind does not list is shown and kept all the same.
    const options = value === '' || property.enum.includes(value) ? property.enum : [...property.enum, value];
    input = (
      <select {...common} value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="" />
        {options.map((choice) => (
          <option key={choice} value={choice}>
            {choice}
          </option>
        ))}
      </select>
    );
  } else if (property.type === 'boolean') {
    input = (
      <input
        {...common}
        type="checkbox"
        checked={value === 'true'}
        onChange={(event) => onChange(event.target.checked ? 'true' : 'false')}
      />
    );
  } else if (property.type === 'object') {
    input = <JsonEditor id={id} required={required} invalid={invalid} value={value} onChange={onChange} wrong={wrong} />;
  } else {
    input = (
      <input
        {...common}
        type={property.type === 'integer' || property.type === 'number' ? 'number' : 'text'}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    );
  }
  return (
    <div>
      <label htmlFor={id}>
        <Text>{labelText}</Text>
      </label>
      {input}
    </div>
  );
}

/** Creates a destination of a kind the gateway lists: the form's fields are the kind's own
 * schema, so the page never names a field the gateway did not declare. A 422 shows the path of the
 * field it refused. */
export function IntegrationForm({ panel, lead }: { panel: IntegrationFormPanel; lead: boolean }) {
  const { t } = useTranslation();
  const { can, organization } = useMe();
  const id = useId();
  const kindsId = useId();
  const nameId = useId();
  const scopeId = useId();
  const scopeValueId = useId();
  const credentialId = useId();
  const { state, reload } = useLoad(
    async (signal) => (await request<{ data: Kind[] }>('GET', '/admin/v1/integration-kinds', { signal })).data.data,
    'integration-kinds',
  );
  const start: Draft = {
    kind: '',
    name: '',
    scope: organization === undefined ? 'global' : 'org',
    scopeId: organization ?? '',
    credential: '',
    values: {},
  };
  const [entry, setEntry] = useState<Entry>({ draft: start, kept: {} });
  /** What is written as JSON; undefined while it is what the form makes. */
  const [text, setText] = useState<string | undefined>(undefined);
  const [failure, setFailure] = useState<unknown>(undefined);
  const [created, setCreated] = useState(false);
  // Whether the reader tried to send a text that is no JSON, or to leave the form with one.
  const [tried, setTried] = useState(false);
  const [wrongId, setWrongId] = useState<'scope' | 'credential' | undefined>(undefined);
  const form = useRef<HTMLFormElement>(null);
  /** How often something was changed in each view, and how many requests of each are on their way. Two clicks can come
   * before the first is drawn. */
  const changes = useRef({ form: 0, json: 0 });
  const sending = useRef({ form: 0, json: 0 });
  /** Those that are on their way, as they are drawn. */
  const [drawn, setDrawn] = useState({ form: 0, json: 0 });

  const { draft, kept } = entry;
  const kinds = state.status === 'ready' ? state.data : [];
  const scopes = SCOPES.filter((choice) => choice !== 'global' || organization === undefined);
  const chosen = kinds.find((candidate) => candidate.id === draft.kind);
  const properties = Object.entries(chosen?.schema?.properties ?? {});
  /** The first of them whose text is no JSON. */
  const stuck = properties.find(([name, definition]) => unreadable(definition, draft.values[name] ?? ''))?.[0];

  /** The request `doc` as the form has it. What it does not say of its scope is as the form starts. */
  function read(doc: Body): Entry | Misfit {
    const found = takeIntegration({ ...doc, scope: doc['scope'] ?? scopeOf(start) }, kinds);
    return 'path' in found || scopes.includes(found.draft.scope) ? found : { path: 'scope.type', expected: 'offered' };
  }

  /** A mistake of a control, or a text that is no JSON, is shown and has the focus. */
  function leaveForm(): boolean {
    if (showMistake(form.current)) return false;
    if (stuck === undefined) return true;
    setTried(true);
    document.getElementById(`${id}-${stuck}`)?.focus();
    return false;
  }

  const views = useFormOrJson({
    document: withKept(integrationBody(draft, kinds), kept),
    text,
    onText: (next) => {
      if (next !== undefined) changes.current.json += 1;
      setText(next);
    },
    leaveForm,
    judge: (doc) => foundIn(t, doc, read),
    refuse: (doc) => foundIn(t, doc),
    // Nothing was found wrong with it.
    take: (doc) => setEntry(read(doc as Body) as Entry),
    // What was said of one view is over once the other is on show.
    onShow: () => {
      setFailure(undefined);
      setWrongId(undefined);
      setTried(false);
    },
  });
  const asJson = views.view === 'json';
  /** Whether nothing more is sent for now: what is written as JSON is sent once, with nothing else on its way. */
  const waits = (on: typeof drawn) => on.json > 0 || (asJson && on.form > 0);

  if (panel.needs !== undefined && !can(panel.needs)) return null;
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;

  const fieldPath = failure instanceof ApiError ? failure.field : undefined;

  function change(next: (held: Entry) => Entry) {
    changes.current.form += 1;
    setEntry(next);
  }
  const put = (part: Partial<Draft>) => change((held) => entered({ ...held.draft, ...part }, held.kept, kinds));

  /** Counts a request of this view that goes on its way (1) or is back (-1). */
  function count(by: 1 | -1) {
    sending.current[views.view] += by;
    setDrawn({ ...sending.current });
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (waits(sending.current)) return;
    const doc = views.read()?.doc;
    // Why it cannot be sent is said by its view.
    if (!isDoc(doc) || (!asJson && chosen === undefined)) return;
    setFailure(undefined);
    setCreated(false);
    setWrongId(undefined);
    if (!asJson) {
      if (draft.scope !== 'global' && !WHOLE_ID.test(draft.scopeId.trim())) {
        setWrongId('scope');
        return;
      }
      if (draft.credential.trim() !== '' && !WHOLE_ID.test(draft.credential.trim())) {
        setWrongId('credential');
        return;
      }
      setTried(stuck !== undefined);
      if (stuck !== undefined) return;
    }
    // A name that is not filled in is for the gateway to refuse.
    const body = asJson ? doc : { scope: doc['scope'], kind: doc['kind'], name: '', ...doc };
    const before = { ...changes.current };
    count(1);
    try {
      await request('POST', CREATE.path, { body, idempotencyKey: crypto.randomUUID() });
      setCreated(true);
      // What the reader wrote meanwhile is the next one.
      if (changes.current.json !== before.json || (asJson && changes.current.form !== before.form)) return;
      // Its kind, whom it is for and its credential are there for the next one, as far as the form can show them.
      const sent = asJson ? read(doc) : undefined;
      setEntry((held) => ({ draft: { ...(sent === undefined || 'path' in sent ? held : sent).draft, name: '', values: {} }, kept: {} }));
      setText(undefined);
    } catch (error) {
      setFailure(error);
    } finally {
      count(-1);
    }
  }

  return (
    <form ref={form} noValidate onSubmit={(event) => void submit(event)} aria-label={t('actions.create')}>
      <header className="form-head">
        <ViewSwitch of={views} />
      </header>
      {asJson ? (
        <JsonView of={views} id={id} label={t('fields.body')} />
      ) : (
        <>
          <div>
            <label htmlFor={kindsId}>{t('fields.kind')}</label>
            <select
              id={kindsId}
              value={draft.kind}
              onChange={(event) => {
                // What was refused of the last kind is gone with all that was set up for it.
                if (properties.some(([property]) => refuses(fieldPath, property))) setFailure(undefined);
                change((held) => withKind(held, event.target.value, kinds));
              }}
              required
            >
              <option value="">{t('kit.chooseOne')}</option>
              {state.data.map((candidate) => (
                <option key={candidate.id} value={candidate.id}>
                  {candidate.id}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label htmlFor={nameId}>{t('fields.name')}</label>
            <input id={nameId} value={draft.name} onChange={(event) => put({ name: event.target.value })} required />
          </div>
          <div>
            <label htmlFor={scopeId}>{t('fields.scope_type')}</label>
            <select
              id={scopeId}
              value={draft.scope}
              onChange={(event) => {
                const scope = event.target.value as Draft['scope'];
                // An id is of what it was chosen for.
                change((held) => entered({ ...held.draft, scope, scopeId: '' }, writeAt(held.kept, 'scope', undefined) as Body, kinds));
                setWrongId((held) => (held === 'scope' ? undefined : held));
              }}
            >
              {scopes.map((choice) => (
                <option key={choice} value={choice}>
                  {t(`options.scope_type.${choice}`)}
                </option>
              ))}
            </select>
          </div>
          {draft.scope === 'global' ? null : (
            <div>
              <label htmlFor={scopeValueId}>{t(fieldText('scope_id', draft.scope))}</label>
              <ObjectPicker
                key={draft.scope}
                kind={draft.scope}
                id={scopeValueId}
                value={draft.scopeId}
                onChange={(next) => {
                  setWrongId((held) => (held === 'scope' ? undefined : held));
                  put({ scopeId: next });
                }}
                required
                invalid={wrongId === 'scope'}
                placeholder={t('kit.chooseOne')}
              />
              {wrongId === 'scope' ? (
                <p role="alert">{t('kit.invalidField', { field: t(fieldText('scope_id', draft.scope)) })}</p>
              ) : null}
            </div>
          )}
          <div>
            <label htmlFor={credentialId}>{t('fields.credential_id')}</label>
            <ObjectPicker
              kind="credential"
              id={credentialId}
              value={draft.credential}
              onChange={(next) => {
                setWrongId((held) => (held === 'credential' ? undefined : held));
                put({ credential: next });
              }}
              required={false}
              invalid={wrongId === 'credential'}
              placeholder={t('kit.notSet')}
            />
            {wrongId === 'credential' ? (
              <p role="alert">{t('kit.invalidField', { field: t('fields.credential_id') })}</p>
            ) : null}
          </div>
          {properties.map(([property, definition]) => (
            <SchemaField
              key={property}
              id={`${id}-${property}`}
              name={property}
              property={definition}
              required={chosen?.schema?.required?.includes(property) ?? false}
              value={draft.values[property] ?? ''}
              invalid={refuses(fieldPath, property)}
              wrong={tried && unreadable(definition, draft.values[property] ?? '') ? t('kit.invalidJson') : undefined}
              onChange={(value) =>
                change((held) => entered({ ...held.draft, values: { ...held.draft.values, [property]: value } }, held.kept, kinds))
              }
            />
          ))}
          <OnlyInJson entries={keptPaths(CREATE, kept, PARTS).map((path) => ({ path }))} onOpen={() => views.show('json')} />
        </>
      )}
      <button type="submit" className={lead ? 'primary' : undefined} disabled={waits(drawn)}>
        {t('actions.create')}
      </button>
      {fieldPath === undefined ? null : (
        <Notice level="error" role="alert" data-field-path={fieldPath}>
          {t('kit.refusedField', { path: fieldPath })}
        </Notice>
      )}
      {failure === undefined || fieldPath !== undefined ? null : <Failure error={failure} />}
      {created ? (
        <Notice level="ok" role="status">
          {t('kit.created')}
        </Notice>
      ) : null}
    </form>
  );
}
