# Console Model Provider Picker Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace plain-text model provider inputs and filters in the console with a searchable combobox (`ProviderPicker`) backed by `GET /admin/v1/meta/providers`.

**Architecture:** Introduce a focused `ProviderPicker` combobox component in `console/src/pages/kit/ProviderPicker.tsx` that reuses the console's existing `.picker` listbox styling and `label + input[role='combobox']` chevron without coupling model provider strings to `ObjectPicker`'s 26-char ULID (`WHOLE_ID`) rules. Expose it via `FieldType = 'provider'` (`provider()` spec helper) across the 6 model-provider form fields in `models.ts` and the `'provider'` filter in `ListBar.tsx` (`LOG_FILTERS`), leaving non-model `provider` fields (such as `subscription_accounts`) untouched.

**Tech Stack:** React 19, TypeScript 5.9, react-i18next, Vitest 5 + Testing Library.

**Spec:** `docs/superpowers/specs/2026-12-29-console-provider-picker-design.md`

## Global Constraints

- Zero backend changes: read `GET /admin/v1/meta/providers` (`{ providers: { id: string; aliases: string[] }[] }`) lazily on first open.
- Never apply `WHOLE_ID` (26-char ULID) validation to provider identifiers.
- Leave `usageSpecs.usage.subscription_accounts`, `search-tools`, and `identity-providers` untouched.
- Strict i18n (`strictI18n`): all UI and ARIA strings come from `console/src/i18n/locales/en.json` (`pickers.provider`, `pickers.noProvider`, `pickers.empty`, `shell.loading`, `kit.chooseOne`, `kit.notSet`).
- Graceful fallback: if `GET /admin/v1/meta/providers` fails, render a plain `<input type="text">` (no `role="combobox"`, no `.picker` popover) so manual entry still works.
- Conventional Commits with lowercase descriptions (enforced by `.githooks/commit-msg`).

## Review Focus

1. **Re-opening with an already-selected provider (`value === 'openai'`)**: Opening the dropdown when `value` already matches a listed `id` (and the user has not started editing) must display the full sorted provider list with `'openai'` marked `aria-selected="true"`, rather than filtering down to a single row; typing afterwards switches to substring filtering. (Tested in Task 1.)
2. **Unique alias normalization vs ambiguous prefix on `Enter` / `blur`**: Typing an exact `id` or `alias` belonging to a single provider (`'azure'` -> `'azure_openai'`) normalizes to canonical `id` on `Enter` or `blur`; typing an ambiguous substring matching multiple providers (`'bedrock'` prefix vs `'bedrock'` + `'bedrock_agents'`) does not overwrite typed text on `blur`. (Tested in Task 1.)
3. **IME composition (`keyCode === 229` / `isComposing`) and `Escape` containment**: IME `Enter` never selects or submits; pressing `Escape` when the provider listbox is open closes only the listbox (`preventDefault()`) without dismissing an enclosing `Create` drawer (`SidePanel`) or `MoreFilters` popover. (Tested in Task 1 and Task 2.)
4. **Gateway `/admin/v1/meta/providers` error degradation**: A `500` reply from `/admin/v1/meta/providers` drops `role="combobox"` and the `.picker` popover while keeping `<input type="text">` editable and submittable. (Tested in Task 1.)
5. **Non-model `provider` fields remain plain text**: `usage.subscription_accounts` `Create` form keeps `Provider` as a plain text `<input>` (`role !== 'combobox'`) and never queries `/admin/v1/meta/providers`. (Tested in Task 2.)

---

### Task 1: `ProviderPicker` Component and i18n Keys

**Files:**
- Modify: `console/src/i18n/locales/en.json`
- Create: `console/src/pages/kit/ProviderPicker.tsx`
- Test: `console/src/pages/kit/ProviderPicker.test.tsx`

**Interfaces:**
- Consumes:
  - `request<T>(method, path, options)` from `../../api/request`
  - `useLoad(load, key)` from `./useLoad`
  - `isComposing`, `keepInView` from `./ObjectPicker`
  - `Text` from `../../components/Text`
- Produces:
  ```ts
  export interface ProviderEntry {
    id: string;
    aliases: readonly string[];
  }

  export interface ProviderPickerProps {
    id: string;
    value: string;
    onChange: (value: string) => void;
    onChoose?: ((id: string) => void) | undefined;
    required: boolean;
    invalid: boolean;
    describedBy?: string | undefined;
    placeholder?: string | undefined;
  }

  export function ProviderPicker(props: ProviderPickerProps): ReactElement;
  ```

- [ ] **Step 1: Write the failing unit tests in `console/src/pages/kit/ProviderPicker.test.tsx`**

Cover:
1. Does not fetch `/admin/v1/meta/providers` until opened; on click, fetches and sorts providers by `id`, shows comma-joined `aliases` in `.hint`, and calls `onChange('azure_openai')` when clicked.
2. When opened with `value="openai"` already selected, lists all providers with `openai` marked `aria-selected="true"`; once the user types, filters case-insensitively across `id` and `aliases`; shows `Nothing matches.` when none match and `There are none yet.` when `providers` is empty.
3. Supports `ArrowDown`/`ArrowUp` + `Enter`, ignores IME `Enter` (`keyCode: 229`), normalizes a unique exact `id` or `alias` match (`azure` -> `azure_openai`) on `Enter` and `blur`, leaves ambiguous partial text untouched on `blur`, and calls `preventDefault()` on `Escape` when closing the open list (`onChoose === undefined`).
4. In `onChoose` mode (standalone filter), opens immediately on mount and calls `onChoose(id)` when an option is clicked or uniquely matched with `Enter`.
5. When `GET /admin/v1/meta/providers` returns `500`, drops `role="combobox"` and the listbox while still forwarding typed text through `onChange`.

- [ ] **Step 2: Run `ProviderPicker.test.tsx` to verify RED**

Run: `./node_modules/.bin/vitest run --reporter=dot src/pages/kit/ProviderPicker.test.tsx` (in `console/`)
Expected: FAIL (`Cannot find module './ProviderPicker'`)

- [ ] **Step 3: Add i18n keys and implement `ProviderPicker` in `console/src/pages/kit/ProviderPicker.tsx`**

- In `console/src/i18n/locales/en.json`, add `"pickers.provider": "Providers"` and `"pickers.noProvider": "Nothing matches."`.
- Implement `ProviderPicker` following `ObjectPicker`'s structure (`div.picker > ul[role="listbox"] + p[role="status"].hint`, `onMouseDown={(e) => e.preventDefault()}`), tracking whether the user is actively typing (`typing: boolean`) vs inspecting an already-chosen `id` so reopening a selected provider displays every option with `aria-selected`.

- [ ] **Step 4: Run `ProviderPicker.test.tsx` and `typecheck` to verify GREEN**

Run: `npm run typecheck && ./node_modules/.bin/vitest run --reporter=dot src/pages/kit/ProviderPicker.test.tsx` (in `console/`)
Expected: PASS (all tests in `ProviderPicker.test.tsx` pass, 0 type errors)

- [ ] **Step 5: Commit Task 1**

```bash
git add .gitignore docs/superpowers/specs/2026-12-29-console-provider-picker-design.md docs/superpowers/plans/2026-12-29-console-provider-picker.md console/src/i18n/locales/en.json console/src/pages/kit/ProviderPicker.tsx console/src/pages/kit/ProviderPicker.test.tsx
git commit -m "feat(console): add searchable ProviderPicker combobox"
```

---

### Task 2: Wire `FieldType = 'provider'` into Form Panels and Model Specs

**Files:**
- Modify: `console/src/pages/kit/types.ts`
- Modify: `console/src/pages/specs/helpers.ts`
- Modify: `console/src/pages/kit/Panels.tsx`
- Modify: `console/src/pages/specs/models.ts`
- Test: `console/src/pages/kit/Panels.test.tsx`

**Interfaces:**
- Consumes: `ProviderPicker` from `./ProviderPicker` (Task 1).
- Produces:
  - `FieldType` in `console/src/pages/kit/types.ts` includes `'provider'`.
  - `export const provider = (name = 'provider', required = false): Field => ({ name, type: 'provider', required });` in `console/src/pages/specs/helpers.ts`.
  - `FieldInput` in `console/src/pages/kit/Panels.tsx` handles `case 'provider':` with `<ProviderPicker id={id} value={value} onChange={onChange} required={common.required} invalid={invalid} describedBy={common['aria-describedby']} placeholder={t(field.required === true ? 'kit.chooseOne' : 'kit.notSet')} />`.
  - `console/src/pages/specs/models.ts` uses `provider(...)` on:
    1. `DEPLOYMENTS` `create`: `provider('provider', true)`
    2. `DEPLOYMENTS` `rowForms` (`save`): `provider('provider')`
    3. `CREDENTIALS` `create`: `provider('allowed_provider')`
    4. `test_draft`: `provider('provider', true)`
    5. `ADJUSTMENTS` `create`: `provider('provider')`
    6. `estimate_cost`: `provider('provider')`

- [ ] **Step 1: Write failing integration tests in `console/src/pages/kit/Panels.test.tsx`**

Add tests verifying:
1. On `/models`, opening `Create` on the Deployments list renders `Provider` as a `combobox` (`placeholder="Choose one"`), lists `/admin/v1/meta/providers` options with aliases, pressing `Escape` closes the listbox without closing the `Create` drawer, and choosing `azure_openai` sends `provider: 'azure_openai'` in `POST /admin/v1/deployments`; opening a deployment row detail renders `Provider` in the `Save` form as a `combobox` pre-filled with the row's provider and expands the full provider list on click.
2. `Allowed provider` on Credential `Create` (`placeholder="Not set"`), `Provider` on `test_draft`, and `Provider` on `/cost-tracking` (`margin_and_discount` `Create` and `cost_estimator`) all render as `combobox`, whereas `Provider` on `/usage?section=subscription_accounts` `Create` remains a plain text `<input>` (`role !== 'combobox'`) and never requests `/admin/v1/meta/providers`.

- [ ] **Step 2: Run `Panels.test.tsx` to verify RED**

Run: `./node_modules/.bin/vitest run --reporter=dot src/pages/kit/Panels.test.tsx -t "provider"` (in `console/`)
Expected: FAIL (`Provider` is a plain `<input>` without `role="combobox"`)

- [ ] **Step 3: Implement `FieldType = 'provider'`, `provider()` helper, `FieldInput` branch, and `models.ts` spec updates**

Update `types.ts`, `helpers.ts`, `Panels.tsx`, and the 6 fields in `models.ts`.

- [ ] **Step 4: Run `Panels.test.tsx`, static `pageRegistry.test.tsx` checks, and `typecheck` to verify GREEN**

Run: `npm run typecheck && ./node_modules/.bin/vitest run --reporter=dot src/pages/kit/Panels.test.tsx && ./node_modules/.bin/vitest run --reporter=dot src/pages/pageRegistry.test.tsx -t "every "` (in `console/`)
Expected: PASS

- [ ] **Step 5: Commit Task 2**

```bash
git add console/src/pages/kit/types.ts console/src/pages/specs/helpers.ts console/src/pages/kit/Panels.tsx console/src/pages/specs/models.ts console/src/pages/kit/Panels.test.tsx
git commit -m "feat(console): use ProviderPicker across model and credential forms"
```

---

### Task 3: Wire `ProviderPicker` into `ListBar` Filters

**Files:**
- Modify: `console/src/pages/kit/ListBar.tsx`
- Test: `console/src/pages/kit/ListBar.test.tsx`

**Interfaces:**
- Consumes: `ProviderPicker` from `./ProviderPicker` (Task 1).
- Produces:
  - `FilterField` in `console/src/pages/kit/ListBar.tsx` renders `<ProviderPicker>` when `typeof filter === 'string' && name === 'provider'` (`required={false}`, `invalid={wrong}`, `onChoose={onChoose}`).
  - `FilterBox` hides the redundant `<button type="submit">` when `name === 'provider'` (matching `ObjectPicker` single-filter behavior, while `Enter` still submits `HangingForm`).

- [ ] **Step 1: Write failing tests in `console/src/pages/kit/ListBar.test.tsx`**

Add tests verifying:
1. A standalone `'provider'` filter in `ListBar` opens `ProviderPicker` with no `Apply` button, lists providers from `/admin/v1/meta/providers`, commits `{ provider: 'anthropic' }` in one click, and labels the filter button `Provider: anthropic`.
2. Inside `MoreFilters` (matching `LOG_MORE` on Request Logs), selecting a provider from `ProviderPicker` or typing an unlisted historical provider name and clicking `Apply` commits `{ provider: ... }` without triggering a `WHOLE_ID` error.

- [ ] **Step 2: Run `ListBar.test.tsx` to verify RED**

Run: `./node_modules/.bin/vitest run --reporter=dot src/pages/kit/ListBar.test.tsx -t "provider"` (in `console/`)
Expected: FAIL (`Provider` filter renders a plain `<input>` with an `Apply` button and no `listbox`)

- [ ] **Step 3: Update `FilterField` and `FilterBox` in `console/src/pages/kit/ListBar.tsx`**

Wire `ProviderPicker` when `name === 'provider'` and suppress `<button type="submit">` in `FilterBox` when `name === 'provider'`.

- [ ] **Step 4: Run `ListBar.test.tsx` and `typecheck` to verify GREEN**

Run: `npm run typecheck && ./node_modules/.bin/vitest run --reporter=dot src/pages/kit/ListBar.test.tsx` (in `console/`)
Expected: PASS

- [ ] **Step 5: Commit Task 3**

```bash
git add console/src/pages/kit/ListBar.tsx console/src/pages/kit/ListBar.test.tsx
git commit -m "feat(console): use ProviderPicker for provider list filters"
```

---

## Closing Verification

- [ ] Run `npm run typecheck && npm run build` in `console/` — Expected: exit 0.
- [ ] Run all standalone Vitest unit suites in `console/`:
  `./node_modules/.bin/vitest run --reporter=dot src/pages/kit/ProviderPicker.test.tsx src/pages/kit/Panels.test.tsx src/pages/kit/ListBar.test.tsx src/components/Json.test.tsx src/components/jsonCheck.test.ts src/pages/kit/cells.test.ts src/pages/kit/decimal.test.ts src/pages/kit/listAddress.test.ts src/pages/kit/settingDraft.test.ts src/pages/custom/createKeyBody.test.ts src/pages/custom/requestOutcome.test.ts src/pages/custom/spendTotals.test.ts` — Expected: exit 0, 0 failures.
