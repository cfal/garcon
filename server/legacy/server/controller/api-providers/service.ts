// API provider management service. Owns validation, redaction, endpoint
// testing, and model discovery for user-managed compatible endpoints.

import { apiProviderTemplate } from '../../../../../common/api-provider-templates.js';
import type { AgentModelOption } from '../../../../../common/agents.js';
import type { ApiProviderDiscoveryRequest } from '@garcon/server-agent-interface';
import {
  API_PROVIDER_TEMPLATE_IDS,
  isApiProviderTemplateId,
  labelForProtocol,
  type ApiProviderCatalogEntry,
  type ApiProviderCreateResult,
  type ApiProviderUpdateResult,
  type ApiProviderAssignmentOutcome,
  type ApiProviderInput,
  type ApiProviderManagement,
  type ApiProviderModelDiscoveryRequest,
  type ApiProviderModelDiscoveryResponse,
  type ApiProviderTemplateId,
  type ApiProtocol,
  type ModelDiscoveryKind,
  type OpenAiEndpointCapabilities,
} from '../../../../../common/api-providers.js';
import type { ApiProviderStore, CreateApiProviderInput, StoredApiProvider, UpdateApiProviderInput } from './store.js';
import type { ApiProviderAccess } from './access.js';
import { DomainError, ValidationDomainError } from '../../common/domain-error.js';
import { AtomicJsonWriteError } from '../../common/json-file-store.js';
import { validateProviderExecutorIds } from './assignments.js';

interface ApiProviderModelDiscoveryFlatInput {
  revision?: number;
  protocol: ApiProtocol;
  baseUrl: string;
  apiKey?: string;
  apiProviderId?: string | null;
  endpointId?: string | null;
  modelDiscovery: ModelDiscoveryKind;
}

interface StoredDiscoveryCredentialResult {
  apiKey?: string;
  hasKeyForDifferentOrigin: boolean;
}

export interface ApiProviderServiceDeps {
  store: ApiProviderStore;
  access: ApiProviderAccess;
  isApiProviderReferenced(apiProviderId: string): boolean;
  discoverModels(executorId: string, request: ApiProviderDiscoveryRequest): Promise<ApiProviderModelDiscoveryResponse>;
}

function redactApiProviderForCatalog(apiProvider: StoredApiProvider): ApiProviderCatalogEntry {
  const { endpoints, ...rest } = apiProvider;
  return {
    ...rest,
    endpoints: endpoints.map((ep) => {
      const { apiKey: _, headers: _headers, ...epRest } = ep;
      return { ...epRest, hasApiKey: Boolean(ep.apiKey), apiKeyLabel: ep.apiKeyLabel ?? '' };
    }),
  };
}

function requireObject(value: unknown, field: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error(`${field} must be an object`);
  }
  return value as Record<string, unknown>;
}

function optionalObject(value: unknown, field: string): Record<string, unknown> | undefined {
  if (value === undefined) return undefined;
  return requireObject(value, field);
}

function requireString(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) {
    throw new Error(`${field} is required`);
  }
  return value.trim();
}

function optionalString(value: unknown, field: string): string | undefined {
  if (value === undefined) return undefined;
  return requireString(value, field);
}

function optionalBoolean(value: unknown, field: string): boolean | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'boolean') throw new Error(`${field} must be a boolean`);
  return value;
}

function normalizeTemplateId(value: unknown): ApiProviderTemplateId {
  if (isApiProviderTemplateId(value)) return value;
  throw new Error(`templateId must be ${API_PROVIDER_TEMPLATE_IDS.join(', ')}`);
}

function normalizeApiProviderBaseUrl(value: unknown): string {
  const trimmed = requireString(value, 'endpoint.baseUrl');
  const normalized = trimmed.startsWith('http://') || trimmed.startsWith('https://')
    ? trimmed
    : `https://${trimmed}`;
  const parsed = new URL(normalized);
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error('endpoint.baseUrl must use http or https');
  }
  if (parsed.search || parsed.hash) {
    throw new Error('endpoint.baseUrl must not include query or fragment components');
  }
  return normalized.replace(/\/+$/, '');
}

function normalizeOptionalLookupId(value: unknown, field: string): string | null {
  if (value === undefined || value === null || value === '') return null;
  if (typeof value !== 'string' || !value.trim()) {
    throw new Error(`${field} must be a string`);
  }
  return value.trim();
}

function normalizeProtocol(value: unknown): ApiProtocol {
  if (value === 'anthropic-messages' || value === 'openai-compatible') return value;
  throw new Error('endpoint.protocol must be anthropic-messages or openai-compatible');
}

function normalizeApiProviderCapabilities(
  protocol: ApiProtocol,
  value: unknown,
): OpenAiEndpointCapabilities | undefined {
  if (protocol !== 'openai-compatible') return undefined;
  const raw = value === undefined ? {} : requireObject(value, 'endpoint.capabilities');
  const chatCompletions = optionalBoolean(raw.chatCompletions, 'endpoint.capabilities.chatCompletions') ?? true;
  const responses = optionalBoolean(raw.responses, 'endpoint.capabilities.responses') ?? false;
  if (!chatCompletions && !responses) {
    throw new Error('OpenAI-compatible endpoints must support Chat Completions or Responses.');
  }
  return { chatCompletions, responses };
}

function normalizeApiProviderModels(value: unknown, defaultModel: string): AgentModelOption[] {
  if (!Array.isArray(value)) {
    return [{ value: defaultModel, label: defaultModel }];
  }
  const models: AgentModelOption[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== 'object') continue;
    const model = entry as Record<string, unknown>;
    const modelValue = typeof model.value === 'string' ? model.value.trim() : '';
    const label = typeof model.label === 'string' ? model.label.trim() : '';
    if (!modelValue || !label) continue;
    const normalized: AgentModelOption = { value: modelValue, label };
    if (typeof model.supportsImages === 'boolean') normalized.supportsImages = model.supportsImages;
    if (typeof model.isLocal === 'boolean') normalized.isLocal = model.isLocal;
    models.push(normalized);
  }
  if (models.length > 0) return models;
  return defaultModel ? [{ value: defaultModel, label: defaultModel }] : [];
}

function normalizeModelDiscovery(protocol: ApiProtocol, value: unknown): ModelDiscoveryKind {
  if (value === 'none') return 'none';
  if (value === 'ollama-tags') return 'ollama-tags';
  if (value === 'openrouter-models') return 'openrouter-models';
  if (value === 'anthropic-models') return 'anthropic-models';
  if (protocol === 'openai-compatible') return 'openai-models';
  return 'none';
}

function flattenApiProviderInput(input: ApiProviderInput): CreateApiProviderInput {
  const root = requireObject(input, 'API provider');
  const endpoint = requireObject(root.endpoint, 'endpoint');
  const protocol = normalizeProtocol(endpoint.protocol);
  const templateId = normalizeTemplateId(root.templateId);
  if (!apiProviderTemplate(protocol, templateId)) {
    throw new Error(`Unsupported template for ${labelForProtocol(protocol)} providers: ${templateId}`);
  }
  const defaultModel = requireString(endpoint.defaultModel, 'endpoint.defaultModel');
  return {
    templateId,
    label: requireString(root.label, 'label'),
    protocol,
    baseUrl: normalizeApiProviderBaseUrl(endpoint.baseUrl),
    apiKey: typeof endpoint.apiKey === 'string' ? endpoint.apiKey : undefined,
    capabilities: normalizeApiProviderCapabilities(protocol, endpoint.capabilities),
    defaultModel,
    models: normalizeApiProviderModels(endpoint.models, defaultModel),
    supportsImages: optionalBoolean(endpoint.supportsImages, 'endpoint.supportsImages') ?? false,
    modelDiscovery: normalizeModelDiscovery(protocol, endpoint.modelDiscovery),
  };
}

function flattenApiProviderPatch(input: Partial<ApiProviderInput>): UpdateApiProviderInput {
  const root = requireObject(input, 'API provider');
  const result: UpdateApiProviderInput = {};
  if (root.revision !== undefined) {
    if (!Number.isSafeInteger(root.revision) || Number(root.revision) < 1) throw new ValidationDomainError('Invalid provider revision');
    result.revision = Number(root.revision);
  }
  const label = optionalString(root.label, 'label');
  if (label !== undefined) result.label = label;
  const inputEndpoint = optionalObject(root.endpoint, 'endpoint');
  if (inputEndpoint) {
    const protocol = inputEndpoint.protocol === undefined ? undefined : normalizeProtocol(inputEndpoint.protocol);
    const endpoint: UpdateApiProviderInput['endpoint'] = {};
    if (inputEndpoint.id !== undefined) endpoint.id = requireString(inputEndpoint.id, 'endpoint.id');
    if (inputEndpoint.baseUrl !== undefined) endpoint.baseUrl = normalizeApiProviderBaseUrl(inputEndpoint.baseUrl);
    if (inputEndpoint.apiKey !== undefined) {
      if (typeof inputEndpoint.apiKey !== 'string') throw new Error('endpoint.apiKey must be a string');
      endpoint.apiKey = inputEndpoint.apiKey;
    }
    const clearApiKey = optionalBoolean(inputEndpoint.clearApiKey, 'endpoint.clearApiKey');
    if (clearApiKey !== undefined) endpoint.clearApiKey = clearApiKey;
    if (inputEndpoint.capabilities !== undefined) {
      if (!protocol) throw new Error('endpoint.protocol is required when endpoint.capabilities is patched');
      endpoint.capabilities = normalizeApiProviderCapabilities(protocol, inputEndpoint.capabilities);
    }
    if (inputEndpoint.defaultModel !== undefined) endpoint.defaultModel = requireString(inputEndpoint.defaultModel, 'endpoint.defaultModel');
    if (inputEndpoint.models !== undefined) {
      const defaultModel = endpoint.defaultModel
        ?? (typeof inputEndpoint.defaultModel === 'string' ? inputEndpoint.defaultModel : '');
      endpoint.models = normalizeApiProviderModels(inputEndpoint.models, defaultModel);
    }
    const supportsImages = optionalBoolean(inputEndpoint.supportsImages, 'endpoint.supportsImages');
    if (supportsImages !== undefined) endpoint.supportsImages = supportsImages;
    if (inputEndpoint.modelDiscovery !== undefined) {
      if (!protocol) throw new Error('endpoint.protocol is required when endpoint.modelDiscovery is patched');
      endpoint.modelDiscovery = normalizeModelDiscovery(protocol, inputEndpoint.modelDiscovery);
    }
    if (Object.keys(endpoint).length > 0) result.endpoint = endpoint;
  }
  return result;
}

function defaultModelDiscoveryForProtocol(protocol: ApiProtocol): ModelDiscoveryKind {
  return protocol === 'anthropic-messages' ? 'anthropic-models' : 'openai-models';
}

function normalizeModelDiscoveryForFetch(protocol: ApiProtocol, value: unknown): ModelDiscoveryKind {
  const normalized = normalizeModelDiscovery(protocol, value);
  return normalized === 'none' ? defaultModelDiscoveryForProtocol(protocol) : normalized;
}

function flattenApiProviderModelDiscoveryInput(input: ApiProviderModelDiscoveryRequest): ApiProviderModelDiscoveryFlatInput {
  const root = requireObject(input, 'API provider model discovery');
  const protocol = normalizeProtocol(root.protocol);
  return {
    protocol,
    revision: typeof root.revision === 'number' ? root.revision : undefined,
    baseUrl: normalizeApiProviderBaseUrl(root.baseUrl),
    apiKey: typeof root.apiKey === 'string' && root.apiKey.length > 0 ? root.apiKey : undefined,
    apiProviderId: normalizeOptionalLookupId(root.apiProviderId, 'apiProviderId'),
    endpointId: normalizeOptionalLookupId(root.endpointId, 'endpointId'),
    modelDiscovery: normalizeModelDiscoveryForFetch(protocol, root.modelDiscovery),
  };
}

function hasSameOrigin(left: string, right: string): boolean {
  return new URL(left).origin === new URL(right).origin;
}

export class ApiProviderService {
  constructor(private readonly deps: ApiProviderServiceDeps) {}

  getCatalog(executorId = 'local'): ApiProviderCatalogEntry[] {
    try {
      return this.deps.access.list(executorId).map(redactApiProviderForCatalog);
    } catch (error) {
      if (error instanceof DomainError && error.code === 'API_PROVIDER_STORAGE_UNAVAILABLE') return [];
      throw error;
    }
  }

  management(): ApiProviderManagement {
    return { providers: this.deps.store.redactedList(), assignments: this.deps.access.assignments.snapshot() };
  }

  async assign(executorId: string, providerId: string, assertCurrent?: () => void): Promise<ApiProviderManagement> {
    await this.deps.access.assign(executorId, providerId, assertCurrent);
    return this.management();
  }

  async unassign(executorId: string, providerId: string, assertCurrent?: () => void): Promise<ApiProviderManagement> {
    await this.deps.access.unassign(executorId, providerId, assertCurrent);
    return this.management();
  }

  async create(input: ApiProviderInput, executorId = 'local'): Promise<ApiProviderCreateResult> {
    const root = requireObject(input, 'API provider');
    const executorIds = root.executorIds === undefined ? [executorId] : root.executorIds;
    this.#validateExecutors(executorIds);
    const apiProvider = await this.deps.store.createApiProvider(flattenApiProviderInput(input));
    return { ...redactApiProviderForCatalog(apiProvider), assignment: await this.#saveAssignments(apiProvider, executorIds) };
  }

  async #saveAssignments(apiProvider: StoredApiProvider, executorIds: string[]): Promise<ApiProviderAssignmentOutcome> {
    try {
      await this.deps.access.setAssignments(apiProvider.id, executorIds, apiProvider.revision);
      return { executorIds, status: 'assigned' };
    } catch (error) {
      const uncertain = (error instanceof AtomicJsonWriteError && error.renamed)
        || (error instanceof DomainError && error.code === 'API_PROVIDER_STORAGE_UNAVAILABLE');
      return {
        executorIds,
        status: uncertain ? 'unknown' : 'not-assigned',
        error: uncertain
          ? 'Profile saved, but executor access could not be confirmed. Reload after checking controller configuration.'
          : 'Profile saved, but executor access was not saved. Reload the profile or retry Save.',
      };
    }
  }

  #validateExecutors(executorIds: unknown): asserts executorIds is string[] {
    validateProviderExecutorIds(executorIds);
    for (const executorId of executorIds) this.deps.access.assertExecutor(executorId);
  }

  async update(id: string, input: Partial<ApiProviderInput>): Promise<ApiProviderUpdateResult> {
    requireObject(input, 'API provider');
    if (input.executorIds !== undefined) this.#validateExecutors(input.executorIds);
    const patch = flattenApiProviderPatch(input);
    const hasProfileChanges = patch.label !== undefined || patch.endpoint !== undefined;
    const apiProvider = hasProfileChanges
      ? await this.deps.store.updateApiProvider(id, patch)
      : this.deps.store.getApiProvider(id);
    if (!apiProvider) throw new DomainError('API_PROVIDER_UNAVAILABLE', 'Provider not found', 404);
    if (!hasProfileChanges && patch.revision !== undefined && patch.revision !== apiProvider.revision) {
      throw new DomainError('API_PROVIDER_CONFIGURATION_CHANGED', 'Provider configuration changed. Reload before saving.', 409);
    }
    const result: ApiProviderUpdateResult = redactApiProviderForCatalog(apiProvider);
    if (input.executorIds !== undefined) result.assignment = await this.#saveAssignments(apiProvider, input.executorIds);
    return result;
  }

  async delete(id: string): Promise<void> {
    await this.deps.store.deleteApiProvider(id, this.deps.isApiProviderReferenced);
    await this.deps.access.assignments.removeProvider(id);
  }

  async test(input: ApiProviderInput, executorId = 'local'): Promise<ApiProviderModelDiscoveryResponse> {
    const flat = flattenApiProviderInput(input);
    this.deps.access.assertExecutor(executorId);
    const stored = !flat.apiKey && input.apiProviderId
      ? this.#storedApiKeyForDiscovery({ ...flat, apiProviderId: input.apiProviderId, endpointId: input.endpointId, revision: input.revision }, executorId)
      : null;
    if (stored?.hasKeyForDifferentOrigin) return { success: false, error: 'Enter the API key for this base URL before testing.' };
    return this.deps.discoverModels(executorId, {
      protocol: flat.protocol, baseUrl: flat.baseUrl, apiKey: flat.apiKey || stored?.apiKey,
      modelDiscovery: flat.modelDiscovery ?? 'none',
    });
  }

  async discoverModels(input: ApiProviderModelDiscoveryRequest, executorId = 'local'): Promise<ApiProviderModelDiscoveryResponse> {
    const flat = flattenApiProviderModelDiscoveryInput(input);
    this.deps.access.assertExecutor(executorId);
    const usesCredentials = flat.modelDiscovery !== 'ollama-tags';
    const storedCredential = flat.apiKey ? null : this.#storedApiKeyForDiscovery(flat, executorId);
    if (usesCredentials && storedCredential?.hasKeyForDifferentOrigin) {
      return {
        success: false,
        error: 'Enter the API key for this base URL before fetching models.',
      };
    }
    return this.deps.discoverModels(executorId, {
      protocol: flat.protocol, baseUrl: flat.baseUrl, modelDiscovery: flat.modelDiscovery,
      apiKey: usesCredentials ? flat.apiKey ?? storedCredential?.apiKey : undefined,
    });
  }

  #storedApiKeyForDiscovery(input: Pick<
    ApiProviderModelDiscoveryFlatInput,
    'apiProviderId' | 'endpointId' | 'protocol' | 'baseUrl' | 'revision'
  >, executorId: string): StoredDiscoveryCredentialResult {
    if (!input.apiProviderId && !input.endpointId) return { hasKeyForDifferentOrigin: false };
    if (!input.apiProviderId || !input.endpointId || !Number.isSafeInteger(input.revision) || Number(input.revision) < 1) {
      throw new ValidationDomainError('Saved discovery requires provider, endpoint, and revision');
    }
    const { endpoint } = this.deps.access.require(executorId, input.apiProviderId, input.endpointId, input.revision);
    if (endpoint.protocol !== input.protocol) throw new DomainError('API_PROVIDER_UNAVAILABLE', 'Endpoint protocol does not match', 409);
    if (!hasSameOrigin(endpoint.baseUrl, input.baseUrl)) return { hasKeyForDifferentOrigin: Boolean(endpoint.apiKey) };
    return { apiKey: endpoint.apiKey || undefined, hasKeyForDifferentOrigin: false };
  }
}
