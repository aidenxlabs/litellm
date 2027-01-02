/** What a page is made of. A page is the list of function keys `pages.json` declares for it; this
 * file says, for each key, which management routes the function calls and which controls it
 * shows. Nothing here names data: rows, columns' values and replies come from the gateway. */

import type { Caller, Readers } from '../../auth/AuthProvider';
import type { ObjectKind } from './ObjectPicker';
import type { Values } from './write';

/** `secret_json` is a JSON document typed into a masked input and sent once. `long` is a text of several lines,
 * `secret_text` one that is masked, and `pairs` are secrets by their names. `credential_kind` is what a credential
 * of the form's provider can be and `payload` what one of that kind holds; `provider_params` is the document of the
 * parameters of a deployment, of which the form asks for those of its provider. The gateway says what each has.
 * `list` holds several entries, which its `source` offers, and `name` is one name out of it or any other. `choice`
 * is one of the field's `options`; `provider` is one of the providers of the gateway, `endpoint` the address a
 * deployment of it calls, and `model` a model of the price catalog, or any other. `address` is the address of the
 * provider in `allowed_provider` that a credential keeps, as plain text. `day` is a day of no time zone,
 * `time` an instant. `limits` is a limit policy. */
export type FieldType =
  | 'text'
  | 'choice'
  | 'number'
  | 'bool'
  | 'json'
  | 'list'
  | 'password'
  | 'secret_json'
  | 'provider'
  | 'endpoint'
  | 'address'
  | 'long'
  | 'secret_text'
  | 'pairs'
  | 'payload'
  | 'credential_kind'
  | 'provider_params'
  | 'name'
  | 'model'
  | 'day'
  | 'time'
  | 'limits';

/** The values the gateway accepts for the `{name}` segments of a path that take only some, by name. */
export type PathOptions = Readonly<Record<string, readonly string[]>>;

/** The names of what the gateway lists of a kind; of its model groups only those of one kind, where not every
 * one will do. */
export interface NameSource {
  names: ObjectKind;
  only?: 'exact' | 'smart_router';
}

/** What the entries of a list are: names the gateway lists, or others; ids of what it lists; some of the
 * `options`, whose texts are `<text>.<option>` (`options.<name>.<option>` when there is no `text`); or any
 * text, of one line (`free`) or of several (`long`). */
export type ListSource = NameSource | { ids: ObjectKind } | { options: readonly string[]; text?: string } | 'free' | 'long';

export interface Field {
  name: string;
  /** The `fields.<label>` text of the control, when the body name is not the right word for it. */
  label?: string;
  type?: FieldType;
  /** The text that stands in the control while it is empty, where that means more than that it is not set. */
  unset?: string;
  /** What a `choice` offers; their texts are `options.<name>.<option>`. */
  options?: readonly string[];
  /** What the entries of a `list` are, or what a `name` is one of. */
  source?: ListSource;
  /** Of a `model`: it is called as its provider calls it, so none are offered before there is one. */
  ofProvider?: true;
  /** Whether `null` takes it away: of a PATCH that is what it sends when the field is emptied, where the gateway
   * keeps any other; `limits` have a control that says so. */
  clears?: true;
  /** Of `limits`: they are those of a tag. */
  ofTag?: true;
  required?: boolean;
  /** The option of another field of its document that it goes with: beside any other it is not asked for. */
  onlyWith?: { field: string; option: string };
  /** Of a user: whoever may make users can give an email instead, which makes one if nobody has it yet. */
  byEmail?: true;
}

export type Method = 'POST' | 'PUT' | 'PATCH' | 'DELETE';

/** One write. `{name}` segments of `path` are filled from the form's field of that name (or the
 * row's field, in a row action) and left out of the body. */
export interface Submit {
  method: Method;
  path: string;
  fields?: readonly Field[];
  /** A fixed body, merged under the form's fields. */
  body?: Readonly<Record<string, unknown>>;
  /** The reply field that holds a secret to show once, and never keep. */
  secret?: string;
  /** A path to read first: its `ETag` becomes the `If-Match` of the write. */
  etagFrom?: string;
  /** The row field or form field that holds the version the writer read (a list column): it becomes
   * the `If-Match` of the write and is not part of the body. */
  ifMatchFrom?: string;
  /** Row fields copied into the body of a row action (a catalog version's `doc_kind`). */
  rowFields?: readonly string[];
  /** A prefix the gateway-visible value of `field` always starts with (an integration's key name). */
  prefix?: { field: string; value: string };
  /** The paths in the request that hold secrets the form has no field for: its JSON covers them, as it covers those of
   * its fields. */
  secrets?: readonly string[];
  /** The permission that shows the control; absent means anyone who may see the page. */
  needs?: string;
}

/** Which rows a form or an action is for. */
export interface When {
  /** The states of the row it is for. */
  state?: readonly string[];
  /** Whether the row holds a value in `field`. */
  row?: { field: string; present: boolean };
  /** Whether the list was read with a value in the filter `name`: what is typed there and not applied
   * does not count. */
  filter?: { name: string; present: boolean };
}

export interface RowAction extends Omit<Submit, 'fields'> {
  key: string;
  confirm?: boolean;
  when?: When;
}

/** The span of days or instants a read covers. The form offers `from` and `to`, prefilled with the
 * last `days`, and refuses a span the gateway would refuse (`maxDays`) before sending anything. Of days
 * the reader chooses the first and the last one, and both are part of it. */
export interface WindowSpec {
  days: number;
  maxDays: number;
  /** `from` and `to` are RFC 3339 instants (request logs, audit logs), not `YYYY-MM-DD` days. */
  timestamps?: boolean;
  /** The gateway counts the day `to` itself (analytics); otherwise it reads `[from, to)`, and `windowQuery`
   * asks for the day after. */
  inclusive?: boolean;
  /** No form: the window is the default one (a home page card). */
  fixed?: boolean;
  /** The gateway takes more than this many `days` only with one of `filters` set. */
  narrowBeyond?: { days: number; filters: readonly string[] };
  /** What the read calls `from` and `to`, when it calls them something else. */
  names?: { from: string; to: string };
}

/** The status that says there is nothing here for the reader, which is no failure, and the text (an `i18n`
 * key) that is shown for it. */
export interface Absent {
  status: 403 | 404;
  text: string;
}

/** A query parameter the reader may set: any text, or one of `options` (their texts are
 * `options.<name>.<value>`). `q` is the text field of the list. */
export type Filter =
  | string
  | {
      name: string;
      options: readonly string[];
      /** Which of `options` the gateway has for the `{name}` values chosen above; empty leaves the filter out. */
      optionsFor?: (context: Readonly<Record<string, string>>) => readonly string[];
    };

/** A row's own read: its document, and the body of a request log under its own permission. */
export interface RowDetail {
  path: string;
  body?: { path: string; needs: string };
}

export interface ListPanel {
  kind: 'list';
  path: string;
  /** Who may read it, when not everyone who may open its page. */
  readers?: Readers;
  /** Without `org_id` it is read of the whole gateway, which only a role of the gateway may: whoever has none
   * reads it of an organization, first of their own. */
  perOrganization?: true;
  params?: PathOptions;
  absent?: Absent;
  /** Read again every this many seconds, without showing the loading state. */
  poll?: number;
  window?: WindowSpec;
  detail?: RowDetail;
  /** A notice (an `i18n` key) shown when any row has a truthy `field`: sampled rows. */
  flag?: { field: string; text: string };
  /** The reply field that holds the rows when the reply is an object. */
  items?: string;
  /** The row field that names a row. */
  idField?: string;
  /** The row field that tells two rows of one name apart: the organization a setting is of. */
  scopeField?: string;
  /** The first one opens the row, unless `opens` names another. */
  columns?: readonly string[];
  /** The column that opens the row; the ones before it stay with it in a narrow window. */
  opens?: string;
  /** The columns that are only shown once the reader chooses them. */
  extra?: readonly string[];
  /** What the reader may narrow the list by: sent only when set. */
  filters?: readonly Filter[];
  /** Those of `filters` that have no place of their own in the row above the list, in groups that are named
   * `filterGroups.<key>`: they are asked for together. */
  more?: readonly { key: string; filters: readonly string[] }[];
  /** Filters that are one click away, each a button named `shortcuts.<key>`; the one before them takes off
   * all that they set. */
  shortcuts?: readonly { key: string; filters: Values }[];
  /** What the text of `q` is looked for in (`search.*`). Of a key only its start is sent. */
  search?: 'key' | 'team' | 'user';
  /** `{name}` segments of `path` are asked for before the list is read; row actions and the
   * create form see them too. */
  rowActions?: readonly RowAction[];
  create?: Submit;
  /** Where a new entry is made when that has a page of its own. */
  createAt?: LinkPanel;
  /** Writes that concern the list as a whole: a button each, beside the one of a new entry. */
  listForms?: readonly FormPanel[];
  rowForms?: readonly RowForm[];
  /** The details of a row in tabs, instead of one below the other. */
  tabs?: readonly RowTab[];
  /** The columns whose values are words of the gateway for something else than the column is called: a `name`
   * that is one of the `role`s, say. */
  words?: Readonly<Record<string, string>>;
  /** What another read, of the ids of the page that is shown, says of its rows: the entry with the row's id
   * in `key` is laid over the row. Without the permission it `needs` the `columns` it fills are left out. */
  joined?: { path: string; needs: string; key: string; columns: readonly string[] };
  /** What the rows are, when they are shown by the fields a reader knows such a thing by. */
  shows?: 'key' | 'request';
  /** The row actions, by their keys, that can be taken on several rows at once. Each has its words: what
   * it does (`consequences.<key>`), said before, of a single row too; which rows it is not for
   * (`unfit.<key>`); and what came of it (`done.<key>`). */
  select?: readonly string[];
  /** The columns that stand below the name where the window is too narrow for them. */
  secondary?: readonly string[];
}

/** One tab of a row's details: the row itself with its forms, or panels about it. */
export interface RowTab {
  key: 'access' | 'spend';
  forms?: readonly RowForm[];
  panels?: readonly Panel[];
  /** What the row is as a scope of spend: the panels start at it. */
  scope?: string;
}

/** A form in the details of a row: it is filled with what was read, and saved at the version that was
 * read. The last segment of its path is the row's id; the others are known to the list, by its own
 * path or by the filters it was read with. */
export interface RowForm {
  /** The `actions.<key>` label of its button. */
  action: string;
  submit: Omit<Submit, 'etagFrom' | 'ifMatchFrom' | 'prefix' | 'secret'>;
  /** What the `If-Match` is made of: the `ETag` of the read, or the field of the document at this
   * path. Without it the write carries none. */
  version?: 'etag' | (string & {});
  /** Fields whose value the gateway does not return: kept unless the reader replaces them. */
  unread?: readonly string[];
  /** Fields the body has to have and the gateway never changes, whatever they say: sent as they were
   * read and not offered. */
  fixed?: readonly string[];
  /** Members of a PUT that stay as they are when it does not write them, whether the form has a field for them or not;
   * any other is cleared or goes back to its default. */
  keeps?: readonly string[];
  when?: When;
  /** Where in the document the value of a field is, when it is not under the field's own name. */
  from?: Readonly<Record<string, string>>;
  /** The text key of what a reader has to know before saving. */
  notice?: string;
  /** The write drops what `field` held when it is left blank, and the document has only the names of
   * that, at `held`: they are shown, and saving without the field asks first. */
  confirmClear?: { field: string; held: string };
}

export interface FormPanel {
  kind: 'form';
  /** The `actions.<key>` label of its button. */
  action: string;
  submit: Submit;
}

export type SettingFieldType =
  | 'text'
  | 'textarea'
  | 'number'
  | 'decimal'
  | 'bool'
  | 'select'
  | 'list'
  | 'optional_list'
  | 'group'
  | 'json';

/** One control of a settings form. */
export interface SettingField {
  /** Where the value is in the document; a field of a group, where it is in the group. */
  path: string;
  type: SettingFieldType;
  /** The text key of the label; the explanation is at `${text}.hint`. */
  text: string;
  /** The document may lack the key: an emptied control deletes it. */
  optional?: boolean;
  /** An empty control can neither be saved nor shown as JSON. */
  required?: boolean;
  unit?: 's' | 'ms' | 'bytes' | 'days';
  min?: number;
  max?: number;
  maxLength?: number;
  options?: readonly string[];
  /** `nav`: an option is a page id and reads as the page's name. */
  optionText?: 'nav';
  /** What a group is set to when it is switched on. */
  initial?: unknown;
  /** The fields of a group. */
  fields?: readonly SettingField[];
}

/** A settings document read with GET and written whole with PUT under the `ETag` read. */
export interface SettingPanel {
  kind: 'setting';
  path: string;
  /** Who may read it, when not everyone who may open its page. */
  readers?: Readers;
  /** The write method; the document is sent whole as the body. */
  method?: 'PUT' | 'PATCH';
  /** The reply field that holds the document. */
  value?: string;
  /** The reply field that holds the version, sent as `If-Match` when the reply has no ETag. */
  version?: string;
  /** Fields of a reply that is the document itself which are not part of the document written back. */
  omit?: readonly string[];
  /** A write the gateway refuses with `lockout_warning` (it would lock the caller out) is shown
   * with the caller IP and the allowlist, and sent again with `X-Confirm-Lockout: true` only when
   * the reader confirms. */
  confirmLockout?: boolean;
  needs?: string;
  /** What the form of this section shows of the document. */
  fields: readonly SettingField[];
  /** Every path some section of the document has a control or a note for. */
  covered: readonly string[];
  /** The text keys of the titles of the other sections that edit the same document. */
  others: readonly string[];
  /** The whole document the gateway acts on while none was ever saved. */
  initial?: unknown;
  /** The document may be null: nothing is set at this level. */
  nullable?: boolean;
  /** Paths that only the JSON view edits, with the text key of the reason. */
  jsonOnly?: readonly { path: string; text: string }[];
}

/** A fixed explanation, an `i18n` key. */
export interface NotePanel {
  kind: 'note';
  text: string;
}

/** A bitmap sent as the raw body of a PUT (the branding logo and favicon). */
export interface UploadPanel {
  kind: 'upload';
  path: string;
  needs?: string;
}

/** The destination form of integrations: generated from the schema each kind publishes. */
export interface IntegrationFormPanel {
  kind: 'integration_form';
  needs?: string;
}

/** A read-only report: a reply that holds one or several series, each shown as a table. */
export interface ReportPanel {
  kind: 'report';
  path: string;
  /** Who may read it, when not everyone who may open its page. */
  readers?: Readers;
  /** Without `org_id` it is read of the whole gateway, which only a role of the gateway may: whoever has none
   * reads it of an organization, first of their own. */
  perOrganization?: true;
  params?: PathOptions;
  absent?: Absent;
  window?: WindowSpec;
  /** What the reader may narrow or group the report by: sent only when set. */
  filters?: readonly Filter[];
}

export type WidgetName =
  | 'spend_overview'
  | 'spend_export'
  | 'api_reference'
  | 'transform_request'
  | 'release_notes'
  | 'trace_link'
  | 'provider_connections'
  | 'client_config'
  | 'ui_plugins'
  | 'evaluation_settings'
  | 'mcp_draft_oauth';

/** A control that is more than a request: one component of the console, named. */
export interface WidgetPanel {
  kind: 'widget';
  name: WidgetName;
  /** Who may read it, when not everyone who may open its page. */
  readers?: Readers;
}

/** A way to another page, shown to whoever holds `needs`. */
export interface LinkPanel {
  kind: 'link';
  /** What is done there (`actions.*`). */
  action: string;
  /** The query of its address, under the page the link is on. */
  to: string;
  needs: string;
}

export type Panel =
  | ListPanel
  | LinkPanel
  | FormPanel
  | SettingPanel
  | NotePanel
  | UploadPanel
  | IntegrationFormPanel
  | ReportPanel
  | WidgetPanel;

export type PageSpec = Readonly<Record<string, Panel | readonly Panel[]>>;

/** A heading of a page's directory and the functions listed under it. */
export interface SectionGroup {
  title: string;
  keys: readonly string[];
}

/** Which panel leads a section, with its one solid button or with what stands beside the title of the page:
 * the first with something to submit or, when nothing is made there, the list it starts with; -1 when it
 * starts with neither. */
export function leadPanel(panels: readonly Panel[]): number {
  const makes = panels.findIndex(
    (panel) =>
      panel.kind === 'form' ||
      panel.kind === 'setting' ||
      panel.kind === 'integration_form' ||
      (panel.kind === 'list' && (panel.create !== undefined || panel.listForms !== undefined)),
  );
  if (makes !== -1) return makes;
  const start = panels.findIndex((panel) => panel.kind !== 'note');
  return panels[start]?.kind === 'list' ? start : -1;
}

/** The text key of the title of a panel where it is one of several blocks of a section, by what it does and
 * where; none for a text, a way to another page and a picture to upload, which say themselves what they are. */
export function blockTitle(panel: Panel): string | undefined {
  // A colon would end the name of a namespace in a text key.
  const place = (path: string) => path.replace(/^\/(admin\/v1|public)\//, '').replace(/=[^&]*/g, '').replace(':', '/');
  switch (panel.kind) {
    case 'note':
    case 'link':
    case 'upload':
      return undefined;
    case 'form':
      return `blocks.${panel.action}.${place(panel.submit.path)}`;
    case 'widget':
      return `blocks.${panel.name}`;
    case 'integration_form':
      return `blocks.${panel.kind}`;
    case 'list':
    case 'report':
    case 'setting':
      return `blocks.${place(panel.path)}`;
  }
}

export function panelsOf(entry: Panel | readonly Panel[] | undefined): readonly Panel[] {
  if (entry === undefined) return [];
  return 'kind' in entry ? [entry] : entry;
}

/** Whether `panel` is there for the caller, who may read what it shows or send what it asks for. A setting is
 * there for whoever may only read it, too. */
export function isThere(panel: Panel, { can, reads }: Pick<Caller, 'can' | 'reads'>): boolean {
  switch (panel.kind) {
    case 'note':
      return true;
    case 'list':
    case 'report':
    case 'setting':
    case 'widget':
      return panel.readers === undefined || reads(panel.readers);
    case 'form':
      return panel.submit.needs === undefined || can(panel.submit.needs);
    case 'link':
    case 'upload':
    case 'integration_form':
      return panel.needs === undefined || can(panel.needs);
  }
}

/** Whether a section made of `panels` has something for the caller. A note about what is not there is nothing. */
export const isOffered = (panels: readonly Panel[], caller: Pick<Caller, 'can' | 'reads'>): boolean => {
  const more = panels.filter((panel) => panel.kind !== 'note');
  return more.length === 0 || more.some((panel) => isThere(panel, caller));
};
