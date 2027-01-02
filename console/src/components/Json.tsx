import { memo, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { isComposing } from '../pages/kit/ObjectPicker';
import { checkJson, coveredSpans, formatJson, newLine, placeOf, tokensOf, whereIs } from './jsonCheck';
import type { Covers, Span } from './jsonCheck';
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

/** What stands in a cover for a character that is not to be seen. */
const COVERED = 'x';

/** The cover of a text: as long as the text up to the last of the `spans`, with `COVERED` where one is and a space
 * elsewhere. Each line gets the part of it that lies over that line, and is drawn again only when it changed. */
const coverOf = (spans: readonly Span[]): string =>
  spans.reduce((cover, { from, to }) => cover.padEnd(from) + COVERED.repeat(to - from), '');

/** The parts of a line. One that is under the `cover` is only a block of color; brackets, commas and colons are
 * always seen. */
function Parts({ line, cover = '' }: { line: string; cover?: string | undefined }) {
  let end = 0;
  return tokensOf(line).map(({ kind, text }, at) => {
    const start = end;
    end += text.length;
    const covered = kind !== 'mark' && text.trim() !== '' && cover.slice(start, end).includes(COVERED);
    return kind === 'other' && !covered ? (
      text
    ) : (
      <span key={at} data-kind={kind === 'other' ? undefined : kind} data-covered={covered ? '' : undefined}>
        {text}
      </span>
    );
  });
}

/** One line of a text. It is not drawn again while another one is typed in. */
const Line = memo(function Line({ text, tone, cover }: { text: string; tone: Tone | undefined; cover: string | undefined }) {
  return (
    <span className="json-line" data-tone={tone}>
      <Parts line={text} cover={cover} />
    </span>
  );
});

function Lines({
  text,
  tone,
  marked,
  cover,
}: {
  text: string;
  tone?: Tone | undefined;
  marked?: number | undefined;
  /** What `coverOf` makes for the text. */
  cover?: string | undefined;
}) {
  const lines = text.split('\n');
  let end = 0;
  return lines.map((line, at) => {
    const start = end;
    end += line.length + 1;
    return (
      <Line
        key={at}
        text={at === lines.length - 1 ? line : `${line}\n`}
        tone={marked === at + 1 ? tone : undefined}
        cover={cover?.slice(start, end)}
      />
    );
  });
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
  covers,
  tools,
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
  judge?: ((value: unknown) => { path: string; message: string } | undefined) | undefined;
  /** The paths of the values that are secrets, their parts joined by dots: those are drawn as blocks of color, and
   * so is every value of a text that is no object, or of one with a mistake, and all that follows it, of which nothing
   * is quoted. The box holds the text as it is, and what the page says (`wrong`, `judge`) is shown as it is. */
  covers?: Covers | undefined;
  /** The buttons its page has for the text: they stand in the bar of the box, before its own. */
  tools?: ReactNode;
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
  const plain = value.length > COLORED_CHARS;
  const cover = useMemo(
    () => (covers === undefined || plain ? undefined : coverOf(coveredSpans(value, checked ?? checkJson(value), covers))),
    [checked, covers, plain, value],
  );

  function find(): Finding | undefined {
    const problem = checked?.problem;
    if (problem !== undefined && problem.why !== 'empty') {
      const said = covers === undefined ? t(`json.${problem.why}`, problem.values) : t('json.hidden');
      return { tone: 'error', at: problem.at, said };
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

  const said = [describedBy, shown === undefined ? undefined : `${id}-wrong`].filter(Boolean).join(' ');
  return (
    <>
      <div className={tall ? 'json-box tall' : 'json-box'}>
        {(check && open) || tools !== undefined ? (
          <div className="json-bar">
            {tools}
            {check && open ? (
              <button type="button" disabled={checked?.problem !== undefined} onClick={format}>
                {t('json.format')}
              </button>
            ) : null}
          </div>
        ) : null}
        <div className="json-scroll">
          <pre ref={drawn} className={plain ? 'json plain' : 'json'} aria-hidden="true">
            {!plain ? (
              <Lines text={value} tone={shown?.tone} marked={place?.line} cover={cover} />
            ) : covers === undefined ? (
              <Text>{`${value}\n`}</Text>
            ) : (
              <span data-covered="">
                <Text>{`${value}\n`}</Text>
              </span>
            )}
          </pre>
          <textarea
            ref={box}
            id={id}
            className={covers === undefined ? undefined : 'covered'}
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
