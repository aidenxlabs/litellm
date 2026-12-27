import { describe, expect, it } from 'vitest';

import en from '../i18n/locales/en.json';
import { builtPageIds, specs } from './registry';
import { flatten } from './kit/settingDraft';
import { panelsOf } from './kit/types';
import { adminPanelGroups } from './specs/adminPanel';
import { pages, publicPageIds } from '../routes';
import { settingPanels } from '../test/pages';

const messages = en as Record<string, string>;

describe('page registry', () => {
  it('every registered page is built by the console', () => {
    const unbuilt = pages.map((page) => page.id).filter((id) => !builtPageIds.includes(id));
    expect(unbuilt).toEqual([]);
  });

  it('every page has a navigation label and unique path', () => {
    for (const page of pages) expect(messages[`nav.${page.id}`], page.id).toBeDefined();
    const paths = pages.map((page) => page.path);
    expect(new Set(paths).size).toBe(paths.length);
  });

  it('every function of a spec page has a heading and at least one panel', () => {
    for (const page of pages) {
      const spec = specs[page.id];
      if (spec === undefined) continue;
      expect(Object.keys(spec).sort(), page.id).toEqual([...page.functions].sort());
      for (const fn of page.functions) {
        expect(messages[`pages.${page.id}.${fn}`], `${page.id}.${fn}`).toBeDefined();
        const entry = spec[fn];
        expect(entry, `${page.id}.${fn}`).toBeDefined();
        if (entry !== undefined) expect(panelsOf(entry).length, `${page.id}.${fn}`).toBeGreaterThan(0);
      }
    }
  });

  it('the admin panel groups hold each of its functions exactly once', () => {
    const functions = pages.find((page) => page.id === 'admin-panel')?.functions ?? [];
    expect(functions).toHaveLength(16);
    expect(adminPanelGroups.flatMap((group) => group.keys).sort()).toEqual([...functions].sort());
    for (const group of adminPanelGroups) expect(messages[group.title], group.title).toBeDefined();
  });

  it('every setting panel declares fields, their labels and their hints', () => {
    const panels = settingPanels();
    expect(panels).toHaveLength(21);
    for (const { section, panel } of panels) {
      expect(panel.fields.length, section).toBeGreaterThan(0);
      for (const { field } of flatten(panel.fields)) {
        for (const key of [field.text, `${field.text}.hint`]) expect(messages[key], `${section}: ${key}`).toBeDefined();
        const named = field.type === 'select' || field.optionText !== undefined;
        if (named) expect(field.options?.length, `${section}: ${field.path}`).toBeGreaterThan(0);
        if (field.optionText === 'nav') for (const id of field.options ?? []) expect(messages[`nav.${id}`], id).toBeDefined();
      }
      for (const key of [...panel.others, ...(panel.jsonOnly ?? []).map((held) => held.text)]) {
        expect(messages[key], `${section}: ${key}`).toBeDefined();
      }
    }
  });

  it('every section that can write the sign-in allowlist asks before it locks the caller out', () => {
    const auth = settingPanels().filter(({ panel }) => panel.path === '/admin/v1/platform-settings/auth');
    expect(auth.map(({ panel }) => panel.confirmLockout)).toEqual([true, true, true]);
  });

  it('a page that opens without a session requires no permission and names no license feature', () => {
    for (const page of pages.filter((p) => publicPageIds.has(p.id))) {
      expect(page.requires, page.id).toEqual([]);
      expect(page.gated, page.id).toEqual([]);
    }
  });

  it('a page that requires a permission is never public', () => {
    for (const page of pages.filter((p) => p.requires.length > 0)) expect(publicPageIds.has(page.id), page.id).toBe(false);
  });
});
