import i18next from 'i18next';
import { initReactI18next } from 'react-i18next';

import en from './locales/en.json';

export const LOCALES = [
  { code: 'en', label: 'English' },
  { code: 'zh-CN', label: '简体中文' },
] as const;

export type LocaleCode = (typeof LOCALES)[number]['code'];

export const STORAGE_KEY = 'litellm.console.lang';

export const resources = { en: { translation: en } } as const;

type LocaleLoader = () => Promise<{ default: Record<string, string> }>;

const bundledLoaders = import.meta.glob<{ default: Record<string, string> }>([
  './locales/*.json',
  '!./locales/en.json',
]);

const customLoaders = new Map<LocaleCode, LocaleLoader>();

/** Overrides how a non-English locale bundle is loaded (used by tests and lazy splits). */
export function registerLocaleLoader(code: Exclude<LocaleCode, 'en'>, loader: LocaleLoader): void {
  customLoaders.set(code, loader);
}

/** Clears test locale loader overrides so bundled loaders take over again. */
export function resetLocaleLoaders(): void {
  customLoaders.clear();
}

export function isLocaleCode(value: unknown): value is LocaleCode {
  return typeof value === 'string' && LOCALES.some((entry) => entry.code === value);
}

export function readStoredLanguage(): LocaleCode | undefined {
  if (typeof window === 'undefined') return undefined;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    return isLocaleCode(raw) ? raw : undefined;
  } catch {
    return undefined;
  }
}

export function writeStoredLanguage(code: LocaleCode): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(STORAGE_KEY, code);
  } catch {
    // Storage can be unavailable in private browsing; in-memory switch still works.
  }
}

/** Maps browser BCP 47 tags (`zh-Hans-CN`, `zh`, `en-GB`) to a supported console locale. */
export function matchBrowserLanguage(languages: readonly string[]): LocaleCode | undefined {
  for (const raw of languages) {
    const lower = raw.trim().toLowerCase();
    if (lower === 'zh' || lower.startsWith('zh-')) return 'zh-CN';
    if (lower === 'en' || lower.startsWith('en-')) return 'en';
  }
  return undefined;
}

export function browserLanguages(): readonly string[] {
  if (typeof navigator === 'undefined') return [];
  if (Array.isArray(navigator.languages) && navigator.languages.length > 0) return navigator.languages;
  return typeof navigator.language === 'string' && navigator.language !== '' ? [navigator.language] : [];
}

/** Priority: explicit user choice in localStorage > explicit site default (`en` / `zh-CN`) >
 * browser language (when site default is `auto` or absent) > `'en'`. */
export function resolveLanguage(input: {
  stored?: string | undefined;
  siteDefault?: string | undefined;
  browserLanguages?: readonly string[] | undefined;
}): LocaleCode {
  if (isLocaleCode(input.stored)) return input.stored;
  if (isLocaleCode(input.siteDefault)) return input.siteDefault;
  return matchBrowserLanguage(input.browserLanguages ?? []) ?? 'en';
}

function syncDocumentLanguage(code: LocaleCode): void {
  if (typeof document === 'undefined') return;
  document.documentElement.lang = code;
  if (i18next.isInitialized && i18next.exists('app.title')) {
    document.title = i18next.t('app.title');
  }
}

async function ensureLocaleLoaded(code: LocaleCode): Promise<LocaleCode> {
  if (code === 'en') return 'en';
  const loader = customLoaders.get(code) ?? bundledLoaders[`./locales/${code}.json`];
  if (loader === undefined) return 'en';
  try {
    const mod = await loader();
    i18next.addResourceBundle(code, 'translation', mod.default, true, true);
    return code;
  } catch {
    return 'en';
  }
}

let switchSeq = 0;

/** Starts i18n. In `strict` mode (tests) a missing key throws instead of showing the key. */
export async function initI18n(language = 'en', strict = false): Promise<typeof i18next> {
  switchSeq += 1;
  const target: LocaleCode = isLocaleCode(language) ? language : 'en';
  await i18next.use(initReactI18next).init({
    resources: { en: { translation: en } },
    lng: 'en',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
    parseMissingKeyHandler: (key: string) => {
      if (strict) throw new Error(`missing i18n key: ${key}`);
      return key;
    },
  });
  const effective = await ensureLocaleLoaded(target);
  if (effective !== 'en') await i18next.changeLanguage(effective);
  syncDocumentLanguage(effective);
  return i18next;
}

/** Switches the active UI language without reloading; guards against out-of-order chunk loads. */
export async function switchLanguage(
  next: LocaleCode,
  options: { persist?: boolean } = {},
): Promise<LocaleCode> {
  const seq = ++switchSeq;
  if (options.persist !== false) writeStoredLanguage(next);
  const effective = await ensureLocaleLoaded(next);
  if (seq !== switchSeq) return isLocaleCode(i18next.language) ? i18next.language : 'en';
  await i18next.changeLanguage(effective);
  syncDocumentLanguage(effective);
  return effective;
}

/** Applies a gateway `default_language` update only when the reader has not set a personal override. */
export async function syncFromSiteDefault(
  siteDefault: string | undefined,
  langs: readonly string[] = browserLanguages(),
): Promise<void> {
  const stored = readStoredLanguage();
  if (stored !== undefined) return;
  const resolved = resolveLanguage({ stored: undefined, siteDefault, browserLanguages: langs });
  if (i18next.isInitialized && i18next.language !== resolved) {
    await switchLanguage(resolved, { persist: false });
  }
}

/** Keeps open tabs of the same browser in step when `litellm.console.lang` changes. */
export function bindLanguageStorageSync(): () => void {
  if (typeof window === 'undefined') return () => undefined;
  const onStorage = (event: StorageEvent) => {
    if (event.key !== STORAGE_KEY || !isLocaleCode(event.newValue)) return;
    void switchLanguage(event.newValue, { persist: false });
  };
  window.addEventListener('storage', onStorage);
  return () => window.removeEventListener('storage', onStorage);
}
