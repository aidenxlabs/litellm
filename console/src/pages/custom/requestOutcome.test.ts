import { describe, expect, it } from 'vitest';

import en from '../../i18n/locales/en.json';
import { outcomeText, outcomeTone } from './requestOutcome';
import type { LogRow } from './requestOutcome';

const messages = en as Record<string, string>;

const row = (part: Partial<LogRow>): LogRow => ({
  outcome: 'success',
  http_status: 200,
  error_code: null,
  error_message: null,
  requested_model: 'production',
  key_prefix: '1a2b3c4d',
  rejected_key: null,
  ...part,
});

/** The sentence a reader sees. */
function said(part: Partial<LogRow>): string {
  const { key, values } = outcomeText(row(part));
  const text = messages[key];
  if (text === undefined) throw new Error(`missing i18n key: ${key}`);
  return text.replace(/\{\{(\w+)\}\}/g, (_, name: string) => values[name] ?? `{{${name}}}`);
}

const refused = (reason: string) => ({ id: '01', name: 'mobile-ios', team_id: '02', reason });

describe('requestOutcome', () => {
  it.each([
    ['success', 'Answered'],
    ['client_cancelled', 'Cancelled by the caller'],
    ['rejected_auth', 'No valid key was sent'],
    ['rejected_forbidden', 'The key may not do this'],
    ['rejected_invalid', 'The request was not valid'],
    ['rejected_rate_limit', 'Too many requests'],
    ['rejected_budget', 'The budget is used up'],
    ['upstream_error', 'The provider returned an error'],
    ['gateway_error', 'The gateway failed'],
    ['unavailable', 'The gateway could not take the request'],
    ['blocked_by_guardrail', 'Blocked by a guardrail'],
    ['aborted_by_plugin', 'Stopped by a plugin'],
  ])('says what %s means', (outcome, text) => {
    expect(said({ outcome })).toBe(text);
  });

  it.each([
    ['unknown', 'No key starts with sk-1a2b3c4d…'],
    ['ambiguous', 'Several keys start with sk-1a2b3c4d…'],
    ['deleted', 'The key was deleted'],
    ['expired', 'The key has expired'],
    ['rotated', 'The key was replaced by a new one'],
    // The gateway knows of these only how the key is now, not how it was then.
    ['revoked', 'The key is now revoked'],
    ['blocked', 'The key is now blocked'],
    ['other', 'The key was refused'],
  ])('says why a key was refused: %s', (reason, text) => {
    expect(said({ outcome: 'rejected_auth', http_status: 401, error_code: 'unauthenticated', rejected_key: refused(reason) })).toBe(text);
  });

  it.each([
    ['rejected_invalid', 'model_not_found', 'No such model: production'],
    ['rejected_forbidden', 'model_not_allowed', 'The key may not use production'],
    ['unavailable', 'model_unavailable', 'No provider was ready for production'],
    ['rejected_rate_limit', 'no_deployment_available', 'No provider was ready for production'],
    ['rejected_invalid', 'context_window_exceeded', 'The request was too long for production'],
    // A limit of the provider is not one of the gateway.
    ['rejected_rate_limit', 'upstream_rate_limited', 'The provider had too many requests'],
    ['upstream_error', 'upstream_timeout', 'The provider did not answer in time'],
    ['upstream_error', 'upstream_connection', 'The provider could not be reached'],
    ['upstream_error', 'upstream_auth', 'The provider refused the credentials of the gateway'],
    ['unavailable', 'upstream_overloaded', 'The provider was overloaded'],
  ])('is more exact where the error says more: %s, %s', (outcome, error_code, text) => {
    expect(said({ outcome, error_code })).toBe(text);
  });

  it('names no model that is not there', () => {
    expect(said({ outcome: 'rejected_invalid', error_code: 'model_not_found', requested_model: null })).toBe('The request was not valid');
  });

  it('does not take what the provider said for why a request was stopped', () => {
    for (const outcome of ['client_cancelled', 'blocked_by_guardrail', 'aborted_by_plugin']) {
      expect(said({ outcome, error_code: 'upstream_timeout' })).toBe(said({ outcome }));
    }
  });

  it('falls back on the words of the gateway, then on the status', () => {
    expect(said({ outcome: 'new_kind', error_message: 'something new', http_status: 418 })).toBe('something new');
    expect(said({ outcome: 'new_kind', http_status: 418 })).toBe('The gateway answered with 418');
    expect(said({ outcome: 'rejected_auth', rejected_key: refused('new_reason') })).toBe('No valid key was sent');
  });

  it('is good, stopped or bad', () => {
    expect(outcomeTone(row({}))).toBe('ok');
    expect(outcomeTone(row({ outcome: 'client_cancelled' }))).toBe('warning');
    // A stream can fail after it was answered with 200.
    expect(outcomeTone(row({ outcome: 'upstream_error' }))).toBe('danger');
    expect(outcomeTone(row({ outcome: 'new_kind' }))).toBe('danger');
  });
});
