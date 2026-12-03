import type { JsonObject } from '@garcon/contract/json';

export const AGENT_INTEGRATION_ERROR_CODES = [
  'AUTH_REQUIRED', 'AUTH_LOGIN_SESSION_MISMATCH', 'AUTH_LOGIN_CODE_INVALID', 'BINARY_NOT_FOUND', 'RATE_LIMITED',
  'TIMEOUT', 'UNAVAILABLE', 'EXECUTOR_BUSY', 'STALE_RESOURCE', 'OUTCOME_UNKNOWN', 'INVALID_SETTINGS',
  'INVALID_ENDPOINT', 'API_PROVIDER_UNAVAILABLE', 'API_PROVIDER_CONFIGURATION_CHANGED',
  'API_PROVIDER_STORAGE_UNAVAILABLE', 'SESSION_NOT_FOUND', 'SESSION_BUSY',
  'PERMISSION_DENIED', 'TRANSCRIPT_UNAVAILABLE', 'PROJECT_PATH_DESTINATION_REJECTED',
  'SEARCH_DISABLED', 'SEARCH_UNAVAILABLE', 'SOURCE_REVISION_CHANGED',
  'PROJECTION_HANDOFF_POST_BOUNDARY_EVENT', 'OPERATION_UNSUPPORTED', 'PROVIDER_FAILURE',
] as const;

export type AgentIntegrationErrorCode = typeof AGENT_INTEGRATION_ERROR_CODES[number];
const integrationErrorCodes: ReadonlySet<unknown> = new Set(AGENT_INTEGRATION_ERROR_CODES);

export function isAgentIntegrationErrorCode(value: unknown): value is AgentIntegrationErrorCode {
  return integrationErrorCodes.has(value);
}

export class AgentIntegrationError extends Error {
  constructor(
    readonly code: AgentIntegrationErrorCode,
    message: string,
    readonly retryable: boolean,
    readonly details?: JsonObject,
  ) {
    super(message);
    this.name = 'AgentIntegrationError';
  }
}

export type AgentDeliveryOutcome = 'not-dispatched' | 'rejected' | 'unknown';

export class AgentCallError extends AgentIntegrationError {
  constructor(
    readonly outcome: AgentDeliveryOutcome,
    message: string,
    code: AgentIntegrationErrorCode = outcome === 'unknown' ? 'OUTCOME_UNKNOWN' : 'UNAVAILABLE',
  ) {
    super(code, message, false);
    this.name = 'AgentCallError';
  }
}

export const AGENT_UNSUPPORTED_SINGLE_QUERY_THINKING_MODE = Object.freeze({
  operation: 'single-query',
  setting: 'thinkingMode',
}) satisfies JsonObject;

export function isUnsupportedSingleQueryThinkingMode(
  error: unknown,
): error is AgentIntegrationError {
  return error instanceof AgentIntegrationError
    && error.code === 'OPERATION_UNSUPPORTED'
    && error.details?.operation === AGENT_UNSUPPORTED_SINGLE_QUERY_THINKING_MODE.operation
    && error.details?.setting === AGENT_UNSUPPORTED_SINGLE_QUERY_THINKING_MODE.setting;
}
