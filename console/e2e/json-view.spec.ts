import { writeFileSync } from 'node:fs';

import { expect, test } from '@playwright/test';
import type { APIResponse, Locator, Page, Response } from '@playwright/test';

import { consoleUrl, seed } from './support/gateway';
import { signIn } from './support/login';
import { openCreate, openRow, openSection, text } from './support/pages';

type Doc = Record<string, unknown>;

/** What a browser makes of `transparent`. */
const CLEAR = 'rgba(0, 0, 0, 0)';
const PHONE = { width: 390, height: 844 };
const DEPLOYMENTS = '/admin/v1/deployments';
const SERVERS = '/admin/v1/mcp-servers';
const AGENTS = '/admin/v1/agents';
const INTEGRATIONS = '/admin/v1/integrations';

const unique = (what: string): string => `e2e-${what}-${crypto.randomUUID()}`;
const newSecret = (): string => `sk-e2e-${crypto.randomUUID()}`;
/** Another secret that looks like `secret` under a cover: with a digit for each digit and a letter for each letter, its
 * lines break where those of `secret` do. */
const twinOf = (secret: string): string =>
  secret
    .replace(/\d/g, (digit) => String((Number(digit) + 1) % 10))
    .replace(/[a-f]/g, (letter) => 'bcdefa'.charAt('abcdef'.indexOf(letter)));

/** `doc` without the members `names`. */
const without = (doc: Doc, ...names: readonly string[]): Doc =>
  Object.fromEntries(Object.entries(doc).filter(([name]) => !names.includes(name)));

/** The text of `key` with its blanks filled in. */
const filled = (key: string, values: Readonly<Record<string, string>>): string =>
  Object.entries(values).reduce((line, [name, value]) => line.replaceAll(`{{${name}}}`, value), text(key));

// ---- The gateway ----

/** What is written for a case goes to the gateway as the page itself sends it: the cookie of the session, and its token. */
async function sent(page: Page, method: 'POST' | 'PUT' | 'PATCH', path: string, data: object, version?: string): Promise<APIResponse> {
  const csrf = (await page.context().cookies()).find((cookie) => cookie.name === 'litellm_csrf')?.value ?? '';
  return page.request.fetch(`${seed().base_url}${path}`, {
    method,
    data,
    headers: {
      'x-csrf-token': csrf,
      ...(method === 'POST' ? { 'idempotency-key': crypto.randomUUID() } : {}),
      ...(version === undefined ? {} : { 'if-match': version }),
    },
  });
}

async function made(page: Page, path: string, data: object): Promise<string> {
  const reply = await sent(page, 'POST', path, data);
  expect(reply.status(), await reply.text()).toBe(201);
  return ((await reply.json()) as { id: string }).id;
}

async function found(page: Page, path: string): Promise<APIResponse> {
  const reply = await page.request.get(`${seed().base_url}${path}`);
  expect(reply.status(), await reply.text()).toBe(200);
  return reply;
}

const read = async <T>(page: Page, path: string): Promise<T> => (await (await found(page, path)).json()) as T;

/** Another client writes to what is read at `path`, whose version is in its `ETag` or, without one, in its document. */
async function changed(page: Page, method: 'PUT' | 'PATCH', path: string, data: object, at = path): Promise<void> {
  const held = await found(page, at);
  const version = held.headers()['etag'] ?? `"${String(((await held.json()) as { version: number }).version)}"`;
  const reply = await sent(page, method, path, data, version);
  expect(reply.ok(), await reply.text()).toBe(true);
}

interface Sent {
  method: string;
  path: string;
  body: unknown;
}

/** Every write the page sends from now on. What a case sends by itself is not among them. */
function writesOf(page: Page): Sent[] {
  const writes: Sent[] = [];
  page.on('request', (request) => {
    const path = new URL(request.url()).pathname;
    if (request.method() === 'GET' || !path.startsWith('/admin/v1/')) return;
    writes.push({ method: request.method(), path, body: request.postDataJSON() as unknown });
  });
  return writes;
}

/** The answer to the next request that creates something at `path`. */
const answerTo = (page: Page, path: string): Promise<Response> =>
  page.waitForResponse((reply) => reply.request().method() === 'POST' && new URL(reply.url()).pathname === path);

/** Keeps what is written to `path` on its way until the function that is returned is called. */
async function heldBack(page: Page, path: string): Promise<() => void> {
  let release = (): void => undefined;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(
    (url) => url.pathname === path,
    async (route) => {
      if (route.request().method() !== 'GET') await held;
      await route.continue();
    },
  );
  return release;
}

// ---- The two views of a form ----

const switchOf = (form: Locator | Page, view: 'form' | 'json'): Locator =>
  form.getByRole('group', { name: text('kit.view'), exact: true }).getByRole('button', { name: text(`kit.${view}`), exact: true });
const editorOf = (form: Locator | Page): Locator =>
  form.getByLabel(text('fields.body'), { exact: true }).or(form.getByLabel(text('kit.document'), { exact: true }));
const revealOf = (form: Locator): Locator => form.getByRole('button', { name: text('kit.showSecrets'), exact: true });
/** What is said of the JSON once the reader tried to go on with it. */
const mistakeIn = (form: Locator): Locator => form.locator('.json-said[role="alert"]');
/** The paths of what the form has no control for. */
const onlyInJson = (form: Locator | Page): Locator => form.locator('.json-only li > code');
const formOf = (place: Locator, action: string): Locator => place.getByRole('form', { name: text(action), exact: true });
const buttonOf = (place: Locator, action: string): Locator => place.getByRole('button', { name: text(action), exact: true });

/** The focus stays on the button that was pressed. */
async function show(form: Locator | Page, view: 'form' | 'json'): Promise<void> {
  await switchOf(form, view).click();
  await isOnShow(form, view);
}

async function isOnShow(form: Locator | Page, view: 'form' | 'json'): Promise<void> {
  await expect(switchOf(form, view)).toHaveAttribute('aria-pressed', 'true');
  await expect(switchOf(form, view)).toBeFocused();
  await expect(editorOf(form)).toHaveCount(view === 'json' ? 1 : 0);
}

const written = async (form: Locator | Page): Promise<Doc> => JSON.parse(await editorOf(form).inputValue()) as Doc;
const laidOut = (doc: Doc): string => JSON.stringify(doc, null, 2);
const write = (form: Locator | Page, doc: Doc): Promise<void> => editorOf(form).fill(laidOut(doc));

/** What the form lists as only in its JSON, in the order of the alphabet. */
const listedIn = async (form: Locator | Page): Promise<string[]> => (await onlyInJson(form).allTextContents()).sort();

/** How the page says `what` of the `part` of `json`: with the line and the column where that starts. */
function saidOf(json: string, part: string, what: string): string {
  const at = json.indexOf(part);
  if (at < 0) throw new Error(`the JSON has no ${part}`);
  const lines = json.slice(0, at).split('\n');
  return filled('json.at', { line: String(lines.length), column: String((lines.at(-1) ?? '').length + 1), what });
}

const mustBe = (path: string, expected: string): string =>
  filled('kit.wrongType', { path, expected: text(`kit.expected.${expected}`) });

/** Writes `doc`, which says something else than the row does at `path`: that is said of the `value` there, by the button
 * that sends and by the one that shows the form. Who counts the requests sees that there was none. */
async function isRefused(form: Locator, action: string, doc: Doc, path: string, value: string): Promise<void> {
  const said = saidOf(laidOut(doc), JSON.stringify(value), mustBe(path, 'fixed'));
  for (const go of [buttonOf(form, action), switchOf(form, 'form')]) {
    // A text that was typed since takes what was said of the last one away.
    await write(form, {});
    await expect(mistakeIn(form)).toHaveCount(0);
    await write(form, doc);
    await go.click();
    await expect(mistakeIn(form)).toHaveText(said);
    await expect(switchOf(form, 'json')).toHaveAttribute('aria-pressed', 'true');
    expect(await editorOf(form).inputValue()).toBe(laidOut(doc));
  }
}

/** Sends the form of a row and waits until it says that it did. */
async function save(form: Locator, action = 'actions.save'): Promise<void> {
  await buttonOf(form, action).click();
  await expect(form.locator('.form-foot').getByRole('status')).toHaveText(text('kit.saved'));
  await expect(form.locator('.form-foot').getByRole('alert')).toHaveCount(0);
}

/** Sends the form of a row that somebody else changed in the meantime. What is written is still there. */
async function conflicts(form: Locator, doc: Doc): Promise<void> {
  await buttonOf(form, 'actions.save').click();
  await expect(form.locator('.form-foot').getByRole('alert')).toContainText(text('shell.conflict'));
  expect(await written(form)).toEqual(doc);
}

// ---- What is drawn ----

interface Piece {
  text: string;
  covered: boolean;
  color: string;
}

/** The text of the JSON as it is drawn, in the pieces that have a color of their own. */
const drawn = (form: Locator): Promise<Piece[]> =>
  form.locator('.json-scroll > pre').evaluate((box) => {
    const pieces: Piece[] = [];
    const walker = document.createTreeWalker(box, NodeFilter.SHOW_TEXT);
    while (walker.nextNode() !== null) {
      const part = walker.currentNode.parentElement;
      if (part === null) continue;
      pieces.push({
        text: walker.currentNode.textContent ?? '',
        covered: part.closest('[data-covered]') !== null,
        color: getComputedStyle(part).color,
      });
    }
    return pieces;
  });

/** Where in the page `secret`, or a part of it long enough to know it by, can be found: but for the box that holds the
 * JSON while it is covered, and for what is drawn under a cover. */
const placesOf = (page: Page, secret: string): Promise<string[]> =>
  page.evaluate(
    (parts) => {
      const places: string[] = [];
      const look = (place: string, held: string) => {
        if (parts.some((part) => held.includes(part))) places.push(place);
      };
      for (const node of document.querySelectorAll('*')) {
        if (node.matches('.json-scroll > textarea.covered') || node.closest('[data-covered]') !== null) continue;
        const tag = node.tagName.toLowerCase();
        for (const { name, value } of node.attributes) look(`${tag}[${name}]`, value);
        if (node instanceof HTMLInputElement || node instanceof HTMLTextAreaElement) look(`${tag}.value`, node.value);
        for (const child of node.childNodes) if (child.nodeType === Node.TEXT_NODE) look(tag, child.textContent ?? '');
      }
      return places;
    },
    [secret, ...secret.split('-').filter((part) => part.length >= 8)],
  );

/** `secret` is in the JSON, and nobody who looks at the page can read it. */
async function isCovered(page: Page, form: Locator, secret: string): Promise<void> {
  await expect(revealOf(form)).toHaveAttribute('aria-pressed', 'false');
  expect(await editorOf(form).inputValue()).toContain(secret);
  await expect(editorOf(form)).toHaveCSS('color', CLEAR);
  expect((await drawn(form)).filter((piece) => piece.text.includes(secret))).toEqual([
    { text: JSON.stringify(secret), covered: true, color: CLEAR },
  ]);
  expect(await placesOf(page, secret)).toEqual([]);
}

/** `secret` is in the JSON and can be read there. */
async function isReadable(page: Page, form: Locator, secret: string): Promise<void> {
  await expect(revealOf(form)).toHaveAttribute('aria-pressed', 'true');
  const [piece, ...rest] = (await drawn(form)).filter((one) => one.text.includes(secret));
  expect(rest).toEqual([]);
  expect(piece).toMatchObject({ text: JSON.stringify(secret), covered: false });
  expect(piece?.color).not.toBe(CLEAR);
  // What looks for the secret in the page finds one that is there.
  expect(await placesOf(page, secret)).not.toEqual([]);
}

/** The form in both themes, for somebody to look at: in `test-results`, in the folder of the case. */
async function pictured(page: Page, name: string): Promise<void> {
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ path: test.info().outputPath(`${name}-${colorScheme}.png`), animations: 'disabled' });
  }
}

/** Writes down where the focus is `when`, for somebody to read beside the pictures. */
async function noteFocus(page: Page, notes: Record<string, string>, when: string): Promise<void> {
  notes[when] = await page.evaluate(() => {
    const at = document.activeElement;
    if (at === null) return 'nothing';
    // What is in a field can be a secret: a field is known by its label.
    const isField = at instanceof HTMLInputElement || at instanceof HTMLTextAreaElement || at instanceof HTMLSelectElement;
    const name = isField ? at.labels?.[0]?.textContent : (at.getAttribute('aria-label') ?? at.textContent?.slice(0, 40));
    return at === document.body ? 'body' : `${at.tagName.toLowerCase()} ${name ?? ''}`;
  });
  writeFileSync(test.info().outputPath('focus.json'), `${JSON.stringify(notes, null, 2)}\n`);
}

/** How a form is laid out: whether the buttons that change its view have the first line for themselves and end where the
 * form does, and in how many columns its fields stand. */
const layoutOf = (form: Locator): Promise<{ first: boolean; right: boolean; whole: boolean; columns: number }> =>
  form.evaluate((node) => {
    const head = node.querySelector(':scope > .form-head');
    const last = head?.lastElementChild;
    if (head === null || last === null || last === undefined) throw new Error('the form has no buttons for its view');
    const box = node.getBoundingClientRect();
    const line = head.getBoundingClientRect();
    const seenOf = (parts: Iterable<Element>) => [...parts].map((part) => part.getBoundingClientRect()).filter(({ height }) => height > 0);
    return {
      first: seenOf([...node.children].filter((child) => child !== head)).every(({ top }) => top >= line.bottom),
      right: Math.abs(last.getBoundingClientRect().right - box.right) <= 1,
      whole: Math.abs(line.width - box.width) <= 1,
      columns: new Set(seenOf(node.querySelectorAll(':scope > div:has(> label)')).map(({ left }) => Math.round(left))).size,
    };
  });

/** Which of the `parts` stand out from what is under them by less than 4.5 to 1. */
const faintAmong = (parts: Locator): Promise<string[]> =>
  parts.evaluateAll((all) => {
    const pen = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
    if (pen === null) throw new Error('there is no canvas to read a color from');
    const lightOf = (colors: readonly string[]): number => {
      for (const color of ['#fff', ...colors]) {
        pen.fillStyle = color;
        pen.fillRect(0, 0, 1, 1);
      }
      const [red = 0, green = 0, blue = 0] = [...pen.getImageData(0, 0, 1, 1).data].map((value) => {
        const share = value / 255;
        return share <= 0.04045 ? share / 12.92 : ((share + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
    };
    return all.flatMap((part) => {
      const under: string[] = [];
      for (let at: Element | null = part; at !== null; at = at.parentElement) under.unshift(getComputedStyle(at).backgroundColor);
      const ground = lightOf(under);
      const ink = lightOf([...under, getComputedStyle(part).color]);
      const ratio = (Math.max(ground, ink) + 0.05) / (Math.min(ground, ink) + 0.05);
      return ratio >= 4.5 ? [] : [`${part.textContent ?? ''}: ${ratio.toFixed(2)}`];
    });
  });

/** Nothing of the form or around it is wider than a phone, and each of its `buttons` is as high as a finger is wide. */
async function fitsAPhone(form: Locator, buttons: Locator, count: number): Promise<void> {
  await expect(buttons).toHaveCount(count);
  const heights = await buttons.evaluateAll((all) => all.map((one) => one.getBoundingClientRect().height));
  expect(Math.min(...heights)).toBeGreaterThanOrEqual(44);
  const wide = await form.evaluate((node) => {
    const panel = node.closest('.side-panel > [role="group"]');
    return [document.documentElement, ...(panel === null ? [] : [panel]), ...node.querySelectorAll('.json-scroll')]
      .filter((part) => part.scrollWidth > part.clientWidth)
      .map((part) => `${part.tagName.toLowerCase()} ${part.className}: ${String(part.scrollWidth)} > ${String(part.clientWidth)}`);
  });
  expect(wide).toEqual([]);
}

// ---- Filling in ----

/** Looks for `typed` in the list that `picker` opens, and chooses the entry that is called `name`. */
async function choose(page: Page, picker: Locator, typed: string, name: string | RegExp = typed): Promise<void> {
  await picker.fill(typed);
  await page.getByRole('listbox').getByRole('option', { name }).click();
}

/** What the list `field` of the form holds, each with the button that drops it. */
const entriesOf = (form: Locator, field: string): Locator =>
  form.getByRole('list', { name: filled('kit.entriesOf', { name: text(field) }), exact: true }).getByRole('listitem');

async function holdsOnly(form: Locator, field: string, name: string): Promise<void> {
  await expect(entriesOf(form, field)).toHaveCount(1);
  await expect(entriesOf(form, field)).toContainText(name);
}

/** What a section shows is of one organization or of one team: that is asked for above it. */
const chooserIn = (section: Locator, field: string): Locator =>
  formOf(section, 'kit.chooser').getByRole('combobox', { name: text(field), exact: true });

/** Half a number in `field`: the form stays on show until it is whole or gone. */
async function keepsHalfANumber(form: Locator, field: Locator): Promise<void> {
  await field.pressSequentially('-');
  await expect.poll(() => hasHalfANumber(field)).toBe(true);
  await switchOf(form, 'json').click();
  await expect(field).toBeFocused();
  await expect(switchOf(form, 'form')).toHaveAttribute('aria-pressed', 'true');
  await expect(editorOf(form)).toHaveCount(0);
  expect(await hasHalfANumber(field)).toBe(true);
}

const hasHalfANumber = (field: Locator): Promise<boolean> => field.evaluate((one: HTMLInputElement) => one.validity.badInput);

/** The groups come first on their page, and what makes one is beside its title: the deployments are the other list. */
async function newDeployment(page: Page, section: Locator): Promise<Locator> {
  const beside = page.locator('.title-actions').getByRole('button', { name: text('actions.create'), exact: true });
  await beside.or(buttonOf(section, 'actions.create')).filter({ visible: true }).last().click();
  return formOf(section.getByRole('group', { name: text('actions.create'), exact: true }), 'actions.create');
}

const chooseProvider = (page: Page, form: Locator): Promise<void> =>
  choose(page, form.getByRole('combobox', { name: 'Provider' }), 'anthropic', /^Anthropic anthropic/);

/** A group, and a model of the provider that was chosen. */
async function chooseModel(page: Page, form: Locator, group: string): Promise<void> {
  await choose(page, form.getByRole('combobox', { name: 'Model group' }), group);
  await form.getByRole('combobox', { name: 'Upstream model' }).fill('claude-haiku-4-5');
  await page.getByRole('listbox').getByRole('option', { name: 'claude-haiku-4-5', exact: true }).click();
}

test('a_deployment_is_finished_in_json_and_sent_whole', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const group = unique('finished');
  const group_id = await made(page, '/admin/v1/model-groups', { name: group });
  const writes = writesOf(page);
  const focus: Record<string, string> = {};
  const fn = 'group_and_deployment_crud_enable_disable';
  await page.goto(consoleUrl('/models-and-endpoints'));
  const section = await openSection(page, 'models-and-endpoints', fn);
  const form = await newDeployment(page, section);

  await chooseProvider(page, form);
  await chooseModel(page, form, group);
  const tags = form.getByLabel(text('fields.tags'), { exact: true });
  await tags.fill('e2e-tag');
  await tags.press('Enter');
  const weight = form.getByLabel(text('fields.weight'), { exact: true });
  await keepsHalfANumber(form, weight);
  await weight.fill('3');
  const choices = ['Model group', 'Provider', 'Upstream model'].map((name) => form.getByRole('combobox', { name }));
  const inFields = () => Promise.all([...choices, weight].map((field) => field.inputValue()));
  const typed = await inFields();
  const more = form.locator('details').filter({ hasText: text('kit.moreParams').split(' ({{n}}')[0] ?? '' });
  await expect(more).not.toHaveAttribute('open');
  expect(await layoutOf(form)).toMatchObject({ first: true, right: true, whole: true });

  await show(form, 'json');
  const fromFields = await written(form);
  expect(fromFields).toMatchObject({
    group_id,
    provider: 'anthropic',
    upstream_model: 'claude-haiku-4-5',
    endpoint: { kind: 'url' },
    tags: ['e2e-tag'],
    weight: 3,
  });
  const params = { provider: { anthropic_version: '2023-06-01' }, webrtc_allowed: true, max_call_seconds: 60 };
  const whole = { ...fromFields, enabled: false, ptu_count: 2, params };
  const only = ['enabled', 'params.max_call_seconds', 'params.webrtc_allowed', 'ptu_count'];
  await write(form, whole);

  // What the form had it still has. What it has a folded control for is unfolded, and what it has none for is listed.
  await show(form, 'form');
  await expect.poll(inFields).toEqual(typed);
  await holdsOnly(form, 'fields.tags', 'e2e-tag');
  await expect(more).toHaveAttribute('open');
  await expect(form.getByLabel(text('fields.param.anthropic_version'), { exact: true })).toHaveValue('2023-06-01');
  await expect.poll(() => listedIn(form)).toEqual(only);
  await buttonOf(form, 'kit.editJson').click();
  await isOnShow(form, 'json');
  expect(await written(form)).toEqual(whole);

  // A weight that is a text is none that the form can show.
  const wrong = { ...whole, weight: 'three' };
  await write(form, wrong);
  await switchOf(form, 'form').click();
  await expect(mistakeIn(form)).toHaveText(saidOf(laidOut(wrong), '"three"', mustBe('weight', 'number')));
  await expect(switchOf(form, 'json')).toHaveAttribute('aria-pressed', 'true');
  expect(await written(form)).toEqual(wrong);
  await write(form, whole);
  await expect(mistakeIn(form)).toHaveCount(0);
  await pictured(page, 'deployment-json');

  expect(writes).toEqual([]);
  const release = await heldBack(page, DEPLOYMENTS);
  await buttonOf(form, 'actions.create').click();
  await expect(buttonOf(form, 'actions.create')).toBeDisabled();
  await noteFocus(page, focus, 'while the deployment is sent');
  release();
  await expect(buttonOf(form, 'actions.create')).toBeEnabled();
  await noteFocus(page, focus, 'once the deployment is there');
  expect(writes).toEqual([{ method: 'POST', path: DEPLOYMENTS, body: whole }]);
  interface Stored extends Doc {
    endpoint: { base_url: string };
  }
  const inGroup = async () => (await read<{ items: Stored[] }>(page, `${DEPLOYMENTS}?group_id=${group_id}`)).items;
  await expect.poll(inGroup).toMatchObject([
    {
      model_group_id: group_id,
      provider: 'anthropic',
      upstream_model: 'claude-haiku-4-5',
      endpoint: { kind: 'url' },
      tags: ['e2e-tag'],
      weight: 3,
      state: 'disabled',
      ptu_count: 2,
      params,
    },
  ]);

  // The gateway writes an address in its own way.
  const addressOf = (one: Doc | undefined) => new URL((one as Stored | undefined)?.endpoint.base_url ?? '').href;
  expect(addressOf((await inGroup())[0])).toBe(addressOf(fromFields));

  // Another one starts with no more than its provider: what its JSON says of a call is there each time it is shown.
  await page.goto(consoleUrl('/models-and-endpoints'));
  const next = await newDeployment(page, await openSection(page, 'models-and-endpoints', fn));
  await chooseProvider(page, next);
  await show(next, 'json');
  await write(next, { ...(await written(next)), params: { max_call_seconds: 60 } });
  await show(next, 'form');
  await expect.poll(() => listedIn(next)).toEqual(['params.max_call_seconds']);
  await show(next, 'json');
  expect((await written(next))['params']).toEqual({ max_call_seconds: 60 });
  await show(next, 'form');

  // The gateway wants to be told that such calls are allowed at all. Half a number that is typed while it says so stays.
  await chooseModel(page, next, group);
  const answer = answerTo(page, DEPLOYMENTS);
  const refuse = await heldBack(page, DEPLOYMENTS);
  await buttonOf(next, 'actions.create').click();
  await expect(buttonOf(next, 'actions.create')).toBeDisabled();
  const later = next.getByLabel(text('fields.weight'), { exact: true });
  await later.pressSequentially('-');
  refuse();
  expect((await answer).status()).toBe(422);
  await expect(next.locator('.form-foot').getByRole('alert')).toBeVisible();
  await expect(later).toBeFocused();
  expect(await hasHalfANumber(later)).toBe(true);
  await expect.poll(() => listedIn(next)).toEqual(['params.max_call_seconds']);
  expect(await inGroup()).toHaveLength(1);
});

test('a_secret_stays_covered_in_json', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const name = unique('sealed');
  const key = newSecret();
  const writes = writesOf(page);
  await page.goto(consoleUrl('/models-and-endpoints'));
  const section = await openSection(page, 'models-and-endpoints', 'credentials_without_payload_readback');
  const form = formOf(await openCreate(section), 'actions.create');
  await form.getByLabel(text('fields.name'), { exact: true }).fill(name);
  await form.getByRole('radio', { name: text('options.kind.api_key'), exact: true }).check();
  await form.getByRole('textbox', { name: text('fields.credential.api_key'), exact: true }).fill(key);
  expect(await layoutOf(form)).toMatchObject({ first: true, right: true, whole: true });

  await show(form, 'json');
  expect(await written(form)).toMatchObject({ kind: 'api_key', name, payload: { api_key: key } });
  await isCovered(page, form, key);
  // Only the secret is: the name can be read.
  const named = (await drawn(form)).filter((piece) => piece.text === JSON.stringify(name));
  expect(named).toMatchObject([{ covered: false }]);
  expect(named[0]?.color).not.toBe(CLEAR);
  await pictured(page, 'credential-json');
  await revealOf(form).click();
  await isReadable(page, form, key);
  await show(form, 'form');
  await show(form, 'json');
  await isCovered(page, form, key);

  // A text that lost a quote is no JSON, and where its secrets are is a guess: every value before that is covered and no
  // name, all that follows is, and no more is said than where it starts to be wrong.
  const doc = { ...without(await written(form), 'name'), name };
  const quoted = JSON.stringify(key);
  for (const [part, start] of [[quoted.slice(1), key], [quoted.slice(0, -1), quoted.slice(0, -1)]] as const) {
    const broken = laidOut(doc).replace(quoted, () => part);
    for (const go of [switchOf(form, 'form'), buttonOf(form, 'actions.create')]) {
      await write(form, {});
      await expect(mistakeIn(form)).toHaveCount(0);
      await editorOf(form).fill(broken);
      await go.click();
      await expect(mistakeIn(form)).toHaveText(saidOf(broken, start, text('json.hidden')));
      await expect(switchOf(form, 'json')).toHaveAttribute('aria-pressed', 'true');
    }
    const from = broken.indexOf(start);
    let end = 0;
    const pieces = (await drawn(form)).map((piece) => ({ ...piece, end: (end += piece.text.length) }));
    expect(end).toBe(broken.length);
    // Brackets, commas and colons are always seen.
    const says = pieces.filter((piece) => !/^[\s{}[\],:]*$/.test(piece.text));
    const before = says.filter((piece) => piece.end <= from).map(({ text: part, covered }) => ({ text: part, covered }));
    const texts = [...broken.slice(0, from).matchAll(/("[^"]*")(\s*:)?/g)];
    expect(before).toEqual(texts.map(([, part, colon]) => ({ text: part, covered: colon === undefined })));
    expect(before).toContainEqual({ text: '"payload"', covered: false });
    expect(before).toContainEqual({ text: '"api_key"', covered: true });
    expect(says.filter((piece) => piece.end > from && !piece.covered)).toEqual([]);
    expect(says.filter((piece) => piece.covered !== (piece.color === CLEAR))).toEqual([]);
    expect(await placesOf(page, key)).toEqual([]);
  }
  expect(writes).toEqual([]);

  // Whatever is selected, and whoever chooses the colors: with another secret of its shape in it the box looks the same,
  // until the secrets are shown.
  const selections = {
    page: () => page.evaluate(() => window.getSelection()?.selectAllChildren(document.body)),
    box: () => editorOf(form).selectText(),
  };
  const lookOf = async (secret: string, select: () => Promise<void>, picture: string, lay: (asked: Doc) => string) => {
    await editorOf(form).fill(lay({ ...doc, payload: { api_key: secret } }));
    await select();
    return form.locator('.json-scroll').screenshot({ animations: 'disabled', path: test.info().outputPath(`${picture}.png`) });
  };
  /** Whether two secrets look alike. That one of them looks like itself is made sure of first. */
  const lookAlike = async (select: () => Promise<void>, picture: string, lay = laidOut) => {
    const look = await lookOf(key, select, picture, lay);
    expect(look.equals(await lookOf(key, select, `${picture}-again`, lay)), `${picture}: one secret looks the same twice`).toBe(true);
    return look.equals(await lookOf(twinOf(key), select, `${picture}-twin`, lay));
  };
  for (const forcedColors of ['none', 'active'] as const) {
    await page.emulateMedia({ forcedColors });
    await expect(editorOf(form)).toHaveCSS('-webkit-text-security', forcedColors === 'active' ? 'disc' : 'none');
    for (const shown of [false, true]) {
      for (const [where, select] of Object.entries(selections)) {
        const picture = `credential-${shown ? 'shown' : 'covered'}-selected-in-${where}-colors-${forcedColors}`;
        expect(await lookAlike(select, picture), `${picture}: two secrets look alike`).toBe(!shown);
      }
      await revealOf(form).click();
      await expect(revealOf(form)).toHaveAttribute('aria-pressed', String(!shown));
    }
  }
  await page.emulateMedia({ forcedColors: 'none' });

  // A list of such requests is none, and no path in it says what is a secret: every value is covered and no name.
  const inList = (asked: Doc): string => JSON.stringify([asked], null, 2);
  // The box marks the first line only once nothing was typed for a while, and then from one list to the next: a picture
  // that is taken before that differs from one that is taken after, whatever the secret.
  await editorOf(form).fill(inList(doc));
  await expect(form.locator('.json-scroll .json-line').first()).toHaveAttribute('data-tone', 'warning');
  for (const shown of [false, true]) {
    const picture = `credential-${shown ? 'shown' : 'covered'}-in-a-list`;
    expect(await lookAlike(selections.box, picture, inList), `${picture}: two secrets look alike`).toBe(!shown);
    await editorOf(form).fill(inList(doc));
    const says = (await drawn(form)).filter((piece) => !/^[\s{}[\],:]*$/.test(piece.text)).map(({ text: part, covered }) => ({ text: part, covered }));
    expect(says).toContainEqual({ text: '"payload"', covered: false });
    expect(says).toContainEqual({ text: quoted, covered: !shown });
    expect(says).toContainEqual({ text: JSON.stringify(name), covered: !shown });
    if (!shown) expect(await placesOf(page, key)).toEqual([]);
    await revealOf(form).click();
    await expect(revealOf(form)).toHaveAttribute('aria-pressed', String(!shown));
  }

  await write(form, doc);
  await revealOf(form).click();
  await isReadable(page, form, key);
  await buttonOf(form, 'actions.create').click();
  await expect(section.getByRole('cell').getByText(name, { exact: true })).toBeVisible();
  expect(writes).toEqual([{ method: 'POST', path: '/admin/v1/credentials', body: doc }]);
  // The form starts again, in the view that it was sent from: nothing of the secret is in its box either.
  await expect(switchOf(form, 'json')).toHaveAttribute('aria-pressed', 'true');
  await expect(editorOf(form)).toHaveValue('{}');
  await expect(revealOf(form)).toHaveAttribute('aria-pressed', 'false');
  expect(await placesOf(page, key)).toEqual([]);
  const stored = await (await found(page, '/admin/v1/credentials')).text();
  expect(stored).toContain(name);
  expect(stored).not.toContain(key);

  // Half of a pair would be lost with the form: it stays there, and says which half is missing.
  await show(form, 'form');
  await form.getByRole('radio', { name: text('options.kind.integration_secret'), exact: true }).check();
  await form.getByLabel(text('fields.secret_name'), { exact: true }).fill('E2E_TOKEN');
  await switchOf(form, 'json').click();
  const value = form.getByLabel(text('fields.secret_value'), { exact: true });
  await expect(value).toBeFocused();
  await expect(switchOf(form, 'form')).toHaveAttribute('aria-pressed', 'true');
  expect(await value.evaluate((field: HTMLInputElement) => field.validationMessage)).toBe(text('kit.wholeSecret'));
  await pictured(page, 'half-a-pair');
  expect(writes).toHaveLength(1);
});

test('what_belongs_to_the_row_cannot_be_rewritten', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const [ours, theirs] = [unique('ours'), unique('theirs')];
  const org_id = await made(page, '/admin/v1/organizations', { name: ours });
  const elsewhere = await made(page, '/admin/v1/organizations', { name: theirs });
  const team = unique('team');
  const team_id = await made(page, '/admin/v1/teams', { org_id, name: team });
  const detector = '/admin/v1/alert-detectors/budget_alerts';
  const settled = await sent(page, 'PATCH', detector, { org_id, settings: { thresholds_pct: [50, 80] } });
  expect(settled.ok(), await settled.text()).toBe(true);
  const writes = writesOf(page);

  // An invitation is to the organization that was chosen above the list.
  const from = new Date(Date.now() - 60_000).toISOString();
  await page.goto(consoleUrl('/users'));
  const invitations = await openSection(page, 'users', 'invite_and_resend');
  await choose(page, chooserIn(invitations, 'fields.org_id'), ours);
  const invite = formOf(await openCreate(invitations), 'actions.create');
  await show(invite, 'json');
  const guest = { email: `${unique('guest')}@example.com`, role: 'member', team_id };
  await isRefused(invite, 'actions.create', { ...guest, org_id: elsewhere }, 'org_id', elsewhere);
  expect(writes).toEqual([]);
  await write(invite, guest);
  const invited = answerTo(page, '/admin/v1/invitations');
  await buttonOf(invite, 'actions.create').click();
  // The gateway of the cases has nothing to send a mail with: it takes the invitation, and takes it back when the mail
  // cannot go out. What it did is in its audit log, under the organization that it was for.
  expect((await invited).status()).toBe(503);
  expect(writes).toEqual([{ method: 'POST', path: '/admin/v1/invitations', body: { ...guest, org_id } }]);
  const inLog = async (org: string) => {
    const to = new Date(Date.now() + 60_000).toISOString();
    const query = new URLSearchParams({ org_id: org, target_kind: 'invitation', from, to });
    const { items } = await read<{ items: { action: string }[] }>(page, `/admin/v1/audit-logs?${query.toString()}`);
    return items.map(({ action }) => action).sort();
  };
  await expect.poll(() => inLog(org_id)).toEqual(['invitation.create', 'invitation.undelivered']);
  expect(await inLog(elsewhere)).toEqual([]);

  // What a detector looks for is set for the organization of its row.
  writes.length = 0;
  await page.goto(consoleUrl('/logging-and-alerts'));
  const detectors = await openSection(page, 'logging-and-alerts', 'alert_settings_thresholds_dedup_silence');
  const thresholds = formOf(await openRow(detectors, org_id), 'actions.save');
  await show(thresholds, 'json');
  expect(await written(thresholds)).toMatchObject({ settings: { thresholds_pct: [50, 80] } });
  const settings = { thresholds_pct: [60, 90] };
  await isRefused(thresholds, 'actions.save', { settings, org_id: elsewhere }, 'org_id', elsewhere);
  expect(writes).toEqual([]);
  await write(thresholds, { settings });
  await save(thresholds);
  expect(writes).toEqual([{ method: 'PATCH', path: detector, body: { settings, org_id } }]);
  const { data } = await read<{ data: { detector: string; org_id: string | null; settings: unknown }[] }>(
    page,
    '/admin/v1/alert-detectors',
  );
  expect(data.filter((one) => one.org_id === org_id)).toMatchObject([{ detector: 'budget_alerts', settings }]);
  expect(data.filter((one) => one.org_id === elsewhere)).toEqual([]);

  // Somebody the gateway does not know yet is added to a team by their email, which JSON can say too.
  writes.length = 0;
  await page.goto(consoleUrl('/teams'));
  const members = await openSection(page, 'teams', 'members_incl_bulk');
  await choose(page, chooserIn(members, 'fields.team_id'), team);
  const add = formOf(await openCreate(members), 'actions.create');
  await show(add, 'json');
  const email = `${unique('member')}@example.com`;
  await write(add, { user_id: email, role: 'member' });
  const path = `/admin/v1/teams/${team_id}/members`;
  const added = answerTo(page, path);
  await buttonOf(add, 'actions.create').click();
  expect((await added).status()).toBe(201);
  const { items: users } = await read<{ items: { id: string; email: string }[] }>(page, `/admin/v1/users?q=${encodeURIComponent(email)}`);
  expect(users).toMatchObject([{ email }]);
  const user_id = users[0]?.id;
  expect(writes).toEqual([
    { method: 'POST', path: '/admin/v1/users', body: { email } },
    { method: 'POST', path, body: { user_id, role: 'member' } },
  ]);
  const { items } = await read<{ items: Doc[] }>(page, path);
  expect(items).toMatchObject([{ user_id, team_id, role: 'member' }]);
});

test('a_team_is_edited_in_json', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const org_id = await made(page, '/admin/v1/organizations', { name: unique('org') });
  const [first, second, third, mine, theirs] = ['first', 'second', 'third', 'mine', 'theirs'].map(unique);
  const team = await made(page, '/admin/v1/teams', { org_id, name: first });
  const path = `/admin/v1/teams/${team}`;
  const held = { policies: ['e2e-policy'], allowed_tags: ['e2e-tag'] };
  await changed(page, 'PATCH', path, held);
  const writes = writesOf(page);
  await page.goto(consoleUrl('/teams'));
  const details = await openRow(await openSection(page, 'teams', 'crud'), team);
  const form = formOf(details, 'actions.save');
  const limits = formOf(details, 'actions.replace_limit_policy');
  await show(form, 'json');
  // Each form of a row has a view of its own.
  await expect(switchOf(limits, 'form')).toHaveAttribute('aria-pressed', 'true');
  await expect(editorOf(limits)).toHaveCount(0);
  const doc = await written(form);
  expect(doc).toMatchObject({ name: first, ...held });
  await pictured(page, 'team-json');

  // What is not written stays as it is, and only what is new is sent.
  await write(form, { ...without(doc, 'policies'), name: second });
  await save(form);
  expect(writes).toEqual([{ method: 'PATCH', path, body: { name: second } }]);
  expect(await read(page, path)).toMatchObject({ name: second, ...held });

  // The same form can save again at once.
  await expect.poll(() => written(form)).toMatchObject({ name: second, ...held });
  await write(form, { ...(await written(form)), name: third });
  await save(form);
  expect(writes.slice(1)).toEqual([{ method: 'PATCH', path, body: { name: third } }]);
  expect(await read(page, path)).toMatchObject({ name: third, ...held });

  // What somebody else saved meanwhile is not written over: it is shown when the reader asks for it.
  await expect.poll(() => written(form)).toMatchObject({ name: third });
  const meant = { ...(await written(form)), name: mine };
  await write(form, meant);
  await changed(page, 'PATCH', path, { name: theirs, allowed_tags: ['e2e-other'] });
  await conflicts(form, meant);
  expect(await read(page, path)).toMatchObject({ name: theirs, allowed_tags: ['e2e-other'] });
  await buttonOf(form, 'kit.loadLatest').click();
  await expect.poll(() => written(form)).toMatchObject({ name: theirs, allowed_tags: ['e2e-other'] });
  await expect(form.locator('.form-foot').getByRole('alert')).toHaveCount(0);
  await write(form, { ...(await written(form)), name: mine });
  await save(form);
  expect(await read(page, path)).toMatchObject({ name: mine, policies: held.policies, allowed_tags: ['e2e-other'] });
});

test('the_limits_of_a_team_are_taken_away_in_json', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const org_id = await made(page, '/admin/v1/organizations', { name: unique('org') });
  const team_id = await made(page, '/admin/v1/teams', { org_id, name: unique('limited') });
  const { user_id } = await read<{ user_id: string }>(page, '/admin/v1/me');
  await made(page, `/admin/v1/teams/${team_id}/members`, { user_id, role: 'member' });
  const path = `/admin/v1/teams/${team_id}/limit-policy`;
  const budget = (hard_limit: string) => ({ budget: { hard_limit, soft_limit: null, period: 'month' } });
  await changed(page, 'PUT', path, { policy: budget('50') }, `/admin/v1/teams/${team_id}`);
  // The gateway does not return the limits of a team. What it makes of them shows in the keys it lets the team have.
  const newKey = async () => {
    const key = { name: unique('key'), scopes: ['inference'], team_id, limit_policy: budget('60') };
    return (await sent(page, 'POST', '/admin/v1/keys', key)).status();
  };
  expect(await newKey()).toBe(422);

  const writes = writesOf(page);
  await page.goto(consoleUrl('/teams'));
  const details = await openRow(await openSection(page, 'teams', 'crud'), team_id);
  const form = formOf(details, 'actions.replace_limit_policy');
  const none = form.getByRole('checkbox', { name: text('limits.removeAll'), exact: true });
  await none.check();
  await show(form, 'json');
  expect(await editorOf(form).inputValue()).toBe(laidOut({ policy: null }));
  await editorOf(form).fill('{ "policy":\n\n      null }\n');
  await show(form, 'form');
  await expect(none).toBeChecked();
  await expect(onlyInJson(form)).toHaveCount(0);
  expect(writes).toEqual([]);

  await save(form, 'actions.replace_limit_policy');
  expect(writes).toEqual([{ method: 'PUT', path, body: { policy: null } }]);
  expect(await newKey()).toBe(201);
});

test('an_mcp_server_is_edited_in_json', async ({ page }) => {
  test.setTimeout(180_000);
  await signIn(page, seed().admin);
  const at = (version: string) => `https://mcp.example.com/${version}`;
  const newName = () => `e2e_${crypto.randomUUID().replaceAll('-', '_')}`;
  const credential_id = await made(page, '/admin/v1/credentials', {
    kind: 'api_key',
    name: unique('upstream'),
    payload: { api_key: newSecret() },
  });
  const variables_credential_id = await made(page, '/admin/v1/credentials', {
    kind: 'integration_secret',
    name: unique('variables'),
    allowed_origins: ['https://mcp.example.com'],
    payload: { values: { E2E_REGION: newSecret() } },
  });
  const base = {
    name: newName(),
    transport: 'http',
    url: at('v1'),
    auth: { kind: 'static', scheme: 'bearer', header_name: null },
    default_cost_per_query: '0.01',
  };
  const static_headers = { 'x-tenant': 'acme' };
  const server = await made(page, SERVERS, { ...base, static_headers, credential_id, variables_credential_id });
  const path = `${SERVERS}/${server}`;
  await changed(page, 'PUT', path, { ...base, static_headers, settings: { timeout_ms: 45_000, rpm: 120 } });
  const before = await read<Doc>(page, path);
  expect(before).toMatchObject({ credential_id, variables_credential_id, timeout_ms: 45_000, rpm: 120, static_header_names: ['x-tenant'] });
  expect(Number(before['default_cost_per_query'])).toBe(0.01);
  // All that the page is to leave alone.
  const kept = without(before, 'url', 'static_header_names', 'version');

  const client = await made(page, SERVERS, {
    name: newName(),
    transport: 'http',
    url: at('client'),
    auth: {
      kind: 'oauth2_client_credentials',
      token_url: 'https://idp.example.com/token',
      scopes: [],
      audience: null,
      resource: null,
      token_endpoint_auth: 'none',
    },
    oauth_client: { client_id: 'e2e-client' },
    default_cost_per_query: '0',
  });

  const writes = writesOf(page);
  const fn = 'server_crud_import_discover_openapi';
  await page.goto(consoleUrl('/mcp-servers'));
  const form = formOf(await openRow(await openSection(page, 'mcp-servers', fn), server), 'actions.save');
  await show(form, 'json');
  const doc = await written(form);
  expect(doc).toMatchObject({ name: base.name, transport: 'http', url: base.url, auth: base.auth });
  // What the gateway keeps to itself or keeps by itself is not in it: the page says so beside it.
  for (const name of ['static_headers', 'credential_id', 'variables_credential_id', 'oauth_client', 'settings']) {
    expect(doc).not.toHaveProperty(name);
  }
  const aboutHeaders = form.locator('.json-view .hint').filter({ hasText: 'x-tenant' });
  await expect(aboutHeaders).toHaveCount(1);

  await isRefused(form, 'actions.save', { ...doc, transport: 'sse' }, 'transport', 'sse');

  // None written down is not the same as nothing written: the first takes the credential away.
  await write(form, { ...doc, credential_id: null });
  await show(form, 'form');
  await expect.poll(() => listedIn(form)).toEqual(['credential_id']);
  await buttonOf(form, 'kit.editJson').click();
  await isOnShow(form, 'json');
  expect(await written(form)).toEqual({ ...doc, credential_id: null });

  // The gateway does not return the headers, and a server that is saved without them loses them: that is asked first.
  const next = { ...without(doc, 'default_cost_per_query'), url: at('v2') };
  await write(form, next);
  const dialog = page.getByRole('dialog', { name: text('actions.save'), exact: true });
  await buttonOf(form, 'actions.save').click();
  await expect(dialog).toContainText(filled('kit.confirmClear', { names: 'x-tenant' }));
  await buttonOf(dialog, 'dialog.cancel').click();
  await expect(dialog).toBeHidden();
  expect(await written(form)).toEqual(next);
  expect(writes).toEqual([]);
  expect(await read(page, path)).toEqual(before);
  await buttonOf(form, 'actions.save').click();
  await buttonOf(dialog, 'dialog.confirm').click();
  await expect(form.locator('.form-foot').getByRole('status')).toHaveText(text('kit.saved'));
  expect(writes).toEqual([{ method: 'PUT', path, body: next }]);
  const after = await read<Doc>(page, path);
  expect(after).toMatchObject({ url: next.url, static_header_names: [] });
  expect(without(after, 'url', 'static_header_names', 'version')).toEqual(kept);

  // The version is in the document here: the next save goes out at the one that the last made.
  await expect(aboutHeaders).toHaveCount(0);
  await expect.poll(() => written(form)).toMatchObject({ url: next.url });
  await write(form, { ...(await written(form)), url: at('v3') });
  await save(form);
  expect(await read(page, path)).toMatchObject({ ...kept, url: at('v3') });

  await expect.poll(() => written(form)).toMatchObject({ url: at('v3') });
  const meant = { ...(await written(form)), url: at('mine') };
  await write(form, meant);
  await changed(page, 'PUT', path, { ...base, url: at('theirs') });
  await conflicts(form, meant);
  expect(await read(page, path)).toMatchObject({ ...kept, url: at('theirs') });
  await buttonOf(form, 'kit.loadLatest').click();
  await expect.poll(() => written(form)).toMatchObject({ url: at('theirs') });
  await expect(form.locator('.form-foot').getByRole('alert')).toHaveCount(0);

  // A server with a client of its own keeps that too.
  const clientPath = `${SERVERS}/${client}`;
  const linked = await read<Doc>(page, clientPath);
  expect(linked['linked_client_id']).toEqual(expect.any(String));
  await page.goto(consoleUrl('/mcp-servers'));
  const itsForm = formOf(await openRow(await openSection(page, 'mcp-servers', fn), client), 'actions.save');
  await show(itsForm, 'json');
  const itsDoc = await written(itsForm);
  expect(itsDoc).not.toHaveProperty('oauth_client');
  await write(itsForm, { ...itsDoc, url: at('client-2') });
  await save(itsForm);
  const relinked = await read<Doc>(page, clientPath);
  expect(relinked['url']).toBe(at('client-2'));
  expect(without(relinked, 'url', 'version')).toEqual(without(linked, 'url', 'version'));

  // JSON gets more room than a form of one field.
  const tools = formOf(await openSection(page, 'mcp-servers', 'tool_test_list_call'), 'actions.test_list_tools');
  await expect(tools).toHaveCSS('max-width', '512px');
  const narrow = (await tools.boundingBox())?.width ?? NaN;
  await show(tools, 'json');
  await expect(tools).toHaveCSS('max-width', '768px');
  expect((await tools.boundingBox())?.width).toBeGreaterThan(narrow);
});

test('the_members_of_an_access_group_change_one_kind_at_a_time', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const [nameA, nameB] = [unique('group-a'), unique('group-b')];
  const a = await made(page, '/admin/v1/model-groups', { name: nameA });
  const b = await made(page, '/admin/v1/model-groups', { name: nameB });
  const serverName = `e2e_${crypto.randomUUID().replaceAll('-', '_')}`;
  const server = await made(page, SERVERS, {
    name: serverName,
    transport: 'http',
    url: 'https://mcp.example.com/mcp',
    auth: { kind: 'none' },
    default_cost_per_query: '0',
  });
  const plugin = await made(page, '/admin/v1/claude-code-plugins', {
    name: unique('plugin'),
    manifest: { source: { source: 'github', repo: 'example/plugin' } },
  });
  const group = await made(page, '/admin/v1/access-groups', { name: unique('access') });
  const path = `/admin/v1/access-groups/${group}`;
  const beside = { mcp_server_ids: [server], claude_code_plugin_ids: [plugin] };
  await changed(page, 'PUT', `${path}/members`, { model_group_ids: [a], ...beside }, path);

  const writes = writesOf(page);
  await page.goto(consoleUrl('/access-groups'));
  const details = await openRow(await openSection(page, 'access-groups', 'crud'), group);
  const form = formOf(details, 'actions.set_members');
  await holdsOnly(form, 'fields.model_group_ids', nameA);
  await holdsOnly(form, 'fields.mcp_server_ids', serverName);
  // What is typed in the other form of the row is there to the end.
  const about = formOf(details, 'actions.save').getByLabel(text('fields.description'), { exact: true });
  await about.fill('typed and not saved');

  // One model group for another, in the fields: the other kinds are what they were.
  await form.getByRole('button', { name: filled('kit.removeEntry', { name: nameA }), exact: true }).click();
  const picker = form.getByRole('combobox', { name: text('fields.model_group_ids'), exact: true });
  await choose(page, picker, nameB);
  // The list stays open for the next one.
  await picker.press('Escape');
  await holdsOnly(form, 'fields.model_group_ids', nameB);
  await save(form, 'actions.set_members');
  expect(writes).toEqual([{ method: 'PUT', path: `${path}/members`, body: { model_group_ids: [b], mcp_server_ids: [server] } }]);
  expect(await read(page, path)).toMatchObject({ model_group_ids: [b], ...beside });

  // The same in JSON that says nothing of the servers.
  writes.length = 0;
  await show(form, 'json');
  await expect(switchOf(formOf(details, 'actions.save'), 'form')).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => written(form)).toEqual({ model_group_ids: [b], mcp_server_ids: [server] });
  await write(form, { model_group_ids: [a] });
  await save(form, 'actions.set_members');
  expect(writes).toEqual([{ method: 'PUT', path: `${path}/members`, body: { model_group_ids: [a] } }]);
  expect(await read(page, path)).toMatchObject({ model_group_ids: [a], ...beside });

  // And once more by way of the form, which shows that the servers stay.
  writes.length = 0;
  await expect.poll(() => written(form)).toEqual({ model_group_ids: [a], mcp_server_ids: [server] });
  await write(form, { model_group_ids: [b] });
  await show(form, 'form');
  await holdsOnly(form, 'fields.model_group_ids', nameB);
  await holdsOnly(form, 'fields.mcp_server_ids', serverName);
  await save(form, 'actions.set_members');
  expect(writes).toEqual([{ method: 'PUT', path: `${path}/members`, body: { model_group_ids: [b], mcp_server_ids: [server] } }]);
  expect(await read(page, path)).toMatchObject({ model_group_ids: [b], ...beside });
  await expect(about).toHaveValue('typed and not saved');
});

test('the_json_view_fits_a_phone', async ({ page }) => {
  test.setTimeout(120_000);
  await signIn(page, seed().admin);
  const org_id = await made(page, '/admin/v1/organizations', { name: unique('org') });
  const team = await made(page, '/admin/v1/teams', { org_id, name: unique('phone') });
  const writes = writesOf(page);
  await page.setViewportSize(PHONE);
  /** A section that the address names: a narrow window has no directory of links. */
  const sectionAt = async (path: string, id: string, fn: string) => {
    await page.goto(consoleUrl(`${path}?section=${fn}`));
    return page.getByRole('region', { name: text(`pages.${id}.${fn}`), exact: true });
  };
  const viewsOf = (form: Locator) => form.locator('.form-head button');
  const buttonsOf = (form: Locator) => viewsOf(form).or(form.locator('.json-view .json-bar > button'));
  // A panel covers the whole window, and its section cannot be found by its role while that is so.
  const panel = page.locator('.side-panel');

  await newDeployment(page, await sectionAt('/models-and-endpoints', 'models-and-endpoints', 'group_and_deployment_crud_enable_disable'));
  const deployment = formOf(panel, 'actions.create');
  await fitsAPhone(deployment, viewsOf(deployment), 2);
  await show(deployment, 'json');
  await fitsAPhone(deployment, buttonsOf(deployment), 3);
  await pictured(page, 'phone-deployment-json');

  // A deployment holds no secret: what stands beside one is looked at in a credential.
  await openCreate(await sectionAt('/models-and-endpoints', 'models-and-endpoints', 'credentials_without_payload_readback'));
  const credential = formOf(panel, 'actions.create');
  await credential.getByLabel(text('fields.name'), { exact: true }).fill(unique('phone'));
  await credential.getByRole('radio', { name: text('options.kind.api_key'), exact: true }).check();
  const key = newSecret();
  await credential.getByRole('textbox', { name: text('fields.credential.api_key'), exact: true }).fill(key);
  await show(credential, 'json');
  await fitsAPhone(credential, buttonsOf(credential), 4);
  const scroll = credential.locator('.json-scroll > pre');
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme });
    for (const parts of [
      credential.locator('.json-view > label'),
      credential.locator('.json-bar > button'),
      viewsOf(credential),
      scroll.locator('[data-kind]:not([data-covered])'),
    ]) {
      await expect(parts).not.toHaveCount(0);
      await expect.poll(() => faintAmong(parts)).toEqual([]);
    }
    await isCovered(page, credential, key);
  }
  await pictured(page, 'phone-credential-json');

  // A row with more than one form: each has its JSON, and the panel is no wider for it.
  await openRow(await sectionAt('/teams', 'teams', 'crud'), team);
  for (const action of ['actions.save', 'actions.replace_limit_policy']) {
    const form = formOf(panel, action);
    await show(form, 'json');
    await fitsAPhone(form, buttonsOf(form), 3);
    await expect(form.locator('p.hint')).not.toHaveCount(0);
    await expect.poll(() => faintAmong(form.locator('p.hint'))).toEqual([]);
  }
  await fitsAPhone(formOf(panel, 'actions.save'), buttonsOf(formOf(panel, 'actions.save')), 3);
  await pictured(page, 'phone-team-json');

  // The page that makes a key has its buttons beside its title. It asks before what is written is lost, so it comes last.
  await page.goto(consoleUrl('/api-keys?new=1'));
  const newKey = page.getByRole('form', { name: text('create_key.title'), exact: true });
  await expect(newKey).toBeVisible();
  const views = page.locator('.title-actions .segments > button');
  await show(page, 'json');
  await fitsAPhone(newKey, views, 2);
  await write(page, { ...(await written(page)), enforced_params: ['user'] });
  await show(page, 'form');
  await expect.poll(() => listedIn(page)).toEqual(['enforced_params']);
  await fitsAPhone(newKey, views.or(newKey.locator('.json-only > button')), 3);
  await newKey.locator('.json-only').scrollIntoViewIfNeeded();
  await pictured(page, 'phone-key-only-in-json');
  await page.setViewportSize({ width: 1280, height: 900 });
  await newKey.locator('.json-only').scrollIntoViewIfNeeded();
  await pictured(page, 'key-only-in-json');
  expect(writes).toEqual([]);
});

test('a_destination_and_an_agent_are_made_in_json', async ({ page }) => {
  test.setTimeout(180_000);
  await signIn(page, seed().admin);
  const org = unique('org');
  const org_id = await made(page, '/admin/v1/organizations', { name: org });
  const writes = writesOf(page);
  const focus: Record<string, string> = {};

  // A destination: what its kind is set up with is in the form, what it is told of is not.
  await page.goto(consoleUrl('/logging-and-alerts'));
  const destination = formOf(await openSection(page, 'logging-and-alerts', 'callback_instances_crud_and_test'), 'actions.create');
  const name = unique('destination');
  await destination.getByLabel(text('fields.kind'), { exact: true }).selectOption('langsmith');
  await destination.getByLabel(text('fields.name'), { exact: true }).fill(name);
  await destination.getByLabel(text('fields.scope_type'), { exact: true }).selectOption('org');
  await choose(page, destination.getByRole('combobox', { name: text('objects.org'), exact: true }), org);
  await destination.getByLabel('endpoint', { exact: true }).fill('https://langsmith.example.com');
  await destination.getByLabel('project', { exact: true }).fill('e2e');
  const rate = destination.getByLabel('sampling_rate', { exact: true });
  await keepsHalfANumber(destination, rate);
  await rate.fill('0.5');
  const { columns, ...head } = await layoutOf(destination);
  expect(head).toEqual({ first: true, right: true, whole: true });
  expect(columns).toBeGreaterThan(1);

  await show(destination, 'json');
  const config = { endpoint: 'https://langsmith.example.com', project: 'e2e', sampling_rate: 0.5 };
  expect(await written(destination)).toEqual({ scope: { type: 'org', org_id }, kind: 'langsmith', name, config });
  const whole = { ...(await written(destination)), event_kinds: ['usage_failed'], content: 'redacted' };
  await write(destination, whole);
  await show(destination, 'form');
  await expect.poll(() => listedIn(destination)).toEqual(['content', 'event_kinds']);
  await buttonOf(destination, 'kit.editJson').click();
  await isOnShow(destination, 'json');
  expect(await written(destination)).toEqual(whole);
  expect(writes).toEqual([]);

  const destinationMade = answerTo(page, INTEGRATIONS);
  const release = await heldBack(page, INTEGRATIONS);
  await buttonOf(destination, 'actions.create').click();
  await expect(buttonOf(destination, 'actions.create')).toBeDisabled();
  await noteFocus(page, focus, 'while the destination is sent');
  release();
  const destinationReply = await destinationMade;
  expect(destinationReply.status()).toBe(201);
  await expect(destination.getByRole('status')).toHaveText(text('kit.created'));
  await noteFocus(page, focus, 'once the destination is there');
  expect(writes).toEqual([{ method: 'POST', path: INTEGRATIONS, body: whole }]);
  const { id } = (await destinationReply.json()) as { id: string };
  expect(await read(page, `${INTEGRATIONS}/${id}`)).toMatchObject(whole);

  // An agent is of a team, and runs on a model that the team may use.
  const group = unique('agents-model');
  const model_group_id = await made(page, '/admin/v1/model-groups', { name: group, owner_org_id: org_id });
  const team = unique('agents-team');
  const team_id = await made(page, '/admin/v1/teams', { org_id, name: team });
  const { user_id } = await read<{ user_id: string }>(page, '/admin/v1/me');
  await made(page, `/admin/v1/teams/${team_id}/members`, { user_id, role: 'member' });
  const keyReply = await sent(page, 'POST', '/admin/v1/me/playground-keys', { team_id });
  expect(keyReply.status(), await keyReply.text()).toBe(201);
  const { secret: teamKey } = (await keyReply.json()) as { secret: string };
  await expect
    .poll(async () => {
      const reply = await page.request.get(`${seed().base_url}/v1/models`, { headers: { authorization: `Bearer ${teamKey}` } });
      return reply.ok() ? ((await reply.json()) as { data: { id: string }[] }).data.map((model) => model.id) : [];
    })
    .toContain(group);
  // The page makes itself a key for the team that is chosen: what it writes of agents is looked at by itself.
  const ofAgents = () => writes.filter((one) => one.path === AGENTS);
  const openBuilder = async () => {
    await page.goto(consoleUrl('/playground'));
    const picker = page.getByRole('combobox', { name: text('fields.team_id'), exact: true });
    const chosen = page.getByRole('button', { name: /^Team: / });
    await expect(picker.or(chosen).first()).toBeVisible();
    if (await chosen.isVisible()) await chosen.click();
    await choose(page, picker, team);
    const form = formOf(page.getByRole('group', { name: text('pages.playground.agent_builder'), exact: true }), 'actions.save');
    // The page is made anew for the team, and with it the form: the one that stays has the model of the team.
    await expect(form.getByLabel(text('fields.model'), { exact: true }).locator('option', { hasText: group })).toHaveCount(1);
    return form;
  };
  const readAgent = async (reply: Response) => {
    expect(reply.status(), await reply.text()).toBe(201);
    return read<Doc>(page, `${AGENTS}/${((await reply.json()) as { id: string }).id}`);
  };

  const builder = await openBuilder();
  const agent = unique('agent');
  await builder.getByLabel(text('fields.name'), { exact: true }).fill(agent);
  await builder.getByLabel(text('fields.model'), { exact: true }).selectOption(group);
  await builder.getByLabel(text('fields.system_prompt'), { exact: true }).fill('Answer in one word.');
  expect(await layoutOf(builder)).toMatchObject({ first: true, right: true, whole: true });
  await show(builder, 'json');
  const drafted = await written(builder);
  expect(drafted).toMatchObject({
    name: agent,
    backend_kind: 'model_group',
    definition: { model_group: group, system_prompt: 'Answer in one word.', owner_team_id: team_id, owner_user_id: user_id },
  });
  const traced = { ...drafted, require_trace_id: true };
  await write(builder, traced);
  await show(builder, 'form');
  await expect.poll(() => listedIn(builder)).toEqual(['require_trace_id']);
  await show(builder, 'json');
  const agentMade = answerTo(page, AGENTS);
  const releaseAgent = await heldBack(page, AGENTS);
  await buttonOf(builder, 'actions.save').click();
  await expect(buttonOf(builder, 'actions.save')).toBeDisabled();
  await noteFocus(page, focus, 'while the agent is sent');
  releaseAgent();
  expect(await readAgent(await agentMade)).toMatchObject({
    name: agent,
    card: drafted['card'],
    backend_kind: 'model_group',
    require_trace_id: true,
    definition: { model_group_id, system_prompt: 'Answer in one word.', owner_team_id: team_id, owner_user_id: user_id },
  });
  await expect(page.getByText(filled('pages.playground.agent_saved', { model: `a2a/${agent}` }), { exact: true })).toBeVisible();
  await noteFocus(page, focus, 'once the agent is there');
  expect(ofAgents()).toEqual([{ method: 'POST', path: AGENTS, body: traced }]);

  // Headers go with the calls of an agent that runs elsewhere: the gateway takes none for one on a model of its own. What
  // such an agent costs has to be said, for a free one too.
  writes.length = 0;
  const remote = await openBuilder();
  const other = unique('remote');
  const token = newSecret();
  await remote.getByLabel(text('fields.name'), { exact: true }).fill(other);
  await show(remote, 'json');
  const elsewhere: Doc = {
    ...without(await written(remote), 'definition'),
    backend_kind: 'a2a',
    backend_url: 'https://agents.example.com/a2a',
    static_headers: { 'x-agent-token': token },
    price: { cost_per_query: '0' },
  };
  expect(elsewhere).toMatchObject({ name: other, card: { name: other } });
  await write(remote, elsewhere);
  await isCovered(page, remote, token);
  await revealOf(remote).click();
  await isReadable(page, remote, token);
  await revealOf(remote).click();
  await isCovered(page, remote, token);
  await pictured(page, 'agent-json');
  const remoteMade = answerTo(page, AGENTS);
  await buttonOf(remote, 'actions.save').click();
  const stored = await readAgent(await remoteMade);
  expect(stored).toMatchObject({ name: other, backend_kind: 'a2a', backend_url: 'https://agents.example.com/a2a' });
  expect(String((stored['price'] as Doc)['cost_per_query'])).toBe('0');
  expect(Object.keys(stored['static_headers'] as Doc)).toEqual(['x-agent-token']);
  expect(JSON.stringify(stored)).not.toContain(token);
  expect(ofAgents()).toEqual([{ method: 'POST', path: AGENTS, body: elsewhere }]);
  await expect(page.getByText(filled('pages.playground.agent_saved', { model: `a2a/${other}` }), { exact: true })).toBeVisible();
  expect(await placesOf(page, token)).toEqual([]);
});
