import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import en from '../i18n/locales/en.json';
import { builtPageIds, specs } from './registry';
import { filterName } from './kit/listAddress';
import { flatten } from './kit/settingDraft';
import { panelsOf } from './kit/types';
import type { Filter } from './kit/types';
import { pathParams } from './kit/write';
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

  it('every list whose route has a single read declares it', () => {
    const api = JSON.parse(readFileSync('openapi/admin.json', 'utf8')) as { paths: Record<string, { get?: unknown }> };
    const unnamed = (path: string) => path.replace(/\{\w+\}/g, '{}');
    const reads = new Set(Object.entries(api.paths).flatMap(([path, { get }]) => (get === undefined ? [] : [unnamed(path)])));
    const without: string[] = [];
    for (const [page, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) {
        for (const panel of panelsOf(entry)) {
          if (panel.kind !== 'list') continue;
          const [route = '', query = ''] = panel.path.split('?');
          const single = `${unnamed(route)}/{}`;
          if (!reads.has(single)) continue;
          // The gateway answers 404 to the single read of what is deleted, and of a team the caller
          // is not in yet.
          if (/state=deleted|joinable=true/.test(query)) {
            expect(panel.detail, `${page}.${fn}`).toBeUndefined();
            without.push(`${page}.${fn}`);
          } else expect(panel.detail?.path, `${page}.${fn}`).toBe(`${route}/{${panel.idField ?? 'id'}}`);
        }
      }
    }
    expect(without.sort()).toEqual([
      'logs.deleted_keys',
      'logs.deleted_teams',
      'teams.deleted_teams_view',
      'teams.joinable_teams',
    ]);
  });

  it('every field, filter and path value of a panel has a label', () => {
    const missing = new Set<string>();
    const walk = (value: unknown, at: string): void => {
      if (typeof value !== 'object' || value === null) return;
      const held = value as { kind?: unknown; path?: unknown; filters?: unknown; search?: unknown; fields?: unknown };
      // The fields of a setting are named by their place in its document: the next case has them.
      if (held.kind === 'setting') return;
      const filters = Array.isArray(held.filters) ? (held.filters as Filter[]) : [];
      const names = [
        ...(typeof held.path === 'string' ? pathParams(held.path) : []),
        ...filters.map(filterName),
        ...(Array.isArray(held.fields) ? (held.fields as { name: string; label?: string }[]).map((field) => field.label ?? field.name) : []),
      ];
      for (const name of names) if (messages[`fields.${name}`] === undefined) missing.add(`${at}: ${name}`);
      const texts = [
        ...filters.flatMap((filter) =>
          typeof filter === 'string' ? [] : filter.options.map((option) => `options.${filter.name}.${option}`),
        ),
        ...(typeof held.search === 'string' ? [`search.${held.search}`] : []),
      ];
      for (const text of texts) if (messages[text] === undefined) missing.add(`${at}: ${text}`);
      for (const one of Object.values(value)) walk(one, at);
    };
    for (const [id, spec] of Object.entries(specs)) {
      for (const [fn, entry] of Object.entries(spec)) walk(entry, `${id}.${fn}`);
    }
    expect([...missing]).toEqual([]);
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
