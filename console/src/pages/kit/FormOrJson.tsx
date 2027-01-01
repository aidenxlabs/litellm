import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';

import { JsonEditor } from '../../components/Json';
import type { Covers } from '../../components/jsonCheck';
import { Text } from '../../components/Text';
import { isDoc } from './settingDraft';
import type { Body, Misfit } from './write';

type View = 'form' | 'json';

/** Where the reader wants to go with what is written as JSON. */
type Goal = 'form' | 'gateway';

/** Why a document cannot be shown or sent, and where in it that is. */
export interface Found {
  /** The names on the way there, joined by dots; '' for the whole document. */
  path: string;
  /** Shown as it is, also while secrets are covered: it says what is expected, and quotes no value. */
  message: string;
}

/** What is said of the value at `path` that a form cannot show: what is `expected` there. The key of that text is
 * `kit.expected.${expected}`. */
export function foundOf({ path, expected }: { path: string; expected: string }, t: TFunction): Found {
  if (path === '') return { path, message: t('kit.wrongDocument') };
  return { path, message: t('kit.wrongType', { path, expected: t(`kit.expected.${expected}`) }) };
}

/** What is said of a `doc` that is no JSON object, or in which `look` finds something. What `look` makes of a `doc` that
 * a form can show is nothing to say. */
export function foundIn(
  t: TFunction,
  doc: unknown,
  look: (doc: Body) => { kept: Body } | Misfit | undefined = () => undefined,
): Found | undefined {
  const found = isDoc(doc) ? look(doc) : { path: '', expected: 'object' };
  return found !== undefined && 'path' in found ? foundOf(found, t) : undefined;
}

/** What a form tells of itself to be JSON too. */
export interface TwoViews {
  /** The document the form makes right now: any JSON, so never undefined. */
  document: {} | null;
  /** What was written as JSON; undefined while that is the document of the form. The form keeps it, as it is the
   * one that drops it or lays it over a document that is read again. */
  text: string | undefined;
  onText: (text: string | undefined) => void;
  /** Whether the form can be left; when it cannot, it has shown what is wrong with it. */
  leaveForm: () => boolean;
  /** Why the form cannot show `doc`, which can be any JSON: a list or a text too. */
  judge: (doc: unknown) => Found | undefined;
  /** Why `doc` cannot even be sent: it is no object, or it changes what is settled. Without this, any can. */
  refuse?: ((doc: unknown) => Found | undefined) | undefined;
  /** Puts a `doc` that `judge` found nothing wrong with into the form. */
  take: (doc: unknown) => void;
  /** Told that the other view is shown from now on, also when nothing was written: what was said of the last one is over. */
  onShow?: (() => void) | undefined;
}

export interface Views {
  view: View;
  show: (next: View) => void;
  /** The document to send; undefined, and said why, when it cannot be. What is wrong with a form in the view of the
   * form is for the form to say. */
  read: () => { doc: unknown } | undefined;
  /** Covers the secrets again: for a form that was sent. */
  cover: () => void;
  /** What `JsonView` draws. */
  editor: {
    text: string;
    type: (text: string) => void;
    /** Why the text could not go where the reader wanted it. */
    found: Found | undefined;
    /** Undefined while the text is what the form made: that goes back into it as it is. */
    judge: TwoViews['judge'] | undefined;
    revealed: boolean;
    reveal: (on: boolean) => void;
  };
}

/** One draft as a form and as JSON, and the way between them. */
export function useFormOrJson(of: TwoViews): Views {
  const { t } = useTranslation();
  const [view, setView] = useState<View>('form');
  const [revealed, reveal] = useState(false);
  // The text that could not go to the form or to the gateway, until there is another one.
  const [stuck, setStuck] = useState<{ text: string; to: Goal } | undefined>(undefined);
  const made = JSON.stringify(of.document, null, 2);
  const text = of.text ?? made;

  /** The document that was written, and why it cannot go there. */
  function written(to: Goal): { doc?: unknown; found: Found | undefined } {
    let doc = of.document;
    try {
      if (of.text !== undefined) doc = JSON.parse(of.text);
    } catch {
      return { found: { path: '', message: t('kit.invalidJson') } };
    }
    return { doc, found: to === 'form' ? of.judge(doc) : of.refuse?.(doc) };
  }

  /** The same when it can go there; when it cannot, that is said from now on. */
  function passed(to: Goal): { doc: unknown } | undefined {
    const { doc, found } = written(to);
    setStuck(found === undefined ? undefined : { text, to });
    return found === undefined ? { doc } : undefined;
  }

  function show(next: View) {
    if (next === view) return;
    if (next === 'json') {
      if (!of.leaveForm()) return;
    } else if (of.text !== undefined) {
      const fit = passed('form');
      if (fit === undefined) return;
      of.take(fit.doc);
      of.onText(undefined);
    }
    setStuck(undefined);
    reveal(false);
    setView(next);
    of.onShow?.();
  }

  return {
    view,
    show,
    read: () => (view === 'form' ? { doc: of.document } : passed('gateway')),
    cover: () => reveal(false),
    editor: {
      text,
      type: (typed) => {
        setStuck(undefined);
        of.onText(typed === made ? undefined : typed);
      },
      // What is beside the text may have changed since.
      found: stuck?.text === text ? written(stuck.to).found : undefined,
      judge: of.text === undefined ? undefined : of.judge,
      revealed,
      reveal,
    },
  };
}

/** The buttons that change the view. While the form is `waiting` for what it is made of, JSON cannot go into it. */
export function ViewSwitch({ of, waiting = false }: { of: Views; waiting?: boolean }): ReactNode {
  const { t } = useTranslation();
  const pressed = useRef<HTMLButtonElement>(null);
  const last = useRef(of.view);
  // What changed the view may be a button of the one that is gone, and the focus with it.
  useEffect(() => {
    if (last.current === of.view) return;
    last.current = of.view;
    pressed.current?.focus();
  }, [of.view]);
  return (
    <div role="group" aria-label={t('kit.view')} className="segments">
      {(['form', 'json'] as const).map((name) => (
        <button
          key={name}
          ref={of.view === name ? pressed : undefined}
          type="button"
          aria-pressed={of.view === name}
          disabled={waiting && name === 'form' && of.view === 'json'}
          onClick={() => of.show(name)}
        >
          {t(`kit.${name}`)}
        </button>
      ))}
    </div>
  );
}

/** The document as JSON. The `notes` say what the text does not. */
export function JsonView({
  of,
  id,
  label,
  notes = [],
  covers,
  readOnly = false,
}: {
  of: Views;
  id: string;
  label: string;
  notes?: readonly string[];
  /** The paths of the secrets, as `JsonEditor` has them: the same function each time, or it covers all anew. */
  covers?: Covers | undefined;
  readOnly?: boolean;
}): ReactNode {
  const { t } = useTranslation();
  const { text, type, found, judge, revealed, reveal } = of.editor;
  const noteId = (at: number) => `${id}-note-${String(at)}`;
  return (
    <div className="json-view">
      <label htmlFor={id}>{label}</label>
      <JsonEditor
        id={id}
        tall
        readOnly={readOnly}
        describedBy={notes.map((_, at) => noteId(at)).join(' ')}
        value={text}
        onChange={type}
        wrong={found?.message}
        judge={found === undefined ? judge : () => found}
        covers={revealed ? undefined : covers}
        tools={
          covers === undefined ? undefined : (
            <button type="button" aria-pressed={revealed} onClick={() => reveal(!revealed)}>
              {t('kit.showSecrets')}
            </button>
          )
        }
      />
      {notes.map((note, at) => (
        <p key={at} id={noteId(at)} className="hint">
          {note}
        </p>
      ))}
    </div>
  );
}

/** What the form keeps and has no control for, by its path. A member whose name is blank is shown as the JSON has it.
 * The `text` of an entry is the key of what is said of it. */
export function OnlyInJson({
  entries,
  onOpen,
}: {
  entries: readonly { path: string; text?: string }[];
  onOpen: () => void;
}): ReactNode {
  const { t } = useTranslation();
  if (entries.length === 0) return null;
  return (
    <div className="json-only">
      <p>{t('kit.onlyInJson')}</p>
      <ul>
        {entries.map(({ path, text }) => (
          <li key={path}>
            <code>
              <Text>{path === '' ? '""' : path}</Text>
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

type Control = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;

/** The first control of `form` whose value is wrong or not whole. One that is only empty is neither, except in a
 * part of a limit policy, such as a resource: what is filled in of it is lost until all of it is. */
export function firstMistake(form: HTMLFormElement): Control | undefined {
  const controls = form.querySelectorAll<Control>('input, select, textarea');
  return [...controls].find((control) => {
    const { badInput, customError, valueMissing } = control.validity;
    return (
      badInput ||
      (customError && control.closest('[data-empty]') === null) ||
      (valueMissing && control.closest('.limit-policy fieldset') !== null)
    );
  });
}

/** Shows the first mistake of `form` and gives it the focus; false when there is none. */
export function showMistake(form: HTMLFormElement | null): boolean {
  const mistake = form === null ? undefined : firstMistake(form);
  mistake?.focus();
  mistake?.reportValidity();
  return mistake !== undefined;
}
