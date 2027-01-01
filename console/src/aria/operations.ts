import { request } from '../api/request';
import { defaultWindow, windowQuery } from '../pages/kit/window';

/** What the assistant may do on the management API. The catalog is an allowlist: a call the
 * model names outside it, or with an argument the entry does not declare, is refused before any
 * request is made. A `write` entry runs only after the user confirms it on a card. */
export type ArgKind = 'string' | 'number' | 'boolean' | 'string[]';

export interface ArgSpec {
  kind: ArgKind;
  required: boolean;
  /** Where the argument goes: into the path, the query string or the JSON body. */
  in: 'path' | 'query' | 'body';
  description: string;
}

export interface Operation {
  name: string;
  kind: 'read' | 'write';
  method: 'GET' | 'POST';
  /** `{name}` segments are path arguments. */
  path: string;
  description: string;
  args: Record<string, ArgSpec>;
  /** Fills gateway defaults or cross-field rules once individual arguments pass type checking. */
  finalize?: (query: URLSearchParams, body: Record<string, unknown>) => void;
  /** Writes that create or act must carry an idempotency key. */
  idempotent: boolean;
  /** The permission a change needs. A read has none: the server answers with what the caller may see. */
  needs?: string;
}

const str = (description: string, where: ArgSpec['in'], required = false): ArgSpec => ({
  kind: 'string',
  required,
  in: where,
  description,
});
const num = (description: string, where: ArgSpec['in'], required = false): ArgSpec => ({
  kind: 'number',
  required,
  in: where,
  description,
});
const strList = (description: string, where: ArgSpec['in'], required = false): ArgSpec => ({
  kind: 'string[]',
  required,
  in: where,
  description,
});

function fillWindow(query: URLSearchParams, span: Readonly<Record<string, string>>): void {
  if (!query.has('from') && span['from'] !== undefined) query.set('from', span['from']);
  if (!query.has('to') && span['to'] !== undefined) query.set('to', span['to']);
}

export const OPERATIONS: readonly Operation[] = [
  {
    name: 'get_spend',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/spend',
    description: 'Spend for a scope and UTC day range, optionally grouped.',
    args: {
      scope_type: str(
        'Scope kind: user, team, org, key, project, end_user, agent, tag or membership (defaults to user).',
        'query',
      ),
      scope_id: str('Id of that scope, or "me" for user (defaults to "me").', 'query'),
      from: str('Start UTC day, YYYY-MM-DD (inclusive).', 'query'),
      to: str('End UTC day, YYYY-MM-DD (exclusive).', 'query'),
      group_by: str('Dimension to group by: resource, provider, user or tag.', 'query'),
      granularity: str('Rollup granularity: day or month.', 'query'),
      limit: num('Rows to return.', 'query'),
    },
    finalize: (query) => {
      const scopeType = query.get('scope_type');
      const scopeId = query.get('scope_id');
      if (scopeType === null && scopeId === null) {
        query.set('scope_type', 'user');
        query.set('scope_id', 'me');
      } else if (scopeType === null) {
        if (scopeId === 'me') query.set('scope_type', 'user');
        else throw new OperationError('missing argument: scope_type');
      } else if (scopeId === null) {
        if (scopeType === 'user') query.set('scope_id', 'me');
        else throw new OperationError('missing argument: scope_id');
      }
      fillWindow(query, windowQuery({ days: 30, maxDays: 366 }));
      if (query.get('group_by') === 'model') query.set('group_by', 'resource');
    },
    idempotent: false,
  },
  {
    name: 'get_analytics',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/analytics/{report}',
    description:
      'One analytics report by name (overview, requests, errors, cache, model-insights, tags, user-agents, tools, guardrails, prompt-caching, keys, users, requesters or deployments).',
    args: {
      report: str('Report name.', 'path', true),
      from: str('Start UTC day, YYYY-MM-DD (inclusive).', 'query'),
      to: str('End UTC day, YYYY-MM-DD (inclusive).', 'query'),
      group_by: str('Grouping for requests report: route_family or status.', 'query'),
      granularity: str('Granularity for model-insights report: day or week.', 'query'),
    },
    finalize: (query) => {
      fillWindow(query, defaultWindow({ days: 7, maxDays: 366, inclusive: true }));
    },
    idempotent: false,
  },
  {
    name: 'list_request_logs',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/request-logs',
    description: 'Recent request log rows the caller may see.',
    args: {
      from: str('Start instant, RFC 3339.', 'query'),
      to: str('End instant, RFC 3339.', 'query'),
      limit: num('Rows to return.', 'query'),
      cursor: str('Page cursor.', 'query'),
      outcome: str('Outcome filter (e.g. success, error, rate_limited, guardrail_blocked).', 'query'),
      provider: str('Upstream provider filter.', 'query'),
      route_family: str('Route family filter.', 'query'),
      model_group_id: str('Model group id filter.', 'query'),
      team_id: str('Team id filter.', 'query'),
      key_id: str('API key id filter.', 'query'),
      user_id: str('User id filter, or "me".', 'query'),
      http_status: num('HTTP status code filter.', 'query'),
    },
    finalize: (query) => {
      fillWindow(query, defaultWindow({ days: 1, maxDays: 31, timestamps: true }));
    },
    idempotent: false,
  },
  {
    name: 'list_keys',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/keys',
    description: 'API keys the caller may see.',
    args: { limit: num('Rows to return.', 'query'), q: str('Name prefix.', 'query') },
    idempotent: false,
  },
  {
    name: 'list_teams',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/teams',
    description: 'Teams the caller may see.',
    args: { limit: num('Rows to return.', 'query'), q: str('Name prefix.', 'query') },
    idempotent: false,
  },
  {
    name: 'list_users',
    kind: 'read',
    method: 'GET',
    path: '/admin/v1/users',
    description: 'Users the caller may see.',
    args: { limit: num('Rows to return.', 'query'), q: str('Email prefix.', 'query') },
    idempotent: false,
  },
  {
    name: 'create_key',
    kind: 'write',
    method: 'POST',
    path: '/admin/v1/keys',
    description: 'Issue an API key for a team.',
    args: {
      team_id: str('Team id.', 'body', true),
      name: str('Key name.', 'body', true),
      scopes: strList('Key scopes, e.g. ["inference", "mcp"]. Defaults to ["inference"].', 'body'),
    },
    finalize: (_query, body) => {
      body['scopes'] ??= ['inference'];
    },
    idempotent: true,
    needs: 'keys:write',
  },
  {
    name: 'revoke_key',
    kind: 'write',
    method: 'POST',
    path: '/admin/v1/keys/{key_id}/revoke',
    description: 'Revoke an API key.',
    args: { key_id: str('Key id.', 'path', true) },
    idempotent: true,
    needs: 'keys:write',
  },
  {
    name: 'create_budget_adjustment',
    kind: 'write',
    method: 'POST',
    path: '/admin/v1/budget-adjustments',
    description: 'Credit a budget account.',
    args: {
      scope_type: str('org, team, project, key, user, end_user or membership.', 'body', true),
      scope_id: str('Id of that scope.', 'body', true),
      period: str('day, week, month or total.', 'body', true),
      amount: str('Decimal amount string greater than zero, e.g. "25.00".', 'body', true),
      reason: str('Why, 1 to 1000 characters.', 'body', true),
    },
    idempotent: true,
    needs: 'billing:adjust',
  },
  {
    name: 'create_invitation',
    kind: 'write',
    method: 'POST',
    path: '/admin/v1/invitations',
    description: 'Invite a person to an organization or team.',
    args: {
      org_id: str('Organization id.', 'body', true),
      team_id: str('Team id.', 'body'),
      email: str('Invitee email.', 'body', true),
      role: str('Role to grant.', 'body', true),
    },
    idempotent: true,
    needs: 'invitations:write',
  },
];

const SAFE_SEGMENT = /^[A-Za-z0-9_.-]{1,128}$/;

export class OperationError extends Error {}

export function operationNamed(name: string): Operation {
  const found = OPERATIONS.find((operation) => operation.name === name);
  if (found === undefined) throw new OperationError(`unknown operation: ${name}`);
  return found;
}

function checkKind(name: string, spec: ArgSpec, value: unknown): void {
  if (spec.kind === 'string[]') {
    if (!Array.isArray(value) || !value.every((item) => typeof item === 'string')) {
      throw new OperationError(`argument ${name} must be string[]`);
    }
    return;
  }
  if (typeof value !== spec.kind) throw new OperationError(`argument ${name} must be ${spec.kind}`);
}

export interface Prepared {
  operation: Operation;
  method: string;
  path: string;
  body: Record<string, unknown> | undefined;
}

/** Turns the model's arguments into a request, or throws: unknown arguments, wrong types, missing
 * required ones and path segments that could leave the intended route are all refused. */
export function prepare(name: string, args: unknown): Prepared {
  const operation = operationNamed(name);
  if (typeof args !== 'object' || args === null || Array.isArray(args)) {
    throw new OperationError('arguments must be an object');
  }
  const given = args as Record<string, unknown>;
  for (const key of Object.keys(given)) {
    if (!(key in operation.args)) throw new OperationError(`unknown argument: ${key}`);
  }
  let path = operation.path;
  const query = new URLSearchParams();
  const body: Record<string, unknown> = {};
  for (const [key, spec] of Object.entries(operation.args)) {
    const value = given[key];
    if (value === undefined) {
      if (spec.required) throw new OperationError(`missing argument: ${key}`);
      continue;
    }
    checkKind(key, spec, value);
    if (spec.in === 'path') {
      if (typeof value !== 'string' || !SAFE_SEGMENT.test(value)) {
        throw new OperationError(`argument ${key} is not a valid path segment`);
      }
      path = path.replace(`{${key}}`, encodeURIComponent(value));
    } else if (spec.in === 'query') {
      query.set(key, String(value));
    } else {
      body[key] = value;
    }
  }
  operation.finalize?.(query, body);
  const search = query.toString();
  return {
    operation,
    method: operation.method,
    path: search === '' ? path : `${path}?${search}`,
    body: operation.method === 'POST' ? body : undefined,
  };
}

/** Runs a prepared call on the management API as the signed-in user: the session cookie and the
 * CSRF token, so the server applies the same permissions and audit as a direct call. */
export async function execute(prepared: Prepared): Promise<unknown> {
  const opts: Parameters<typeof request>[2] = {};
  if (prepared.body !== undefined) opts.body = prepared.body;
  if (prepared.operation.idempotent) opts.idempotencyKey = crypto.randomUUID();
  const { data } = await request<unknown>(prepared.method, prepared.path, opts);
  return data;
}

/** Whether a caller who holds `can` may use `operation`. */
export const mayUse = (operation: Operation, can: (permission: string) => boolean): boolean =>
  operation.needs === undefined || can(operation.needs);

/** Whether there is a change the caller may make. */
export const offersChanges = (can: (permission: string) => boolean): boolean =>
  OPERATIONS.some((operation) => operation.kind === 'write' && mayUse(operation, can));

/** The function-calling tool list for the model: the operations the caller may use. */
export function toolsFor(can: (permission: string) => boolean) {
  return OPERATIONS.filter((operation) => mayUse(operation, can)).map(
    (operation) => ({
      type: 'function' as const,
      function: {
        name: operation.name,
        description: operation.description,
        parameters: {
          type: 'object',
          additionalProperties: false,
          properties: Object.fromEntries(
            Object.entries(operation.args).map(([key, spec]) => [
              key,
              spec.kind === 'string[]'
                ? { type: 'array', items: { type: 'string' }, description: spec.description }
                : { type: spec.kind, description: spec.description },
            ]),
          ),
          required: Object.entries(operation.args)
            .filter(([, spec]) => spec.required)
            .map(([key]) => key),
        },
      },
    }),
  );
}
