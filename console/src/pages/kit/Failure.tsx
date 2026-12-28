import type { ComponentProps, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError } from '../../api/errors';
import type { Refusal } from '../../api/errors';
import { Icon } from '../../components/Icon';
import type { IconName } from '../../components/Icon';
import { Text } from '../../components/Text';
import type { Absent } from './types';

type NoticeLevel = 'neutral' | 'warning' | 'error' | 'ok';

const ICONS: Record<NoticeLevel, IconName> = { neutral: 'info', warning: 'warning', error: 'error', ok: 'ok' };

/** Something the reader has to know, in a box coloured by its level. */
export function Notice({
  level,
  children,
  ...held
}: { level: NoticeLevel; children: ReactNode } & ComponentProps<'div'>) {
  return (
    <div className="notice" data-level={level} {...held}>
      <Icon name={ICONS[level]} />
      {children}
    </div>
  );
}

/** How bad a failed call is: `neutral` when the caller may not do it at all, `warning` when something
 * can be done about it (a newer version, a wait), `error` for the rest. */
export function failureLevel(error: unknown): 'neutral' | 'warning' | 'error' {
  if (!(error instanceof ApiError)) return 'error';
  if (error.status === 403) return 'neutral';
  return error.status === 409 || error.status === 412 || error.status === 429 ? 'warning' : 'error';
}

/** The text of `absent`, when that is what the failed read says. */
export const absentText = (error: unknown, absent: Absent | undefined): string | undefined =>
  error instanceof ApiError && error.status === absent?.status ? absent.text : undefined;

/** Why a call failed, in the console's words: refused, changed meanwhile, rate limited, or
 * whatever the gateway's own message is, with the fields it names. `refusals` leaves out those that are
 * said beside their field. */
export function Reason({
  error,
  refusals = error instanceof ApiError ? error.refusals : [],
}: {
  error: unknown;
  refusals?: readonly Refusal[] | undefined;
}) {
  const { t } = useTranslation();
  if (!(error instanceof ApiError)) return t('shell.failed');
  if (error.status === 403) return t('shell.refused');
  if (error.status === 409 || error.status === 412) return t('shell.conflict');
  if (error.status === 429) {
    return error.retryAfterSeconds === undefined
      ? t('shell.rateLimitedNow')
      : t('shell.rateLimited', { seconds: error.retryAfterSeconds });
  }
  return (
    <>
      <Text>{`${error.code}: ${error.message}`}</Text>
      {refusals.length === 0 ? null : (
        <ul>
          {refusals.map(({ path, reason }) => (
            <li key={`${path} ${reason}`}>
              <code>
                <Text>{path}</Text>
              </code>
              <Text>{reason === error.message ? '' : ` ${reason}`}</Text>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

/** A failed call and its `Reason`, in a box. `onRetry` makes the call again; it is not offered to a
 * caller who may not make it at all. */
export function Failure({
  error,
  refusals,
  onRetry,
}: {
  error: unknown;
  refusals?: readonly Refusal[];
  onRetry?: () => void;
}) {
  const { t } = useTranslation();
  const said = <Reason error={error} refusals={refusals} />;
  const refused = error instanceof ApiError && error.status === 403;
  return (
    <Notice level={failureLevel(error)} role="alert">
      {onRetry === undefined || refused ? (
        said
      ) : (
        <div>
          {said}{' '}
          <button type="button" className="link-button" onClick={onRetry}>
            {t('actions.retry')}
          </button>
        </div>
      )}
    </Notice>
  );
}
