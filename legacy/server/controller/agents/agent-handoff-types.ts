import type { ApiProtocol } from '../../../../contract/api-providers.js';
import type { AgentSettingsEnvelope } from '../../../../contract/agent-integration.js';
import type { PermissionMode, ThinkingMode } from '../../../../contract/chat-modes.js';

export interface ResolvedAgentHandoffTarget {
  readonly executorId?: string | null;
  readonly projectPath?: string;
  readonly agentId: string;
  readonly model: string;
  readonly apiProviderId: string | null;
  readonly modelEndpointId: string | null;
  readonly modelProtocol: ApiProtocol | null;
  readonly permissionMode: PermissionMode;
  readonly thinkingMode: ThinkingMode;
  readonly agentSettings: AgentSettingsEnvelope;
}
