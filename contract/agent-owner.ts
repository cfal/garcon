import { effectiveExecutorId } from './executors.js';

// The integration that owns a chat's execution. Owners on different executors differ even
// for the same agent; a model change keeps the owner.
export interface AgentOwnerIdentity {
  agentId: string;
  executorId?: string | null;
}

export function isSameAgentOwner(left: AgentOwnerIdentity, right: AgentOwnerIdentity): boolean {
  return left.agentId === right.agentId
    && effectiveExecutorId(left.executorId) === effectiveExecutorId(right.executorId);
}
