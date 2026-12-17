import { effectiveExecutorId } from './executors.js';


export interface AgentOwnerIdentity {
  agentId: string;
  executorId?: string | null;
}

export function isSameAgentOwner(left: AgentOwnerIdentity, right: AgentOwnerIdentity): boolean {
  return left.agentId === right.agentId
    && effectiveExecutorId(left.executorId) === effectiveExecutorId(right.executorId);
}
