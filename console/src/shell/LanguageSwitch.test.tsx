import { cleanup, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import type { Me } from '../api/client';
import { runtime } from '../api/request';
import { AgentSession, buildAriaSystemPrompt } from '../aria/agent';
import { registerLocaleLoader, resetLocaleLoaders } from '../i18n';
import { renderApp, strictI18n } from '../test/harness';

const ORG = '01ARZ3NDEKTSV4RRFFQ69G5FA1';
const TEAM = '01ARZ3NDEKTSV4RRFFQ69G5FA2';

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });

const live = runtime.fetch;

let signedIn = true;
let askedPaths: string[] = [];

beforeEach(async () => {
  window.localStorage.clear();
  signedIn = true;
  askedPaths = [];
  registerLocaleLoader('zh-CN', async () => {
    const en = (await import('../i18n/locales/en.json')).default;
    return {
      default: {
        ...en,
        'app.title': 'LiteLLM 控制台',
        'shell.language': '界面语言',
        'login.title': '登录',
        'login.email': '邮箱',
        'login.password': '密码',
        'login.submit': '登录',
        'nav.teams': '团队',
        'nav.change-password': '修改密码',
        'roles.platform_admin': '平台管理员',
        'roles.billing_admin': '账单管理员',
        'shell.accountOf': '账户：{{role}}',
      },
    };
  });
  await strictI18n();

  const caller: Me = {
    caller: 'session',
    user_id: '01ARZ3NDEKTSV4RRFFQ69G5FA9',
    grants: [
      { role: 'platform_admin', scope: { type: 'platform' } },
      { role: 'billing_admin', scope: { type: 'platform' } },
    ],
    orgs: [ORG],
    teams: [TEAM],
    navigation: { nav_visibility: [], page_access: [] },
    permissions: ['teams:read', 'keys:read', 'organizations:read'],
  };

  runtime.fetch = async (input) => {
    const url = new URL(String(input), 'http://gateway.test');
    askedPaths.push(`${url.pathname}${url.search}`);
    if (url.pathname === '/admin/v1/me') {
      return signedIn
        ? json(caller)
        : json({ error: { code: 'unauthenticated', message: 'sign in', details: null } }, 401);
    }
    if (url.pathname === '/ui/v1/config') {
      return json({
        brand: { theme: null, banner: null, logo_url: null, favicon_url: null },
        features: {},
        login: { local: true, providers: [] },
        bootstrap: { initialized: true },
        public_catalog: true,
        data_plane_base_url: 'http://gateway.test',
        default_language: 'en',
      });
    }
    if (url.pathname === '/admin/v1/teams') {
      return json({ items: [{ id: TEAM, name: '研发一组', org_id: ORG, blocked: false, version: 1 }], next_cursor: null });
    }
    return json({ items: [], next_cursor: null });
  };
});

afterEach(() => {
  resetLocaleLoaders();
  runtime.fetch = live;
  cleanup();
});

describe('LanguageSwitch, PublicFrame, GlobalSearch CJK, and Aria language sync', () => {
  it('switches language live from TopBar without reload and renders Chinese role initial', async () => {
    const user = userEvent.setup();
    renderApp('/change-password');
    await screen.findByRole('heading', { level: 1, name: 'Change password' });
    // Un-grouped pages must still have zero navigation landmarks.
    expect(screen.queryAllByRole('navigation')).toEqual([]);

    await user.click(screen.getByRole('button', { name: 'Language' }));
    const zhItem = screen.getByRole('menuitemradio', { name: '简体中文' });
    expect(screen.getByRole('menuitemradio', { name: 'English' })).toHaveAttribute('aria-checked', 'true');
    await user.click(zhItem);

    await screen.findByRole('heading', { level: 1, name: '修改密码' });
    expect(document.documentElement.lang).toBe('zh-CN');
    const accountBtn = screen.getByRole('button', { name: /^账户：/ });
    expect(accountBtn).toHaveTextContent('平');
  });

  it('offers LanguageSwitch on unauthenticated /login and public /onboarding without adding navigation landmarks', async () => {
    signedIn = false;
    const user = userEvent.setup();
    renderApp('/login');
    await screen.findByRole('heading', { level: 1, name: 'Sign in' });
    expect(screen.queryAllByRole('navigation')).toEqual([]);

    await user.click(screen.getByRole('button', { name: 'Language' }));
    await user.click(screen.getByRole('menuitemradio', { name: '简体中文' }));
    await screen.findByRole('heading', { level: 1, name: '登录' });
    expect(screen.getByLabelText('邮箱')).toBeVisible();
    cleanup();

    renderApp('/onboarding');
    expect(await screen.findByRole('button', { name: '界面语言' })).toBeVisible();
    expect(screen.queryAllByRole('navigation')).toEqual([]);
  });

  it('queries gateway teams on a single CJK character while keeping 2-char threshold for ASCII', async () => {
    const user = userEvent.setup();
    renderApp('/change-password');
    const search = await screen.findByRole('combobox', { name: /Search pages/ });

    await user.type(search, 'a');
    await new Promise((r) => setTimeout(r, 320));
    expect(askedPaths.some((p) => p.startsWith('/admin/v1/teams?q='))).toBe(false);

    await user.clear(search);
    await user.type(search, '研');
    await waitFor(() =>
      expect(askedPaths.some((p) => p.startsWith('/admin/v1/teams?q=%E7%A0%94'))).toBe(true),
    );
  });

  it('updates AgentSession system prompt in place on language change without dropping chat history', () => {
    const session = new AgentSession({
      dataPlaneBase: 'http://gateway.test',
      withKey: async (fn) => fn('sk-test'),
      model: 'gpt-test',
      can: () => false,
      systemPrompt: buildAriaSystemPrompt('en'),
    });
    session.messages.push({ role: 'user', content: 'How much did we spend?' });
    session.messages.push({ role: 'assistant', content: '$12.00' });

    session.setSystemPrompt(buildAriaSystemPrompt('zh-CN'));
    expect(session.messages).toHaveLength(3);
    expect(session.messages[0]?.content).toContain('Simplified Chinese');
    expect(session.messages[1]?.content).toBe('How much did we spend?');
    expect(session.messages[2]?.content).toBe('$12.00');
  });
});
