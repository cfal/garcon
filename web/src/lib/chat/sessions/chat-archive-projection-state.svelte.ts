import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { SetChatOrderStateResponse } from '$shared/chat-order-contracts';

export interface ArchiveMutationSettlement {
	chatId: string;
	result: PromiseSettledResult<SetChatOrderStateResponse>;
	requiredRefreshGeneration: number;
	serverEntryGenerationAtSettlement: number;
}

interface PendingArchiveChange {
	operationId: number;
	batchPosition: number;
	targetArchived: boolean;
}

export interface ChatArchiveProjectionOperation {
	id: number;
	chatIds: string[];
	targetArchived: boolean;
}

export function insertIntoArchivedBand(
	order: readonly string[],
	archivedIds: readonly string[],
	isArchived: (id: string) => boolean,
): string[] {
	const archived = new Set(archivedIds);
	const projected = order.filter((id) => !archived.has(id));
	const archivedIndex = projected.findIndex((id) => isArchived(id));
	projected.splice(archivedIndex < 0 ? projected.length : archivedIndex, 0, ...archivedIds);
	return projected;
}

export class ChatArchiveProjectionState {
	#pendingByChatId = $state.raw<Record<string, PendingArchiveChange>>({});
	#nextOperationId = 1;

	isPending(chatId: string): boolean {
		return Boolean(this.#pendingByChatId[chatId]);
	}

	isOptimisticallyArchived(chatId: string): boolean {
		return this.#pendingByChatId[chatId]?.targetArchived === true;
	}

	admit(
		records: Readonly<Record<string, ChatSessionRecord>>,
		chatIds: readonly string[],
		targetArchived: boolean,
	): ChatArchiveProjectionOperation {
		const operationId = this.#nextOperationId++;
		const admittedIds: string[] = [];
		const seen = new Set<string>();

		for (const chatId of chatIds) {
			if (seen.has(chatId)) continue;
			seen.add(chatId);

			const chat = records[chatId];
			if (!chat || chat.isArchived === targetArchived || this.isPending(chatId)) continue;
			admittedIds.push(chatId);
		}

		if (admittedIds.length > 0) {
			const nextPending = { ...this.#pendingByChatId };
			for (const [batchPosition, chatId] of admittedIds.entries()) {
				nextPending[chatId] = {
					operationId,
					batchPosition,
					targetArchived,
				};
			}
			this.#pendingByChatId = nextPending;
		}

		return { id: operationId, chatIds: admittedIds, targetArchived };
	}

	projectRecords(records: Record<string, ChatSessionRecord>): Record<string, ChatSessionRecord> {
		let projected = records;
		for (const [chatId, pending] of Object.entries(this.#pendingByChatId)) {
			if (!pending.targetArchived) continue;
			const chat = records[chatId];
			if (!chat) continue;
			if (projected === records) projected = { ...records };
			projected[chatId] = {
				...chat,
				isArchived: true,
				isPinned: false,
				orderGroup: 'archived',
			};
		}
		return projected;
	}

	projectOrder(
		order: string[],
		records: Readonly<Record<string, ChatSessionRecord>>,
	): string[] {
		const optimisticArchives = Object.entries(this.#pendingByChatId)
			.filter(([chatId, pending]) => pending.targetArchived && Boolean(records[chatId]))
			.sort(([, left], [, right]) => {
				if (left.operationId !== right.operationId) {
					return right.operationId - left.operationId;
				}
				return left.batchPosition - right.batchPosition;
			})
			.map(([chatId]) => chatId);
		if (optimisticArchives.length === 0) return order;

		const optimisticIds = new Set(optimisticArchives);
		const projected = order.filter(
			(chatId) => !optimisticIds.has(chatId) && Boolean(records[chatId]),
		);
		return insertIntoArchivedBand(
			projected,
			optimisticArchives,
			(chatId) => records[chatId]?.orderGroup === 'archived',
		);
	}

	projectSidebarOrder(
		order: readonly string[],
		records: Readonly<Record<string, ChatSessionRecord>>,
		archivedRunIds: ReadonlySet<string>,
	): string[] {
		const optimisticArchives = Object.entries(this.#pendingByChatId)
			.filter(([chatId, pending]) => pending.targetArchived && Boolean(records[chatId]))
			.sort(([, left], [, right]) => {
				if (left.operationId !== right.operationId) {
					return right.operationId - left.operationId;
				}
				return left.batchPosition - right.batchPosition;
			})
			.map(([chatId]) => chatId);
		if (optimisticArchives.length === 0) return [...order];
		return insertIntoArchivedBand(
			order,
			optimisticArchives,
			(id) => records[id]?.orderGroup === 'archived' || archivedRunIds.has(id),
		);
	}

	complete(operation: ChatArchiveProjectionOperation): void {
		const nextPending = { ...this.#pendingByChatId };
		let changed = false;
		for (const chatId of operation.chatIds) {
			if (nextPending[chatId]?.operationId !== operation.id) continue;
			delete nextPending[chatId];
			changed = true;
		}
		if (changed) this.#pendingByChatId = nextPending;
	}
}
