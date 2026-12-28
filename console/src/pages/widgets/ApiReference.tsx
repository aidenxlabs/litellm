import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { TableScroll } from '../../components/DataTable';
import { JsonText } from '../../components/Json';
import { Text } from '../../components/Text';
import { Failure } from '../kit/Failure';
import { inWords } from '../kit/cells';
import { useLoad } from '../kit/useLoad';

interface OpenApiDocument {
  info?: { title?: string; version?: string };
  paths?: Record<string, Record<string, { summary?: string; operationId?: string } | undefined>>;
}

const METHODS = new Set(['get', 'put', 'post', 'delete', 'patch', 'head', 'options']);

interface Operation {
  method: string;
  path: string;
  summary: string;
}

function operationsOf(document: OpenApiDocument): Operation[] {
  return Object.entries(document.paths ?? {}).flatMap(([path, item]) =>
    Object.entries(item)
      .filter(([method]) => METHODS.has(method))
      .map(([method, operation]) => ({
        method: method.toUpperCase(),
        path,
        summary: operation?.summary ?? inWords(operation?.operationId ?? ''),
      })),
  );
}

/** The two documents are part of the console build, read from the build and shown as text. */
const DOCUMENTS = {
  admin: async () => (await import('../../../openapi/admin.json')) as unknown as { default: OpenApiDocument },
  data_plane: async () => (await import('../../../openapi/data_plane.json')) as unknown as { default: OpenApiDocument },
} as const;

function Document({ name }: { name: keyof typeof DOCUMENTS }) {
  const { t } = useTranslation();
  const { state, reload } = useLoad(async () => (await DOCUMENTS[name]()).default, name);
  const [raw, setRaw] = useState(false);
  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') return <Failure error={state.error} onRetry={reload} />;
  const operations = operationsOf(state.data);
  return (
    <div role="group" aria-label={t(`widgets.api_reference_${name}`)}>
      <p>
        <Text>{`${state.data.info?.title ?? ''} ${state.data.info?.version ?? ''}`.trim()}</Text>
      </p>
      <TableScroll label={t('widgets.api_reference_operations')}>
        <table>
          <caption>{t(`widgets.api_reference_${name}`)}</caption>
          <thead>
            <tr>
              <th scope="col">{t('fields.method')}</th>
              <th scope="col">{t('fields.path')}</th>
              <th scope="col">{t('fields.summary')}</th>
            </tr>
          </thead>
          <tbody>
            {operations.map((operation) => (
              <tr key={`${operation.method} ${operation.path}`}>
                <td>
                  <Text>{operation.method}</Text>
                </td>
                <td>
                  <code>
                    <Text>{operation.path}</Text>
                  </code>
                </td>
                <td>
                  <Text>{operation.summary}</Text>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </TableScroll>
      <button type="button" aria-expanded={raw} onClick={() => setRaw((shown) => !shown)}>
        {t(raw ? 'actions.hide_document' : 'actions.show_document')}
      </button>
      {raw ? <JsonText text={JSON.stringify(state.data, null, 2)} /> : null}
    </div>
  );
}

export function ApiReference() {
  return (
    <>
      <Document name="admin" />
      <Document name="data_plane" />
    </>
  );
}
