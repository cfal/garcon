import { ApiError } from '$lib/api/client.js';
import type {
	AgentHandoffCommandRequest,
	AgentRunCommandRequest,
	QueueEntryCreateCommandRequest,
} from '$shared/chat-command-contracts';
import { stableJsonStringify } from '$shared/json';
import { queuePredecessor, queuedTailEntry } from './effective-agent-owner.js';
import type { SessionControllerDeps } from './conversation-session-controller.svelte.js';
import {
	inheritLocation,
	permissionDestination,
	permissionSource,
	PermissionReviews,
} from './permission-review.svelte.js';

type Request = AgentHandoffCommandRequest | AgentRunCommandRequest | QueueEntryCreateCommandRequest;

export class HandoffPermissionReviews extends PermissionReviews {
	constructor(private readonly deps: SessionControllerDeps) {
		super();
	}

	review<T extends Request, R>(
		request: T,
		send: (request: T) => Promise<R>,
		planExit = false,
	): Promise<R> {
		const { chatId, handoff } = request;
		if (!handoff && !planExit) return send(request);
		const { sessions, conversationUi } = this.deps;
		const catalog = (id: string) => this.deps.modelCatalogForExecutor(id);
		const pending = conversationUi.pendingAgentHandoffs.get(chatId);
		const operation: 'queue' | 'run' | 'switch' =
			'content' in request ? 'queue' : 'command' in request ? 'run' : 'switch';
		const requestId = 'content' in request ? request.clientMessageId : request.clientRequestId;
		const capture = () => {
			const chat = sessions.byId[chatId];
			if (!chat?.agentOwnershipEpoch || sessions.selectedChatId !== chatId) return null;
			const agentOwnershipEpoch = chat.agentOwnershipEpoch;
			if (
				'expectedAgentOwnershipEpoch' in request &&
				request.expectedAgentOwnershipEpoch &&
				request.expectedAgentOwnershipEpoch !== agentOwnershipEpoch
			)
				return null;
			if (handoff && handoff.expectedAgentOwnershipEpoch !== agentOwnershipEpoch) return null;
			const tail =
				operation === 'queue'
					? queuedTailEntry(conversationUi.getExecutionControl(chatId))
					: undefined;
			const predecessor = queuePredecessor(chat, tail) ?? chat;
			const source = handoff
				? permissionSource(predecessor, catalog)
				: permissionDestination(predecessor, catalog);
			if (!source) return null;
			if ('content' in request && request.expectedQueueDestination) {
				const expected = request.expectedQueueDestination;
				if (
					expected.tailEntryId !== (tail?.id ?? null) ||
					expected.agentId !== source.agentId ||
					expected.executorId !== source.executorId ||
					expected.projectPath !== source.projectPath
				)
					return null;
			}
			const target = handoff
				? permissionDestination(inheritLocation(handoff.target, source), catalog)
				: 'command' in request
					? permissionDestination({ ...chat, ...request }, catalog)
					: null;
			if (!target) return null;
			return {
				expected: { chatId, agentOwnershipEpoch, source, target, requestId, operation } as const,
				tailId: tail?.id,
				revision: tail?.revision,
			};
		};
		const snapshot = capture();
		const deliberate =
			snapshot &&
			(planExit
				? stableJsonStringify(snapshot.expected.target) ===
					stableJsonStringify({
						...snapshot.expected.source,
						permissionMode: snapshot.expected.target.permissionMode,
					})
				: pending?.request.target === handoff?.target &&
					pending?.choice &&
					pending.request.expectedAgentOwnershipEpoch === snapshot?.expected.agentOwnershipEpoch &&
					pending.choice.tailId === (snapshot.tailId ?? null) &&
					stableJsonStringify(pending.choice.source) ===
						stableJsonStringify(snapshot.expected.source) &&
					stableJsonStringify(pending.choice.target) ===
						stableJsonStringify(snapshot.expected.target));
		return this.submit(
			snapshot && {
				expected: snapshot.expected,
				deliberate: Boolean(deliberate),
				unavailableSource:
					!!handoff &&
					!!snapshot.expected.source.apiProviderId &&
					snapshot.expected.source.providerRevision === null,
				changeMode: !!handoff,
				current: () =>
					conversationUi.pendingAgentHandoffs.get(chatId) === pending &&
					stableJsonStringify(snapshot) === stableJsonStringify(capture()),
			},
			(permissionConfirmation, permissionMode) => {
				if (permissionMode && handoff)
					return send({
						...request,
						permissionConfirmation,
						handoff: { ...handoff, target: { ...handoff.target, permissionMode } },
					});
				return send(permissionConfirmation ? { ...request, permissionConfirmation } : request);
			},
		).catch((error) => {
			if (
				operation !== 'switch' &&
				error instanceof ApiError &&
				error.errorCode === 'STALE_CHAT_OWNERSHIP'
			)
				void sessions.quietRefreshChats().catch(() => undefined);
			throw error;
		});
	}
}
