import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { ApiError, request } from '../api/request';
import type { Reply } from '../api/request';
import { clearBrowserCookies, connectGateway } from '../test/gateway';
import { signIn, strictI18n } from '../test/harness';
import { settingPanels } from '../test/pages';
import { flatten, readAt, undeclared, writeAt } from './kit/settingDraft';
import type { SettingField, SettingPanel } from './kit/types';
import { fillPath } from './kit/write';

beforeEach(async () => {
  await strictI18n();
});

afterEach(() => {
  cleanup();
  clearBrowserCookies();
});

/** The document inside a reply and the version a write of it names. */
function documentOf(panel: SettingPanel, reply: Reply<Record<string, unknown>>) {
  const held = panel.value === undefined ? reply.data : reply.data[panel.value];
  const version = panel.version === undefined ? undefined : reply.data[panel.version];
  const doc =
    panel.omit === undefined
      ? held
      : Object.fromEntries(Object.entries(held as object).filter(([name]) => !panel.omit?.includes(name)));
  const ifMatch = reply.etag ?? (typeof version === 'number' && version > 0 ? `"${String(version)}"` : undefined);
  return { doc, ifMatch };
}

/** A new model group: what the routing documents belong to. */
async function newGroup(): Promise<string> {
  const { data } = await request<{ id: string }>('POST', '/admin/v1/model-groups', {
    body: { name: `settings-${crypto.randomUUID()}` },
  });
  return data.id;
}

describe('settings', () => {
  it('settings::the_declared_fields_match_every_document_of_the_gateway', async () => {
    const gateway = connectGateway();
    await signIn(gateway.admin);
    const params = { org_id: gateway.org_admin.org_id, team_id: gateway.org_admin.team_id, id: await newGroup() };
    const panels = settingPanels();
    expect(new Set(panels.map(({ panel }) => panel.path)).size).toBe(14);

    for (const { section, panel } of panels) {
      const path = fillPath(panel.path, params);
      const read = () =>
        request<Record<string, unknown>>('GET', path).catch((error: unknown) => {
          if (error instanceof ApiError && error.status === 404) return undefined;
          throw error;
        });
      const first = await read();
      if (panel.initial === undefined) expect(first, `${section}: read before it is written`).toBeDefined();
      else {
        const ifMatch = first === undefined ? undefined : documentOf(panel, first).ifMatch;
        await request(panel.method ?? 'PUT', path, {
          body: panel.initial,
          ...(ifMatch === undefined ? {} : { ifMatch }),
        });
      }
      const reply = await read();
      if (reply === undefined) throw new Error(`${section}: nothing to read after the write`);
      const { doc } = documentOf(panel, reply);
      // The gateway may add keys of its own to the defaults, and changes none of them.
      if (panel.initial !== undefined) expect(doc, section).toMatchObject(panel.initial as object);
      expect(undeclared(doc, panel.covered), `${section}: keys no field covers`).toEqual([]);

      // Every group that starts complete, switched on: its keys are covered too.
      const complete = (group: SettingField): boolean => (group.fields ?? []).every((inner) => inner.required !== true);
      const switchedOn = (fields: readonly SettingField[], into: unknown): unknown =>
        fields
          .filter((held) => held.type === 'group' && complete(held))
          .reduce((next, group) => writeAt(next, group.path, switchedOn(group.fields ?? [], group.initial)), into);
      const full = switchedOn(panel.fields, doc);
      if (full !== doc) {
        const { ifMatch } = documentOf(panel, reply);
        await request(panel.method ?? 'PUT', path, { body: full, ...(ifMatch === undefined ? {} : { ifMatch }) });
        const grown = await read();
        if (grown === undefined) throw new Error(`${section}: nothing to read after the groups are on`);
        expect(undeclared(documentOf(panel, grown).doc, panel.covered), `${section}: keys of its groups`).toEqual([]);
      }

      const required = (fields: readonly SettingField[]) =>
        flatten(fields.map((field) => (field.optional === true ? { ...field, fields: [] } : field)))
          .filter(({ field }) => field.optional !== true)
          .map(({ path: at }) => at);
      const missing = required(panel.fields).filter((at) => readAt(doc, at) === undefined);
      expect(missing, `${section}: declared and not in the document`).toEqual([]);
    }
  });
});
