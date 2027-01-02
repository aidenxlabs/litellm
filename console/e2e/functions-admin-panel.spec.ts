import { randomInt, randomUUID } from 'node:crypto';

import { expect, request, test } from '@playwright/test';
import type { APIRequestContext, BrowserContextOptions, Locator, Page } from '@playwright/test';

import {
  call,
  chatAnswer,
  chatIs,
  done,
  everyItem,
  lacking,
  makeKey,
  makeModel,
  people,
  proves,
  refused,
  row,
  rows,
  send,
  sessionOf,
  settled,
  standIn,
  steady,
  ulid,
  unchanged,
  uuid,
} from './support/desk';
import type { Answer, Model, Reply, Row, StandIn } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { accountButton, become, openMenu, signIn } from './support/login';
import {
  act,
  blockOf,
  cardFigures,
  choose,
  configRead,
  fieldOf,
  formOf,
  openCreate,
  openRow,
  openSection,
  press,
  rowButton,
  saved,
  tableFigures,
  text,
  turnToRow,
  wrote,
} from './support/pages';

const PANEL = 'admin-panel';
const CONFLICT = text('shell.conflict');

/** Everybody the page is closed to. */
const KEPT_OUT = ['team_admin', 'billing_admin', 'member'] as const;
/** Everybody without a role of the whole gateway. Who administers an organization has the page, with what is of
 * that organization alone. */
const OUTSIDERS = ['org_admin', ...KEPT_OUT] as const;
type Who = (typeof OUTSIDERS)[number] | 'platform_viewer';

/** Asks as each of `whom`, one after the other. */
async function each(whom: readonly Who[], ask: (as: APIRequestContext, who: Who) => Promise<void>): Promise<void> {
  for (const who of whom) {
    const as = await sessionOf(people()[who]);
    await ask(as, who);
    await as.dispose();
  }
}

/** Runs `work` in another browser beside the one of `page`, which knows nothing of it. */
async function elsewhere(page: Page, work: (other: Page) => Promise<void>, options: BrowserContextOptions = {}): Promise<void> {
  const browser = page.context().browser();
  if (browser === null) throw new Error('the page is of no browser');
  const context = await browser.newContext({ locale: 'en-US', ...options });
  try {
    const other = await context.newPage();
    other.setDefaultTimeout(15_000);
    await work(other);
  } finally {
    await context.close();
  }
}

/** The section of `fn`, read anew. */
async function opened(page: Page, fn: string): Promise<Locator> {
  await page.goto(consoleUrl(`/${PANEL}`));
  return openSection(page, PANEL, fn);
}

/** The form of the settings in the section of `fn`, read anew. */
async function settingsOf(page: Page, fn: string): Promise<Locator> {
  const form = formOf(await opened(page, fn), 'save');
  await expect(form).toBeVisible();
  return form;
}

/** The control of the setting `path` of the document whose texts start with `document`. */
const control = (form: Locator, role: 'textbox' | 'checkbox' | 'combobox', document: string, path: string): Locator =>
  form.getByRole(role, { name: text(`settings.${document}.${path}`), exact: true });

/** Saves `form`, which writes to `path`: what was sent, and what the gateway answers. */
const save = (form: Locator, path: string) => wrote(form.page(), path, () => press(form, 'save'));

/** Saves `form`, whose document the gateway takes; what was sent. */
async function kept(form: Locator, path: string): Promise<unknown> {
  const { sent, status, body } = await save(form, path);
  expect(status, JSON.stringify(body)).toBe(200);
  await saved(form);
  return sent;
}

/** `form` says that somebody else was faster, and takes the latest version when it is told to. */
async function loadsLatest(form: Locator, path: string): Promise<void> {
  const { status, body } = await save(form, path);
  expect([status, body.error.code]).toEqual([409, 'version_conflict']);
  await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toBeVisible();
  await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
  await expect(form.getByRole('alert')).toHaveCount(0);
}

/** `form` shows its settings and offers nothing that would change them. */
async function onlyShows(form: Locator, ...controls: Locator[]): Promise<void> {
  for (const one of controls) await expect(one).toBeDisabled();
  await expect(form.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
}

/** Nobody without a role of the whole gateway has the section of `fn`: the page is refused to all but who
 * administers an organization, and no menu of theirs names it; to that one it offers no such section. */
async function closedToOutsiders(page: Page, fn: string): Promise<void> {
  await become(page, people().org_admin);
  await page.goto(consoleUrl(`/${PANEL}`));
  const directory = page.getByRole('navigation', { name: text('kit.sections'), exact: true });
  await expect(directory.getByRole('link', { name: text(`pages.${PANEL}.${GUARD_FN}`), exact: true })).toBeVisible();
  await expect(directory.getByRole('link', { name: text(`pages.${PANEL}.${fn}`), exact: true })).toHaveCount(0);
  for (const who of KEPT_OUT) {
    await become(page, people()[who]);
    await page.goto(consoleUrl(`/${PANEL}`));
    await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), who).toBeVisible();
    const menu = await openMenu(page);
    await expect(menu.getByRole('link').first()).toBeVisible();
    await expect(menu.getByRole('link', { name: text(`nav.${PANEL}`), exact: true }), who).toHaveCount(0);
  }
}

/** The one row of the settings of the whole gateway under `namespace`. */
const settingRow = (namespace: string): Promise<Row> => row('settings', { namespace, owner_org: null, owner_team: null });

/** Stores `value` as the settings at `path`, whether there were any or not. */
async function store(admin: APIRequestContext, path: string, value: Row): Promise<void> {
  const held = await send(admin, 'GET', path);
  await done(admin, 'PUT', path, { body: value, ...(held.status === 404 ? {} : { version: held.body.version }) });
}

const UI = '/admin/v1/ui-settings';
const UI_NAME = 'ui-settings';
const NO_UI = { theme: null, nav_visibility: [], page_access: [], banner: null, default_language: 'en' };

/** What everybody is told of the console before they sign in. */
const publicConfig = async (as: APIRequestContext): Promise<Row & { brand: Row }> => done(as, 'GET', '/ui/v1/config');

/** Nobody but the administrator of the whole gateway writes the settings of the console, and nobody at all
 * writes them without the version they stand at. */
async function guardsUi(admin: APIRequestContext, value: Row): Promise<void> {
  const { version } = await done(admin, 'GET', UI);
  await unchanged('settings', { namespace: UI_NAME }, async () => {
    await each(['platform_viewer', ...OUTSIDERS], (as) => refused(as, 'PUT', UI, 403, 'forbidden', { version, body: value }));
    await refused(admin, 'PUT', UI, 428, 'precondition_required', { body: value });
    await refused(admin, 'PUT', UI, 409, 'version_conflict', { version: Number(version) - 1, body: value });
  });
}

const NAV = 'admin-panel/nav_visibility_and_page_access';
const NAV_FN = 'nav_visibility_and_page_access';

/** The box of page `id` in the list `path` of pages. */
const pageBox = (form: Locator, path: 'nav_visibility' | 'page_access', id: string): Locator =>
  form
    .getByRole('list', { name: text(`settings.ui.${path}`), exact: true })
    .getByRole('checkbox', { name: text(`nav.${id}`), exact: true });

/** Whether the menu of whoever is signed in on `page` names each of the pages `ids`. */
async function menuNames(page: Page, ...ids: string[]): Promise<boolean[]> {
  await page.goto(consoleUrl('/api-keys'));
  const menu = await openMenu(page);
  await expect(menu.getByRole('link', { name: text('nav.api-keys'), exact: true })).toBeVisible();
  return Promise.all(ids.map((id) => menu.getByRole('link', { name: text(`nav.${id}`), exact: true }).isVisible()));
}

/** The page of teams shows `team`. */
async function showsTeams(page: Page, team: string): Promise<void> {
  const [reply] = await Promise.all([
    page.waitForResponse((one) => new URL(one.url()).pathname === '/admin/v1/teams'),
    page.goto(consoleUrl('/teams')),
  ]);
  expect(reply.status()).toBe(200);
  expect(await reply.text()).toContain(team);
  await expect(page.getByRole('heading', { level: 1, name: text('nav.teams'), exact: true })).toBeVisible();
  await expect(page.getByText(text('shell.pageClosed'), { exact: true })).toHaveCount(0);
}

proves(NAV, 'the_lists_shape_what_others_are_shown_and_refuse_no_call', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const orgAdmin = await sessionOf(people().org_admin);
  const team = people().org_admin.team_id;
  const listsOf = async (as: APIRequestContext) => (await done(as, 'GET', '/admin/v1/me')).navigation;
  await store(admin, UI, { ...NO_UI, banner: 'Stays as it is' });
  try {
    await elsewhere(page, async (other) => {
      await signIn(other, people().org_admin);
      expect(await menuNames(other, 'teams', 'organizations')).toEqual([true, true]);
      await showsTeams(other, team);

      await signIn(page, people().admin);
      let form = await settingsOf(page, NAV_FN);
      const before = await settingRow(UI_NAME);
      for (const id of ['api-keys', 'organizations']) await pageBox(form, 'nav_visibility', id).check();
      const listed = { ...NO_UI, banner: 'Stays as it is', nav_visibility: ['api-keys', 'organizations'] };
      expect(await kept(form, UI)).toEqual(listed);
      const { updated_at: _then, ...steady } = before;
      expect(await settingRow(UI_NAME)).toMatchObject({ ...steady, value: listed, version: Number(before['version']) + 1 });
      expect((await done(admin, 'GET', UI)).value).toEqual(listed);
      form = await settingsOf(page, NAV_FN);
      await expect(pageBox(form, 'nav_visibility', 'api-keys')).toBeChecked();
      await expect(pageBox(form, 'nav_visibility', 'organizations')).toBeChecked();
      await expect(pageBox(form, 'nav_visibility', 'teams')).not.toBeChecked();

      // A page that is not listed still opens by its address.
      await expect
        .poll(() => listsOf(orgAdmin))
        .toEqual({ nav_visibility: ['api-keys', 'organizations'], page_access: [] });
      expect(await menuNames(other, 'teams', 'organizations')).toEqual([false, true]);
      await showsTeams(other, team);

      for (const id of ['api-keys', 'organizations']) await pageBox(form, 'page_access', id).check();
      const closed = { ...listed, page_access: ['api-keys', 'organizations'] };
      expect(await kept(form, UI)).toEqual(closed);
      expect((await settingRow(UI_NAME))['value']).toEqual(closed);
      await expect
        .poll(() => listsOf(orgAdmin))
        .toEqual({ nav_visibility: ['api-keys', 'organizations'], page_access: ['api-keys', 'organizations'] });
      await other.goto(consoleUrl('/teams'));
      await expect(other.getByRole('alert').filter({ hasText: text('shell.pageClosed') })).toBeVisible();
      await expect(other.getByRole('main').getByRole('table')).toHaveCount(0);
      // The page is what is closed. The teams are read as before.
      expect(JSON.stringify(await done(orgAdmin, 'GET', '/admin/v1/teams'))).toContain(team);

      // Whoever may write the lists is bound by neither.
      expect(await listsOf(admin)).toEqual({ nav_visibility: [], page_access: [] });
      expect(await menuNames(page, 'teams', 'organizations', PANEL)).toEqual([true, true, true]);
      await showsTeams(page, team);

      form = await settingsOf(page, NAV_FN);
      for (const path of ['nav_visibility', 'page_access'] as const) {
        for (const id of ['api-keys', 'organizations']) await pageBox(form, path, id).uncheck();
      }
      expect(await kept(form, UI)).toEqual({ ...NO_UI, banner: 'Stays as it is' });
      await expect.poll(() => listsOf(orgAdmin)).toEqual({ nav_visibility: [], page_access: [] });
      expect(await menuNames(other, 'teams', 'organizations')).toEqual([true, true]);
      await showsTeams(other, team);
    });
  } finally {
    await store(admin, UI, NO_UI);
  }
});

proves(NAV, 'a_list_that_is_too_long_or_late_or_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const many = Array.from({ length: 101 }, (_none, at) => `page-${at}`);
  await store(admin, UI, NO_UI);
  try {
    await signIn(page, people().admin);
    const form = await settingsOf(page, NAV_FN);
    // The boxes are of the pages there are: a list that is longer is written as a document.
    await form.getByRole('button', { name: text('kit.json'), exact: true }).click();
    const document = form.getByLabel(text('kit.document'), { exact: true });
    await unchanged('settings', { namespace: UI_NAME }, async () => {
      await document.fill(JSON.stringify({ ...NO_UI, nav_visibility: many }));
      const long = await save(form, UI);
      expect([long.status, long.body.error.code]).toEqual([422, 'validation_failed']);
      await expect(form.getByRole('alert')).toContainText('nav_visibility');
      await expect(form.getByRole('alert')).toContainText('has too many entries');

      await document.fill(JSON.stringify({ ...NO_UI, page_access: many }));
      const closing = await save(form, UI);
      expect([closing.status, closing.body.error.code]).toEqual([422, 'validation_failed']);
      await expect(form.getByRole('alert')).toContainText('page_access');
      await expect(form.getByRole('alert')).toContainText('has too many entries');
    });

    // Somebody else was faster: what is ticked here is not written over it.
    const late = await settingsOf(page, NAV_FN);
    await store(admin, UI, { ...NO_UI, nav_visibility: ['teams'] });
    await pageBox(late, 'nav_visibility', 'organizations').check();
    await unchanged('settings', { namespace: UI_NAME }, () => loadsLatest(late, UI));
    await expect(pageBox(late, 'nav_visibility', 'teams')).toBeChecked();
    await expect(pageBox(late, 'nav_visibility', 'organizations')).not.toBeChecked();
    await pageBox(late, 'nav_visibility', 'teams').uncheck();
    expect(await kept(late, UI)).toEqual(NO_UI);

    await guardsUi(admin, { ...NO_UI, page_access: ['teams'] });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, NAV_FN);
    await onlyShows(shown, pageBox(shown, 'nav_visibility', 'teams'), pageBox(shown, 'page_access', 'teams'));
    await closedToOutsiders(page, NAV_FN);
  } finally {
    await store(admin, UI, NO_UI);
  }
});

const BANNER = 'admin-panel/user_banner';
const BANNER_FN = 'user_banner';

/** The banner on the page that whoever is signed in on `page` lands on. */
const bannerOf = (page: Page): Locator => page.getByRole('main').getByRole('note');

proves(BANNER, 'everybody_who_signs_in_reads_the_banner_until_it_is_emptied', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  await store(admin, UI, { ...NO_UI, theme: 'light' });
  const words = `Maintenance <b>tonight</b> & "after" {{name}} ${randomUUID()}`;
  const readers = [people().member, people().org_admin, people().admin];
  try {
    await elsewhere(page, async (other) => {
      await signIn(other, people().member);
      await configRead(other, () => other.reload());
      await expect(other.getByRole('main').getByRole('heading', { level: 1 })).toBeVisible();
      await expect(bannerOf(other)).toHaveCount(0);
      expect((await publicConfig(admin)).brand['banner']).toBeNull();

      await signIn(page, people().admin);
      const form = await settingsOf(page, BANNER_FN);
      const { version } = await settingRow(UI_NAME);
      await control(form, 'textbox', 'ui', 'banner').fill(words);
      const wanted = { ...NO_UI, theme: 'light', banner: words };
      expect(await kept(form, UI)).toEqual(wanted);
      expect(await settingRow(UI_NAME)).toMatchObject({ value: wanted, version: Number(version) + 1 });
      expect((await done(admin, 'GET', UI)).value).toEqual(wanted);
      await expect.poll(async () => (await publicConfig(admin)).brand['banner']).toBe(words);

      await other.reload();
      await expect(bannerOf(other)).toHaveText(words);
      for (const who of readers) {
        await become(other, who);
        await expect(bannerOf(other), who.email).toHaveText(words);
        // It is text, whatever it looks like.
        await expect(bannerOf(other).locator('b')).toHaveCount(0);
      }

      const again = await settingsOf(page, BANNER_FN);
      await expect(control(again, 'textbox', 'ui', 'banner')).toHaveValue(words);
      await control(again, 'textbox', 'ui', 'banner').fill('');
      expect(await kept(again, UI)).toEqual({ ...NO_UI, theme: 'light' });
      expect((await settingRow(UI_NAME))['value']).toEqual({ ...NO_UI, theme: 'light' });
      await expect.poll(async () => (await publicConfig(admin)).brand['banner']).toBeNull();
      await configRead(other, () => other.reload());
      await expect(other.getByRole('main').getByRole('heading', { level: 1 })).toBeVisible();
      await expect(bannerOf(other)).toHaveCount(0);
    });
  } finally {
    await store(admin, UI, NO_UI);
  }
});

proves(BANNER, 'a_banner_that_is_too_long_or_late_or_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await store(admin, UI, { ...NO_UI, banner: 'The one that stays' });
  try {
    await signIn(page, people().admin);
    let form = await settingsOf(page, BANNER_FN);
    await unchanged('settings', { namespace: UI_NAME }, async () => {
      // The box takes no more than there may be; a document can hold more.
      await form.getByRole('button', { name: text('kit.json'), exact: true }).click();
      await form.getByLabel(text('kit.document'), { exact: true }).fill(JSON.stringify({ ...NO_UI, banner: 'x'.repeat(501) }));
      const long = await save(form, UI);
      expect([long.status, long.body.error.code]).toEqual([422, 'validation_failed']);
      await expect(form.getByRole('alert')).toContainText('banner');
      await expect(form.getByRole('alert')).toContainText('is longer than 500 characters');
      await page.reload();
      await expect(bannerOf(page)).toHaveText('The one that stays');
    });

    form = await settingsOf(page, BANNER_FN);
    await store(admin, UI, { ...NO_UI, banner: 'Of somebody faster' });
    await control(form, 'textbox', 'ui', 'banner').fill('Of somebody late');
    await unchanged('settings', { namespace: UI_NAME }, () => loadsLatest(form, UI));
    await expect(control(form, 'textbox', 'ui', 'banner')).toHaveValue('Of somebody faster');
    // As many characters as there may be are taken.
    await control(form, 'textbox', 'ui', 'banner').fill('y'.repeat(500));
    await kept(form, UI);
    expect((await settingRow(UI_NAME))['value']).toEqual({ ...NO_UI, banner: 'y'.repeat(500) });

    await guardsUi(admin, { ...NO_UI, banner: 'Of nobody' });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, BANNER_FN);
    await onlyShows(shown, control(shown, 'textbox', 'ui', 'banner'));
  } finally {
    await store(admin, UI, NO_UI);
  }
});

const LANGUAGE = 'admin-panel/default_language';
const LANGUAGE_FN = 'default_language';

/** The title of the page to sign in on, in the language that a browser which was never here is shown it in. */
async function firstWords(page: Page, options: BrowserContextOptions = {}): Promise<string> {
  let words = '';
  await elsewhere(
    page,
    async (other) => {
      const [config] = await Promise.all([
        other.waitForResponse((one) => new URL(one.url()).pathname === '/ui/v1/config'),
        other.goto(consoleUrl('/login')),
      ]);
      const { default_language: standard } = (await config.json()) as { default_language: string };
      const chinese = standard === 'zh-CN' || (standard === 'auto' && options.locale === 'zh-CN');
      // The language is changed once the settings are read, so it is waited for, whichever is due.
      await expect(other.locator('html')).toHaveAttribute('lang', chinese ? 'zh-CN' : 'en');
      words = await other.getByRole('heading', { level: 1 }).innerText();
    },
    options,
  );
  return words;
}

proves(LANGUAGE, 'a_browser_that_chose_no_language_is_shown_the_one_that_is_set', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  await store(admin, UI, { ...NO_UI, default_language: 'auto', banner: 'Stays as it is' });
  const setTo = async (label: string, value: string) => {
    const form = await settingsOf(page, LANGUAGE_FN);
    const { version } = await settingRow(UI_NAME);
    await control(form, 'combobox', 'ui', 'default_language').selectOption({ label });
    const wanted = { ...NO_UI, banner: 'Stays as it is', default_language: value };
    expect(await kept(form, UI)).toEqual(wanted);
    expect(await settingRow(UI_NAME)).toMatchObject({ value: wanted, version: Number(version) + 1 });
    await expect.poll(async () => (await publicConfig(admin))['default_language']).toBe(value);
    await expect(control(await settingsOf(page, LANGUAGE_FN), 'combobox', 'ui', 'default_language')).toHaveValue(value);
  };
  try {
    expect(await firstWords(page)).toBe('Sign in');
    expect(await firstWords(page, { locale: 'zh-CN' })).toBe('登录');

    await signIn(page, people().admin);
    // Whoever chose a language keeps it, whatever is set for the rest.
    await page.getByRole('button', { name: text('shell.language'), exact: true }).click();
    await page.getByRole('menuitemradio', { name: '简体中文' }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await page.getByRole('button', { name: '语言', exact: true }).click();
    await page.getByRole('menuitemradio', { name: 'English' }).click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');

    await setTo('简体中文', 'zh-CN');
    expect(await firstWords(page)).toBe('登录');
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');
    await expect(accountButton(page)).toBeVisible();

    await setTo('English', 'en');
    expect(await firstWords(page, { locale: 'zh-CN' })).toBe('Sign in');

    await setTo(text('settings.ui.default_language.auto'), 'auto');
    expect(await firstWords(page)).toBe('Sign in');
    expect(await firstWords(page, { locale: 'zh-CN' })).toBe('登录');
  } finally {
    await store(admin, UI, NO_UI);
  }
});

proves(LANGUAGE, 'a_language_there_is_not_or_a_late_choice_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await store(admin, UI, NO_UI);
  try {
    await unchanged('settings', { namespace: UI_NAME }, async () => {
      const { version } = await done(admin, 'GET', UI);
      const french = await send(admin, 'PUT', UI, { version, body: { ...NO_UI, default_language: 'fr' } });
      expect([french.status, french.body.error.code]).toEqual([422, 'validation_failed']);
      expect(french.body.error.details.fields).toEqual([
        { path: 'default_language', reason: 'is not a language the console ships' },
      ]);
      expect((await publicConfig(admin))['default_language']).toBe('en');
    });

    await signIn(page, people().admin);
    const form = await settingsOf(page, LANGUAGE_FN);
    const choice = control(form, 'combobox', 'ui', 'default_language');
    await expect(choice.getByRole('option')).toHaveText([text('settings.ui.default_language.auto'), 'English', '简体中文']);
    await store(admin, UI, { ...NO_UI, banner: 'Of somebody faster' });
    await choice.selectOption('auto');
    await unchanged('settings', { namespace: UI_NAME }, () => loadsLatest(form, UI));
    await expect(choice).toHaveValue('en');

    await guardsUi(admin, { ...NO_UI, default_language: 'zh-CN' });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, LANGUAGE_FN);
    await onlyShows(shown, control(shown, 'combobox', 'ui', 'default_language'));
  } finally {
    await store(admin, UI, NO_UI);
  }
});

const BACKENDS = 'admin-panel/read_only_status_and_test';
const BACKENDS_FN = 'read_only_status_and_test';
const BACKENDS_PATH = '/admin/v1/system/secret-backends';
const TEST_BACKENDS = `${BACKENDS_PATH}:test`;

/** The one backend this gateway is set up with. It has nothing to be tested with, so that nothing is known of
 * it but that it is set up, whether it is tested or not. */
const ONLY_BACKEND = {
  items: [{ name: 'aws', configured: true, reachable: null, latency_ms: null, error_class: null, basis: 'configuration_only' }],
};

/** The list of backends in `section` says of it what the gateway does. */
async function showsBackend(section: Locator): Promise<void> {
  const name = text('columns.name');
  const cells = (await tableFigures(section.getByRole('table'), [name])).filter(({ row: at }) => at.length > 0);
  expect(cells).toEqual([
    { row: ['aws'], column: 'Configured', value: text('kit.yes') },
    { row: ['aws'], column: 'Reachable', value: '' },
    { row: ['aws'], column: text('columns.latency_ms'), value: '' },
  ]);
}

proves(BACKENDS, 'a_backend_with_nothing_to_test_it_with_is_never_said_to_be_reachable', async (page) => {
  const admin = await sessionOf(people().admin);
  expect(await done(admin, 'GET', BACKENDS_PATH)).toEqual(ONLY_BACKEND);
  await signIn(page, people().admin);
  let section = await opened(page, BACKENDS_FN);
  await expect(section.getByRole('row')).toHaveCount(2);
  await showsBackend(section);

  const form = formOf(section, 'test');
  const { status, body } = await wrote(page, TEST_BACKENDS, () => press(form, 'test'));
  expect([status, body]).toEqual([200, ONLY_BACKEND]);
  await expect(form).toContainText('configuration_only');
  await showsBackend(section);

  // Nothing of a test is kept, and nothing of it is a secret or an address.
  expect(await done(admin, 'GET', BACKENDS_PATH)).toEqual(ONLY_BACKEND);
  section = await opened(page, BACKENDS_FN);
  await expect(section.getByRole('row')).toHaveCount(2);
  await showsBackend(section);
  await expect(formOf(section, 'test')).not.toContainText('configuration_only');
});

proves(BACKENDS, 'a_viewer_reads_the_backends_and_only_an_administrator_tests_them', async (page) => {
  test.setTimeout(120_000);
  const viewer = await sessionOf(people().platform_viewer);
  expect(await done(viewer, 'GET', BACKENDS_PATH)).toEqual(ONLY_BACKEND);
  await refused(viewer, 'POST', TEST_BACKENDS, 403, 'forbidden');
  await each(OUTSIDERS, async (as) => {
    await refused(as, 'GET', BACKENDS_PATH, 403, 'forbidden');
    await refused(as, 'POST', TEST_BACKENDS, 403, 'forbidden');
  });
  await signIn(page, people().platform_viewer);
  const section = await opened(page, BACKENDS_FN);
  await expect(section.getByRole('row')).toHaveCount(2);
  await showsBackend(section);
  await expect(section.getByRole('button', { name: text('actions.test'), exact: true })).toHaveCount(0);
  await closedToOutsiders(page, BACKENDS_FN);
});

const PLUGINS = 'admin-panel/plugin_list_and_enable';
const PLUGINS_FN = 'plugin_list_and_enable';
const PLUGINS_PATH = '/admin/v1/ui-plugins';

/** The page of a plugin, which writes down who the console says is there. */
const PLUGIN_PAGE = `<!doctype html><title>Plugin</title><h1>Made by the plugin</h1><output></output>
<script>addEventListener('message', ({ data }) => { document.querySelector('output').textContent = data.session_claim; });</script>`;

/** The one place that this gateway lets the console frame. */
function pluginPlace(): StandIn {
  const { desk, plugin } = people() as ReturnType<typeof people> & { plugin: { id: number; url: string } };
  const tell = async (what: string, body: unknown) => {
    const reply = await fetch(`${desk}/stand-ins/${plugin.id}/${what}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    });
    if (!reply.ok) throw new Error(`the place of the plugin: ${reply.status} ${await reply.text()}`);
    return reply.json();
  };
  return { url: plugin.url, asked: () => tell('asked', {}), answers: (...answers) => tell('answers', answers) };
}

/** A key that a plugin is called with. */
async function pluginKey(admin: APIRequestContext, name: string): Promise<{ id: string; secret: string }> {
  const secret = randomUUID();
  const { id } = await done(admin, 'POST', '/admin/v1/credentials', {
    body: { owner_org_id: null, name, kind: 'api_key', payload: { api_key: secret } },
  });
  return { id, secret };
}

const pluginRow = (id: string): Promise<Row> => row('ui_plugins', { id: uuid(id) });

/** Has the plugin `id` taken away again, if it is still there. */
async function dropPlugin(admin: APIRequestContext, id: string): Promise<void> {
  if ((await pluginRow(id))['deleted_at'] === null) await done(admin, 'DELETE', `${PLUGINS_PATH}/${id}`);
}

proves(PLUGINS, 'a_plugin_is_offered_framed_and_called_only_while_it_is_enabled', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const member = await sessionOf(people().member);
  const place = pluginPlace();
  await place.answers({ text: PLUGIN_PAGE, content_type: 'text/html; charset=utf-8' });
  const name = `reports-${randomUUID().slice(0, 8)}`;
  const label = `Reports <i>${name}</i>`;
  const key = await pluginKey(admin, name);
  const listed = async (as: APIRequestContext) =>
    ((await done(as, 'GET', '/api/plugins')) as Row[]).filter((one) => one['name'] === name);
  const claimPath = `/api/plugins/auth-token?plugin_name=${name}`;
  const carried = async () => (await place.asked()).filter(({ path }) => path === `/status/${name}`);
  /** It is there for nobody. */
  const isAway = async () => {
    expect(await listed(member)).toEqual([]);
    expect(await listed(admin)).toEqual([]);
    await refused(admin, 'GET', `/plugin-proxy/${name}/status/${name}`, 404, 'not_found');
    await refused(member, 'GET', claimPath, 404, 'not_found');
    const section = await opened(page, PLUGINS_FN);
    // Without a plugin that is enabled there is nothing to choose from.
    await expect(section.getByText(text('widgets.ui_plugins_none'), { exact: true })).toBeVisible();
    await expect(section.locator('iframe')).toHaveCount(0);
    return section;
  };

  await signIn(page, people().admin);
  let section = await isAway();
  const panel = await openCreate(section);
  await fieldOf(panel, 'name').fill(name);
  await fieldOf(panel, 'display_name').fill(label);
  await fieldOf(panel, 'url').fill(place.url);
  await fieldOf(panel, 'credential_id').fill(key.id);
  const made = await wrote(page, PLUGINS_PATH, () => press(panel, 'create'));
  expect(made.status, JSON.stringify(made.body)).toBe(201);
  expect(made.sent).toEqual({ name, display_name: label, url: place.url, credential_id: key.id });
  const id: string = made.body.id;
  try {
    const url: string = made.body.url;
    expect(url.replace(/\/$/, '')).toBe(place.url);
    const wanted = { id, name, display_name: label, url, credential_id: key.id, enabled: true, version: 1 };
    expect(made.body).toEqual(wanted);
    expect(await done(admin, 'GET', `${PLUGINS_PATH}/${id}`)).toEqual(wanted);
    const kept = await pluginRow(id);
    expect(kept).toMatchObject({
      owner_org: null,
      name,
      display_name: label,
      url,
      credential_id: uuid(key.id),
      enabled: true,
      version: 1,
      deleted_at: null,
    });

    section = await opened(page, PLUGINS_FN);
    const off = await wrote(page, `${PLUGINS_PATH}/${id}`, () => act(section, 'disable', id, false));
    expect([off.status, off.sent]).toEqual([200, { enabled: false }]);
    expect(steady(await pluginRow(id))).toEqual({ ...steady(kept), enabled: false });
    section = await isAway();
    expect(await carried()).toEqual([]);

    const on = await wrote(page, `${PLUGINS_PATH}/${id}`, () => act(section, 'enable', id, false));
    expect([on.status, on.sent]).toEqual([200, { enabled: true }]);
    expect(await pluginRow(id)).toMatchObject({ ...steady(kept), version: 3 });
    // Whoever is signed in is told of it, and of nothing it is called with.
    expect(await listed(member)).toEqual([{ name, display_name: label, url }]);

    section = await opened(page, PLUGINS_FN);
    const details = await openRow(section, id);
    await expect(details).toContainText(label);
    await expect(details).not.toContainText(key.secret);
    await section.getByRole('combobox', { name: text('fields.plugin'), exact: true }).selectOption({ label });
    const frame = section.locator('iframe');
    await expect(frame).toHaveAttribute('aria-label', text('widgets.ui_plugin_frame').replace('{{name}}', label));
    const inside = frame.contentFrame();
    await expect(inside.getByRole('heading', { name: 'Made by the plugin' })).toBeVisible();
    await expect(inside.getByRole('status')).not.toBeEmpty();
    // What the frame was handed says who is there, to whoever holds the key of the plugin.
    const token = await inside.getByRole('status').innerText();
    const { id: who } = await row('users', { email: people().admin.email });
    const verified = await call(key.secret, '/api/plugins/verify-token', { plugin_name: name, token });
    expect(verified.status, JSON.stringify(verified.body)).toBe(200);
    expect(verified.body).toMatchObject({ plugin: name, user_id: ulid(String(who)), user_role: 'platform_admin' });

    // The gateway calls it for an administrator of the whole gateway and for nobody else.
    const through = await send(admin, 'GET', `/plugin-proxy/${name}/status/${name}?since=today`);
    expect([through.status, through.body]).toEqual([200, PLUGIN_PAGE]);
    for (const outsider of ['org_admin', 'member', 'platform_viewer'] as const) {
      const as = await sessionOf(people()[outsider]);
      await refused(as, 'GET', `/plugin-proxy/${name}/status/${name}`, 403, 'forbidden');
      await as.dispose();
    }
    const [asked, ...more] = await carried();
    expect(more).toEqual([]);
    expect(asked).toMatchObject({
      method: 'GET',
      query: 'since=today',
      headers: {
        authorization: `Bearer ${key.secret}`,
        'x-litellm-user-id': ulid(String(who)),
        'x-litellm-user-role': 'platform_admin',
      },
    });
    expect(asked?.headers).not.toHaveProperty('cookie');

    section = await opened(page, PLUGINS_FN);
    expect((await wrote(page, `${PLUGINS_PATH}/${id}`, () => act(section, 'disable', id, false))).status).toBe(200);
    section = await isAway();
    const gone = await wrote(page, `${PLUGINS_PATH}/${id}`, () => act(section, 'delete', id));
    expect(gone.status).toBe(204);
    expect((await pluginRow(id))['deleted_at']).not.toBeNull();
    await refused(admin, 'GET', `${PLUGINS_PATH}/${id}`, 404, 'not_found');
    section = await isAway();
    await expect(section.getByRole('table')).not.toContainText(name);
    expect(await carried()).toHaveLength(1);
  } finally {
    await dropPlugin(admin, id);
  }
});

proves(PLUGINS, 'a_plugin_on_the_console_or_by_a_bad_name_or_an_old_row_is_refused', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const place = pluginPlace();
  const name = `notes-${randomUUID().slice(0, 8)}`;
  await signIn(page, people().admin);
  let section = await opened(page, PLUGINS_FN);
  const panel = await openCreate(section);
  /** The form is refused because of `path`, and nothing is kept of it. */
  const refuses = async (path: string, reason: string, values: { name: string; url: string }) => {
    await unchanged('ui_plugins', {}, async () => {
      await fieldOf(panel, 'name').fill(values.name);
      await fieldOf(panel, 'url').fill(values.url);
      const { status, body } = await wrote(page, PLUGINS_PATH, () => press(panel, 'create'));
      expect([status, body.error.code]).toEqual([422, 'validation_failed']);
      expect(body.error.details.fields.map((field: Row) => field['path'])).toEqual([path]);
      await expect(panel.getByRole('alert')).toContainText(path);
      await expect(panel.getByRole('alert')).toContainText(reason);
    });
  };
  // Within a frame of its own origin the console would be open to the plugin.
  await refuses('url', "the console's own origin cannot host a plugin", { name, url: `${people().base_url}/ui` });
  await refuses('url', 'the URL must not carry credentials, a query or a fragment', { name, url: `${place.url}/?a=b` });
  await refuses('name', 'lowercase letters, digits', { name: 'Notes of all', url: place.url });

  const { id, version } = await done(admin, 'POST', PLUGINS_PATH, { body: { name, url: place.url } });
  try {
    section = await opened(page, PLUGINS_FN);
    await turnToRow(section, id);
    await done(admin, 'PATCH', `${PLUGINS_PATH}/${id}`, { version, body: { display_name: 'Notes of somebody faster' } });
    const path = `${PLUGINS_PATH}/${id}`;
    await unchanged('ui_plugins', { id: uuid(id) }, async () => {
      const late = await wrote(page, path, () => act(section, 'disable', id, false));
      expect([late.status, late.body.error.code]).toEqual([409, 'version_conflict']);
      await expect(section.getByRole('alert').filter({ hasText: CONFLICT })).toBeVisible();

      await refused(admin, 'PATCH', path, 428, 'precondition_required', { body: { enabled: false } });
      // A name is there once, which is why nobody is asked for a key to make it once.
      await refused(admin, 'POST', PLUGINS_PATH, 409, 'conflict', { body: { name, url: place.url }, once: null });
      await each(['platform_viewer', ...OUTSIDERS], async (as) => {
        await refused(as, 'POST', PLUGINS_PATH, 403, 'forbidden', { body: { name: `${name}-2`, url: place.url } });
        await refused(as, 'PATCH', path, 403, 'forbidden', { version: 2, body: { enabled: false } });
        await refused(as, 'DELETE', path, 403, 'forbidden');
      });
    });
    await unchanged('ui_plugins', {}, async () => {
      await each(OUTSIDERS, (as) => refused(as, 'GET', PLUGINS_PATH, 403, 'forbidden'));
    });

    await become(page, people().platform_viewer);
    section = await opened(page, PLUGINS_FN);
    await turnToRow(section, id);
    await expect(page.getByRole('button', { name: text('actions.create'), exact: true })).toHaveCount(0);
    await expect(rowButton(section, text('kit.actions'), id)).toHaveCount(0);
    await closedToOutsiders(page, PLUGINS_FN);
  } finally {
    await dropPlugin(admin, id);
  }
});

const LOGGING = 'admin-panel/body_mode_retention_redaction';
const LOGGING_FN = 'body_mode_retention_redaction';
const LOGGING_PATH = '/admin/v1/settings/request-logging';
const LOGGING_NAME = 'request-logging';

/** What is kept of the requests as long as nobody says anything of it. */
const KEEPS_LITTLE = {
  body_mode: 'none',
  body_retention_days: 7,
  max_body_bytes: 65536,
  redaction: { extra_patterns: [], use_guardrail_mask: false },
  store_upstream_request: false,
  success_sample_rate: 1,
  store_client_ip: true,
};

/** The records of the request that `reply` answered, whichever way they spell its id. */
async function logsOf({ headers }: Reply): Promise<Row[]> {
  const id = headers['x-request-id'];
  if (id === undefined) throw new Error('the answer names no request');
  const bare = id.replace(/^req_/, '');
  return (await Promise.all([bare, `req_${bare}`].map((request_id) => rows('request_logs', { request_id })))).flat();
}

/** The one record of the request that `reply` answered, once it is written. */
async function logOf(reply: Reply): Promise<Row> {
  let found: Row[] = [];
  await expect
    .poll(async () => {
      found = await logsOf(reply);
      return found.length;
    })
    .toBe(1);
  const [only] = found;
  if (only === undefined) throw new Error('the request has no record');
  return only;
}

/** Asks until the record of what was asked is as `due`: what is kept of a request is looked up every second. */
async function askedUntil(ask: () => Promise<Reply>, due: Row): Promise<{ reply: Reply; log: Row }> {
  let last: { reply: Reply; log: Row } | undefined;
  await expect
    .poll(
      async () => {
        const reply = await ask();
        last = { reply, log: await logOf(reply) };
        return last.log;
      },
      { timeout: 30_000 },
    )
    .toMatchObject(due);
  if (last === undefined) throw new Error('nothing was asked');
  return last;
}

const bodiesOf = ({ request_id }: Row): Promise<Row[]> => rows('request_log_bodies', { request_id });
const bodyPath = ({ request_id }: Row): string => `/admin/v1/request-logs/${String(request_id)}/body`;

/** Nothing of what `log` tells of was kept but the record itself. */
async function keptNoBody(admin: APIRequestContext, log: Row): Promise<void> {
  expect(log['body_stored']).toBe(false);
  expect(await bodiesOf(log)).toEqual([]);
  await refused(admin, 'GET', bodyPath(log), 404, 'not_found');
}

proves(LOGGING, 'what_is_kept_of_a_request_is_what_is_set', async (page) => {
  test.setTimeout(300_000);
  const admin = await sessionOf(people().admin);
  const orgAdmin = await sessionOf(people().org_admin);
  const { secret } = await makeKey(orgAdmin, 'ap-logged');
  const model = await makeModel(admin, 'ap-logged', await standIn(chatAnswer('ticket-654321 is closed')));
  const refusal = { error: { message: 'this is not understood', type: 'invalid_request_error' } };
  const broken = await makeModel(admin, 'ap-logged-broken', await standIn({ status: 400, json: refusal }));
  const asking = (name: string): Row => ({ model: name, messages: [{ role: 'user', content: 'ticket-123456 is open' }] });
  const good = () => call(secret, '/v1/chat/completions', asking(model.name));
  const bad = () => call(secret, '/v1/chat/completions', asking(broken.name));
  const masked = (what: unknown): string => JSON.stringify(what).replaceAll(/ticket-\d{6}/g, 'REDACTED');
  await chatIs(secret, model.name, 200);
  await signIn(page, people().admin);

  /** Saves what `change` makes of the form; the settings are `due` from then on, wherever they are read. */
  const sets = async (due: Row, change: (form: Locator) => Promise<void>): Promise<void> => {
    const form = await settingsOf(page, LOGGING_FN);
    await change(form);
    expect(await kept(form, LOGGING_PATH)).toEqual(due);
    expect((await settingRow(LOGGING_NAME))['value']).toEqual(due);
    expect((await done(admin, 'GET', LOGGING_PATH)).value).toEqual(due);
  };
  const field = (form: Locator, path: string) => control(form, 'textbox', 'request_logging', path);
  const box = (form: Locator, path: string) => control(form, 'checkbox', 'request_logging', path);
  const mode = (form: Locator) => control(form, 'combobox', 'request_logging', 'body_mode');

  try {
    // Nobody has said anything: that there was a request is kept, and from where, but none of its words.
    const quiet = await askedUntil(good, { outcome: 'success', body_stored: false });
    expect(quiet.log['client_ip']).toMatch(/^127\./);
    await keptNoBody(admin, quiet.log);

    const everything = {
      ...KEEPS_LITTLE,
      body_mode: 'all',
      body_retention_days: 1,
      redaction: { extra_patterns: ['ticket-[0-9]{6}', 'never-[a-z]+'], use_guardrail_mask: false },
      store_upstream_request: true,
    };
    await sets(everything, async (form) => {
      await mode(form).selectOption('all');
      await field(form, 'body_retention_days').fill('1');
      await field(form, 'redaction.extra_patterns').fill('ticket-[0-9]{6}\nnever-[a-z]+\n');
      await box(form, 'store_upstream_request').check();
    });
    const again = await settingsOf(page, LOGGING_FN);
    await expect(mode(again)).toHaveValue('all');
    await expect(field(again, 'body_retention_days')).toHaveValue('1');
    await expect(field(again, 'redaction.extra_patterns')).toHaveValue('ticket-[0-9]{6}\nnever-[a-z]+');
    await expect(box(again, 'store_upstream_request')).toBeChecked();

    const { reply, log } = await askedUntil(good, { outcome: 'success', body_stored: true });
    expect(reply.status).toBe(200);
    const [stored, ...more] = await bodiesOf(log);
    expect(more).toEqual([]);
    expect(stored).toMatchObject({ team_id: uuid(people().org_admin.team_id), truncated: false });
    // Whoever reads the database reads none of it.
    expect(String(stored?.['request_body'])).not.toContain(Buffer.from('is open').toString('hex'));
    const read = await send(admin, 'GET', bodyPath(log));
    expect([read.status, read.headers['cache-control'], read.body.truncated]).toEqual([200, 'no-store', false]);
    expect(JSON.parse(read.body.request)).toEqual(JSON.parse(masked(asking(model.name))));
    expect(JSON.parse(read.body.response)).toEqual(JSON.parse(masked(reply.body)));
    expect(read.body.response).toContain('REDACTED is closed');
    const sentOn = JSON.parse(masked((await model.provider.asked()).at(-1)?.json));
    expect(JSON.parse(read.body.upstream_request)).toEqual(sentOn);
    // What the provider and the client get is as it was.
    expect((await model.provider.asked()).at(-1)?.text).toContain('ticket-123456 is open');
    expect(reply.body.choices[0].message.content).toBe('ticket-654321 is closed');
    expect(await rows('audit_log', { action: 'request_logs.read_body', target_id: log['request_id'] })).toHaveLength(1);
    await refused(orgAdmin, 'GET', bodyPath(log), 403, 'forbidden');
    await each(['platform_viewer'], (as) => refused(as, 'GET', bodyPath(log), 403, 'forbidden'));

    // Only what a guardrail has masked: no guardrail has touched this one.
    await sets({ ...everything, redaction: { ...everything.redaction, use_guardrail_mask: true } }, (form) =>
      box(form, 'redaction.use_guardrail_mask').check(),
    );
    await keptNoBody(admin, (await askedUntil(good, { outcome: 'success', body_stored: false })).log);

    const redaction = { extra_patterns: ['ticket-[0-9]{6}'], use_guardrail_mask: false };
    const little = { ...everything, body_mode: 'errors_only', max_body_bytes: 64, redaction, store_upstream_request: false };
    await sets(little, async (form) => {
      await mode(form).selectOption('errors_only');
      await field(form, 'max_body_bytes').fill('64');
      await field(form, 'redaction.extra_patterns').fill('ticket-[0-9]{6}');
      await box(form, 'redaction.use_guardrail_mask').uncheck();
      await box(form, 'store_upstream_request').uncheck();
    });
    const failed = await askedUntil(bad, { body_stored: true });
    expect(failed.reply.status).toBeGreaterThanOrEqual(400);
    expect(failed.log['outcome']).not.toBe('success');
    const cut = await done(admin, 'GET', bodyPath(failed.log));
    expect(cut).toMatchObject({ truncated: true, upstream_request: null });
    // The beginning of what is kept of such a request when it is kept whole, as it was above.
    expect(cut.request).toContain('REDACTED is open');
    expect(cut.request).toBe(read.body.request.slice(0, cut.request.length));
    expect(cut.request.length).toBeLessThanOrEqual(64);
    // What has to be masked is not to be read because the cut goes through the middle of it.
    const through = `${'x'.repeat(28)} ticket-123456 is open`;
    const halved = await logOf(await call(secret, '/v1/chat/completions', { model: broken.name, messages: [{ role: 'user', content: through }] }));
    const half = await done(admin, 'GET', bodyPath(halved));
    expect(half.truncated).toBe(true);
    expect(half.request).toContain('x'.repeat(28));
    expect(half.request).not.toContain('ticket-');
    await keptNoBody(admin, await logOf(await good()));

    // The answer is cut at the same size, which is its own.
    await sets({ ...little, body_mode: 'all' }, async (form) => void (await mode(form).selectOption('all')));
    const answered = await askedUntil(good, { outcome: 'success', body_stored: true });
    const short = await done(admin, 'GET', bodyPath(answered.log));
    expect(short).toMatchObject({ truncated: true, upstream_request: null });
    expect(short.response).toBe(read.body.response.slice(0, 64));

    // Of the requests that succeed not even the record is kept, and of nobody the address.
    await sets({ ...KEEPS_LITTLE, body_retention_days: 1, success_sample_rate: 0, store_client_ip: false }, async (form) => {
      await mode(form).selectOption('none');
      await field(form, 'max_body_bytes').fill('65536');
      await field(form, 'redaction.extra_patterns').fill('');
      await field(form, 'success_sample_rate').fill('0');
      await box(form, 'store_client_ip').uncheck();
    });
    await keptNoBody(admin, (await askedUntil(bad, { body_stored: false, client_ip: null })).log);
    const unseen = await good();
    expect(unseen.status).toBe(200);
    // Records are written in the order of the requests: this one is behind the one that is left out.
    await logOf(await bad());
    expect(await logsOf(unseen)).toEqual([]);

    await sets(KEEPS_LITTLE, async (form) => {
      await field(form, 'body_retention_days').fill('7');
      await field(form, 'success_sample_rate').fill('1');
      await box(form, 'store_client_ip').check();
    });
    const back = await askedUntil(bad, { client_ip: quiet.log['client_ip'] });
    await keptNoBody(admin, back.log);
    await keptNoBody(admin, await logOf(await good()));
  } finally {
    await store(admin, LOGGING_PATH, KEEPS_LITTLE);
  }
});

proves(LOGGING, 'bounds_versions_and_rights_guard_what_is_kept', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await store(admin, LOGGING_PATH, KEEPS_LITTLE);
  try {
    await signIn(page, people().admin);
    let form = await settingsOf(page, LOGGING_FN);
    const field = (path: string) => control(form, 'textbox', 'request_logging', path);
    await unchanged('settings', { namespace: LOGGING_NAME }, async () => {
      for (const [path, typed, why, held] of [
        ['body_retention_days', '0', /must be at least 1 and at most the platform ceiling/, '7'],
        ['body_retention_days', '31', /must be at least 1 and at most the platform ceiling/, '7'],
        ['max_body_bytes', '0', /must be between 1 byte and 1 MiB/, '65536'],
        ['max_body_bytes', '1048577', /must be between 1 byte and 1 MiB/, '65536'],
        ['success_sample_rate', '1.5', /must be between 0 and 1/, '1'],
        ['redaction.extra_patterns', 'ticket-(', /one that does not compile/, ''],
      ] as const) {
        await field(path).fill(typed);
        const { status, body } = await save(form, LOGGING_PATH);
        expect([status, body.error.code]).toEqual([422, 'validation_failed']);
        expect(body.error.details.fields.map((one: Row) => one['path'])).toEqual([path]);
        await expect(field(path)).toHaveAccessibleDescription(why);
        await field(path).fill(held);
      }
      const { version } = await done(admin, 'GET', LOGGING_PATH);
      const body = { ...KEEPS_LITTLE, body_mode: 'all' };
      await refused(admin, 'PUT', LOGGING_PATH, 428, 'precondition_required', { body });
      await each(['platform_viewer', ...OUTSIDERS], (as) => refused(as, 'PUT', LOGGING_PATH, 403, 'forbidden', { version, body }));
    });

    form = await settingsOf(page, LOGGING_FN);
    await store(admin, LOGGING_PATH, { ...KEEPS_LITTLE, body_retention_days: 5 });
    await field('body_retention_days').fill('9');
    await unchanged('settings', { namespace: LOGGING_NAME }, () => loadsLatest(form, LOGGING_PATH));
    await expect(field('body_retention_days')).toHaveValue('5');

    await become(page, people().platform_viewer);
    form = await settingsOf(page, LOGGING_FN);
    await expect(field('body_retention_days')).toHaveValue('5');
    await onlyShows(form, field('body_retention_days'), control(form, 'combobox', 'request_logging', 'body_mode'));
  } finally {
    await store(admin, LOGGING_PATH, KEEPS_LITTLE);
  }
});

interface Outfit {
  org: string;
  /** Its teams, each with the key of somebody in it. */
  teams: { id: string; secret: string }[];
}

/** A new organization `name` with `count` teams that may call `models`: what is set of it touches nobody else. */
async function outfit(admin: APIRequestContext, name: string, count: number, ...models: Model[]): Promise<Outfit> {
  const { id: org } = await done(admin, 'POST', '/admin/v1/organizations', { body: { name } });
  for (const { group } of models) {
    await done(admin, 'POST', '/admin/v1/grants', { body: { grantee_kind: 'org', grantee_id: org, model_group_id: group } });
  }
  const { id: user_id } = await done(admin, 'POST', '/admin/v1/users', { body: { email: `${name}@panel.test` } });
  const teams: Outfit['teams'] = [];
  for (let n = 1; n <= count; n += 1) {
    const { id } = await done(admin, 'POST', '/admin/v1/teams', { body: { org_id: org, name: `${name}-${n}` } });
    await done(admin, 'POST', `/admin/v1/teams/${id}/members`, { body: { user_id, role: 'member' } });
    const { secret } = await makeKey(admin, `${name}-${n}`, { team_id: id, owner: { user_id } });
    teams.push({ id, secret });
  }
  return { org, teams };
}

const teamOf = ({ teams }: Outfit, at: number): Outfit['teams'][number] => {
  const team = teams[at];
  if (team === undefined) throw new Error(`there is no team ${at}`);
  return team;
};

const POLICIES = 'admin-panel/org_and_team_overrides_only_tighten';
const POLICIES_FN = 'org_and_team_overrides_only_tighten';

/** What the form starts a policy with. */
const LOGS_NOTHING = {
  content: 'none',
  redaction: [{ type: 'secrets' }],
  max_content_bytes: 65536,
  retention_days: 7,
  exclude_fields: [],
  redact_identity: false,
  header_allowlist: ['user-agent', 'x-litellm-*'],
  allow_request_override: false,
  allow_request_disable: false,
};

const policyPath = (kind: 'org' | 'team', id: string): string => `/admin/v1/${kind}s/${id}/logging-policy`;

/** The form of the logging policy of one organization or of one team, read anew. */
async function policyOf(page: Page, kind: 'org' | 'team', id: string): Promise<Locator> {
  const block = blockOf(await opened(page, POLICIES_FN), `${kind}s/{${kind}_id}/logging-policy`);
  await choose(block, text(`objects.${kind}`), id);
  const form = formOf(block, 'save');
  await expect(form).toBeVisible();
  return form;
}

const isSet = (form: Locator): Locator => form.getByRole('checkbox', { name: text('kit.setPolicy'), exact: true });

proves(POLICIES, 'the_words_of_a_request_are_kept_only_as_far_as_its_organization_and_its_team_both_allow', async (page) => {
  // Seven requests, each of which is waited for until everybody has read of it.
  test.setTimeout(420_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'ap-policies');
  const ours = await outfit(admin, 'ap-policies', 2, model);
  const others = await outfit(admin, 'ap-policies-others', 1, model);
  const [team, beside, stranger] = [teamOf(ours, 0), teamOf(ours, 1), teamOf(others, 0)];
  const orgRow = () => row('organizations', { id: uuid(ours.org) });
  const teamRow = () => row('teams', { id: uuid(team.id) });
  const [orgBefore, teamBefore] = [await orgRow(), await teamRow()];
  expect([orgBefore['logging_policy'], teamBefore['logging_policy']]).toEqual([null, null]);
  const sink = await standIn({ json: {} });
  // It takes whatever it is let have: only the policies hold anything back.
  const { id: destination } = await done(admin, 'POST', '/admin/v1/integrations', {
    body: { kind: 'generic_api', name: 'ap-policies', scope: { type: 'global' }, config: { endpoint: `${sink.url}/events` }, content: 'full' },
  });

  // The other who reads what is kept: a guardrail that only looks at requests that are over, and flags the words it finds.
  for (const owner_org of [ours.org, others.org]) {
    const params = { program: '{"action": input.texts.exists(t, t.contains("words of")) ? "block" : "allow"}', max_cost: 1_000_000 };
    await done(admin, 'POST', '/admin/v1/guardrails', {
      body: { name: `ap-policies-${owner_org}`, driver: 'cel_rule', modes: ['logging_only'], params, default_on: true, owner_org },
    });
  }
  await done(admin, 'PUT', policyPath('org', others.org), { body: { ...LOGS_NOTHING, content: 'full' } });

  /** Has `words` said in a request; its id. */
  const says = async (secret: string, words: string): Promise<string> => {
    const reply = await call(secret, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: words }] });
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    const id = (reply.headers['x-request-id'] ?? '').replace(/^req_/, '');
    expect(id).not.toBe('');
    return uuid(id);
  };
  const found = async (request_id: string): Promise<unknown[]> =>
    (await rows('guardrail_results', { request_id })).map(({ mode, status }) => [mode, status]);
  const FOUND = [['logging_only', 'flagged']];
  /** The event the destination was sent of the request `id`, if it was. */
  const eventOf = async (id: string): Promise<Row | undefined> =>
    (await sink.asked()).flatMap(({ json }) => json as Row[]).find((one) => [id, ulid(id)].some((name) => JSON.stringify(one).includes(name)));
  /** What the guardrail finds of a request that says `words`, and what the destination is sent of them. */
  const comesOf = async (secret: string, words: string): Promise<{ read: unknown[]; sent: unknown }> => {
    const id = await says(secret, words);
    let event: Row | undefined;
    await expect
      .poll(
        async () => {
          event = await eventOf(id);
          return event?.['kind'];
        },
        { timeout: 45_000 },
      )
      .toBe('usage');
    // Requests are looked at in their order: once a later one is through, so is this one, even if nothing is found of it.
    const later = await says(stranger.secret, 'words of a stranger');
    await expect.poll(() => found(later), { timeout: 45_000 }).toEqual(FOUND);
    return { read: await found(id), sent: event?.['content'] };
  };
  const areKept = async (secret: string, words: string): Promise<void> => {
    const { read, sent } = await comesOf(secret, words);
    expect(read, words).toEqual(FOUND);
    expect(JSON.stringify(sent)).toContain(words);
  };
  const areNot = async (secret: string, words: string): Promise<void> => {
    expect(await comesOf(secret, words), words).toEqual({ read: [], sent: null });
  };

  /** Saves what `change` makes of the policy of `id`; what is stored of it is what was sent. */
  const sets = async (kind: 'org' | 'team', id: string, change: (form: Locator) => Promise<void>, due: unknown): Promise<void> => {
    const form = await policyOf(page, kind, id);
    await change(form);
    expect(await kept(form, policyPath(kind, id))).toEqual(due);
    expect((await done(admin, 'GET', policyPath(kind, id))).policy).toEqual(due);
    const [held, before] = kind === 'org' ? [await orgRow(), orgBefore] : [await teamRow(), teamBefore];
    expect(steady(held)).toEqual({ ...steady(before), logging_policy: due });
    await settled();
  };
  const content = (form: Locator) => control(form, 'combobox', 'logging_policy', 'content');
  const allows = (what: string) => async (form: Locator) => {
    await isSet(form).check();
    await content(form).selectOption(what);
  };

  try {
    // Nothing of an organization leaves for a destination of the platform before it agrees.
    await done(admin, 'PUT', '/admin/v1/plugin-consents', {
      body: { org_id: ours.org, target_kind: 'integration', target_id: destination, data_categories: ['content', 'identity'] },
    });
    await settled();
    // What is being sent off just then still goes by what was agreed to before, and a round of that takes five seconds.
    await expect(async () => {
      const id = await says(team.secret, 'words of somebody in a hurry');
      await expect.poll(() => eventOf(id), { timeout: 10_000 }).toBeDefined();
    }).toPass({ timeout: 45_000 });
    await areNot(team.secret, 'amber words of nobody');

    await signIn(page, people().admin);
    await sets('org', ours.org, allows('full'), { ...LOGS_NOTHING, content: 'full' });
    const read = await policyOf(page, 'org', ours.org);
    await expect(isSet(read)).toBeChecked();
    await expect(content(read)).toHaveValue('full');
    await areKept(team.secret, 'bronze words of the team');

    // The team cannot have more than its organization allows, and is not told so.
    await sets('team', team.id, allows('full'), { ...LOGS_NOTHING, content: 'full' });
    await sets('org', ours.org, allows('none'), LOGS_NOTHING);
    await areNot(team.secret, 'cobalt words of the team');

    // But less.
    await sets('org', ours.org, allows('full'), { ...LOGS_NOTHING, content: 'full' });
    await sets('team', team.id, allows('none'), LOGS_NOTHING);
    await areNot(team.secret, 'denim words of the team');
    await areKept(beside.secret, 'emerald words of the team beside');

    await sets('team', team.id, (form) => isSet(form).uncheck(), null);
    await areKept(team.secret, 'fuchsia words of the team');
    await sets('org', ours.org, (form) => isSet(form).uncheck(), null);
    await areNot(team.secret, 'golden words of the team');
  } finally {
    await done(admin, 'DELETE', `/admin/v1/integrations/${destination}`);
  }
});

proves(POLICIES, 'a_policy_is_refused_when_it_is_wrong_and_to_whoever_may_not_write_it', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { org_id, team_id } = people().team_admin;
  const [org, team] = [policyPath('org', org_id), policyPath('team', team_id)];
  await unchanged('organizations', { id: uuid(org_id) }, () =>
    unchanged('teams', { id: uuid(team_id) }, async () => {
      await signIn(page, people().admin);
      for (const [path, typed] of [
        ['header_allowlist', 'user-agent\nauthorization'],
        ['retention_days', '3651'],
      ] as const) {
        const form = await policyOf(page, 'org', org_id);
        await isSet(form).check();
        await control(form, 'textbox', 'logging_policy', path).fill(typed);
        const { status, body } = await save(form, org);
        expect([status, body.error.code], path).toEqual([422, 'invalid_logging_policy']);
        await expect(form.getByRole('alert').first()).toBeVisible();
        await expect(form.getByRole('status').filter({ hasText: text('kit.saved') })).toHaveCount(0);
      }
      const nobody = policyPath('org', ulid(randomUUID()));
      await refused(admin, 'GET', nobody, 404, 'not_found');
      await refused(admin, 'PUT', nobody, 404, 'not_found', { body: LOGS_NOTHING });

      await each(['platform_viewer'], async (as) => {
        for (const path of [org, team]) {
          expect((await done(as, 'GET', path)).policy).toBeNull();
          await refused(as, 'PUT', path, 403, 'forbidden', { body: LOGS_NOTHING });
        }
      });
      await each(['member', 'billing_admin'], async (as) => {
        for (const path of [org, team]) {
          await refused(as, 'GET', path, 404, 'not_found');
          await refused(as, 'PUT', path, 404, 'not_found', { body: LOGS_NOTHING });
        }
      });
      await each(['team_admin'], (as) => refused(as, 'PUT', org, 404, 'not_found', { body: LOGS_NOTHING }));
    }),
  );
  const elsewhereOrg = people().other_org.org_id;
  await unchanged('organizations', { id: uuid(elsewhereOrg) }, () =>
    each(['org_admin'], (as) => refused(as, 'PUT', policyPath('org', elsewhereOrg), 404, 'not_found', { body: LOGS_NOTHING })),
  );

  // Who administers the one or the other writes it, though none of them can open this page.
  for (const [who, path, table, id] of [
    ['org_admin', org, 'organizations', org_id],
    ['team_admin', team, 'teams', team_id],
  ] as const) {
    await each([who], async (as) => {
      await done(as, 'PUT', path, { body: { ...LOGS_NOTHING, retention_days: 3 } });
      expect((await row(table, { id: uuid(id) }))['logging_policy']).toEqual({ ...LOGS_NOTHING, retention_days: 3 });
      await done(as, 'PUT', path, { body: null });
      expect((await row(table, { id: uuid(id) }))['logging_policy']).toBeNull();
    });
  }

  await become(page, people().platform_viewer);
  const shown = await policyOf(page, 'org', org_id);
  await onlyShows(shown, isSet(shown));
});

/** What the page has no form for: the settings of the log of requests of one organization or of one team. */
const loggingOf = (org: string, team?: string): string => `${LOGGING_PATH}?org_id=${org}${team === undefined ? '' : `&team_id=${team}`}`;

proves(POLICIES, 'what_is_kept_of_requests_is_only_ever_tightened_below_the_platform', async () => {
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'ap-overrides');
  const ours = await outfit(admin, 'ap-overrides', 2, model);
  const [team, beside] = [teamOf(ours, 0), teamOf(ours, 1)];
  const asks = (secret: string) => () => call(secret, '/v1/chat/completions', { model: model.name, messages: [{ role: 'user', content: 'hello' }] });
  const everything = { ...KEEPS_LITTLE, body_mode: 'all' };
  await store(admin, LOGGING_PATH, everything);
  try {
    await askedUntil(asks(team.secret), { body_stored: true });

    await store(admin, loggingOf(ours.org), { ...everything, max_body_bytes: 1024 });
    const stored = await row('settings', { namespace: LOGGING_NAME, owner_org: uuid(ours.org), owner_team: null });
    expect(stored['value']).toEqual({ ...everything, max_body_bytes: 1024 });
    expect((await settingRow(LOGGING_NAME))['value']).toEqual(everything);

    // Neither has more than what is above it: the platform, then the organization.
    await unchanged('settings', { namespace: LOGGING_NAME }, async () => {
      const { version } = await done(admin, 'GET', loggingOf(ours.org));
      for (const [path, wider] of [
        ['body_retention_days', { body_retention_days: 8 }],
        ['max_body_bytes', { max_body_bytes: 65537 }],
        ['store_upstream_request', { store_upstream_request: true }],
      ] as const) {
        const { status, body } = await send(admin, 'PUT', loggingOf(ours.org), { version, body: { ...everything, ...wider } });
        expect([status, body.error.code, body.error.details.fields]).toEqual([
          422,
          'validation_failed',
          [{ path, reason: 'an override may only tighten the policy above it' }],
        ]);
      }
      const wide = await send(admin, 'PUT', loggingOf(ours.org, team.id), { body: { ...everything, max_body_bytes: 1025 } });
      expect([wide.status, wide.body.error.details.fields[0].path]).toEqual([422, 'max_body_bytes']);
      const foreign = loggingOf(people().other_org.org_id, team.id);
      await refused(admin, 'PUT', foreign, 404, 'not_found', { body: KEEPS_LITTLE });
      await each(['platform_viewer', 'org_admin', 'member', 'billing_admin'], (as) =>
        refused(as, 'PUT', loggingOf(ours.org), 403, 'forbidden', { version, body: KEEPS_LITTLE }),
      );
    });

    await store(admin, loggingOf(ours.org, team.id), { ...KEEPS_LITTLE, max_body_bytes: 1024 });
    await askedUntil(asks(team.secret), { body_stored: false });
    expect(await logOf(await asks(beside.secret)())).toMatchObject({ body_stored: true });

    // The organization takes it from every team, whatever was allowed before.
    await store(admin, loggingOf(ours.org), { ...KEEPS_LITTLE, max_body_bytes: 1024 });
    await askedUntil(asks(beside.secret), { body_stored: false });
    await store(admin, loggingOf(ours.org), { ...everything, max_body_bytes: 1024 });
    await store(admin, loggingOf(ours.org, team.id), { ...everything, max_body_bytes: 1024 });
    await askedUntil(asks(beside.secret), { body_stored: true });
    await askedUntil(asks(team.secret), { body_stored: true });
  } finally {
    await store(admin, LOGGING_PATH, KEEPS_LITTLE);
  }
});

const WEB = 'admin-panel/settings_read_write';
const WEB_FN = 'settings_read_write';
const WEB_NAME = 'websearch-interception';
const WEB_PATH = '/admin/v1/settings/websearch-interception';
const WEB_TOOL = 'litellm_web_search';
const NO_SEARCHES: Row = { enabled: false, search_tool_name: null };

/** What a provider answers when its model wants the web searched for `query`. */
const wantsSearch = (query: string): Answer => ({
  json: {
    id: 'chatcmpl-2',
    object: 'chat.completion',
    created: 1,
    model: 'gpt-4o',
    choices: [
      {
        index: 0,
        message: {
          role: 'assistant',
          content: null,
          tool_calls: [{ id: `call-${query}`, type: 'function', function: { name: WEB_TOOL, arguments: JSON.stringify({ query }) } }],
        },
        finish_reason: 'tool_calls',
      },
    ],
    usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
  },
});

/** The tool as a client names it that knows of the gateway, and as one asks its provider for it. */
const OWN_TOOL: Row = {
  type: 'function',
  function: { name: WEB_TOOL, parameters: { type: 'object', properties: { of_the_client: { type: 'string' } } } },
};
const NATIVE_TOOL: Row = { type: 'web_search' };
const QUESTION: Row = { role: 'user', content: 'What is new?' };
const ORDER: Row = { role: 'system', content: 'Be brief.' };

proves(WEB, 'a_search_of_the_web_is_done_by_the_gateway_only_as_the_settings_say', async (page) => {
  test.setTimeout(240_000);
  const admin = await sessionOf(people().admin);
  const model = await makeModel(admin, 'ap-web', await standIn());
  const { secret } = await makeKey(await sessionOf(people().org_admin), 'ap-web');
  const { id: credential_id } = await done(admin, 'POST', '/admin/v1/credentials', {
    body: { owner_org_id: null, name: 'ap-web-search', kind: 'api_key', payload: { api_key: randomUUID() } },
  });
  // Nobody listens there: a search fails at its provider, and the model is told so.
  const { id: tool } = await done(admin, 'POST', '/admin/v1/search-tools', {
    body: { name: 'ap_web', owner_org_id: null, provider: 'tavily', credential_id, params: { api_base: 'https://127.0.0.1:1' } },
  });

  /** One chat of `messages` that offers `offered` to the model, whose provider answers `answers`: what the client
   * gets, and what the provider was asked. */
  const asks = async (offered: Row, answers: Answer[], messages: Row[] = [QUESTION]): Promise<{ reply: Reply; asked: Row[] }> => {
    await settled();
    const before = (await model.provider.asked()).length;
    await model.provider.answers(...answers);
    const reply = await call(secret, '/v1/chat/completions', {
      model: model.name,
      messages,
      tools: [offered],
    });
    return { reply, asked: (await model.provider.asked()).slice(before).map((one) => one.json as Row) };
  };
  /** The search is left to the client: the model is asked once, with the tool as it was offered. */
  const leavesItAlone = async (): Promise<void> => {
    const { reply, asked } = await asks(OWN_TOOL, [wantsSearch('the news')]);
    expect(reply.status, JSON.stringify(reply.body)).toBe(200);
    expect(asked).toHaveLength(1);
    expect(asked[0]?.['tools']).toEqual([OWN_TOOL]);
    expect(reply.body.choices[0]).toMatchObject({ finish_reason: 'tool_calls', message: { tool_calls: [{ function: { name: WEB_TOOL } }] } });
  };
  /** Saves what `change` makes of the form; the settings are `due` from then on, wherever they are read. */
  const sets = async (due: Row, change: (form: Locator) => Promise<void>): Promise<void> => {
    const form = await settingsOf(page, WEB_FN);
    await change(form);
    await kept(form, WEB_PATH);
    expect((await settingRow(WEB_NAME))['value']).toEqual(due);
    expect((await done(admin, 'GET', WEB_PATH)).value).toEqual(due);
  };
  const field = (form: Locator, path: string) => control(form, 'textbox', 'websearch', path);
  const enabled = (form: Locator) => control(form, 'checkbox', 'websearch', 'enabled');
  const listed = (form: Locator) =>
    form.getByRole('checkbox', { name: `${text('kit.setList')} ${text('settings.websearch.enabled_providers')}`, exact: true });

  await signIn(page, people().admin);
  try {
    await leavesItAlone();

    const on = { enabled: true, enabled_providers: ['openai'], search_tool_name: 'ap_web', max_agentic_loops: 1 };
    await sets(on, async (form) => {
      await enabled(form).check();
      await field(form, 'search_tool_name').fill('ap_web');
      await listed(form).check();
      await field(form, 'enabled_providers').fill('openai');
      await field(form, 'max_agentic_loops').fill('1');
    });
    const again = await settingsOf(page, WEB_FN);
    await expect(enabled(again)).toBeChecked();
    await expect(field(again, 'search_tool_name')).toHaveValue('ap_web');
    await expect(field(again, 'enabled_providers')).toHaveValue('openai');
    await expect(field(again, 'max_agentic_loops')).toHaveValue('1');

    // The search is the caller's own: with a tool that is not theirs the whole call is refused.
    const closed = (await asks(OWN_TOOL, [wantsSearch('the news')])).reply;
    expect([closed.status, closed.body.error.code]).toEqual([403, 'search_tool_not_allowed']);
    await done(admin, 'POST', `/admin/v1/search-tools/${tool}/grants`, { body: { kind: 'org', id: people().org_admin.org_id } });

    const chats: [Row, Row[]][] = [
      [OWN_TOOL, [QUESTION]],
      [NATIVE_TOOL, [ORDER, QUESTION]],
    ];
    for (const [offered, messages] of chats) {
      const { reply, asked } = await asks(offered, [wantsSearch('the news'), chatAnswer('Nothing is new.')], messages);
      expect(reply.status, JSON.stringify(reply.body)).toBe(200);
      expect(reply.body.choices).toMatchObject([{ finish_reason: 'stop', message: { content: 'Nothing is new.' } }]);
      expect(asked).toHaveLength(2);
      for (const one of asked) {
        expect(one['tools']).toMatchObject([{ type: 'function', function: { name: WEB_TOOL, parameters: { required: ['query'] } } }]);
      }
      expect(asked[1]?.['messages']).toMatchObject([
        ...messages,
        { role: 'assistant', tool_calls: [{ id: 'call-the news' }] },
        { role: 'tool', tool_call_id: 'call-the news', content: 'Search failed: unavailable' },
      ]);
    }
    // What a chat says besides makes no difference to who searches.
    const plain = await asks(NATIVE_TOOL, [chatAnswer('Nothing is new.')]);
    expect(plain.asked[0]?.['tools']).toMatchObject([{ type: 'function', function: { name: WEB_TOOL } }]);

    // A model that never stops searching is asked again as often as is set, and its last wish is not passed on.
    const restless = [wantsSearch('one'), wantsSearch('two'), wantsSearch('three'), wantsSearch('four')];
    const once = await asks(OWN_TOOL, restless.slice(0, 2));
    expect(once.asked).toHaveLength(2);
    expect(once.reply.body.choices[0].finish_reason).toBe('stop');
    expect(once.reply.body.choices[0].message.tool_calls ?? []).toEqual([]);
    await sets({ ...on, max_agentic_loops: 3 }, (form) => field(form, 'max_agentic_loops').fill('3'));
    expect((await asks(OWN_TOOL, restless)).asked).toHaveLength(4);

    // For the models of no provider at all.
    await sets({ ...on, enabled_providers: [], max_agentic_loops: 3 }, (form) => field(form, 'enabled_providers').fill(''));
    await leavesItAlone();
    await sets({ ...on, max_agentic_loops: 3 }, (form) => field(form, 'enabled_providers').fill('openai'));
    expect((await asks(OWN_TOOL, [wantsSearch('the news'), chatAnswer()])).asked).toHaveLength(2);

    await sets({ ...on, enabled: false, max_agentic_loops: 3 }, (form) => enabled(form).uncheck());
    await leavesItAlone();
  } finally {
    await store(admin, WEB_PATH, NO_SEARCHES);
    await done(admin, 'DELETE', `/admin/v1/search-tools/${tool}`);
  }
});

proves(WEB, 'settings_that_make_no_sense_or_come_late_or_of_somebody_else_are_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await store(admin, WEB_PATH, NO_SEARCHES);
  try {
    await signIn(page, people().admin);
    let form = await settingsOf(page, WEB_FN);
    const field = (path: string) => control(form, 'textbox', 'websearch', path);
    const enabled = () => control(form, 'checkbox', 'websearch', 'enabled');
    const refusesAt = async (path: string, why: RegExp): Promise<void> => {
      const { status, body } = await save(form, WEB_PATH);
      expect([status, body.error.code]).toEqual([422, 'validation_failed']);
      expect(body.error.details.fields.map((one: Row) => one['path'])).toEqual([path]);
      await expect(field(path)).toHaveAccessibleDescription(why);
    };
    await unchanged('settings', { namespace: WEB_NAME }, async () => {
      await enabled().check();
      await refusesAt('search_tool_name', /is required when interception is enabled/);
      await field('search_tool_name').fill('ap_web');
      for (const loops of ['0', '11']) {
        await field('max_agentic_loops').fill(loops);
        await refusesAt('max_agentic_loops', /must be 1 to 10/);
      }
      const { version } = await done(admin, 'GET', WEB_PATH);
      const body = { enabled: true, search_tool_name: 'ap_web' };
      await refused(admin, 'PUT', WEB_PATH, 428, 'precondition_required', { body });
      await refused(admin, 'PUT', WEB_PATH, 422, 'validation_failed', { version, body: { ...body, enabled_providers: [''] } });
      await each(['platform_viewer', ...OUTSIDERS], (as) => refused(as, 'PUT', WEB_PATH, 403, 'forbidden', { version, body }));
    });

    form = await settingsOf(page, WEB_FN);
    await store(admin, WEB_PATH, { ...NO_SEARCHES, search_tool_name: 'ap_faster' });
    await field('search_tool_name').fill('ap_slower');
    await unchanged('settings', { namespace: WEB_NAME }, () => loadsLatest(form, WEB_PATH));
    await expect(field('search_tool_name')).toHaveValue('ap_faster');

    await become(page, people().platform_viewer);
    form = await settingsOf(page, WEB_FN);
    await expect(field('search_tool_name')).toHaveValue('ap_faster');
    await onlyShows(form, enabled(), field('search_tool_name'));
  } finally {
    await store(admin, WEB_PATH, NO_SEARCHES);
  }
});

const GUARD = 'admin-panel/scim_guard_approve_reset';
const GUARD_FN = 'scim_guard_approve_reset';
const PROVIDERS = '/admin/v1/identity-providers';
const guardPath = (id: string): string => `${PROVIDERS}/${id}/scim-guard`;
const guardRow = (id: string): Promise<Row> => row('scim_change_guard', { provider_id: uuid(id) });

interface Directory {
  id: string;
  /** Somebody else's directory of people, which writes who comes and goes. */
  client: APIRequestContext;
  /** The people it has brought. */
  users: string[];
}

/** An identity provider called `name` that is told of its people over SCIM, `count` of them so far. No more than two
 * may be taken away within a quarter of an hour. */
async function directoryOfPeople(admin: APIRequestContext, name: string, owner_org: string | null, count: number): Promise<Directory> {
  const { id } = await done(admin, 'POST', PROVIDERS, {
    body: { owner_org, name, kind: 'scim', max_role: 'member', config: { guard: { threshold_min: 2 } } },
  });
  const { token } = await done(admin, 'POST', `${PROVIDERS}/${id}/scim-tokens`, { body: {} });
  const client = await request.newContext({
    extraHTTPHeaders: { authorization: `Bearer ${String(token)}`, 'content-type': 'application/scim+json' },
  });
  await expect.poll(async () => (await send(client, 'GET', '/scim/v2/Users')).status).toBe(200);
  const users: string[] = [];
  for (let n = 0; n < count; n += 1) {
    const { status, body } = await comes(client, `${name}-${n}@panel.test`);
    expect(status, JSON.stringify(body)).toBe(201);
    users.push(body.id);
  }
  return { id, client, users };
}

const comes = (client: APIRequestContext, userName: string): Promise<Reply> =>
  send(client, 'POST', '/scim/v2/Users', { body: { schemas: ['urn:ietf:params:scim:schemas:core:2.0:User'], userName, active: true } });

/** The directory says that its person `at` has left. */
async function leaves({ client, users }: Directory, at: number): Promise<{ reply: Reply; state: unknown }> {
  const id = users[at];
  if (id === undefined) throw new Error(`there is no person ${at}`);
  const reply = await send(client, 'PATCH', `/scim/v2/Users/${id}`, {
    body: {
      schemas: ['urn:ietf:params:scim:api:messages:2.0:PatchOp'],
      Operations: [{ op: 'replace', path: 'active', value: false }],
    },
  });
  return { reply, state: (await row('users', { id: uuid(id) }))['status'] };
}

/** The guard of the provider `id` on the page, read anew. */
async function guardOf(page: Page, id: string): Promise<Locator> {
  const section = await opened(page, GUARD_FN);
  await choose(section, text('fields.idp_id'), id);
  await expect(section.locator('dl')).toBeVisible();
  return section;
}

/** What `section` says of the guard comes to be `due`. */
const saysOfGuard = (section: Locator, due: Row): Promise<void> =>
  expect.poll(async () => Object.fromEntries((await cardFigures(section)).map(({ column, value }) => [column, value]))).toMatchObject(due);

/** Sends the form of `action` on the guard of the provider `id`. */
async function sends(section: Locator, action: 'approve' | 'reset', id: string, until?: string): Promise<{ form: Locator; status: number; body: Reply['body'] }> {
  const form = formOf(await openCreate(section, action), action);
  if (until !== undefined) await fieldOf(form, 'until').fill(until);
  const { status, body } = await wrote(section.page(), `${guardPath(id)}/${action}`, () => press(form, action));
  return { form, status, body };
}

/** The moment `at`, of whole seconds that are not the first of a minute, as the clock of the browser has it. */
const clockOf = (page: Page, at: number): Promise<string> =>
  page.evaluate((ms) => new Date(ms - new Date(ms).getTimezoneOffset() * 60_000).toISOString().slice(0, 19), at);

/** The next such moment that is no less than `seconds` away. */
function inSeconds(seconds: number): number {
  const at = Math.ceil(Date.now() / 1000) + seconds;
  return (at % 60 === 0 ? at + 1 : at) * 1000;
}

proves(GUARD, 'a_burst_of_leavers_is_stopped_until_it_is_approved_or_the_guard_is_reset', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const directory = await directoryOfPeople(admin, 'ap-guard', null, 7);
  const { id, client } = directory;
  const none = text('kit.none');
  const goes = async (at: number): Promise<void> => {
    const { reply, state } = await leaves(directory, at);
    expect([reply.status, reply.body.active, state], JSON.stringify(reply.body)).toEqual([200, false, 'scim_deactivated']);
  };
  const isStopped = async (at: number): Promise<void> => {
    const { reply, state } = await leaves(directory, at);
    expect([reply.status, state], JSON.stringify(reply.body)).toEqual([503, 'active']);
    const wait = Number(reply.headers['retry-after']);
    expect(wait).toBeGreaterThanOrEqual(1);
    expect(wait).toBeLessThanOrEqual(900);
  };
  try {
    await goes(0);
    await goes(1);
    await signIn(page, people().admin);
    await saysOfGuard(await guardOf(page, id), { 'In window': '2', 'Tripped at': none, 'Approved until': none });

    await isStopped(2);
    const tripped = await guardRow(id);
    expect(tripped['tripped_at']).not.toBeNull();
    const told = await done(admin, 'GET', guardPath(id));
    expect(told).toMatchObject({ in_window: 2, approved_until: null });
    expect(Date.parse(told.tripped_at)).toBe(Date.parse(String(tripped['tripped_at'])));
    // Only leaving is stopped.
    expect((await send(client, 'GET', '/scim/v2/Users')).status).toBe(200);
    expect((await comes(client, 'ap-guard-late@panel.test')).status).toBe(201);
    let section = await guardOf(page, id);
    await saysOfGuard(section, { 'In window': '2', 'Tripped at': told.tripped_at, 'Approved until': none });

    // An approval lets them leave until it is over, and no longer.
    const until = inSeconds(40);
    expect((await sends(section, 'approve', id, await clockOf(page, until))).status).toBe(204);
    const approved = await guardRow(id);
    expect([Date.parse(String(approved['approved_until'])), approved['tripped_at']]).toEqual([until, null]);
    expect(approved).toEqual({ ...tripped, approved_until: approved['approved_until'], tripped_at: null });
    await saysOfGuard(section, { 'In window': '2', 'Tripped at': none });
    expect(Date.parse((await done(admin, 'GET', guardPath(id))).approved_until)).toBe(until);
    expect(await rows('audit_log', { action: 'scim.guard.approve', target_id: id })).toHaveLength(1);
    await goes(2);
    await goes(3);
    await expect.poll(() => Date.now(), { timeout: 60_000 }).toBeGreaterThan(until + 1000);
    await isStopped(4);
    section = await guardOf(page, id);
    await saysOfGuard(section, { 'In window': '4', 'Tripped at': (await done(admin, 'GET', guardPath(id))).tripped_at });

    // A reset forgets who has left.
    expect((await sends(section, 'reset', id)).status).toBe(204);
    expect(await guardRow(id)).toEqual({ ...tripped, buckets: {}, tripped_at: null, approved_until: null });
    await saysOfGuard(section, { 'In window': '0', 'Tripped at': none, 'Approved until': none });
    expect(await rows('audit_log', { action: 'scim.guard.reset', target_id: id })).toHaveLength(1);
    await goes(4);
    await goes(5);
    await isStopped(6);
  } finally {
    await client.dispose();
    await done(admin, 'DELETE', `${PROVIDERS}/${id}`);
  }
});

proves(GUARD, 'an_approval_that_is_out_of_range_or_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const ofAll = await directoryOfPeople(admin, 'ap-guard-refused', null, 1);
  // The addresses of an organization have to be proven to be its own first: nobody is in this one.
  const ofOrg = await directoryOfPeople(admin, 'ap-guard-org', people().org_admin.org_id, 0);
  const soon = () => ({ until: new Date(inSeconds(600)).toISOString() });
  try {
    expect((await leaves(ofAll, 0)).reply.status).toBe(200);
    const held = { provider_id: uuid(ofAll.id) };
    await unchanged('scim_change_guard', held, async () => {
      await signIn(page, people().admin);
      for (const at of [inSeconds(-3600), inSeconds(25 * 3600)]) {
        const { form, status, body } = await sends(await guardOf(page, ofAll.id), 'approve', ofAll.id, await clockOf(page, at));
        expect([status, body.error.code]).toEqual([400, 'invalid_request']);
        await expect(form.getByRole('alert').filter({ hasText: 'approval out of range' })).toBeVisible();
      }
      const nobody = guardPath(ulid(randomUUID()));
      await refused(admin, 'GET', nobody, 404, 'not_found');
      await refused(admin, 'POST', `${nobody}/approve`, 404, 'not_found', { body: soon() });
      await refused(admin, 'POST', `${nobody}/reset`, 404, 'not_found');
      await each(['platform_viewer', ...OUTSIDERS], async (as, who) => {
        if (who === 'platform_viewer') expect(await done(as, 'GET', guardPath(ofAll.id))).toMatchObject({ in_window: 1 });
        else await refused(as, 'GET', guardPath(ofAll.id), 403, 'forbidden');
        await refused(as, 'POST', `${guardPath(ofAll.id)}/approve`, 403, 'forbidden', { body: soon() });
        await refused(as, 'POST', `${guardPath(ofAll.id)}/reset`, 403, 'forbidden');
      });
    });

    // Who administers an organization watches over its own provider, and is told of no other.
    await each(['org_admin'], async (as) => {
      const told = (await everyItem(as, PROVIDERS)).map(({ id }) => id);
      expect([told.includes(ofOrg.id), told.includes(ofAll.id)]).toEqual([true, false]);
    });
    await become(page, people().org_admin);
    const until = inSeconds(600);
    const own = await guardOf(page, ofOrg.id);
    expect((await sends(own, 'approve', ofOrg.id, await clockOf(page, until))).status).toBe(204);
    expect(Date.parse(String((await guardRow(ofOrg.id))['approved_until']))).toBe(until);
    expect((await sends(await guardOf(page, ofOrg.id), 'reset', ofOrg.id)).status).toBe(204);
    expect((await guardRow(ofOrg.id))['approved_until']).toBeNull();

    await become(page, people().platform_viewer);
    const section = await guardOf(page, ofAll.id);
    await saysOfGuard(section, { 'In window': '1' });
    for (const action of ['approve', 'reset']) {
      await expect(page.getByRole('button', { name: text(`actions.${action}`), exact: true }).filter({ visible: true })).toHaveCount(0);
    }
  } finally {
    for (const { id, client } of [ofAll, ofOrg]) {
      await client.dispose();
      await done(admin, 'DELETE', `${PROVIDERS}/${id}`);
    }
  }
});

const AUTH = '/admin/v1/platform-settings/auth';
/** What goes for signing in where nobody ever set anything. */
const STANDARD = {
  ip_allowlist: null,
  login_ip_allowlist: null,
  password_policy: {
    min_len: 12,
    hibp: false,
    require_lowercase: false,
    require_uppercase: false,
    require_numbers: false,
    require_special_characters: false,
  },
  login_throttle: { max_failures: 10, window_s: 60, ban_s: 300 },
  session: { idle_s: 28_800, absolute_s: 86_400 },
  admin_only_routes: [],
};
const authRow = (): Promise<Row> => row('platform_settings', { id: 1 });

/** Has the standard settings of signing in go, but for what of them is `changed`. */
async function setsAuth(admin: APIRequestContext, changed: Row = {}): Promise<void> {
  const { version } = await done(admin, 'GET', AUTH);
  await done(admin, 'PATCH', AUTH, { version, body: { ...STANDARD, ...changed } });
  expect((await done(admin, 'GET', AUTH)).settings).toEqual({ ...STANDARD, ...changed });
}

/** Saves `form`, which sends `patch` and nothing else: the settings are the standard ones after it, but for what
 * of them is `changed`. */
async function changesAuth(admin: APIRequestContext, form: Locator, patch: Row, changed: Row = {}): Promise<void> {
  const { auth: _held, ...before } = await authRow();
  expect(await kept(form, AUTH)).toEqual(patch);
  const { auth, ...after } = await authRow();
  expect(auth).toEqual({ ...STANDARD, ...changed });
  expect(after['version']).toBe(Number(before['version']) + 1);
  expect(steady(after)).toEqual(steady(before));
  expect((await done(admin, 'GET', AUTH)).settings).toEqual({ ...STANDARD, ...changed });
}

/** The gateway refuses the value of each path in `wrong` by the name of its field, and keeps what it has. */
async function refusesAuth(page: Page, fn: string, wrong: readonly (readonly [Record<string, string>, string])[]): Promise<void> {
  await unchanged('platform_settings', { id: 1 }, async () => {
    for (const [values, field] of wrong) {
      const form = await settingsOf(page, fn);
      for (const [path, value] of Object.entries(values)) await control(form, 'textbox', 'auth', path).fill(value);
      const { status, body } = await save(form, AUTH);
      expect([status, body.error.code], JSON.stringify(values)).toEqual([400, 'invalid_request']);
      await expect(form.getByRole('alert')).toContainText(field);
      await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toHaveCount(0);
    }
  });
}

/** Nobody but the administrator of the whole gateway writes how one signs in, and who may not see it reads nothing of
 * it either. */
async function guardsAuth(admin: APIRequestContext, body: Row): Promise<void> {
  const { version } = await done(admin, 'GET', AUTH);
  await unchanged('platform_settings', { id: 1 }, async () => {
    await each(['platform_viewer', ...OUTSIDERS], async (as, who) => {
      if (who === 'platform_viewer') expect((await done(as, 'GET', AUTH)).version).toBe(version);
      else await refused(as, 'GET', AUTH, 403, 'forbidden');
      await refused(as, 'PATCH', AUTH, 403, 'forbidden', { version, body });
    });
    await refused(admin, 'PATCH', AUTH, 428, 'precondition_required', { body });
    await refused(admin, 'PATCH', AUTH, 409, 'version_conflict', { version: Number(version) - 1, body });
  });
}

/** One try to sign in, from the address `from` if there is one. */
async function signsIn(email: string, password: string, from?: string): Promise<Reply> {
  const as = await request.newContext(from === undefined ? {} : { extraHTTPHeaders: { 'x-forwarded-for': from } });
  try {
    return await send(as, 'POST', '/auth/v1/local/login', { body: { email, password } });
  } finally {
    await as.dispose();
  }
}

const SESSIONS = 'admin-panel/session_limits';
const SESSIONS_FN = 'session_limits';

/** For how many minutes a session that begins now is good at most. */
async function minutesGiven(who: Credentials): Promise<number> {
  const at = Date.now();
  const { status, body } = await signsIn(who.email, who.password);
  expect(status, JSON.stringify(body)).toBe(200);
  return Math.round((Date.parse(body.expires_at) - at) / 60_000);
}

proves(SESSIONS, 'a_session_is_good_for_as_long_as_is_set', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await setsAuth(admin);
  try {
    await expect.poll(() => minutesGiven(people().member)).toBe(1440);
    await signIn(page, people().admin);
    let form = await settingsOf(page, SESSIONS_FN);
    await expect(control(form, 'textbox', 'auth', 'session.idle_s')).toHaveValue('28800');
    await expect(control(form, 'textbox', 'auth', 'session.absolute_s')).toHaveValue('86400');
    await control(form, 'textbox', 'auth', 'session.idle_s').fill('600');
    await control(form, 'textbox', 'auth', 'session.absolute_s').fill('3600');
    const session = { idle_s: 600, absolute_s: 3600 };
    await changesAuth(admin, form, { session }, { session });
    await expect.poll(() => minutesGiven(people().member)).toBe(60);

    // Whoever is in the middle of something goes on with it.
    form = await settingsOf(page, SESSIONS_FN);
    await expect(control(form, 'textbox', 'auth', 'session.idle_s')).toHaveValue('600');
    await expect(control(form, 'textbox', 'auth', 'session.absolute_s')).toHaveValue('3600');
    await control(form, 'textbox', 'auth', 'session.idle_s').fill('28800');
    await control(form, 'textbox', 'auth', 'session.absolute_s').fill('86400');
    await changesAuth(admin, form, { session: STANDARD.session });
    await expect.poll(() => minutesGiven(people().member)).toBe(1440);
  } finally {
    await setsAuth(admin);
  }
});

proves(SESSIONS, 'limits_that_make_no_sense_or_come_late_or_of_somebody_else_are_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await setsAuth(admin);
  try {
    await signIn(page, people().admin);
    await refusesAuth(page, SESSIONS_FN, [
      [{ 'session.idle_s': '299' }, 'idle_s'],
      [{ 'session.idle_s': '7200', 'session.absolute_s': '7199' }, 'absolute_s'],
      [{ 'session.absolute_s': '2592001' }, 'absolute_s'],
    ]);

    const form = await settingsOf(page, SESSIONS_FN);
    await setsAuth(admin, { session: { idle_s: 900, absolute_s: 7200 } });
    await control(form, 'textbox', 'auth', 'session.idle_s').fill('1200');
    await unchanged('platform_settings', { id: 1 }, () => loadsLatest(form, AUTH));
    await expect(control(form, 'textbox', 'auth', 'session.idle_s')).toHaveValue('900');
    // The bounds themselves are taken.
    await control(form, 'textbox', 'auth', 'session.idle_s').fill('300');
    await control(form, 'textbox', 'auth', 'session.absolute_s').fill('2592000');
    const session = { idle_s: 300, absolute_s: 2_592_000 };
    await changesAuth(admin, form, { session }, { session });

    await guardsAuth(admin, { session: { idle_s: 900 } });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, SESSIONS_FN);
    await onlyShows(
      shown,
      control(shown, 'textbox', 'auth', 'session.idle_s'),
      control(shown, 'textbox', 'auth', 'session.absolute_s'),
    );
  } finally {
    await setsAuth(admin);
  }
});

const THROTTLE = 'admin-panel/login_throttle_and_password_policy';
const THROTTLE_FN = 'login_throttle_and_password_policy';
const WRONG = [401, 'invalid_credentials'];
const SHUT_OUT = [429, 'throttled'];

/** An address nobody has signed in from yet. */
const newAddress = (): string => `2001:db8:${randomUUID().slice(0, 4)}:${randomUUID().slice(0, 4)}::1`;

/** What somebody there is not is answered with who signs in from `from`. */
async function guesses(from: string): Promise<unknown[]> {
  const { status, body } = await signsIn(`${randomUUID()}@panel.test`, randomUUID(), from);
  return [status, body.code];
}

const lowercase = (length: number): string =>
  Array.from({ length }, () => String.fromCharCode(97 + randomInt(26))).join('');

proves(THROTTLE, 'wrong_passwords_shut_an_address_out_as_soon_and_as_long_as_is_set', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const who = people().member;
  /** Three wrong passwords and the right one after them, all of them from one address. */
  const threeAndTheRightOne = async () => {
    const from = newAddress();
    const answers = [await guesses(from), await guesses(from), await guesses(from)];
    return [...answers, (await signsIn(who.email, who.password, from)).status];
  };
  await setsAuth(admin);
  try {
    await expect.poll(threeAndTheRightOne, { timeout: 40_000 }).toEqual([WRONG, WRONG, WRONG, 200]);
    await signIn(page, people().admin);
    let form = await settingsOf(page, THROTTLE_FN);
    const fills = async (values: Record<string, number>) => {
      for (const [name, value] of Object.entries(values)) {
        await control(form, 'textbox', 'auth', `login_throttle.${name}`).fill(String(value));
      }
    };
    const login_throttle = { max_failures: 2, window_s: 90, ban_s: 30 };
    await fills(login_throttle);
    await changesAuth(admin, form, { login_throttle }, { login_throttle });
    await expect
      .poll(async () => {
        const from = newAddress();
        return [await guesses(from), await guesses(from)];
      })
      .toEqual([WRONG, SHUT_OUT]);

    const from = newAddress();
    expect(await guesses(from)).toEqual(WRONG);
    const since = Date.now();
    const second = await signsIn(who.email, randomUUID(), from);
    expect([second.status, second.body.code]).toEqual(SHUT_OUT);
    expect(Number(second.headers['retry-after'])).toBeGreaterThanOrEqual(1);
    expect(Number(second.headers['retry-after'])).toBeLessThanOrEqual(30);
    // The right password is of no use there, and of use everywhere else.
    const right = await signsIn(who.email, who.password, from);
    expect([right.status, right.body.code]).toEqual(SHUT_OUT);
    expect((await signsIn(who.email, who.password, newAddress())).status).toBe(200);
    await expect
      .poll(async () => (await signsIn(who.email, who.password, from)).status, { timeout: 45_000, intervals: [1_000] })
      .toBe(200);
    expect(Date.now() - since).toBeGreaterThanOrEqual(29_000);

    form = await settingsOf(page, THROTTLE_FN);
    await expect(control(form, 'textbox', 'auth', 'login_throttle.max_failures')).toHaveValue('2');
    await expect(control(form, 'textbox', 'auth', 'login_throttle.window_s')).toHaveValue('90');
    await expect(control(form, 'textbox', 'auth', 'login_throttle.ban_s')).toHaveValue('30');
    await fills(STANDARD.login_throttle);
    await changesAuth(admin, form, { login_throttle: STANDARD.login_throttle });
    await expect.poll(threeAndTheRightOne, { timeout: 40_000 }).toEqual([WRONG, WRONG, WRONG, 200]);
  } finally {
    await setsAuth(admin);
  }
});

proves(THROTTLE, 'a_new_password_has_to_be_what_the_policy_asks_for', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const who = people().viewer;
  const as = await sessionOf(who);
  const TAKEN = [200, undefined];
  const REFUSED = [400, 'password_rejected'];
  let password = who.password;
  const changesTo = async (wanted: string) => {
    const { status, body } = await send(as, 'POST', '/admin/v1/me/password', {
      body: { current_password: password, new_password: wanted },
    });
    if (status === 200) password = wanted;
    return [status, body.error?.code];
  };
  const isLetIn = async () => (await signsIn(who.email, password)).status;
  const KINDS = ['require_lowercase', 'require_uppercase', 'require_numbers', 'require_special_characters'];
  await setsAuth(admin);
  try {
    await expect.poll(() => changesTo(lowercase(12))).toEqual(TAKEN);
    expect(await changesTo(lowercase(11))).toEqual(REFUSED);
    expect(await isLetIn()).toBe(200);

    await signIn(page, people().admin);
    let form = await settingsOf(page, THROTTLE_FN);
    await control(form, 'textbox', 'auth', 'password_policy.min_len').fill('16');
    for (const kind of KINDS) await control(form, 'checkbox', 'auth', `password_policy.${kind}`).check();
    const asked = { min_len: 16, ...Object.fromEntries(KINDS.map((kind) => [kind, true])) };
    await changesAuth(admin, form, { password_policy: asked }, { password_policy: { ...STANDARD.password_policy, ...asked } });
    await expect.poll(() => changesTo(lowercase(12))).toEqual(REFUSED);
    // Whoever has a password already goes on with it.
    expect(await isLetIn()).toBe(200);
    const some = lowercase(13);
    await unchanged('users', { id: uuid(who.user_id) }, async () => {
      const wanting = {
        'one character': `${lowercase(12)}A7-`,
        'a lowercase letter': `${some.toUpperCase()}A7-`,
        'an uppercase letter': `${some}a7-`,
        'a digit': `${some}Aa-`,
        'a special character': `${some}A7a`,
      };
      for (const [what, wanted] of Object.entries(wanting)) expect(await changesTo(wanted), what).toEqual(REFUSED);
    });
    expect(await changesTo(`${some}A7-`)).toEqual(TAKEN);
    expect(await isLetIn()).toBe(200);

    form = await settingsOf(page, THROTTLE_FN);
    await expect(control(form, 'textbox', 'auth', 'password_policy.min_len')).toHaveValue('16');
    await control(form, 'textbox', 'auth', 'password_policy.min_len').fill('12');
    for (const kind of KINDS) await control(form, 'checkbox', 'auth', `password_policy.${kind}`).uncheck();
    const nothing = { min_len: 12, ...Object.fromEntries(KINDS.map((kind) => [kind, false])) };
    await changesAuth(admin, form, { password_policy: nothing });
    await expect.poll(() => changesTo(lowercase(12))).toEqual(TAKEN);
    expect(await isLetIn()).toBe(200);
  } finally {
    await setsAuth(admin);
    await expect.poll(() => changesTo(who.password)).toEqual(TAKEN);
  }
});

proves(THROTTLE, 'rules_that_make_no_sense_or_come_late_or_of_somebody_else_are_refused', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { password_policy, login_throttle } = STANDARD;
  await setsAuth(admin);
  try {
    await signIn(page, people().admin);
    await refusesAuth(page, THROTTLE_FN, [
      [{ 'password_policy.min_len': '7' }, 'min_len'],
      [{ 'password_policy.min_len': '129' }, 'min_len'],
      [{ 'login_throttle.max_failures': '0' }, 'max_failures'],
      [{ 'login_throttle.max_failures': '101' }, 'max_failures'],
      [{ 'login_throttle.window_s': '9' }, 'window_s'],
      [{ 'login_throttle.ban_s': '0' }, 'ban_s'],
    ]);

    // Whether leaked passwords are refused is kept. Nobody sets a password meanwhile, which would be asked
    // about elsewhere.
    let form = await settingsOf(page, THROTTLE_FN);
    await control(form, 'checkbox', 'auth', 'password_policy.hibp').check();
    await changesAuth(admin, form, { password_policy: { hibp: true } }, { password_policy: { ...password_policy, hibp: true } });
    form = await settingsOf(page, THROTTLE_FN);
    await expect(control(form, 'checkbox', 'auth', 'password_policy.hibp')).toBeChecked();
    await control(form, 'checkbox', 'auth', 'password_policy.hibp').uncheck();
    await changesAuth(admin, form, { password_policy: { hibp: false } });

    form = await settingsOf(page, THROTTLE_FN);
    await setsAuth(admin, { login_throttle: { ...login_throttle, max_failures: 20 } });
    await control(form, 'textbox', 'auth', 'login_throttle.max_failures').fill('30');
    await unchanged('platform_settings', { id: 1 }, () => loadsLatest(form, AUTH));
    await expect(control(form, 'textbox', 'auth', 'login_throttle.max_failures')).toHaveValue('20');

    await guardsAuth(admin, { login_throttle: { max_failures: 100 }, password_policy: { min_len: 8 } });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, THROTTLE_FN);
    await onlyShows(
      shown,
      control(shown, 'textbox', 'auth', 'login_throttle.max_failures'),
      control(shown, 'textbox', 'auth', 'password_policy.min_len'),
      control(shown, 'checkbox', 'auth', 'password_policy.hibp'),
    );
  } finally {
    await setsAuth(admin);
  }
});

const ALLOWLIST = 'admin-panel/platform_ip_allowlist_with_lockout_confirmation';
const ALLOWLIST_FN = 'platform_ip_allowlist_with_lockout_confirmation';
/** Where every request comes from that does not say otherwise, and an address besides. */
const HERE = '127.0.0.0/8';
const ELSEWHERE = '198.51.100.7';
const FROM_ELSEWHERE = { 'x-forwarded-for': ELSEWHERE };
const LISTS = ['login_ip_allowlist', 'ip_allowlist'] as const;
type List = (typeof LISTS)[number];

/** What turns `list` on, and what its addresses are written in, one a line. */
const listSwitch = (form: Locator, list: List): Locator =>
  form.getByRole('checkbox', { name: `${text('kit.setList')} ${text(`settings.auth.${list}`)}`, exact: true });
const listBox = (form: Locator, list: List): Locator => control(form, 'textbox', 'auth', list);

async function lists(form: Locator, list: List, ...addresses: string[]): Promise<void> {
  await listSwitch(form, list).check();
  await listBox(form, list).fill(addresses.join('\n'));
}

// These decide who gets to the gateway at all, so they come last.
proves(ALLOWLIST, 'a_list_of_no_addresses_or_a_late_one_or_one_of_somebody_else_is_refused', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  await setsAuth(admin);
  try {
    await signIn(page, people().admin);
    await unchanged('platform_settings', { id: 1 }, async () => {
      for (const list of LISTS) {
        for (const address of ['not-an-address', '300.1.1.0/24', '10.0.0.0/33', '::ffff:198.51.100.0/120']) {
          const form = await settingsOf(page, ALLOWLIST_FN);
          await lists(form, list, HERE, address);
          const { status, body } = await save(form, AUTH);
          expect([status, body.error.code], address).toEqual([400, 'invalid_request']);
          await expect(form.getByRole('alert')).toContainText(`\`${list}`);
          await expect(form.locator('[data-lockout]')).toHaveCount(0);
        }
      }
    });

    // One address is as good as a range, as the page has it.
    let form = await settingsOf(page, ALLOWLIST_FN);
    await lists(form, 'ip_allowlist', '127.0.0.1');
    await expect(listBox(form, 'ip_allowlist')).toHaveAccessibleDescription(/IP addresses or CIDR ranges/);
    const single = await save(form, AUTH);
    expect(single.body.error?.message).toBeUndefined();
    expect((await done(admin, 'GET', AUTH)).settings).toEqual({ ...STANDARD, ip_allowlist: ['127.0.0.1/32'] });
    await setsAuth(admin);

    // It is late before it is anything else, though it would shut its writer out as well.
    form = await settingsOf(page, ALLOWLIST_FN);
    await setsAuth(admin, { login_ip_allowlist: [HERE] });
    await lists(form, 'ip_allowlist', '198.51.100.0/24');
    await unchanged('platform_settings', { id: 1 }, () => loadsLatest(form, AUTH));
    await expect(listBox(form, 'login_ip_allowlist')).toHaveValue(HERE);
    await expect(listSwitch(form, 'ip_allowlist')).not.toBeChecked();

    await guardsAuth(admin, { ip_allowlist: [HERE] });
    await become(page, people().platform_viewer);
    const shown = await settingsOf(page, ALLOWLIST_FN);
    await onlyShows(shown, listSwitch(shown, 'ip_allowlist'), listBox(shown, 'login_ip_allowlist'));
  } finally {
    await setsAuth(admin);
  }
});

proves(ALLOWLIST, 'whoever_would_shut_themselves_out_is_asked_first', async (page) => {
  test.setTimeout(150_000);
  const admin = await sessionOf(people().admin);
  const { email, password } = people().admin;
  // Not the address of the case after this one: who is refused too often is not heard at all for a while.
  const outside = '198.51.100.8';
  const comesIn = async () => (await signsIn(email, password, outside)).status;
  const confirmed = async () =>
    (await rows('audit_log', { action: 'platform_settings.auth_update', details: { confirmed_lockout: true } })).length;
  try {
    for (const list of LISTS) {
      await setsAuth(admin);
      await expect.poll(comesIn).toBe(200);
      const before = await confirmed();
      await elsewhere(
        page,
        async (other) => {
          await signIn(other, people().admin);
          const form = await settingsOf(other, ALLOWLIST_FN);
          await lists(form, list, HERE);
          const warning = form.locator('[data-lockout]');
          await unchanged('platform_settings', { id: 1 }, async () => {
            const { status, body } = await save(form, AUTH);
            expect([status, body.error.code]).toEqual([409, 'lockout_warning']);
            expect(body.error.details).toEqual({ client_ip: outside, allowlist: [HERE] });
            await expect(warning).toHaveRole('alert');
            await expect(warning).toContainText(text('kit.lockoutWarning').replace('{{ip}}', outside));
            await expect(warning.getByRole('listitem')).toHaveText([HERE]);
            await expect(form.getByRole('alert').filter({ hasText: CONFLICT })).toHaveCount(0);
          });
          expect(await comesIn()).toBe(200);
          expect(await confirmed()).toBe(before);

          const [asked, { sent, status }] = await Promise.all([
            other.waitForRequest((one) => one.method() === 'PATCH' && new URL(one.url()).pathname === AUTH),
            wrote(other, AUTH, () =>
              warning.getByRole('button', { name: text('actions.confirm_lockout'), exact: true }).click(),
            ),
          ]);
          expect(status).toBe(200);
          expect(asked.headers()['x-confirm-lockout']).toBe('true');
          expect(sent).toEqual({ [list]: [HERE] });
          expect((await authRow())['auth']).toEqual({ ...STANDARD, [list]: [HERE] });
        },
        { extraHTTPHeaders: { 'x-forwarded-for': outside } },
      );
      expect(await confirmed()).toBe(before + 1);
      // It meant what it said.
      await expect.poll(comesIn).toBe(403);
    }
  } finally {
    await setsAuth(admin);
  }
  await expect.poll(comesIn).toBe(200);
});

proves(ALLOWLIST, 'only_the_addresses_that_are_listed_call_and_sign_in', async (page) => {
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const who = people().member;
  await setsAuth(admin);
  const model = await makeModel(admin, 'ap-allowlist');
  const { secret } = await makeKey(await sessionOf(people().org_admin), 'ap-allowlist');
  const here = await sessionOf(who);
  const there = await request.newContext({ extraHTTPHeaders: FROM_ELSEWHERE });
  const LET_IN = [200, undefined];
  const chats = async (headers: Record<string, string> = {}) => {
    const asked = { model: model.name, messages: [{ role: 'user', content: 'hello' }] };
    const { status, body } = await call(secret, '/v1/chat/completions', asked, headers);
    return [status, body.error?.code];
  };
  const goesOn = async (as: APIRequestContext) => {
    const { status, body } = await send(as, 'GET', '/admin/v1/me');
    return [status, body.error?.code];
  };
  const comesIn = async (from?: string) => {
    const { status, body } = await signsIn(who.email, who.password, from);
    return [status, body.code];
  };
  /** Whoever calls, goes on with a session or signs in from the first address is served. */
  const servesHere = async () => {
    expect([await chats(), await goesOn(here), await comesIn()]).toEqual([LET_IN, LET_IN, LET_IN]);
  };
  const servesThere = async () => {
    await expect.poll(() => chats(FROM_ELSEWHERE)).toEqual(LET_IN);
    await expect.poll(() => goesOn(there)).toEqual(LET_IN);
    await expect.poll(() => comesIn(ELSEWHERE)).toEqual(LET_IN);
  };
  try {
    await chatIs(secret, model.name, 200);
    await done(there, 'POST', '/auth/v1/local/login', { body: { email: who.email, password: who.password } });
    await servesHere();
    await servesThere();

    await signIn(page, people().admin);
    let form = await settingsOf(page, ALLOWLIST_FN);
    await lists(form, 'ip_allowlist', HERE);
    await changesAuth(admin, form, { ip_allowlist: [HERE] }, { ip_allowlist: [HERE] });
    await expect.poll(() => chats(FROM_ELSEWHERE)).toEqual([403, 'forbidden']);
    await expect.poll(() => goesOn(there)).toEqual([403, 'forbidden']);
    expect(await comesIn(ELSEWHERE)).toEqual([403, 'ip_not_allowed']);
    await servesHere();

    form = await settingsOf(page, ALLOWLIST_FN);
    await expect(listBox(form, 'ip_allowlist')).toHaveValue(HERE);
    await listSwitch(form, 'ip_allowlist').uncheck();
    await changesAuth(admin, form, { ip_allowlist: null });
    await servesThere();
    await servesHere();

    // The other list is of signing in alone.
    await lists(form, 'login_ip_allowlist', HERE);
    await changesAuth(admin, form, { login_ip_allowlist: [HERE] }, { login_ip_allowlist: [HERE] });
    await expect.poll(() => comesIn(ELSEWHERE)).toEqual([403, 'ip_not_allowed']);
    expect([await chats(FROM_ELSEWHERE), await goesOn(there)]).toEqual([LET_IN, LET_IN]);
    await servesHere();

    form = await settingsOf(page, ALLOWLIST_FN);
    await expect(listBox(form, 'login_ip_allowlist')).toHaveValue(HERE);
    await listSwitch(form, 'login_ip_allowlist').uncheck();
    await changesAuth(admin, form, { login_ip_allowlist: null });
    await servesThere();
  } finally {
    await setsAuth(admin);
    await there.dispose();
  }
  // Whatever became of the lists, the gateway goes on for everybody.
  await servesHere();
  await expect.poll(() => chats(FROM_ELSEWHERE)).toEqual(LET_IN);
});
