/** Where on its page a function is found. Shared by the vitest cases and the browser cases, so it knows
 * nothing of React. */
export type Place =
  /** Shown with the page: its only section, or one of a page that shows all of them at once. */
  | { kind: 'page' }
  /** A section the directory of the page opens. */
  | { kind: 'section' }
  /** The list that a page of keys is. */
  | { kind: 'list' }
  /** Behind a button above that list. */
  | { kind: 'button'; action: string }
  /** On a page of its own, behind a link above that list. */
  | { kind: 'link'; action: string }
  /** Beside that list, with one of its rows: its actions, or a tab of its details. */
  | { kind: 'row'; part: 'actions' | 'access' | 'spend' }
  /** A control of the page, by its role and the key of its name. */
  | { kind: 'control'; role: 'button' | 'combobox' | 'group'; name: string }
  /** A line the page says, by its key. */
  | { kind: 'note'; text: string };

/** The pages that show every one of their functions at once: the sign-in flows and the public
 * catalog, which a visitor reads as one page. */
const WHOLE: readonly string[] = ['login', 'onboarding', 'mcp', 'model_hub', 'model_hub_table'];

/** The pages that have no sections, being one list or one conversation, and where each of their
 * functions is. */
const PLACES: Readonly<Record<string, Readonly<Record<string, Place>>>> = {
  'api-keys': {
    list_filter_search: { kind: 'list' },
    create_incl_service_account_and_agent_key: { kind: 'link', action: 'create_key' },
    edit_models_tags_limits_object_permissions: { kind: 'row', part: 'access' },
    rotate_claim_block_unblock_revoke: { kind: 'row', part: 'actions' },
    bulk_update: { kind: 'button', action: 'bulk_update' },
    period_spend: { kind: 'row', part: 'spend' },
    reset_spend_via_adjustment: { kind: 'row', part: 'spend' },
  },
  'chat-api-keys': {
    list: { kind: 'list' },
    create: { kind: 'link', action: 'create_key' },
    revoke: { kind: 'row', part: 'actions' },
  },
  chat: {
    model_select: { kind: 'control', role: 'combobox', name: 'fields.model' },
    multi_turn_stream: { kind: 'control', role: 'group', name: 'pages.chat.transcript' },
    mcp_attach: { kind: 'control', role: 'button', name: 'pages.chat.mcp_attach' },
    attachments: { kind: 'control', role: 'button', name: 'fields.attachment' },
    playground_key_in_memory_only: { kind: 'note', text: 'pages.chat.key_note' },
  },
};

export function placeOf(page: { id: string; functions: readonly string[] }, fn: string): Place {
  if (!page.functions.includes(fn)) throw new Error(`${page.id} has no function ${fn}`);
  const places = PLACES[page.id];
  if (places !== undefined) {
    const place = places[fn];
    if (place === undefined) throw new Error(`${page.id}: nobody said where ${fn} is`);
    return place;
  }
  return page.functions.length === 1 || WHOLE.includes(page.id) ? { kind: 'page' } : { kind: 'section' };
}
