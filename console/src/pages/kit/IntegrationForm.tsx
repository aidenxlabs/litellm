import { useId, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError } from '../../api/errors';
import { request } from '../../api/request';
import { useMe } from '../../auth/AuthProvider';
import { JsonEditor } from '../../components/Json';
import { checkJson } from '../../components/jsonCheck';
import { Text } from '../../components/Text';
import { Failure, Notice } from './Failure';
import { ObjectPicker, WHOLE_ID, fieldText } from './ObjectPicker';
import type { IntegrationFormPanel } from './types';
import { useLoad } from './useLoad';

interface Property {
  type?: string;
  enum?: string[];
  items?: { type?: string };
}

interface Schema {
  properties?: Record<string, Property>;
  required?: string[];
}

interface Kind {
  id: string;
  family?: string;
  schema?: Schema;
}

const SCOPES = ['global', 'org', 'team', 'key'] as const;

/** Whether `raw` is no JSON where the schema takes an object. */
const unreadable = (property: Property, raw: string): boolean =>
  property.enum === undefined && property.type === 'object' && raw.trim() !== '' && checkJson(raw).problem !== undefined;

/** The config object the schema's fields make: each value typed as the schema says, none of them `unreadable`. A
 * value the schema types and the text does not fit is left for the gateway to refuse, with the field path. */
function configOf(schema: Schema, values: Record<string, string>): Record<string, unknown> {
  const config: Record<string, unknown> = {};
  for (const [name, property] of Object.entries(schema.properties ?? {})) {
    const raw = values[name] ?? '';
    if (property.type === 'boolean') {
      if (raw !== '') config[name] = raw === 'true';
      continue;
    }
    if (raw.trim() === '') continue;
    switch (property.type) {
      case 'integer':
      case 'number':
        config[name] = Number(raw);
        break;
      case 'array':
        config[name] = raw
          .split(',')
          .map((item) => item.trim())
          .filter((item) => item !== '');
        break;
      case 'object':
        config[name] = JSON.parse(raw) as unknown;
        break;
      default:
        config[name] = raw;
    }
  }
  return config;
}

function refuses(path: string | undefined, name: string): boolean {
  if (path === undefined) return false;
  const bare = path.replace(/^config\./, '');
  return bare === name || bare.startsWith(`${name}.`) || bare.startsWith(`${name}[`);
}

function SchemaField({
  name,
  property,
  required,
  value,
  invalid,
  wrong,
  onChange,
}: {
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
  const id = useId();
  const common = { id, 'aria-invalid': invalid, required };
  const labelKey = `fields.${name}`;
  const labelText = !i18n.language.startsWith('en') && i18n.exists(labelKey) ? t(labelKey) : name;
  let input;
  if (property.enum !== undefined) {
    input = (
      <select {...common} value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="" />
        {property.enum.map((choice) => (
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
  const kindsId = useId();
  const nameId = useId();
  const scopeId = useId();
  const scopeValueId = useId();
  const credentialId = useId();
  const { state, reload } = useLoad(
    async (signal) => (await request<{ data: Kind[] }>('GET', '/admin/v1/integration-kinds', { signal })).data.data,
    'integration-kinds',
  );
  const [kind, setKind] = useState('');
  const [name, setName] = useState('');
  const [scope, setScope] = useState<(typeof SCOPES)[number]>(organization === undefined ? 'global' : 'org');
  const [scopeValue, setScopeValue] = useState(organization ?? '');
  const [credential, setCredential] = useState('');
  const [values, setValues] = useState<Record<string, string>>({});
  const [failure, setFailure] = useState<unknown>(undefined);
  const [created, setCreated] = useState(false);
  // Whether the reader tried to send a text that is no JSON.
  const [tried, setTried] = useState(false);
  const [wrongId, setWrongId] = useState<'scope' | 'credential' | undefined>(undefined);

  if (panel.needs !== undefined && !can(panel.needs)) return null;
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;

  const chosen = state.data.find((candidate) => candidate.id === kind);
  const fieldPath = failure instanceof ApiError ? failure.field : undefined;

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (chosen === undefined) return;
    setFailure(undefined);
    setCreated(false);
    setWrongId(undefined);
    if (scope !== 'global' && !WHOLE_ID.test(scopeValue.trim())) {
      setWrongId('scope');
      return;
    }
    if (credential.trim() !== '' && !WHOLE_ID.test(credential.trim())) {
      setWrongId('credential');
      return;
    }
    const stuck = Object.entries(chosen.schema?.properties ?? {}).some(([property, definition]) =>
      unreadable(definition, values[property] ?? ''),
    );
    setTried(stuck);
    if (stuck) return;
    const scopeBody =
      scope === 'global' ? { type: 'global' } : { type: scope, [`${scope}_id`]: scopeValue.trim() };
    const body: Record<string, unknown> = {
      scope: scopeBody,
      kind: chosen.id,
      name,
      config: configOf(chosen.schema ?? {}, values),
    };
    if (credential.trim() !== '') body['credential_id'] = credential.trim();
    try {
      await request('POST', '/admin/v1/integrations', { body, idempotencyKey: crypto.randomUUID() });
      setCreated(true);
      setValues({});
      setName('');
    } catch (error) {
      setFailure(error);
    }
  }

  return (
    <form noValidate onSubmit={(event) => void submit(event)} aria-label={t('actions.create')}>
      <div>
        <label htmlFor={kindsId}>{t('fields.kind')}</label>
        <select id={kindsId} value={kind} onChange={(event) => { setKind(event.target.value); setValues({}); }} required>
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
        <input id={nameId} value={name} onChange={(event) => setName(event.target.value)} required />
      </div>
      <div>
        <label htmlFor={scopeId}>{t('fields.scope_type')}</label>
        <select
          id={scopeId}
          value={scope}
          onChange={(event) => {
            setScope(event.target.value as (typeof SCOPES)[number]);
            setWrongId((held) => (held === 'scope' ? undefined : held));
            // An id is of what it was chosen for.
            setScopeValue('');
          }}
        >
          {SCOPES.filter((choice) => choice !== 'global' || organization === undefined).map((choice) => (
            <option key={choice} value={choice}>
              {t(`options.scope_type.${choice}`)}
            </option>
          ))}
        </select>
      </div>
      {scope === 'global' ? null : (
        <div>
          <label htmlFor={scopeValueId}>{t(fieldText('scope_id', scope))}</label>
          <ObjectPicker
            key={scope}
            kind={scope}
            id={scopeValueId}
            value={scopeValue}
            onChange={(next) => {
              setWrongId((held) => (held === 'scope' ? undefined : held));
              setScopeValue(next);
            }}
            required
            invalid={wrongId === 'scope'}
            placeholder={t('kit.chooseOne')}
          />
          {wrongId === 'scope' ? (
            <p role="alert">{t('kit.invalidField', { field: t(fieldText('scope_id', scope)) })}</p>
          ) : null}
        </div>
      )}
      <div>
        <label htmlFor={credentialId}>{t('fields.credential_id')}</label>
        <ObjectPicker
          kind="credential"
          id={credentialId}
          value={credential}
          onChange={(next) => {
            setWrongId((held) => (held === 'credential' ? undefined : held));
            setCredential(next);
          }}
          required={false}
          invalid={wrongId === 'credential'}
          placeholder={t('kit.notSet')}
        />
        {wrongId === 'credential' ? (
          <p role="alert">{t('kit.invalidField', { field: t('fields.credential_id') })}</p>
        ) : null}
      </div>
      {chosen === undefined
        ? null
        : Object.entries(chosen.schema?.properties ?? {}).map(([property, definition]) => (
            <SchemaField
              key={property}
              name={property}
              property={definition}
              required={chosen.schema?.required?.includes(property) ?? false}
              value={values[property] ?? ''}
              invalid={refuses(fieldPath, property)}
              wrong={tried && unreadable(definition, values[property] ?? '') ? t('kit.invalidJson') : undefined}
              onChange={(value) => setValues((held) => ({ ...held, [property]: value }))}
            />
          ))}
      <button type="submit" className={lead ? 'primary' : undefined}>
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
