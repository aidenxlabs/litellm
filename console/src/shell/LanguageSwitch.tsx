import { useTranslation } from 'react-i18next';

import { RowMenu } from '../components/RowMenu';
import { LOCALES, isLocaleCode, switchLanguage } from '../i18n';

/** Switches the UI language in place; labels stay in each language's own script so a reader can
 * always find their way back. */
export function LanguageSwitch() {
  const { t, i18n } = useTranslation();
  const current = isLocaleCode(i18n.language) ? i18n.language : 'en';
  const items = LOCALES.map(({ code, label }) => ({
    key: code,
    label,
    checked: code === current,
    onSelect: () => {
      if (code !== current) void switchLanguage(code);
    },
  }));
  return <RowMenu label={t('shell.language')} icon="globe" items={items} />;
}
