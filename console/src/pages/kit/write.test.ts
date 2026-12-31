import { describe, expect, it } from 'vitest';

import type { Provider, ProviderRegion } from './ProviderPicker';
import type { Field, RowForm, Submit } from './types';
import {
  FieldError,
  accepted,
  addressIn,
  addressOf,
  addressed,
  bodyOf,
  carried,
  filledIn,
  isPart,
  officialOf,
  paramsIn,
  placeholdersOf,
  rowBody,
  sameAddress,
  settled,
  untouched,
  withParam,
} from './write';
import type { Addressed, ReadCredential } from './write';

const region = (id: string, base_url: string): ProviderRegion => ({ id, name: id, base_url });

const provider = (...regions: readonly ProviderRegion[]): Provider => ({
  id: 'vendor',
  display_name: 'Vendor',
  base_url: null,
  aliases: [],
  credentials: [],
  deployment_fields: [],
  caller_credential: 'deployment',
  regions,
  retirement: null,
});

const FOUNDRY = 'https://{resource}.services.ai.azure.com';
const PROJECT = `${FOUNDRY}/api/projects/{project}`;

const AZURE = provider(region('resource', 'https://{resource}.openai.azure.com'));
const AZURE_AI = provider(region('resource', FOUNDRY));
const AZURE_AGENTS = provider(region('project', PROJECT));
const VERTEX = provider(
  region('global', 'https://aiplatform.googleapis.com'),
  region('us', 'https://aiplatform.us.rep.googleapis.com'),
  region('eu', 'https://aiplatform.eu.rep.googleapis.com'),
  region('regional', 'https://{location}-aiplatform.googleapis.com'),
);
const BEDROCK = provider(region('regional', 'https://bedrock-runtime.{region}.amazonaws.com'));
const MANTLE = provider(
  region('v1', 'https://bedrock-mantle.{region}.api.aws/v1'),
  region('openai-v1', 'https://bedrock-mantle.{region}.api.aws/openai/v1'),
  region('anthropic-v1', 'https://bedrock-mantle.{region}.api.aws/anthropic/v1'),
);
const DATABRICKS = provider(
  region('aws', 'https://{workspace}.cloud.databricks.com/serving-endpoints'),
  region('azure', 'https://{workspace}.azuredatabricks.net/serving-endpoints'),
  region('gcp', 'https://{workspace}.gcp.databricks.com/serving-endpoints'),
);
const ALIBABA = provider(
  region('ap-southeast-1', 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1'),
  region('ap-southeast-1-workspace', 'https://{workspace_id}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('us-east-1', 'https://{workspace_id}.us-east-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('eu-central-1', 'https://{workspace_id}.eu-central-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('ap-northeast-1', 'https://{workspace_id}.ap-northeast-1.maas.aliyuncs.com/compatible-mode/v1'),
  region('cn-hongkong', 'https://cn-hongkong.dashscope.aliyuncs.com/compatible-mode/v1'),
  region('cn-beijing', 'https://dashscope.aliyuncs.com/compatible-mode/v1'),
);
const DEEPSEEK = provider(region('default', 'https://api.deepseek.com'));

describe('an official address', () => {
  it('names each part that differs between customers once', () => {
    expect(placeholdersOf('https://api.deepseek.com')).toEqual([]);
    expect(placeholdersOf(PROJECT)).toEqual(['resource', 'project']);
    expect(placeholdersOf('https://{region}.example/{region}')).toEqual(['region']);
  });

  it('keeps the name of a part that is not filled in', () => {
    expect(filledIn(PROJECT, {})).toBe(PROJECT);
    expect(filledIn(PROJECT, { resource: 'contoso', project: '' })).toBe('https://contoso.services.ai.azure.com/api/projects/{project}');
    expect(filledIn(PROJECT, { resource: 'contoso', project: 'chat' })).toBe('https://contoso.services.ai.azure.com/api/projects/chat');
    // A value is no pattern of a replacement.
    expect(filledIn('https://{region}.example', { region: '$&' })).toBe('https://$&.example');
  });

  it.each<[string, Provider, string, Record<string, string>, string]>([
    ['Azure OpenAI', AZURE, 'resource', { resource: 'contoso' }, 'https://contoso.openai.azure.com'],
    ['Azure AI Foundry', AZURE_AI, 'resource', { resource: 'contoso' }, 'https://contoso.services.ai.azure.com'],
    [
      'a Foundry project',
      AZURE_AGENTS,
      'project',
      { resource: 'contoso', project: 'chat' },
      'https://contoso.services.ai.azure.com/api/projects/chat',
    ],
    ['Vertex AI, global', VERTEX, 'global', {}, 'https://aiplatform.googleapis.com'],
    ['Vertex AI, US', VERTEX, 'us', {}, 'https://aiplatform.us.rep.googleapis.com'],
    ['Vertex AI, EU', VERTEX, 'eu', {}, 'https://aiplatform.eu.rep.googleapis.com'],
    ['Vertex AI, one location', VERTEX, 'regional', { location: 'us-central1' }, 'https://us-central1-aiplatform.googleapis.com'],
    ['Bedrock Mantle, v1', MANTLE, 'v1', { region: 'us-east-1' }, 'https://bedrock-mantle.us-east-1.api.aws/v1'],
    ['Bedrock Mantle, OpenAI', MANTLE, 'openai-v1', { region: 'us-east-1' }, 'https://bedrock-mantle.us-east-1.api.aws/openai/v1'],
    [
      'Bedrock Mantle, Anthropic',
      MANTLE,
      'anthropic-v1',
      { region: 'us-east-1' },
      'https://bedrock-mantle.us-east-1.api.aws/anthropic/v1',
    ],
    ['Databricks on AWS', DATABRICKS, 'aws', { workspace: 'dbc-1' }, 'https://dbc-1.cloud.databricks.com/serving-endpoints'],
    ['Databricks on Azure', DATABRICKS, 'azure', { workspace: 'adb-1.2' }, 'https://adb-1.2.azuredatabricks.net/serving-endpoints'],
    ['Databricks on Google Cloud', DATABRICKS, 'gcp', { workspace: '1.2' }, 'https://1.2.gcp.databricks.com/serving-endpoints'],
    ['Alibaba Cloud, ap-southeast-1', ALIBABA, 'ap-southeast-1', {}, 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1'],
    ...['ap-southeast-1-workspace', 'us-east-1', 'eu-central-1', 'ap-northeast-1'].map(
      (id): [string, Provider, string, Record<string, string>, string] => [
        `Alibaba Cloud, ${id}`,
        ALIBABA,
        id,
        { workspace_id: 'ws-1' },
        `https://ws-1.${id.replace('-workspace', '')}.maas.aliyuncs.com/compatible-mode/v1`,
      ],
    ),
    ['Alibaba Cloud, cn-hongkong', ALIBABA, 'cn-hongkong', {}, 'https://cn-hongkong.dashscope.aliyuncs.com/compatible-mode/v1'],
    ['Alibaba Cloud, cn-beijing', ALIBABA, 'cn-beijing', {}, 'https://dashscope.aliyuncs.com/compatible-mode/v1'],
  ])('is found again by what it was filled in with: %s', (_, vendor, id, parts, address) => {
    const from = vendor.regions.find((one) => one.id === id);
    expect(filledIn(from?.base_url ?? '', parts)).toBe(address);
    expect(officialOf(vendor, address)).toEqual({ region: from, parts });
  });

  it('is found before anything is filled in, and with one part of two', () => {
    expect(officialOf(AZURE_AGENTS, PROJECT)).toEqual({ region: AZURE_AGENTS.regions[0], parts: {} });
    expect(officialOf(AZURE_AGENTS, 'https://contoso.services.ai.azure.com/api/projects/{project}')).toEqual({
      region: AZURE_AGENTS.regions[0],
      parts: { resource: 'contoso' },
    });
  });

  it('is found as the gateway writes it: with a slash at its end, and its host in small letters', () => {
    expect(officialOf(DEEPSEEK, 'https://api.deepseek.com/')).toEqual({ region: DEEPSEEK.regions[0], parts: {} });
    expect(officialOf(DEEPSEEK, 'https://API.DeepSeek.com')).toEqual({ region: DEEPSEEK.regions[0], parts: {} });
    expect(officialOf(AZURE, 'https://contoso.OpenAI.azure.com/')).toEqual({ region: AZURE.regions[0], parts: { resource: 'contoso' } });
    expect(officialOf(DATABRICKS, 'https://dbc-1.cloud.databricks.com/serving-endpoints/')).toEqual({
      region: DATABRICKS.regions[0],
      parts: { workspace: 'dbc-1' },
    });
  });

  it('is not what somebody wrote by hand', () => {
    expect(officialOf(BEDROCK, '')).toBeUndefined();
    expect(officialOf(BEDROCK, 'https://vpce-0123-abcd.bedrock-runtime.us-east-1.vpce.amazonaws.com')).toBeUndefined();
    expect(officialOf(BEDROCK, 'https://bedrock-runtime.cn-north-1.amazonaws.com.cn')).toBeUndefined();
    expect(officialOf(BEDROCK, 'http://bedrock-runtime.us-east-1.amazonaws.com')).toBeUndefined();
    expect(officialOf(DATABRICKS, 'https://dbc-1.cloud.databricks.com/Serving-Endpoints')).toBeUndefined();
    expect(officialOf(AZURE_AI, 'https://contoso.services.ai.azure.com/api/projects/chat')).toBeUndefined();
    expect(officialOf(AZURE_AI, 'https://contoso.services.ai.azure.com.services.ai.azure.com')).toBeUndefined();
    expect(officialOf(provider(), 'https://api.deepseek.com')).toBeUndefined();
  });
});

describe('a part of an official address', () => {
  it.each(['a/b', '', 'a..b', 'a b', 'contoso.services.ai.azure.com', 'Contoso.Services.AI.Azure.com', 'https://contoso'])(
    'cannot be %j',
    (value) => expect(isPart(FOUNDRY, 'resource', value)).toBe(false),
  );

  it('can be anything a host or a path has between two slashes', () => {
    for (const value of ['contoso', 'adb-1.2', 'my_project', 'A1']) {
      expect(isPart(PROJECT, 'resource', value)).toBe(true);
      expect(isPart(PROJECT, 'project', value)).toBe(true);
    }
    // What follows the one is nothing to the other.
    expect(isPart(PROJECT, 'project', 'x.services.ai.azure.com')).toBe(true);
  });
});

describe('two addresses', () => {
  it.each([
    ['https://api.deepseek.com', 'https://api.deepseek.com/'],
    ['https://API.deepseek.com/v1', 'https://api.deepseek.com/v1/'],
    ['https://api.deepseek.com:443/v1', 'https://api.deepseek.com/v1'],
    ['rediss://Cache.example.com:6379', 'rediss://cache.example.com:6379/'],
    [FOUNDRY, FOUNDRY],
  ])('are the same: %s and %s', (a, b) => {
    expect(sameAddress(a, b)).toBe(true);
    expect(sameAddress(b, a)).toBe(true);
  });

  it.each([
    ['https://api.deepseek.com/v1', 'https://api.deepseek.com/V1'],
    ['https://api.deepseek.com', 'http://api.deepseek.com'],
    ['https://api.deepseek.com', 'https://api.deepseek.com:8443'],
    ['https://api.deepseek.com', 'https://api.deepseek.com/v1'],
    ['https://api.deepseek.com', ''],
    ['not an address', 'nor is this'],
  ])('are not the same: %s and %s', (a, b) => {
    expect(sameAddress(a, b)).toBe(false);
    expect(sameAddress(b, a)).toBe(false);
  });
});

describe('an endpoint with a part of its address still to be filled in', () => {
  const fields: readonly Field[] = [{ name: 'endpoint', type: 'endpoint', required: true }, { name: 'upstream_model' }];
  const create: Submit = { method: 'POST', path: '/admin/v1/deployments', fields };
  const save: RowForm = { action: 'save', submit: { method: 'PATCH', path: '/admin/v1/deployments/{id}', fields } };
  const endpoint = (base_url: string) => JSON.stringify({ kind: 'url', base_url });

  /** The field that `make` refuses. */
  function refused(make: () => unknown): string | undefined {
    try {
      make();
    } catch (error) {
      if (error instanceof FieldError) return error.field;
      throw error;
    }
    return undefined;
  }

  it('is not sent by a form that creates, nor by one that changes', () => {
    expect(refused(() => bodyOf(create, { endpoint: endpoint(FOUNDRY) }))).toBe('endpoint');
    const before = { endpoint: endpoint('https://contoso.services.ai.azure.com') };
    expect(refused(() => rowBody(save, before, { endpoint: endpoint(PROJECT) }, new Set()))).toBe('endpoint');
  });

  it('is sent once it is whole, and so is one of the cluster, which has no address', () => {
    expect(bodyOf(create, { endpoint: endpoint('https://contoso.services.ai.azure.com') })).toEqual({
      endpoint: { kind: 'url', base_url: 'https://contoso.services.ai.azure.com' },
    });
    expect(bodyOf(create, { endpoint: JSON.stringify({ kind: 'k8s_service', service_host: 'vllm' }) })).toEqual({
      endpoint: { kind: 'k8s_service', service_host: 'vllm' },
    });
  });
});

describe('an address that is kept as text', () => {
  const address = { name: 'base_url', label: 'address', type: 'address', clears: true } as const;
  const create = { method: 'POST', path: '/admin/v1/credentials', fields: [address] } as const;
  const change: RowForm = { action: 'set_address', submit: { method: 'PATCH', path: '/admin/v1/credentials/{id}', fields: [address] } };
  const stored = 'https://contoso.services.ai.azure.com/';

  it('is sent as it is, and not at all while it is empty', () => {
    expect(bodyOf(create, { base_url: stored })).toEqual({ base_url: stored });
    expect(bodyOf(create, { base_url: '' })).toEqual({});
  });

  it('is changed, taken away with null, or left alone', () => {
    const before = { base_url: stored };
    expect(rowBody(change, before, { base_url: 'https://a.test' }, new Set()).body).toEqual({ base_url: 'https://a.test' });
    expect(rowBody(change, before, { base_url: '' }, new Set()).body).toEqual({ base_url: null });
    expect(rowBody(change, before, before, new Set()).body).toBeUndefined();
  });

  it('is not sent with a part still to be filled in', () => {
    const open = 'https://{resource}.services.ai.azure.com';
    expect(() => bodyOf(create, { base_url: open })).toThrow(expect.objectContaining({ field: 'base_url' }));
    expect(() => rowBody(change, { base_url: stored }, { base_url: open }, new Set())).toThrow(expect.objectContaining({ field: 'base_url' }));
  });
});

describe('the address that the form of a deployment fills in', () => {
  const FIELDS: readonly Field[] = [
    { name: 'provider', type: 'provider' },
    { name: 'endpoint', type: 'endpoint' },
    { name: 'params', type: 'provider_params' },
    { name: 'credential_id' },
    { name: 'region' },
  ];
  const param = (name: string) => ({ name, input: 'text' as const, options: [], need: 'conditional' as const });
  const named = (id: string, of: Provider, rest: Partial<Provider> = {}): Provider => ({ ...of, id, display_name: id, ...rest });
  const SPEECH = 'https://{region}.tts.speech.microsoft.com';
  const PROVIDERS = [
    named('anthropic', provider(), { base_url: 'https://api.anthropic.com' }),
    named('azure_ai', AZURE_AI, { aliases: ['foundry'] }),
    named('azure_speech', provider(region('regional', SPEECH)), { deployment_fields: [param('region')] }),
    named('bedrock', BEDROCK, { deployment_fields: [param('region'), param('guardrail_id')] }),
    named('mantle', MANTLE, { deployment_fields: [param('region')] }),
    named('openai', provider(), { base_url: 'https://api.openai.com/v1' }),
    named('openai_like', provider()),
    named('sagemaker', provider(region('regional', 'https://runtime.sagemaker.{region}.amazonaws.com')), { deployment_fields: [param('region')] }),
    named('soniox', provider(region('us', 'https://api.soniox.com'), region('eu', 'https://api.eu.soniox.com')), { base_url: 'https://api.soniox.com/' }),
    named('vertex_ai', VERTEX, { deployment_fields: [param('project'), param('location')] }),
    named('vertex_ai_agent_engine', VERTEX, { deployment_fields: [param('project'), param('location')] }),
  ];
  const bedrock = (at: string) => `https://bedrock-runtime.${at}.amazonaws.com`;
  const VPC = 'https://vpce-1.bedrock-runtime.us-east-1.vpce.amazonaws.com';
  const SERVICE = JSON.stringify({ kind: 'k8s_service', service_host: 'vllm' });

  const credential = (name: string, allowed_provider: string | null, base_url: string | null): ReadCredential => ({
    id: `id-${name}`,
    name,
    allowed_provider,
    base_url,
  });
  // The gateway writes a slash after an address without a path.
  const CONTOSO = credential('contoso', 'azure_ai', 'https://contoso.services.ai.azure.com/');
  const FABRIKAM = credential('fabrikam', 'azure_ai', 'https://fabrikam.services.ai.azure.com/');
  const EAST = credential('east', 'bedrock', `${bedrock('us-east-1')}/`);
  const WEST = credential('west', 'bedrock', `${bedrock('us-west-2')}/`);
  const PRIVATE = credential('private', 'bedrock', `${VPC}/`);
  const PROXY = credential('proxy', 'openai', 'https://proxy.example/v1');

  /** A form with these `values`, none of which it filled in itself. */
  const holding = (values: Record<string, string> = {}): Addressed => untouched(values);

  function change(held: Addressed, name: string, value: string): Addressed {
    const field = FIELDS.find((one) => one.name === name);
    if (field === undefined) throw new Error(`no field ${name}`);
    return addressed(FIELDS, field, held.values, { ...held, values: { ...held.values, [name]: value } }, PROVIDERS);
  }
  const provide = (held: Addressed, id: string) => change(held, 'provider', id);
  const write = (held: Addressed, address: string) => change(held, 'endpoint', addressOf(address));
  const set = (held: Addressed, name: string, value: string) => change(held, 'params', withParam(held.values['params'] ?? '', name, value));
  /** Chooses `of`, and takes in what the gateway says of it. */
  const choose = (held: Addressed, of: ReadCredential) => carried(FIELDS, change(held, 'credential_id', of.id), of, PROVIDERS);
  const drop = (held: Addressed) => change(held, 'credential_id', '');
  /** Another provider, and then what the gateway said of the credential that is there. */
  const provideWith = (held: Addressed, id: string, of: ReadCredential) => carried(FIELDS, provide(held, id), of, PROVIDERS);

  const at = (held: Addressed) => addressIn(held.values['endpoint'] ?? '');
  const paramOf = (held: Addressed, name: string) => paramsIn(held.values['params'] ?? '')[name];
  const from = (name: string, address: string | null, ...params: readonly string[]) => ({ address, from: 'credential', name, params });
  const offer = (name: string, address: string | null) => ({ name, address });

  describe('D1: a credential of the provider has one', () => {
    it.each<[string, Addressed]>([
      ['an empty one', provide(holding(), 'azure_ai')],
      ['the one of the provider', provide(holding(), 'soniox')],
      ['one of another credential', choose(provide(holding(), 'azure_ai'), FABRIKAM)],
    ])('takes the place of %s', (_, before) => {
      const of = before.values['provider'] === 'soniox' ? credential('contoso', 'soniox', 'https://api.eu.soniox.com/') : CONTOSO;
      const after = choose(before, of);
      expect(at(after)).toBe(of.base_url);
      expect(after.filled).toEqual(from('contoso', of.base_url));
      expect(after.offered).toBeUndefined();
    });

    it('is taken in when the provider is chosen after it', () => {
      const first = choose(holding(), CONTOSO);
      expect(first.values).toEqual({ credential_id: CONTOSO.id });
      const after = provideWith(first, 'azure_ai', CONTOSO);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.filled).toEqual(from('contoso', CONTOSO.base_url));
    });

    it('is taken in where the credential has another name of the provider', () => {
      const after = choose(provide(holding(), 'azure_ai'), { ...CONTOSO, allowed_provider: 'foundry' });
      expect(at(after)).toBe(CONTOSO.base_url);
    });

    it.each<[string, ReadCredential]>([
      ['is of another provider', EAST],
      ['is of no provider', credential('loose', null, 'https://loose.example/')],
      ['has no address', credential('bare', 'openai', null)],
    ])('stays the one of the provider where the credential %s', (_, of) => {
      const after = choose(provide(holding(), 'openai'), of);
      expect(at(after)).toBe('https://api.openai.com/v1');
      expect(after.filled).toEqual({ address: 'https://api.openai.com/v1', from: 'provider' });
      expect(after.offered).toBeUndefined();
    });
  });

  describe('D2: the address there is not of the form', () => {
    const written = write(provide(holding(), 'azure_ai'), 'https://fabrikam.services.ai.azure.com');
    const picked = write(provide(holding(), 'soniox'), 'https://api.eu.soniox.com');
    const stored = holding({ provider: 'azure_ai', endpoint: addressOf(FABRIKAM.base_url ?? ''), credential_id: FABRIKAM.id });
    const own = holding({ provider: 'openai', endpoint: addressOf('https://api.openai.com/v1') });

    it.each<[string, Addressed, ReadCredential]>([
      ['written by hand, though it looks like an official one', written, CONTOSO],
      ['written by hand', write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO],
      ['chosen from the official ones', picked, credential('contoso', 'soniox', 'https://api.jp.soniox.com/')],
      ['the one a deployment had with another credential', stored, CONTOSO],
      ['the one a deployment had, though every customer calls it', own, credential('contoso', 'openai', 'https://eu.api.openai.com/v1')],
    ])('stays where it was %s, and the other is offered', (_, before, of) => {
      const after = choose(before, of);
      expect(at(after)).toBe(at(before));
      expect(after.offered).toEqual(offer('contoso', of.base_url));

      const taken = accepted(FIELDS, after, PROVIDERS);
      expect(at(taken)).toBe(of.base_url);
      expect(taken.filled).toEqual(from('contoso', of.base_url));
      expect(taken.offered).toBeUndefined();
      // From here on it is of the form, which may change it.
      expect(at(choose(taken, { ...of, id: 'id-next', name: 'next', base_url: 'https://next.example/' }))).toBe('https://next.example/');
    });

    it('stays where it was chosen once more, though the form had filled in the same', () => {
      const again = write(write(provide(holding(), 'soniox'), 'https://api.eu.soniox.com'), 'https://api.soniox.com');
      const after = choose(again, credential('eu', 'soniox', 'https://api.eu.soniox.com/'));
      expect(at(after)).toBe('https://api.soniox.com');
      expect(after.offered).toEqual(offer('eu', 'https://api.eu.soniox.com/'));
    });

    it('is not said to differ over a slash or a capital letter', () => {
      for (const same of ['https://contoso.services.ai.azure.com', 'https://Contoso.Services.AI.azure.com/']) {
        const after = choose(write(provide(holding(), 'azure_ai'), same), CONTOSO);
        expect(at(after)).toBe(same);
        expect(after.offered).toBeUndefined();
        expect(after.filled).toBeUndefined();
      }
    });

    it('is offered no more once it is there, or of a credential that is no longer chosen', () => {
      const offered = choose(written, CONTOSO);
      expect(write(offered, 'https://proxy.example').offered).toEqual(offer('contoso', CONTOSO.base_url));
      expect(write(offered, 'https://contoso.services.ai.azure.com').offered).toBeUndefined();
      expect(change(offered, 'credential_id', 'id-next').offered).toBeUndefined();
      expect(drop(offered).offered).toBeUndefined();
      expect(at(drop(offered))).toBe('https://fabrikam.services.ai.azure.com');
      expect(choose(offered, credential('bare', 'azure_ai', null)).offered).toBeUndefined();
    });

    it('is not taken back where it was changed by hand after it came with a credential', () => {
      const edited = write(choose(provide(holding(), 'azure_ai'), CONTOSO), 'https://contoso.services.ai.azure.com/models');
      expect(edited.filled).toBeUndefined();
      expect(edited.offered).toBeUndefined();
      const after = choose(edited, FABRIKAM);
      expect(at(after)).toBe('https://contoso.services.ai.azure.com/models');
      expect(after.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
    });
  });

  describe('D3: the credential goes, or has none', () => {
    const GONE: [string, (held: Addressed) => Addressed][] = [
      ['taken away', drop],
      ['changed for one without an address', (held) => choose(held, credential('bare', 'soniox', null))],
      ['changed for one of another provider', (held) => choose(held, credential('other', 'anthropic', 'https://other.example/'))],
      ['changed for one of no provider', (held) => choose(held, credential('loose', null, null))],
    ];

    it.each(GONE)('leaves the address of the provider when it is %s', (_, go) => {
      const after = go(choose(provide(holding(), 'soniox'), credential('eu', 'soniox', 'https://api.eu.soniox.com/')));
      expect(at(after)).toBe('https://api.soniox.com/');
      expect(after.filled).toEqual({ address: 'https://api.soniox.com/', from: 'provider' });
    });

    it.each(GONE)('leaves none where the provider has none when it is %s, nor what came with it', (_, go) => {
      const with_ = choose(provide(holding(), 'bedrock'), EAST);
      expect(paramOf(with_, 'region')).toBe('us-east-1');
      const after = go(with_);
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'region')).toBeUndefined();
      expect(after.filled).toBeUndefined();
    });

    it.each(GONE)('leaves what was written by hand when it is %s', (_, go) => {
      const after = go(write(choose(provide(holding(), 'soniox'), credential('eu', 'soniox', 'https://api.eu.soniox.com/')), 'https://proxy.example'));
      expect(at(after)).toBe('https://proxy.example');
      expect(after.offered).toBeUndefined();
    });

    it('stays while another is typed or read, but is not said to be of the one that was there', () => {
      const typed = change(choose(provide(holding(), 'bedrock'), EAST), 'credential_id', 'wes');
      expect(at(typed)).toBe(EAST.base_url);
      expect(typed.filled).toEqual({ address: EAST.base_url, from: 'credential', params: ['region'] });
      expect(set(typed, 'region', 'eu-west-1').offered).toBeUndefined();
      // It is still what the form filled in.
      expect(at(choose(typed, WEST))).toBe(WEST.base_url);
      expect(at(drop(typed))).toBe('');
    });
  });

  describe('D4: another provider', () => {
    it.each<[string, Addressed]>([
      ['none', holding({ provider: 'bedrock' })],
      ['the one of the provider before', provide(holding(), 'openai')],
      ['the one of a credential', choose(provide(holding(), 'azure_ai'), CONTOSO)],
      ['one of its own that came with a credential', choose(provide(holding(), 'azure_ai'), credential('own', 'azure_ai', 'https://own.example/'))],
      ['the one of a parameter', set(provide(holding(), 'bedrock'), 'region', 'us-east-1')],
      ['an official one that was chosen', write(provide(holding(), 'azure_ai'), 'https://contoso.services.ai.azure.com')],
      ['an official one with a part to fill in', write(provide(holding(), 'azure_ai'), FOUNDRY)],
      ['the one a deployment had, as the gateway writes it', holding({ provider: 'openai', endpoint: addressOf('https://API.openai.com/v1/') })],
    ])('brings its own in place of %s', (_, before) => {
      const after = provide(before, 'anthropic');
      expect(at(after)).toBe('https://api.anthropic.com');
      expect(after.filled).toEqual({ address: 'https://api.anthropic.com', from: 'provider' });
      expect(after.offered).toBeUndefined();
      const none = provide(before, 'openai_like');
      expect(none.values['endpoint']).toBe('');
      expect(none.filled).toBeUndefined();
    });

    it('leaves what was written by hand', () => {
      const after = provide(write(provide(holding(), 'openai'), 'https://proxy.example/v1'), 'anthropic');
      expect(at(after)).toBe('https://proxy.example/v1');
      expect(after.filled).toBeUndefined();
    });

    it('leaves an official one that is one of its own too: the same provider was chosen again', () => {
      const stored = holding({ provider: 'azure_ai', endpoint: addressOf('https://contoso.services.ai.azure.com/') });
      expect(at(provide(provide(stored, ''), 'azure_ai'))).toBe('https://contoso.services.ai.azure.com/');
      const regional = write(provide(holding(), 'vertex_ai'), 'https://us-central1-aiplatform.googleapis.com');
      expect(at(provide(regional, 'vertex_ai_agent_engine'))).toBe('https://us-central1-aiplatform.googleapis.com');
    });

    it('comes with the provider that is chosen again, where it was named before the providers were known', () => {
      const values = { provider: 'anthropic' };
      const named = addressed(FIELDS, { name: 'provider', type: 'provider' }, {}, holding(values));
      expect(named.values).toEqual(values);
      const after = provide(named, 'anthropic');
      expect(at(after)).toBe('https://api.anthropic.com');
      expect(after.filled).toEqual({ address: 'https://api.anthropic.com', from: 'provider' });
    });

    it.each<[string, Addressed]>([
      ['was written by hand', write(provide(holding(), 'azure_ai'), 'https://proxy.example')],
      ['came with its credential', choose(provide(holding(), 'azure_ai'), CONTOSO)],
      ['was taken away beside the one of its credential', write(choose(provide(holding(), 'azure_ai'), CONTOSO), '')],
      ['a deployment had', holding({ provider: 'azure_ai', endpoint: addressOf('https://contoso.services.ai.azure.com/') })],
      ['is a service of the cluster', holding({ provider: 'azure_ai', endpoint: SERVICE })],
    ])('stays as it is where it %s and the same provider is chosen again', (_, before) => {
      expect(provide(before, 'azure_ai')).toEqual(before);
    });

    it('takes along no address of a credential, though the next one has the same', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const after = provideWith(choose(provide(holding(), 'vertex_ai'), of), 'vertex_ai_agent_engine', of);
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'location')).toBeUndefined();
    });

    it('is nothing while it is typed', () => {
      const before = choose(provide(holding(), 'azure_ai'), CONTOSO);
      const after = provideWith(before, 'azu', CONTOSO);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.filled).toEqual(before.filled);
      expect(at(provideWith(after, 'azure_ai', CONTOSO))).toBe(CONTOSO.base_url);
    });

    it('is offered the address of its credential where another was written by hand', () => {
      const before = write(choose(holding(), CONTOSO), 'https://proxy.example');
      expect(before.offered).toBeUndefined();
      const after = provideWith(before, 'azure_ai', CONTOSO);
      expect(at(after)).toBe('https://proxy.example');
      expect(after.offered).toEqual(offer('contoso', CONTOSO.base_url));
      expect(provideWith(after, 'openai', CONTOSO).offered).toBeUndefined();
    });

    it.each<[string, Addressed]>([
      ['a deployment had', holding({ provider: 'openai', endpoint: addressOf('https://api.openai.com/v1'), credential_id: PROXY.id })],
      ['was written by hand', write(provide(change(holding(), 'credential_id', PROXY.id), 'azure_ai'), 'https://api.openai.com/v1')],
    ])('is not changed where it is the one %s, and that of the provider that is chosen', (_, before) => {
      const after = provideWith(provide(before, ''), 'openai', PROXY);
      expect(at(after)).toBe('https://api.openai.com/v1');
      expect(after.offered).toEqual(offer('proxy', PROXY.base_url));
      // It is given up for another provider all the same.
      expect(at(provide(after, 'anthropic'))).toBe('https://api.anthropic.com');
    });

    it('goes with the credential where the form filled in the address of the provider that is chosen again', () => {
      const before = provide(change(provide(holding(), 'openai'), 'credential_id', PROXY.id), '');
      expect(at(provideWith(before, 'openai', PROXY))).toBe(PROXY.base_url);
    });

    it('keeps a region that was typed, and makes no address of another vendor of it', () => {
      const before = set(provide(holding(), 'bedrock'), 'region', 'eu-west-1');
      const after = provide(before, 'azure_speech');
      expect(after.values['endpoint']).toBe('');
      expect(paramOf(after, 'region')).toBe('eu-west-1');
    });
  });

  describe('D5: a service of the cluster', () => {
    const inside = change(change(holding(), 'provider', 'bedrock'), 'endpoint', SERVICE);

    it('stays as it is, whatever else changes', () => {
      for (const after of [choose(inside, EAST), provide(inside, 'openai'), set(inside, 'region', 'us-east-1'), drop(choose(inside, EAST))]) {
        expect(after.values['endpoint']).toBe(SERVICE);
        expect(after.filled).toBeUndefined();
        expect(after.offered).toBeUndefined();
      }
      expect(paramOf(choose(inside, EAST), 'region')).toBeUndefined();
    });

    it('gives way to the address of the provider, and that one to the address of the credential', () => {
      const eu = credential('eu', 'soniox', 'https://api.eu.soniox.com/');
      const there = change(choose(provide(holding(), 'soniox'), eu), 'endpoint', SERVICE);
      expect(there.filled).toBeUndefined();
      const back = write(there, 'https://api.soniox.com/');
      expect(at(back)).toBe('https://api.soniox.com/');
      expect(back.filled).toEqual({ address: 'https://api.soniox.com/', from: 'provider' });
      expect(back.offered).toBeUndefined();
      const after = carried(FIELDS, back, eu, PROVIDERS);
      expect(at(after)).toBe(eu.base_url);
      expect(after.filled).toEqual(from('eu', eu.base_url));
      // One without an address leaves the one of the provider.
      const none = carried(FIELDS, back, credential('bare', 'soniox', null), PROVIDERS);
      expect(at(none)).toBe('https://api.soniox.com/');
      expect(none.offered).toBeUndefined();
    });

    it('gives way to an address in the region that is there, and the one of the credential is offered', () => {
      const back = write(change(set(inside, 'region', 'eu-west-1'), 'credential_id', EAST.id), '');
      const after = carried(FIELDS, back, EAST, PROVIDERS);
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.offered).toEqual(offer('east', EAST.base_url));
    });

    it('leaves nothing offered behind', () => {
      const offered = choose(write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO);
      expect(change(offered, 'endpoint', SERVICE).offered).toBeUndefined();
    });
  });

  describe('D7: a parameter has a part of it', () => {
    it('is filled in with it where it is empty, and goes with the credential to the next one', () => {
      const first = choose(provide(holding(), 'bedrock'), EAST);
      expect(at(first)).toBe(EAST.base_url);
      expect(paramOf(first, 'region')).toBe('us-east-1');
      expect(first.filled).toEqual(from('east', EAST.base_url, 'region'));
      const next = choose(first, WEST);
      expect(at(next)).toBe(WEST.base_url);
      expect(paramOf(next, 'region')).toBe('us-west-2');
      expect(next.offered).toBeUndefined();
      // The region of the deployment itself says nothing of the address.
      expect(next.values['region']).toBeUndefined();
    });

    it('wins where it is filled in, and the address of the credential is offered', () => {
      const after = choose(set(provide(holding(), 'bedrock'), 'region', 'eu-west-1'), EAST);
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(paramOf(after, 'region')).toBe('eu-west-1');
      expect(after.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
      expect(after.offered).toEqual(offer('east', EAST.base_url));
      expect(at(drop(after))).toBe(bedrock('eu-west-1'));
      expect(at(choose(after, WEST))).toBe(bedrock('eu-west-1'));

      const taken = accepted(FIELDS, after, PROVIDERS);
      expect(at(taken)).toBe(EAST.base_url);
      expect(paramOf(taken, 'region')).toBe('us-east-1');
    });

    it('stays where the credential has the same: both are named', () => {
      const typed = set(provide(holding(), 'bedrock'), 'region', 'us-east-1');
      const after = choose(typed, EAST);
      expect(sameAddress(at(after), bedrock('us-east-1'))).toBe(true);
      expect(after.filled).toMatchObject({ from: 'parameter', name: 'east' });
      expect(after.offered).toBeUndefined();
      // What was typed is not taken away with the credential.
      const gone = drop(after);
      expect(sameAddress(at(gone), bedrock('us-east-1'))).toBe(true);
      expect(paramOf(gone, 'region')).toBe('us-east-1');
      expect(gone.filled).not.toHaveProperty('name');
      expect(at(choose(after, WEST))).toBe(bedrock('us-east-1'));
    });

    it('is not looked at where the credential has an address of its own', () => {
      const empty = choose(provide(holding(), 'bedrock'), PRIVATE);
      expect(at(empty)).toBe(PRIVATE.base_url);
      expect(paramOf(empty, 'region')).toBeUndefined();
      const typed = choose(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), PRIVATE);
      expect(at(typed)).toBe(PRIVATE.base_url);
      expect(paramOf(typed, 'region')).toBe('us-east-1');
      expect(typed.offered).toBeUndefined();
    });

    it.each<[string, Addressed]>([
      ['typed before', set(provide(holding(), 'bedrock'), 'region', 'us-east-1')],
      ['there', holding({ provider: 'bedrock', endpoint: addressOf(VPC), params: '{"provider":{"region":"us-east-1"}}' })],
    ])('stays when the reader leaves an address that was taken, where it was %s', (_, before) => {
      const taken = accepted(FIELDS, choose(write(before, 'https://hand.example'), EAST), PROVIDERS);
      expect(taken.filled).toEqual(from('east', EAST.base_url));
      for (const after of [drop(taken), provide(taken, 'openai'), choose(taken, credential('bare', 'bedrock', null))]) {
        expect(paramOf(after, 'region')).toBe('us-east-1');
        expect(at(after)).not.toBe(EAST.base_url);
      }
      const next = choose(taken, WEST);
      expect(at(next)).toBe(bedrock('us-east-1'));
      expect(next.offered).toEqual(offer('west', WEST.base_url));
    });

    it('goes with an address that was taken where that one brought it', () => {
      for (const region of ['', 'eu-west-1']) {
        const taken = accepted(FIELDS, choose(write(set(provide(holding(), 'bedrock'), 'region', region), VPC), EAST), PROVIDERS);
        expect(paramOf(taken, 'region')).toBe('us-east-1');
        expect(paramOf(drop(taken), 'region')).toBeUndefined();
        expect(at(choose(taken, WEST))).toBe(WEST.base_url);
      }
    });

    it.each([
      ['https://aiplatform.googleapis.com/', 'global'],
      ['https://aiplatform.eu.rep.googleapis.com/', 'eu'],
      ['https://us-central1-aiplatform.googleapis.com/', 'us-central1'],
    ])('is %s for %s of Vertex, and the other way round', (address, location) => {
      const of = credential('g', 'vertex_ai', address);
      const empty = choose(set(provide(holding(), 'vertex_ai'), 'project', 'p-1'), of);
      expect(at(empty)).toBe(address);
      expect(paramsIn(empty.values['params'] ?? '')).toEqual({ project: 'p-1', location });
      const typed = choose(set(provide(holding(), 'vertex_ai'), 'location', 'asia-east1'), of);
      expect(at(typed)).toBe('https://asia-east1-aiplatform.googleapis.com');
      expect(typed.offered).toEqual(offer('g', address));
    });

    it('is no name of a multi-region in the address of a region', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const after = choose(set(provide(holding(), 'vertex_ai'), 'location', 'us'), of);
      expect(at(after)).toBe('https://aiplatform.us.rep.googleapis.com');
    });
  });

  describe('D8: a parameter with a part of it changes', () => {
    it('follows each time, until another address is written by hand', () => {
      const first = set(provide(holding(), 'bedrock'), 'region', 'eu-west-1');
      expect(at(first)).toBe(bedrock('eu-west-1'));
      expect(first.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
      const second = set(first, 'region', 'us-east-1');
      expect(at(second)).toBe(bedrock('us-east-1'));
      const written = write(second, VPC);
      expect(at(set(written, 'region', 'eu-west-1'))).toBe(VPC);
    });

    it.each<[string, Addressed]>([
      ['written by hand', write(provide(holding(), 'bedrock'), bedrock('us-east-1'))],
      ['the one a deployment had', holding({ provider: 'bedrock', endpoint: addressOf(`${bedrock('us-east-1')}/`), params: '{"provider":{"region":"us-east-1"}}' })],
      ['the one of a credential', choose(provide(holding(), 'bedrock'), EAST)],
      ['chosen before there was a region', write(provide(holding(), 'bedrock'), 'https://bedrock-runtime.{region}.amazonaws.com')],
    ])('follows where the address was %s', (_, before) => {
      const after = set(before, 'region', 'eu-west-1');
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.filled).toEqual({ address: bedrock('eu-west-1'), from: 'parameter' });
    });

    it('stays the one that was written or chosen where the parameter says the same', () => {
      const chosen = write(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), 'https://bedrock-runtime.{region}.amazonaws.com');
      const again = set(set(chosen, 'region', ''), 'region', 'us-east-1');
      expect(at(again)).toBe(bedrock('us-east-1'));
      const after = choose(again, PRIVATE);
      expect(at(after)).toBe(bedrock('us-east-1'));
      expect(after.offered).toEqual(offer('private', PRIVATE.base_url));
    });

    it('has the address of the credential offered, until it is that again', () => {
      const moved = set(choose(provide(holding(), 'bedrock'), EAST), 'region', 'eu-west-1');
      expect(moved.offered).toEqual(offer('east', EAST.base_url));
      const back = set(moved, 'region', 'us-east-1');
      expect(back.offered).toBeUndefined();
      expect(back.filled).toEqual({ address: bedrock('us-east-1'), from: 'parameter', name: 'east' });
      // What is typed is of the reader now: another credential does not change it.
      const next = choose(moved, WEST);
      expect(at(next)).toBe(bedrock('eu-west-1'));
      expect(paramOf(next, 'region')).toBe('eu-west-1');
      expect(next.offered).toEqual(offer('west', WEST.base_url));
    });

    it.each([
      ['emptied', ''],
      ['written over', bedrock('us-west-2')],
    ])('has the address of the credential offered too after that one was %s', (_, written) => {
      const before = write(choose(provide(holding(), 'bedrock'), EAST), written);
      expect(before.offered).toBeUndefined();
      const after = set(before, 'region', 'eu-west-1');
      expect(at(after)).toBe(bedrock('eu-west-1'));
      expect(after.offered).toEqual(offer('east', EAST.base_url));
      // Of a credential or a provider that is gone nothing is said.
      expect(set(drop(before), 'region', 'eu-west-1').offered).toBeUndefined();
      expect(set(provide(provide(before, 'openai'), 'bedrock'), 'region', 'eu-west-1').offered).toBeUndefined();
    });

    it('has no address offered of a credential for the provider that was there before', () => {
      const of = credential('g', 'vertex_ai', 'https://us-central1-aiplatform.googleapis.com/');
      const written = write(choose(provide(holding(), 'vertex_ai'), of), 'https://aiplatform.eu.rep.googleapis.com');
      const after = provide(written, 'vertex_ai_agent_engine');
      expect(at(after)).toBe('https://aiplatform.eu.rep.googleapis.com');
      expect(set(after, 'location', 'us').offered).toBeUndefined();
      expect(set(written, 'location', 'us').offered).toEqual(offer('g', of.base_url));
    });

    it.each([
      ['global', 'https://aiplatform.googleapis.com'],
      ['eu', 'https://aiplatform.eu.rep.googleapis.com'],
      ['us', 'https://aiplatform.us.rep.googleapis.com'],
      ['US', 'https://aiplatform.us.rep.googleapis.com'],
      ['us-central1', 'https://us-central1-aiplatform.googleapis.com'],
    ])('has %s at %s', (location, address) => {
      expect(at(set(provide(holding(), 'vertex_ai'), 'location', location))).toBe(address);
      // From whichever address, and letter by letter.
      let typed = set(provide(holding(), 'vertex_ai'), 'location', 'asia-east1');
      for (let end = 1; end <= location.length; end += 1) {
        typed = set(typed, 'location', location.slice(0, end));
        // Vertex has no such host: these three are called at another one, also where they are the start of a region.
        expect(at(typed)).not.toMatch(/\/\/(global|us|eu)-aiplatform/i);
      }
      expect(at(typed)).toBe(address);
      expect(at(set(write(provide(holding(), 'vertex_ai'), 'https://aiplatform.eu.rep.googleapis.com'), 'location', location))).toBe(address);
    });

    it('is part of the official address that is chosen after it, and no other parameter is', () => {
      const typed = write(set(provide(holding(), 'mantle'), 'region', 'us-east-1'), 'https://bedrock-mantle.{region}.api.aws/openai/v1');
      expect(at(typed)).toBe('https://bedrock-mantle.us-east-1.api.aws/openai/v1');
      expect(at(set(typed, 'region', 'eu-west-1'))).toBe('https://bedrock-mantle.eu-west-1.api.aws/openai/v1');
      const us = set(provide(holding(), 'vertex_ai'), 'location', 'us');
      expect(at(write(us, 'https://{location}-aiplatform.googleapis.com'))).toBe('https://aiplatform.us.rep.googleapis.com');
      expect(at(write(provide(holding(), 'azure_ai'), FOUNDRY))).toBe(FOUNDRY);
    });

    it('leaves its name where it is taken away or cannot be a part, and only in an address it made', () => {
      const typed = set(provide(holding(), 'bedrock'), 'region', 'us-east-1');
      for (const value of ['', 'us east', 'us/east']) {
        const after = set(typed, 'region', value);
        expect(at(after)).toBe('https://bedrock-runtime.{region}.amazonaws.com');
        expect(at(set(after, 'region', 'eu-west-1'))).toBe(bedrock('eu-west-1'));
      }
      const stored = holding({ provider: 'bedrock', endpoint: addressOf(bedrock('us-east-1')), params: '{"provider":{"region":"us-east-1"}}' });
      expect(at(set(stored, 'region', ''))).toBe(bedrock('us-east-1'));
      const from_ = choose(provide(holding(), 'bedrock'), EAST);
      expect(at(set(from_, 'region', ''))).toBe(EAST.base_url);
      expect(set(from_, 'region', '').filled).toEqual(from('east', EAST.base_url, 'region'));
    });

    it('leaves the address alone when it is another parameter, or the region of the deployment', () => {
      const before = write(set(provide(holding(), 'bedrock'), 'region', 'us-east-1'), bedrock('us-west-2'));
      expect(at(set(before, 'guardrail_id', 'g-1'))).toBe(bedrock('us-west-2'));
      expect(at(change(before, 'region', 'eu-west-1'))).toBe(bedrock('us-west-2'));
      const other = write(provide(holding(), 'openai'), 'https://proxy.example');
      expect(at(set(other, 'region', 'us-east-1'))).toBe('https://proxy.example');
    });
  });

  describe('D6: what the reader changes', () => {
    const stored = holding({ provider: 'bedrock', endpoint: addressOf(bedrock('us-east-1')), credential_id: EAST.id });

    it('asks a credential for its address when that is another provider or credential', () => {
      expect(provide(stored, 'openai').asks).toBe(true);
      expect(change(stored, 'credential_id', WEST.id).asks).toBe(true);
      expect(set(provide(stored, 'openai'), 'guardrail_id', 'g-1').asks).toBe(true);
    });

    it('does nothing when the same is chosen again', () => {
      const offered = choose(write(provide(holding(), 'azure_ai'), 'https://proxy.example'), CONTOSO);
      expect(change(offered, 'credential_id', CONTOSO.id)).toEqual(offered);
      const filled = choose(provide(holding(), 'azure_ai'), CONTOSO);
      expect(change(filled, 'credential_id', CONTOSO.id)).toEqual(filled);
      expect(provide(filled, 'azure_ai')).toEqual(filled);
      expect(change(stored, 'credential_id', EAST.id)).toEqual(stored);
    });

    it('does not when it is anything else', () => {
      expect(set(stored, 'region', 'eu-west-1').asks).toBe(false);
      expect(write(stored, VPC).asks).toBe(false);
      expect(change(stored, 'region', 'eu-west-1').asks).toBe(false);
    });

    it('asks for it when the address is a URL again after a service of the cluster, and not before', () => {
      const chosen = choose(change(stored, 'endpoint', SERVICE), WEST);
      expect(chosen.asks).toBe(false);
      expect(write(chosen, '').asks).toBe(true);
      const there = change(choose(provide(holding(), 'bedrock'), EAST), 'endpoint', SERVICE);
      expect(there.asks).toBe(false);
      expect(write(there, '').asks).toBe(true);
      expect(write(holding({ provider: 'openai', endpoint: SERVICE, credential_id: PROXY.id }), 'https://api.openai.com/v1').asks).toBe(true);
    });
  });

  describe('after it was saved', () => {
    const sent = choose(provide(holding(), 'azure_ai'), CONTOSO);

    it('is the one of the deployment, whatever else was typed since', () => {
      for (const held of [sent, change(sent, 'region', 'eu-west-1')]) {
        const after = settled(FIELDS, held, sent.values);
        expect(after).toEqual(untouched(held.values));
        const next = choose(after, FABRIKAM);
        expect(at(next)).toBe(CONTOSO.base_url);
        expect(next.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
      }
    });

    it('is still told apart from the one of a credential that was chosen since', () => {
      const before = settled(FIELDS, change(sent, 'credential_id', FABRIKAM.id), sent.values);
      expect(before.asks).toBe(true);
      const after = carried(FIELDS, before, FABRIKAM, PROVIDERS);
      expect(at(after)).toBe(CONTOSO.base_url);
      expect(after.offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
      const written = write(sent, 'https://proxy.example');
      const offered = choose(written, FABRIKAM);
      expect(settled(FIELDS, offered, written.values).offered).toEqual(offer('fabrikam', FABRIKAM.base_url));
    });

    it('is what it was where it is another by now', () => {
      const held = choose(sent, FABRIKAM);
      expect(settled(FIELDS, held, sent.values)).toEqual(held);
    });
  });

  describe('with a part that is no parameter too', () => {
    const open = 'https://{bucket}.s3.{region}.amazonaws.com';
    const bucket = (...params: string[]) => [named('bucket', provider(region('regional', open)), { deployment_fields: params.map(param) })];
    const entered = (fields: readonly Field[], values: Record<string, string>, providers: readonly Provider[]) => {
      const endpoint = fields.find(({ type }) => type === 'endpoint');
      if (endpoint === undefined) throw new Error('no field');
      return at(addressed(fields, endpoint, { provider: 'bucket' }, holding({ provider: 'bucket', ...values }), providers));
    };

    it('leaves that part as it is', () => {
      const params = '{"provider":{"region":"eu-west-1"}}';
      expect(entered(FIELDS, { params, endpoint: addressOf(open) }, bucket('region'))).toBe('https://{bucket}.s3.eu-west-1.amazonaws.com');
      expect(entered(FIELDS, { params, endpoint: addressOf('https://b.s3.{region}.amazonaws.com') }, bucket('region'))).toBe('https://b.s3.eu-west-1.amazonaws.com');
    });

    it('has every part filled in by hand in a form without the parameters', () => {
      const fields = FIELDS.filter(({ type }) => type !== 'provider_params');
      const half = 'https://b.s3.{region}.amazonaws.com';
      expect(entered(fields, { endpoint: addressOf(half) }, bucket('bucket', 'region'))).toBe(half);
    });
  });

  it('is of no concern to a form without one', () => {
    const fields = FIELDS.filter(({ type }) => type !== 'endpoint');
    const held = holding({ provider: 'openai', credential_id: EAST.id });
    const [credentialField] = fields.filter(({ name }) => name === 'credential_id');
    if (credentialField === undefined) throw new Error('no field');
    expect(addressed(fields, credentialField, {}, held, PROVIDERS)).toEqual(held);
    expect(carried(fields, held, EAST, PROVIDERS)).toEqual(held);
  });
});
