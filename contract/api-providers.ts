import { isExecutorId } from './executors.js';
import { parseProviderProxy, type ProviderProxyPolicy } from './provider-proxy.js';
import type { AgentModelOption } from './agents.js';

export type ApiProtocol =
  | 'anthropic-messages'
  | 'openai-compatible';

export type ModelDiscoveryKind =
  | 'none'
  | 'anthropic-models'
  | 'openai-models'
  | 'ollama-tags'
  | 'openrouter-models';

const API_PROVIDER_TEMPLATE_IDS = [
  'alibaba-cloud',
  'fireworks',
  'gemini',
  'ollama',
  'openrouter',
  'together',
  'zai',
  'custom',
] as const;

export type ApiProviderTemplateId = (typeof API_PROVIDER_TEMPLATE_IDS)[number];

export interface OpenAiEndpointCapabilities {
  chatCompletions: boolean;
  responses: boolean;
}

export interface ApiProviderCatalogEntry {
  id: string;
  revision: number;
  label: string;
  templateId?: ApiProviderTemplateId;
  createdAt: string;
  updatedAt: string;
  endpoints: ApiProviderEndpointCatalogEntry[];
}

export interface ApiProviderAssignments {
  revision: number;
  assignments: Record<string, string[]>;
}

export interface ApiProviderManagement {
  providers: ApiProviderCatalogEntry[];
  assignments: ApiProviderAssignments;
}

interface ApiProviderAssignmentOutcome {
  executorIds: string[];
  status: 'assigned' | 'not-assigned' | 'unknown';
  error?: string;
}

export interface ApiProviderCreateResult extends ApiProviderCatalogEntry {
  assignment: ApiProviderAssignmentOutcome;
}

export interface ApiProviderUpdateResult extends ApiProviderCatalogEntry {
  assignment?: ApiProviderAssignmentOutcome;
}

export type CredentialEdit =
  | { action: 'keep' }
  | { action: 'replace'; value: string }
  | { action: 'clear' };

export interface PrivateHeadersEdit {
  action: 'clear';
}

export interface ApiProviderEndpointInput {
  id?: string;
  protocol: ApiProtocol;
  baseUrl: string;
  apiKey?: CredentialEdit;
  capabilities?: OpenAiEndpointCapabilities;
  defaultModel: string;
  models: Array<Pick<AgentModelOption, 'value' | 'label' | 'supportsImages' | 'isLocal'>>;
  supportsImages: boolean;
  modelDiscovery?: ModelDiscoveryKind;
}

export interface ApiProviderInput {
  proxy?: ProviderProxyPolicy;
  revision?: number;
  apiProviderId?: string;
  endpointId?: string;
  executorIds?: string[];
  templateId: ApiProviderTemplateId;
  label: string;
  endpoint: ApiProviderEndpointInput;
}

export interface ApiProviderEndpointPatch extends Omit<ApiProviderEndpointInput, 'models'> {
  models?: ApiProviderEndpointInput['models'];
  privateHeaders?: PrivateHeadersEdit;
}

export interface ApiProviderEndpointCatalogEntry {
  id: string;
  protocol: ApiProtocol;
  baseUrl: string;
  capabilities?: OpenAiEndpointCapabilities;
  defaultModel: string;
  models: AgentModelOption[];
  supportsImages: boolean;
  hasApiKey: boolean;
  configuredHeaderNames: string[];
  modelDiscovery?: ModelDiscoveryKind;
}

export interface ApiProviderModelDiscoveryRequest {
  proxy?: ProviderProxyPolicy;
  protocol: ApiProtocol;
  baseUrl: string;
  apiKey?: string;
  apiProviderId?: string | null;
  endpointId?: string | null;
  revision?: number;
  modelDiscovery?: ModelDiscoveryKind;
}

export interface ApiProviderModelDiscoveryResponse {
  success: boolean;
  models?: AgentModelOption[];
  error?: string;
}

const SAFE_ID_RE = /^[a-z][a-z0-9_-]{1,63}$/;

function isApiProviderId(value: unknown): value is string {
  return typeof value === 'string' && SAFE_ID_RE.test(value);
}

export function isApiProviderTemplateId(value: unknown): value is ApiProviderTemplateId {
  return typeof value === 'string' && (API_PROVIDER_TEMPLATE_IDS as readonly string[]).includes(value);
}

export type ProviderEditorProfile = ApiProviderCatalogEntry & { proxy: ProviderProxyPolicy };

export interface ProviderEditorSnapshot {
  providers: ProviderEditorProfile[];
  assignments: ApiProviderAssignments;
}

const API_PROTOCOLS: readonly unknown[] = ['anthropic-messages', 'openai-compatible'] satisfies ApiProtocol[];

const MODEL_DISCOVERY_KINDS: readonly unknown[] = [
  'none',
  'anthropic-models',
  'openai-models',
  'ollama-tags',
  'openrouter-models',
] satisfies ModelDiscoveryKind[];

type Check = (value: unknown) => boolean;

const isString: Check = (value) => typeof value === 'string';
const isBoolean: Check = (value) => typeof value === 'boolean';
const isRevision: Check = (value) => Number.isSafeInteger(value) && Number(value) >= 0;
const isProtocol: Check = (value) => API_PROTOCOLS.includes(value);
const optional = (check: Check): Check => (value) => value === undefined || check(value);
const listOf = (check: Check): Check => (value) => Array.isArray(value) && value.every(check);
const shape = (checks: Record<string, Check>): Check => (value) => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const fields = value as Record<string, unknown>;
  return Object.entries(checks).every(([key, check]) => check(fields[key]));
};

const isModelOption = shape({
  value: isString,
  label: isString,
  supportsImages: optional(isBoolean),
  isLocal: optional(isBoolean),
  apiProviderId: optional(isString),
  endpointId: optional(isString),
  rawModel: optional(isString),
  protocol: optional(isProtocol),
});

const isEndpointEntry = shape({
  id: isApiProviderId,
  protocol: isProtocol,
  baseUrl: isString,
  capabilities: optional(shape({ chatCompletions: isBoolean, responses: isBoolean })),
  defaultModel: isString,
  models: listOf(isModelOption),
  supportsImages: isBoolean,
  hasApiKey: isBoolean,
  configuredHeaderNames: listOf(isString),
  modelDiscovery: optional((value) => MODEL_DISCOVERY_KINDS.includes(value)),
});

const isEditorProfile = shape({
  id: isApiProviderId,
  revision: isRevision,
  label: isString,
  templateId: optional(isApiProviderTemplateId),
  createdAt: isString,
  updatedAt: isString,
  endpoints: listOf(isEndpointEntry),
  proxy: (value) => parseProviderProxy(value).ok,
});

const isAssignmentMap: Check = (value) =>
  shape({})(value) &&
  Object.entries(value as Record<string, unknown>).every(
    ([executorId, providerIds]) => isExecutorId(executorId) && listOf(isApiProviderId)(providerIds),
  );

const isEditorSnapshot = shape({
  providers: listOf(isEditorProfile),
  assignments: shape({ revision: isRevision, assignments: isAssignmentMap }),
});

export function parseProviderEditorSnapshot(value: unknown): ProviderEditorSnapshot | null {
  return isEditorSnapshot(value) ? (value as ProviderEditorSnapshot) : null;
}
