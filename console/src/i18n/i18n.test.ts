import { beforeEach, describe, expect, it, vi } from 'vitest';

import {
  LOCALES,
  STORAGE_KEY,
  bindLanguageStorageSync,
  initI18n,
  matchBrowserLanguage,
  readStoredLanguage,
  registerLocaleLoader,
  resolveLanguage,
  switchLanguage,
  syncFromSiteDefault,
  writeStoredLanguage,
} from './index';

describe('console i18n resolution, lazy loading, and sync', () => {
  beforeEach(async () => {
    window.localStorage.clear();
    document.documentElement.lang = 'en';
    document.title = '';
    registerLocaleLoader('zh-CN', async () => ({
      default: {
        'app.title': 'LiteLLM 控制台',
        'login.title': '登录',
      },
    }));
    await initI18n('en');
  });

  it('exposes native self-named labels for supported locales', () => {
    expect(LOCALES).toEqual([
      { code: 'en', label: 'English' },
      { code: 'zh-CN', label: '简体中文' },
    ]);
  });

  it('normalizes browser language tags cleanly', () => {
    expect(matchBrowserLanguage(['zh-Hans-CN', 'en-US'])).toBe('zh-CN');
    expect(matchBrowserLanguage(['zh', 'en'])).toBe('zh-CN');
    expect(matchBrowserLanguage(['zh-SG'])).toBe('zh-CN');
    expect(matchBrowserLanguage(['en-GB'])).toBe('en');
    expect(matchBrowserLanguage(['fr-FR', 'de-DE'])).toBeUndefined();
  });

  it('resolves priority: stored user choice > explicit site default > browser language (on auto/missing) > en', () => {
    expect(
      resolveLanguage({ stored: 'zh-CN', siteDefault: 'en', browserLanguages: ['en-US'] }),
    ).toBe('zh-CN');
    expect(
      resolveLanguage({ stored: undefined, siteDefault: 'en', browserLanguages: ['zh-CN'] }),
    ).toBe('en');
    expect(
      resolveLanguage({ stored: undefined, siteDefault: 'zh-CN', browserLanguages: ['en-US'] }),
    ).toBe('zh-CN');
    expect(
      resolveLanguage({ stored: undefined, siteDefault: 'auto', browserLanguages: ['zh-CN'] }),
    ).toBe('zh-CN');
    expect(
      resolveLanguage({ stored: undefined, siteDefault: undefined, browserLanguages: ['zh-CN'] }),
    ).toBe('zh-CN');
    expect(
      resolveLanguage({ stored: undefined, siteDefault: 'auto', browserLanguages: ['fr-FR'] }),
    ).toBe('en');
  });

  it('updates html[lang], document.title, and localStorage on switchLanguage', async () => {
    const i18n = await initI18n('en');
    expect(document.documentElement.lang).toBe('en');
    expect(document.title).toBe('LiteLLM Console');

    await switchLanguage('zh-CN');
    expect(i18n.language).toBe('zh-CN');
    expect(document.documentElement.lang).toBe('zh-CN');
    expect(document.title).toBe('LiteLLM 控制台');
    expect(readStoredLanguage()).toBe('zh-CN');
  });

  it('guards against out-of-order async chunk resolution when clicking rapidly', async () => {
    let finishSlowZh: ((mod: { default: Record<string, string> }) => void) | undefined;
    registerLocaleLoader(
      'zh-CN',
      () =>
        new Promise((resolve) => {
          finishSlowZh = resolve;
        }),
    );
    const i18n = await initI18n('en');

    const pendingZh = switchLanguage('zh-CN');
    const immediateEn = switchLanguage('en');
    await immediateEn;

    finishSlowZh?.({ default: { 'app.title': 'LiteLLM 控制台' } });
    await pendingZh;

    expect(i18n.language).toBe('en');
    expect(document.documentElement.lang).toBe('en');
    expect(readStoredLanguage()).toBe('en');
  });

  it('falls back safely without throwing when a dynamic chunk fails to load', async () => {
    registerLocaleLoader('zh-CN', () => Promise.reject(new Error('ChunkLoadError')));
    const i18n = await initI18n('en');

    await expect(switchLanguage('zh-CN')).resolves.toBe('en');
    expect(i18n.language).toBe('en');
    expect(document.documentElement.lang).toBe('en');
  });

  it('continues switching in memory when localStorage throws SecurityError', async () => {
    const deny = () => {
      throw new DOMException('denied', 'SecurityError');
    };
    const getSpy = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(deny);
    const setSpy = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(deny);
    try {
      expect(readStoredLanguage()).toBeUndefined();
      expect(() => writeStoredLanguage('zh-CN')).not.toThrow();
      await switchLanguage('zh-CN');
      expect(document.documentElement.lang).toBe('zh-CN');
    } finally {
      getSpy.mockRestore();
      setSpy.mockRestore();
    }
  });

  it('re-syncs live from site default only when no personal localStorage override is set', async () => {
    const i18n = await initI18n('en');
    await syncFromSiteDefault('zh-CN', ['en-US']);
    expect(i18n.language).toBe('zh-CN');
    expect(readStoredLanguage()).toBeUndefined();

    writeStoredLanguage('en');
    await switchLanguage('en');
    await syncFromSiteDefault('zh-CN', ['zh-CN']);
    expect(i18n.language).toBe('en');
  });

  it('syncs language across tabs via window storage events', async () => {
    const i18n = await initI18n('en');
    const unbind = bindLanguageStorageSync();
    try {
      window.dispatchEvent(
        new StorageEvent('storage', { key: STORAGE_KEY, newValue: 'zh-CN' }),
      );
      await vi.waitFor(() => expect(i18n.language).toBe('zh-CN'));
      expect(document.documentElement.lang).toBe('zh-CN');
    } finally {
      unbind();
    }
  });
});
