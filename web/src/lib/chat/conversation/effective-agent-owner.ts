import { stableJsonStringify } from '$shared/json';
import type { ConversationExecutionProjection } from './conversation-execution-selection.js';
import { isSameAgentOwner, type AgentOwnerIdentity } from '$shared/agent-owner';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntry, QueueEntryOwner } from '$shared/queue-state';
import type { QueueDestination } from '$shared/chat-command-contracts';
import * as m from '$lib/paraglide/messages.js';

export interface AgentOwnerLocation extends AgentOwnerIdentity {
	projectPath?: string;
}

export function isSameAgentDestination(
	left: AgentOwnerLocation,
	right: AgentOwnerLocation,
): boolean {
	return (
		isSameAgentOwner(left, right) &&
		(!left.projectPath || !right.projectPath || left.projectPath === right.projectPath)
	);
}

interface AgentOwnerLabelSources {
	catalogs: { forExecutor(executorId: string): { getAgentLabel(agentId: string): string } };
	executors: { label(executorId: string): string };
}

type QueueControl = Pick<ChatExecutionControlState, 'queue'> | null | undefined;

export function queuedTailEntry(control: QueueControl): QueueEntry | undefined {
	return control?.queue.entries.findLast((entry) => entry.owner);
}

export function queuePredecessor(
	chat: AgentOwnerLocation,
	tail: QueueEntry | undefined,
): QueueEntryOwner | undefined {
	const owner = tail?.owner;
	if (!owner || (owner.executorId && (owner.projectPath !== undefined || !chat.projectPath)))
		return owner;
	return {
		...owner,
		executorId: owner.executorId ?? effectiveExecutorId(chat.executorId),
		projectPath: owner.projectPath ?? chat.projectPath,
	};
}

export function queueDestination(
	chat: AgentOwnerLocation,
	tail: QueueEntry | undefined,
): QueueDestination | undefined {
	const { agentId, executorId, projectPath } = queuePredecessor(chat, tail) ?? chat;
	return agentId && projectPath
		? {
				agentId,
				executorId: effectiveExecutorId(executorId),
				projectPath,
				tailEntryId: tail?.id ?? null,
			}
		: undefined;
}

export function effectiveTailOwner(
	durable: AgentOwnerLocation,
	control: QueueControl,
): AgentOwnerLocation {
	return queuePredecessor(durable, queuedTailEntry(control)) ?? durable;
}

export function queuedOwnerSwitches(
	entries: readonly QueueEntry[],
	current: AgentOwnerLocation,
): ReadonlyMap<string, QueueEntryOwner> {
	const switches = new Map<string, QueueEntryOwner>();
	let previous = current;
	for (const entry of entries) {
		if (!entry.owner) continue;
		if (!isSameAgentDestination(entry.owner, previous)) switches.set(entry.id, entry.owner);
		previous = entry.owner;
	}
	return switches;
}

export type QueueOwnerSelection = AgentOwnerLocation & Partial<ConversationExecutionProjection>;

export function canSteerQueuedEntry(
	entry: QueueEntry,
	current: QueueOwnerSelection | null,
): boolean {
	return !entry.owner || matchesQueueOwner(entry.owner, current);
}

export function matchesQueueOwner(
	pinned: QueueEntryOwner,
	current: QueueOwnerSelection | null,
): boolean {
	if (!current || !isSameAgentOwner(pinned, current)) return false;
	return (
		pinned.model === current.model &&
		(pinned.projectPath === undefined || pinned.projectPath === current.projectPath) &&
		(pinned.permissionMode === undefined || pinned.permissionMode === current.permissionMode) &&
		(pinned.thinkingMode === undefined || pinned.thinkingMode === current.thinkingMode) &&
		(pinned.apiProviderId === undefined ||
			pinned.apiProviderId === (current.apiProviderId ?? null)) &&
		(pinned.modelEndpointId === undefined ||
			pinned.modelEndpointId === (current.modelEndpointId ?? null)) &&
		(pinned.modelProtocol === undefined ||
			pinned.modelProtocol === (current.modelProtocol ?? null)) &&
		(!pinned.agentSettings ||
			stableJsonStringify(pinned.agentSettings) === stableJsonStringify(current.agentSettings))
	);
}

export function restoringQueuedSettings(
	control: QueueControl,
	chat: ConversationExecutionProjection | undefined,
): boolean {
	const pause = control?.queue.pause;
	if (!chat || pause?.kind !== 'queued-turn-failed') return false;
	const head = control?.queue.entries[0];
	return Boolean(
		head?.owner &&
		head.id === pause.entryId &&
		isSameAgentDestination(head.owner, chat) &&
		!canSteerQueuedEntry(head, chat),
	);
}

export function queuedComposerOwner(
	control: QueueControl,
	chat: ConversationExecutionProjection | undefined,
): QueueEntryOwner | null {
	const tail = queuedTailEntry(control);
	if (!tail || canSteerQueuedEntry(tail, chat ?? null) || restoringQueuedSettings(control, chat))
		return null;
	return chat ? (queuePredecessor(chat, tail) ?? null) : (tail.owner ?? null);
}

export function agentOwnerLabel(
	owner: AgentOwnerLocation,
	current: AgentOwnerLocation | null | undefined,
	sources: AgentOwnerLabelSources,
): string {
	const executorId = effectiveExecutorId(owner.executorId);
	const agent = sources.catalogs.forExecutor(executorId).getAgentLabel(owner.agentId);
	if (executorId === effectiveExecutorId(current?.executorId)) {
		return current && owner.projectPath && current.projectPath !== owner.projectPath
			? m.chat_agent_owner_in_folder({ agent, folder: owner.projectPath })
			: agent;
	}
	return m.chat_agent_owner_on_executor({ agent, executor: sources.executors.label(executorId) });
}
