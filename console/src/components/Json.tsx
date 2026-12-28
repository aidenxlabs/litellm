import { memo, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { isComposing } from '../pages/kit/ObjectPicker';
import { checkJson, formatJson, newLine, placeOf, tokensOf, whereIs } from './jsonCheck';
import { Text } from './Text';

/** How long nothing is typed before something new is said to be wrong: a text is wrong most of the time while
 * it is being written. */
const PAUSE_MS = 500;
/** A longer text is shown as it is: a page with this many colored parts is slow. */
const COLORED_CHARS = 100_000;
/** The browser types a text line by line, each slower than the last: from here on it takes most of a second. */
const TYPED_LINES = 1000;
/** A value longer than this gets lines of its own. */
const LINE_CHARS = 60;

type Tone = 'error' | 'warning';

/** Something to say of a text, and where in it. */
interface Finding {
  tone: Tone;
  said: string;
  at?: number;
}

function Parts({ line }: { line: string }) {
  return tokensOf(line).map(({ kind, text }, at) =>
    kind === 'other' ? (
      text
    ) : (
      <span key={at} data-kind={kind}>
        {text}
      </span>
    ),
  );
}

/** One line of a text. It is not drawn again while another one is typed in. */
const Line = memo(function Line({ text, tone }: { text: string; tone: Tone | undefined }) {
  return (
    <span className="json-line" data-tone={tone}>
      <Parts line={text} />
    </span>
  );
});

function Lines({ text, tone, marked }: { text: string; tone?: Tone | undefined; marked?: number | undefined }) {
  const lines = text.split('\n');
  return lines.map((line, at) => (
    <Line key={at} text={at === lines.length - 1 ? line : `${line}\n`} tone={marked === at + 1 ? tone : undefined} />
  ));
}

/** JSON on lines of its own, numbered and in color. The text does not have to be whole. */
export function JsonText({ text, label }: { text: string; label?: string }) {
  return (
    <pre className="json" aria-label={label}>
      {text.length <= COLORED_CHARS ? <Lines text={text} /> : <Text>{text}</Text>}
    </pre>
  );
}

/** JSON within a line, in color. */
export function JsonInline({ text }: { text: string }) {
  return (
    <span className="json">
      <Parts line={text} />
    </span>
  );
}

/** An object or a list among other values: within the line while it is short. */
export function JsonValue({ value }: { value: unknown }) {
  const line = JSON.stringify(value);
  return line.length <= LINE_CHARS ? <JsonInline text={line} /> : <JsonText text={JSON.stringify(value, null, 2)} />;
}

/** Puts `text` in the place of what is between `from` and `to`, as if it was typed: this is the one way that
 * the browser can undo. False when the browser does not do it. */
function typeOver(box: HTMLTextAreaElement, from: number, to: number, text: string): boolean {
  box.focus({ preventScroll: true });
  box.setSelectionRange(from, to);
  return document.execCommand?.('insertText', false, text) ?? false;
}

/** A box to write JSON in. Its text stands in color behind a text area that shows none of its own, so that it
 * is typed in, read out and undone like any other. It says what is wrong with the text, and where: when the
 * reader pauses, or at once when its page finds it `wrong`. */
export function JsonEditor({
  id,
  value,
  onChange,
  tall = false,
  check = true,
  readOnly = false,
  disabled = false,
  required = false,
  invalid = false,
  describedBy,
  wrong,
  judge,
}: {
  id: string;
  value: string;
  onChange: (text: string) => void;
  /** It holds a whole document, not one field. */
  tall?: boolean;
  /** False for a text that only looks like JSON: it is in color and that is all. */
  check?: boolean;
  readOnly?: boolean;
  disabled?: boolean;
  required?: boolean;
  /** Its value was refused, and that is said elsewhere. */
  invalid?: boolean;
  /** What else is said of the box, for its `aria-describedby`. */
  describedBy?: string | undefined;
  /** What was found wrong when the reader tried to go on. A place in the text is said rather than this. */
  wrong?: string | undefined;
  /** What the page has to say of a value that is JSON, and of which part of it. */
  judge?: (value: unknown) => { path: string; message: string } | undefined;
}) {
  const { t } = useTranslation();
  const box = useRef<HTMLTextAreaElement>(null);
  const drawn = useRef<HTMLPreElement>(null);
  const open = !readOnly && !disabled;
  const checked = useMemo(() => (check ? checkJson(value) : undefined), [check, value]);
  const held = useMemo(() => {
    if (checked?.root === undefined || checked.problem !== undefined) return undefined;
    return { value: JSON.parse(value) as unknown, root: checked.root };
  }, [checked, value]);

  function find(): Finding | undefined {
    const problem = checked?.problem;
    if (problem !== undefined && problem.why !== 'empty') {
      return { tone: 'error', at: problem.at, said: t(`json.${problem.why}`, problem.values) };
    }
    const judged = held === undefined ? undefined : judge?.(held.value);
    if (held !== undefined && judged !== undefined) {
      return { tone: wrong === undefined ? 'warning' : 'error', at: whereIs(held.root, judged.path), said: judged.message };
    }
    if (wrong !== undefined) return { tone: 'error', said: wrong };
    const twice = checked?.repeated;
    return twice === undefined ? undefined : { tone: 'warning', at: twice.at, said: t('json.repeated', twice.values) };
  }

  const found = find();
  // What a try to go on found is said at once. What is typed after that is judged like any other text.
  const [last, setLast] = useState({ wrong, value, tried: wrong !== undefined });
  if (last.wrong !== wrong || last.value !== value) {
    setLast({ wrong, value, tried: wrong !== undefined && last.value === value });
  }
  const tone = found?.tone;
  /** The tone of what was found when nothing was typed for a while. */
  const [paused, setPaused] = useState(tone);
  useEffect(() => {
    if (tone === undefined) setPaused(undefined);
    if (tone === undefined || tone === paused) return undefined;
    const timer = setTimeout(() => setPaused(tone), PAUSE_MS);
    return () => clearTimeout(timer);
  }, [tone, paused, value]);

  const shown = last.tried || (paused === tone && (open || wrong !== undefined)) ? found : undefined;
  const place = shown?.at === undefined ? undefined : placeOf(value, shown.at);

  // The browser follows the caret to a line that is typed, not to one that is put there.
  const started = useRef(false);
  useEffect(() => {
    if (!started.current || box.current === null) return;
    started.current = false;
    drawn.current?.children[placeOf(value, box.current.selectionStart).line - 1]?.scrollIntoView({ block: 'nearest' });
  }, [value]);

  /** The focus takes the box along to the caret. */
  function goTo(at: number) {
    box.current?.setSelectionRange(at, at);
    box.current?.focus();
  }

  function format() {
    const laid = formatJson(value);
    const few = laid.split('\n').length <= TYPED_LINES;
    if (!few || box.current === null || !typeOver(box.current, 0, value.length, laid)) onChange(laid);
  }

  /** The next line starts below this one. Enter that ends a word of an input method is left to it. */
  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    const { key, shiftKey, ctrlKey, altKey, metaKey, currentTarget } = event;
    if (key !== 'Enter' || shiftKey || ctrlKey || altKey || metaKey || isComposing(event) || !open) return;
    const { selectionStart, selectionEnd } = currentTarget;
    started.current = typeOver(currentTarget, selectionStart, selectionEnd, newLine(value, selectionStart));
    if (started.current) event.preventDefault();
  }

  const plain = value.length > COLORED_CHARS;
  const said = [describedBy, shown === undefined ? undefined : `${id}-wrong`].filter(Boolean).join(' ');
  return (
    <>
      <div className={tall ? 'json-box tall' : 'json-box'}>
        {check && open ? (
          <div className="json-bar">
            <button type="button" disabled={checked?.problem !== undefined} onClick={format}>
              {t('json.format')}
            </button>
          </div>
        ) : null}
        <div className="json-scroll">
          <pre ref={drawn} className={plain ? 'json plain' : 'json'} aria-hidden="true">
            {plain ? <Text>{`${value}\n`}</Text> : <Lines text={value} tone={shown?.tone} marked={place?.line} />}
          </pre>
          <textarea
            ref={box}
            id={id}
            rows={1}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            readOnly={readOnly}
            disabled={disabled}
            required={required}
            aria-invalid={invalid || shown?.tone === 'error'}
            aria-describedby={said || undefined}
            value={value}
            onChange={(event) => onChange(event.target.value)}
            onKeyDown={onKeyDown}
          />
        </div>
      </div>
      {shown === undefined ? null : (
        <p
          key={last.tried ? 'alert' : 'said'}
          id={`${id}-wrong`}
          role={last.tried ? 'alert' : undefined}
          className="json-said"
          data-tone={shown.tone}
        >
          {shown.at === undefined || place === undefined ? (
            <Text>{shown.said}</Text>
          ) : (
            <button type="button" className="link-button" onClick={() => goTo(shown.at ?? 0)}>
              <Text>{t('json.at', { ...place, what: shown.said })}</Text>
            </button>
          )}
        </p>
      )}
    </>
  );
}
