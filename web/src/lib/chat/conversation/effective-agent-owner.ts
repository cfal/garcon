import { isSameAgentOwner, type AgentOwnerIdentity } from '$shared/agent-owner';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntry, QueueEntryOwner } from '$shared/queue-state';
import * as m from '$lib/paraglide/messages.js';

export interface AgentOwnerLocation extends AgentOwnerIdentity {
	projectPath?: string;
}

interface AgentOwnerLabelSources {
	catalogs: { forExecutor(executorId: string): { getAgentLabel(agentId: string): string } };
	executors: { label(executorId: string): string };
}

type QueueControl = Pick<ChatExecutionControlState, 'queue'> | null | undefined;

// Each queued turn is pinned to an owner at enqueue, so the last pinned entry decides the
// owner a new message inherits.
export function lastQueuedOwner(control: QueueControl): QueueEntryOwner | null {
	const entries = control?.queue.entries ?? [];
	for (let index = entries.length - 1; index >= 0; index -= 1) {
		const owner = entries[index].owner;
		if (owner) return owner;
	}
	return null;
}

export function effectiveTailOwner(
	durable: AgentOwnerLocation,
	control: QueueControl,
): AgentOwnerLocation {
	return lastQueuedOwner(control) ?? durable;
}

// Maps each entry that runs on a different owner than the pinned entry before it, or the
// current owner for the first, to the owner it switches the chat to.
export function queuedOwnerSwitches(
	entries: readonly QueueEntry[],
	current: AgentOwnerIdentity,
): ReadonlyMap<string, QueueEntryOwner> {
	const switches = new Map<string, QueueEntryOwner>();
	let previous = current;
	for (const entry of entries) {
		if (!entry.owner) continue;
		if (!isSameAgentOwner(entry.owner, previous)) switches.set(entry.id, entry.owner);
		previous = entry.owner;
	}
	return switches;
}

// Steering reaches the current owner's turn, so only entries pinned to it may steer.
export function canSteerQueuedEntry(entry: QueueEntry, current: AgentOwnerIdentity): boolean {
	return !entry.owner || isSameAgentOwner(entry.owner, current);
}

// Names the executor only when it differs from the chat's current one, so a same-executor
// agent change reads as just the agent.
export function agentOwnerLabel(
	owner: AgentOwnerIdentity,
	currentExecutorId: string | null | undefined,
	sources: AgentOwnerLabelSources,
): string {
	const executorId = effectiveExecutorId(owner.executorId);
	const agent = sources.catalogs.forExecutor(executorId).getAgentLabel(owner.agentId);
	if (executorId === effectiveExecutorId(currentExecutorId)) return agent;
	return m.chat_agent_owner_on_executor({ agent, executor: sources.executors.label(executorId) });
}
