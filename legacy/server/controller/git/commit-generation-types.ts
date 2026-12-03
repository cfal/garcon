import type { AgentId } from '../../../../contract/agents.js';
import type { ApiProtocol } from '../../../../contract/api-providers.js';
import type { ThinkingMode } from '../../../../contract/chat-modes.js';
import type { ProjectOptions } from '../../runtime/git/types.js';

export interface CommitMessageOptions {
  executorId?: string | null;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  thinkingMode?: ThinkingMode;
  timeoutMs?: number;
  signal?: AbortSignal;
  customPrompt?: string;
}

export interface RunSingleQueryOptions extends CommitMessageOptions {
  [key: string]: unknown;
  agentId: AgentId;
}

export interface GitAgentRunner {
  runSingleQuery(prompt: string, options: RunSingleQueryOptions): Promise<string>;
}

export interface CommitMessageFileOptions extends ProjectOptions, CommitMessageOptions {
  files: string[];
  agentId: AgentId;
  useCommonDirPrefix?: boolean;
}
