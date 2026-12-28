import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { useLocation, useNavigate } from 'react-router-dom';

import { getMe, login as loginCall, logout as logoutCall } from '../api/client';
import type { Me } from '../api/client';
import { ApiError } from '../api/errors';
import { runtime } from '../api/request';
import { isPublicPath } from '../routes';
import { loginPath } from './session';

type Status = 'loading' | 'anonymous' | 'authenticated' | 'error';

interface AuthState {
  status: Status;
  me: Me | undefined;
  signIn: (email: string, password: string) => Promise<Me>;
  signOut: () => Promise<void>;
  /** Reads the caller again: after a flow that signs in without the login form (onboarding). */
  refresh: () => Promise<Me>;
}

const AuthContext = createContext<AuthState | undefined>(undefined);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<Status>('loading');
  const [me, setMe] = useState<Me | undefined>(undefined);
  const navigate = useNavigate();
  const location = useLocation();
  const here = `${location.pathname}${location.search}`;

  useEffect(() => {
    runtime.onUnauthorized = () => {
      setMe(undefined);
      setStatus('anonymous');
      if (location.pathname !== '/login' && !isPublicPath(location.pathname)) {
        navigate(loginPath(here), { replace: true });
      }
    };
    return () => {
      runtime.onUnauthorized = undefined;
    };
  }, [navigate, location.pathname, here]);

  useEffect(() => {
    // Unmounted, the read is abandoned: its reply, a 401 included, reaches no handler.
    const controller = new AbortController();
    getMe(controller.signal)
      .then(({ data }) => {
        if (controller.signal.aborted) return;
        setMe(data);
        setStatus('authenticated');
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        setStatus(error instanceof ApiError && error.status === 401 ? 'anonymous' : 'error');
      });
    return () => {
      controller.abort();
    };
  }, []);

  const signIn = useCallback(async (email: string, password: string) => {
    await loginCall(email, password);
    const { data } = await getMe();
    setMe(data);
    setStatus('authenticated');
    return data;
  }, []);

  const refresh = useCallback(async () => {
    const { data } = await getMe();
    setMe(data);
    setStatus('authenticated');
    return data;
  }, []);

  const signOut = useCallback(async () => {
    await logoutCall();
    setMe(undefined);
    setStatus('anonymous');
  }, []);

  const value = useMemo(
    () => ({ status, me, signIn, signOut, refresh }),
    [status, me, signIn, signOut, refresh],
  );
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth(): AuthState {
  const state = useContext(AuthContext);
  if (state === undefined) throw new Error('useAuth needs an AuthProvider');
  return state;
}

/** Who may read something that not everyone who may open its page can: whoever has a role of the whole gateway
 * (`platform`), one of an organization or above it (`organization`), or the permission that is named. */
export type Reader = 'platform' | 'organization' | `${string}:${string}`;

/** What has to hold of the caller: one of these, or all of several. */
export type Readers = Reader | readonly Reader[];

export interface Caller {
  me: Me | undefined;
  can: (permission: string) => boolean;
  reads: (readers: Readers) => boolean;
  /** The organization they administer, where they have no role of the whole gateway: what they add is of it,
   * for the gateway takes what names no organization to be for all of them, and refuses it. */
  organization: string | undefined;
}

/** What `me` may do. Permissions it was not told are denied. */
export function callerOf(me: Me | undefined): Caller {
  const can = (permission: string) => me?.permissions?.includes(permission) ?? false;
  const holdsRoleOf = (...scopes: string[]) => me?.grants.some(({ scope }) => scopes.includes(scope.type)) ?? false;
  const holds = (reader: Reader) => {
    if (reader === 'platform') return holdsRoleOf('platform');
    return reader === 'organization' ? holdsRoleOf('platform', 'org') : can(reader);
  };
  const administered = me?.grants.flatMap(({ scope }) => (scope.type === 'org' ? [scope.id] : [])) ?? [];
  return {
    me,
    can,
    reads: (readers) => [readers].flat().every(holds),
    organization: holds('platform') ? undefined : administered[0],
  };
}

/** The caller and what it may do. The server decides every request; the console only hides what
 * it already knows would be refused. */
export function useMe(): Caller {
  const { me } = useAuth();
  return useMemo(() => callerOf(me), [me]);
}
