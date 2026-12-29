import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useTranslation } from 'react-i18next';

import { getUiConfig, issuePlaygroundKey, listModels } from '../api/client';
import { ApiError } from '../api/errors';
import { JsonText } from '../components/Json';
import { Text } from '../components/Text';
import { useMe } from '../auth/AuthProvider';
import { Notice } from '../pages/kit/Failure';
import { AgentSession, buildAriaSystemPrompt } from './agent';
import type { PendingChange } from './agent';
import { offersChanges } from './operations';
import { resultText } from './toolResults';
import { useDisableAria } from './useDisableAria';

const RENEW_BEFORE_MS = 60_000;

interface Line {
  id: number;
  who: 'user' | 'assistant' | 'note';
  text: string;
}

/** The short-lived key lives only in this object, in memory: never in storage, never in a cookie. */
export class KeyHolder {
  private key: { secret: string; expiresAt: number } | undefined;

  constructor(readonly team: string) {}

  /** The key, minted again when it is about to expire; `signal` abandons the mint of a reader that left. */
  async current(signal?: AbortSignal): Promise<string> {
    if (this.key !== undefined && this.key.expiresAt - Date.now() > RENEW_BEFORE_MS) {
      return this.key.secret;
    }
    const { data } = await issuePlaygroundKey(this.team, signal);
    this.key = { secret: data.secret, expiresAt: Date.parse(data.expires_at) };
    return data.secret;
  }

  /** Makes a call with the key. The gateway keeps one key for a team and its user: when somebody else, such as
   * the assistant beside a conversation, was given a newer one, this one is refused, and made anew once. */
  async call<T>(send: (secret: string) => Promise<T>, signal?: AbortSignal): Promise<T> {
    const secret = await this.current(signal);
    try {
      return await send(secret);
    } catch (error) {
      if (!(error instanceof ApiError && error.status === 401)) throw error;
      if (this.key?.secret === secret) this.key = undefined;
      return send(await this.current(signal));
    }
  }
}

function firstTeam(grants: { scope: { type: string; id?: string } }[]): string | undefined {
  for (const grant of grants) {
    if (grant.scope.type === 'team' && grant.scope.id !== undefined) return grant.scope.id;
  }
  return undefined;
}

/** Whether the assistant is open, and whether the reader turned it off for themselves. */
export interface Assistant {
  open: boolean;
  setOpen: (open: boolean) => void;
  disabled: boolean;
  setDisabled: (disabled: boolean) => void;
}

/** The state of the assistant for the frame that has its button and its place. Ctrl+J or Cmd+J opens and
 * closes it too. */
export function useAssistant(): Assistant {
  const { me } = useMe();
  const [disabled, setDisabled] = useDisableAria(me?.user_id ?? 'anonymous');
  const [open, setOpen] = useState(false);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'j') {
        event.preventDefault();
        setOpen((value) => !value);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  return { open, setOpen, disabled, setDisabled };
}

export function Aria({ assistant }: { assistant: Assistant }) {
  const { t, i18n } = useTranslation();
  const { me, can } = useMe();
  const { open, setOpen, disabled, setDisabled } = assistant;
  const [models, setModels] = useState<string[]>([]);
  const [model, setModel] = useState('');
  const [lines, setLines] = useState<Line[]>([]);
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [change, setChange] = useState<PendingChange | undefined>(undefined);
  const session = useRef<AgentSession | undefined>(undefined);
  const holder = useRef<KeyHolder | undefined>(undefined);
  const dataPlane = useRef<string>('');
  const nextId = useRef(0);
  const modelId = useId();
  const inputId = useId();
  const team = me === undefined ? undefined : firstTeam(me.grants);

  const note = useCallback((who: Line['who'], text: string) => {
    nextId.current += 1;
    setLines((current) => [...current, { id: nextId.current, who, text }]);
  }, []);

  useEffect(() => {
    if (!open || disabled || team === undefined || models.length > 0) return undefined;
    const controller = new AbortController();
    const keys = (holder.current ??= new KeyHolder(team));
    void (async () => {
      try {
        const config = await getUiConfig(controller.signal);
        dataPlane.current = config.data.data_plane_base_url;
        const reply = await keys.call((key) => listModels(dataPlane.current, key, controller.signal), controller.signal);
        const ids = reply.data.data.map((entry) => entry.id);
        setModels(ids);
        setModel((current) => (ids.length === 0 ? '' : ids.includes(current) ? current : (ids[0] ?? '')));
      } catch {
        note('note', t('aria.unreachable'));
      }
    })();
    return () => controller.abort();
  }, [open, disabled, team, models.length, note, t]);

  useEffect(() => {
    session.current = undefined;
  }, [model, can]);

  useEffect(() => {
    session.current?.setSystemPrompt(buildAriaSystemPrompt(i18n.language));
  }, [i18n.language]);

  async function handle(step: Promise<Awaited<ReturnType<AgentSession['send']>>>) {
    setBusy(true);
    try {
      const result = await step;
      if (result.type === 'answer') {
        note('assistant', result.text);
        setChange(undefined);
      } else {
        setChange(result.change);
      }
    } catch {
      note('note', t('aria.unreachable'));
    } finally {
      setBusy(false);
    }
  }

  function ask(event: FormEvent) {
    event.preventDefault();
    const text = input.trim();
    const keys = holder.current;
    if (text === '' || model === '' || keys === undefined) return;
    session.current ??= new AgentSession({
      dataPlaneBase: dataPlane.current,
      withKey: (send) => keys.call(send),
      model,
      can,
      systemPrompt: buildAriaSystemPrompt(i18n.language),
      onOutcome: (outcome) =>
        note('note', outcome.ok ? t('aria.done') : t('aria.failed', { message: outcome.message })),
    });
    note('user', text);
    setInput('');
    void handle(session.current.send(text));
  }

  async function answerCard(approved: boolean) {
    const current = session.current;
    if (current === undefined || change === undefined) return;
    setChange(undefined);
    if (!approved) note('note', t('aria.cancelled'));
    await handle(current.resolve(approved));
  }

  if (disabled || !open) return null;
  return (
    <aside className="aria-panel" aria-label={t('aria.title')}>
      <h2>{t('aria.title')}</h2>
      {offersChanges(can) ? null : <p>{t('aria.readOnly')}</p>}
      {team === undefined ? (
        <Notice level="neutral" role="alert">
          {t('aria.noTeam')}
        </Notice>
      ) : null}
      {models.length === 0 && team !== undefined ? null : (
        <div>
          <label htmlFor={modelId}>{t('aria.model')}</label>
          <select id={modelId} value={model} onChange={(event) => setModel(event.target.value)}>
            {models.map((id) => (
              <option key={id} value={id}>
                {id}
              </option>
            ))}
          </select>
        </div>
      )}
      <ol aria-live="polite">
        {lines.map((line) => (
          <li key={line.id} data-who={line.who}>
            <Text>{line.text}</Text>
          </li>
        ))}
      </ol>
      {change === undefined ? null : (
        <section role="group" aria-label={t('aria.confirmTitle')}>
          <h3>{t('aria.confirmTitle')}</h3>
          <p>
            <Text>{change.name}</Text>
          </p>
          <JsonText text={resultText(change.args)} />
          <button type="button" onClick={() => void answerCard(false)}>
            {t('aria.cancel')}
          </button>
          <button type="button" onClick={() => void answerCard(true)}>
            {t('aria.confirm')}
          </button>
        </section>
      )}
      <form onSubmit={ask}>
        <div>
          <label htmlFor={inputId}>{t('aria.input')}</label>
          <input id={inputId} value={input} onChange={(event) => setInput(event.target.value)} />
        </div>
        <button type="submit" disabled={busy || model === '' || change !== undefined}>
          {busy ? t('aria.thinking') : t('aria.send')}
        </button>
      </form>
      <button type="button" onClick={() => setOpen(false)}>
        {t('aria.close')}
      </button>
      <button type="button" onClick={() => setDisabled(true)}>
        {t('aria.disable')}
      </button>
    </aside>
  );
}
