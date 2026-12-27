import { useCallback, useEffect, useRef, useState } from 'react';

export type Load<T> =
  | { status: 'loading' }
  | { status: 'error'; error: unknown }
  | { status: 'ready'; data: T };

/** Runs `load` on mount and whenever `key` changes; `reload` runs it again. The three states a
 * page shows (loading, error, ready) are the three values of the result. A read that is repeated, by
 * `reload` or every `pollMs`, replaces the data in place, without showing the loading state; a
 * failed read shows its failure. `rereading` says that what `reload` asked for is not there yet. */
export function useLoad<T>(
  load: (signal: AbortSignal) => Promise<T>,
  key: string,
  pollMs?: number,
): { state: Load<T>; reload: () => void; rereading: boolean } {
  const [state, setState] = useState<Load<T>>({ status: 'loading' });
  const [round, setRound] = useState(0);
  const [answered, setAnswered] = useState(0);
  // `key` stands for everything `load` closes over.
  const run = useCallback(load, [key]);

  const last = useRef<typeof run | undefined>(undefined);
  useEffect(() => {
    const controller = new AbortController();
    const again = last.current === run;
    last.current = run;
    setState((held) => (again && held.status === 'ready' ? held : { status: 'loading' }));
    const settle = (next: Load<T>) => {
      if (controller.signal.aborted) return;
      setState(next);
      setAnswered(round);
    };
    const read = () =>
      run(controller.signal).then(
        (data) => settle({ status: 'ready', data }),
        (error: unknown) => settle({ status: 'error', error }),
      );
    void read();
    const timer = pollMs === undefined ? undefined : setInterval(() => void read(), pollMs);
    return () => {
      controller.abort();
      if (timer !== undefined) clearInterval(timer);
    };
  }, [run, round, pollMs]);

  const reload = useCallback(() => setRound((n) => n + 1), []);
  return { state, reload, rereading: answered !== round };
}
