import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { Icon } from './Icon';

/** The one way tenant-controlled text (names, tags, model ids, log fields) reaches the page: a
 * React text node, never markup. */
export function Text({ children }: { children: string | number | null | undefined }) {
  return <>{children ?? ''}</>;
}

/** A button that copies `text` and says whether it could. A `bare` one is its drawing alone, in one line with
 * what it copies. */
export function Copy({ text, label, bare = false }: { text: string; label: string; bare?: boolean }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState<'copied' | 'copy_refused' | undefined>(undefined);
  const copy = async () => {
    try {
      // Over plain HTTP a browser has no clipboard at all, which throws here too.
      await navigator.clipboard.writeText(text);
      setCopied('copied');
    } catch {
      setCopied('copy_refused');
    }
  };
  const Place = bare ? 'span' : 'p';
  return (
    <Place>
      <button
        type="button"
        className={bare ? 'icon-button' : undefined}
        aria-label={bare ? label : undefined}
        onClick={() => void copy()}
      >
        <Icon name="copy" />
        {bare ? null : label}
      </button>{' '}
      <span role="status">{copied === undefined ? null : t(`widgets.client_config_${copied}`)}</span>
    </Place>
  );
}
