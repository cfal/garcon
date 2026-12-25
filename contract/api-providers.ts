import type { ProviderProxyPolicy } from './provider-proxy.js';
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

interface ApiProviderEndpointInput {
  id?: string;
  protocol: ApiProtocol;
  baseUrl: string;
  apiKey?: string;
  clearApiKey?: boolean;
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

export interface ApiProviderEndpointCatalogEntry {
  id: string;
  protocol: ApiProtocol;
  baseUrl: string;
  capabilities?: OpenAiEndpointCapabilities;
  defaultModel: string;
  models: AgentModelOption[];
  supportsImages: boolean;
  hasApiKey: boolean;
  apiKeyLabel?: string;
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

export function isApiProviderTemplateId(value: unknown): value is ApiProviderTemplateId {
  return typeof value === 'string' && (API_PROVIDER_TEMPLATE_IDS as readonly string[]).includes(value);
}

type ProviderEditorProfile = ApiProviderCatalogEntry & { proxy: ProviderProxyPolicy };

export interface ProviderEditorSnapshot {
  providers: ProviderEditorProfile[];
  assignments: ApiProviderAssignments;
}
