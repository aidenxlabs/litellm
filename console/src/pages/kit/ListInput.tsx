import { useEffect, useId, useRef, useState } from 'react';
import type { ClipboardEvent, KeyboardEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { useMe } from '../../auth/AuthProvider';
import { Text } from '../../components/Text';
import { NamePicker, useNames } from './NamePicker';
import { isComposing, listNeeds, ObjectPicker, useObjectNames, WHOLE_ID } from './ObjectPicker';
import type { ObjectKind } from './ObjectPicker';
import type { ListSource, NameSource } from './types';
import { entriesOf, heldList } from './write';

/** A choice of several, each a check box. */
export function Checks({
  options,
  chosen,
  label,
  onChange,
}: {
  options: readonly string[];
  chosen: readonly string[];
  label: (option: string) => string;
  onChange: (chosen: readonly string[]) => void;
}) {
  return (
    <ul className="choices">
      {options.map((option) => (
        <li key={option}>
          <label>
            <input
              type="checkbox"
              checked={chosen.includes(option)}
              onChange={(event) =>
                onChange(event.target.checked ? [...chosen, option] : chosen.filter((other) => other !== option))
              }
            />
            <Text>{label(option)}</Text>
          </label>
        </li>
      ))}
    </ul>
  );
}

/** What the control that adds an entry is given. */
interface Adder {
  id: string;
  /** What is typed and not yet an entry. */
  typed: string;
  onType: (typed: string) => void;
  /** Adds what is no entry yet, and empties the field. */
  onAdd: (entries: readonly string[]) => void;
  entries: readonly string[];
  required: boolean;
  invalid: boolean;
  describedBy: string | undefined;
}

/** Entries of any text: one line each, or as many as they have when they are `long`. */
function TextAdder({ id, typed, onType, onAdd, required, invalid, describedBy, long }: Adder & { long: boolean }) {
  const { t } = useTranslation();
  const add = () => {
    if (typed.trim() !== '') onAdd([long ? typed : typed.trim()]);
  };
  const common = {
    id,
    value: typed,
    onBlur: add,
    required,
    'aria-invalid': invalid,
    'aria-describedby': describedBy,
  };
  if (long) {
    return (
      <>
        <textarea className="lines" onChange={(event) => onType(event.target.value)} {...common} />
        <button type="button" disabled={typed.trim() === ''} onClick={add}>
          {t('kit.addEntry')}
        </button>
      </>
    );
  }
  return (
    <input
      type="text"
      autoComplete="off"
      onChange={(event) => onType(event.target.value)}
      onKeyDown={(event: KeyboardEvent) => {
        if (event.key !== 'Enter' || isComposing(event) || typed.trim() === '') return;
        // The key adds; it does not send the form.
        event.preventDefault();
        add();
      }}
      {...common}
    />
  );
}

/** Names out of a list of the gateway, or any other. */
function NameAdder({
  source,
  options,
  typed,
  onType,
  onAdd,
  entries,
  onOpen,
  ...field
}: Adder & { source: NameSource; options: ReturnType<typeof useNames>; onOpen: () => void }) {
  const { t } = useTranslation();
  return (
    <NamePicker
      {...field}
      label={t(`pickers.${source.names}`)}
      value={typed}
      onChange={onType}
      onAdd={(name) => onAdd([name])}
      without={entries}
      options={options.options}
      more={options.more}
      onOpen={onOpen}
      free
    />
  );
}

/** A field that holds several entries: the control that adds the next, and under it what they are, each with
 * a button that drops it. What the form holds of it is their JSON (`entriesOf`).
 *
 * What is typed and is no entry yet is not dropped unsaid: a text becomes one when the reader goes on, but half
 * a name, or what is no id, stays in the field and keeps the form from being sent. */
export function ListInput({
  name,
  label,
  source,
  value,
  onChange,
  required,
  invalid,
  note,
}: {
  name: string;
  label: string;
  source: ListSource;
  value: string;
  onChange: (value: string) => void;
  required: boolean;
  invalid: boolean;
  /** Said of the field, under it. */
  note?: string | undefined;
}): ReactNode {
  const { t } = useTranslation();
  const { can } = useMe();
  const id = useId();
  const box = useRef<HTMLDivElement>(null);
  const [typed, setTyped] = useState('');
  const [opened, setOpened] = useState(false);
  // What was chosen is known by its name, wherever in the list of the gateway it is.
  const [chosen, setChosen] = useState<ReadonlyMap<string, string>>(new Map());
  const entries = entriesOf(value);
  const names = typeof source === 'object' && 'names' in source ? source : undefined;
  const of: ObjectKind | undefined = typeof source === 'object' && 'ids' in source ? source.ids : undefined;
  const fixed = typeof source === 'object' && 'options' in source ? source : undefined;
  const options = useNames(names, opened);
  const listed = useObjectNames(of !== undefined && entries.length > 0 ? [of] : []);
  const called = (entry: string) => (of === undefined ? entry : (chosen.get(entry) ?? listed.get(entry) ?? entry));

  const wrong =
    fixed !== undefined
      ? required && entries.length === 0
        ? t('kit.atLeastOne')
        : ''
      : typed.trim() === '' || source === 'free' || source === 'long'
        ? ''
        : t(of === undefined ? 'kit.addOrClear' : 'kit.wholeIdOrClear');
  const field = () => box.current?.querySelector<HTMLInputElement | HTMLTextAreaElement>('input, textarea');
  useEffect(() => {
    field()?.setCustomValidity(wrong);
    // A choice of which none is made is only empty: nothing of it is lost with the form.
    field()?.toggleAttribute('data-empty', fixed !== undefined && wrong !== '');
  }, [wrong]);

  function add(more: readonly string[]) {
    setTyped('');
    const fresh = [...new Set(more)].filter((entry) => !entries.includes(entry));
    if (fresh.length > 0) onChange(heldList([...entries, ...fresh]));
  }

  function drop(at: number) {
    onChange(heldList(entries.filter((_, index) => index !== at)));
    // The button that had the focus is gone with its entry.
    field()?.focus();
  }

  /** Every line that is pasted is an entry; a field of one line would run them together. */
  function onPaste(event: ClipboardEvent) {
    if (source === 'long') return;
    const pasted = event.clipboardData.getData('text/plain').split(/\r?\n/);
    const lines = pasted.map((line) => line.trim()).filter((line) => line !== '');
    if (pasted.length < 2 || (of !== undefined && !lines.every((line) => WHOLE_ID.test(line)))) return;
    event.preventDefault();
    add(lines);
  }

  const alert = invalid ? <p role="alert">{t('kit.invalidField', { field: label })}</p> : null;
  if (fixed !== undefined) {
    const { options: known, text = `options.${name}` } = fixed;
    return (
      <div ref={box}>
        <fieldset>
          <legend className={required ? 'required' : undefined}>{label}</legend>
          <Checks
            // A value the console does not know yet is shown and kept all the same.
            options={[...new Set([...known, ...entries])]}
            chosen={entries}
            label={(option) => (known.includes(option) ? t(`${text}.${option.replace(':', '_')}`) : option)}
            onChange={(next) => onChange(heldList(next))}
          />
          {note === undefined ? null : <p className="hint">{note}</p>}
          {alert}
        </fieldset>
      </div>
    );
  }

  const adder: Adder = {
    id,
    typed,
    onType: setTyped,
    onAdd: add,
    entries,
    required: required && entries.length === 0,
    invalid,
    describedBy: `${id}-hint`,
  };
  const unlisted = names !== undefined ? options.options.status === 'error' : of !== undefined && !can(listNeeds(of));
  const how =
    names !== undefined
      ? unlisted ? 'kit.typeName' : 'kit.eachName'
      : of !== undefined
        ? unlisted ? 'kit.pasteId' : 'kit.eachId'
        : source === 'long' ? 'kit.eachAdd' : 'kit.eachEnter';
  return (
    <div className="entries">
      <div ref={box} onPaste={onPaste}>
        <label htmlFor={id}>{label}</label>
        {names !== undefined ? (
          <NameAdder {...adder} source={names} options={options} onOpen={() => setOpened(true)} />
        ) : of !== undefined ? (
          <ObjectPicker
            kind={of}
            id={id}
            value={typed}
            onChange={setTyped}
            onAdd={(entry, title) => {
              if (title !== undefined) setChosen((held) => new Map([...held, [entry, title]]));
              add([entry]);
            }}
            without={entries}
            required={adder.required}
            invalid={invalid}
            describedBy={adder.describedBy}
          />
        ) : (
          <TextAdder {...adder} long={source === 'long'} />
        )}
      </div>
      {entries.length === 0 ? null : (
        <ul aria-label={t('kit.entriesOf', { name: label })}>
          {entries.map((entry, index) => (
            <li key={`${String(index)} ${entry}`}>
              <Text>{called(entry)}</Text>
              <button type="button" aria-label={t('kit.removeEntry', { name: called(entry) })} onClick={() => drop(index)}>
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      <p id={`${id}-hint`} className="hint">
        {t(how)}
        {note === undefined ? null : <> {note}</>}
      </p>
      {alert}
    </div>
  );
}
