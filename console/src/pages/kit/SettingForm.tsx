import { createContext, useCallback, useContext, useEffect, useId, useRef, useState } from 'react';
import type { FormEvent, ReactNode } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';

import { ApiError, request } from '../../api/request';
import type { Refusal } from '../../api/errors';
import { JsonEditor } from '../../components/Json';
import { Text } from '../../components/Text';
import { LOCALES, isLocaleCode, syncFromSiteDefault } from '../../i18n';
import { Failure, Notice } from './Failure';
import {
  changedFields,
  mergePatch,
  misfit,
  parseField,
  placeRefusals,
  readAt,
  replay,
  same,
  textOf,
  undeclared,
  writeAt,
} from './settingDraft';
import type { Parsed } from './settingDraft';
import type { SettingField, SettingPanel } from './types';
import { useLoad } from './useLoad';

/** What shows settings on a page, by its id: how each reads its document again. */
type Neighbours = Map<string, () => Promise<void>>;

const Page = createContext<Neighbours | undefined>(undefined);

/** Keeps the settings of one page in step. Several sections share a document or a version number,
 * so once one of them is saved the others read theirs again. */
export function SettingsPage({ children }: { children: ReactNode }) {
  const [neighbours] = useState<Neighbours>(() => new Map());
  return <Page value={neighbours}>{children}</Page>;
}

/** Has `reread` called each time a setting of the page was saved: for what is not a setting but shows one. */
export function useSavedSettings(reread: () => void): void {
  const id = useId();
  const neighbours = useContext(Page);
  useEffect(() => {
    neighbours?.set(id, () => Promise.resolve(reread()));
    return () => void neighbours?.delete(id);
  }, [neighbours, id, reread]);
}

const Section = createContext<(id: string, unsaved: boolean) => void>(() => undefined);

/** Marks the section, while `held`, as one with something that is lost when it goes: changes that are not
 * saved, or a secret that is shown once. */
export function useUnsaved(held: boolean): void {
  const id = useId();
  const mark = useContext(Section);
  useEffect(() => {
    mark(id, held);
    return () => mark(id, false);
  }, [mark, id, held]);
}

/** Says whether anything below it has something that is not saved, to `onUnsaved` and to the scope it is in. */
export function SectionScope({
  onUnsaved,
  children,
}: {
  onUnsaved: (unsaved: boolean) => void;
  children: ReactNode;
}) {
  const marked = useRef(new Set<string>());
  const [any, setAny] = useState(false);
  useUnsaved(any);
  const report = useRef(onUnsaved);
  useEffect(() => {
    report.current = onUnsaved;
  });
  const mark = useCallback((id: string, unsaved: boolean) => {
    if (unsaved) marked.current.add(id);
    else marked.current.delete(id);
    setAny(marked.current.size > 0);
    report.current(marked.current.size > 0);
  }, []);
  return <Section value={mark}>{children}</Section>;
}

/** A document as it was read: `stored` is false for one that was never saved, whose defaults stand
 * in for it. */
interface Loaded {
  doc: unknown;
  ifMatch: string | undefined;
  stored: boolean;
}

/** What the reader has made of a document. */
interface Edit {
  base: Loaded;
  draft: unknown;
  /** The JSON view's text, once it was typed in: not yet part of the draft. */
  text: string | undefined;
  /** What was typed in a field, by its path: kept as it is while it is typed. */
  raw: Readonly<Record<string, string>>;
}

const untouched = (base: Loaded): Edit => ({ base, draft: base.doc, text: undefined, raw: {} });

async function readSetting(panel: SettingPanel, path: string, signal?: AbortSignal): Promise<Loaded> {
  try {
    const { data, etag } = await request<unknown>('GET', path, signal === undefined ? {} : { signal });
    const whole = panel.value === undefined ? data : readAt(data, panel.value);
    const version = panel.version === undefined ? undefined : readAt(data, panel.version);
    return {
      doc: (panel.omit ?? []).reduce((doc: unknown, name) => writeAt(doc, name, undefined), whole),
      ifMatch: etag ?? (typeof version === 'number' && version > 0 ? `"${String(version)}"` : undefined),
      stored: true,
    };
  } catch (error) {
    // A document that may be null is there with its owner: no owner, no document.
    const never = error instanceof ApiError && error.status === 404 && panel.nullable !== true;
    if (never && panel.initial !== undefined) return { doc: panel.initial, ifMatch: undefined, stored: false };
    throw error;
  }
}

const parseJson = (text: string): Parsed => parseField({ path: '', type: 'json', text: '' }, text);

/** The paths of the fields on show whose content cannot be saved. */
function invalidPaths(
  fields: readonly SettingField[],
  { draft, raw }: Pick<Edit, 'draft' | 'raw'>,
  above = '',
): string[] {
  return fields.flatMap((field) => {
    const path = `${above}${field.path}`;
    const value = readAt(draft, path);
    if (field.type === 'group') return isOn(value) ? invalidPaths(field.fields ?? [], { draft, raw }, `${path}.`) : [];
    const typed = raw[path];
    if (typed === undefined) return field.required === true && !isOn(value) ? [path] : [];
    return parseField(field, typed).ok ? [] : [path];
  });
}

/** Whether something is set: a key that is missing and one that is null both say no. */
const isOn = (value: unknown): boolean => value !== undefined && value !== null;

/** The fields on show: those of a group that is off are not. */
function shownFields(fields: readonly SettingField[], doc: unknown, above = ''): SettingField[] {
  return fields.map((field) => {
    if (field.type !== 'group') return field;
    const path = `${above}${field.path}`;
    return { ...field, fields: isOn(readAt(doc, path)) ? shownFields(field.fields ?? [], doc, `${path}.`) : [] };
  });
}

/** `held` on top of `fresh`: what was changed since `from` is changed again. Text that is no JSON
 * cannot be, so it stays as it is, with the version it was written against. */
function rebase(panel: SettingPanel, held: Edit, from: unknown, fresh: Loaded): Edit {
  let mine = held.draft;
  if (held.text !== undefined) {
    const parsed = parseJson(held.text);
    if (!parsed.ok) return held;
    mine = parsed.value;
  }
  const invalid = invalidPaths(panel.fields, held);
  return {
    base: fresh,
    draft: replay(from, mine, fresh.doc),
    text: undefined,
    raw: Object.fromEntries(Object.entries(held.raw).filter(([path]) => invalid.includes(path))),
  };
}

/** The caller IP and allowlist of a `lockout_warning` refusal; undefined for any other failure. */
function lockoutOf(error: unknown): { clientIp: string; allowlist: string[] } | undefined {
  if (!(error instanceof ApiError) || error.status !== 409 || error.code !== 'lockout_warning') return undefined;
  const details = error.details as { client_ip?: unknown; allowlist?: unknown } | null;
  return {
    clientIp: typeof details?.client_ip === 'string' ? details.client_ip : '',
    allowlist: Array.isArray(details?.allowlist)
      ? details.allowlist.filter((entry): entry is string => typeof entry === 'string')
      : [],
  };
}

/** Whether a save was refused because someone else saved first. */
export const isConflict = (error: unknown): boolean =>
  error instanceof ApiError && (error.status === 412 || (error.status === 409 && error.code === 'version_conflict'));

/** What a control needs to know of the form it is in. */
interface Host {
  id: string;
  edit: Edit;
  /** The paths of the fields that are not as they were read. */
  changed: ReadonlySet<string>;
  disabled: boolean;
  /** Why the content of a field cannot stay as it is, by its path. */
  wrong: ReadonlyMap<string, string>;
  type: (field: SettingField, path: string, text: string) => void;
  set: (path: string, value: unknown) => void;
  clear: (path: string) => void;
}

/** One settings document, as a form and as JSON: two views of one draft. */
export function SettingForm({
  panel,
  path,
  writable,
  lead,
}: {
  panel: SettingPanel;
  path: string;
  writable: boolean;
  lead: boolean;
}) {
  const { t } = useTranslation();
  const { state, reload } = useLoad((signal) => readSetting(panel, path, signal), path);
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
  return <Editor panel={panel} path={path} loaded={state.data} writable={writable} lead={lead} />;
}

function Editor({
  panel,
  path,
  loaded,
  writable,
  lead,
}: {
  panel: SettingPanel;
  path: string;
  loaded: Loaded;
  writable: boolean;
  lead: boolean;
}) {
  const { t } = useTranslation();
  const id = useId();
  const [edit, setEdit] = useState<Edit>(() => untouched(loaded));
  const [view, setView] = useState<'form' | 'json'>('form');
  // Why the text of the JSON view cannot be shown as a form.
  const [misread, setMisread] = useState<string | undefined>(undefined);
  // Whether the reader tried to leave the form or to save it: from then on it says what is wrong.
  const [tried, setTried] = useState(false);
  const [failure, setFailure] = useState<unknown>(undefined);
  // The write the gateway said would lock the caller out, with the IP and allowlist it named.
  const [lockout, setLockout] = useState<
    { sent: unknown; clientIp: string; allowlist: string[] } | undefined
  >(undefined);
  const [saved, setSaved] = useState(false);
  // The reads and writes under way: until they are done, `base` may be out of date.
  const under = useRef(0);
  const [busy, setBusy] = useState(false);
  // The number of the last read: an answer that comes after a later one is dropped.
  const reads = useRef(0);
  // The field to point at. A new object each time: the same field can be pointed at again.
  const [pointed, setPointed] = useState<{ path: string } | undefined>(undefined);
  useEffect(() => {
    const field = pointed === undefined ? null : document.getElementById(`${id}-${pointed.path}`);
    if (field === null) return;
    field.focus();
    // To take the focus, a long text shows no more than the line it is typed in. What is wrong stands below it.
    field.closest('.setting-row, .setting-answer')?.scrollIntoView({ block: 'nearest' });
  }, [id, pointed]);

  const { base, draft, text, raw } = edit;
  const absent = panel.nullable === true && !isOn(draft);
  const fields = absent ? [] : shownFields(panel.fields, draft);
  const invalid = invalidPaths(fields, edit);
  const parsed: Parsed = text === undefined ? { ok: true, value: draft } : parseJson(text);
  const unsaved = !parsed.ok || !same(parsed.value, base.doc) || invalid.some((at) => raw[at] !== undefined);
  // A policy that is turned on or off is one change, whatever is in it.
  const switched = panel.nullable === true && isOn(base.doc) !== isOn(draft);
  const changed = new Set(switched ? [] : changedFields(fields, base.doc, draft));
  if (!switched) for (const at of invalid) if (raw[at] !== undefined) changed.add(at);
  const count = switched ? 1 : changed.size;

  const refusals = failure instanceof ApiError ? failure.refusals : [];
  const { beside, rest } = placeRefusals(refusals, view === 'form' ? fields : [], panel.value);
  const wrong = new Map(beside);
  if (tried) for (const at of invalid) wrong.set(at, t('kit.invalidValue'));

  useUnsaved(unsaved);

  const neighbours = useContext(Page);
  useEffect(() => {
    neighbours?.set(id, async () => {
      try {
        await during(() => readAgain((held, fresh) => rebase(panel, held, held.base.doc, fresh)));
        // The refused write was made of the document as it was.
        setLockout(undefined);
        setFailure((held: unknown) => (isConflict(held) ? undefined : held));
      } catch {
        // What is held stays: if it is out of date, saving it is answered with a conflict.
      }
    });
    return () => void neighbours?.delete(id);
  });

  async function during(work: () => Promise<void>) {
    under.current += 1;
    setBusy(true);
    try {
      await work();
    } finally {
      under.current -= 1;
      setBusy(under.current > 0);
    }
  }

  async function readAgain(next: (held: Edit, fresh: Loaded) => Edit) {
    reads.current += 1;
    const mine = reads.current;
    const fresh = await readSetting(panel, path);
    if (mine === reads.current) setEdit((held) => next(held, fresh));
  }

  function change(next: (held: Edit) => Edit) {
    setSaved(false);
    setEdit(next);
  }

  const host: Host = {
    id,
    edit,
    changed,
    disabled: !writable,
    wrong,
    type: (field, at, typed) =>
      change((held) => {
        const read = parseField(field, typed);
        const raw = { ...held.raw, [at]: typed };
        if (!read.ok) return { ...held, raw };
        const value = read.value === undefined ? emptied(held, at) : read.value;
        return { ...held, raw, draft: writeAt(held.draft, at, value) };
      }),
    set: (at, value) => change((held) => ({ ...held, raw: below(held.raw, at), draft: writeAt(held.draft, at, value) })),
    clear: (at) =>
      change((held) => ({ ...held, raw: below(held.raw, at), draft: writeAt(held.draft, at, emptied(held, at)) })),
  };

  /** What an emptied field holds: null where the document has it that way, else no key. */
  function emptied(held: Edit, at: string): null | undefined {
    return readAt(held.base.doc, at) === null || readAt(panel.initial, at) === null ? null : undefined;
  }

  /** Says what is wrong in the form and goes to the first such field; false when nothing is. */
  function stopped(): boolean {
    if (invalid.length === 0) return false;
    setTried(true);
    setPointed({ path: invalid[0] ?? '' });
    return true;
  }

  /** Why the form cannot show `doc`, and which part of it. */
  function judge(doc: unknown): { path: string; message: string } | undefined {
    const found = misfit(panel.fields, doc, panel.nullable === true);
    if (found === undefined) return undefined;
    const { path } = found;
    const expected = t(`kit.expected.${found.expected}`);
    return { path, message: path === '' ? t('kit.wrongDocument') : t('kit.wrongType', { path, expected }) };
  }

  function show(next: 'form' | 'json') {
    if (next === view) return;
    if (next === 'json') {
      if (stopped()) return;
      setEdit((held) => ({ ...held, raw: {} }));
    } else if (text !== undefined) {
      if (!parsed.ok) return setMisread(t('kit.invalidJson'));
      const found = judge(parsed.value);
      if (found !== undefined) return setMisread(found.message);
      setEdit((held) => ({ ...held, draft: parsed.value, text: undefined }));
    }
    setMisread(undefined);
    setTried(false);
    setView(next);
  }

  /** Forgets what was said of a draft that is no longer there. */
  function settle() {
    setMisread(undefined);
    setTried(false);
    setFailure(undefined);
    setLockout(undefined);
  }

  function discard() {
    setEdit(untouched(base));
    settle();
  }

  async function loadLatest() {
    try {
      await during(() => readAgain((_held, fresh) => untouched(fresh)));
      settle();
    } catch (error) {
      setFailure(error);
    }
  }

  async function write(sent: unknown, confirmed: boolean) {
    setSaved(false);
    setFailure(undefined);
    setLockout(undefined);
    try {
      await request<unknown>(panel.method ?? 'PUT', path, {
        body: panel.method === 'PATCH' ? mergePatch(base.doc, sent) : sent,
        ...(base.ifMatch === undefined ? {} : { ifMatch: base.ifMatch }),
        ...(confirmed ? { headers: { 'x-confirm-lockout': 'true' } } : {}),
      });
      const others = [...(neighbours ?? [])].filter(([other]) => other !== id);
      await Promise.all([
        readAgain((held, fresh) => rebase(panel, held, sent, fresh)),
        ...others.map(([, refresh]) => refresh()),
      ]);
      setTried(false);
      setSaved(true);
      if (path === '/admin/v1/ui-settings') {
        const nextLang = readAt(sent, 'default_language');
        if (typeof nextLang === 'string') void syncFromSiteDefault(nextLang);
      }
    } catch (error) {
      const warned = lockoutOf(error);
      if (panel.confirmLockout === true && warned !== undefined) setLockout({ sent, ...warned });
      else {
        setFailure(error);
        if (view === 'form' && error instanceof ApiError) {
          const [first] = placeRefusals(error.refusals, fields, panel.value).beside.keys();
          if (first !== undefined) return setPointed({ path: first });
        }
      }
      // It may have been saved from anywhere in the form: the answer to it is at the end.
      setPointed({ path: 'answer' });
    }
  }

  function send(sent: unknown, confirmed: boolean) {
    if (under.current === 0) void during(() => write(sent, confirmed));
  }

  function save(event: FormEvent) {
    event.preventDefault();
    if (view === 'form' && stopped()) return;
    if (!parsed.ok) return setMisread(t('kit.invalidJson'));
    send(parsed.value, false);
  }

  const answered = failure !== undefined && (beside.size === 0 || rest.length > 0);
  const textId = `${id}-document`;
  const noteId = `${id}-note`;
  return (
    <form onSubmit={save} aria-label={t('actions.save')} className="setting" noValidate>
      <div className="setting-head">
        {base.stored ? null : <p>{t('kit.notSavedYet')}</p>}
        <div role="group" aria-label={t('kit.view')} className="segments">
          {(['form', 'json'] as const).map((name) => (
            <button key={name} type="button" aria-pressed={view === name} onClick={() => show(name)}>
              {t(`kit.${name}`)}
            </button>
          ))}
        </div>
      </div>
      {view === 'json' ? (
        <div>
          <label htmlFor={textId}>{t('kit.document')}</label>
          <JsonEditor
            id={textId}
            tall
            readOnly={!writable}
            describedBy={noteId}
            value={text ?? JSON.stringify(draft, null, 2)}
            onChange={(typed) => {
              setMisread(undefined);
              change((held) => ({ ...held, text: typed }));
            }}
            wrong={misread}
            judge={judge}
          />
          <p id={noteId} className="hint">
            {panel.others.length === 0
              ? t('kit.wholeDocument')
              : t('kit.alsoHolds', { sections: panel.others.map((key) => t(key)).join(', ') })}
          </p>
        </div>
      ) : (
        <>
          {panel.nullable === true ? (
            <Row
              id={`${id}-policy`}
              label={t('kit.setPolicy')}
              hint={t('kit.setPolicy.hint')}
              was={switched ? t(isOn(base.doc) ? 'kit.was.on' : 'kit.was.off') : undefined}
            >
              <input
                id={`${id}-policy`}
                type="checkbox"
                aria-describedby={describedBy(`${id}-policy`, { was: switched })}
                disabled={!writable}
                checked={!absent}
                onChange={(event) => {
                  const on = event.target.checked;
                  change((held) => ({
                    ...held,
                    raw: {},
                    draft: on ? (isOn(held.base.doc) ? held.base.doc : panel.initial) : null,
                  }));
                }}
              />
            </Row>
          ) : null}
          <Fields fields={fields} host={host} />
          <OnlyInJson panel={panel} doc={draft} onOpen={() => show('json')} />
        </>
      )}
      {answered || lockout !== undefined ? (
        <div id={`${id}-answer`} className="setting-answer" tabIndex={-1}>
          {answered ? <Failure error={failure} refusals={rest} /> : null}
          {isConflict(failure) ? (
            <button type="button" disabled={busy} onClick={() => void loadLatest()}>
              {t('kit.loadLatest')}
            </button>
          ) : null}
          {lockout === undefined ? null : (
            <Notice level="warning" role="alert" data-lockout="true">
              <p>{t('kit.lockoutWarning', { ip: lockout.clientIp })}</p>
              <ul>
                {lockout.allowlist.map((entry) => (
                  <li key={entry}>
                    <Text>{entry}</Text>
                  </li>
                ))}
              </ul>
              <button type="button" className="danger" onClick={() => send(lockout.sent, true)}>
                {t('actions.confirm_lockout')}
              </button>
            </Notice>
          )}
        </div>
      ) : null}
      {writable ? (
        <div className="setting-foot">
          <button type="submit" className={lead ? 'primary' : undefined} disabled={busy}>
            {t('actions.save')}
          </button>
          <button type="button" disabled={!unsaved || busy} onClick={discard}>
            {t('actions.discard')}
          </button>
          {unsaved ? (
            <p>
              {view === 'json' || count === 0
                ? t('kit.unsavedChanges')
                : count === 1
                  ? t('kit.oneUnsavedChange')
                  : t('kit.manyUnsavedChanges', { n: count })}
            </p>
          ) : null}
          {saved ? <p role="status">{t('kit.saved')}</p> : null}
        </div>
      ) : null}
    </form>
  );
}

/** `raw` without what was typed at `path` or below it. */
function below(raw: Edit['raw'], path: string): Edit['raw'] {
  return Object.fromEntries(Object.entries(raw).filter(([at]) => at !== path && !at.startsWith(`${path}.`)));
}

/** The settings of the document no section has a control for. */
function OnlyInJson({ panel, doc, onOpen }: { panel: SettingPanel; doc: unknown; onOpen: () => void }) {
  const { t } = useTranslation();
  const known = (panel.jsonOnly ?? []).filter((held) => readAt(doc, held.path) !== undefined);
  const unknown: { path: string; text?: string }[] = undeclared(doc, panel.covered).map((path) => ({ path }));
  const listed = [...known, ...unknown];
  if (listed.length === 0) return null;
  return (
    <div className="json-only">
      <p>{t('kit.onlyInJson')}</p>
      <ul>
        {listed.map(({ path, text }) => (
          <li key={path}>
            <code>
              <Text>{path}</Text>
            </code>
            {text === undefined ? null : <span className="hint">{t(text)}</span>}
          </li>
        ))}
      </ul>
      <button type="button" onClick={onOpen}>
        {t('kit.editJson')}
      </button>
    </div>
  );
}

/** What is said of a control, for its `aria-describedby`: its hint, and what else of `said` there is. */
const describedBy = (id: string, said: Readonly<Record<string, boolean>>): string =>
  ['hint', ...Object.keys(said).filter((part) => said[part])].map((part) => `${id}-${part}`).join(' ');

/** How much of an old value is said beside the new one. */
const WAS_LENGTH = 80;

/** What a field held before it was changed, in a few words. */
function wasText(field: SettingField, value: unknown, t: TFunction): string {
  if (field.type === 'bool') return t(value === true ? 'kit.was.on' : 'kit.was.off');
  if (field.type === 'group') return t(isOn(value) ? 'kit.was.on' : 'kit.was.off');
  if (field.type === 'optional_list' && Array.isArray(value) && value.length === 0) return t('kit.was.emptyList');
  const entries = textOf(field, value).split('\n');
  const named = (entry: string) =>
    field.optionText === 'nav' && field.options?.includes(entry) === true ? t(`nav.${entry}`) : entry.trim();
  const text = entries.map(named).join(field.type === 'json' ? ' ' : ', ');
  if (text === '') return t('kit.was.nothing');
  const letters = [...text];
  return letters.length > WAS_LENGTH ? `${letters.slice(0, WAS_LENGTH).join('')}…` : text;
}

/** One setting: its name and what it does at the left, its control at the right, and below that what it
 * `was` when it is not that any more. */
function Row({
  id,
  label,
  hint,
  was,
  wrong,
  children,
}: {
  id: string;
  label: string;
  hint: string;
  was?: string | undefined;
  wrong?: string | undefined;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <div className="setting-row">
      <div>
        <label id={`${id}-label`} htmlFor={id}>
          {label}
        </label>
        <p id={`${id}-hint`} className="hint">
          {hint}
        </p>
      </div>
      <div>
        {children}
        {was === undefined ? null : (
          <p id={`${id}-was`} className="hint">
            <Text>{t('kit.changedFrom', { value: was })}</Text>
          </p>
        )}
        {wrong === undefined ? null : (
          <p id={`${id}-wrong`} role="alert">
            <Text>{wrong}</Text>
          </p>
        )}
      </div>
    </div>
  );
}

function Fields({ fields, host, above = '' }: { fields: readonly SettingField[]; host: Host; above?: string }) {
  const { t } = useTranslation();
  return fields.map((field) => {
    const path = `${above}${field.path}`;
    return (
      <Row
        key={path}
        id={`${host.id}-${path}`}
        label={t(field.text)}
        hint={t(`${field.text}.hint`)}
        was={host.changed.has(path) ? wasText(field, readAt(host.edit.base.doc, path), t) : undefined}
        wrong={field.type === 'json' ? undefined : host.wrong.get(path)}
      >
        <Control field={field} path={path} host={host} />
      </Row>
    );
  });
}

/** What the gateway takes in a number field: its unit and its range, where it has them. */
function boundsOf({ unit, min, max }: SettingField, t: TFunction): string | undefined {
  const range =
    min !== undefined && max !== undefined
      ? t('kit.range.between', { min, max })
      : min !== undefined
        ? t('kit.range.from', { min })
        : max === undefined
          ? undefined
          : t('kit.range.to', { max });
  const said = [unit === undefined ? undefined : t(`kit.unit.${unit}`), range].filter((part) => part !== undefined);
  return said.length === 0 ? undefined : said.join(', ');
}

function optionLabel(field: SettingField, option: string, t: TFunction, exists: (key: string) => boolean): string {
  if (field.path === 'default_language' && isLocaleCode(option)) {
    return LOCALES.find((entry) => entry.code === option)?.label ?? option;
  }
  if (field.optionText !== undefined && exists(`${field.optionText}.${option}`)) {
    return t(`${field.optionText}.${option}`);
  }
  if (exists(`${field.text}.${option}`)) {
    return t(`${field.text}.${option}`);
  }
  if (exists(`options.${field.path}.${option}`)) {
    return t(`options.${field.path}.${option}`);
  }
  return option;
}

function Control({ field, path, host }: { field: SettingField; path: string; host: Host }) {
  const { t, i18n } = useTranslation();
  const id = `${host.id}-${path}`;
  const value = readAt(host.edit.draft, path);
  const shown = host.edit.raw[path] ?? textOf(field, value);
  const wrong = host.wrong.get(path);
  const common = {
    id,
    disabled: host.disabled,
    'aria-invalid': wrong !== undefined,
    'aria-describedby': describedBy(id, { was: host.changed.has(path), wrong: wrong !== undefined }),
  };
  const type = (typed: string) => host.type(field, path, typed);
  switch (field.type) {
    case 'text':
      return (
        <input
          {...common}
          type="text"
          maxLength={field.maxLength}
          required={field.required}
          value={shown}
          onChange={(event) => type(event.target.value)}
        />
      );
    case 'number':
    case 'decimal': {
      const bounds = boundsOf(field, t);
      // A text box: a number box drops what is no number, and the reader would not see why.
      return (
        <div className="measured">
          <input
            {...common}
            aria-describedby={`${common['aria-describedby']}${bounds === undefined ? '' : ` ${id}-bounds`}`}
            type="text"
            inputMode="decimal"
            required={field.required}
            value={shown}
            onChange={(event) => type(event.target.value)}
          />
          {bounds === undefined ? null : (
            <span id={`${id}-bounds`} className="hint">
              {bounds}
            </span>
          )}
        </div>
      );
    }
    case 'textarea':
      return (
        <textarea
          {...common}
          maxLength={field.maxLength}
          value={shown}
          onChange={(event) => type(event.target.value)}
        />
      );
    case 'json':
      return (
        <JsonEditor
          id={id}
          disabled={host.disabled}
          describedBy={describedBy(id, { was: host.changed.has(path) })}
          value={shown}
          onChange={type}
          wrong={wrong}
        />
      );
    case 'bool':
      return (
        <input
          {...common}
          className="switch"
          type="checkbox"
          checked={value === true}
          onChange={(event) => host.set(path, event.target.checked)}
        />
      );
    case 'select': {
      const known = field.options ?? [];
      // A choice the console does not know yet is a choice all the same.
      const options = shown === '' || known.includes(shown) ? known : [...known, shown];
      return (
        <select
          {...common}
          value={shown}
          onChange={(event) => (event.target.value === '' ? host.clear(path) : host.set(path, event.target.value))}
        >
          {field.optional === true || shown === '' ? <option value="">{t('kit.notSet')}</option> : null}
          {options.map((option) => (
            <option key={option} value={option}>
              {optionLabel(field, option, t, (key) => i18n.exists(key))}
            </option>
          ))}
        </select>
      );
    }
    case 'list':
      return field.options === undefined ? (
        <Lines common={common} value={shown} onChange={type} />
      ) : (
        <Choices field={field} path={path} host={host} />
      );
    case 'optional_list': {
      const on = isOn(value);
      return (
        <>
          <span className="check">
            <input
              id={`${id}-set`}
              type="checkbox"
              aria-labelledby={`${id}-set-label ${id}-label`}
              disabled={host.disabled}
              checked={on}
              onChange={(event) => (event.target.checked ? host.set(path, []) : host.clear(path))}
            />
            <label id={`${id}-set-label`} htmlFor={`${id}-set`}>
              {t('kit.setList')}
            </label>
          </span>
          {on ? <Lines common={common} value={shown} onChange={type} /> : null}
        </>
      );
    }
    case 'group':
      return (
        <>
          <input
            {...common}
            className="switch"
            type="checkbox"
            checked={isOn(value)}
            onChange={(event) => (event.target.checked ? host.set(path, field.initial) : host.clear(path))}
          />
          {isOn(value) ? (
            <div className="setting-group">
              <Fields fields={field.fields ?? []} host={host} above={`${path}.`} />
            </div>
          ) : null}
        </>
      );
  }
}

function Lines({
  common,
  value,
  onChange,
}: {
  common: { id: string; disabled: boolean; 'aria-invalid': boolean; 'aria-describedby': string };
  value: string;
  onChange: (text: string) => void;
}) {
  const { t } = useTranslation();
  return (
    <>
      <textarea {...common} spellCheck={false} value={value} onChange={(event) => onChange(event.target.value)} />
      <p className="hint">{t('kit.onePerLine')}</p>
    </>
  );
}

/** A list with known choices: a box for each, and one for every other entry the document has. */
function Choices({ field, path, host }: { field: SettingField; path: string; host: Host }) {
  const { t } = useTranslation();
  const id = `${host.id}-${path}`;
  const entries = (doc: unknown): string[] => {
    const value = readAt(doc, path);
    return Array.isArray(value) ? value.map(String) : [];
  };
  const chosen = entries(host.edit.draft);
  const known = field.options ?? [];
  const others = [...new Set([...entries(host.edit.base.doc), ...chosen])].filter((entry) => !known.includes(entry));
  return (
    <ul
      id={id}
      className="choices"
      tabIndex={-1}
      aria-labelledby={`${id}-label`}
      aria-describedby={describedBy(id, { was: host.changed.has(path) })}
    >
      {[...known, ...others].map((entry) => (
        <li key={entry} className="check">
          <input
            id={`${id}-${entry}`}
            type="checkbox"
            disabled={host.disabled}
            checked={chosen.includes(entry)}
            onChange={(event) =>
              host.set(path, event.target.checked ? [...chosen, entry] : chosen.filter((held) => held !== entry))
            }
          />
          <label htmlFor={`${id}-${entry}`}>
            {field.optionText === 'nav' && known.includes(entry) ? t(`nav.${entry}`) : <Text>{entry}</Text>}
          </label>
        </li>
      ))}
    </ul>
  );
}
