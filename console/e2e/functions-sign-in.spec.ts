import { createHash, generateKeyPairSync, randomBytes, randomUUID, sign } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';

import { expect, request, test } from '@playwright/test';
import type { APIRequestContext, Locator, Page, Response } from '@playwright/test';

import {
  call,
  chat,
  chatAnswer,
  chatIs,
  done,
  lacking,
  mailServer,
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
import type { Mail, Model, Reply, Row, StandIn } from './support/desk';
import { consoleUrl } from './support/gateway';
import type { Credentials } from './support/gateway';
import { accountButton, become, openMenu, signIn } from './support/login';
import { configRead, fieldOf, formOf, openSection, press, saved, signOut, text, wrote } from './support/pages';

const LOCAL = '/auth/v1/local/login';
const SETTINGS = '/admin/v1/platform-settings/auth';
const PROVIDERS = '/admin/v1/identity-providers';

/** What nothing on the page answers is said to be. */
const ABSENT = /element\(s\) not found/;

/** Whom the gateway takes the reader of the page for. */
const whoIs = (page: Page): Promise<Reply> => send(page.request, 'GET', '/admin/v1/me');

const userOf = (email: string): Promise<Row> => row('users', { email });

/** The cookie of a session, by the name it has where cookies are for TLS only and of no domain. */
const SESSION = '__Host-litellm_session';

/** Whether the browser of the page holds a session. */
const inSession = async (page: Page): Promise<boolean> =>
  (await page.context().cookies()).some(({ name }) => name === SESSION);

/** What anybody is told before they sign in. */
const publicConfig = async (): Promise<Reply['body']> => (await fetch(`${people().base_url}/ui/v1/config`)).json();

/** Opens the sign-in page at `query`. The console asks who the caller is when it starts; that answer has to be in
 * before the form is sent, or it signs the caller out again. */
async function loginPage(page: Page, query = ''): Promise<void> {
  const asked = page.waitForResponse((reply) => reply.url().endsWith('/admin/v1/me'));
  await page.goto(consoleUrl(`/login${query}`));
  await asked;
}

/** Sends the sign-in form, which is open, as `who`; what the gateway answered. */
async function enter(page: Page, who: Credentials): Promise<Response> {
  await page.getByLabel(text('login.email'), { exact: true }).fill(who.email);
  await page.getByLabel(text('login.password'), { exact: true }).fill(who.password);
  const [reply] = await Promise.all([
    page.waitForResponse((one) => new URL(one.url()).pathname === LOCAL),
    page.getByRole('button', { name: text('login.submit'), exact: true }).click(),
  ]);
  return reply;
}

/** The status a sign-in of `who` is answered with, away from the page. */
async function entryOf(who: Credentials): Promise<number> {
  const context = await request.newContext();
  const reply = await context.post(`${people().base_url}${LOCAL}`, { data: { email: who.email, password: who.password } });
  await context.dispose();
  return reply.status();
}

/** Has the gateway sign people in by `change`, also when that shuts out whoever says so; what puts back the
 * rules there were. That is done by the session that changed them, for it may be the only one there can be, or by
 * `other` where that one has ended. */
async function signInRules(admin: APIRequestContext, change: Row): Promise<(other?: APIRequestContext) => Promise<void>> {
  const write = async (as: APIRequestContext, body: Row): Promise<Row> => {
    const { settings, version } = await done(as, 'GET', SETTINGS);
    await done(as, 'PATCH', SETTINGS, { body, version, headers: { 'x-confirm-lockout': 'true' } });
    await settled();
    return settings;
  };
  const before = await write(admin, change);
  return async (other = admin) => {
    await write(other, Object.fromEntries(Object.keys(change).map((name) => [name, before[name] ?? null])));
  };
}

// Every refused sign-in and every bad invitation of this file counts against the one address all of it comes from:
// without this, the later cases would meet the limit that the last two are about.
let usualRules: Awaited<ReturnType<typeof signInRules>> | undefined;
test.beforeAll(async () => {
  usualRules = await signInRules(await sessionOf(people().admin), {
    login_throttle: { max_failures: 100, window_s: 60, ban_s: 1 },
  });
});
test.afterAll(async () => {
  // The session of `beforeAll` ends with the password of the administrator, which one of the cases changes.
  await usualRules?.(await sessionOf(people().admin));
});

// --- login ---

const LOCAL_LOGIN = 'login/local_login';

proves(LOCAL_LOGIN, 'each_role_lands_on_its_page_stays_over_a_reload_and_is_out_once_signed_out', async (page) => {
  const { admin, org_admin, member } = people();
  const landings: readonly (readonly [Credentials, string])[] = [
    [admin, '/home'],
    [org_admin, '/home'],
    [member, '/chat'],
  ];
  for (const [who, landing] of landings) {
    await loginPage(page);
    expect((await whoIs(page)).status).toBe(401);
    expect(await inSession(page)).toBe(false);
    const reply = await enter(page, who);
    expect(reply.status()).toBe(200);
    await expect(accountButton(page)).toBeVisible();
    await expect(page).toHaveURL(consoleUrl(landing));
    const cookies = await page.context().cookies();
    // A script may read the token it has to send back, and never the session.
    const kept = { secure: true, sameSite: 'Strict', path: '/' };
    expect(cookies.find(({ name }) => name === SESSION)).toMatchObject({ httpOnly: true, ...kept });
    expect(cookies.find(({ name }) => name === 'litellm_csrf')).toMatchObject({ httpOnly: false, ...kept });
    const id = ulid(String((await userOf(who.email))['id']));
    const me = await whoIs(page);
    expect([me.status, me.body.user_id]).toEqual([200, id]);
    await page.reload();
    await expect(accountButton(page)).toBeVisible();
    expect((await whoIs(page)).body.user_id).toBe(id);
    await signOut(page);
    expect((await whoIs(page)).status).toBe(401);
    expect(await inSession(page)).toBe(false);
  }
});

proves(LOCAL_LOGIN, 'the_page_that_was_asked_for_is_opened_and_none_of_another_site', async (page) => {
  const { member } = people();
  // A page that needs a session sends whoever has none to the form, and takes them back.
  await page.goto(consoleUrl('/change-password'));
  await expect(page).toHaveURL(consoleUrl('/login?return_to=%2Fchange-password'));
  await enter(page, member);
  await expect(accountButton(page)).toBeVisible();
  await expect(page).toHaveURL(consoleUrl('/change-password'));
  for (const elsewhere of ['https://elsewhere.test/ui/chat', '//elsewhere.test/ui/chat', '/\\elsewhere.test']) {
    await page.context().clearCookies();
    await loginPage(page, `?return_to=${encodeURIComponent(elsewhere)}`);
    await enter(page, member);
    await expect(accountButton(page)).toBeVisible();
    await expect(page, elsewhere).toHaveURL(consoleUrl('/chat'));
  }
});

proves(LOCAL_LOGIN, 'a_wrong_password_makes_no_session_and_leaves_the_account_alone', async (page) => {
  const { member } = people();
  await loginPage(page);
  await unchanged('users', { email: member.email }, async () => {
    const reply = await enter(page, { email: member.email, password: `Aa1-${randomUUID()}` });
    expect([reply.status(), await reply.json()]).toEqual([401, { code: 'invalid_credentials' }]);
    await expect(page.getByRole('alert')).toHaveText(text('login.failed'));
  });
  expect(await inSession(page)).toBe(false);
  expect((await whoIs(page)).status).toBe(401);
  // The same form takes the right one.
  expect((await enter(page, member)).status()).toBe(200);
  await expect(accountButton(page)).toBeVisible();
});

/** Somebody who has an account at an identity provider. */
interface Person {
  sub: string;
  email: string;
}

/** An identity provider the gateway sends people to. */
interface Door {
  id: string;
  name: string;
  /** Where people say who they are. */
  page: string;
  tokens: StandIn;
  /** The next code is good for a token that says it is `who`. */
  vouchFor: (who: Person, nonce: string) => Promise<void>;
  /** Takes it out of the gateway. */
  close: () => Promise<void>;
}

const CLIENT = 'the-console';

/** A provider of the whole gateway: what it publishes, its keys and its tokens are stand-ins, which sign for real. */
async function makeDoor(admin: APIRequestContext, name: string): Promise<Door> {
  const { publicKey, privateKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const kid = randomUUID();
  const keys = await standIn({
    json: { keys: [{ ...publicKey.export({ format: 'jwk' }), kid, alg: 'ES256', use: 'sig' }] },
  });
  const front = await standIn({ text: '<!doctype html><title>Who are you?</title>', content_type: 'text/html' });
  const tokens = await standIn();
  const site = await standIn();
  const issuer = `${site.url}/realms/console`;
  await site.answers({
    json: {
      issuer,
      authorization_endpoint: `${front.url}/authorize`,
      token_endpoint: `${tokens.url}/token`,
      jwks_uri: `${keys.url}/keys`,
      response_types_supported: ['code'],
      subject_types_supported: ['public'],
      id_token_signing_alg_values_supported: ['ES256'],
      code_challenge_methods_supported: ['S256'],
    },
  });
  const { id } = await done(admin, 'POST', PROVIDERS, {
    body: {
      kind: 'oidc',
      name,
      max_role: 'member',
      enabled: true,
      jit_enabled: true,
      mode: 'active',
      config: { template: 'generic', issuer, client_id: CLIENT, scopes: ['openid', 'email'], email_trust: 'verified_claim' },
    },
  });
  await settled();
  const part = (value: unknown): string => Buffer.from(JSON.stringify(value)).toString('base64url');
  return {
    id,
    name,
    page: front.url,
    tokens,
    vouchFor: async (who, nonce) => {
      const now = Math.floor(Date.now() / 1000);
      const claims = { iss: issuer, aud: CLIENT, ...who, email_verified: true, nonce, iat: now, exp: now + 300 };
      const unsigned = `${part({ alg: 'ES256', kid, typ: 'JWT' })}.${part(claims)}`;
      const signature = sign('sha256', Buffer.from(unsigned), { key: privateKey, dsaEncoding: 'ieee-p1363' });
      const id_token = `${unsigned}.${signature.toString('base64url')}`;
      await tokens.answers({ json: { access_token: randomUUID(), token_type: 'Bearer', expires_in: 300, id_token } });
    },
    close: async () => {
      expect([204, 404]).toContain((await send(admin, 'DELETE', `${PROVIDERS}/${id}`)).status);
      await settled();
    },
  };
}

/** Has `start` send the browser to `door`; what the gateway asks there. */
async function sentTo(page: Page, door: Door, start: () => Promise<void>): Promise<URLSearchParams> {
  await start();
  await page.waitForURL((url) => url.href.startsWith(`${door.page}/authorize?`));
  return new URL(page.url()).searchParams;
}

/** The address a provider that was asked `asked` sends the browser back to, with `said`. */
const backTo = (asked: URLSearchParams, said: Record<string, string>): string =>
  `${asked.get('redirect_uri') ?? ''}?${new URLSearchParams({ state: asked.get('state') ?? '', ...said }).toString()}`;

/** Has `start` send the browser to `door`, where `who` signs in; what the gateway asked there. */
async function throughDoor(page: Page, door: Door, who: Person, start: () => Promise<void>): Promise<URLSearchParams> {
  const asked = await sentTo(page, door, start);
  await door.vouchFor(who, asked.get('nonce') ?? '');
  await page.goto(backTo(asked, { code: randomUUID() }));
  await expect(accountButton(page)).toBeVisible();
  return asked;
}

/** The providers the sign-in page offers. */
const singleSignOn = (page: Page): Locator =>
  page.getByRole('region', { name: text('pages.login.sso_redirect'), exact: true });

const doorLink = (place: Locator, door: Pick<Door, 'name'>): Locator =>
  place.getByRole('link', { name: door.name, exact: true });

/** Signs `who` in on the page through `door`, from the sign-in page. */
async function becomeThrough(page: Page, door: Door, who: Person): Promise<void> {
  await page.context().clearCookies();
  await loginPage(page);
  await throughDoor(page, door, who, () => doorLink(singleSignOn(page), door).click());
}

const SSO = 'login/sso_redirect';

proves(SSO, 'a_provider_is_offered_signs_a_person_in_and_is_gone_once_it_is_off', async (page) => {
  // Two whole sign-ins and three changes the gateway has to go by.
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await configRead(page, () => loginPage(page));
  await expect(page.getByRole('heading', { name: text('login.title'), exact: true })).toBeVisible();
  await expect(singleSignOn(page)).toHaveCount(0);
  expect((await publicConfig()).login.providers).toEqual([]);

  const door = await makeDoor(admin, 'redirect-door');
  try {
    await loginPage(page);
    const link = doorLink(singleSignOn(page), door);
    const start = `/auth/v1/oidc/${door.id}/login`;
    await expect(link).toHaveAttribute('href', start);
    expect((await publicConfig()).login.providers).toEqual([{ id: door.id, name: door.name, kind: 'oidc' }]);

    const who = { sub: randomUUID(), email: 'newcomer@redirect.test' };
    expect(await rows('users', { email: who.email })).toEqual([]);
    const asked = await throughDoor(page, door, who, () => link.click());
    expect(Object.fromEntries(asked)).toMatchObject({
      response_type: 'code',
      client_id: CLIENT,
      redirect_uri: `${people().base_url}/auth/v1/oidc/callback`,
      code_challenge_method: 'S256',
    });
    // Whoever trades the code is the one who asked for it.
    const [exchange] = await door.tokens.asked();
    const traded = new URLSearchParams(exchange?.text);
    expect([traded.get('grant_type'), traded.get('redirect_uri')]).toEqual(['authorization_code', asked.get('redirect_uri')]);
    const challenge = createHash('sha256').update(traded.get('code_verifier') ?? '').digest('base64url');
    expect(challenge).toBe(asked.get('code_challenge'));

    const user = await userOf(who.email);
    expect(user).toMatchObject({ status: 'active', platform_role: null, password_hash: null });
    const me = await whoIs(page);
    expect([me.status, me.body.user_id]).toEqual([200, ulid(String(user['id']))]);
    const identity = await row('user_identities', { user_id: user['id'] });
    expect(identity).toMatchObject({ provider_id: uuid(door.id), subject: who.sub, channel: 'platform_oidc' });

    // The same person is the same account the next time.
    await signOut(page);
    await becomeThrough(page, door, who);
    expect((await whoIs(page)).body.user_id).toBe(ulid(String(user['id'])));
    expect((await rows('user_identities', { provider_id: uuid(door.id) })).map(({ id }) => id)).toEqual([identity['id']]);
    await signOut(page);

    const { version } = await done(admin, 'GET', `${PROVIDERS}/${door.id}`);
    await done(admin, 'PATCH', `${PROVIDERS}/${door.id}`, { body: { enabled: false }, version });
    await settled();
    await expect.poll(async () => (await publicConfig()).login.providers).toEqual([]);
    await configRead(page, () => loginPage(page));
    await expect(page.getByRole('heading', { name: text('login.title'), exact: true })).toBeVisible();
    await expect(singleSignOn(page)).toHaveCount(0);
    await page.goto(`${people().base_url}${start}`);
    await expect(page).toHaveURL(consoleUrl('/login?error=login_failed'));
    expect(await inSession(page)).toBe(false);
  } finally {
    await door.close();
  }
});

proves(SSO, 'a_refusal_a_foreign_state_and_an_unknown_provider_sign_nobody_in', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  const door = await makeDoor(admin, 'refusing-door');
  const who = { sub: randomUUID(), email: 'nobody@refused.test' };
  const throughLink = () => sentTo(page, door, () => doorLink(singleSignOn(page), door).click());
  const ways: readonly (readonly [string, () => Promise<string>])[] = [
    ['the provider refuses', async () => backTo(await throughLink(), { error: 'access_denied' })],
    [
      'the state is of nobody',
      async () => {
        const asked = await throughLink();
        await door.vouchFor(who, asked.get('nonce') ?? '');
        return backTo(asked, { state: randomBytes(32).toString('base64url'), code: randomUUID() });
      },
    ],
    ['there is no such provider', async () => `${people().base_url}/auth/v1/oidc/${ulid(randomUUID())}/login`],
  ];
  try {
    for (const [why, way] of ways) {
      await loginPage(page);
      await page.goto(await way());
      await expect(page, why).toHaveURL(consoleUrl('/login?error=login_failed'));
      expect(await inSession(page), why).toBe(false);
      expect((await whoIs(page)).status, why).toBe(401);
      await expect(page.getByRole('heading', { name: text('login.title'), exact: true })).toBeVisible();
      await lacking('D51', ABSENT, () => expect(page.getByRole('alert')).toBeVisible({ timeout: 3_000 }));
    }
    expect(await rows('user_identities', { provider_id: uuid(door.id) })).toEqual([]);
    expect(await rows('users', { email: who.email })).toEqual([]);
  } finally {
    await door.close();
  }
});

proves(SSO, 'the_page_that_was_asked_for_is_opened_after_a_single_sign_on', async (page) => {
  const admin = await sessionOf(people().admin);
  const door = await makeDoor(admin, 'returning-door');
  try {
    await page.goto(consoleUrl('/change-password'));
    await expect(page).toHaveURL(consoleUrl('/login?return_to=%2Fchange-password'));
    const who = { sub: randomUUID(), email: 'returning@redirect.test' };
    await throughDoor(page, door, who, () => doorLink(singleSignOn(page), door).click());
    expect((await whoIs(page)).status).toBe(200);
    await lacking('D81', /\/ui\/(chat|home)/, () =>
      expect(page).toHaveURL(consoleUrl('/change-password'), { timeout: 3_000 }),
    );
  } finally {
    await door.close();
  }
});

// --- onboarding ---

const INVITATIONS = '/admin/v1/invitations';
const DOMAINS = '/admin/v1/org-email-domains';
const ACCEPT = '/admin/v1/me/invitations/accept';
const CLAIM = '/onboarding/claim_token';

/** The links to the gateway in the mails to `email`, in the order they came. */
function linksTo(mails: readonly Mail[], email: string): URL[] {
  return mails
    .filter(({ to }) => to.some((address) => address.includes(email)))
    .flatMap(({ text: raw }) => {
      const joined = raw.replace(/=\r?\n/g, '');
      const plain = /quoted-printable/i.test(raw)
        ? joined.replace(/=([0-9A-F]{2})/g, (_, code: string) => String.fromCharCode(parseInt(code, 16)))
        : raw;
      return [...plain.matchAll(/https?:\/\/\S+?\/(?:ui\/onboarding\?|auth\/v1\/(?:oidc|saml)\/)\S+/g)].map(([link]) => new URL(link));
    });
}

interface Post {
  /** The link in the last mail to `email`. */
  linkTo: (email: string) => Promise<URL>;
  close: () => Promise<void>;
}

/** Has the gateway send its mail through a server of this case. */
async function openPost(admin: APIRequestContext): Promise<Post> {
  const { host, port, ca, mails } = await mailServer();
  const { id } = await done(admin, 'POST', '/admin/v1/alert-channels', {
    body: {
      kind: 'smtp',
      config: { host, port, sender: 'console@sign-in.test', tls_ca_pem: ca },
      credential_id: null,
      owner_org: null,
    },
  });
  await settled();
  return {
    linkTo: async (email) => {
      const last = linksTo(await mails(), email).at(-1);
      if (last === undefined) throw new Error(`no link was mailed to ${email}`);
      return last;
    },
    close: async () => {
      expect([200, 204, 404]).toContain((await send(admin, 'DELETE', `/admin/v1/alert-channels/${id}`)).status);
      await settled();
    },
  };
}

interface Invited {
  id: string;
  link: URL;
  token: string;
}

/** Has `as` invite `email` to a team, as a member of it; what the mail about it holds. */
async function invite(as: APIRequestContext, post: Post, email: string, at: { org_id: string; team_id: string }): Promise<Invited> {
  const { id } = await done(as, 'POST', INVITATIONS, {
    body: { email, org_id: at.org_id, team_id: at.team_id, role: 'member' },
  });
  const link = await post.linkTo(email);
  return { id, link, token: link.searchParams.get('invite') ?? '' };
}

const invitationRow = (id: string): Promise<Row> => row('invitations', { id: uuid(id) });

/** What the gateway says of an invitation to whoever holds its `token`. */
async function askedWith(token: string): Promise<[number, string | undefined]> {
  const reply = await fetch(`${people().base_url}/onboarding/get_token?invite_link=${encodeURIComponent(token)}`);
  const { code } = (await reply.json()) as { code?: string };
  return [reply.status, code];
}

/** Opens the page with the `token` of an invitation, by the name the page knows it; what the gateway said to it. */
async function openInvitation(page: Page, token: string): Promise<[number, string | undefined]> {
  const [reply] = await Promise.all([
    page.waitForResponse((one) => new URL(one.url()).pathname === '/onboarding/get_token'),
    page.goto(consoleUrl(`/onboarding?invite_link=${encodeURIComponent(token)}`)),
  ]);
  const { code } = (await reply.json()) as { code?: string };
  return [reply.status(), code];
}

const partOf = (page: Page, fn: string): Locator =>
  page.getByRole('region', { name: text(`pages.onboarding.${fn}`), exact: true });

const passwordForm = (page: Page): Locator => formOf(partOf(page, 'get_token_and_set_password'), 'set_password');

/** Sets `password` for the invitation that is open; what the gateway answered. */
async function setPassword(page: Page, password: string): Promise<{ status: number; body: Reply['body'] }> {
  const form = passwordForm(page);
  await fieldOf(form, 'new_password').fill(password);
  const { status, body } = await wrote(page, CLAIM, () => press(form, 'set_password'));
  return { status, body };
}

const SET_PASSWORD = 'onboarding/get_token_and_set_password';

proves(SET_PASSWORD, 'the_mailed_link_sets_a_password_and_joins_the_team', async (page) => {
  test.setTimeout(90_000);
  const { org_id, team_id, ...oa } = people().org_admin;
  const post = await openPost(await sessionOf(people().admin));
  try {
    const email = 'newcomer@onboarding.test';
    const { id, link, token } = await invite(await sessionOf(oa), post, email, { org_id, team_id });
    const before = await invitationRow(id);
    expect(before).toMatchObject({ email, org_id: uuid(org_id), team_id: uuid(team_id), role: 'member', accepted_at: null });
    expect(await rows('users', { email })).toEqual([]);

    await page.goto(link.href);
    await expect(partOf(page, 'get_token_and_set_password')).toBeVisible();
    await lacking('D21', ABSENT, () =>
      expect(fieldOf(passwordForm(page), 'new_password')).toBeVisible({ timeout: 3_000 }),
    );
    expect(await openInvitation(page, token)).toEqual([200, undefined]);
    const who = { email, password: `Aa1-${randomUUID()}` };
    expect((await setPassword(page, who.password)).status).toBe(200);
    await expect(accountButton(page)).toBeVisible();
    await expect(page).toHaveURL(consoleUrl('/chat'));

    const user = await userOf(email);
    expect(user).toMatchObject({ status: 'active', platform_role: null, home_org_id: uuid(org_id) });
    expect(String(user['password_hash']).startsWith('$argon2id$')).toBe(true);
    const memberships = await rows('memberships', { user_id: user['id'] });
    expect(memberships).toHaveLength(1);
    expect(memberships[0]).toMatchObject({ org_id: uuid(org_id), team_id: uuid(team_id), role: 'member', project_id: null });
    expect(await invitationRow(id)).toEqual({ ...before, accepted_at: expect.any(String) });

    const me = ulid(String(user['id']));
    await page.reload();
    await expect(accountButton(page)).toBeVisible();
    expect((await whoIs(page)).body).toMatchObject({ user_id: me, teams: [team_id] });
    await signOut(page);
    await become(page, who);
    expect((await whoIs(page)).body.user_id).toBe(me);
  } finally {
    await post.close();
  }
});

proves(SET_PASSWORD, 'a_weak_password_and_a_link_that_is_over_make_no_account', async (page) => {
  test.setTimeout(120_000);
  const { org_id, team_id, ...oa } = people().org_admin;
  const as = await sessionOf(oa);
  const post = await openPost(await sessionOf(people().admin));
  const section = partOf(page, 'get_token_and_set_password');
  const failure = section.getByRole('alert');
  const at = { org_id, team_id };
  /** The invitation of `email` is refused with `status` and `code` when its link is opened, and is as it was. */
  const closed = async ({ id, token }: Invited, email: string, status: number, code: string): Promise<void> => {
    await unchanged('invitations', { id: uuid(id) }, async () => {
      expect(await openInvitation(page, token), email).toEqual([status, code]);
      await expect(failure, email).toBeVisible();
      await expect(passwordForm(page), email).toHaveCount(0);
    });
  };
  try {
    await page.goto(consoleUrl('/onboarding'));
    await expect(failure).toHaveText(text('pages.onboarding.no_link'));
    await expect(passwordForm(page)).toHaveCount(0);

    const weak = await invite(as, post, 'weak@onboarding.test', at);
    await unchanged('invitations', { id: uuid(weak.id) }, async () => {
      expect(await openInvitation(page, weak.token)).toEqual([200, undefined]);
      const { status, body } = await setPassword(page, 'short');
      expect([status, body.code]).toEqual([400, 'password_rejected']);
      expect(body.message).toMatch(/^password must /);
      await expect(failure).toBeVisible();
      // The page reads the reason where the management API puts it, and these routes put it elsewhere.
      await lacking('D101', /http_error: Bad Request/, () => expect(failure).toContainText(body.message, { timeout: 3_000 }));
    });
    expect(await rows('users', { email: 'weak@onboarding.test' })).toEqual([]);

    const revoked = await invite(as, post, 'revoked@onboarding.test', at);
    await done(as, 'DELETE', `${INVITATIONS}/${revoked.id}`);
    await closed(revoked, 'revoked@onboarding.test', 410, 'invitation_revoked');
    await lacking('D101', /http_error: Gone/, () => expect(failure).toContainText(/revoked/i, { timeout: 3_000 }));
    expect(await rows('users', { email: 'revoked@onboarding.test' })).toEqual([]);

    const expired = await invite(as, post, 'expired@onboarding.test', at);
    await done(as, 'PATCH', `${INVITATIONS}/${expired.id}`, {
      body: { role: 'member', expires_at: new Date(Date.now() + 3_000).toISOString() },
    });
    // An invitation cannot be made to have ended: it is given three seconds, and those pass.
    await expect.poll(() => askedWith(expired.token), { timeout: 15_000 }).toEqual([410, 'invitation_expired']);
    await closed(expired, 'expired@onboarding.test', 410, 'invitation_expired');
    await lacking('D101', /http_error: Gone/, () => expect(failure).toContainText(/expired/i, { timeout: 3_000 }));
    expect(await rows('users', { email: 'expired@onboarding.test' })).toEqual([]);

    // The refused password did not use the link up; the one that is taken does.
    expect(await openInvitation(page, weak.token)).toEqual([200, undefined]);
    expect((await setPassword(page, `Aa1-${randomUUID()}`)).status).toBe(200);
    await expect(accountButton(page)).toBeVisible();
    await signOut(page);
    const user = await userOf('weak@onboarding.test');
    await unchanged('memberships', { user_id: user['id'] }, async () => {
      await unchanged('users', { email: 'weak@onboarding.test' }, () => closed(weak, 'weak@onboarding.test', 409, 'already_accepted'));
    });
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(failure).not.toHaveText(text('shell.conflict'), { timeout: 3_000 }),
    );
  } finally {
    await post.close();
  }
});

const ACCEPTS = 'onboarding/existing_account_accept';

const acceptForm = (page: Page): Locator => formOf(partOf(page, 'existing_account_accept'), 'accept_invitation');

/** Hands in `link` on the page that is open; what the gateway answered. */
async function handIn(page: Page, link: string): Promise<{ status: number; code: string | undefined }> {
  const form = acceptForm(page);
  await fieldOf(form, 'invitation_link').fill(link);
  const { sent, status, body } = await wrote(page, ACCEPT, () => press(form, 'accept_invitation'));
  expect(sent).toEqual({ invitation_link: link });
  return { status, code: body?.error?.code };
}

proves(ACCEPTS, 'an_account_of_a_provider_takes_the_membership_and_no_second_account_is_made', async (page) => {
  test.setTimeout(120_000);
  const { org_id, team_id, ...oa } = people().org_admin;
  const admin = await sessionOf(people().admin);
  const post = await openPost(admin);
  const door = await makeDoor(admin, 'accepting-door');
  try {
    const who = { sub: randomUUID(), email: 'settled@accept.test' };
    await becomeThrough(page, door, who);
    const user = await userOf(who.email);
    const of = { user_id: user['id'] };
    expect(await rows('memberships', of)).toEqual([]);
    expect((await whoIs(page)).body.teams).toEqual([]);
    const accounts = (await rows('users')).length;
    const { id, link, token } = await invite(await sessionOf(oa), post, who.email, { org_id, team_id });
    const before = await invitationRow(id);

    await page.goto(consoleUrl('/onboarding'));
    // What the mail holds and the field asks for is a link.
    expect(await handIn(page, link.href)).toEqual({ status: 204, code: undefined });
    await expect(fieldOf(acceptForm(page), 'invitation_link')).toHaveValue('');
    const memberships = await rows('memberships', of);
    expect(memberships).toHaveLength(1);
    expect(memberships[0]).toMatchObject({ org_id: uuid(org_id), team_id: uuid(team_id), role: 'member', project_id: null });
    expect(await invitationRow(id)).toEqual({ ...before, accepted_at: expect.any(String) });
    expect((await rows('users')).length).toBe(accounts);
    const { email, status, platform_role, password_hash } = user;
    expect(await userOf(who.email)).toMatchObject({ email, status, platform_role, password_hash });
    // What the link holds is used up with it.
    const accepted = await invitationRow(id);
    expect(await handIn(page, token)).toEqual({ status: 404, code: 'invalid_token' });
    expect(await invitationRow(id)).toEqual(accepted);
    expect(await rows('memberships', of)).toEqual(memberships);

    await page.reload();
    await expect.poll(async () => (await whoIs(page)).body.teams).toEqual([team_id]);
  } finally {
    await door.close();
    await post.close();
  }
});

proves(ACCEPTS, 'a_password_session_another_address_a_bad_link_and_a_member_are_refused', async (page) => {
  test.setTimeout(150_000);
  const { org_id, team_id, user_id, ...oa } = people().org_admin;
  const { member } = people();
  const admin = await sessionOf(people().admin);
  const as = await sessionOf(oa);
  const post = await openPost(admin);
  const door = await makeDoor(admin, 'declining-door');
  const at = { org_id, team_id };
  const failure = partOf(page, 'existing_account_accept').getByRole('alert');
  /** `link` is refused, and neither the invitation nor the memberships of the account are other than before. */
  const refusedLink = async (link: string, id: string, account: unknown, status: number, code: string): Promise<void> => {
    await unchanged('invitations', { id: uuid(id) }, () =>
      unchanged('memberships', { user_id: account }, async () => {
        await page.goto(consoleUrl('/onboarding'));
        expect(await handIn(page, link)).toEqual({ status, code });
        await expect(failure).toBeVisible();
      }),
    );
  };
  try {
    const toMember = await invite(as, post, member.email, at);
    // A password proves nothing about an address.
    await become(page, member);
    await refusedLink(toMember.token, toMember.id, uuid(member.user_id), 404, 'invalid_token');
    await expect(failure).toContainText('invalid_token');

    const who = { sub: randomUUID(), email: 'declined@accept.test' };
    await becomeThrough(page, door, who);
    const user = await userOf(who.email);
    await refusedLink(toMember.token, toMember.id, user['id'], 404, 'invalid_token');
    const first = await invite(as, post, who.email, at);
    await refusedLink(randomBytes(32).toString('base64url'), first.id, user['id'], 404, 'invalid_token');

    // A key is nobody at a browser, whatever it may do.
    const key = await makeKey(as, 'accepting-key', { owner: { user_id }, scopes: ['admin:read', 'admin:write'] });
    await settled();
    await unchanged('invitations', { id: uuid(first.id) }, async () => {
      const reply = await call(key.secret, ACCEPT, { invitation_link: first.token });
      expect([reply.status, reply.body.error.code]).toEqual([403, 'forbidden']);
    });

    expect(await handIn(page, first.token)).toEqual({ status: 204, code: undefined });
    const second = await invite(as, post, who.email, at);
    await refusedLink(second.token, second.id, user['id'], 409, 'already_member');
    await lacking('D55', /This item changed since you opened it/, () =>
      expect(failure).not.toHaveText(text('shell.conflict'), { timeout: 3_000 }),
    );
  } finally {
    await door.close();
    await post.close();
  }
});

const SSO_LINK = 'onboarding/sso_link_for_enforced_org';

proves(SSO_LINK, 'an_organization_that_asks_for_single_sign_on_turns_its_links_into_sign_ins', async (page) => {
  // Three rules of the organization, two providers, a whole sign-in and a password.
  test.setTimeout(180_000);
  const admin = await sessionOf(people().admin);
  const { id: org_id } = await done(admin, 'POST', '/admin/v1/organizations', { body: { name: 'enforcing-org' } });
  const { id: team_id } = await done(admin, 'POST', '/admin/v1/teams', { body: { org_id, name: 'enforcing-team' } });
  const { id: domain } = await done(admin, 'POST', DOMAINS, { body: { domain: 'enforcing.test', org_id } });
  await done(admin, 'POST', `${DOMAINS}/${domain}/approve`);
  const enforce = async (sso_enforced: boolean): Promise<void> => {
    await done(admin, 'PUT', `/admin/v1/organizations/${org_id}/auth-policy`, { body: { sso_enforced } });
    await settled();
  };
  const post = await openPost(admin);
  const at = { org_id, team_id };
  const offered = partOf(page, 'sso_link_for_enforced_org');
  let door: Door | undefined;
  try {
    const early = await invite(admin, post, 'early@enforcing.test', at);
    const patient = await invite(admin, post, 'patient@enforcing.test', at);
    for (const { link } of [early, patient]) expect(link.pathname).toBe('/ui/onboarding');
    expect(await openInvitation(page, early.token)).toEqual([200, undefined]);
    await expect(passwordForm(page)).toBeVisible();
    await expect(offered).toContainText(text('pages.onboarding.no_sso'));

    // Asked for, and nobody to ask: an invitation could not be taken up.
    await enforce(true);
    await expect.poll(() => askedWith(early.token)).toEqual([403, 'sso_required']);
    // The form that was open before the rule came takes no password any more.
    const shut = await setPassword(page, `Aa1-${randomUUID()}`);
    expect([shut.status, shut.body.code]).toEqual([403, 'sso_required']);
    expect(await rows('users', { email: 'early@enforcing.test' })).toEqual([]);
    await unchanged('invitations', { org_id: uuid(org_id) }, () =>
      refused(admin, 'POST', INVITATIONS, 409, 'sso_unavailable', {
        body: { ...at, email: 'late@enforcing.test', role: 'member' },
      }),
    );
    expect(await openInvitation(page, early.token)).toEqual([403, 'sso_required']);
    await expect(partOf(page, 'get_token_and_set_password').getByRole('alert')).toBeVisible();
    await expect(passwordForm(page)).toHaveCount(0);
    await expect(offered).toContainText(text('pages.onboarding.no_sso'));

    // With a provider of the organization its mails lead there, and carry nothing that is worth stealing.
    const own = { name: 'enforcing-own' };
    const { id: own_id } = await done(admin, 'POST', PROVIDERS, {
      body: {
        ...own,
        kind: 'oidc',
        owner_org: org_id,
        max_role: 'member',
        enabled: true,
        jit_enabled: false,
        mode: 'active',
        config: {
          template: 'generic',
          issuer: 'https://login.example.com/realms/enforcing',
          client_id: CLIENT,
          scopes: ['openid', 'email'],
          email_trust: 'verified_claim',
        },
      },
    });
    await settled();
    const late = await invite(admin, post, 'late@enforcing.test', at);
    expect([late.link.pathname, late.link.search]).toEqual([`/auth/v1/oidc/${own_id}/login`, '']);
    expect(await openInvitation(page, early.token)).toEqual([403, 'sso_required']);
    await expect(partOf(page, 'get_token_and_set_password').getByRole('alert')).toBeVisible();
    await expect(offered).toBeVisible();
    await lacking('D22', ABSENT, () => expect(doorLink(offered, own)).toBeVisible({ timeout: 3_000 }));

    // A provider of the whole gateway vouches for the address, which takes the invitation up.
    door = await makeDoor(admin, 'enforcing-door');
    expect(await openInvitation(page, early.token)).toEqual([403, 'sso_required']);
    const link = doorLink(offered, door);
    await expect(link).toHaveAttribute('href', `/auth/v1/oidc/${door.id}/login`);
    await throughDoor(page, door, { sub: randomUUID(), email: 'early@enforcing.test' }, () => link.click());
    const user = await userOf('early@enforcing.test');
    expect(user['password_hash']).toBeNull();
    const memberships = await rows('memberships', { user_id: user['id'] });
    expect(memberships).toHaveLength(1);
    expect(memberships[0]).toMatchObject({ org_id: uuid(org_id), team_id: uuid(team_id), role: 'member' });
    expect((await invitationRow(early.id))['accepted_at']).not.toBeNull();
    expect((await whoIs(page)).body.teams).toEqual([team_id]);
    await signOut(page);

    // The other link was shut and not used up: once no longer asked for, it takes a password again.
    expect(await askedWith(patient.token)).toEqual([403, 'sso_required']);
    await enforce(false);
    await expect.poll(() => askedWith(patient.token)).toEqual([200, undefined]);
    expect(await openInvitation(page, patient.token)).toEqual([200, undefined]);
    expect((await setPassword(page, `Aa1-${randomUUID()}`)).status).toBe(200);
    await expect(accountButton(page)).toBeVisible();
    expect((await whoIs(page)).body.teams).toEqual([team_id]);
    await done(admin, 'DELETE', `${PROVIDERS}/${own_id}`);
  } finally {
    await door?.close();
    await post.close();
  }
});

// --- change-password ---

const PASSWORD = '/admin/v1/me/password';
const CHANGE = 'change-password/change_password';

const changeForm = (page: Page): Locator => formOf(page.getByRole('main'), 'change_password');

/** Fills the form that changes a password, on a page that is opened anew. */
async function fillChange(page: Page, current: string, fresh: string, again = fresh): Promise<Locator> {
  await page.goto(consoleUrl('/change-password'));
  const form = changeForm(page);
  await fieldOf(form, 'current_password').fill(current);
  await fieldOf(form, 'new_password').fill(fresh);
  await fieldOf(form, 'confirm_password').fill(again);
  return form;
}

/** Gives `who` the password of the seed again if `fresh` is theirs: the later cases sign in with it. */
async function takeBack(who: Credentials, fresh: string): Promise<void> {
  const context = await request.newContext();
  const entry = await context.post(`${people().base_url}${LOCAL}`, { data: { email: who.email, password: fresh } });
  if (entry.status() === 200) {
    await done(context, 'POST', PASSWORD, { body: { current_password: fresh, new_password: who.password } });
  }
  await context.dispose();
}

/** An account but for what a new password changes. */
const asideFromPassword = (user: Row): Row => {
  const { password_hash: _hash, password_changed_at: _at, session_epoch: _epoch, ...rest } = steady(user);
  return rest;
};

proves(CHANGE, 'a_new_password_ends_the_other_sessions_and_keeps_the_account_and_its_keys', async (page) => {
  // Three people, each of whom changes the password and changes it back.
  test.setTimeout(150_000);
  const { admin, org_admin, member } = people();
  const model: Model = await makeModel(await sessionOf(admin), 'password-model');
  const owners: readonly (readonly [Credentials, string | undefined])[] = [
    [admin, undefined],
    [org_admin, org_admin.user_id],
    [member, member.user_id],
  ];
  for (const [who, user_id] of owners) {
    const elsewhere = await sessionOf(who);
    // The administrator of the whole gateway is in no team, so there is none their key could be of.
    const key = user_id === undefined ? undefined : await makeKey(elsewhere, `password-key-${user_id}`, { owner: { user_id } });
    if (key !== undefined) await chatIs(key.secret, model.name, 200);
    const fresh = `Aa1-${randomUUID()}`;
    try {
      await become(page, who);
      const before = await userOf(who.email);
      const form = await fillChange(page, who.password, fresh);
      const { status } = await wrote(page, PASSWORD, () => press(form, 'change_password'));
      expect(status, who.email).toBe(200);
      await expect(form.getByRole('status')).toHaveText(text('pages.change-password.changed'));

      const after = await userOf(who.email);
      expect(asideFromPassword(after)).toEqual(asideFromPassword(before));
      expect(after['password_hash'] === before['password_hash']).toBe(false);
      expect(after['password_changed_at']).not.toBe(before['password_changed_at']);
      expect(after['session_epoch']).toBe(Number(before['session_epoch']) + 1);

      expect((await send(elsewhere, 'GET', '/admin/v1/me')).status).toBe(401);
      await page.reload();
      await expect(accountButton(page)).toBeVisible();
      expect((await whoIs(page)).body.user_id).toBe(ulid(String(before['id'])));
      expect(await entryOf(who)).toBe(401);
      expect(await entryOf({ email: who.email, password: fresh })).toBe(200);
      if (key !== undefined) expect((await chat(key.secret, model.name)).status).toBe(200);
    } finally {
      await takeBack(who, fresh);
    }
    expect(await entryOf(who)).toBe(200);
    expect(await entryOf({ email: who.email, password: fresh })).toBe(401);
  }
});

proves(CHANGE, 'a_wrong_a_weak_and_a_mistyped_password_change_nothing', async (page) => {
  const { org_admin, member } = people();
  const { user_id } = org_admin;
  const key = await makeKey(await sessionOf(org_admin), 'changing-key', { owner: { user_id }, scopes: ['admin:read', 'admin:write'] });
  await settled();
  await become(page, member);
  const fresh = `Aa1-${randomUUID()}`;
  const failure = changeForm(page).getByRole('alert');
  await unchanged('users', { email: member.email }, async () => {
    const wrong = await fillChange(page, `Aa1-${randomUUID()}`, fresh);
    const mistaken = await wrote(page, PASSWORD, () => press(wrong, 'change_password'));
    expect([mistaken.status, mistaken.body.error.code]).toEqual([403, 'invalid_credentials']);
    await expect(failure).toBeVisible();
    // Whoever mistypes their password is told that they may not change it.
    await lacking('D102', /You do not have permission for this/, () =>
      expect(failure).not.toHaveText(text('shell.refused'), { timeout: 3_000 }),
    );

    const weak = await fillChange(page, member.password, 'short');
    const tooShort = await wrote(page, PASSWORD, () => press(weak, 'change_password'));
    expect([tooShort.status, tooShort.body.error.code]).toEqual([400, 'password_rejected']);
    expect(tooShort.body.error.message).toMatch(/^password must /);
    await expect(failure).toContainText(tooShort.body.error.message);

    const mistyped = await fillChange(page, member.password, fresh, `${fresh}x`);
    const sent: string[] = [];
    page.on('request', (asked) => {
      if (asked.method() !== 'GET') sent.push(asked.url());
    });
    await press(mistyped, 'change_password');
    await expect(mistyped.getByText(text('pages.change-password.mismatch'), { exact: true })).toBeVisible();
    expect(sent).toEqual([]);
  });
  await unchanged('users', { email: org_admin.email }, async () => {
    const reply = await call(key.secret, PASSWORD, { current_password: org_admin.password, new_password: fresh });
    expect([reply.status, reply.body.error.code]).toEqual([403, 'invalid_credentials']);
  });
  expect(await entryOf(member)).toBe(200);
  expect(await entryOf(org_admin)).toBe(200);
});

// --- ui-theme ---

const THEME = 'ui-theme/theme_color_logo_favicon';
const UI = '/admin/v1/ui-settings';

/** What holds, and what the page starts from, while the settings of the console were never saved. */
const UNSET = { theme: null, nav_visibility: [], page_access: [], banner: null, default_language: 'en' };

/** Stores `value` as the settings of the console, whether there were any or not. */
async function storeUi(admin: APIRequestContext, value: Row): Promise<void> {
  const { status, body } = await send(admin, 'GET', UI);
  await done(admin, 'PUT', UI, { body: value, ...(status === 404 ? {} : { version: body.version }) });
  await settled();
}

const uiRow = (): Promise<Row> => row('settings', { namespace: 'ui-settings' });

/** The page of the colors, the logo and the icon, opened anew; its section. */
async function themePage(page: Page): Promise<Locator> {
  await page.goto(consoleUrl('/ui-theme'));
  return openSection(page, 'ui-theme', 'theme_color_logo_favicon');
}

const schemeOf = (section: Locator): Locator =>
  formOf(section, 'save').getByLabel(text('settings.ui.theme'), { exact: true });

/** A picture in PNG that is all `colour`, made by the browser. */
async function picture(page: Page, colour: string): Promise<Buffer> {
  const encoded = await page.evaluate((fill) => {
    const canvas = document.createElement('canvas');
    canvas.width = 32;
    canvas.height = 32;
    const pen = canvas.getContext('2d');
    if (pen === null) throw new Error('the browser draws nothing');
    pen.fillStyle = fill;
    pen.fillRect(0, 0, 32, 32);
    return canvas.toDataURL('image/png').split(',')[1] ?? '';
  }, colour);
  return Buffer.from(encoded, 'base64');
}

/** Chooses `bytes` as the `kind` of picture; what the gateway answered. */
async function upload(section: Locator, kind: 'logo' | 'favicon', bytes: Buffer, name = `${kind}.png`, mimeType = 'image/png'): Promise<Reply> {
  const [reply] = await Promise.all([
    section.page().waitForResponse((one) => one.request().method() === 'PUT' && new URL(one.url()).pathname === `${UI}/${kind}`),
    section.getByLabel(text(`uploads.${kind}`), { exact: true }).setInputFiles({ name, mimeType, buffer: bytes }),
  ]);
  return { status: reply.status(), body: reply.status() === 204 ? null : await reply.json(), headers: reply.headers() };
}

/** Chooses `scheme` and saves it; the form says that it was kept. */
async function saveScheme(page: Page, section: Locator, scheme: 'light' | 'dark' | ''): Promise<unknown> {
  const form = formOf(section, 'save');
  await schemeOf(section).selectOption(scheme);
  const { sent, status } = await wrote(page, UI, () => press(form, 'save'));
  expect(status).toBe(200);
  await saved(form);
  await settled();
  return sent;
}

const html = (page: Page): Locator => page.locator('html');
const logoOf = (page: Page): Locator => page.getByRole('img', { name: text('shell.logo'), exact: true });

proves(THEME, 'the_colors_the_logo_and_the_icon_are_kept_and_shown_to_everybody', async (page) => {
  test.setTimeout(120_000);
  const admin = await sessionOf(people().admin);
  await refused(admin, 'GET', UI, 404, 'not_found');
  expect((await publicConfig()).brand).toMatchObject({ theme: null, logo_url: null, favicon_url: null });
  await configRead(page, () => loginPage(page));
  await expect(page.getByRole('heading', { name: text('login.title'), exact: true })).toBeVisible();
  await expect(logoOf(page)).toHaveCount(0);
  await expect(html(page)).not.toHaveAttribute('data-theme');

  const kept = { ...UNSET, banner: 'The gateway moves tonight', default_language: 'auto' };
  try {
    // Nothing was ever saved: the first saving makes the settings.
    await signIn(page, people().admin);
    let section = await themePage(page);
    await expect(schemeOf(section)).toHaveValue('');
    expect(await saveScheme(page, section, 'light')).toEqual({ ...UNSET, theme: 'light' });
    expect(await uiRow()).toMatchObject({ value: { ...UNSET, theme: 'light' }, version: 1 });
    await expect.poll(async () => (await publicConfig()).brand.theme).toBe('light');
    await page.reload();
    await expect(html(page)).toHaveAttribute('data-theme', 'light');

    // What other pages set is not this one's to change.
    await storeUi(admin, kept);
    section = await themePage(page);
    const before = await uiRow();
    expect(await saveScheme(page, section, 'dark')).toEqual({ ...kept, theme: 'dark' });
    const after = await uiRow();
    expect([after['value'], after['version']]).toEqual([{ ...kept, theme: 'dark' }, Number(before['version']) + 1]);

    for (const [kind, colour] of [['logo', '#b03030'], ['favicon', '#3030b0']] as const) {
      const bytes = await picture(page, colour);
      expect((await upload(section, kind, bytes)).status).toBe(204);
      const place = section.locator('div').filter({ has: page.getByLabel(text(`uploads.${kind}`), { exact: true }) }).last();
      await expect(place.getByRole('status')).toHaveText(text('kit.uploaded'));
      const stored = await row('ui_assets', { kind });
      expect([stored['content_type'], stored['bytes']]).toEqual(['image/png', `\\x${bytes.toString('hex')}`]);
      const served = await fetch(`${people().base_url}/ui/v1/${kind}`);
      expect([served.status, served.headers.get('content-type')]).toEqual([200, 'image/png']);
      expect(Buffer.from(await served.arrayBuffer()).equals(bytes)).toBe(true);
    }
    await lacking('D84', ABSENT, () =>
      expect(section.getByRole('button', { name: /remove|delete/i }).first()).toBeVisible({ timeout: 3_000 }),
    );

    await settled();
    await expect.poll(async () => (await publicConfig()).brand.theme).toBe('dark');
    const { brand } = await publicConfig();
    expect([typeof brand.logo_url, typeof brand.favicon_url]).toEqual(['string', 'string']);
    const icon = page.locator('link[rel="icon"]');
    await page.reload();
    await expect(html(page)).toHaveAttribute('data-theme', 'dark');
    await expect(icon).toHaveAttribute('href', brand.favicon_url);
    await expect(page.getByText(kept.banner, { exact: true })).toBeVisible();

    // Whoever has not signed in sees them too.
    await page.context().clearCookies();
    await loginPage(page);
    await expect(html(page)).toHaveAttribute('data-theme', 'dark');
    await expect(icon).toHaveAttribute('href', brand.favicon_url);
    await expect(logoOf(page)).toHaveAttribute('src', brand.logo_url);
    await expect.poll(() => logoOf(page).evaluate((image) => (image as HTMLImageElement).naturalWidth)).toBe(32);

    await signIn(page, people().admin);
    section = await themePage(page);
    await expect(schemeOf(section)).toHaveValue('dark');
    await saveScheme(page, section, '');
    expect((await uiRow())['value']).toEqual({ ...kept, theme: null });
    await expect.poll(async () => (await publicConfig()).brand.theme).toBeNull();
    await configRead(page, () => page.reload());
    await expect(accountButton(page)).toBeVisible();
    await expect(html(page)).not.toHaveAttribute('data-theme');
  } finally {
    await storeUi(admin, UNSET);
  }
});

proves(THEME, 'a_drawing_a_large_picture_an_unknown_scheme_and_an_old_version_change_nothing', async (page) => {
  test.setTimeout(90_000);
  const admin = await sessionOf(people().admin);
  await storeUi(admin, UNSET);
  try {
    await signIn(page, people().admin);
    const section = await themePage(page);
    const large = Buffer.concat([await picture(page, '#30b030'), Buffer.alloc(512 * 1024)]);
    const drawing = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>');
    await unchanged('ui_assets', {}, async () => {
      for (const [bytes, name, type, status, code] of [
        [drawing, 'logo.svg', 'image/svg+xml', 415, 'unsupported_media_type'],
        [large, 'large.png', 'image/png', 413, 'payload_too_large'],
      ] as const) {
        const reply = await upload(section, 'logo', bytes, name, type);
        expect([reply.status, reply.body.error.code]).toEqual([status, code]);
        await expect(section.getByRole('alert')).toContainText(reply.body.error.message);
      }
    });

    await unchanged('settings', { namespace: 'ui-settings' }, async () => {
      const { version } = await done(admin, 'GET', UI);
      const reply = await send(admin, 'PUT', UI, { body: { ...UNSET, theme: 'purple' }, version });
      expect([reply.status, reply.body.error.code]).toEqual([422, 'validation_failed']);
      expect(JSON.stringify(reply.body.error)).toContain('must be light or dark');
    });

    // Somebody else saves while the page is open.
    await storeUi(admin, { ...UNSET, banner: 'Saved meanwhile' });
    const form = formOf(section, 'save');
    await schemeOf(section).selectOption('light');
    await unchanged('settings', { namespace: 'ui-settings' }, async () => {
      const { status, body } = await wrote(page, UI, () => press(form, 'save'));
      expect([status, body.error.code]).toEqual([409, 'version_conflict']);
      await expect(form.getByRole('alert')).toHaveText(text('shell.conflict'));
    });
    await form.getByRole('button', { name: text('kit.loadLatest'), exact: true }).click();
    await expect(form.getByRole('alert')).toHaveCount(0);
    // The newer version is there as it was stored, without what was chosen here.
    await expect(schemeOf(section)).toHaveValue('');
    await schemeOf(section).selectOption('light');
    const { sent, status } = await wrote(page, UI, () => press(form, 'save'));
    expect([sent, status]).toEqual([{ ...UNSET, banner: 'Saved meanwhile', theme: 'light' }, 200]);
    expect((await uiRow())['value']).toEqual({ ...UNSET, banner: 'Saved meanwhile', theme: 'light' });
  } finally {
    await storeUi(admin, UNSET);
  }
});

proves(THEME, 'who_may_only_read_it_changes_nothing_and_the_rest_do_not_see_it', async (page) => {
  test.setTimeout(150_000);
  const { admin, platform_viewer, org_admin, team_admin, member, billing_admin, bare } = people();
  const as = await sessionOf(admin);
  await storeUi(as, UNSET);
  const { value, version } = await done(as, 'GET', UI);
  const bytes = await picture(page, '#808080');
  /** Neither the settings nor the pictures are `who`'s to write. */
  const mayNotWrite = async (who: Credentials): Promise<void> => {
    const context = await sessionOf(who);
    await refused(context, 'PUT', UI, 403, 'forbidden', { body: value, version });
    for (const kind of ['logo', 'favicon']) {
      await refused(context, 'PUT', `${UI}/${kind}`, 403, 'forbidden', {
        body: bytes,
        headers: { 'content-type': 'application/octet-stream' },
      });
    }
    await context.dispose();
  };
  await unchanged('settings', { namespace: 'ui-settings' }, () =>
    unchanged('ui_assets', {}, async () => {
      await become(page, platform_viewer);
      const section = await themePage(page);
      await expect(schemeOf(section)).toBeDisabled();
      await expect(section.getByRole('button', { name: text('actions.save'), exact: true })).toHaveCount(0);
      for (const kind of ['logo', 'favicon']) {
        await expect(section.getByLabel(text(`uploads.${kind}`), { exact: true })).toHaveCount(0);
      }
      expect((await send(page.request, 'GET', UI)).body.value).toEqual(value);
      await mayNotWrite(platform_viewer);

      for (const who of [org_admin, team_admin, member, billing_admin, bare]) {
        await become(page, who);
        await page.goto(consoleUrl('/ui-theme'));
        await expect(page.getByRole('alert').filter({ hasText: text('shell.forbidden') }), who.email).toBeVisible();
        const menu = await openMenu(page);
        await expect(menu.getByRole('link').first()).toBeVisible();
        await expect(menu.getByRole('link', { name: text('nav.ui-theme'), exact: true }), who.email).toHaveCount(0);
        await refused(page.request, 'GET', UI, 403, 'forbidden');
        await mayNotWrite(who);
      }
    }),
  );
});

// --- moyai, telemetry ---

/** What the console asks the gateway for while `path` opens, but for its own files. */
async function askedBy(page: Page, path: string): Promise<string[]> {
  const asked = new Set<string>();
  const listen = (one: { url: () => string }): void => {
    const { origin, pathname } = new URL(one.url());
    if (origin !== new URL(people().base_url).origin) asked.add(one.url());
    else if (!pathname.startsWith('/ui/') || pathname.startsWith('/ui/v1/')) asked.add(pathname);
  };
  // The page that was open before asks no more once it is left.
  await page.goto('about:blank');
  page.on('request', listen);
  await page.goto(consoleUrl(path));
  await expect(accountButton(page)).toBeVisible();
  await page.waitForLoadState('networkidle');
  page.off('request', listen);
  return [...asked].sort();
}

/** The page `id` says to everyone that it does not apply, asks for nothing and is in no menu. */
async function saysNotApplicable(page: Page, id: 'moyai' | 'telemetry', notice: string): Promise<void> {
  await page.goto(consoleUrl(`/${id}`));
  await expect(page).toHaveURL(consoleUrl(`/login?return_to=%2F${id}`));
  const { admin, org_admin, member } = people();
  for (const who of [admin, org_admin, member]) {
    await become(page, who);
    // The page that changes a password asks for nothing before it is sent: what it asks for is the frame's own.
    const frame = await askedBy(page, '/change-password');
    expect(await askedBy(page, `/${id}`), who.email).toEqual(frame);
    const section = page.getByRole('region', { name: text(`pages.${id}.not_applicable_notice`), exact: true });
    await expect(section.getByText(notice, { exact: true })).toBeVisible();
    const menu = await openMenu(page);
    await expect(menu.getByRole('link').first()).toBeVisible();
    await expect(menu.getByRole('link', { name: text(`nav.${id}`), exact: true }), who.email).toHaveCount(0);
  }
  expect((await publicConfig()).features[id]).toBe(false);
}

const MOYAI = 'moyai/not_applicable_notice';

proves(MOYAI, 'everyone_is_told_that_it_is_not_connected_and_nothing_is_asked_for', (page) =>
  saysNotApplicable(
    page,
    'moyai',
    'Moyai is an outside product that this gateway does not connect to. To use a tool with this gateway, create an API key for it.',
  ),
);

const TELEMETRY = 'telemetry/not_applicable_notice';

proves(TELEMETRY, 'everyone_is_told_that_none_is_sent_and_nothing_is_asked_for', (page) =>
  saysNotApplicable(
    page,
    'telemetry',
    'This gateway sends no usage telemetry to its makers, so there is nothing to switch on or off here.',
  ),
);

// --- api-reference ---

const REFERENCE = 'api-reference/admin_and_data_plane_documents';

interface ApiDocument {
  info: { title: string; version: string };
  paths: Record<string, Record<string, { summary?: string }>>;
}

const documentOf = (name: 'admin' | 'data_plane'): ApiDocument =>
  JSON.parse(readFileSync(new URL(`../openapi/${name}.json`, import.meta.url), 'utf8')) as ApiDocument;

/** Method, path and summary of each operation of `document`, in its order. */
const operationsOf = ({ paths }: ApiDocument): [string, string, string | undefined][] =>
  Object.entries(paths).flatMap(([path, methods]) =>
    Object.entries(methods).map(([method, { summary }]): [string, string, string | undefined] => [method.toUpperCase(), path, summary]),
  );

proves(REFERENCE, 'every_operation_of_both_documents_is_listed_and_the_documents_are_those_of_the_gateway', async (page) => {
  // More than a thousand operations are drawn and read for each of three people.
  test.setTimeout(150_000);
  await page.goto(consoleUrl('/api-reference'));
  await expect(page).toHaveURL(consoleUrl('/login?return_to=%2Fapi-reference'));
  expect((await send(page.request, 'GET', '/admin/v1/openapi.json')).status).toBe(401);
  const outside: string[] = [];
  page.on('request', (asked) => {
    const { origin, protocol } = new URL(asked.url());
    if (protocol.startsWith('http') && origin !== new URL(people().base_url).origin) outside.push(asked.url());
  });
  const { admin, org_admin, member } = people();
  for (const who of [admin, org_admin, member]) {
    await become(page, who);
    await page.goto(consoleUrl('/api-reference'));
    for (const name of ['admin', 'data_plane'] as const) {
      const document = documentOf(name);
      const place = page.getByRole('group', { name: text(`widgets.api_reference_${name}`), exact: true });
      await expect(place).toContainText(`${document.info.title}, version ${document.info.version}`);
      const listed = await place
        .getByRole('table')
        .locator('tbody tr')
        .evaluateAll((lines) => lines.map((line) => [...(line as HTMLTableRowElement).cells].map((cell) => cell.textContent ?? '')));
      const operations = operationsOf(document);
      expect(listed.map(([method, path]) => [method, path])).toEqual(operations.map(([method, path]) => [method, path]));
      // An operation without a summary is said in the words of its name, and none is left without any.
      expect(listed.filter(([, , said]) => said === undefined || said.trim() === '')).toEqual([]);
      const told = operations.flatMap(([, , summary], at) => (summary === undefined ? [] : [[summary, listed[at]?.[2]]]));
      expect(told.filter(([summary, said]) => summary !== said)).toEqual([]);

      const whole = place.locator('pre');
      await expect(whole).toHaveCount(0);
      const show = place.getByRole('button', { name: text('actions.show_document'), exact: true });
      await expect(show).toHaveAttribute('aria-expanded', 'false');
      await show.click();
      const hide = place.getByRole('button', { name: text('actions.hide_document'), exact: true });
      await expect(hide).toHaveAttribute('aria-expanded', 'true');
      // Compared as a whole: a difference in a megabyte of text is not to be printed.
      const drawn: unknown = JSON.parse((await whole.textContent()) ?? '');
      expect(JSON.stringify(drawn) === JSON.stringify(document), `${name} as ${who.email}`).toBe(true);
      await hide.click();
      await expect(whole).toHaveCount(0);
    }
  }
  expect(outside).toEqual([]);

  // The documents come with the console: they have to be those this gateway answers with.
  const as = await sessionOf(admin);
  const { secret } = await makeKey(await sessionOf(org_admin), 'reading-key');
  await settled();
  const served = await call(secret, '/v1/openapi.json');
  expect(served.status).toBe(200);
  const running: readonly (readonly ['admin' | 'data_plane', ApiDocument])[] = [
    ['admin', await done(as, 'GET', '/admin/v1/openapi.json')],
    ['data_plane', served.body],
  ];
  for (const [name, document] of running) {
    const kept = documentOf(name);
    expect(document.info).toEqual(kept.info);
    expect(operationsOf(document).map(String).sort()).toEqual(operationsOf(kept).map(String).sort());
    expect(Object.keys(kept.paths).filter((path) => !isDeepStrictEqual(document.paths[path], kept.paths[path]))).toEqual([]);
    expect(isDeepStrictEqual(document, kept), name).toBe(true);
  }
});

// --- transform-request ---

const TRANSFORM = 'transform-request/preview_transformed_request_with_redacted_credentials';
const PLAYGROUND = '/admin/v1/me/playground-keys';
const PREVIEW = '/v1/utils/transform_request';

const previewForm = (page: Page): Locator => formOf(page.getByRole('main'), 'preview');

/** Fills the form of a preview, on a page that is opened anew. */
async function fillPreview(page: Page, team: string, body: string): Promise<Locator> {
  await page.goto(consoleUrl('/transform-request'));
  const form = previewForm(page);
  await fieldOf(form, 'team_id').fill(team);
  await fieldOf(form, 'body').fill(body);
  return form;
}

const answeredAt = (page: Page, path: string): Promise<Response> =>
  page.waitForResponse((one) => one.request().method() === 'POST' && new URL(one.url()).pathname === path);

/** Asks for a preview of `body` in `team`: the key that was issued for it, and what it was answered with. */
async function preview(page: Page, team: string, body: unknown): Promise<{ issued: Reply['body']; status: number; said: Reply['body'] }> {
  const form = await fillPreview(page, team, JSON.stringify(body));
  const [issued, answered] = await Promise.all([answeredAt(page, PLAYGROUND), answeredAt(page, PREVIEW), press(form, 'preview')]);
  expect(issued.status()).toBe(201);
  return { issued: await issued.json(), status: answered.status(), said: await answered.json() };
}

/** What the form shows of the answer; the text that is typed in it is another one. */
const shownIn = (form: Locator): Locator => form.locator('pre:not([aria-hidden])');

/** The upstream key of `model` as its provider was sent it. */
async function upstreamKey({ provider }: Model): Promise<string> {
  const headers = (await provider.asked()).at(-1)?.headers ?? {};
  const key = headers['x-api-key'] ?? headers['authorization']?.replace(/^Bearer /, '') ?? '';
  expect(key).not.toBe('');
  return key;
}

proves(TRANSFORM, 'a_preview_is_what_the_provider_is_sent_and_sends_and_costs_nothing', async (page) => {
  test.setTimeout(150_000);
  const { admin, org_admin, team_admin, member } = people();
  const as = await sessionOf(admin);
  const plain = await makeModel(as, 'preview-plain', await standIn(chatAnswer()));
  const anthropic = await standIn({
    json: {
      id: 'msg_1',
      type: 'message',
      role: 'assistant',
      model: 'claude-haiku-4-5',
      content: [{ type: 'text', text: 'hello' }],
      stop_reason: 'end_turn',
      stop_sequence: null,
      usage: { input_tokens: 10, output_tokens: 5 },
    },
  });
  const claude = await makeModel(as, 'preview-claude', anthropic, {
    provider: 'anthropic',
    upstream_model: 'claude-haiku-4-5',
    endpoint: { kind: 'url', base_url: anthropic.url },
  });
  // This provider takes no chat: a bridge makes a request of another protocol out of one.
  const agent = await standIn({
    json: {
      id: 'resp_1',
      object: 'response',
      created_at: 1,
      status: 'completed',
      model: 'openai/gpt-5-mini',
      output: [
        {
          type: 'message',
          id: 'msg_1',
          status: 'completed',
          role: 'assistant',
          content: [{ type: 'output_text', text: 'hello', annotations: [] }],
        },
      ],
      parallel_tool_calls: true,
      tool_choice: 'auto',
      tools: [],
      usage: {
        input_tokens: 10,
        input_tokens_details: { cached_tokens: 0 },
        output_tokens: 5,
        output_tokens_details: { reasoning_tokens: 0 },
        total_tokens: 15,
      },
    },
  });
  const bridged = await makeModel(as, 'preview-bridged', agent, {
    provider: 'perplexity',
    upstream_model: 'openai/gpt-5-mini',
    endpoint: { kind: 'url', base_url: `${agent.url}/v1` },
  });
  const { id, secret } = await makeKey(await sessionOf(org_admin), 'preview-key');
  await settled();
  // What the provider is sent and the preview does not say, where the two part.
  const cases: readonly (readonly [Model, Credentials & { team_id: string }, Row, RegExp | null])[] = [
    [plain, member, { target_protocol: 'chat', bridge: null, upstream_model: 'gpt-4o' }, /^-\s+"max_completion_tokens": 50,$/m],
    [claude, org_admin, { target_protocol: 'chat', bridge: null, upstream_model: 'claude-haiku-4-5' }, /^-\s+"system": /m],
    [bridged, team_admin, { target_protocol: 'responses', bridge: 'b2', upstream_model: 'openai/gpt-5-mini' }, null],
  ];
  const previewed: string[] = [];
  for (const [model, who, due, unsaid] of cases) {
    const asked = {
      model: model.name,
      messages: [
        { role: 'system', content: 'be brief' },
        { role: 'user', content: 'hello' },
      ],
      max_tokens: 50,
      temperature: 0.2,
    };
    await become(page, who);
    const { issued, status, said } = await preview(page, who.team_id, asked);
    expect(status, JSON.stringify(said)).toBe(200);
    expect(said).toMatchObject({ model: model.name, protocol: 'chat', lossy: [], dropped: [], ...due });
    const shown = shownIn(previewForm(page));
    await expect(shown).toBeVisible();
    expect(JSON.parse((await shown.textContent()) ?? '')).toEqual(said);
    expect(await model.provider.asked()).toEqual([]);
    previewed.push(issued.key_id);

    // The same request, sent.
    expect((await call(secret, '/v1/chat/completions', asked)).status).toBe(200);
    const sent = await model.provider.asked();
    expect(sent).toHaveLength(1);
    const same = async (): Promise<void> => expect(said.body).toEqual(sent[0]?.json);
    await (unsaid === null ? same() : lacking('D104', unsaid, same));
    const read = `${JSON.stringify(said)}${await page.content()}`;
    expect(read.includes(await upstreamKey(model))).toBe(false);
    expect(read.includes(issued.secret)).toBe(false);
  }
  // Once what was sent is billed, what was only looked at would be too.
  await expect.poll(async () => (await rows('spend_events', { key_id: uuid(id) })).length, { timeout: 30_000 }).toBe(cases.length);
  const rolledUp = async (key: string): Promise<Row[]> =>
    (await rows('spend_rollups', { scope_type: 'key' })).filter(({ scope_id }) => [key, uuid(key)].includes(String(scope_id)));
  await expect.poll(async () => (await rolledUp(id)).length, { timeout: 30_000 }).toBeGreaterThan(0);
  for (const key of previewed) {
    expect(await rows('spend_events', { key_id: uuid(key) })).toEqual([]);
    expect(await rolledUp(key)).toEqual([]);
  }
});

proves(TRANSFORM, 'a_request_that_cannot_be_read_or_served_and_a_stranger_of_the_team_are_refused', async (page) => {
  const { member, bare } = people();
  const { team_id } = member;
  await become(page, member);
  // Members land on the chat, which asks for a key of its own: once it is left, it asks no more.
  await page.goto('about:blank');
  const sent: string[] = [];
  page.on('request', (asked) => {
    if (asked.method() !== 'GET') sent.push(new URL(asked.url()).pathname);
  });
  const body = JSON.stringify({ model: 'any', messages: [{ role: 'user', content: 'hello' }] });

  const broken = await fillPreview(page, team_id, '{"model": "any",\n "messages": [}');
  await press(broken, 'preview');
  const typed = fieldOf(broken, 'body');
  await expect(typed).toHaveAttribute('aria-invalid', 'true');
  await expect(typed).toHaveAccessibleDescription(/Line 2, column \d+: /);

  const nowhere = await fillPreview(page, '', body);
  await press(nowhere, 'preview');
  await expect(nowhere.getByRole('alert')).toHaveText(
    text('kit.invalidField').replace('{{field}}', text('fields.team_id')),
  );
  expect(sent).toEqual([]);

  for (const [request, status, code] of [
    [{ messages: [{ role: 'user', content: 'hello' }] }, 400, 'invalid_request'],
    [{ model: 'there-is-no-such-model', messages: [{ role: 'user', content: 'hello' }] }, 404, 'model_not_found'],
  ] as const) {
    const refusal = await preview(page, team_id, request);
    expect([refusal.status, refusal.said.error.code]).toEqual([status, code]);
    await expect(previewForm(page).getByRole('alert')).toContainText(code);
    await expect(shownIn(previewForm(page))).toHaveCount(0);
  }

  // Whoever is in no team gets no key, and without one nothing is asked of the data plane.
  await become(page, bare);
  const stranger = await fillPreview(page, team_id, body);
  sent.length = 0;
  const { status, body: said } = await wrote(page, PLAYGROUND, () => press(stranger, 'preview'));
  expect([status, said.error.code]).toEqual([403, 'forbidden']);
  await expect(stranger.getByRole('alert')).toHaveText(text('shell.refused'));
  expect(sent).toEqual([PLAYGROUND]);
});

// --- the refusals of the sign-in page, the limit last ---

const REFUSALS = 'login/login_error_codes';

/** The sign-in of `who` is refused with `status` and `code`, and the page says `says`: there is no session, and the
 * account is what it was. */
async function turnedAway(page: Page, who: Credentials, status: number, code: string, says: string): Promise<Response> {
  await page.context().clearCookies();
  await loginPage(page);
  let refusal: Response | undefined;
  await unchanged('users', { email: who.email }, async () => {
    refusal = await enter(page, who);
    expect([refusal.status(), (await refusal.json()).code]).toEqual([status, code]);
    await expect(page.getByRole('alert')).toHaveText(text(says));
  });
  if (refusal === undefined) throw new Error('nothing was asked');
  expect(await inSession(page)).toBe(false);
  expect((await whoIs(page)).status).toBe(401);
  return refusal;
}

/** The form that refused `who` lets them in. */
async function letIn(page: Page, who: Credentials): Promise<void> {
  const reply = await enter(page, who);
  expect(reply.status(), await reply.text()).toBe(200);
  await expect(accountButton(page)).toBeVisible();
  expect((await whoIs(page)).status).toBe(200);
  expect(await inSession(page)).toBe(true);
}

proves(REFUSALS, 'a_wrong_password_and_a_gateway_that_cannot_answer_are_told_apart', async (page) => {
  const { member } = people();
  await turnedAway(page, { email: member.email, password: `Aa1-${randomUUID()}` }, 401, 'invalid_credentials', 'login.failed');
  await letIn(page, member);

  // What the gateway itself needs is not taken away from it here: its answer is put in its place.
  const down = (url: URL): boolean => url.pathname === LOCAL;
  await page.route(down, (route) => route.fulfill({ status: 503, json: { code: 'unavailable' } }));
  await turnedAway(page, member, 503, 'unavailable', 'login.unavailable');
  await page.unroute(down);
  await letIn(page, member);
});

proves(REFUSALS, 'a_blocked_account_is_refused_until_it_is_unblocked', async (page) => {
  const { admin, viewer } = people();
  const as = await sessionOf(admin);
  await done(as, 'POST', `/admin/v1/users/${viewer.user_id}/block`);
  try {
    await turnedAway(page, viewer, 403, 'account_disabled', 'login.forbidden');
  } finally {
    await done(as, 'POST', `/admin/v1/users/${viewer.user_id}/unblock`);
  }
  await letIn(page, viewer);
});

proves(REFUSALS, 'an_organization_that_asks_for_single_sign_on_refuses_passwords_but_not_the_administrators', async (page) => {
  const { admin, org_admin, member } = people();
  const as = await sessionOf(admin);
  const path = `/admin/v1/organizations/${org_admin.org_id}/auth-policy`;
  const usual = await done(as, 'GET', path);
  await done(as, 'PUT', path, { body: { ...usual, sso_enforced: true } });
  await settled();
  try {
    await turnedAway(page, member, 403, 'sso_required', 'login.forbidden');
    // Whoever does not know the password is not told of the rule.
    await turnedAway(page, { email: member.email, password: `Aa1-${randomUUID()}` }, 401, 'invalid_credentials', 'login.failed');
    await letIn(page, admin);
  } finally {
    await done(as, 'PUT', path, { body: usual });
    await settled();
  }
  await page.context().clearCookies();
  await loginPage(page);
  await letIn(page, member);
});

proves(REFUSALS, 'an_address_that_is_not_allowed_is_refused_until_it_is', async (page) => {
  const { admin, member } = people();
  const lift = await signInRules(await sessionOf(admin), { login_ip_allowlist: ['203.0.113.0/24'] });
  try {
    await turnedAway(page, member, 403, 'ip_not_allowed', 'login.forbidden');
    await turnedAway(page, admin, 403, 'ip_not_allowed', 'login.forbidden');
  } finally {
    await lift();
  }
  await letIn(page, admin);
});

proves(CHANGE, 'wrong_passwords_in_a_row_are_held_back', async (page) => {
  test.setTimeout(90_000);
  const { admin, member } = people();
  const as = await sessionOf(admin);
  await become(page, member);
  const before = String((await userOf(member.email))['password_hash']);
  const lift = await signInRules(as, { login_throttle: { max_failures: 3, window_s: 10, ban_s: 8 } });
  try {
    let status = 403;
    let body: Reply['body'];
    // The earlier cases count too, as far as they are of the last ten seconds: it is the third at the latest.
    for (let n = 0; n < 3 && status === 403; n += 1) {
      const form = await fillChange(page, `Aa1-${randomUUID()}`, `Aa1-${randomUUID()}`);
      ({ status, body } = await wrote(page, PASSWORD, () => press(form, 'change_password')));
    }
    expect([status, body.error.code]).toEqual([429, 'throttled']);
    const [start = ''] = text('shell.rateLimited').split('{{seconds}}');
    await expect(changeForm(page).getByRole('alert')).toContainText(start);
    // The right one is held back as well.
    const form = await fillChange(page, member.password, `Aa1-${randomUUID()}`);
    expect((await wrote(page, PASSWORD, () => press(form, 'change_password'))).status).toBe(429);
    expect(String((await userOf(member.email))['password_hash']) === before).toBe(true);
    await expect.poll(() => entryOf(member), { timeout: 20_000 }).toBe(200);
  } finally {
    await lift();
  }
});

proves(REFUSALS, 'too_many_wrong_passwords_shut_the_address_out_for_a_while', async (page) => {
  test.setTimeout(90_000);
  const { admin, member } = people();
  const wrong = { email: member.email, password: `Aa1-${randomUUID()}` };
  const lift = await signInRules(await sessionOf(admin), { login_throttle: { max_failures: 3, window_s: 10, ban_s: 8 } });
  try {
    await loginPage(page);
    await unchanged('users', { email: member.email }, async () => {
      let reply = await enter(page, wrong);
      for (let n = 1; n < 3 && reply.status() === 401; n += 1) reply = await enter(page, wrong);
      expect([reply.status(), (await reply.json()).code]).toEqual([429, 'throttled']);
      const wait = Number(reply.headers()['retry-after']);
      expect(wait).toBeGreaterThanOrEqual(1);
      expect(wait).toBeLessThanOrEqual(8);
      await expect(page.getByRole('alert')).toHaveText(text('login.throttled'));
    });
    // The right password does not lift it, nor does another account.
    for (const who of [member, admin]) {
      const held = await enter(page, who);
      expect([held.status(), (await held.json()).code]).toEqual([429, 'throttled']);
    }
    expect(await inSession(page)).toBe(false);
    await expect.poll(() => entryOf(member), { timeout: 20_000 }).toBe(200);
    await letIn(page, member);
  } finally {
    await lift();
  }
});
