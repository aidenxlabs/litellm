import type { ReactElement } from 'react';

import type { PageEntry } from '../routes';
import { Chat } from './custom/Chat';
import { ChangePassword } from './custom/ChangePassword';
import { FlagPage } from './custom/FlagPage';
import { McpOAuthCallback } from './custom/McpOAuthCallback';
import { ModelList } from './custom/ModelList';
import { Onboarding } from './custom/Onboarding';
import { Playground } from './custom/PlaygroundPage';
import { SpecPage } from './kit/SpecPage';
import type { ListPanel, PageSpec, SectionGroup } from './kit/types';
import { adminPanelGroups, adminPanelSpecs } from './specs/adminPanel';
import { integrationSpecs } from './specs/integrations';
import { modelSpecs } from './specs/models';
import { platformSpecs } from './specs/platform';
import { mergedKeys, tenancySpecs } from './specs/tenancy';
import { topSpecs } from './specs/top';
import { usageSpecs } from './specs/usage';

/** Every page made of declared functions, by page id. */
export const specs: Readonly<Record<string, PageSpec>> = {
  ...topSpecs,
  ...tenancySpecs,
  ...adminPanelSpecs,
  ...integrationSpecs,
  ...platformSpecs,
  ...modelSpecs,
  ...usageSpecs,
};

/** The headings of the directory of a page with many sections, by page id. */
const groups: Readonly<Record<string, readonly SectionGroup[]>> = { 'admin-panel': adminPanelGroups };

/** The pages that are one list instead of their functions one by one, by page id. */
const lists: Readonly<Record<string, ListPanel>> = {
  'api-keys': mergedKeys(specs['api-keys'] ?? {}),
  'chat-api-keys': mergedKeys(specs['chat-api-keys'] ?? {}),
};

const components: Readonly<Record<string, () => ReactElement>> = {
  onboarding: () => <Onboarding />,
  chat: () => <Chat />,
  'chat-models': () => <ModelList />,
  'change-password': () => <ChangePassword />,
  playground: () => <Playground />,
  mcp: () => <McpOAuthCallback />,
  moyai: () => <FlagPage id="moyai" fn="not_applicable_notice" />,
  telemetry: () => <FlagPage id="telemetry" fn="not_applicable_notice" />,
};

/** The page's element, or undefined for an id no component or spec builds (pageRegistry.test.tsx
 * asserts every registered page is built). */
export function pageElement(entry: PageEntry): ReactElement | undefined {
  const component = components[entry.id];
  if (component !== undefined) return component();
  const spec = specs[entry.id];
  return spec === undefined ? undefined : (
    <SpecPage entry={entry} spec={spec} groups={groups[entry.id]} list={lists[entry.id]} />
  );
}

/** The ids of the pages this module builds, for the tests that walk them. */
export const builtPageIds: readonly string[] = [
  ...new Set([...Object.keys(specs), ...Object.keys(components), 'login']),
];
