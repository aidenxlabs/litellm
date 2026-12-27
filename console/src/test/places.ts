/** Where on its page a function is found. Shared by the vitest cases and the browser cases, so it knows
 * nothing of React. */
export type Place =
  /** Shown with the page: its only section, or one of a page that shows all of them at once. */
  | { kind: 'page' }
  /** A section the directory of the page opens. */
  | { kind: 'section' };

/** The pages that show every one of their functions at once: the sign-in flows, the chat, and the
 * public catalog, which a visitor reads as one page. */
const WHOLE: readonly string[] = ['login', 'onboarding', 'mcp', 'chat', 'model_hub', 'model_hub_table'];

export function placeOf(page: { id: string; functions: readonly string[] }, fn: string): Place {
  if (!page.functions.includes(fn)) throw new Error(`${page.id} has no function ${fn}`);
  return page.functions.length === 1 || WHOLE.includes(page.id) ? { kind: 'page' } : { kind: 'section' };
}
