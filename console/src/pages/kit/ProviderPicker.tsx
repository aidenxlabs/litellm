import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { request } from '../../api/request';
import { NamePicker } from './NamePicker';
import type { NameOption } from './NamePicker';
import { useLoad } from './useLoad';
import type { Load } from './useLoad';

/** One way of a credential to be one of a provider. */
export interface CredentialOffer {
  kind: string;
  /** Whether its key is a token that is sent as it is, and not the key the provider hands out. */
  access_token: boolean;
  /** The values that some fields of its payload can have there, by the field. */
  choices: Readonly<Record<string, readonly string[]>>;
}

/** One parameter that a deployment of a provider can set. */
export interface DeploymentField {
  name: string;
  input: 'text' | 'long' | 'choice';
  options: readonly string[];
  /** Whether every deployment has to have it, some have to, only those that serve something, or none. */
  need: 'required' | 'conditional' | 'feature' | 'optional';
}

/** A model provider of the gateway. */
export interface Provider {
  id: string;
  display_name: string;
  /** The address every customer of it calls, when there is one. */
  base_url: string | null;
  /** The other names the gateway takes for it. */
  aliases: readonly string[];
  credentials: readonly CredentialOffer[];
  deployment_fields: readonly DeploymentField[];
  /** Whose credential a call goes out with. */
  caller_credential: 'deployment' | 'personal_connection' | 'delegated_oauth';
}

export interface ProviderPickerProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
  onChoose?: ((id: string) => void) | undefined;
  required: boolean;
  invalid: boolean;
  describedBy?: string | undefined;
  placeholder?: string | undefined;
  /** The providers, where the form has read them; otherwise they are read when the list is first opened. */
  providers?: Load<readonly Provider[]> | undefined;
}

const ROUTE = '/admin/v1/meta/providers';
const MODELS = '/admin/v1/meta/models';

async function readProviders(signal: AbortSignal): Promise<readonly Provider[]> {
  const { data } = await request<{ providers?: Provider[] }>('GET', ROUTE, { signal });
  return [...(data.providers ?? [])].sort((a, b) => a.display_name.localeCompare(b.display_name));
}

async function readModels(route: string, signal: AbortSignal): Promise<readonly NameOption[]> {
  const { data } = await request<{ models: string[] }>('GET', route, { signal });
  return data.models.map((name) => ({ value: name, name }));
}

/** The providers of the gateway by their names; none are read until they are `wanted`. */
export function useProviders(wanted: boolean): Load<readonly Provider[]> {
  return useLoad(async (signal) => (wanted ? readProviders(signal) : []), wanted ? ROUTE : '').state;
}

/** The control of a field that holds a model of the price catalog, or any other: one of `provider`, by the name it
 * calls it, or any of the catalog for ''. None are offered while the provider is undefined. */
export function ModelPicker({
  provider,
  ...field
}: { provider: string | undefined } & Omit<ProviderPickerProps, 'providers' | 'onChoose'>) {
  const { t } = useTranslation();
  const [opened, setOpened] = useState(false);
  const route = provider === undefined || provider === '' ? MODELS : `${MODELS}?provider=${encodeURIComponent(provider)}`;
  const wanted = provider !== undefined && opened;
  const { state } = useLoad(async (signal) => (wanted ? readModels(route, signal) : []), wanted ? route : '');
  const options = useMemo(
    (): Load<readonly NameOption[]> => (provider === undefined ? { status: 'error', error: undefined } : state),
    [provider, state],
  );
  return <NamePicker {...field} label={t('pickers.model')} options={options} onOpen={() => setOpened(true)} free />;
}

/** The control of a field that holds the id of a provider, which is found by its name, its id and its aliases. */
export function ProviderPicker({ providers, onChoose, ...field }: ProviderPickerProps) {
  const { t } = useTranslation();
  // They are read when the list is first opened, not with the form.
  const [opened, setOpened] = useState(onChoose !== undefined);
  const own = useProviders(providers === undefined && opened);
  const state = providers ?? own;
  const options = useMemo(
    (): Load<readonly NameOption[]> =>
      state.status === 'ready'
        ? {
            status: 'ready',
            data: state.data.map(({ id, display_name, aliases }) => ({
              value: id,
              name: display_name,
              detail: [id, ...aliases].join(', '),
              words: aliases,
            })),
          }
        : state,
    [state],
  );
  return (
    <NamePicker
      {...field}
      label={t('pickers.provider')}
      options={options}
      onChoose={onChoose}
      onOpen={() => setOpened(true)}
    />
  );
}
