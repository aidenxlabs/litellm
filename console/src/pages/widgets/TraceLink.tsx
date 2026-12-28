import { useId, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { ApiError, request } from '../../api/request';
import { Text } from '../../components/Text';
import { Failure, Notice } from '../kit/Failure';
import { useSavedSettings } from '../kit/SettingForm';
import { useLoad } from '../kit/useLoad';

interface Observability {
  value: { trace_url_template: string | null };
}

/** The link to a trace in the reader's own telemetry backend: the gateway's `https` template with
 * the trace id in its `{trace_id}` place. A template that is not `https` makes no link. */
export function traceUrl(template: string, traceId: string): string | undefined {
  if (!template.startsWith('https://') || !template.includes('{trace_id}')) return undefined;
  return template.replaceAll('{trace_id}', encodeURIComponent(traceId));
}

/** The template, or null while none was ever saved. */
async function readTemplate(signal: AbortSignal): Promise<string | null> {
  try {
    const { data } = await request<Observability>('GET', '/admin/v1/settings/observability', { signal });
    return data.value.trace_url_template;
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return null;
    throw error;
  }
}

export function TraceLink() {
  const { t } = useTranslation();
  const id = useId();
  const { state, reload } = useLoad(readTemplate, 'observability');
  useSavedSettings(reload);
  const [traceId, setTraceId] = useState('');
  const [link, setLink] = useState<string | undefined>(undefined);
  const [refused, setRefused] = useState(false);

  if (state.status === 'loading') return <p role="status">{t('shell.loading')}</p>;
  if (state.status === 'error') {
    // Who may not read the template is told so by the setting itself, which stands below.
    if (state.error instanceof ApiError && state.error.status === 403) return null;
    return <Failure error={state.error} onRetry={reload} />;
  }
  const template = state.data;
  if (template === null || template === '') return <p>{t('widgets.trace_link_unset')}</p>;

  function open(event: FormEvent) {
    event.preventDefault();
    const url = template === null ? undefined : traceUrl(template, traceId.trim());
    setLink(url);
    setRefused(url === undefined);
  }

  return (
    <form onSubmit={open} aria-label={t('actions.open_trace')}>
      <label htmlFor={id}>{t('fields.trace_id')}</label>
      <input id={id} type="text" required value={traceId} onChange={(event) => setTraceId(event.target.value)} />
      <button type="submit" className="primary">
        {t('actions.open_trace')}
      </button>
      {refused ? (
        <Notice level="error" role="alert">
          {t('widgets.trace_link_refused')}
        </Notice>
      ) : null}
      {link === undefined ? null : (
        <a href={link} target="_blank" rel="noreferrer noopener">
          <Text>{link}</Text>
        </a>
      )}
    </form>
  );
}
