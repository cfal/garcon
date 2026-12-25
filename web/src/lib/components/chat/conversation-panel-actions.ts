import type {
	PermissionDecisionPayload,
	QueueEntryPlacement,
} from '$shared/chat-command-contracts';
import type { QueueEntry } from '$lib/types/chat.js';
import type { ChatViewSurfaceId } from '$lib/workspace/surface-types.js';
import type { GitRefSortKey } from '$lib/api/git.js';
import type { ResponseChoiceStatus } from '$lib/chat/conversation/response-choice-controller.svelte.js';
import type { ResponseChoiceAnswer } from '$lib/chat/composer/response-choices.js';

export class StaleConversationSurfaceError extends Error {
	constructor(surfaceId: ChatViewSurfaceId, chatId: string) {
		super(`Conversation surface is no longer rendered: ${surfaceId} (${chatId})`);
		this.name = 'StaleConversationSurfaceError';
	}
}

export interface ConversationPanelActions {
	freshSessionAction?(chatId: string): (() => void) | undefined;
	selectDelegate(surfaceId: ChatViewSurfaceId, sourceChatId: string, targetChatId: string): void;
	isDirectAdmissionPending(chatId: string): boolean;
	choiceStatus(key: string): ResponseChoiceStatus | undefined;
	openOwningRun?(surfaceId: ChatViewSurfaceId, sourceChatId: string, runId: string): void;
	reload(surfaceId: ChatViewSurfaceId, chatId: string): void;
	answerChoice(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		transcriptViewId: string,
		questionKey: string,
		answers: readonly ResponseChoiceAnswer[],
	): Promise<boolean>;
	decidePermission(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		permissionOccurrenceId: string,
		decision: PermissionDecisionPayload & { message?: string },
	): void;
	exitPlanMode(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		permissionOccurrenceId: string,
		choice: string,
		plan: string,
	): void;
	fork(surfaceId: ChatViewSurfaceId, chatId: string, upToOrdinal?: number): void;
	clearBefore(surfaceId: ChatViewSurfaceId, chatId: string, ordinal: number): void;
	appendToDraft(surfaceId: ChatViewSurfaceId, chatId: string, block: string): void;
	generateTitle(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		message: string,
		ordinal?: number,
	): Promise<void>;
	interruptQueue(surfaceId: ChatViewSurfaceId, chatId: string): Promise<void>;
	steerQueue(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		entry: QueueEntry,
		reorderRevision: number,
	): Promise<void>;
	pauseQueue(surfaceId: ChatViewSurfaceId, chatId: string): Promise<void>;
	resumeQueue(surfaceId: ChatViewSurfaceId, chatId: string, pauseId: string): Promise<void>;
	reportQueueControlError(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		action: 'pause' | 'resume' | 'move',
		error: unknown,
	): void;
	editQueue(surfaceId: ChatViewSurfaceId, chatId: string, entry: QueueEntry): void;
	moveQueue(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		source: QueueEntry,
		target: QueueEntry,
		placement: QueueEntryPlacement,
		reorderRevision: number,
	): Promise<void>;
	deleteQueue(surfaceId: ChatViewSurfaceId, chatId: string, entryId: string): Promise<void>;
	stop(surfaceId: ChatViewSurfaceId, chatId: string): Promise<void>;
	openCommit(surfaceId: ChatViewSurfaceId, chatId: string): void;
	chooseProjectFolder(surfaceId: ChatViewSurfaceId, chatId: string): void;
	toggleBranch(surfaceId: ChatViewSurfaceId, chatId: string): Promise<void>;
	closeBranch(surfaceId: ChatViewSurfaceId, chatId: string): void;
	createBranch(surfaceId: ChatViewSurfaceId, chatId: string): void;
	switchBranch(surfaceId: ChatViewSurfaceId, chatId: string, branch: string): Promise<void>;
	searchBranches(surfaceId: ChatViewSurfaceId, chatId: string, query: string): void;
	sortBranches(
		surfaceId: ChatViewSurfaceId,
		chatId: string,
		key: GitRefSortKey,
		query: string,
	): void;
	closeSwitchBranchDialog(surfaceId: ChatViewSurfaceId, chatId: string): void;
}
