import { useTranslation } from 'react-i18next';

import { Text } from '../../components/Text';
import { PageTitle } from '../../shell/Layout';
import { Session, usePlayground } from './playgroundState';

/** The model ids the caller may call, as the data plane lists them. The page shows no price or
 * context window: `GET /v1/models` does not return one. */
export function ModelList() {
  const { t } = useTranslation();
  const held = usePlayground();
  return (
    <>
      <PageTitle id="chat-models" />
      <section aria-labelledby="chat-models-models_with_price_and_context">
        <h2 id="chat-models-models_with_price_and_context">
          {t('pages.chat-models.models_with_price_and_context')}
        </h2>
        <Session held={held}>
          {(pg, team) => (
            <>
              <div className="team-bar">{team}</div>
              {pg.models.length === 0 ? (
                <p>{t('table.empty')}</p>
              ) : (
                <ul>
                  {pg.models.map((id) => (
                    <li key={id}>
                      <Text>{id}</Text>
                    </li>
                  ))}
                </ul>
              )}
            </>
          )}
        </Session>
        <p>{t('pages.chat-models.price_missing')}</p>
      </section>
    </>
  );
}
