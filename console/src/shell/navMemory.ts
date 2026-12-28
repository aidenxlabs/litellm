import { navGroups, pages } from '../routes';
import type { NavGroupId } from '../routes';

/** What the menu keeps for each reader in this browser: the pages and groups they marked, and the pages
 * they were last on. Only a convenience, shared with nobody. */

export type Favourite = { page: string } | { group: NavGroupId };

/** A page that was opened, with the section it was left at when it shows one at a time. */
export interface Visit {
  page: string;
  section?: string;
}

const PREFIX = 'litellm.console.nav.';

const STANDARD: readonly Favourite[] = [{ page: 'api-keys' }, { page: 'usage' }, { group: 'models' }, { group: 'monitoring' }];

/** How many pages are remembered. */
const VISITS = 4;

const isPage = (id: unknown): boolean => pages.some((page) => page.id === id);

function isFavourite(entry: unknown): entry is Favourite {
  if (typeof entry !== 'object' || entry === null) return false;
  return 'page' in entry ? isPage(entry.page) : 'group' in entry && navGroups.some((group) => group.id === entry.group);
}

function isVisit(entry: unknown): entry is Visit {
  if (typeof entry !== 'object' || entry === null || !('page' in entry) || !isPage(entry.page)) return false;
  return !('section' in entry) || typeof entry.section === 'string';
}

/** The list kept under `key`; undefined when there is none, or none that can be read. */
function read<T>(key: string, isEntry: (entry: unknown) => entry is T): readonly T[] | undefined {
  try {
    const kept: unknown = JSON.parse(window.localStorage.getItem(PREFIX + key) ?? 'null');
    return Array.isArray(kept) && kept.every(isEntry) ? kept : undefined;
  } catch {
    return undefined;
  }
}

function write(key: string, list: readonly unknown[]): void {
  try {
    window.localStorage.setItem(PREFIX + key, JSON.stringify(list));
  } catch {
    // Storage can be unavailable (private window); the list then lasts for this page only.
  }
}

export const readFavourites = (user: string): readonly Favourite[] => read(`favourites.${user}`, isFavourite) ?? STANDARD;

export const writeFavourites = (user: string, list: readonly Favourite[]): void => write(`favourites.${user}`, list);

export const readVisits = (user: string): readonly Visit[] => read(`visits.${user}`, isVisit) ?? [];

export const writeVisits = (user: string, list: readonly Visit[]): void => write(`visits.${user}`, list);

/** `list` once `at` was opened: each page once, the latest first. */
export const visited = (list: readonly Visit[], at: Visit): readonly Visit[] =>
  [at, ...list.filter((visit) => visit.page !== at.page)].slice(0, VISITS);

/** `list` with the entry at `index` one place earlier or later; as it is when there is no such place. */
export function moved<T>(list: readonly T[], index: number, by: -1 | 1): readonly T[] {
  const [entry, other] = [list[index], list[index + by]];
  if (entry === undefined || other === undefined) return list;
  return list.map((held, at) => (at === index ? other : at === index + by ? entry : held));
}
