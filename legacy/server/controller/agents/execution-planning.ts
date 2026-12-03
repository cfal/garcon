import type { AgentEndpointSelection } from '@garcon/contract/agent-execution';
import type {
  ApiProviderEndpointResolver,
  ResolvedModelSelection,
} from '../api-providers/endpoint-resolver.js';
import type { AgentChatEntry } from './session-types.js';
import { requireChatExecutionConfig } from './session-types.js';

export type RequiredAgentChatEntry = AgentChatEntry & ReturnType<typeof requireChatExecutionConfig>;

export function requireAgentChatEntry(
  chatId: string,
  entry: AgentChatEntry | null | undefined,
): RequiredAgentChatEntry {
  const execution = requireChatExecutionConfig(chatId, entry);
  if (!entry) throw new Error(`Session not initialized: ${chatId}`);
  return { ...entry, ...execution };
}

export function toAgentEndpointSelection(
  endpointResolver: ApiProviderEndpointResolver,
  selection: ResolvedModelSelection,
): AgentEndpointSelection | null {
  const reference = endpointResolver.resolveEndpointReference(selection);
  if (
    !reference
    || !selection.apiProviderId
    || !selection.endpointId
    || !selection.protocol
  ) return null;
  if (selection.endpoint) return selection.endpoint;
  return {
    apiProviderId: selection.apiProviderId,
    endpointId: selection.endpointId,
    providerLabel: reference.apiProvider.label || selection.apiProviderId,
    protocol: selection.protocol,
    baseUrl: reference.endpoint.baseUrl,
    model: selection.model,
    isLocal: selection.isLocal,
    capabilities: reference.endpoint.capabilities ?? null,
    headers: { ...(reference.endpoint.headers ?? {}) },
    credential: {
      kind: 'api-provider-endpoint',
      apiProviderId: selection.apiProviderId,
      endpointId: selection.endpointId,
      revision: reference.apiProvider.revision,
    },
  };
}
