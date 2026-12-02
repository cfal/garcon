import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntryAgentSwitch } from '$shared/queue-state';
import * as m from '$lib/paraglide/messages.js';

export interface AgentOwner {
	agentId: string;
	executorId?: string | null;
}

interface AgentOwnerLabelSources {
	catalogs: { forExecutor(executorId: string): { getAgentLabel(agentId: string): string } };
	executors: { label(executorId: string): string };
}

// The last queued switch decides the owner that entries queued after it, and a new
// handoff, apply to. Earlier switches are superseded by the time it runs.
export function lastQueuedAgentSwitch(
	control: Pick<ChatExecutionControlState, 'queue'> | null | undefined,
): QueueEntryAgentSwitch | null {
	const entries = control?.queue.entries ?? [];
	for (let index = entries.length - 1; index >= 0; index -= 1) {
		const agentSwitch = entries[index].agentSwitch;
		if (agentSwitch) return agentSwitch;
	}
	return null;
}

export function effectiveTailOwner(
	durable: AgentOwner,
	control: Pick<ChatExecutionControlState, 'queue'> | null | undefined,
): AgentOwner {
	return lastQueuedAgentSwitch(control) ?? durable;
}

export function sameAgentOwner(left: AgentOwner, right: AgentOwner): boolean {
	return (
		left.agentId === right.agentId &&
		effectiveExecutorId(left.executorId) === effectiveExecutorId(right.executorId)
	);
}

// Names the executor only when it differs from the chat's current one, so a same-executor
// agent change reads as just the agent.
export function agentOwnerLabel(
	owner: AgentOwner,
	currentExecutorId: string | null | undefined,
	sources: AgentOwnerLabelSources,
): string {
	const executorId = effectiveExecutorId(owner.executorId);
	const agent = sources.catalogs.forExecutor(executorId).getAgentLabel(owner.agentId);
	if (executorId === effectiveExecutorId(currentExecutorId)) return agent;
	return m.chat_agent_owner_on_executor({ agent, executor: sources.executors.label(executorId) });
}
