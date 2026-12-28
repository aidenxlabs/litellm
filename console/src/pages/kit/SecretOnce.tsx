import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

import { Text } from '../../components/Text';
import { Notice } from './Failure';

/** A secret the gateway returns once. It lives in the state of the component that asked for it,
 * is shown here until dismissed, and is written nowhere: not storage, not a URL. `children` is what else
 * there is to say of it. */
export function SecretOnce({ secret, onDismiss, children }: { secret: string; onDismiss: () => void; children?: ReactNode }) {
  const { t } = useTranslation();
  return (
    <Notice level="ok" role="status" aria-label={t('kit.secretTitle')}>
      <p>{t('kit.secretOnce')}</p>
      <output>
        <code>
          <Text>{secret}</Text>
        </code>
      </output>
      {children}
      <button type="button" onClick={onDismiss}>
        {t('kit.secretDone')}
      </button>
    </Notice>
  );
}
