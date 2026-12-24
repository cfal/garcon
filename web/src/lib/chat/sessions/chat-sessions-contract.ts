import type { ChatSettingsMutations } from './chat-settings-mutations.js';
import type {
	applyChatTagDelta,
	deleteChat,
	generateChatTitle,
	recoverChatTags,
	replaceChatTags,
	setLastSelectedChat,
	transitionChatTags,
	setChatArchived,
} from '$lib/api/chats.js';
import type { updateSessionName } from '$lib/api/settings.js';
import type { ChatSessionRecord, ChatStartupConfig } from '$lib/chat/sessions/chat-session-types';
import type { ChatListEntry } from '$shared/chat-list';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import type {
	ChatProcessingEntry,
	ChatProcessingPhase,
} from '$shared/chat-types';
import type {
	ApplyChatTagDeltaRequest,
	ChatTagsMutationResponse,
	CommandTagMutationOutcome,
	RecoverChatTagsResponse,
	ReplaceChatTagsRequest,
	TransitionChatTagsRequest,
} from '$shared/chat-tag-mutations';

export interface ChatSessionsStoreDeps {
	listChats?: typeof import('$lib/api/chats.js').listChats;
	onChatDeleted?: (chatId: string) => void;
	deleteChat?: typeof deleteChat;
	setLastSelectedChat?: typeof setLastSelectedChat;
	generateChatTitle?: typeof generateChatTitle;
	updateSessionName?: typeof updateSessionName;
	replaceChatTags?: typeof replaceChatTags;
	applyChatTagDelta?: typeof applyChatTagDelta;
	transitionChatTags?: typeof transitionChatTags;
	recoverChatTags?: typeof recoverChatTags;
	setChatArchived?: typeof setChatArchived;
	notifyError?: (message: string) => void;
}

export interface ChatArchiveMutation {
	chatIds: string[];
	completion: Promise<void>;
}

export interface ChatProcessingTransition {
	chatId: string;
	previousPhase: ChatProcessingPhase | null;
	phase: ChatProcessingPhase | null;
}

export type ChatListLoadStatus = 'loading' | 'ready' | 'error';
export type ChatTagReconciliationKind =
	| 'durability'
	| 'committed-refresh'
	| 'conflict-refresh'
	| null;

export function isChatTagRefreshRequired(
	kind: ChatTagReconciliationKind,
): kind is 'committed-refresh' | 'conflict-refresh' {
	return kind === 'committed-refresh' || kind === 'conflict-refresh';
}

export interface ChatSessionsPort {
	readonly settingsMutations: Pick<
		ChatSettingsMutations,
		'change' | 'modelRouteUncertain' | 'pendingFor'
	>;
	byId: Record<string, ChatSessionRecord>;
	order: string[];
	readonly chatListStatus: ChatListLoadStatus;
	readonly chatListError: string | null;
	selectedChatId: string | null;
	startupByChatId: Record<string, ChatStartupConfig>;
	readonly selectedChat: ChatSessionRecord | null;
	setSelectedChatId(chatId: string | null): void;
	quietRefreshChats(): Promise<void>;
	refreshAfterReconnect(initialConnection?: boolean): Promise<void>;
	retryChatList(): Promise<void>;
	confirmController(serverInstanceId: string): void;
	renameChat(chatId: string, newTitle: string): Promise<boolean>;
	readonly orderedChats: ChatSessionRecord[];
	readonly workflowRuns: readonly WorkflowSidebarRun[];
	readonly workflowRunsAvailable: boolean;
	readonly sidebarOrder: readonly string[];
	readonly pendingTagMutationChatIds: ReadonlySet<string>;
	readonly tagRecoveryRequiredChatIds: ReadonlySet<string>;
	tagReconciliationKind(chatId: string): ChatTagReconciliationKind;
	retryTagReconciliation(chatId: string): Promise<void>;
	replaceChatTags(request: ReplaceChatTagsRequest): Promise<ChatTagsMutationResponse>;
	applyChatTagDelta(request: ApplyChatTagDeltaRequest): Promise<ChatTagsMutationResponse>;
	transitionChatTags(request: TransitionChatTagsRequest): Promise<ChatTagsMutationResponse>;
	recoverChatTags(chatId: string): Promise<RecoverChatTagsResponse>;
	observeCommandTagMutation(chatId: string, outcome: CommandTagMutationOutcome): Promise<void>;
	reconcileAcceptedHandoffProjection(entry: ChatListEntry): void;
	hasChat(chatId: string): boolean;
	isDraft(chatId: string): boolean;
	patchDraftStartup(chatId: string, patch: Partial<ChatStartupConfig>): void;
	applyStartEntry(entry: ChatListEntry): void;
	upsertServerChat(entry: ChatListEntry): void;
	removeChat(chatId: string): void;
	applyServerDeletion(chatId: string): void;
	patchPreview(chatId: string, content: string, timestamp?: string): void;
	patchActivity(chatId: string, timestamp: string): void;
	patchChat(chatId: string, patch: Partial<ChatSessionRecord>): void;
	projectPathRevision(chatId: string): number;
	onProjectPathChanged(listener: (chatId: string, projectPath: string | null) => void): () => void;
	patchLastReadAt(chatId: string, lastReadAt: string): void;
	isChatProcessing(chatId: string): boolean;
	processingPhase(chatId: string): ChatProcessingPhase | null;
	applyProcessingEvent(chatId: string, phase: ChatProcessingPhase | null): ChatProcessingTransition;
	reconcileProcessing(entries: readonly ChatProcessingEntry[]): ChatProcessingTransition[];
}
