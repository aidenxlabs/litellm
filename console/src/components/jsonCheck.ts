/** What a part of a line is: the name of a field, a text, a number, one of the three words of JSON, a
 * bracket, comma or colon, or anything else. */
export type Kind = 'name' | 'text' | 'number' | 'word' | 'mark' | 'other';

export interface Token {
  kind: Kind;
  text: string;
}

const PARTS = /\s+|"[^"\\]*(?:\\.[^"\\]*)*"?|-?\d[\d.eE+-]*|(?:true|false|null)\b|[{}[\],:]+|[^\s"{}[\],:]+/g;

/** The parts of one line, to be told apart by color. The line does not have to be JSON: together the parts
 * are always the whole line. */
export function tokensOf(line: string): readonly Token[] {
  return [...line.matchAll(PARTS)].map(({ 0: text, index }) => {
    if (text.startsWith('"')) return { kind: /^\s*:/.test(line.slice(index + text.length)) ? 'name' : 'text', text };
    if (/^-?\d/.test(text)) return { kind: 'number', text };
    if (/^[{}[\],:]/.test(text)) return { kind: 'mark', text };
    return { kind: text === 'true' || text === 'false' || text === 'null' ? 'word' : 'other', text };
  });
}

/** Something wrong with a text: where it is, why (`json.<why>` says it) and what that text names. */
export interface Problem {
  at: number;
  why: string;
  values: Readonly<Record<string, string | number>>;
}

/** Where a value is, and the values in it by their name or their number. */
export interface Place {
  at: number;
  /** Where the name of the value is, when it has one. */
  named: number;
  parts: Map<string, Place>;
}

export interface Checked {
  /** The first thing that makes the text no JSON. */
  problem: Problem | undefined;
  /** The first name that one object has twice. */
  repeated: Problem | undefined;
  root: Place | undefined;
}

/** How much of what was found is said. */
const FOUND_CHARS = 40;
const NUMBER = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/;
const QUOTE = /^['`\u2018\u2019\u201c\u201d]/;
const COMMENT = /^(?:\/[/*]|#)/;

const short = (text: string): string => {
  const letters = [...text];
  return letters.length > FOUND_CHARS ? `${letters.slice(0, FOUND_CHARS).join('')}…` : text;
};

const problemAt = (at: number, why: string, values: Problem['values'] = {}): Problem => ({ at, why, values });

/** The number or the word at `at`, or what stands there in the place of one. */
function wordAt(text: string, at: number): string {
  const word = /[\p{L}\p{N}_$.+-]+/uy;
  word.lastIndex = at;
  return word.exec(text)?.[0] ?? '';
}

/** Where the text that starts at `at` ends, or what is wrong with it. */
function endOfText(text: string, at: number): number | Problem {
  for (let next = at + 1; next < text.length; next += 1) {
    const char = text.charAt(next);
    if (char === '"') return next + 1;
    if (char === '\n') break;
    if (char < ' ') return problemAt(next, 'control');
    if (char !== '\\') continue;
    const [escape = ''] = /^\\(?:u[\da-fA-F]{0,4}|.)?/u.exec(text.slice(next, next + 6)) ?? [];
    if (escape.length === 1) break;
    if (!/^\\(?:["\\/bfnrt]|u.{4})$/.test(escape)) return problemAt(next, 'escape', { found: escape });
    next += escape.length - 1;
  }
  return problemAt(at, 'string');
}

/** What stands at `at`, in the words of a message. A sign that cannot be seen is said by its number. */
function foundAt(text: string, at: number): string {
  if (text.charAt(at) === '"') {
    const end = endOfText(text, at);
    return short(text.slice(at, typeof end === 'number' ? end : at + 1));
  }
  const word = wordAt(text, at);
  if (word !== '') return short(word);
  const code = text.codePointAt(at) ?? 0;
  const char = String.fromCodePoint(code);
  return /[\p{C}\p{Z}]/u.test(char) ? `U+${code.toString(16).toUpperCase().padStart(4, '0')}` : char;
}

/** A bracket that is open, and what is known of what is in it. */
interface Open {
  mark: '{' | '[';
  at: number;
  parts: Map<string, Place>;
}

/** Reads `text` as JSON.parse does, and says where it stops being JSON and why. It keeps the open brackets in
 * a list of its own, so that no depth is too much for it. */
export function checkJson(text: string): Checked {
  const open: Open[] = [];
  let root: Place | undefined;
  let repeated: Problem | undefined;
  let want: 'value' | 'first value' | 'name' | 'first name' | 'colon' | 'next' | 'end' = 'value';
  let [at, named, name] = [0, 0, ''];
  /** The last comma; none so far. */
  let comma = -2;
  /** Just after the last part that was read. */
  let read = 0;
  const lineOf = (where: number) => placeOf(text, where).line;
  const stop = (problem: Problem): Checked => ({ problem, repeated, root });

  for (;;) {
    while (' \t\n\r'.includes(text.charAt(at)) && at < text.length) at += 1;
    if (at >= text.length) break;
    const char = text.charAt(at);
    const rest = text.slice(at, at + 2);
    const inside = open.at(-1);
    const closes = char === '}' || char === ']';
    const paired = closes && inside?.mark === (char === '}' ? '{' : '[');
    const found = () => ({ found: foundAt(text, at) });
    /** Whether something that JSON has starts here, so that what is wrong is what is missing before it. */
    const starts = () => '"{['.includes(char) || wordAt(text, at) !== '';

    if (COMMENT.test(rest)) return stop(problemAt(at, 'comment'));
    if (want === 'end') return stop(problemAt(at, 'extra', found()));
    if (closes && inside !== undefined && !paired) {
      return stop(problemAt(at, 'closer', { ...found(), open: inside.mark, line: lineOf(inside.at) }));
    }
    if (paired && (want === 'next' || want.startsWith('first'))) {
      open.pop();
      want = open.length === 0 ? 'end' : 'next';
      at += 1;
    } else if (paired && read === comma + 1 && want !== 'colon') {
      return stop(problemAt(comma, 'trailing', found()));
    } else if (want === 'colon') {
      if (char !== ':') {
        const missing = closes || char === ',' || starts();
        return stop(missing ? problemAt(at, 'colon', { name: short(text.slice(named, read)) }) : problemAt(at, 'unknown', found()));
      }
      want = 'value';
      at += 1;
    } else if (want === 'next') {
      if (char !== ',') {
        return stop(problemAt(at, starts() ? 'comma' : QUOTE.test(char) ? 'quotes' : 'unknown', found()));
      }
      comma = at;
      want = inside?.mark === '{' ? 'name' : 'value';
      at += 1;
    } else if (want === 'name' || want === 'first name') {
      if (char !== '"') {
        const why = QUOTE.test(char) ? 'quotes' : wordAt(text, at) === '' ? 'unknown' : 'name';
        return stop(problemAt(at, why, found()));
      }
      const end = endOfText(text, at);
      if (typeof end !== 'number') return stop(end);
      const written = text.slice(at, end);
      name = written.includes('\\') ? (JSON.parse(written) as string) : written.slice(1, -1);
      const before = inside?.parts.get(name);
      if (before !== undefined) {
        repeated ??= problemAt(at, 'repeated', { name: short(JSON.stringify(name)), line: lineOf(before.named) });
      }
      named = at;
      want = 'colon';
      at = end;
    } else {
      const place: Place = { at, named, parts: new Map() };
      if (inside === undefined) root = place;
      else inside.parts.set(inside.mark === '{' ? name : String(inside.parts.size), place);
      if (char === '{' || char === '[') {
        open.push({ mark: char, at, parts: place.parts });
        want = char === '{' ? 'first name' : 'first value';
        at += 1;
      } else {
        if (char === '"') {
          const end = endOfText(text, at);
          if (typeof end !== 'number') return stop(end);
          at = end;
        } else {
          const word = wordAt(text, at);
          if (!NUMBER.test(word) && word !== 'true' && word !== 'false' && word !== 'null') {
            const why = closes || char === ',' || char === ':' ? 'value' : QUOTE.test(char) ? 'quotes' : 'unknown';
            return stop(problemAt(at, word === '' ? why : /^[-+.\d]/.test(word) ? 'number' : 'word', found()));
          }
          at += word.length;
        }
        want = open.length === 0 ? 'end' : 'next';
      }
    }
    read = at;
  }
  const last = open.at(-1);
  if (last !== undefined) return stop(problemAt(read, 'unclosed', { open: last.mark, line: lineOf(last.at) }));
  return root === undefined ? stop(problemAt(0, 'empty')) : { problem: undefined, repeated, root };
}

/** Where the value at `path` is, its parts joined by dots; if there is none, where the closest one above it is. */
export function whereIs(root: Place, path: string): number {
  let held = root;
  for (const part of path.split('.')) {
    const next = held.parts.get(part);
    if (next === undefined) break;
    held = next;
  }
  return held.at;
}

/** The line and the column of `at`, both counted from one. */
export function placeOf(text: string, at: number): { line: number; column: number } {
  const lines = text.slice(0, at).split('\n');
  return { line: lines.length, column: [...(lines.at(-1) ?? '')].length + 1 };
}

/** A text that is JSON, laid out as JSON.stringify does with two spaces. Only the space between its parts
 * changes: a long number or a name given twice stays as it was written. */
export function formatJson(text: string): string {
  let [laid, depth, previous] = ['', 0, ''];
  for (const [part] of text.matchAll(/"[^"\\]*(?:\\.[^"\\]*)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) {
    const closes = part === '}' || part === ']';
    const opened = previous === '{' || previous === '[';
    if (closes) depth -= 1;
    if (closes ? !opened : opened || previous === ',') laid += `\n${'  '.repeat(depth)}`;
    laid += part === ':' ? ': ' : part;
    if (part === '{' || part === '[') depth += 1;
    previous = part;
  }
  return laid;
}

/** The line break to put at `at`: the next line starts where this one does, or further in after a bracket. */
export function newLine(text: string, at: number): string {
  const before = text.slice(text.lastIndexOf('\n', at - 1) + 1, at);
  const [indent = ''] = /^[ \t]*/.exec(before) ?? [];
  return `\n${indent}${/[{[]\s*$/.test(before) ? '  ' : ''}`;
}
