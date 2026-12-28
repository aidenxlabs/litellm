import type { HTMLAttributes, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError, NoTeamError } from '../../api/errors';
import type { Refusal } from '../../api/errors';
import { Icon } from '../../components/Icon';
import type { IconName } from '../../components/Icon';
import { Text } from '../../components/Text';

type NoticeLevel = 'neutral' | 'warning' | 'error' | 'ok';

const ICONS: Record<NoticeLevel, IconName> = { neutral: 'info', warning: 'warning', error: 'error', ok: 'ok' };

/** Something the reader has to know, in a box coloured by its level. */
export function Notice({
  level,
  children,
  ...held
}: { level: NoticeLevel; children: ReactNode } & HTMLAttributes<HTMLDivElement>) {
  return (
    <div className="notice" data-level={level} {...held}>
      <Icon name={ICONS[level]} />
      {children}
    </div>
  );
}

/** How bad a failed call is: `neutral` when the caller may not do it at all, `warning` when something
 * can be done about it (a license, a newer version, a wait), `error` for the rest. */
export function failureLevel(error: unknown): 'neutral' | 'warning' | 'error' {
  if (error instanceof NoTeamError) return 'neutral';
  if (!(error instanceof ApiError)) return 'error';
  if (error.status === 403) return error.licenseFeature === undefined ? 'neutral' : 'warning';
  return error.status === 409 || error.status === 412 || error.status === 429 ? 'warning' : 'error';
}

/** A failed call, said in the console's words: refused, changed meanwhile, rate limited, not made
 * for want of a team, or whatever the gateway's own message is, with the fields it names.
 * `refusals` leaves out those that are said beside their field. `onRetry` makes the call again; it is
 * not offered to a caller who may not make it at all. */
export function Failure({
  error,
  refusals = error instanceof ApiError ? error.refusals : [],
  onRetry,
}: {
  error: unknown;
  refusals?: readonly Refusal[];
  onRetry?: () => void;
}) {
  const { t } = useTranslation();
  let said: ReactNode;
  if (error instanceof ApiError) {
    if (error.status === 403 && error.licenseFeature === undefined) said = t('shell.forbidden');
    else if (error.status === 409 || error.status === 412) said = t('shell.conflict');
    else if (error.status === 429) {
      said =
        error.retryAfterSeconds === undefined
          ? t('shell.rateLimitedNow')
          : t('shell.rateLimited', { seconds: error.retryAfterSeconds });
    } else {
      said = (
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
  } else said = error instanceof NoTeamError ? t('shell.noTeam') : t('shell.failed');
  const refused = error instanceof NoTeamError || (error instanceof ApiError && error.status === 403);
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
