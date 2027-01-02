import { describe, expect, it } from 'vitest';

import { checkJson, coveredSpans, formatJson, newLine, placeOf, tokensOf, whereIs } from './jsonCheck';

/** What is wrong with `text`: why, where, and what is said of it. */
function wrongWith(text: string) {
  const { problem } = checkJson(text);
  return problem === undefined ? undefined : { why: problem.why, ...placeOf(text, problem.at), ...problem.values };
}

const parses = (text: string): boolean => {
  try {
    JSON.parse(text);
    return true;
  } catch {
    return false;
  }
};

const SAMPLES = [
  '{"name": "ci-bot", "team_id": null, "scopes": ["inference", "mcp"], "on": true}',
  '[{"a": -1.5e+3, "b": [0, 0.25, 1E2]}, [], {}, "x\\u00e9\\n\\"", false]',
  '  {\n\t"deep": {"er": {"est": [[1], [2, [3]]]}}\r\n}  ',
  '"text"',
  '-0',
  'null',
];

describe('checkJson', () => {
  it('finds nothing wrong with what JSON.parse takes', () => {
    for (const text of SAMPLES) expect(wrongWith(text), text).toBeUndefined();
  });

  it('agrees with JSON.parse on every text that is one character away from a good one', () => {
    const put = ['"', '{', '}', '[', ']', ',', ':', '0', '1', '.', '-', '+', 'e', 't', 'u', '\\', ' ', '\t', '\n', '/', "'", '\u00a0', '\u0001'];
    for (const text of SAMPLES) {
      for (let at = 0; at <= text.length; at += 1) {
        const [before, after] = [text.slice(0, at), text.slice(at)];
        for (const other of [before, before + after.slice(1), ...put.flatMap((char) => [before + char + after, before + char + after.slice(1)])]) {
          expect(checkJson(other).problem === undefined, JSON.stringify(other)).toBe(parses(other));
        }
      }
    }
  });

  it.each([
    ['', { why: 'empty', line: 1, column: 1 }],
    ['{"a": }', { why: 'value', line: 1, column: 7, found: '}' }],
    ['[1, , 2]', { why: 'value', line: 1, column: 5, found: ',' }],
    ['{"a": 1,\n}', { why: 'trailing', line: 1, column: 8, found: '}' }],
    ['[1, 2, ]', { why: 'trailing', line: 1, column: 6, found: ']' }],
    ['{\n  "name": "ci-bot",\n  "team_id": "01MA"\n  "scopes": []\n}', { why: 'comma', line: 4, column: 3, found: '"scopes"' }],
    ['[1 2]', { why: 'comma', line: 1, column: 4, found: '2' }],
    ['{"a" 1}', { why: 'colon', line: 1, column: 6, name: '"a"' }],
    ['{"a", "b": 1}', { why: 'colon', line: 1, column: 5, name: '"a"' }],
    ['{"a"}', { why: 'colon', line: 1, column: 5, name: '"a"' }],
    ['{"a"：1}', { why: 'unknown', line: 1, column: 5, found: '：' }],
    ['{"a" = 1}', { why: 'unknown', line: 1, column: 6, found: '=' }],
    ['{name: 1}', { why: 'name', line: 1, column: 2, found: 'name' }],
    ['{1: 2}', { why: 'name', line: 1, column: 2, found: '1' }],
    ["{'a': 1}", { why: 'quotes', line: 1, column: 2, found: "'" }],
    ['{"a": \u201cb\u201d}', { why: 'quotes', line: 1, column: 7, found: '\u201c' }],
    ['{"a": "b\n}', { why: 'string', line: 1, column: 7 }],
    ['["a\tb"]', { why: 'control', line: 1, column: 4 }],
    ['["C:\\dir"]', { why: 'escape', line: 1, column: 5, found: '\\d' }],
    ['["\\u12"]', { why: 'escape', line: 1, column: 3, found: '\\u12' }],
    ['[01]', { why: 'number', line: 1, column: 2, found: '01' }],
    ['[.5]', { why: 'number', line: 1, column: 2, found: '.5' }],
    ['[1., 2]', { why: 'number', line: 1, column: 2, found: '1.' }],
    ['[+1]', { why: 'number', line: 1, column: 2, found: '+1' }],
    ['{"a": True}', { why: 'word', line: 1, column: 7, found: 'True' }],
    ['{"a": 1} // done', { why: 'comment', line: 1, column: 10 }],
    ['{\n# no\n"a": 1}', { why: 'comment', line: 2, column: 1 }],
    ['{\n"a": [1}', { why: 'closer', line: 2, column: 8, found: '}', open: '[' }],
    ['[1,}', { why: 'closer', line: 1, column: 4, found: '}', open: '[' }],
    ['{"a": 1} {"b": 2}', { why: 'extra', line: 1, column: 10, found: '{' }],
    ['{"a":\u00a01}', { why: 'unknown', line: 1, column: 6, found: 'U+00A0' }],
    ['\ufeff{}', { why: 'unknown', line: 1, column: 1, found: 'U+FEFF' }],
    ['{"a": 1:2}', { why: 'unknown', line: 1, column: 8, found: ':' }],
  ])('says why and where %j is wrong', (text, said) => {
    expect(wrongWith(text)).toMatchObject(said);
  });

  it('says which bracket is still open at the end, and where it was opened', () => {
    const { problem } = checkJson('{\n  "a": [1,\n');
    expect(problem).toMatchObject({ why: 'unclosed', values: { open: '[', line: 2 } });
    expect(checkJson('{"a":').problem).toMatchObject({ why: 'unclosed', values: { open: '{', line: 1 } });
  });

  it('shows no more than the start of what it found', () => {
    expect(wrongWith(`[1 "${'x'.repeat(50)}"]`)).toMatchObject({ found: `"${'x'.repeat(39)}…` });
  });

  it('finds a name that is given twice in one object, however it is written', () => {
    const text = '{"a": 1, "b": {"a": 2},\n "\\u0061": 3}';
    const { problem, repeated } = checkJson(text);
    expect(problem).toBeUndefined();
    expect(repeated).toMatchObject({ why: 'repeated', values: { name: '"a"', line: 1 } });
    expect(placeOf(text, repeated?.at ?? 0)).toEqual({ line: 2, column: 2 });
    expect(checkJson('[{"a": 1}, {"a": 2}]').repeated).toBeUndefined();
  });

  it('knows where the value of every field is', () => {
    const text = ' {"scopes": ["inference", 5], "limit_policy": {"budget": {"period": 1}}}';
    const { root } = checkJson(text);
    const from = (path: string) => (root === undefined ? '' : text.slice(whereIs(root, path)));
    expect(from('scopes').startsWith('["inference"')).toBe(true);
    expect(from('scopes.1').startsWith('5]')).toBe(true);
    expect(from('limit_policy.budget.period').startsWith('1}')).toBe(true);
    // What is not there is looked for where it would be.
    expect(from('limit_policy.budget.max.usd').startsWith('{"period"')).toBe(true);
    expect(from('').startsWith('{"scopes"')).toBe(true);
  });

  it('takes a text that is nested very deep', () => {
    expect(checkJson('['.repeat(100_000) + ']'.repeat(100_000)).problem).toBeUndefined();
    expect(checkJson('['.repeat(100_000)).problem?.why).toBe('unclosed');
  });
});

describe('coveredSpans', () => {
  const covers = (path: string) => path === 'password' || path === 'headers';
  /** What is covered of `text`. */
  const coveredOf = (text: string) => coveredSpans(text, checkJson(text), covers).map(({ from, to }) => text.slice(from, to));

  it('covers_every_value_below_a_covered_path', () => {
    expect(coveredOf('{"name":"a","headers":{"x":"s1","y":["s2",3,true,null]}}')).toEqual(['"s1"', '"s2"', '3', 'true', 'null']);
    // What has no value in it has nothing to cover, and a name is known however it is written.
    expect(coveredOf('{"headers": {}, "pass\\u0077ord": -1.5e3 , "a": {"password": "b"}}')).toEqual(['-1.5e3']);
    expect(coveredSpans(' "s1" ', checkJson(' "s1" '), (path) => path === '')).toEqual([{ from: 1, to: 5 }]);
    const deep = `{"headers":${'['.repeat(50_000)}5${']'.repeat(50_000)}}`;
    expect(coveredOf(deep)).toEqual(['5']);
  });

  it('covers_both_values_of_a_name_that_is_given_twice', () => {
    expect(coveredOf('{"password":"s1","password":"s2"}')).toEqual(['"s1"', '"s2"']);
    expect(coveredOf('{"password":"s1","a":1,"password":"s2","password":["s3"]}')).toEqual(['"s1"', '"s2"', '"s3"']);
    expect(coveredOf('{"headers":{"x":"s1"},"a":1,"headers":{"x":"s2","x":"s3"}}')).toEqual(['"s1"', '"s2"', '"s3"']);
  });

  it('an_object_can_be_told_from_what_stands_in_its_place', () => {
    const inside = (path: string, isObject: boolean) => (path === 'payload' ? !isObject : path === 'payload.key');
    const coveredIn = (text: string) => coveredSpans(text, checkJson(text), inside).map(({ from, to }) => text.slice(from, to));
    expect(coveredIn('{"payload":{"key":"s1","role":"a"}}')).toEqual(['"s1"']);
    expect(coveredIn('{"payload":["s1",{"role":2}]}')).toEqual(['"s1"', '2']);
    // Each of two is judged by what it is itself.
    expect(coveredIn('{"payload":"s1","payload":{"role":"a"}}')).toEqual(['"s1"']);
    expect(coveredIn('{"payload":{"role":"a"},"payload":null}')).toEqual(['null']);
  });

  it('covers_everything_after_a_mistake', () => {
    expect(coveredOf('{"password": s1"}')).toEqual(['s1"}']);
    expect(coveredOf('{"password": "s1}')).toEqual(['"s1}']);
    expect(coveredOf('{"a": "x, "password": "s1"}')).toEqual(['"x, "', 'password": "s1"}']);
    // The value that the mistake is in is covered from where it starts.
    expect(coveredOf('{"password": "s1\\q", "a": 1}')).toEqual(['"s1\\q", "a": 1}']);
    expect(coveredOf('{"password": "s1", "headers": {"x": ["s2" "s3"]}}')).toEqual(['"s1"', '"s2"', '"s3"]}}']);
    // A text that no colon follows is not known to be a name: a bracket was put before a value.
    expect(coveredOf('{"password": {"s1", "a": 1}}')).toEqual(['"s1", "a": 1}}']);
    expect(coveredOf('{"a": 1, "password": {"s1"')).toEqual(['1', '"s1"']);
  });

  it('covers_every_value_before_a_mistake', () => {
    // A bracket too few or too many puts a secret below another name, and so does a quote.
    expect(coveredOf('{\n  "name": "a",\n  "metadata": {\n  "password": "s1"\n}')).toEqual(['"a"', '"s1"']);
    expect(coveredOf('{"headers":{"x":"s1"},"y":"s2"}}')).toEqual(['"s1"', '"s2"', '}']);
    expect(coveredOf('{"password:":5"}')).toEqual(['5', '"}']);
    expect(coveredOf('{"a": {"b": "s1", "b": [true, {}]}, "a": null, "c": -2,}')).toEqual(['"s1"', 'true', 'null', '-2', ',}']);
    expect(coveredOf('')).toEqual([]);
  });

  it.each([
    ['a list', '\n [{"a": "x", "password": "s1", "b": {"c": [true, null]}}, "s2", []]', ['"x"', '"s1"', 'true', 'null', '"s2"']],
    ['a text', '"s1"', ['"s1"']],
    ['a number', ' 5 ', ['5']],
  ])('covers_every_value_of_what_is_no_object: %s', (_, text, secrets) => {
    expect(coveredOf(text)).toEqual(secrets);
  });
});

describe('placeOf', () => {
  it('counts from one, and counts a sign outside the first plane once', () => {
    expect(placeOf('ab\ncd', 4)).toEqual({ line: 2, column: 2 });
    expect(placeOf('"\u{1f600}" x', 5)).toEqual({ line: 1, column: 5 });
  });
});

describe('formatJson', () => {
  it('lays a text out as JSON.stringify does', () => {
    for (const text of SAMPLES.slice(0, 1).concat('{"a":{},"b":[],"c":[{"d":[1,2]}]}', '[]', ' 5 ')) {
      expect(formatJson(text)).toBe(JSON.stringify(JSON.parse(text), null, 2));
    }
  });

  it('changes nothing but the space between the parts', () => {
    expect(formatJson('{"id":12345678901234567890,"x":1.0,"y":1e2,"z":"\\u0061 b","x":-0}')).toBe(
      '{\n  "id": 12345678901234567890,\n  "x": 1.0,\n  "y": 1e2,\n  "z": "\\u0061 b",\n  "x": -0\n}',
    );
  });
});

describe('newLine', () => {
  it('keeps the indent of the line, and goes in after an opening bracket', () => {
    expect(newLine('  "a": 1,', 9)).toBe('\n  ');
    expect(newLine('  "a": {', 8)).toBe('\n    ');
    expect(newLine('[ ', 2)).toBe('\n  ');
    expect(newLine('    x', 2)).toBe('\n  ');
    expect(newLine('', 0)).toBe('\n');
  });
});

describe('tokensOf', () => {
  it('names the parts of a line and leaves nothing out', () => {
    expect(tokensOf('  "a": [1, true, "b"], x').filter(({ text }) => text.trim() !== '')).toEqual([
      { kind: 'name', text: '"a"' },
      { kind: 'mark', text: ':' },
      { kind: 'mark', text: '[' },
      { kind: 'number', text: '1' },
      { kind: 'mark', text: ',' },
      { kind: 'word', text: 'true' },
      { kind: 'mark', text: ',' },
      { kind: 'text', text: '"b"' },
      { kind: 'mark', text: '],' },
      { kind: 'other', text: 'x' },
    ]);
  });

  it('takes a line that is no JSON', () => {
    for (const line of ['"a": "cut of', '  "verdict": "correct" | "false_positive",', "it's // <b>", '\\"', '']) {
      expect(tokensOf(line).map(({ text }) => text).join('')).toBe(line);
    }
    expect(tokensOf('"cut of')).toEqual([{ kind: 'text', text: '"cut of' }]);
  });
});
