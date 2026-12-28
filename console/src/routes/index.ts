import registry from '../../pages.json';
import type { Navigation } from '../api/client';
import type { IconName } from '../components/Icon';

export interface PageEntry {
  id: string;
  path: string;
  group: 'top' | 'dashboard';
  requires: string[];
  gated: string[];
  functions: string[];
  api: string[];
  depends: string[];
}

export const pages: readonly PageEntry[] = registry.pages as PageEntry[];

/** Pages that open without a session (an invited person, the public catalog, the MCP OAuth callback,
 * whose code must never ride a sign-in redirect). */
export const publicPageIds: ReadonlySet<string> = new Set(['onboarding', 'model_hub', 'model_hub_table', 'mcp']);

const publicPaths: ReadonlySet<string> = new Set(
  pages.filter((page) => publicPageIds.has(page.id)).map((page) => page.path),
);

/** Whether `pathname` is a page that opens without a session: a refusal there is shown on the page,
 * never answered by sending the reader to sign in. */
export function isPublicPath(pathname: string): boolean {
  return publicPaths.has(pathname);
}

/** The signed-in pages with several functions that show no sections: a list each, or a conversation. */
const wholePages: ReadonlySet<string> = new Set(['login', 'chat', 'chat-api-keys', 'api-keys']);

/** The functions page `page` shows one at a time, each at an address of its own (`?section=`); none when
 * it shows all it has at once. */
export const sectionsOf = (page: PageEntry): readonly string[] =>
  page.functions.length < 2 || publicPageIds.has(page.id) || wholePages.has(page.id) ? [] : page.functions;

/** Pages that exist only while the gateway's console feature flag of that name is on (OD-14). */
export const flaggedPages: ReadonlyMap<string, string> = new Map([
  ['telemetry', 'telemetry'],
  ['moyai', 'moyai'],
]);

export type NavGroupId =
  | 'workspace'
  | 'overview'
  | 'monitoring'
  | 'models'
  | 'access'
  | 'protection'
  | 'agents'
  | 'settings';

/** The groups of the navigation and the pages of each, in the order they are shown, with the drawings
 * before the name of a group and of a page. */
export const navGroups: readonly { id: NavGroupId; icon: IconName; pages: Readonly<Record<string, IconName>> }[] = [
  {
    id: 'workspace',
    icon: 'chat',
    pages: {
      chat: 'chat',
      'chat-api-keys': 'key',
      'chat-usage': 'chart',
      'chat-models': 'cube',
      'chat-integrations': 'blocks',
      'chat-logs': 'document',
      'chat-credentials': 'card',
      connect: 'plug',
      moyai: 'spark',
    },
  },
  {
    id: 'overview',
    icon: 'home',
    pages: {
      home: 'home',
      usage: 'chart',
      'model-insights': 'trend',
      'cost-optimization': 'saving',
    },
  },
  {
    id: 'monitoring',
    icon: 'pulse',
    pages: {
      logs: 'document',
      lens: 'eye',
      'guardrails-monitor': 'shieldPulse',
      'logging-and-alerts': 'bell',
    },
  },
  {
    id: 'models',
    icon: 'cube',
    pages: {
      'models-and-endpoints': 'cube',
      'router-settings': 'route',
      caching: 'bolt',
      'cost-tracking': 'coin',
      'model-hub-table': 'grid',
      playground: 'play',
      'transform-request': 'swap',
    },
  },
  {
    id: 'access',
    icon: 'people',
    pages: {
      'api-keys': 'key',
      teams: 'people',
      users: 'person',
      organizations: 'building',
      projects: 'folder',
      'access-groups': 'layers',
      budgets: 'wallet',
      'tag-management': 'tag',
    },
  },
  {
    id: 'protection',
    icon: 'shieldCheck',
    pages: {
      guardrails: 'shieldCheck',
      policies: 'clipboard',
      'tool-policies': 'wrench',
    },
  },
  {
    id: 'agents',
    icon: 'robot',
    pages: {
      agents: 'robot',
      'mcp-servers': 'server',
      prompts: 'prompt',
      skills: 'star',
      memory: 'chip',
      'vector-stores': 'database',
      'search-tools': 'globe',
      workflows: 'flow',
    },
  },
  {
    id: 'settings',
    icon: 'sliders',
    pages: {
      'admin-panel': 'sliders',
      'ui-theme': 'contrast',
      'api-reference': 'code',
      telemetry: 'pulse',
    },
  },
];

/** The pages of the account area below the groups. */
export const accountPages: readonly string[] = ['change-password'];

/** The pages the navigation never lists: the sign-in page and those that open without a session. */
export const unlistedPages: readonly string[] = ['login', ...publicPageIds];

/** The pages named `ids` whose permissions the caller holds, in that order. */
export function heldPages(ids: readonly string[], can: (permission: string) => boolean): PageEntry[] {
  return ids.flatMap((id) => pages.filter((page) => page.id === id && page.requires.every(can)));
}

const allows = (list: readonly string[], id: string) => list.length === 0 || list.includes(id);

/** Whether the navigation lists page `id` for a caller its lists bind (`navigation` from `me`; the
 * gateway sends empty lists to a holder of `ui_settings:write`). Unknown lists list nothing. */
export function listedInNav(navigation: Navigation | null | undefined, id: string): boolean {
  return navigation !== null && navigation !== undefined && allows(navigation.nav_visibility, id);
}

/** Whether the console opens page `id`. A display rule only: the server authorizes every call the
 * page makes by permission (design §8.25.1), so a closed page is never what stops a request.
 * Unknown lists open nothing (fail closed). */
export function pageOpens(navigation: Navigation | null | undefined, id: string): boolean {
  return navigation !== null && navigation !== undefined && allows(navigation.page_access, id);
}

/** Where a signed-in caller lands (OD-15): `home` with analytics, else `chat`; when `page_access`
 * closes that page, the first signed-in page it opens whose permissions are held (feature-flagged
 * pages aside). With no such page the preferred one stays, and the console says it is closed. */
export function landingPath(
  can: (permission: string) => boolean,
  navigation: Navigation | null | undefined,
): string {
  const preferred = can('analytics:read') ? 'home' : 'chat';
  if (pageOpens(navigation, preferred)) return `/${preferred}`;
  const open = pages.find(
    (page) =>
      !unlistedPages.includes(page.id) &&
      !flaggedPages.has(page.id) &&
      page.requires.every(can) &&
      pageOpens(navigation, page.id),
  );
  return open?.path ?? `/${preferred}`;
}
