import { ChatSettingsMutations } from '$lib/chat/sessions/chat-settings-mutations.js';
import { beforeEach, vi } from 'vitest';
import {
	createQueuedInput,
	compactChat,
	deleteQueuedInput,
	forkChat,
	forkRunChat,
	selfHandoffRunChat,
	getChatExecutionControl,
	freshSession,
	nativeSessionStatus,
	getChatSnapshot,
	handoffChat,
	interruptAndSendChat,
	pauseChatQueue,
	resumeChatQueue,
	runChat,
	sendPermissionDecision,
	replaceQueuedInput,
	steerChat,
	steerQueuedEntry,
	startChat,
	stopChat,
	updateChatModel,
} from '$lib/api/chats.js';
import { scheduleChatPrompt } from '$lib/api/scheduled-prompts.js';
import { type SessionControllerDeps } from '../conversation-session-controller.svelte.ts';
import { type ChatRestoreResult } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import {
	AssistantMessage,
	BashToolUseMessage,
	PermissionRequestMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { TranscriptMessage } from '$shared/chat-view';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ConversationPanelRegistry } from '../conversation-panel-registry.svelte.js';
import { CurrentConversationPanelTranscript } from '../current-conversation-panel-transcript.js';
import type { ChatTransientFeedSnapshot, TransientFeedRow } from '$shared/chat-transient-feed';
import type { CommandAcceptedResponse } from '$shared/chat-command-contracts';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { LocalNoticeRow, LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { OptimisticUserInput } from '$lib/chat/transcript/optimistic-user-input.js';
import type { ChatQueueState } from '$shared/queue-state';
import type { PendingPermissionRequest } from '$lib/types/chat';
import type { PermissionMode } from '$shared/chat-modes';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { ConversationLifecycleState, type LoadingStatus } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import type { ChatSessionRecord, ChatStartupConfig } from '$lib/chat/sessions/chat-session-types.js';
import { ConversationUiState, type ExecutionResponseReceiver } from '../conversation-ui-state.svelte.js';
import { ConversationTurnReplies } from '../conversation-turn-replies.js';

vi.mock('$lib/api/chats.js', () => ({
	createQueuedInput: vi.fn(),
	compactChat: vi.fn(),
	deleteQueuedInput: vi.fn(),
	forkChat: vi.fn(),
	forkRunChat: vi.fn(),
	selfHandoffRunChat: vi.fn(),
	getChatExecutionControl: vi.fn(),
	getChatMessages: vi.fn(),
	freshSession: vi.fn(),
	nativeSessionStatus: vi.fn(),
	getChatSnapshot: vi.fn(),
	handoffChat: vi.fn(),
	interruptAndSendChat: vi.fn(),
	pauseChatQueue: vi.fn(),
	resumeChatQueue: vi.fn(),
	runChat: vi.fn(),
	steerChat: vi.fn(),
	steerQueuedEntry: vi.fn(),
	sendPermissionDecision: vi.fn(),
	startChat: vi.fn(),
	stopChat: vi.fn(),
	replaceQueuedInput: vi.fn(),
	updateChatModel: vi.fn(),
	updateExecutionSettings: vi.fn(),
	validateStart: vi.fn(async () => ({ valid: true })),
}));

vi.mock('$lib/api/scheduled-prompts.js', () => ({
	scheduleChatPrompt: vi.fn(),
}));
vi.mock('$lib/api/chat-clear.js', () => ({ clearChat: vi.fn() }));

export const mockForkChat = vi.mocked(forkChat);
export const mockCompactChat = vi.mocked(compactChat);
export const mockForkRunChat = vi.mocked(forkRunChat);
export const mockSelfHandoffRunChat = vi.mocked(selfHandoffRunChat);
export const mockGetChatExecutionControl = vi.mocked(getChatExecutionControl);
export const mockGetChatSnapshot = vi.mocked(getChatSnapshot);
export const mockInterruptAndSendChat = vi.mocked(interruptAndSendChat);
export const mockPauseChatQueue = vi.mocked(pauseChatQueue);
export const mockResumeChatQueue = vi.mocked(resumeChatQueue);
export const mockRunChat = vi.mocked(runChat);
export const mockHandoffChat = vi.mocked(handoffChat);
export const mockFreshSession = vi.mocked(freshSession);
export const mockNativeSessionStatus = vi.mocked(nativeSessionStatus);
export const mockSendPermissionDecision = vi.mocked(sendPermissionDecision);
export const mockStartChat = vi.mocked(startChat);
export const mockCreateQueuedInput = vi.mocked(createQueuedInput);
export const mockDeleteQueuedInput = vi.mocked(deleteQueuedInput);
export const mockReplaceQueuedInput = vi.mocked(replaceQueuedInput);
export const mockSteerChat = vi.mocked(steerChat);
export const mockSteerQueuedEntry = vi.mocked(steerQueuedEntry);
export const mockStopChat = vi.mocked(stopChat);
export const mockUpdateChatModel = vi.mocked(updateChatModel);
export const mockScheduleChatPrompt = vi.mocked(scheduleChatPrompt);

export function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

export function permissionDecisionAccepted(clientRequestId: string): CommandAcceptedResponse {
	return {
		success: true,
		commandType: 'permission-decision',
		clientRequestId,
		chatId: 'chat-1',
		status: 'accepted',
		acceptedAt: '2026-05-14T00:00:00.000Z',
	};
}

export async function flushPromises(): Promise<void> {
	for (let i = 0; i < 6; i++) await Promise.resolve();
}

export function captureAnimationFrames() {
	const original = globalThis.requestAnimationFrame;
	const callbacks: FrameRequestCallback[] = [];
	globalThis.requestAnimationFrame = ((callback: FrameRequestCallback) => {
		callbacks.push(callback);
		return callbacks.length;
	}) as typeof requestAnimationFrame;
	return {
		callbacks,
		restore() {
			globalThis.requestAnimationFrame = original;
		},
	};
}

export function createRunningChat(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	const isProcessing = overrides.isProcessing ?? false;
	return {
		id: 'chat-1',
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		title: 'Unread chat',
		agentId: 'claude',
		model: 'sonnet',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: { thinkingMode: 'auto' } },
		createdAt: null,
		lastActivityAt: '2026-03-27T08:00:00.000Z',
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing,
		processingPhase: isProcessing ? 'running' : null,
		isUnread: true,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
	};
}

export function createDraftStartup(overrides: Partial<ChatStartupConfig> = {}): ChatStartupConfig {
	const agentId = overrides.agentId ?? 'claude';
	return {
		agentId,
		model: 'opus',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: agentId, schemaVersion: 1, values: {} },
		firstMessage: 'start from draft',
		...overrides,
	};
}

export function emptyControl(): ChatExecutionControlState {
	return {
		serverInstanceId: 'server-instance-test',
		queue: {
			entries: [],
			steeringEntryId: null,
			recentlyDispatched: [],
			pause: null,
			reorderRevision: 0,
		},
		version: 0,
		updatedAt: null,
	};
}

export function transientPermission(
	permissionOccurrenceId: string,
	runId: string,
	displayOrder: number,
	transcriptViewId = 'generation-1',
): TransientFeedRow {
	return {
		permissionOccurrenceId,
		runId,
		transcript: { transcriptViewId, afterOrdinal: displayOrder },
		displayOrder,
		message: new PermissionRequestMessage(
			'2026-08-17T00:00:00.000Z',
			permissionOccurrenceId,
			new BashToolUseMessage(
				'2026-08-17T00:00:00.000Z',
				`tool-${permissionOccurrenceId}`,
				'bun test',
			),
		),
	};
}

export function transientFeed(
	rows: readonly TransientFeedRow[],
	transientRevision: number,
	transcriptViewId = 'generation-1',
): ChatTransientFeedSnapshot {
	return {
		serverInstanceId: 'server-instance-test',
		chatId: 'chat-1',
		transcriptViewId,
		transientRevision,
		rows,
	};
}

export function chatSnapshot(
	transientFeedSnapshot: ChatTransientFeedSnapshot,
	messages: TranscriptMessage[] = [],
): ChatSnapshotResponse {
	const pageOldestOrdinal = messages[0]?.ordinal ?? 0;
	const pageNewestOrdinal = messages.at(-1)?.ordinal ?? 0;
	const nextBeforeOrdinal = pageOldestOrdinal > 1 ? pageOldestOrdinal : null;
	return {
		observedAt: '2026-08-17T00:00:00.000Z',
		messageLimit: 1,
		chat: {
			id: 'chat-1',
			title: 'Unread chat',
			agentId: 'claude',
			agentOwnershipEpoch: 'epoch-1',
			carryOverRevision: 'carryover-1',
			model: 'sonnet',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
			permissionMode: 'default',
			thinkingMode: 'none',
			projectPath: '/workspace/project',
			tags: [],
			activityStatus: null,
			canReloadFromNativeHistory: false,
			activity: {
				createdAt: null,
				lastActivityAt: '2026-03-27T08:00:00.000Z',
			},
		},
		processingPhase: 'running',
		control: emptyControl(),
		transientFeed: transientFeedSnapshot,
		transcript: {
			availability: 'available',
			transcriptViewId: transientFeedSnapshot.transcriptViewId,
			messages,
			lastOrdinal: pageNewestOrdinal,
			pageOldestOrdinal,
			pageNewestOrdinal,
			nextBeforeOrdinal,
			hasMore: nextBeforeOrdinal !== null,
		},
	};
}

export function controlWithQueue(
	queue: Partial<ChatQueueState> = {},
	control: Partial<Omit<ChatExecutionControlState, 'queue'>> = {},
): ChatExecutionControlState {
	const empty = emptyControl();
	return {
		...empty,
		...control,
		queue: { ...empty.queue, ...queue },
	};
}

export function mountedTranscriptFixture(
	loadTranscriptSnapshot?: ConstructorParameters<
		typeof ConversationPanelRegistry
	>[0]['loadTranscriptSnapshot'],
) {
	const chatId = 'chat-1';
	const transcriptViewId = 'generation-1';
	const timestamp = '2026-01-01T00:00:00.000Z';
	const output = (ordinal: number): TranscriptMessage => ({
		ordinal,
		message: new AssistantMessage(timestamp, 'output'),
	});
	const cache = new ChatTranscriptCache({ limit: 100 });
	const lifecycle = new ConversationLifecycleState();
	const registry = new ConversationPanelRegistry({
		cache,
		overlays: new ConversationTranscriptOverlayStore(),
		loadTranscriptSnapshot,
		lifecycle: { forChat: () => lifecycle, remove: () => {} },
		getSelectedChatId: () => chatId,
		getComposerAnchorSurfaceId: () => 'chat-view:window-left',
	});
	cache.replace(chatId, transcriptViewId, [output(1)], 1, null);
	registry.reconcile([
		{
			chatId,
			surfaceId: 'chat-view:window-left',
			windowId: 'window-left',
			presentation: 'window-left',
			snapshotAdmission: 'admitted',
		},
	]);
	const panel = registry.panel('chat-view:window-left')!;
	panel.installInitialSnapshot();
	const selected = new CurrentConversationPanelTranscript({
		panels: registry,
		getSelectedChatId: () => chatId,
	});
	return { chatId, transcriptViewId, timestamp, output, cache, registry, panel, selected };
}

export function createServerEntry(id: string) {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default' as const,
		thinkingMode: 'none' as const,
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: 'Forked chat',
		projectPath: '/workspace/project',
		effectiveProjectKey: '/workspace/project',
		orderGroup: 'normal' as const,
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		agentOwnershipEpoch: 'epoch-1',
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
	};
}

export function createDeps(chat = createRunningChat()) {
	const chatState = {
		activeChatId: chat.id,
		entries: [] as TranscriptMessage[],
		chatMessages: [] as ChatMessage[],
		localNotices: [] as (LocalNoticeRow & { revision: number })[],
		localNoticesByChatId: {} as Record<string, (LocalNoticeRow & { revision: number })[]>,
		noticeRevisionsByChatId: {} as Record<string, number>,
		optimisticUserInputs: [] as OptimisticUserInput[],
		captureSubmissionTranscript(chatId: string) {
			return {
				transcriptViewId: chatState.getCursorForChat(chatId).transcriptViewId,
				excludedResendOrdinals: [],
				clearSubmittedExclusions: vi.fn(),
			};
		},
		isUserScrolledUp: false,
		getCursor: vi.fn(() => ({
			transcriptViewId: 'generation-1',
			lastOrdinal: chatState.entries.at(-1)?.ordinal ?? 0,
		})),
		getCursorForChat: vi.fn((_chatId: string) => ({
			transcriptViewId: 'generation-1',
			lastOrdinal: chatState.entries.at(-1)?.ordinal ?? 0,
		})),
		getKnownHeadForChat: vi.fn((_chatId: string) => ({
			transcriptViewId: 'generation-1',
			lastOrdinal: chatState.entries.at(-1)?.ordinal ?? 0,
		})),
		hasMountedPresentation: vi.fn(() => false),
		recoverViewReplacement: vi.fn(async (_chatId: string, _previousViewId: string) => {}),
		clearMessages: vi.fn(),
		resetForNewChat: vi.fn(() => {
			chatState.chatMessages = [];
			chatState.localNotices = [];
			chatState.optimisticUserInputs = [];
		}),
		activateChat: vi.fn<() => ChatRestoreResult | null>(() => null),
		loadMessages: vi.fn<SessionControllerDeps['chatState']['loadMessages']>(
			() => new Promise<ChatMessage[]>(() => {}),
		),
		appendLocalNoticeForChat: vi.fn(
			(chatId: string, noticeType: LocalNoticeType, content: string) => {
				const revision = (chatState.noticeRevisionsByChatId[chatId] ?? 0) + 1;
				chatState.noticeRevisionsByChatId = {
					...chatState.noticeRevisionsByChatId,
					[chatId]: revision,
				};
				const notices = [
					...(chatState.localNoticesByChatId[chatId] ?? []),
					{
						kind: 'local-notice' as const,
						id: `local-${(chatState.localNoticesByChatId[chatId]?.length ?? 0) + 1}`,
						noticeType,
						content,
						timestamp: new Date().toISOString(),
						revision,
					},
				];
				chatState.localNoticesByChatId = {
					...chatState.localNoticesByChatId,
					[chatId]: notices,
				};
				if (chatState.activeChatId === chatId) chatState.localNotices = notices;
			},
		),
		clearLocalNotices: vi.fn(),
		noticeRevisionForChat: vi.fn(
			(chatId: string) => chatState.noticeRevisionsByChatId[chatId] ?? 0,
		),
		clearLocalNoticesForChat: vi.fn((chatId: string, throughRevision?: number) => {
			const retained = (chatState.localNoticesByChatId[chatId] ?? []).filter(
				(notice) => throughRevision === undefined || notice.revision > throughRevision,
			);
			chatState.localNoticesByChatId = {
				...chatState.localNoticesByChatId,
				[chatId]: retained,
			};
			if (chatState.activeChatId === chatId) chatState.localNotices = retained;
		}),
		upsertOptimisticUserInput: vi.fn((input: OptimisticUserInput) => {
			const index = chatState.optimisticUserInputs.findIndex(
				(existing) => existing.clientMessageId === input.clientMessageId,
			);
			if (index >= 0) {
				chatState.optimisticUserInputs[index] = input;
				return;
			}
			chatState.optimisticUserInputs = [...chatState.optimisticUserInputs, input];
		}),
		markOptimisticUserInputDelivered: vi.fn((chatId: string, clientMessageId: string) => {
			chatState.optimisticUserInputs = chatState.optimisticUserInputs.map((input) =>
				input.chatId === chatId && input.clientMessageId === clientMessageId
					? { ...input, delivery: 'delivered' as const }
					: input,
			);
		}),
		acceptQueuedSteer: vi.fn(),
		anchorUnconfirmedSteer: vi.fn(),
		clearOptimisticUserInput: vi.fn((chatId: string, clientMessageId: string) => {
			chatState.optimisticUserInputs = chatState.optimisticUserInputs.filter(
				(input) => input.chatId !== chatId || input.clientMessageId !== clientMessageId,
			);
		}),
		transcriptCache: {
			readAppliedCursor: vi.fn(() => ({
				transcriptViewId: 'generation-1',
				lastOrdinal: chatState.entries.at(-1)?.ordinal ?? 0,
				stale: false,
			})),
		},
	};
	const conversationUi = {
		pendingAgentHandoffs: new ConversationUiState().pendingAgentHandoffs,
		captureExecutionResponse: (): ExecutionResponseReceiver => conversationUi,
		pendingPermissionRequests: [] as PendingPermissionRequest[],
		previousPermissionMode: null as PermissionMode | null,
		activateTransientFeed: vi.fn((chatId: string | null) => {
			if (!chatId) conversationUi.pendingPermissionRequests = [];
		}),
		setTransientFeedFromSnapshot: vi.fn((snapshot: ChatTransientFeedSnapshot) => ({
			kind: 'applied' as const,
			snapshot,
		})),
		pendingPermissionsFor: vi.fn((_chatId: string) => conversationUi.pendingPermissionRequests),
		updatePendingPermissionsForChat: vi.fn(
			(
				_chatId: string,
				update:
					| PendingPermissionRequest[]
					| ((previous: PendingPermissionRequest[]) => PendingPermissionRequest[]),
			) => {
				conversationUi.pendingPermissionRequests =
					typeof update === 'function' ? update(conversationUi.pendingPermissionRequests) : update;
			},
		),
		beginPlanModeForChat: vi.fn((_chatId: string, mode: PermissionMode) => {
			conversationUi.previousPermissionMode ??= mode;
		}),
		previousPermissionModeFor: vi.fn((_chatId: string) => conversationUi.previousPermissionMode),
		finishPlanModeForChat: vi.fn((_chatId: string) => {
			const previous = conversationUi.previousPermissionMode;
			conversationUi.previousPermissionMode = null;
			return previous;
		}),
		getExecutionControl: vi.fn((): ChatExecutionControlState | null => null),
		setExecutionControlFromLiveUpdate: vi.fn(() => true),
		setExecutionControlFromRefresh: vi.fn(() => true),
		isExecutionControlSocketInstanceConfirmed: vi.fn(() => true),
		suppressSteerNotice: vi.fn(() => ({ discard: vi.fn(), flush: vi.fn() })),
	};
	const lifecycle = {
		currentChatId: chat.id as string | null,
		loadingStatus: null as LoadingStatus | null,
		clearTurnStatus: vi.fn(),
		beginStopping: vi.fn(() => ({
			phase: 'running' as const,
		})),
		restoreStopping: vi.fn(),
		applyProcessingPhase: vi.fn(),
		beginTurn: vi.fn(),
	};
	const turnReplies = new ConversationTurnReplies((chatId) => {
		deps.lifecycleForChat(chatId).beginTurn(chatId);
	});
	const deps = {
		moveChatToBoundary: vi.fn<SessionControllerDeps['moveChatToBoundary']>().mockResolvedValue({
			success: true,
			chatId: chat.id,
			orderGroup: 'normal',
			changed: true,
		}),
		sessions: {
			settingsMutations: new ChatSettingsMutations(),
			selectedChatId: chat.id,
			selectedChat: chat,
			byId: { [chat.id]: chat },
			startupByChatId: {},
			isDraft: vi.fn(() => false),
			patchDraftStartup: vi.fn(function (
				this: { startupByChatId: Record<string, ChatStartupConfig> },
				chatId: string,
				patch: Partial<ChatStartupConfig>,
			) {
				const startup = this.startupByChatId[chatId];
				if (startup) this.startupByChatId[chatId] = { ...startup, ...patch };
			}),
			patchChat: vi.fn(),
			patchLastReadAt: vi.fn(),
			applyStartEntry: vi.fn(),
			applyProcessingEvent: vi.fn(),
			processingPhase: vi.fn((chatId: string) =>
				chatId === chat.id ? chat.processingPhase : null,
			),
			upsertServerChat: vi.fn(),
			setSelectedChatId: vi.fn(),
			renameChat: vi.fn().mockResolvedValue(true),
			tagReconciliationKind: vi.fn(() => null),
			applyChatTagDelta: vi.fn(
				async (request: {
					chatId: string;
					addTags?: readonly string[];
					removeTags?: readonly string[];
				}) => ({
					success: true as const,
					chatId: request.chatId,
					tags: request.addTags ? [...request.addTags] : [],
					addedTags: request.addTags ? [...request.addTags] : [],
					removedTags: request.removeTags ? [...request.removeTags] : [],
				}),
			),
			observeCommandTagMutation: vi.fn().mockResolvedValue(undefined),
			reconcileAcceptedHandoffProjection: vi.fn((entry) => {
				const record = { ...deps.sessions.byId[entry.id], ...entry };
				deps.sessions.byId[entry.id] = record;
				if (deps.sessions.selectedChatId === entry.id) deps.sessions.selectedChat = record;
			}),
			quietRefreshChats: vi.fn(async () => undefined),
		},
		chatState,
		composerState: {
			inputText: '',
			images: [] as File[],
			contentRevision: 0,
			clearImages: vi.fn(),
			clearAfterSubmit: vi.fn(function (this: {
				inputText: string;
				images: File[];
				contentRevision: number;
			}) {
				this.inputText = '';
				this.images = [];
				this.contentRevision += 1;
				return this.contentRevision;
			}),
			draftSnapshot: vi.fn(function (this: {
				inputText: string;
				images: File[];
				contentRevision: number;
			}) {
				return {
					text: this.inputText,
					attachments: [...this.images],
					revision: this.contentRevision,
				};
			}),
			draftRevision: vi.fn(function (this: { contentRevision: number }) {
				return this.contentRevision;
			}),
			isDraftEmpty: vi.fn(function (this: { inputText: string; images: File[] }) {
				return this.inputText.length === 0 && this.images.length === 0;
			}),
			restoreDraftIfRevision: vi.fn(function (
				this: {
					inputText: string;
					images: File[];
					contentRevision: number;
				},
				_chatId: string,
				expectedRevision: number,
				text: string,
				images: readonly File[],
			) {
				if (this.contentRevision !== expectedRevision) return false;
				this.inputText = text;
				this.images = [...images];
				this.contentRevision += 1;
				return true;
			}),
			saveDraft: vi.fn(),
			restoreDraft: vi.fn(),
		},
		agentState: {
			executorId: 'local',
			projectPath: chat.projectPath,
			setAgentId: vi.fn(function (this: { agentId: string }, agentId: string) {
				this.agentId = agentId;
			}),
			setAgentSettings: vi.fn(function (
				this: { agentSettings: { ownerId: string; schemaVersion: number; values: object } },
				agentSettings,
			) {
				this.agentSettings = agentSettings;
			}),
			setModelSelection: vi.fn(),
			agentId: 'claude',
			model: '',
			apiProviderId: null as string | null,
			modelEndpointId: null as string | null,
			modelProtocol: null as SessionControllerDeps['agentState']['modelProtocol'],
			permissionMode: 'default' as PermissionMode,
			thinkingMode: 'none',
			agentSettings: { ownerId: 'claude', schemaVersion: 1, values: { thinkingMode: 'auto' } },
		},
		lifecycle,
		lifecycleForChat: vi.fn<SessionControllerDeps['lifecycleForChat']>(() => lifecycle),
		trackTurnReply: (chatId: string) => turnReplies.track(chatId),
		conversationUi,
		ws: {
			sendMessage: vi.fn(),
		},
		requestProcessingSnapshot: vi.fn().mockResolvedValue({
			outcome: 'snapshot',
			chats: [],
		}),
		appShell: {
			openNewChatDialog: vi.fn(),
		},
		modelCatalog: {
			isValidated: true,
			apiProviderCatalog: [],
			syncWithServer: vi.fn().mockResolvedValue(undefined),
			getAgent: vi.fn<SessionControllerDeps['modelCatalog']['getAgent']>((id) => ({
				selectionLabel: 'Model',
				inputFormatByModel: {},
				id,
				label: id,
				executionPolicy: 'conversation',
				defaultModel: '',
				supportsCompact: false,
				supportsFork: true,
				supportsForkAtMessage: true,
				supportsForkWhileRunning: false,
				supportsUpdateProjectPath: true,
				supportsSteering: true,
				supportsSingleQuery: true,
				supportsImages: true,
				fileAttachmentMimeTypes: [],
				acceptsApiProviderEndpoints: false,
				supportedProtocols: [],
				authLoginSupported: false,
				supportedPermissionModes: ['default'],
				supportedThinkingModes: ['none'],
				settings: [],
				defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
			})),
			getModelForSelection: vi.fn<SessionControllerDeps['modelCatalog']['getModelForSelection']>(
				(_agentId, model) => ({ value: model, label: model }),
			),
			isLocalModel: vi.fn(() => false),
			selectionFor: vi.fn((_provider: string, model: string): ResolvedModelSelection => ({
				model,
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			})),
			selectionValueFor: vi.fn((_provider, model) => model),
			getAgentLabel: vi.fn((agentId: string) => agentId),
			getDefaultAgentSettings: vi.fn((agentId: string) => ({
				ownerId: agentId,
				schemaVersion: 1,
				values: {},
			})),
			getPermissionModes: vi.fn(() => [
				'default' as const,
				'acceptEdits' as const,
				'manualBypass' as const,
				'bypassPermissions' as const,
				'plan' as const,
			]),
			getThinkingModes: vi.fn(() => [
				'none' as const,
				'low' as const,
				'medium' as const,
				'high' as const,
				'xhigh' as const,
				'max' as const,
				'ultra' as const,
			]),
			supportsFork: vi.fn(() => true),
			supportsForkWhileRunning: vi.fn(() => false),
			supportsSteering: vi.fn(
				(agentId: string) => agentId === 'claude' || agentId === 'codex' || agentId === 'amp',
			),
		},
		modelCatalogForExecutor(): SessionControllerDeps['modelCatalog'] {
			return this.modelCatalog;
		},
		canSubmitToExecutor: vi.fn((_executorId: string) => true),
		getExecutionDefaults: (agentId: string) => ({
			permissionMode: 'default',
			thinkingMode: 'none',
			agentSettings: { ownerId: agentId, schemaVersion: 1, values: {} },
		}),
		readReceiptOutbox: {
			enqueue: vi.fn(),
		},
		navigation: {
			navigateToChat: vi.fn(),
			openForkedChat: vi.fn(),
		},
		setIsViewportPinnedToBottom: vi.fn(),
		setInitialBottomRestorePending: vi.fn(),
		scrollToBottom: vi.fn(),
		onProjectUnavailable: vi.fn(),
	} satisfies SessionControllerDeps & {
		ws: {
			sendMessage: ReturnType<typeof vi.fn>;
		};
	};
	return { deps, turnReplies };
}

export function createClearDeps() {
	const fixture = createDeps();
	const metadata = fixture.deps.modelCatalog.getAgent('codex');
	if (!metadata) throw new Error('Missing fixture metadata');
	fixture.deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
	return fixture;
}
beforeEach(() => {
	localStorage.clear();
	mockForkChat.mockReset();
	mockCompactChat.mockReset();
	mockForkRunChat.mockReset();
	mockSelfHandoffRunChat.mockReset();
	mockGetChatExecutionControl.mockReset();
	mockGetChatSnapshot.mockReset();
	mockGetChatSnapshot.mockResolvedValue(chatSnapshot(transientFeed([], 0)));
	mockInterruptAndSendChat.mockReset();
	mockPauseChatQueue.mockReset();
	mockResumeChatQueue.mockReset();
	mockRunChat.mockReset();
	mockFreshSession.mockReset();
	mockNativeSessionStatus.mockReset();
	mockHandoffChat.mockReset().mockImplementation(async (input) => ({
		success: true,
		chatId: input.chatId,
		chat: {
			...createServerEntry(input.chatId),
			...input.handoff.target,
			agentOwnershipEpoch: 'epoch-target',
		},
	}));
	mockSendPermissionDecision.mockReset();
	mockStartChat.mockReset();
	mockCreateQueuedInput.mockReset();
	mockDeleteQueuedInput.mockReset();
	mockReplaceQueuedInput.mockReset();
	mockSteerChat.mockReset();
	mockSteerQueuedEntry.mockReset();
	mockStopChat.mockReset();
	mockUpdateChatModel.mockReset();
	mockUpdateChatModel.mockResolvedValue({
		success: true,
		chatId: 'chat-1',
		model: 'sonnet',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
	});
	mockScheduleChatPrompt.mockReset();
	mockGetChatExecutionControl.mockResolvedValue({
		success: true,
		chatId: 'chat-1',
		control: emptyControl(),
	});
});
