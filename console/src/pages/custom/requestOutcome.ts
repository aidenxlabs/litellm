import { keyStart } from '../kit/cells';

/** What a row of the request logs says of how the request ended. A row that is known by its id alone has
 * none of it yet. */
export interface LogRow {
  outcome?: string;
  http_status?: number;
  error_code?: string | null;
  error_message?: string | null;
  requested_model?: string | null;
  key_prefix?: string | null;
  /** The key a refused request seems to have used; only its start was compared. */
  rejected_key?: { id: string | null; name: string | null; team_id: string | null; reason: string } | null;
}

/** The outcomes the gateway writes, each with its words. */
const OUTCOMES: ReadonlySet<string> = new Set([
  'success',
  'client_cancelled',
  'rejected_auth',
  'rejected_forbidden',
  'rejected_invalid',
  'rejected_rate_limit',
  'rejected_budget',
  'upstream_error',
  'gateway_error',
  'unavailable',
  'blocked_by_guardrail',
  'aborted_by_plugin',
]);

/** These say it all: an error that came with them is not why the request ended. */
const FINAL: ReadonlySet<string> = new Set(['success', 'client_cancelled', 'blocked_by_guardrail', 'aborted_by_plugin']);

const REASONS: ReadonlySet<string> = new Set([
  'unknown',
  'ambiguous',
  'deleted',
  'expired',
  'rotated',
  'revoked',
  'blocked',
  'other',
]);

/** The errors that say more than the outcome does, and their words; those of `MODEL` name the model. */
const ERRORS: ReadonlyMap<string, string> = new Map([
  ['upstream_rate_limited', 'provider_busy'],
  ['upstream_overloaded', 'provider_overloaded'],
  ['upstream_timeout', 'provider_timeout'],
  ['upstream_connection', 'provider_unreachable'],
  ['upstream_auth', 'provider_auth'],
]);
const MODEL: ReadonlyMap<string, string> = new Map([
  ['model_not_found', 'no_model'],
  ['model_not_allowed', 'model_not_allowed'],
  ['model_unavailable', 'no_provider'],
  ['no_deployment_available', 'no_provider'],
  ['context_window_exceeded', 'too_long'],
]);

const say = (key: string, values: Record<string, string> = {}) => ({ key: `happened.${key}`, values });

/** What happened to a request, in one sentence: the text key and what it names. The reason a key was refused
 * comes first, then the error and the outcome, then the words of the gateway, then the bare status. */
export function outcomeText(row: LogRow): { key: string; values: Record<string, string> } {
  const outcome = row.outcome ?? '';
  const reason = row.rejected_key?.reason ?? '';
  if (REASONS.has(reason)) return say(`key_${reason}`, { key: keyStart(row.key_prefix ?? null) });
  if (!FINAL.has(outcome)) {
    const code = row.error_code ?? '';
    const error = ERRORS.get(code);
    if (error !== undefined) return say(error);
    const ofModel = MODEL.get(code);
    if (ofModel !== undefined && row.requested_model) return say(ofModel, { model: row.requested_model });
  }
  if (OUTCOMES.has(outcome)) return say(outcome);
  if (row.error_message) return say('message', { message: row.error_message });
  return say('status', { status: String(row.http_status ?? '') });
}

/** Whether a request was answered, given up by who sent it, or failed. */
export function outcomeTone(row: LogRow): 'ok' | 'warning' | 'danger' {
  if (row.outcome === 'success') return 'ok';
  return row.outcome === 'client_cancelled' ? 'warning' : 'danger';
}
