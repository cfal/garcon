import { GIT_DIFF_LIMITS } from '../../runtime/git/types.js';
import { GIT_MAX_REQUEST_BYTES } from '../../../../../common/git-execution.js';
import { GIT_REQUEST_FIELDS } from '../../../../../common/git-request-validation.js';
import { GitServiceError } from '../../../../../common/git-error.js';
import { isGitRefKind } from '../../../../../common/git-refs.js';
import { isRecord } from '../../../../../common/json.js';
import type { GitMethod } from '../../../../../common/git.js';
import type { RouteHandler } from '../lib/http-route-types.js';
import { withJsonBody } from '../lib/json-route.js';
import { executorIdFromValue } from './executor-target.js';
import { gitRouteFailure } from './git-executor-service.js';
import type { JsonBody } from './route-helpers.js';

export function validContextLines(value: unknown): number | null {
  const context = typeof value === 'number' ? value : Number(value ?? 5);
  if (!Number.isInteger(context) || context < 0 || context > GIT_DIFF_LIMITS.maxContextLines) {
    return null;
  }
  return context;
}

export function validPositiveLimit(value: unknown, fallback: number, max: number): number | null {
  const limit = value === null || value === undefined ? fallback : Number(value);
  if (!Number.isInteger(limit) || limit <= 0 || limit > max) return null;
  return limit;
}

export function validateGitHttpFields(method: GitMethod, input: unknown, extra: readonly string[] = []): void {
  const fields: readonly string[] = ['executorId', 'project', ...GIT_REQUEST_FIELDS[method], ...extra,
    ...(method === 'checkout' ? ['branch'] : []), ...(method === 'getRefs' ? ['direction'] : [])];
  if (!isRecord(input) || Object.keys(input).some(key => !fields.includes(key))) {
    throw new GitServiceError('GIT_INVALID_INPUT', `Invalid Git ${method} request fields`);
  }
  if (Buffer.byteLength(JSON.stringify(input)) > GIT_MAX_REQUEST_BYTES) {
    throw new GitServiceError('GIT_REQUEST_TOO_LARGE', 'Git request is too large. Select fewer paths.');
  }
  executorIdFromValue(input.executorId);
  for (const key of ['force', 'detach', 'includeUntracked']) {
    if (input[key] !== undefined && typeof input[key] !== 'boolean') throw new GitServiceError('GIT_INVALID_INPUT', `Invalid ${key}`);
  }
  if (input.refKind !== undefined && !isGitRefKind(input.refKind)) throw new GitServiceError('GIT_INVALID_INPUT', 'Invalid ref kind');
}

export function gitJsonBody(method: GitMethod, handler: (body: JsonBody, request: Request) => Promise<Response>): RouteHandler {
  return withJsonBody(async (body: JsonBody, request: Request) => {
    try { assertGitBodyUrl(request); validateGitHttpFields(method, body); return await handler(body, request); }
    catch (error) { return gitRouteFailure(error); }
  });
}

export function assertGitBodyUrl(request: Request): void {
  if (new URL(request.url).search) throw new GitServiceError('GIT_INVALID_INPUT', 'Git body-routed requests do not accept query parameters');
}

export function gitQuery(method: GitMethod, handler: RouteHandler): RouteHandler {
  return async (request, url, server, context) => {
    try {
      for (const key of url.searchParams.keys()) {
        if (url.searchParams.getAll(key).length !== 1) throw new GitServiceError('GIT_INVALID_INPUT', `Duplicate ${key}`);
      }
      validateGitHttpFields(method, Object.fromEntries(url.searchParams));
      return await handler(request, url, server, context);
    } catch (error) { return gitRouteFailure(error); }
  };
}
