import { useTranslation } from 'react-i18next';

import { compare, money } from '../pages/kit/decimal';

/** From here on a limit is said to be close. */
const CLOSE = 0.8;

/** How much of a limit is used, as a bar and in words. */
export function Meter({ used, limit, label }: { used: string; limit: string; label: string }) {
  const { t } = useTranslation();
  const spent = compare(used, limit) >= 0;
  // A bar needs no more than a number: what is read are the words beside it.
  const part = spent ? 1 : Math.max(0, Number(used) / Number(limit));
  return (
    <div className="meter">
      <p>
        <span>{label}</span>
        <span>{t('kit.usedOf', { used: money(used), limit: money(limit) })}</span>
      </p>
      <progress aria-label={label} value={part} data-level={spent ? 'danger' : part >= CLOSE ? 'warning' : undefined} />
    </div>
  );
}
