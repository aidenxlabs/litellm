import type { Readers } from '../../auth/AuthProvider';
import type {
  Field,
  FormPanel,
  IntegrationFormPanel,
  ListPanel,
  ListSource,
  NameSource,
  NotePanel,
  ReportPanel,
  RowAction,
  SettingPanel,
  Submit,
  UploadPanel,
  WidgetName,
  WidgetPanel,
} from '../kit/types';

export const integrationForm = (needs?: string): IntegrationFormPanel => ({
  kind: 'integration_form',
  ...(needs === undefined ? {} : { needs }),
});

export const note = (text: string): NotePanel => ({ kind: 'note', text });

export const upload = (path: string, rest: Omit<UploadPanel, 'kind' | 'path'> = {}): UploadPanel => ({
  kind: 'upload',
  path,
  ...rest,
});

export const list = (path: string, rest: Omit<ListPanel, 'kind' | 'path'> = {}): ListPanel => ({
  kind: 'list',
  path,
  ...rest,
});

export const form = (action: string, submit: Submit): FormPanel => ({ kind: 'form', action, submit });

export const setting = (path: string, rest: Omit<SettingPanel, 'kind' | 'path'>): SettingPanel => ({
  kind: 'setting',
  path,
  ...rest,
});

/** Who may see a model group or a skill. */
export const VISIBILITY = ['public', 'private'];

export const row = (key: string, method: RowAction['method'], path: string, rest: Omit<RowAction, 'key' | 'method' | 'path'> = {}): RowAction => ({
  key,
  method,
  path,
  ...rest,
});

/** The whole JSON object of a request whose shape the gateway owns. */
export const body: Field = { name: 'body', type: 'json', required: true };
export const id: Field = { name: 'id', required: true };
export const text = (name: string, required = false): Field => ({ name, required });
/** A field that names a model provider adapter from `/admin/v1/meta/providers`. */
export const provider = (name = 'provider', required = false): Field => ({ name, type: 'provider', required });
/** A field that takes one of the values the gateway accepts. */
export const choice = (name: string, options: readonly string[], required = false): Field => ({ name, type: 'choice', options, required });
/** A field of several entries, which come out of `source`. */
export const several = (name: string, source: ListSource, required = false): Field => ({ name, type: 'list', source, required });
/** A field of one name out of `source`, or of any other. */
export const named = (name: string, source: NameSource, required = false): Field => ({ name, type: 'name', source, required });
/** A field of a day, and one of an instant. */
export const day = (name: string, required = false): Field => ({ name, type: 'day', required });
export const time = (name: string, required = false): Field => ({ name, type: 'time', required });
/** A field of a limit policy; `rest` says whether it can be taken away, and whether it is of a tag. */
export const limits = (name: string, rest: Pick<Field, 'required' | 'clears' | 'ofTag'> = {}): Field => ({
  name,
  label: 'limit_policy',
  type: 'limits',
  ...rest,
});
/** The groups that are one model, and those that choose among several. */
export const ONE_MODEL: NameSource = { names: 'model_group', only: 'exact' };
export const ROUTERS: NameSource = { names: 'model_group', only: 'smart_router' };
/** What a key may do. The gateway itself adds `key:claim_self` to the key of a service account. */
export const KEY_SCOPES: ListSource = {
  options: ['inference', 'mcp', 'admin:read', 'admin:write', 'guardrails:apply', 'guardrails:review', 'workflows:write'],
  text: 'create_key.scope',
};
/** Where a deployment of the form's provider is. */
export const endpoint: Field = { name: 'endpoint', type: 'endpoint', required: true };

/** A narrowing row action every list of a deletable resource shows. */
export const remove = (path: string, needs?: string): RowAction =>
  row('delete', 'DELETE', path, { confirm: true, ...(needs === undefined ? {} : { needs }) });

export const report = (path: string, rest: Omit<ReportPanel, 'kind' | 'path'> = {}): ReportPanel => ({
  kind: 'report',
  path,
  ...rest,
});

export const widget = (name: WidgetName, readers?: Readers): WidgetPanel => ({
  kind: 'widget',
  name,
  ...(readers === undefined ? {} : { readers }),
});

export const num = (name: string, required = false): Field => ({ name, type: 'number', required });
export const json = (name: string, required = false): Field => ({ name, type: 'json', required });
export const secretJson = (name: string, required = false): Field => ({ name, type: 'secret_json', required });
/** What a credential of the form's `kind` holds. */
export const payload: Field = { name: 'payload', type: 'payload', required: true };
