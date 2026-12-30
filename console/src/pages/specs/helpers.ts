import type { Readers } from '../../auth/AuthProvider';
import type {
  Field,
  FormPanel,
  IntegrationFormPanel,
  ListPanel,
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
export const names = (name: string, required = false): Field => ({ name, type: 'list', required });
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
