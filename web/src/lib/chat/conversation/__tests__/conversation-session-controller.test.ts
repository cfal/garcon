import { handlePermissionLifecycleFromBatch } from '$lib/events/handlers/permissions.js';
import { chat_loading_waiting_for_permission } from '$lib/paraglide/messages.js';
import { composerLoadingStatus } from '../composer-loading-status.js';
import { ChatSettingsMutations } from '$lib/chat/sessions/chat-settings-mutations.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import ReconnectCoordinatorTestHost from '$lib/ws/__tests__/ReconnectCoordinatorTestHost.svelte';
import type { WsMessageConsumer } from '$lib/ws/connection.svelte.js';

import {
	createQueuedInput,
	deleteQueuedInput,
	forkChat,
	forkRunChat,
	selfHandoffRunChat,
	getChatExecutionControl,
	getChatMessages,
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
	updateExecutionSettings,
} from '$lib/api/chats.js';
import { composerQuestion, composerQuestionKey } from '$lib/chat/composer/composer-question.js';
import type { ChoiceTranscript } from '../conversation-choice-service.js';
import { ApiError, ApiMutationOutcomeUnknownError } from '$lib/api/client.js';
import * as m from '$lib/paraglide/messages.js';
import type { QueueEntryOwner } from '$shared/queue-state';
import { clearChat } from '$lib/api/chat-clear.js';
import { scheduleChatPrompt } from '$lib/api/scheduled-prompts.js';
import {
	ConversationSessionController,
	type SessionControllerDeps,
} from '../conversation-session-controller.svelte.ts';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';
import {
	ActiveTranscriptState,
	type ChatLoadMessagesOptions,
	type ChatRestoreResult,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import {
	AssistantMessage,
	UserMessage,
	BashToolUseMessage,
	ExitPlanModeToolUseMessage,
	PermissionRequestMessage,
	PermissionResolvedMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { CompleteChatHistoryResponse, TranscriptMessage } from '$shared/chat-view';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import {
	ConversationPanelRegistry,
	type ConversationPanelDescriptor,
} from '../conversation-panel-registry.svelte.js';
import { CurrentConversationPanelTranscript } from '../current-conversation-panel-transcript.js';
import type {
	ChatTransientControlAction,
	ChatTransientFeedMutation,
	ChatTransientFeedSnapshot,
	TransientFeedRow,
} from '$shared/chat-transient-feed';
import type {
	AgentHandoffCommandResponse,
	CommandAcceptedResponse,
	NativeSessionStatus,
} from '$shared/chat-command-contracts';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { LocalNoticeRow, LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { OptimisticUserInput } from '$lib/chat/transcript/optimistic-user-input.js';
import type {
	ChatQueueState,
	PendingPermissionRequest,
	PermissionMode,
	ChatExecutionControlState,
	QueueEntry,
} from '$lib/types/chat';
import {
	ConversationLifecycleState,
	type LoadingStatus,
} from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import type {
	ChatSessionRecord,
	ChatStartupConfig,
} from '$lib/chat/sessions/chat-session-types.js';
import {
	ConversationUiState,
	type ExecutionResponseReceiver,
} from '../conversation-ui-state.svelte.js';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import { ConversationTurnReplies } from '../conversation-turn-replies.js';

vi.mock('$lib/api/chats.js', () => ({
	createQueuedInput: vi.fn(),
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

const mockForkChat = vi.mocked(forkChat);
const mockForkRunChat = vi.mocked(forkRunChat);
const mockSelfHandoffRunChat = vi.mocked(selfHandoffRunChat);
const mockGetChatExecutionControl = vi.mocked(getChatExecutionControl);
const mockGetChatSnapshot = vi.mocked(getChatSnapshot);
const mockInterruptAndSendChat = vi.mocked(interruptAndSendChat);
const mockPauseChatQueue = vi.mocked(pauseChatQueue);
const mockResumeChatQueue = vi.mocked(resumeChatQueue);
const mockRunChat = vi.mocked(runChat);
const mockHandoffChat = vi.mocked(handoffChat);
const mockFreshSession = vi.mocked(freshSession);
const mockNativeSessionStatus = vi.mocked(nativeSessionStatus);
const mockSendPermissionDecision = vi.mocked(sendPermissionDecision);
const mockStartChat = vi.mocked(startChat);
const mockCreateQueuedInput = vi.mocked(createQueuedInput);
const mockDeleteQueuedInput = vi.mocked(deleteQueuedInput);
const mockReplaceQueuedInput = vi.mocked(replaceQueuedInput);
const mockSteerChat = vi.mocked(steerChat);
const mockSteerQueuedEntry = vi.mocked(steerQueuedEntry);
const mockStopChat = vi.mocked(stopChat);
const mockUpdateChatModel = vi.mocked(updateChatModel);
const mockScheduleChatPrompt = vi.mocked(scheduleChatPrompt);

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function permissionDecisionAccepted(clientRequestId: string): CommandAcceptedResponse {
	return {
		success: true,
		commandType: 'permission-decision',
		clientRequestId,
		chatId: 'chat-1',
		status: 'accepted',
		acceptedAt: '2026-05-14T00:00:00.000Z',
	};
}

async function flushPromises(): Promise<void> {
	for (let i = 0; i < 6; i++) await Promise.resolve();
}

function captureAnimationFrames() {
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

function createRunningChat(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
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

function createDraftStartup(overrides: Partial<ChatStartupConfig> = {}): ChatStartupConfig {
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

function emptyControl(): ChatExecutionControlState {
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

function transientPermission(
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

function transientFeed(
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

function chatSnapshot(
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

function controlWithQueue(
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

function mountedTranscriptFixture(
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

function createServerEntry(id: string) {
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

function createDeps(chat = createRunningChat()) {
	const waitForConnection = vi.fn(() => new Promise<void>(() => {}));
	const chatState = {
		activeChatId: chat.id,
		entries: [] as TranscriptMessage[],
		chatMessages: [] as ChatMessage[],
		localNotices: [] as (LocalNoticeRow & { revision: number })[],
		localNoticesByChatId: {} as Record<string, (LocalNoticeRow & { revision: number })[]>,
		noticeRevisionsByChatId: {} as Record<string, number>,
		optimisticUserInputs: [] as OptimisticUserInput[],
		excludedResendOrdinals: [] as number[],
		clearResendExclusions: vi.fn(() => {
			chatState.excludedResendOrdinals = [];
		}),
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
		appendLocalNotice: vi.fn((noticeType: LocalNoticeType, content: string) => {
			const chatId = chatState.activeChatId ?? '';
			const revision = (chatState.noticeRevisionsByChatId[chatId] ?? 0) + 1;
			chatState.noticeRevisionsByChatId = {
				...chatState.noticeRevisionsByChatId,
				[chatId]: revision,
			};
			const notices = [
				...chatState.localNotices,
				{
					kind: 'local-notice' as const,
					id: `local-${chatState.localNotices.length + 1}`,
					noticeType,
					content,
					timestamp: new Date().toISOString(),
					revision,
				},
			];
			chatState.localNotices = notices;
			chatState.localNoticesByChatId = { ...chatState.localNoticesByChatId, [chatId]: notices };
		}),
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
		clearPendingPermissionRequests: vi.fn(() => {
			conversationUi.pendingPermissionRequests = [];
		}),
		activateTransientFeed: vi.fn((chatId: string | null) => {
			if (!chatId) conversationUi.pendingPermissionRequests = [];
		}),
		setTransientFeedFromSnapshot: vi.fn((snapshot: ChatTransientFeedSnapshot) => ({
			kind: 'applied' as const,
			snapshot,
		})),
		setPendingPermissionRequests: vi.fn(
			(
				update:
					| PendingPermissionRequest[]
					| ((previous: PendingPermissionRequest[]) => PendingPermissionRequest[]),
			) => {
				conversationUi.pendingPermissionRequests =
					typeof update === 'function' ? update(conversationUi.pendingPermissionRequests) : update;
			},
		),
		setPreviousPermissionMode: vi.fn((mode: PermissionMode | null) => {
			conversationUi.previousPermissionMode = mode;
		}),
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
	};
	const lifecycle = {
		currentChatId: chat.id as string | null,
		loadingStatus: null as LoadingStatus | null,
		clearTurnStatus: vi.fn(),
		beginStopping: vi.fn(() => ({
			turnStatus: 'running' as const,
			loadingStatusStack: [],
		})),
		restoreStopping: vi.fn(),
		applyProcessingPhase: vi.fn(),
		markTurnRunning: vi.fn(),
		setCurrentChatId: vi.fn(),
		setLoadingStatus: vi.fn(),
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
		startupCoordinator: {
			beginLocalStartup: vi.fn(),
			completeStartup: vi.fn(),
		},
		ws: {
			sendMessage: vi.fn(),
			waitForConnection,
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
			waitForConnection: ReturnType<typeof vi.fn>;
		};
	};
	return { deps, waitForConnection, turnReplies };
}

function createClearDeps() {
	const fixture = createDeps();
	const metadata = fixture.deps.modelCatalog.getAgent('codex');
	if (!metadata) throw new Error('Missing fixture metadata');
	fixture.deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
	return fixture;
}

describe('ConversationSessionController', () => {
	const turnReplyActions = ['start', 'run', 'fork-run', 'self-handoff', 'plan approval'] as const;
	it.each(
		turnReplyActions.flatMap((action) =>
			(['terminal first', 'reply first', 'running first', 'duplicate reply'] as const).map(
				(order) => ({ action, order }),
			),
		),
	)('handles $order for $action without reviving an ended turn', async ({ action, order }) => {
		const source = createRunningChat({
			id: '123',
			...(action === 'start' ? { status: 'draft' } : {}),
		});
		const { deps, turnReplies } = createDeps(source);
		const state = new ConversationLifecycleState();
		deps.lifecycle.beginTurn.mockImplementation((chatId: string) =>
			state.beginTurnFromReply(chatId),
		);
		const request = deferred<string>();
		const release = deferred<void>();
		const settled = deferred<void>();
		const trackTurnReply = deps.trackTurnReply;
		deps.trackTurnReply = (chatId) => {
			const pending = trackTurnReply(chatId);
			return {
				...pending,
				dispose() {
					pending.dispose();
					settled.resolve();
				},
			};
		};
		const controller = new ConversationSessionController(deps);
		const turnId = 'synthetic-turn';
		const respond = async (chatId: string, clientRequestId: string | undefined) => {
			request.resolve(chatId);
			await release.promise;
			return {
				success: true as const,
				commandType: action,
				clientRequestId: clientRequestId ?? 'synthetic-request',
				chatId,
				turnId,
				status: order === 'duplicate reply' ? ('duplicate' as const) : ('accepted' as const),
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: createServerEntry(chatId),
			};
		};
		let submission: Promise<unknown> | undefined;
		switch (action) {
			case 'start':
				deps.sessions.startupByChatId = { '123': createDraftStartup() };
				deps.composerState.inputText = 'Synthetic start';
				mockStartChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'run':
				deps.composerState.inputText = 'Synthetic run';
				mockRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'fork-run':
				deps.composerState.inputText = '/fork Synthetic prompt';
				mockForkRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'self-handoff':
				deps.composerState.inputText = '/handoff Synthetic prompt';
				mockSelfHandoffRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'plan approval':
				mockRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				controller.handleExitPlanModeForChat(source.id, 'permission', 'bypass', 'Synthetic plan');
				break;
		}
		const chatId = await request.promise;
		state.setCurrentChatId(chatId);
		const terminal = () => {
			turnReplies.recordTerminal(chatId, turnId);
			state.applyProcessingPhase(chatId, null);
		};
		if (order === 'terminal first') terminal();
		else turnReplies.recordTerminal(chatId, 'previous-turn');
		if (order === 'running first') state.applyProcessingPhase(chatId, 'running');

		release.resolve();
		await settled.promise;
		if (submission) await expect(submission).resolves.toBe('accepted');
		if (order === 'reply first' || order === 'running first') {
			expect(deps.lifecycle.beginTurn).toHaveBeenCalledExactlyOnceWith(chatId);
			expect(state.turnStatus).toBe('running');
			if (action === 'start')
				expect(deps.startupCoordinator.completeStartup).not.toHaveBeenCalled();
			terminal();
		} else {
			expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		}
		expect(state.turnStatus).toBe('idle');
		expect([...turnReplies.pendingChatIds()]).toEqual([]);
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'only confirms literal Clear through %s and never dispatches unsupported requests',
		async (submit) => {
			for (const policy of ['conversation', 'literal', 'unknown']) {
				const { deps } = createDeps();
				const metadata = deps.modelCatalog.getAgent('codex');
				if (!metadata) throw new Error('Missing fixture metadata');
				deps.modelCatalog.getAgent.mockReturnValue(
					policy === 'unknown'
						? null
						: {
								...metadata,
								executionPolicy: policy === 'literal' ? 'literal' : 'conversation',
							},
				);
				deps.canSubmitToExecutor.mockReturnValue(false);
				deps.composerState.inputText = '/clear';
				const controller = new ConversationSessionController(deps);
				const outcome = await controller[submit]('chat-1');
				expect(controller.clearHistory.isOpen).toBe(policy === 'literal');
				expect(outcome).toBe(policy === 'literal' ? 'no-op' : 'rejected');
				if (policy !== 'literal') {
					expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
						'chat-1',
						'error',
						'Clearing displayed history is not available for this agent.',
					);
				}
				expect(clearChat).not.toHaveBeenCalled();
				controller.clearHistory.cancel();
				expect(deps.composerState.inputText).toBe('/clear');
			}
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'uses the owning executor catalog for Clear through %s',
		async (submit) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			for (const executionPolicy of ['literal', 'conversation'] as const) {
				const { deps } = createDeps(createRunningChat({ executorId }));
				const metadata = deps.modelCatalog.getAgent('codex');
				if (!metadata) throw new Error('Missing fixture metadata');
				deps.modelCatalog.getAgent.mockReturnValue({
					...metadata,
					executionPolicy: executionPolicy === 'literal' ? 'conversation' : 'literal',
				});
				const remoteCatalog = {
					...deps.modelCatalog,
					getAgent: vi.fn(() => ({ ...metadata, executionPolicy })),
				} satisfies SessionControllerDeps['modelCatalog'];
				const modelCatalogForExecutor = vi.fn((id: string) =>
					id === executorId ? remoteCatalog : deps.modelCatalog,
				);
				deps.composerState.inputText = '/clear';
				const controller = new ConversationSessionController({ ...deps, modelCatalogForExecutor });
				const outcome = await controller[submit]('chat-1');
				expect(modelCatalogForExecutor).toHaveBeenCalledWith(executorId);
				expect(controller.clearHistory.isOpen).toBe(executionPolicy === 'literal');
				expect(outcome).toBe(executionPolicy === 'literal' ? 'no-op' : 'rejected');
				expect(deps.composerState.inputText).toBe('/clear');
				controller.clearHistory.cancel();
			}
			expect(clearChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it("keeps another panel's Clear confirmation open until selection actually changes", async () => {
		const { deps } = createClearDeps();
		deps.sessions.byId['chat-2'] = createRunningChat({ id: 'chat-2' });
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		const head = { transcriptViewId: 'panel-2-view', lastOrdinal: 12 };
		controller.clearHistory.requestBeforeMessage('chat-2', head, 7);
		controller.handleChatSwitchIfChanged('chat-1');
		expect(controller.clearHistory.isOpen).toBe(true);
		vi.mocked(clearChat).mockResolvedValue({
			success: true,
			chatId: 'chat-2',
			transcriptViewId: 'new-view',
		});
		await controller.clearHistory.confirm();
		expect(clearChat).toHaveBeenCalledWith({
			chatId: 'chat-2',
			...head,
			target: { kind: 'before-message', ordinal: 7 },
		});
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		controller.clearHistory.requestBeforeMessage('chat-2', head, 7);
		controller.handleChatSwitchIfChanged(null);
		expect(controller.clearHistory.isOpen).toBe(false);
	});

	it('blocks Clear during a catalog authority gap and resumes with a fresh target', async () => {
		const { deps } = createClearDeps();
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		const head = { transcriptViewId: 'panel-view', lastOrdinal: 12 };
		deps.composerState.inputText = 'Unsent draft';
		controller.clearHistory.requestBeforeMessage('chat-1', head, 7);
		const chat = deps.sessions.byId['chat-1'];
		if (!chat) throw new Error('Missing clear target fixture');

		delete deps.sessions.byId['chat-1'];
		controller.handleChatSwitchIfChanged('chat-1');
		expect(controller.clearHistory.isOpen).toBe(false);
		await controller.clearHistory.confirm();
		expect(clearChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('Unsent draft');

		deps.sessions.byId['chat-1'] = chat;
		controller.clearHistory.requestBeforeMessage('chat-1', head, 7);
		const pending = deferred<Awaited<ReturnType<typeof clearChat>>>();
		vi.mocked(clearChat).mockReturnValue(pending.promise);
		const confirmation = controller.clearHistory.confirm();
		delete deps.sessions.byId['chat-1'];
		controller.handleChatSwitchIfChanged('chat-1');
		expect(controller.clearHistory.busy).toBe(true);
		pending.resolve({ success: true, chatId: 'chat-1', transcriptViewId: 'replacement-view' });
		await confirmation;

		expect(clearChat).toHaveBeenCalledExactlyOnceWith({
			chatId: 'chat-1',
			...head,
			target: { kind: 'before-message', ordinal: 7 },
		});
		expect(deps.chatState.recoverViewReplacement).toHaveBeenCalledWith('chat-1', 'panel-view');
		expect(deps.composerState.inputText).toBe('Unsent draft');
	});

	it('captures the clear target and preserves a newer draft during confirmation', async () => {
		const { deps } = createClearDeps();
		deps.composerState.inputText = '/clear';
		deps.chatState.loadMessages.mockResolvedValue([]);
		vi.mocked(clearChat).mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			transcriptViewId: 'new-view',
		});
		const controller = new ConversationSessionController(deps);
		await controller.submitForChat('chat-1');
		deps.composerState.inputText = 'New draft';
		deps.composerState.contentRevision += 1;
		deps.chatState.getCursorForChat.mockReturnValue({
			transcriptViewId: 'other-view',
			lastOrdinal: 100,
		});
		await controller.clearHistory.confirm();
		expect(clearChat).toHaveBeenCalledWith({
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			lastOrdinal: 0,
			target: { kind: 'all' },
		});
		expect(deps.composerState.inputText).toBe('New draft');
		expect(controller.clearHistory.isOpen).toBe(false);
		expect(deps.chatState.recoverViewReplacement).toHaveBeenCalledWith('chat-1', 'generation-1');
	});

	it('keeps the original clear target and draft on a rejected confirmation', async () => {
		const { deps } = createClearDeps();
		deps.composerState.inputText = '/clear';
		vi.mocked(clearChat).mockRejectedValue(new ApiError(409, 'History changed'));
		const controller = new ConversationSessionController(deps);
		await controller.submitForChat('chat-1');
		await controller.clearHistory.confirm();
		expect(controller.clearHistory.error).toBe('History changed');
		expect(deps.composerState.inputText).toBe('/clear');
		controller.clearHistory.handleChatSwitch('chat-2');
		expect(controller.clearHistory.isOpen).toBe(false);
	});

	it.each(['acknowledged', 'unknown'] as const)(
		'refreshes the sidebar after failed %s Clear recovery without replacing its error policy',
		async (outcome) => {
			const { deps } = createClearDeps();
			deps.composerState.inputText = '/clear';
			if (outcome === 'acknowledged') {
				vi.mocked(clearChat).mockResolvedValue({
					success: true,
					chatId: 'chat-1',
					transcriptViewId: 'replacement-view',
				});
			} else {
				vi.mocked(clearChat).mockRejectedValue(
					new ApiMutationOutcomeUnknownError('Clear could not be confirmed'),
				);
				mockGetChatSnapshot.mockResolvedValue(
					chatSnapshot(transientFeed([], 0, 'replacement-view')),
				);
			}
			const calls: string[] = [];
			deps.chatState.recoverViewReplacement.mockImplementation(async () => {
				calls.push('recover');
				throw new Error('Synthetic recovery failure');
			});
			deps.sessions.quietRefreshChats.mockImplementation(async () => {
				calls.push('refresh');
			});
			const controller = new ConversationSessionController(deps);
			await controller.submitForChat('chat-1');
			await controller.clearHistory.confirm();

			expect(calls).toEqual(['recover', 'refresh']);
			expect(controller.clearHistory.isOpen).toBe(false);
			expect(controller.clearHistory.busy).toBe(false);
			expect(deps.composerState.inputText).toBe(outcome === 'acknowledged' ? '' : '/clear');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				outcome === 'acknowledged' ? 'Synthetic recovery failure' : 'Clear could not be confirmed',
			);
		},
	);

	it.each(['generation-1', 'replacement-view', 'unavailable'])(
		'disarms uncertain Clear and reconciles %s without resubmission',
		async (viewId) => {
			const { deps } = createClearDeps();
			deps.composerState.inputText = '/clear';
			vi.mocked(clearChat).mockRejectedValue(
				new ApiMutationOutcomeUnknownError('Clear could not be confirmed'),
			);
			const snapshot = chatSnapshot(transientFeed([], 0, viewId));
			if (viewId === 'unavailable') mockGetChatSnapshot.mockRejectedValue(new Error('offline'));
			else mockGetChatSnapshot.mockResolvedValue(snapshot);
			const controller = new ConversationSessionController(deps);
			await controller.submitForChat('chat-1');
			deps.composerState.inputText = 'New draft';
			deps.composerState.contentRevision += 1;
			await controller.clearHistory.confirm();
			await controller.clearHistory.confirm();
			expect(clearChat).toHaveBeenCalledTimes(1);
			expect(mockGetChatSnapshot).toHaveBeenCalledWith('chat-1', 1);
			expect(controller.clearHistory.isOpen).toBe(false);
			expect(deps.composerState.inputText).toBe('New draft');
			if (viewId === 'replacement-view') {
				expect(deps.chatState.recoverViewReplacement).toHaveBeenCalledWith(
					'chat-1',
					'generation-1',
				);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalled();
			} else expect(deps.chatState.recoverViewReplacement).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				'Clear could not be confirmed',
			);
		},
	);

	it('keeps uncertain Clear recovery attached to its originating chat after a switch', async () => {
		const { deps } = createClearDeps();
		deps.composerState.inputText = '/clear';
		const pending = deferred<Awaited<ReturnType<typeof clearChat>>>();
		vi.mocked(clearChat).mockReturnValue(pending.promise);
		mockGetChatSnapshot.mockResolvedValue(chatSnapshot(transientFeed([], 0, 'replacement-view')));
		const controller = new ConversationSessionController(deps);
		await controller.submitForChat('chat-1');
		const confirmation = controller.clearHistory.confirm();
		controller.clearHistory.handleChatSwitch('chat-2');
		deps.composerState.inputText = 'Other chat draft';
		deps.composerState.contentRevision += 1;
		pending.reject(new ApiMutationOutcomeUnknownError('Clear could not be confirmed'));
		await confirmation;
		expect(deps.chatState.recoverViewReplacement).toHaveBeenCalledWith('chat-1', 'generation-1');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('Other chat draft');
		expect(controller.clearHistory.isOpen).toBe(false);
	});

	const binding = { agentOwnershipEpoch: 'epoch-1', transcriptViewId: 'view', sessionOrdinal: 7 };

	function createRecoveryFixture(chat = createRunningChat()) {
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);
		return { deps, controller, recovery: controller.recovery };
	}

	it('keeps the target stable across bulk changes and invalidates it on executor replacement', async () => {
		const { deps, recovery } = createRecoveryFixture(createRunningChat({ executorId: 'remote' }));
		const snapshot = new ExecutorsStore().get('local');
		if (!snapshot) throw new Error('Missing local executor fixture');
		const remote = { ...snapshot, id: 'remote', kind: 'remote' as const, instanceId: 'first' };
		const get = vi.fn<ExecutorsStore['get']>().mockReturnValue({
			...remote,
			bulk: { availability: 'connecting', lastError: null },
		});
		deps.canSubmitToExecutor.mockReturnValue(false);
		expect(recovery.target('view', { get })).toBeNull();
		expect(deps.canSubmitToExecutor).toHaveBeenCalledWith('remote');
		deps.canSubmitToExecutor.mockReturnValue(true);
		const first = recovery.target('view', { get });
		expect(first).toMatchObject({ executorId: 'remote', instanceId: 'first' });
		expect(get).toHaveBeenCalledWith('remote');
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'unknown', binding });
		await recovery.check('chat-1', 'view');
		expect(recovery.menuAction('chat-1')).toBeDefined();
		const ready = { ...remote, bulk: { availability: 'ready' as const, lastError: null } };
		get.mockReturnValue(ready);
		const connected = recovery.target('view', { get });
		expect(connected).toEqual(first);
		get.mockReturnValue({ ...ready, instanceId: 'replacement' });
		expect(recovery.target('view', { get })).not.toEqual(connected);
	});

	it('preserves confirmation across failed and matching rechecks, then cancels on a new ordinal', async () => {
		const { recovery } = createRecoveryFixture();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'missing', binding })
			.mockRejectedValueOnce(new Error('Transient failure'))
			.mockResolvedValueOnce({ availability: 'present', binding: { ...binding } })
			.mockResolvedValueOnce({
				availability: 'present',
				binding: { ...binding, sessionOrdinal: 8 },
			});
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(false);
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('withdraws manual recovery immediately on selection or owner change', async () => {
		const { deps, recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
		await recovery.check('chat-1', 'view');
		expect(recovery.menuAction('chat-1')).toBeDefined();
		deps.sessions.selectedChatId = 'chat-2';
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		deps.sessions.selectedChatId = 'chat-1';
		deps.sessions.byId['chat-1'].agentOwnershipEpoch = 'epoch-2';
		expect(recovery.menuAction('chat-1')).toBeUndefined();
	});

	it('dismisses a confirmation permanently when a queued pause interrupts eligibility', async () => {
		const { deps, recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'present', binding });
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(recovery.confirming).toBe(true);
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				pause: { kind: 'manual', id: 'pause', pausedAt: '2026-01-01T00:00:00.000Z' },
			}),
		);
		recovery.cancelIfIneligible();
		deps.conversationUi.getExecutionControl.mockReturnValue(null);
		expect(recovery.confirming).toBe(false);
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('commits confirmed recovery once and reconciles the same chat without sending the draft', async () => {
		const { deps, recovery } = createRecoveryFixture();
		const pending = deferred<AgentHandoffCommandResponse>();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		deps.composerState.inputText = 'Synthetic unsent draft';
		const images = deps.composerState.images;
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(freshSession).not.toHaveBeenCalled();
		recovery.confirm();
		recovery.confirm();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledWith({
			chatId: 'chat-1',
			clientRequestId: expect.any(String),
			binding,
		});
		const chat = { ...createServerEntry('chat-1'), agentOwnershipEpoch: 'epoch-2' };
		pending.resolve({ success: true, chatId: 'chat-1', chat });
		await vi.waitFor(() =>
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(chat),
		);
		expect(deps.sessions.byId['chat-1'].agentOwnershipEpoch).toBe('epoch-2');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		expect(deps.composerState.inputText).toBe('Synthetic unsent draft');
		expect(deps.composerState.images).toBe(images);
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('defers checks after a remount until the original recovery admission settles', async () => {
		const { controller, recovery } = createRecoveryFixture();
		const executors = new ExecutorsStore();
		const pending = deferred<AgentHandoffCommandResponse>();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'missing', binding })
			.mockResolvedValueOnce({ availability: 'present', binding });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		recovery.confirm();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		recovery.clear();
		expect(recovery.target('view', executors)).toBeNull();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		pending.reject(new Error('Synthetic interrupted recovery'));
		await vi.waitFor(() => expect(controller.isDirectAdmissionPending('chat-1')).toBe(false));
		expect(recovery.target('view', executors)).toMatchObject({
			chatId: 'chat-1',
			epoch: 'epoch-1',
		});
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledTimes(2);
		expect(recovery.menuAction('chat-1')).toBeDefined();
	});

	it('requires confirmation for manual recovery and rejects stale confirmations', async () => {
		const { recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'unknown', binding });
		await recovery.check('chat-1', 'view');
		const choose = recovery.menuAction('chat-1');
		choose?.();
		expect(recovery.confirming).toBe(true);
		recovery.cancel();
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
		choose?.();
		recovery.clear();
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('refreshes an uncertain manual recovery without retrying the mutation', async () => {
		const { deps, recovery } = createRecoveryFixture();
		const probe = deferred<NativeSessionStatus>();
		const pending = deferred<AgentHandoffCommandResponse>();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'present', binding })
			.mockReturnValueOnce(probe.promise)
			.mockResolvedValueOnce({ availability: 'unknown', binding: null });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		const stale = recovery.check('chat-1', 'view');
		recovery.confirm();
		expect(mockNativeSessionStatus.mock.calls[1][1].aborted).toBe(true);
		probe.resolve({ availability: 'missing', binding });
		await stale;
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledTimes(2);
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		pending.reject(new Error('Synthetic connection failure'));
		await vi.waitFor(() => expect(nativeSessionStatus).toHaveBeenCalledTimes(3));
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled();
		expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledOnce();
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'tries the existing session through %s when the native transcript was not found',
		async (submit) => {
			const { deps, controller, recovery } = createRecoveryFixture();
			mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			deps.composerState.inputText = 'Synthetic pending input';
			const images = deps.composerState.images;
			await recovery.check('chat-1', 'view');
			expect(recovery.menuAction('chat-1')).toBeDefined();
			expect(deps.composerState.inputText).toBe('Synthetic pending input');
			expect(deps.composerState.images).toBe(images);
			expect(await controller[submit]('chat-1')).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(mockRunChat.mock.calls[0][0]).toMatchObject({
				chatId: 'chat-1',
				command: 'Synthetic pending input',
			});
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(freshSession).not.toHaveBeenCalled();
		},
	);

	it('cancels and discards a late session result when leaving the chat', async () => {
		const { recovery } = createRecoveryFixture();
		const response = deferred<NativeSessionStatus>();
		mockNativeSessionStatus.mockReturnValueOnce(response.promise);
		const pending = recovery.check('chat-1', 'view');
		recovery.clear();
		expect(mockNativeSessionStatus.mock.calls.at(-1)?.[1].aborted).toBe(true);
		response.resolve({ availability: 'missing', binding });
		await pending;
		expect(recovery.menuAction('chat-1')).toBeUndefined();
	});

	beforeEach(() => {
		localStorage.clear();
		mockForkChat.mockReset();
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

	it('permits literal executor selections only for drafts, even when the initial model is available', () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const controller = new ConversationSessionController(deps);
		void controller.executorHandoff.ask('chat-1', 'local', '/workspace/project', {
			agentId: 'claude',
			model: 'opus',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
		expect(controller.executorHandoff.canConfirm).toBe(false);
		deps.sessions.isDraft.mockReturnValue(true);
		expect(controller.executorHandoff.canConfirm).toBe(true);
		controller.executorHandoff.cancel();
	});

	it('preserves saved remote settings while its catalog is empty and fences every submit route', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const { deps } = createDeps(
			createRunningChat({ executorId, permissionMode: 'manualBypass', thinkingMode: 'high' }),
		);
		deps.modelCatalog.getPermissionModes.mockReturnValue([]);
		deps.modelCatalog.getThinkingModes.mockReturnValue([]);
		deps.canSubmitToExecutor.mockReturnValue(false);
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		expect(deps.agentState.executorId).toBe(executorId);
		expect(deps.agentState.permissionMode).toBe('manualBypass');
		expect(deps.agentState.thinkingMode).toBe('high');
		deps.composerState.inputText = 'Synthetic remote prompt';
		expect(await controller.submitForChat('chat-1')).toBe('no-op');
		expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
		expect(deps.canSubmitToExecutor).toHaveBeenCalledWith(executorId);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'preserves source without interpreting controls while policy is unknown through %s',
		async (submit) => {
			const { deps } = createDeps();
			deps.modelCatalog.getAgent.mockReturnValue(null);
			deps.canSubmitToExecutor.mockReturnValue(false);
			const source = '/rename not-a-title  \n';
			deps.composerState.inputText = source;
			const controller = new ConversationSessionController(deps);
			expect(await controller[submit]('chat-1')).toBe('no-op');
			expect(deps.sessions.renameChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe(source);
			expect(mockRunChat).not.toHaveBeenCalled();
		},
	);

	it.each(
		(['conversation', 'literal'] as const).flatMap((executionPolicy) =>
			(['submitForChat', 'submitComposerWithSteerPreference'] as const).map((submit) => ({
				executionPolicy,
				submit,
			})),
		),
	)(
		'keeps $executionPolicy controller commands available without executor admission through $submit',
		async ({ submit, executionPolicy }) => {
			const { deps } = createDeps(
				createRunningChat({
					executorId: '22222222-2222-4222-8222-222222222222',
					isProcessing: true,
				}),
			);
			deps.canSubmitToExecutor.mockReturnValue(false);
			const metadata = deps.modelCatalog.getAgent('claude');
			if (!metadata) throw new Error('Missing fixture metadata');
			deps.modelCatalog.getAgent.mockImplementation((id) => ({ ...metadata, id, executionPolicy }));
			mockScheduleChatPrompt.mockResolvedValue({
				success: true,
				scheduledPrompt: {
					id: 'prompt-in',
					enabled: true,
					schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
					target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
					prompt: 'Synthetic follow-up',
					createdAt: '2029-01-01T00:00:00.000Z',
					updatedAt: '2029-01-01T00:00:00.000Z',
				},
				snapshot: { revision: 1, prompts: [], runLog: [] },
			});
			const controller = new ConversationSessionController(deps);
			for (const text of [
				'/rename Synthetic title',
				'/move top',
				'/tag add urgent',
				'/in 1h Synthetic follow-up',
			]) {
				deps.composerState.inputText = text;
				expect(await controller[submit]('chat-1')).toBe('accepted');
			}
			expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Synthetic title');
			expect(deps.moveChatToBoundary).toHaveBeenCalledWith('chat-1', 'top');
			expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
				chatId: 'chat-1',
				addTags: ['urgent'],
			});
			expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
				chatId: 'chat-1',
				duration: '1h',
				prompt: 'Synthetic follow-up',
				...(executionPolicy === 'literal'
					? {
							expectedSelection: {
								agentId: deps.agentState.agentId,
								agentOwnershipEpoch: deps.sessions.byId['chat-1'].agentOwnershipEpoch,
								model: deps.agentState.model,
							},
						}
					: {}),
			});
			const executionCommands = [
				'Ordinary prompt',
				'/compact',
				'/fork with a body',
				'/steer guidance',
				'/rename-agent',
			];
			if (executionPolicy === 'conversation') executionCommands.push('/fork');
			for (const text of executionCommands) {
				deps.composerState.inputText = text;
				expect(await controller[submit]('chat-1')).toBe('no-op');
				expect(deps.composerState.inputText).toBe(text);
			}
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it('captures the displayed literal mode and preserves the draft when scheduling rejects it', async () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		deps.agentState.model = 'pending-selection';
		deps.composerState.inputText = '/in 1h touch synthetic-file';
		mockScheduleChatPrompt.mockRejectedValueOnce(
			new ApiError(409, 'Execution selection changed', 'SCHEDULED_PROMPT_SELECTION_CHANGED'),
		);

		expect(await controller.submitForChat('chat-1')).toBe('rejected');
		expect(mockScheduleChatPrompt).toHaveBeenCalledWith(
			expect.objectContaining({
				expectedSelection: expect.objectContaining({ model: 'pending-selection' }),
			}),
		);
		expect(deps.composerState.inputText).toBe('/in 1h touch synthetic-file');
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('renames the current chat without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/rename Migration plan';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Migration plan');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('moves the current chat in Manual order without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/move top';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.moveChatToBoundary).toHaveBeenCalledWith('chat-1', 'top');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('updates current-chat tags without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ tags: ['existing'] }));
		deps.composerState.inputText = '/tag add existing urgent';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: 'chat-1',
			addTags: ['existing', 'urgent'],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('updates tags on an idle draft without starting an agent turn', async () => {
		const { deps } = createDeps(createRunningChat({ status: 'draft', orderGroup: null }));
		deps.composerState.inputText = '/tag add urgent';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: 'chat-1',
			addTags: ['urgent'],
		});
		expect(mockStartChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('does not accept a tag mutation while a draft start is in flight', async () => {
		const { deps } = createDeps(createRunningChat({ status: 'draft', orderGroup: null }));
		deps.sessions.startupByChatId = { 'chat-1': createDraftStartup() };
		const request = deferred<Awaited<ReturnType<typeof startChat>>>();
		mockStartChat.mockReturnValueOnce(request.promise);
		const controller = new ConversationSessionController(deps);
		const pending = controller.submitForChat('chat-1', 'Synthetic initial prompt');
		deps.composerState.inputText = '/tag add urgent';

		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');

		expect(deps.sessions.applyChatTagDelta).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(mockStartChat).toHaveBeenCalledOnce();
		request.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
		await pending;
	});

	it('rejects rename commands without a title, on drafts, or with attachments', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/rename';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			'Enter a title after /rename.',
		);

		deps.sessions.byId['chat-1'].status = 'draft';
		deps.composerState.inputText = '/rename Draft title';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			'Start this chat before renaming it.',
		);

		deps.sessions.byId['chat-1'].status = 'running';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			'Rename commands are text-only. Remove the attachments and try again.',
		);
		expect(deps.sessions.renameChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('creates a one-off scheduled prompt for /in without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/in 2h30m Continue the migration';
		mockScheduleChatPrompt.mockResolvedValue({
			success: true,
			scheduledPrompt: {
				id: 'prompt-in',
				enabled: true,
				schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
				target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
				prompt: 'Continue the migration',
				createdAt: '2029-01-01T00:00:00.000Z',
				updatedAt: '2029-01-01T00:00:00.000Z',
			},
			snapshot: { revision: 1, prompts: [], runLog: [] },
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
			chatId: 'chat-1',
			duration: '2h30m',
			prompt: 'Continue the migration',
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenCalledWith(
			'info',
			expect.stringContaining('Prompt scheduled for'),
		);
		expect(deps.scrollToBottom).toHaveBeenCalled();
	});

	it('rejects invalid /in input, draft chats, and attachments without an API call', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/in 2m10s Continue';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			expect.stringContaining('Seconds and milliseconds'),
		);

		deps.composerState.inputText = '/in 1m /compact';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			expect.stringContaining('slash command'),
		);

		deps.sessions.byId['chat-1'].status = 'draft';
		deps.composerState.inputText = '/in 1m Continue';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			expect.stringContaining('Start this chat'),
		);

		deps.sessions.byId['chat-1'].status = 'running';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			expect.stringContaining('text-only'),
		);
		expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('marks an unread chat read immediately when selected', () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.readReceiptOutbox.enqueue).toHaveBeenCalledWith(
			'chat-1',
			'2026-03-27T08:00:00.000Z',
		);
		expect(deps.sessions.patchLastReadAt).toHaveBeenCalledWith(
			'chat-1',
			'2026-03-27T08:00:00.000Z',
		);
	});

	it('retries an initial route selection after its chat record hydrates', () => {
		const { deps } = createDeps();
		const chat = deps.sessions.byId['chat-1'];
		deps.sessions.byId = {};
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitchIfChanged('chat-1');
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();

		deps.sessions.byId['chat-1'] = chat;
		controller.handleChatSwitchIfChanged('chat-1');

		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
		});
	});

	it('persists the latest composer text before restoring the next chat draft', () => {
		const { deps } = createDeps();
		deps.sessions.byId['chat-2'] = createRunningChat({ id: 'chat-2' });
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitchIfChanged('chat-1');
		deps.composerState.inputText = 'unfinished thought';
		controller.handleChatSwitchIfChanged('chat-2');

		expect(deps.composerState.saveDraft).toHaveBeenCalledWith('chat-1');
		expect(deps.composerState.saveDraft.mock.invocationCallOrder[0]).toBeLessThan(
			deps.composerState.restoreDraft.mock.invocationCallOrder.at(-1) ?? Number.MAX_SAFE_INTEGER,
		);
	});

	it.each([true, false])(
		'follows external ownership without reversing handoff (effect flushed: %s)',
		async (flushEffect) => {
			const { deps } = createDeps(createRunningChat({ executorId: 'local', model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			deps.chatState.activateChat.mockClear();
			deps.composerState.restoreDraft.mockClear();
			deps.composerState.inputText = 'Continue after the external executor move';
			const changed = {
				...deps.sessions.selectedChat,
				executorId: '22222222-2222-4222-8222-222222222222',
				projectPath: '/worker/project',
				agentOwnershipEpoch: 'epoch-2',
			};
			deps.sessions.byId['chat-1'] = changed;
			deps.sessions.selectedChat = changed;
			if (flushEffect) controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.composerState.inputText).toBe('Continue after the external executor move');
			expect(deps.chatState.activateChat).not.toHaveBeenCalled();
			expect(deps.composerState.restoreDraft).not.toHaveBeenCalled();
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(deps.agentState.executorId).toBe(changed.executorId);
			expect(deps.agentState.projectPath).toBe(changed.projectPath);
		},
	);

	it('uses the durable remote catalog for slash commands even before activation', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const { deps } = createDeps(createRunningChat({ executorId, model: 'sonnet' }));
		const localCatalog = { ...deps.modelCatalog, supportsSteering: vi.fn(() => false) };
		const remoteCatalog = { ...deps.modelCatalog, supportsSteering: vi.fn(() => true) };
		const controller = new ConversationSessionController({
			...deps,
			get modelCatalog() {
				return deps.agentState.executorId === 'local' ? localCatalog : remoteCatalog;
			},
			modelCatalogForExecutor: (id) => (id === 'local' ? localCatalog : remoteCatalog),
		});
		mockSteerChat.mockResolvedValue({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});

		expect(await controller.submitForChat('chat-1', '/steer Before activation')).toBe('accepted');
		controller.handleChatSwitchIfChanged('chat-1');
		await flushPromises();
		expect(await controller.submitForChat('chat-1', '/steer After activation')).toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledTimes(2);
		expect(localCatalog.supportsSteering).not.toHaveBeenCalled();
		expect(remoteCatalog.supportsSteering).toHaveBeenCalledTimes(2);
	});

	it('keeps the updated same-executor folder when changing agent', async () => {
		const { deps } = createDeps(
			createRunningChat({ projectPath: '/workspace/old', model: 'sonnet' }),
		);
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		await flushPromises();
		const changed = { ...deps.sessions.selectedChat, projectPath: '/workspace/new' };
		deps.sessions.selectedChat = changed;
		deps.sessions.byId['chat-1'] = changed;
		mockHandoffChat.mockImplementationOnce(async (input) => ({
			success: true,
			chatId: input.chatId,
			chat: {
				...createServerEntry(input.chatId),
				...input.handoff.target,
				projectPath: changed.projectPath,
				agentOwnershipEpoch: 'epoch-target',
			},
		}));
		controller.handleChatSwitchIfChanged('chat-1');
		controller.handleModelSelectionChange({
			executorId: 'local',
			agentId: 'codex',
			modelValue: 'gpt-5.5',
		});
		await flushPromises();
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				projectPath: changed.projectPath,
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			},
		});

		expect(await controller.submitForChat('chat-1', 'Use the new agent here')).toBe('accepted');
		expect(mockHandoffChat.mock.calls[0][0].handoff.target).not.toHaveProperty('projectPath');
		expect(deps.agentState.projectPath).toBe('/workspace/new');
	});

	it.each(['stay', 'chat switch', 'deselection', 'reload'])(
		'preserves committed agent choices after leaving the chat: %s',
		async (leave) => {
			const { deps } = createDeps(
				createRunningChat({ projectPath: '/workspace/old', model: 'sonnet' }),
			);
			let controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			controller.handleModelSelectionChange({
				executorId: 'local',
				agentId: 'codex',
				modelValue: 'gpt-5.5',
			});
			await flushPromises();
			const changed = { ...deps.sessions.selectedChat, projectPath: '/workspace/new' };
			deps.sessions.selectedChat = changed;
			deps.sessions.byId['chat-1'] = changed;
			if (leave === 'reload') {
				controller = new ConversationSessionController(deps);
				controller.handleChatSwitchIfChanged('chat-1');
				await flushPromises();
			} else if (leave !== 'stay') {
				const other = createRunningChat({ id: 'chat-2', model: 'sonnet' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitchIfChanged(leave === 'deselection' ? null : other.id);
				deps.sessions.selectedChatId = 'chat-1';
				deps.sessions.selectedChat = changed;
				controller.handleChatSwitchIfChanged('chat-1');
			}
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: {
					...createServerEntry('chat-1'),
					agentId: 'codex',
					model: 'gpt-5.5',
					projectPath: changed.projectPath,
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
			});
			expect(await controller.submitForChat('chat-1', 'Use the new agent here')).toBe('accepted');
			expect(mockRunChat.mock.calls[0][0].handoff).toBeUndefined();
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(deps.agentState.agentId).toBe('codex');
			expect(deps.agentState.projectPath).toBe('/workspace/new');
		},
	);

	it.each([false, true])(
		'drops an implicit location after an external executor move (restored: %s)',
		async (restore) => {
			const { deps } = createDeps(
				createRunningChat({ executorId: 'local', projectPath: '/workspace/old', model: 'sonnet' }),
			);
			let controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			controller.handleModelSelectionChange({
				executorId: 'local',
				agentId: 'codex',
				modelValue: 'gpt-5.5',
			});
			await flushPromises();
			const changed = {
				...deps.sessions.selectedChat,
				executorId: '22222222-2222-4222-8222-222222222222',
				projectPath: '/worker/project',
				agentOwnershipEpoch: 'epoch-2',
				agentId: 'claude',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
			};
			deps.sessions.selectedChat = changed;
			deps.sessions.byId['chat-1'] = changed;
			if (restore) {
				controller = new ConversationSessionController(deps);
				controller.handleChatSwitchIfChanged('chat-1');
				await flushPromises();
			}
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			expect(await controller.submitForChat('chat-1', 'Continue on the moved chat')).toBe(
				'accepted',
			);
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(deps.agentState).toMatchObject({
				agentId: 'claude',
				executorId: changed.executorId,
				projectPath: changed.projectPath,
			});
		},
	);

	it('does not enqueue a read receipt when the chat is already fully read', () => {
		const chat = createRunningChat({
			lastReadAt: '2026-03-27T08:00:00.000Z',
			isUnread: false,
		});
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
		expect(deps.sessions.patchLastReadAt).not.toHaveBeenCalled();
	});

	it('does not mirror selected processing into lifecycle on switch', () => {
		const chat = createRunningChat({ isProcessing: true });
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.lifecycle.markTurnRunning).not.toHaveBeenCalled();
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
	});

	it('does not enqueue a second read receipt after chat load when the optimistic mark already applied', async () => {
		const chat = createRunningChat({
			lastReadAt: '2026-03-27T08:00:00.000Z',
			isUnread: false,
		});
		const { deps } = createDeps(chat);
		deps.ws.waitForConnection = vi.fn().mockResolvedValue(undefined);
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const controller = new ConversationSessionController(deps);

		await controller.loadChat('chat-1');

		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
		expect(deps.sessions.patchLastReadAt).not.toHaveBeenCalled();
	});

	it('retries a panel through its shared snapshot loader without using the selected projection', async () => {
		const { deps } = createDeps();
		deps.sessions.selectedChatId = 'chat-2';
		const panelTranscript = new ActiveTranscriptState();
		panelTranscript.activateChat('chat-1');
		const panelLoad = vi.spyOn(panelTranscript, 'loadMessages').mockResolvedValue([]);
		const loadPanelSnapshot = vi.fn(async (options: ChatLoadMessagesOptions) => {
			await panelTranscript.loadMessages('chat-1', options);
			return true;
		});
		const markValidated = vi.spyOn(panelTranscript.transcriptCache, 'markValidated');
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const controller = new ConversationSessionController(deps);

		await controller.loadPanelChat('chat-1', panelTranscript, loadPanelSnapshot);

		expect(loadPanelSnapshot).toHaveBeenCalledWith({
			minimumLimit: 0,
			purpose: 'activation',
		});
		expect(panelLoad).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
		});
		expect(markValidated).not.toHaveBeenCalled();
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
	});

	it('does not validate an incomplete snapshot when its last panel is hidden during refresh', async () => {
		const { deps } = createDeps();
		const cache = new ChatTranscriptCache({ limit: 100 });
		const lifecycle = new ConversationLifecycleState();
		lifecycle.setCurrentChatId('chat-1');
		const registry = new ConversationPanelRegistry({
			cache,
			overlays: new ConversationTranscriptOverlayStore(),
			lifecycle: { forChat: () => lifecycle, remove: () => {} },
			getSelectedChatId: () => 'chat-1',
			getComposerAnchorSurfaceId: () => 'chat-view:window-left',
		});
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});
		const controller = new ConversationSessionController({ ...deps, chatState: selected });
		const page = (lastOrdinal: number): CompleteChatHistoryResponse => ({
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			historyState: { kind: 'complete' },
			messages: Array.from({ length: lastOrdinal }, (_, index) => ({
				ordinal: index + 1,
				message: new AssistantMessage(
					'2026-01-01T00:00:00.000Z',
					`Synthetic response ${index + 1}`,
				),
			})),
			lastOrdinal,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: lastOrdinal,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		const snapshot = deferred<CompleteChatHistoryResponse>();
		const refresh = deferred<CompleteChatHistoryResponse>();
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValue(page(3))
			.mockReturnValueOnce(snapshot.promise)
			.mockReturnValueOnce(refresh.promise);
		const panel = {
			chatId: 'chat-1',
			surfaceId: 'chat-view:window-left',
			presentation: 'window-left',
			windowId: 'window-left',
			snapshotAdmission: 'admitted',
		} satisfies ConversationPanelDescriptor;
		registry.reconcile([panel]);
		const markValidated = vi.spyOn(cache, 'markValidated');
		const load = controller.loadChat('chat-1', { restoreBottom: false });
		try {
			expect(
				selected.applyMessages('chat-1', 'generation-1', page(3).messages.slice(-1), 3, 3),
			).toBe('gap-detected');
			snapshot.resolve(page(2));
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			registry.reconcile([]);
			refresh.resolve(page(3));
			await load;
			expect(markValidated).not.toHaveBeenCalled();
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ lastOrdinal: 2, stale: true });
			registry.reconcile([panel]);
			await registry.loadChatSnapshot('chat-1');
			expect(getChatMessages).toHaveBeenCalledTimes(3);
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ lastOrdinal: 3, stale: false });
		} finally {
			snapshot.resolve(page(2));
			refresh.resolve(page(3));
			await load;
			markValidated.mockRestore();
			registry.destroy();
			cache.flush();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('restores a selected chat live permission capability with its initial snapshot', async () => {
		const permission = transientPermission('permission-live', 'run-live', 28);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([permission], 1), [{ ordinal: 28, message: permission.message }]),
		);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.loadMessages = vi.fn(async () => {
			deps.chatState.chatMessages = [permission.message];
			return [permission.message];
		});
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		await controller.loadChat('chat-1');

		expect(deps.chatState.chatMessages).toEqual([permission.message]);
		expect(mockGetChatSnapshot).toHaveBeenCalledWith('chat-1', 1);
		expect(conversationUi.pendingPermissionRequests).toMatchObject([
			{
				permissionOccurrenceId: 'permission-live',
				chatId: 'chat-1',
				control: {
					serverInstanceId: 'server-instance-test',
					chatId: 'chat-1',
					runId: 'run-live',
					permissionOccurrenceId: 'permission-live',
				},
				transcript: { transcriptViewId: 'generation-1', afterOrdinal: 28 },
			},
		]);
	});

	it('validates a selected snapshot against the shared cursor after its load target changes', async () => {
		const permission = transientPermission('permission-panel', 'run-panel', 28);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([permission], 1), [{ ordinal: 28, message: permission.message }]),
		);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.getCursorForChat.mockReturnValue({
			transcriptViewId: 'fallback-generation',
			lastOrdinal: 0,
		});
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([permission.message]);
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		await controller.loadChat('chat-1');

		expect(deps.chatState.transcriptCache.readAppliedCursor).toHaveBeenCalledWith('chat-1');
		expect(conversationUi.pendingPermissionRequests).toMatchObject([
			{
				permissionOccurrenceId: 'permission-panel',
				chatId: 'chat-1',
				transcript: { transcriptViewId: 'generation-1', afterOrdinal: 28 },
			},
		]);
	});

	it('does not let a delayed initial snapshot overwrite a newer live transient mutation', async () => {
		const initialPermission = transientPermission('permission-initial', 'run-live', 28);
		const newerPermission = transientPermission('permission-newer', 'run-live', 29);
		const delayedSnapshot = deferred<ChatSnapshotResponse>();
		mockGetChatSnapshot.mockReturnValue(delayedSnapshot.promise);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		expect(
			conversationUi.setTransientFeedFromSnapshot(transientFeed([initialPermission], 1)),
		).toMatchObject({ kind: 'applied' });
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([initialPermission.message]);
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		const load = controller.loadChat('chat-1');
		await flushPromises();
		const mutation: ChatTransientFeedMutation = {
			serverInstanceId: 'server-instance-test',
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			transientRevision: 2,
			mutation: { kind: 'upsert', row: newerPermission },
		};
		expect(conversationUi.applyTransientFeedMutation(mutation)).toMatchObject({ kind: 'applied' });
		delayedSnapshot.resolve(
			chatSnapshot(transientFeed([initialPermission], 1), [
				{ ordinal: 28, message: initialPermission.message },
			]),
		);
		await load;

		expect(conversationUi.getTransientFeed('chat-1')).toMatchObject({
			transientRevision: 2,
			rows: [
				{ permissionOccurrenceId: 'permission-initial' },
				{ permissionOccurrenceId: 'permission-newer' },
			],
		});
		expect(
			conversationUi.pendingPermissionRequests.map((request) => request.permissionOccurrenceId),
		).toEqual(['permission-initial', 'permission-newer']);

		const replacedViewPermission = transientPermission(
			'permission-replaced-view',
			'run-replaced',
			28,
			'generation-replaced',
		);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([replacedViewPermission], 1, 'generation-replaced'), [
				{ ordinal: 28, message: replacedViewPermission.message },
			]),
		);
		await controller.loadChat('chat-1');

		expect(conversationUi.getTransientFeed('chat-1')).toMatchObject({
			transcriptViewId: 'generation-1',
			transientRevision: 2,
			rows: [
				{ permissionOccurrenceId: 'permission-initial' },
				{ permissionOccurrenceId: 'permission-newer' },
			],
		});
		expect(mockGetChatSnapshot).toHaveBeenNthCalledWith(1, 'chat-1', 1);
		expect(mockGetChatSnapshot).toHaveBeenNthCalledWith(2, 'chat-1', 1);
		expect(mockGetChatSnapshot).toHaveBeenCalledTimes(2);
	});

	it('keeps catch-up permissions when an old activation returns before replacement history', async () => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(20);
		const { chatId, cache, registry, selected, output } = mountedTranscriptFixture();
		const ui = new ConversationUiState();
		ui.activateTransientFeed(chatId);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController({
			...deps,
			chatState: selected,
			conversationUi: ui,
		});
		const addMessageConsumer = vi.fn<(consumer: WsMessageConsumer) => () => void>(() => vi.fn());
		const host = render(ReconnectCoordinatorTestHost, {
			options: {
				ws: { isConnected: false, sendRequest: vi.fn(), addMessageConsumer },
				panels: registry,
				conversationUi: ui,
				sessions: {
					selectedChatId: chatId,
					refreshAfterReconnect: vi.fn(async () => undefined),
					confirmController: vi.fn(),
				},
				getBackgroundCursors: () => [],
				markBackgroundStale() {},
			},
		});
		const old = chatSnapshot(transientFeed([transientPermission('permission-old', 'run', 1)], 1), [
			output(1),
		]);
		const current = chatSnapshot(
			transientFeed(
				[transientPermission('permission-current', 'run', 1, 'generation-current')],
				1,
				'generation-current',
			),
			[output(1)],
		);
		const page = (transcriptViewId: string): CompleteChatHistoryResponse => ({
			chatId,
			transcriptViewId,
			historyState: { kind: 'complete' },
			messages: [output(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		const activation = deferred<ChatSnapshotResponse>();
		const history = deferred<CompleteChatHistoryResponse>();
		mockGetChatSnapshot.mockReturnValueOnce(activation.promise).mockResolvedValue(current);
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValueOnce(page('generation-1'))
			.mockReturnValueOnce(history.promise);
		let load: Promise<void> | undefined;
		try {
			await vi.waitFor(() => expect(addMessageConsumer).toHaveBeenCalledOnce());
			const consume = addMessageConsumer.mock.calls[0]![0];
			ui.setExecutionControlFromRefresh(chatId, { ...emptyControl(), serverInstanceId: 'retired' });
			expect(
				consume(
					{ type: 'chat-execution-control-updated', chatId, control: emptyControl() },
					{ connectionStartedAt: 10 },
				),
			).toBe(true);
			ui.setExecutionControlFromRefresh(chatId, emptyControl());
			ui.setTransientFeedFromSnapshot(old.transientFeed);
			load = controller.loadChat(chatId, { restoreBottom: false });
			await vi.waitFor(() =>
				expect(registry.panel('chat-view:window-left')!.transcript.isLoadingMessages).toBe(false),
			);
			expect(mockGetChatSnapshot).toHaveBeenCalledOnce();
			clock.mockReturnValue(30);
			consume(
				{
					type: 'ws-pong',
					clientRequestId: 'probe',
					sentAt: 30,
					serverTime: '2026-01-01T00:00:00.000Z',
					serverInstanceId: 'server-instance-test',
					processing: { outcome: 'snapshot', chats: [] },
				},
				{ requestStartedAt: 30 },
			);
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			expect(ui.getTransientFeed(chatId)).toEqual(current.transientFeed);
			expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe('generation-1');
			activation.resolve(old);
			await load;
			expect(ui.pendingPermissionRequests.map((request) => request.permissionOccurrenceId)).toEqual(
				['permission-current'],
			);
			history.resolve(page('generation-current'));
			await vi.waitFor(() =>
				expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe('generation-current'),
			);
			expect(ui.getTransientFeed(chatId)).toEqual(current.transientFeed);
		} finally {
			activation.resolve(old);
			history.resolve(page('generation-current'));
			await load;
			host.unmount();
			registry.destroy();
			cache.flush();
			clock.mockRestore();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('rejects activation permissions after replacement cleared an absent feed', async () => {
		const { chatId, cache, registry, selected, output } = mountedTranscriptFixture();
		const ui = new ConversationUiState();
		ui.activateTransientFeed(chatId);
		ui.setExecutionControlFromRefresh(chatId, emptyControl());
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController({
			...deps,
			chatState: selected,
			conversationUi: ui,
		});
		const activation = deferred<ChatSnapshotResponse>();
		const history = deferred<CompleteChatHistoryResponse>();
		const old = chatSnapshot(transientFeed([transientPermission('permission-old', 'run', 1)], 1), [
			output(1),
		]);
		const page = (transcriptViewId: string): CompleteChatHistoryResponse => ({
			chatId,
			transcriptViewId,
			historyState: { kind: 'complete' },
			messages: [output(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		mockGetChatSnapshot.mockReturnValue(activation.promise);
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValueOnce(page('generation-1'))
			.mockReturnValueOnce(history.promise);
		const load = controller.loadChat(chatId, { restoreBottom: false });
		let replacement: Promise<boolean> | undefined;
		try {
			await vi.waitFor(() =>
				expect(registry.panel('chat-view:window-left')!.transcript.isLoadingMessages).toBe(false),
			);
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-1',
				stale: false,
			});
			expect(ui.getTransientFeed(chatId)).toBeNull();
			ui.removeTransientFeed(chatId);
			registry.handleViewReplacement(chatId);
			replacement = registry.loadChatSnapshot(chatId);
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-1',
				stale: true,
			});
			activation.resolve(old);
			await load;
			expect(ui.pendingPermissionRequests).toEqual([]);
			expect(ui.getTransientFeed(chatId)).toBeNull();
			history.resolve(page('generation-current'));
			expect(await replacement).toBe(true);
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-current',
				stale: false,
			});
			expect(ui.pendingPermissionRequests).toEqual([]);
		} finally {
			activation.resolve(old);
			history.resolve(page('generation-current'));
			await load;
			await replacement;
			registry.destroy();
			cache.flush();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('does not restore the bottom after the user navigates during transcript revalidation', async () => {
		const snapshot = deferred<ChatMessage[]>();
		const { deps } = createDeps();
		deps.chatState.loadMessages = vi.fn(() => snapshot.promise);
		const frames = captureAnimationFrames();
		try {
			const controller = new ConversationSessionController(deps);
			const load = controller.loadChat('chat-1');
			deps.chatState.isUserScrolledUp = true;

			snapshot.resolve([]);
			await load;
			for (const callback of frames.callbacks) callback(0);

			expect(deps.scrollToBottom).not.toHaveBeenCalled();
		} finally {
			frames.restore();
		}
	});

	it('restores the bottom after transcript loading when the viewport remains pinned', async () => {
		const { deps } = createDeps();
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const frames = captureAnimationFrames();
		try {
			const controller = new ConversationSessionController(deps);

			await controller.loadChat('chat-1');
			for (const callback of frames.callbacks) callback(0);

			expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		} finally {
			frames.restore();
		}
	});

	it('validates restored transcripts with a matching message limit on chat switch', () => {
		const { deps } = createDeps();
		deps.chatState.activateChat = vi.fn(() => {
			deps.chatState.chatMessages = Array.from(
				{ length: 75 },
				(_, index) => new AssistantMessage('2026-05-14T00:00:00.000Z', `cached ${index}`),
			);
			return { count: 75, stale: false };
		});
		deps.chatState.loadMessages = vi.fn(() => new Promise<never>(() => {}));
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 75,
			purpose: 'activation',
		});
	});

	it('preserves a mounted panel viewport while updating selected-chat runtime state', () => {
		const { deps } = createDeps();
		deps.chatState.hasMountedPresentation.mockReturnValue(true);
		deps.chatState.chatMessages = [
			new AssistantMessage('2026-05-14T00:00:00.000Z', 'mounted transcript'),
		];
		deps.chatState.loadMessages = vi.fn(() => new Promise<never>(() => {}));
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.activateChat).toHaveBeenCalledWith('chat-1');
		expect(deps.setInitialBottomRestorePending).not.toHaveBeenCalled();
		expect(deps.setIsViewportPinnedToBottom).not.toHaveBeenCalled();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
		});
		expect(deps.composerState.restoreDraft).toHaveBeenCalledWith('chat-1');
	});

	it('marks initial bottom restoration before restoring a running chat transcript', () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith('chat-1');
		expect(deps.setInitialBottomRestorePending.mock.invocationCallOrder[0]).toBeLessThan(
			deps.chatState.activateChat.mock.invocationCallOrder[0],
		);
	});

	it('does not mark initial bottom restoration for a draft chat', () => {
		const chat = createRunningChat({ status: 'draft' });
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith(null);
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();
	});

	it('clears transient state without discarding the selected chat draft when project data is absent', () => {
		const chat = createRunningChat({ projectPath: undefined });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'stale draft';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.activateChat).toHaveBeenCalledWith(null);
		expect(deps.composerState.inputText).toBe('stale draft');
		expect(deps.composerState.images).toHaveLength(1);
		expect(deps.composerState.clearImages).not.toHaveBeenCalled();
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.lifecycle.setCurrentChatId).toHaveBeenCalledWith(null);
		expect(deps.conversationUi.activateTransientFeed).toHaveBeenCalledWith(null);
		expect(deps.setIsViewportPinnedToBottom).toHaveBeenCalledWith(true);
		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith(null);
		expect(mockGetChatExecutionControl).not.toHaveBeenCalled();
		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
	});

	it('applies the paused queue snapshot returned by Stop', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const control: ChatExecutionControlState = {
			serverInstanceId: 'server-instance-test',
			queue: {
				entries: [
					{
						id: 'entry-1',
						content: 'queued',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-07-17T00:00:00.000Z',
						updatedAt: '2026-07-17T00:00:00.000Z',
					},
				],
				steeringEntryId: null,
				recentlyDispatched: [],
				reorderRevision: 0,
				pause: {
					id: 'pause-1',
					kind: 'manual' as const,
					pausedAt: '2026-07-17T00:00:00.000Z',
				},
			},
			version: 2,
			updatedAt: '2026-07-17T00:00:00.000Z',
		};
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'interrupt-requested',
			control,
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			control,
		);
		expect(deps.lifecycle.beginStopping).toHaveBeenCalledWith('chat-1', expect.any(String));
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
	});

	it('uses the distinct interrupt command without invoking Stop', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockInterruptAndSendChat.mockResolvedValue({
			success: true,
			commandType: 'agent-interrupt-and-send',
			clientRequestId: 'req-interrupt',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'interrupt-requested',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleInterruptAndSendForChat('chat-1');

		expect(mockInterruptAndSendChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				agentId: 'claude',
			}),
		);
		expect(mockStopChat).not.toHaveBeenCalled();
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
	});

	it.each(['stop', 'interrupt'] as const)(
		'captures the %s response fence before dispatch',
		async (command) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const receiver = {
				setExecutionControlFromLiveUpdate: vi.fn(),
				setExecutionControlFromRefresh: vi.fn(),
				setTransientFeedFromSnapshot: vi.fn(() => ({ kind: 'stale' as const })),
			} satisfies ExecutionResponseReceiver;
			const capture = vi
				.spyOn(deps.conversationUi, 'captureExecutionResponse')
				.mockReturnValue(receiver);
			const stopReply = deferred<Awaited<ReturnType<typeof stopChat>>>();
			const interruptReply = deferred<Awaited<ReturnType<typeof interruptAndSendChat>>>();
			mockStopChat.mockImplementationOnce(() => {
				expect(capture).toHaveBeenCalledOnce();
				return stopReply.promise;
			});
			mockInterruptAndSendChat.mockImplementationOnce(() => {
				expect(capture).toHaveBeenCalledOnce();
				return interruptReply.promise;
			});
			const controller = new ConversationSessionController(deps);
			const stopping =
				command === 'stop'
					? controller.handleAbortForChat('chat-1')
					: controller.handleInterruptAndSendForChat('chat-1');
			expect(capture).toHaveBeenCalledOnce();
			expect(receiver.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
			const response = {
				success: true as const,
				clientRequestId: 'request',
				status: 'accepted' as const,
				acceptedAt: '2026-07-17T00:00:00.000Z',
				outcome: 'already-idle' as const,
				control: emptyControl(),
			};
			deps.requestProcessingSnapshot.mockImplementationOnce(async () => {
				expect(receiver.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
					'chat-1',
					response.control,
				);
			});
			if (command === 'stop') stopReply.resolve({ ...response, commandType: 'agent-stop' });
			else interruptReply.resolve({ ...response, commandType: 'agent-interrupt-and-send' });
			await stopping;
			expect(capture).toHaveBeenCalledOnce();
			expect(receiver.setExecutionControlFromLiveUpdate).toHaveBeenCalledExactlyOnceWith(
				'chat-1',
				response.control,
			);
			expect(deps.conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
			expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		},
	);

	it('treats an already-idle Stop as satisfied and requests reconciliation', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-false',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('keeps a satisfied Stop successful when its immediate reconciliation fails', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-idle',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		deps.requestProcessingSnapshot.mockRejectedValue(new Error('probe unavailable'));
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('does not issue a second Stop while the first request owns noninterruptible Stopping', async () => {
		const result = deferred<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const lifecycle = new ConversationLifecycleState();
		lifecycle.beginTurn('chat-1');
		Object.defineProperty(deps, 'lifecycle', { value: lifecycle });
		deps.lifecycleForChat.mockReturnValue(lifecycle);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const first = controller.handleAbort();
		await controller.handleAbort();

		expect(mockStopChat).toHaveBeenCalledOnce();
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		await first;
	});

	it('treats an already-idle Interrupt and Send as satisfied', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockInterruptAndSendChat.mockResolvedValue({
			success: true,
			commandType: 'agent-interrupt-and-send',
			clientRequestId: 'req-interrupt-false',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleInterruptAndSendForChat('chat-1');

		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('restores the request-scoped status when abort transport fails', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockRejectedValueOnce(new Error('network failed'));
		const controller = new ConversationSessionController(deps);

		controller.handleAbort();
		await flushPromises();

		expect(deps.lifecycle.beginStopping).toHaveBeenCalledWith('chat-1', expect.any(String));
		expect(deps.lifecycle.restoreStopping).toHaveBeenCalledWith(
			'chat-1',
			expect.any(String),
			expect.any(Object),
		);
		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: network failed',
			}),
		]);
	});

	it('restores status and reports an explicit provider stop failure', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.lifecycle.restoreStopping).toHaveBeenCalledOnce();
		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: Stop request failed. The chat is still running.',
			}),
		]);
	});

	it('does not let a failed Stop restore over a newer processing phase', async () => {
		const result = deferred<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const lifecycle = new ConversationLifecycleState();
		lifecycle.beginTurn('chat-1');
		Object.defineProperty(deps, 'lifecycle', { value: lifecycle });
		deps.lifecycleForChat.mockReturnValue(lifecycle);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const stop = controller.handleAbort();
		lifecycle.applyProcessingPhase('chat-1', 'running');
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		await stop;

		expect(lifecycle.turnStatus).toBe('running');
		expect(lifecycle.loadingStatus).toMatchObject({
			text: 'Processing',
			can_interrupt: true,
		});
	});

	it('does not let a delayed failed Stop mutate the newly selected chat', async () => {
		const result = deferred<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const targetLifecycle = new ConversationLifecycleState();
		const selectedLifecycle = new ConversationLifecycleState();
		targetLifecycle.beginTurn('chat-1');
		selectedLifecycle.beginTurn('chat-2');
		deps.lifecycleForChat.mockImplementation((chatId: string) =>
			chatId === 'chat-1' ? targetLifecycle : selectedLifecycle,
		);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const stop = controller.handleAbort();
		deps.sessions.selectedChatId = 'chat-2';
		deps.chatState.activeChatId = 'chat-2';
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		await stop;

		expect(selectedLifecycle.currentChatId).toBe('chat-2');
		expect(selectedLifecycle.turnStatus).toBe('running');
		expect(selectedLifecycle.loadingStatus).toMatchObject({
			text: 'Processing',
			can_interrupt: true,
		});
		expect(deps.chatState.localNotices).toEqual([]);
		expect(deps.chatState.localNoticesByChatId['chat-1']).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: Stop request failed. The chat is still running.',
			}),
		]);
	});

	it('submits /fork with a message as a fork-run request and clears the status notice on settle', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		deps.ws.sendMessage = vi.fn(() => true);
		mockForkRunChat.mockResolvedValue({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'req-1',
			chatId: '456',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-03-27T08:00:00.000Z',
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'123',
			'progress',
			'Forking chat...',
		);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
		expect(deps.chatState.localNotices).toEqual([]);
		expect(deps.chatState.isUserScrolledUp).toBe(false);
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('123');

		expect(deps.ws.sendMessage).not.toHaveBeenCalled();
		expect(mockForkRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				sourceChatId: '123',
				command: 'continue from here',
				expectedSource: expect.objectContaining({
					permissionMode: 'default',
					model: 'sonnet',
					transcriptViewId: 'generation-1',
				}),
				chatId: expect.stringMatching(/^\d+$/),
				clientRequestId: expect.any(String),
				clientMessageId: expect.any(String),
			}),
		);
	});

	it.each(['conversation', 'literal'] as const)(
		'submits bare /fork through the fork API for %s input without sending fork-run',
		async (executionPolicy) => {
			const chat = createRunningChat({ id: '123' });
			const { deps } = createDeps(chat);
			const metadata = deps.modelCatalog.getAgent(chat.agentId);
			if (!metadata) throw new Error('Missing fixture metadata');
			deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy });
			deps.canSubmitToExecutor.mockReturnValue(executionPolicy !== 'literal');
			deps.composerState.inputText = '/fork';
			deps.ws.sendMessage = vi.fn(() => true);
			mockForkChat.mockResolvedValue({
				success: true,
				chat: createServerEntry('456'),
			});
			const controller = new ConversationSessionController(deps);

			await controller.submitForChat('123');

			expect(deps.ws.sendMessage).not.toHaveBeenCalled();
			expect(mockForkChat).toHaveBeenCalledWith({
				sourceChatId: '123',
				chatId: expect.stringMatching(/^\d+$/),
				clientRequestId: expect.any(String),
			});
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'123',
				'progress',
				'Forking chat...',
			);
			expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
			expect(deps.chatState.localNotices).toEqual([]);
			expect(deps.sessions.upsertServerChat).toHaveBeenCalledWith(createServerEntry('456'));
			expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('456', '123');
			expect(deps.navigation.navigateToChat).not.toHaveBeenCalled();
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
		},
	);

	it('rejects bare literal fork attachments without creating a fork or losing the draft', async () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		deps.composerState.inputText = '/fork';
		deps.composerState.images = [new File(['synthetic'], 'note.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);
		expect(await controller.submitForChat('chat-1')).toBe('rejected');
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('/fork');
		expect(deps.composerState.images).toHaveLength(1);
	});

	it('keeps the fork failure notice while clearing the progress notice', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		mockForkRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Chat is running', 'CHAT_RUNNING', undefined, true),
		);
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to fork chat: Chat is running',
			}),
		]);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
	});

	it('rejects /fork when agent does not support fork', async () => {
		const chat = createRunningChat({ id: '123', agentId: 'opencode' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		deps.modelCatalog.supportsFork = vi.fn(() => false);
		mockRunChat.mockResolvedValue({
			success: true,
			commandType: 'run',
			clientRequestId: 'req-1',
			turnId: 'turn-1',
			chatId: '123',
			status: 'accepted',
			acceptedAt: '2026-03-27T08:00:00.000Z',
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				command: '/fork continue from here',
			}),
		);
	});

	it('rejects /fork while processing', async () => {
		const chat = createRunningChat({ id: '123', isProcessing: true });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toHaveLength(1);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Cannot fork while chat is processing',
		});
	});

	it('submits in-chat fork actions with the clicked message ordinal', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.chatState.entries = [
			{
				ordinal: 9,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Fork here'),
			},
		];
		mockForkChat.mockResolvedValue({
			success: true,
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.forkChat('123', 9);

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: '123',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 9,
			transcriptViewId: 'generation-1',
			clientRequestId: expect.any(String),
		});
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('456', '123');
	});

	it('submits in-chat fork actions from the clicked panel transcript', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.chatState.entries = [
			{
				ordinal: 9,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Selected panel'),
			},
		];
		const panelTranscript = new ActiveTranscriptState();
		panelTranscript.activeChatId = '123';
		panelTranscript.transcriptViewId = 'generation-panel';
		panelTranscript.lastOrdinal = 4;
		panelTranscript.entries = [
			{
				ordinal: 4,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Clicked panel'),
			},
		];
		mockForkChat.mockResolvedValue({
			success: true,
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.forkChat('123', 4, panelTranscript);

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: '123',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 4,
			transcriptViewId: 'generation-panel',
			clientRequestId: expect.any(String),
		});
	});

	it('keeps an optimistic user message until the committed ledger echo arrives', async () => {
		const accepted = deferred<{
			success: true;
			commandType: string;
			clientRequestId: string;
			chatId: string;
			turnId: string;
			status: 'accepted';
			acceptedAt: string;
		}>();
		mockRunChat.mockReturnValueOnce(accepted.promise);
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'hello over REST';
		const controller = new ConversationSessionController(deps);

		const submit = controller.submitForChat('chat-1');
		await Promise.resolve();

		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		const optimistic = deps.chatState.optimisticUserInputs[0];
		expect(optimistic.content).toBe('hello over REST');
		expect(optimistic.clientMessageId).toEqual(expect.any(String));
		expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				clientRequestId: expect.any(String),
				clientMessageId: optimistic.clientMessageId,
				chatId: 'chat-1',
				command: 'hello over REST',
			}),
		);
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();

		accepted.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: mockRunChat.mock.calls[0][0].clientRequestId,
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		await expect(submit).resolves.toBe('accepted');

		expect(deps.chatState.optimisticUserInputs).toEqual([{ ...optimistic, delivery: 'delivered' }]);
		expect(deps.lifecycle.beginTurn).toHaveBeenCalledWith('chat-1');
	});

	it('blocks a second direct submission until the first admission can enter queue mode', async () => {
		const firstRequest = deferred<Awaited<ReturnType<typeof runChat>>>();
		const processingSnapshot = deferred<unknown>();
		const processingSnapshotRequested = deferred<void>();
		mockRunChat.mockReturnValueOnce(firstRequest.promise);
		const { deps } = createDeps();
		deps.requestProcessingSnapshot.mockImplementationOnce(() => {
			processingSnapshotRequested.resolve(undefined);
			return processingSnapshot.promise;
		});
		deps.composerState.inputText = 'first message';
		const controller = new ConversationSessionController(deps);

		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);

		deps.composerState.inputText = 'second message';
		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		expect(mockRunChat).toHaveBeenCalledTimes(1);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('second message');

		firstRequest.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-first',
			chatId: 'chat-1',
			turnId: 'turn-first',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		await processingSnapshotRequested.promise;
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('admission');

		processingSnapshot.resolve({ outcome: 'snapshot', chats: [] });
		await expect(firstSubmission).resolves.toBe('accepted');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);

		deps.sessions.byId['chat-1'].isProcessing = true;
		deps.sessions.byId['chat-1'].processingPhase = 'running';
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-second',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:01.000Z',
			entryId: 'entry-second',
			control: emptyControl(),
		});

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledTimes(1);
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', content: 'second message' }),
		);
	});

	it('claims direct admission before a pending control refresh settles', async () => {
		const controlRefresh = deferred<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		mockGetChatExecutionControl.mockReturnValueOnce(controlRefresh.promise);
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-first',
			chatId: 'chat-1',
			turnId: 'turn-first',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 2;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitch('chat-1');
		deps.composerState.inputText = 'first message';
		deps.composerState.contentRevision = 1;

		const firstSubmission = controller.submitForChat('chat-1');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
		expect(deps.composerState.inputText).toBe('');
		deps.composerState.inputText = 'second message';
		deps.composerState.contentRevision += 1;

		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		controlRefresh.resolve({
			success: true,
			chatId: 'chat-1',
			control: emptyControl(),
		});
		await expect(firstSubmission).resolves.toBe('accepted');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', command: 'first message' }),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
		expect(deps.composerState.inputText).toBe('second message');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
	});

	it('waits programmatic submissions for direct admission instead of dropping them', async () => {
		const firstRequest = deferred<Awaited<ReturnType<typeof runChat>>>();
		mockRunChat.mockReturnValueOnce(firstRequest.promise);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-review',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:01.000Z',
			entryId: 'entry-review',
			control: emptyControl(),
		});
		const { deps } = createDeps();
		deps.composerState.inputText = 'first message';
		deps.requestProcessingSnapshot.mockImplementationOnce(async () => {
			deps.sessions.byId['chat-1'].isProcessing = true;
			deps.sessions.byId['chat-1'].processingPhase = 'running';
			return { outcome: 'snapshot', chats: [] };
		});
		const controller = new ConversationSessionController(deps);

		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		const reviewSubmission = controller.submitForChat('chat-1', 'review this pull request');
		let reviewSettled = false;
		void reviewSubmission.then(() => {
			reviewSettled = true;
		});
		await flushPromises();

		expect(reviewSettled).toBe(false);
		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();

		firstRequest.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-first',
			chatId: 'chat-1',
			turnId: 'turn-first',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		await expect(firstSubmission).resolves.toBe('accepted');
		await expect(reviewSubmission).resolves.toBe('accepted');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', content: 'review this pull request' }),
		);
	});

	it('uses persisted integration settings rather than resending composer overrides', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.agentState.agentSettings = {
			ownerId: 'claude',
			schemaVersion: 1,
			values: { thinkingMode: 'on' },
		};
		deps.composerState.inputText = 'hello over REST';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				command: 'hello over REST',
			}),
		);
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('agentSettings');
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('model');
	});

	it('retains the loaded endpoint when catalog lookup is incomplete after restart', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.agentId = 'direct-openai-compatible';
		deps.agentState.model = 'integration-echo';
		deps.agentState.apiProviderId = 'provider-1';
		deps.agentState.modelEndpointId = 'endpoint-1';
		deps.agentState.modelProtocol = 'openai-compatible';
		deps.composerState.inputText = 'continue recovered chat';

		const controller = new ConversationSessionController(deps);
		expect(await controller.submitForChat('chat-1')).toBe('no-op');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('continue recovered chat');
		expect(deps.agentState.apiProviderId).toBe('provider-1');
		deps.modelCatalog.getModelForSelection.mockReturnValue({
			value: 'integration-echo',
			label: 'Synthetic',
			apiProviderId: 'provider-1',
		});
		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('apiProviderId');
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('modelEndpointId');
		expect(deps.agentState.modelEndpointId).toBe('endpoint-1');
	});

	it('keeps native draft routing authoritative over active endpoint state', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			agentId: 'codex',
			model: 'gpt-5.6-sol',
			apiProviderId: 'stale-projection-provider',
			modelEndpointId: 'stale-projection-endpoint',
			modelProtocol: 'anthropic-messages',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: { reasoningEffort: 'high' } },
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.agentState.agentId = 'direct-anthropic-compatible';
		deps.agentState.model = 'claude-sonnet-4-5';
		deps.agentState.apiProviderId = 'anthropic-provider';
		deps.agentState.modelEndpointId = 'anthropic-messages-endpoint';
		deps.agentState.modelProtocol = 'anthropic-messages';
		deps.agentState.agentSettings = {
			ownerId: 'direct-anthropic-compatible',
			schemaVersion: 1,
			values: { thinkingMode: 'auto' },
		};
		deps.sessions.startupByChatId = {
			'draft-1': createDraftStartup({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				thinkingMode: 'high',
				agentSettings: {
					ownerId: 'codex',
					schemaVersion: 1,
					values: { reasoningEffort: 'high' },
				},
				firstMessage: 'start from draft',
				tags: ['draft'],
				chatScriptPermissions: { mode: 'custom', rules: { read_chat: 'deny' } },
			}),
		};
		deps.composerState.inputText = 'start from draft';
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('draft-1');

		expect(mockStartChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'draft-1',
				agentId: 'codex',
				projectPath: '/workspace/project',
				model: 'gpt-5.6-sol',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				permissionMode: 'default',
				thinkingMode: 'high',
				command: 'start from draft',
				tags: ['draft'],
				chatScriptPermissions: { mode: 'custom', rules: { read_chat: 'deny' } },
				agentSettings: expect.objectContaining({
					ownerId: 'codex',
					values: { reasoningEffort: 'high' },
				}),
			}),
		);
		const startPayload = mockStartChat.mock.calls[0][0];
		expect(startPayload).not.toHaveProperty('options');
		expect(startPayload.images).toBeUndefined();
	});

	it('keeps app-looking literal automatic startup text as provider input', async () => {
		const chat = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(chat);
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const source = '/in 1h synthetic startup text  \n';
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup({ firstMessage: source }) };
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-start',
			chatId: 'draft-1',
			turnId: 'turn-start',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('draft-1');
		await vi.waitFor(() =>
			expect(mockStartChat).toHaveBeenCalledWith(expect.objectContaining({ command: source })),
		);
		expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
	});

	it.each(['attachment-read', 'start-request'])(
		'does not recover or redispatch its own pending automatic start during %s',
		async (phase) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const draft = createRunningChat({ id: 'draft-1', status: 'draft', executorId });
			const { deps } = createDeps(draft);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({
					executorId,
					firstMessage: 'Synthetic initial prompt',
					initialImages: [attachment],
				}),
			};
			deps.sessions.applyStartEntry.mockImplementation(() => {
				deps.sessions.byId[draft.id] = createRunningChat({
					id: draft.id,
					executorId,
					isProcessing: true,
				});
				deps.sessions.selectedChat = deps.sessions.byId[draft.id];
				deps.sessions.startupByChatId = {};
			});
			const request = deferred<Awaited<ReturnType<typeof startChat>>>();
			const requested = deferred<void>();
			mockStartChat.mockImplementationOnce(() => {
				requested.resolve();
				return request.promise;
			});
			const reading = deferred<FileReader>();
			const readAsDataURL = FileReader.prototype.readAsDataURL;
			const read = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (
				this: FileReader,
			) {
				reading.resolve(this);
			});
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			try {
				controller.handleChatSwitchIfChanged(draft.id);
				const reader = await reading.promise;
				if (phase === 'start-request') {
					readAsDataURL.call(reader, attachment);
					await requested.promise;
				}
				expect(controller.isDirectAdmissionPending(draft.id)).toBe(true);
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitchIfChanged(other.id);
				deps.canSubmitToExecutor.mockReturnValue(false);
				deps.sessions.selectedChatId = draft.id;
				deps.sessions.selectedChat = draft;
				controller.handleChatSwitchIfChanged(draft.id);
				await flushPromises();

				expect(composer.draftSnapshot(draft.id)).toMatchObject({ text: '', attachments: [] });
				expect(deps.sessions.patchDraftStartup).toHaveBeenCalledExactlyOnceWith(draft.id, {
					firstMessage: '',
					initialImages: [],
				});
				expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
				expect(controller.isDirectAdmissionPending(draft.id)).toBe(true);
				deps.canSubmitToExecutor.mockReturnValue(true);
				if (phase === 'attachment-read') readAsDataURL.call(reader, attachment);
				await requested.promise;
				request.resolve({
					success: true,
					commandType: 'chat-start',
					clientRequestId: 'req-1',
					chatId: draft.id,
					turnId: 'turn-1',
					status: 'accepted',
					acceptedAt: '2026-05-14T00:00:00.000Z',
					chat: createServerEntry(draft.id),
				});
				await vi.waitFor(() => expect(controller.isDirectAdmissionPending(draft.id)).toBe(false));
				expect(deps.sessions.applyStartEntry).toHaveBeenCalledOnce();
				expect(composer.draftSnapshot(draft.id)).toMatchObject({ text: '', attachments: [] });
				expect(mockStartChat).toHaveBeenCalledOnce();
				expect(mockRunChat).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			} finally {
				read.mockRestore();
				drafts.destroy();
			}
		},
	);

	it.each(['selected', 'background', 'edited', 'other-submission'])(
		'keeps a blocked automatic start in its %s composer without redispatch',
		async (scenario) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(
				createRunningChat({ id: 'draft-1', status: 'draft', executorId }),
			);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({
					executorId,
					firstMessage: 'Synthetic initial prompt',
					initialImages: [attachment],
				}),
			};
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			const otherRequest = deferred<Awaited<ReturnType<typeof runChat>>>();
			let otherSubmission: Promise<unknown> | undefined;
			if (scenario === 'other-submission') {
				deps.sessions.byId['other-chat'] = createRunningChat({
					id: 'other-chat',
					isProcessing: false,
				});
				mockRunChat.mockReturnValueOnce(otherRequest.promise);
				otherSubmission = controller.submitForChat('other-chat', 'Unrelated submission');
			}
			controller.handleChatSwitch('draft-1');
			deps.canSubmitToExecutor.mockImplementation((id) => id !== executorId);
			if (scenario === 'background') {
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitch(other.id);
				composer.inputText = 'Unrelated draft';
			} else if (scenario === 'edited') {
				composer.inputText = 'Concurrent edit';
				composer.images = [attachment];
			}
			await flushPromises();

			const expectedText =
				scenario === 'edited'
					? 'Synthetic initial prompt\n\nConcurrent edit'
					: 'Synthetic initial prompt';
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(composer.draftSnapshot('draft-1')).toMatchObject({
				text: expectedText,
				attachments: [attachment],
			});
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledWith('draft-1', {
				firstMessage: '',
				initialImages: [],
			});
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'draft-1',
				'error',
				expect.stringContaining('initial prompt is kept in the composer'),
			);
			if (scenario === 'background') expect(composer.inputText).toBe('Unrelated draft');

			if (otherSubmission) {
				expect(controller.isDirectAdmissionPending('other-chat')).toBe(true);
				otherRequest.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
				await otherSubmission;
			}
			deps.canSubmitToExecutor.mockReturnValue(true);
			deps.sessions.selectedChatId = 'draft-1';
			deps.sessions.selectedChat = deps.sessions.byId['draft-1']!;
			controller.handleChatSwitch('draft-1');
			await flushPromises();
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(composer.inputText).toBe(expectedText);
			mockStartChat.mockResolvedValueOnce({
				success: true,
				commandType: 'chat-start',
				clientRequestId: 'req-1',
				chatId: 'draft-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: createServerEntry('draft-1'),
			});
			await expect(controller.submitForChat('draft-1')).resolves.toBe('accepted');
			expect(mockStartChat).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({
					chatId: 'draft-1',
					executorId,
					command: expectedText,
					images: [expect.objectContaining({ name: 'context.txt' })],
				}),
			);
			expect(composer.inputText).toBe('');
			drafts.destroy();
		},
	);

	it.each([
		'/rename Synthetic title',
		'/move top',
		'/tag add urgent',
		'/in 1h Synthetic follow-up',
	])(
		'recovers a blocked automatic start beginning with %s without retrying it',
		async (firstMessage) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(
				createRunningChat({ id: 'draft-1', status: 'draft', executorId }),
			);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({ executorId, firstMessage, initialImages: [attachment] }),
			};
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			controller.handleChatSwitch('draft-1');
			deps.canSubmitToExecutor.mockReturnValue(false);
			await flushPromises();
			expect(composer.draftSnapshot('draft-1')).toMatchObject({
				text: firstMessage,
				attachments: [attachment],
			});
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledExactlyOnceWith('draft-1', {
				firstMessage: '',
				initialImages: [],
			});
			controller.handleChatSwitch(null);
			controller.handleChatSwitch('draft-1');
			await flushPromises();
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledTimes(1);
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(deps.sessions.renameChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'draft-1',
				'error',
				expect.stringContaining('initial prompt is kept in the composer'),
			);
			drafts.destroy();
		},
	);

	it.each([
		'attachment-selected',
		'attachment-background',
		'rejection-selected',
		'rejection-background',
		'rejection-retained-selected',
		'rejection-retained-background',
		'unknown-selected',
		'unknown-background',
	])('recovers only definitive automatic-start failures: %s', async (scenario) => {
		const draft = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(draft);
		const drafts = new ChatDraftStore();
		const composer = new ComposerState(drafts, {
			get activeChatId() {
				return deps.sessions.selectedChatId;
			},
		});
		const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
		const newerAttachment = new File(['New attachment'], 'new.txt', { type: 'text/plain' });
		deps.sessions.startupByChatId = {
			[draft.id]: createDraftStartup({
				firstMessage: 'Initial prompt',
				initialImages: [attachment],
			}),
		};
		const request = deferred<Awaited<ReturnType<typeof startChat>>>();
		mockStartChat.mockImplementation(() => request.promise);
		const reading = deferred<FileReader>();
		const originalRead = FileReader.prototype.readAsDataURL;
		const read = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (
			this: FileReader,
		) {
			reading.resolve(this);
		});
		const controller = new ConversationSessionController({ ...deps, composerState: composer });
		try {
			controller.handleChatSwitch(draft.id);
			const reader = await reading.promise;
			const newerText = scenario.includes('retained')
				? 'Initial prompt with more detail'
				: 'Newer edit';
			composer.inputText = newerText;
			composer.images = [attachment, newerAttachment];
			const background = scenario.endsWith('background');
			if (background) {
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitch(other.id);
				composer.inputText = 'Unrelated input';
			}
			if (scenario.startsWith('attachment')) reader.dispatchEvent(new ProgressEvent('error'));
			else {
				originalRead.call(reader, attachment);
				await vi.waitFor(() => expect(mockStartChat).toHaveBeenCalledOnce());
				request.reject(
					scenario.startsWith('unknown')
						? new TypeError('Synthetic connection loss')
						: new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'),
				);
			}
			const unknown = scenario.startsWith('unknown');
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());
			await flushPromises();
			expect(controller.isDirectAdmissionPending(draft.id)).toBe(false);
			expect(composer.draftSnapshot(draft.id)).toMatchObject({
				text: unknown || scenario.includes('retained') ? newerText : 'Initial prompt\n\nNewer edit',
				attachments: [attachment, newerAttachment],
			});
			expect(deps.sessions.startupByChatId).toMatchObject({
				[draft.id]: { firstMessage: '', initialImages: [] },
			});
			if (background) expect(composer.inputText).toBe('Unrelated input');
			const attempts = mockStartChat.mock.calls.length;
			deps.sessions.selectedChatId = draft.id;
			deps.sessions.selectedChat = draft;
			controller.handleChatSwitch(draft.id);
			await flushPromises();
			expect(mockStartChat).toHaveBeenCalledTimes(attempts);
		} finally {
			read.mockRestore();
			drafts.destroy();
		}
	});

	it('leaves latent startup text and attachments intact when a programmatic submission is unavailable', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const { deps } = createDeps(createRunningChat({ id: 'draft-1', status: 'draft', executorId }));
		const drafts = new ChatDraftStore();
		const composer = new ComposerState(drafts, {
			get activeChatId() {
				return deps.sessions.selectedChatId;
			},
		});
		const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
		const startup = createDraftStartup({
			executorId,
			firstMessage: 'Synthetic initial prompt',
			initialImages: [attachment],
		});
		deps.sessions.startupByChatId = { 'draft-1': startup };
		const controller = new ConversationSessionController({ ...deps, composerState: composer });
		deps.canSubmitToExecutor.mockReturnValue(false);
		const draftBefore = composer.draftSnapshot('draft-1');

		await expect(
			controller.submitForChat('draft-1', 'Synthetic programmatic prompt'),
		).resolves.toBe('no-op');

		expect(deps.sessions.startupByChatId).toEqual({ 'draft-1': startup });
		expect(deps.sessions.patchDraftStartup).not.toHaveBeenCalled();
		expect(composer.draftSnapshot('draft-1')).toEqual(draftBefore);
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(mockStartChat).not.toHaveBeenCalled();
		drafts.destroy();
	});

	it('keeps queued draft startup isolated from a re-entrant active-chat switch', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			agentId: 'codex',
			model: 'gpt-5.6-sol',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		});
		const anthropicChat = createRunningChat({
			id: 'anthropic-1',
			agentId: 'direct-anthropic-compatible',
			model: 'claude-sonnet-4-5',
			apiProviderId: 'anthropic-provider',
			modelEndpointId: 'anthropic-messages-endpoint',
			modelProtocol: 'anthropic-messages',
			agentSettings: {
				ownerId: 'direct-anthropic-compatible',
				schemaVersion: 1,
				values: {},
			},
		});
		const { deps } = createDeps(draft);
		deps.sessions.byId[anthropicChat.id] = anthropicChat;
		deps.sessions.startupByChatId = {
			'draft-1': createDraftStartup({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				thinkingMode: 'high',
				agentSettings: {
					ownerId: 'codex',
					schemaVersion: 1,
					values: { reasoningEffort: 'high' },
				},
				firstMessage: 'auto-start command',
			}),
		};
		deps.agentState.setModelSelection.mockImplementation((selection) => {
			deps.agentState.model = selection.model;
			deps.agentState.apiProviderId = selection.apiProviderId;
			deps.agentState.modelEndpointId = selection.modelEndpointId;
			deps.agentState.modelProtocol = selection.modelProtocol;
		});
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('draft-1');
		deps.sessions.selectedChatId = anthropicChat.id;
		deps.sessions.selectedChat = anthropicChat;
		controller.handleChatSwitch(anthropicChat.id);

		expect(deps.agentState.modelEndpointId).toBe('anthropic-messages-endpoint');
		await vi.waitFor(() => expect(mockStartChat).toHaveBeenCalledOnce());
		expect(mockStartChat).toHaveBeenCalledWith(
			expect.objectContaining({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				thinkingMode: 'high',
				agentSettings: expect.objectContaining({
					ownerId: 'codex',
					values: { reasoningEffort: 'high' },
				}),
				command: 'auto-start command',
			}),
		);
	});

	it('rejects a draft whose authoritative startup settings are missing', async () => {
		const draft = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(draft);
		deps.composerState.inputText = 'preserve this draft';

		const outcome = await new ConversationSessionController(deps).submitForChat('draft-1');

		expect(outcome).toBe('rejected');
		expect(mockStartChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('preserve this draft');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.startupCoordinator.beginLocalStartup).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'draft-1',
			'error',
			'Failed to start chat: This draft is missing its startup settings. Create a new chat and try again.',
		);
	});

	it('keeps a failed draft submission visible and retryable', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			model: 'opus',
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
		deps.composerState.inputText = 'retry this request';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockStartChat.mockRejectedValueOnce(
			new ApiError(400, 'startup unavailable', 'VALIDATION_FAILED'),
		);

		const controller = new ConversationSessionController(deps);
		await expect(controller.submitForChat('draft-1')).resolves.toBe('rejected');

		expect(deps.sessions.byId['draft-1'].status).toBe('draft');
		expect(controller.isDirectAdmissionPending('draft-1')).toBe(false);
		expect(deps.composerState.inputText).toBe('retry this request');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'draft-1',
			'error',
			expect.stringContaining('startup unavailable'),
		);
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])(
		'refreshes a draft path on %s after an unavailable rejection',
		async (executorId) => {
			const draft = createRunningChat({
				id: 'draft-1',
				executorId,
				status: 'draft',
				projectPath: '/workspace/draft-project',
			});
			const { deps } = createDeps(draft);
			deps.sessions.isDraft = vi.fn(() => true);
			deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
			deps.composerState.inputText = 'start this project';
			mockStartChat.mockRejectedValueOnce(
				new ApiError(409, 'Project folder unavailable', 'PROJECT_UNAVAILABLE'),
			);

			await expect(new ConversationSessionController(deps).submitForChat('draft-1')).resolves.toBe(
				'rejected',
			);

			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'path',
				executorId,
				projectPath: '/workspace/draft-project',
			});
		},
	);

	it('marks draft startup as submitting before attachment reads complete', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			model: 'opus',
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
		deps.composerState.inputText = 'start from draft';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		deps.composerState.contentRevision = 1;
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 2;
			return deps.composerState.contentRevision;
		});
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});

		class ControlledFileReader {
			result: string | null = null;
			error: DOMException | null = null;
			onload: (() => void) | null = null;
			onerror: (() => void) | null = null;
			onabort: (() => void) | null = null;

			readAsDataURL(file: Blob): void {
				this.result = `data:${file.type};base64,aGVsbG8=`;
				readers.push(this);
			}
		}
		const readers: ControlledFileReader[] = [];
		const originalFileReader = globalThis.FileReader;
		vi.stubGlobal('FileReader', ControlledFileReader);
		const controller = new ConversationSessionController(deps);

		try {
			const firstSubmit = controller.submitForChat('draft-1');

			expect(readers).toHaveLength(1);
			expect(controller.isDirectAdmissionPending('draft-1')).toBe(true);
			expect(deps.composerState.inputText).toBe('');
			deps.composerState.inputText = 'next message';
			deps.composerState.contentRevision += 1;

			await controller.submitForChat('draft-1');

			expect(readers).toHaveLength(1);
			readers[0].onload?.();
			await firstSubmit;

			expect(mockStartChat).toHaveBeenCalledTimes(1);
			expect(controller.isDirectAdmissionPending('draft-1')).toBe(false);
			expect(mockStartChat).toHaveBeenCalledWith(
				expect.objectContaining({
					images: [
						{
							data: 'data:text/plain;base64,aGVsbG8=',
							name: 'hello.txt',
							mimeType: 'text/plain',
						},
					],
				}),
			);
			expect(mockStartChat.mock.calls[0][0]).not.toHaveProperty('options');
			expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
			expect(deps.composerState.inputText).toBe('next message');
		} finally {
			vi.stubGlobal('FileReader', originalFileReader);
		}
	});

	it.each(['submit', 'steer', 'bypass', 'approve-edits'])(
		'preserves inputs when an unassigned provider blocks %s',
		async (route) => {
			const { deps } = createDeps(
				createRunningChat({ apiProviderId: 'profile_one', modelEndpointId: 'profile_one_openai' }),
			);
			deps.agentState.apiProviderId = 'profile_one';
			deps.agentState.modelEndpointId = 'profile_one_openai';
			deps.composerState.inputText = 'Keep this input';
			const request: PendingPermissionRequest = {
				permissionOccurrenceId: 'plan-exit-1',
				requestedTool: new ExitPlanModeToolUseMessage('', 'plan-1', 'Synthetic plan'),
			};
			deps.conversationUi.pendingPermissionRequests = [request];
			const controller = new ConversationSessionController(deps);
			if (route === 'submit') expect(await controller.submitForChat('chat-1')).toBe('no-op');
			else if (route === 'steer')
				expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
			else
				controller.handleExitPlanModeForChat(
					'chat-1',
					request.permissionOccurrenceId,
					route,
					'Synthetic plan',
				);
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Keep this input');
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([request]);
			expect(deps.conversationUi.finishPlanModeForChat).not.toHaveBeenCalled();
		},
	);

	it.each(['bypass', 'approve-edits'])(
		'retains %s plan approval until the durable executor admits input',
		async (choice) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(createRunningChat({ executorId, permissionMode: 'plan' }));
			const request: PendingPermissionRequest = {
				permissionOccurrenceId: 'plan-exit-1',
				requestedTool: new ExitPlanModeToolUseMessage('', 'plan-1', 'Synthetic plan'),
			};
			deps.conversationUi.pendingPermissionRequests = [request];
			deps.conversationUi.previousPermissionMode = 'default';
			deps.agentState.permissionMode = 'plan';
			deps.agentState.executorId = 'local';
			deps.canSubmitToExecutor.mockImplementation((id) => id === 'local');
			const controller = new ConversationSessionController(deps);

			controller.handleExitPlanModeForChat(
				'chat-1',
				request.permissionOccurrenceId,
				choice,
				'Synthetic plan',
			);
			await flushPromises();

			expect(deps.canSubmitToExecutor).toHaveBeenCalledWith(executorId);
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([request]);
			expect(deps.conversationUi.previousPermissionMode).toBe('default');
			expect(deps.conversationUi.finishPlanModeForChat).not.toHaveBeenCalled();
			expect(deps.agentState.permissionMode).toBe('plan');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining('Executor or model catalog is unavailable'),
			);

			deps.canSubmitToExecutor.mockReturnValue(true);
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			controller.handleExitPlanModeForChat(
				'chat-1',
				request.permissionOccurrenceId,
				choice,
				'Synthetic plan',
			);
			await flushPromises();
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([]);
			expect(deps.conversationUi.finishPlanModeForChat).toHaveBeenCalledWith('chat-1');
		},
	);

	it('resumes approved plans with the target chat settings', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps(
			createRunningChat({
				model: 'configured-model',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				agentSettings: {
					ownerId: 'claude',
					schemaVersion: 1,
					values: { thinkingMode: 'off' },
				},
			}),
		);
		deps.agentState.model = 'opus';
		deps.agentState.agentSettings = {
			ownerId: 'claude',
			schemaVersion: 1,
			values: { thinkingMode: 'auto' },
		};
		vi.mocked(deps.modelCatalog.selectionFor).mockReturnValue({
			model: 'resolved-model',
			apiProviderId: 'provider-1',
			modelEndpointId: 'endpoint-default',
			modelProtocol: 'openai-compatible',
		});
		const controller = new ConversationSessionController(deps);

		controller.handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);
		await flushPromises();

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				permissionMode: 'bypassPermissions',
				model: 'resolved-model',
				apiProviderId: 'provider-1',
				modelEndpointId: 'endpoint-default',
				modelProtocol: 'openai-compatible',
				agentSettings: expect.objectContaining({ values: { thinkingMode: 'off' } }),
				expectedAgentId: 'claude',
				expectedAgentOwnershipEpoch: 'epoch-1',
			}),
		);
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('permissionConfirmation');
		expect(deps.lifecycleForChat).toHaveBeenCalledWith('chat-1');
		expect(deps.lifecycle.beginTurn).toHaveBeenCalledWith('chat-1');
	});

	it.each(['selected', 'background'] as const)(
		'refreshes the chat list after a stale plan approval on a %s chat without retrying',
		async (visibility) => {
			const { deps } = createDeps(createRunningChat());
			if (visibility === 'background') {
				const other = createRunningChat({ id: 'chat-2' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
			}
			deps.composerState.inputText = 'Unsent draft';
			mockRunChat.mockRejectedValueOnce(
				new ApiError(409, 'Ownership changed', 'STALE_CHAT_OWNERSHIP'),
			);
			const controller = new ConversationSessionController(deps);

			controller.handleExitPlanModeForChat(
				'chat-1',
				'plan-exit-1',
				'bypass',
				'Use the approved design.',
			);

			await vi.waitFor(() =>
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				),
			);
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(deps.composerState.inputText).toBe('Unsent draft');
			expect(deps.agentState.permissionMode).toBe(
				visibility === 'selected' ? 'bypassPermissions' : 'default',
			);
		},
	);

	it('leaves the chat list alone when a plan approval fails for another reason', async () => {
		const { deps } = createDeps(createRunningChat());
		mockRunChat.mockRejectedValueOnce(new ApiError(400, 'Unsupported', 'VALIDATION_FAILED'));

		new ConversationSessionController(deps).handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);

		await vi.waitFor(() =>
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.any(String),
			),
		);
		expect(deps.sessions.quietRefreshChats).not.toHaveBeenCalled();
	});

	it.each(['HTTP', 'WebSocket'])(
		'clears permission waiting when %s settles first',
		async (first) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const chatId = 'chat-1';
			const conversationUi = new ConversationUiState();
			const lifecycle = new ConversationLifecycleState();
			lifecycle.beginTurn(chatId);
			const base = { text: 'Processing', tokens: 42, can_interrupt: true };
			lifecycle.setLoadingStatus(base);
			const status = () =>
				composerLoadingStatus(chatId, lifecycle, conversationUi.pendingPermissionsFor(chatId));
			const deliver = (message: ChatMessage) =>
				handlePermissionLifecycleFromBatch(
					{ chatId, messages: [message] },
					{ conversationUi, markTurnRunning: (id) => lifecycle.markTurnRunning(id) },
				);
			const controller = new ConversationSessionController({
				...deps,
				conversationUi,
				lifecycle,
				lifecycleForChat: () => lifecycle,
			});
			const expectResumed = () => {
				expect(conversationUi.pendingPermissionsFor(chatId)).toEqual([]);
				expect(status()).toMatchObject(base);
				expect(lifecycle.turnStatus).toBe('running');
			};
			const row = transientPermission('permission-1', 'run-1', 1);
			deliver(row.message);
			expect(status()).toMatchObject(base);
			conversationUi.setTransientFeedFromSnapshot(transientFeed([row], 1));
			expect(status()).toMatchObject({ ...base, text: chat_loading_waiting_for_permission() });

			const response = deferred<CommandAcceptedResponse>();
			mockSendPermissionDecision.mockReturnValueOnce(response.promise);
			controller.handlePermissionDecisionForChat(chatId, row.permissionOccurrenceId, {
				allow: true,
			});
			expect(mockSendPermissionDecision).toHaveBeenCalledOnce();
			const resolved = new PermissionResolvedMessage(
				row.message.timestamp,
				row.permissionOccurrenceId,
				true,
			);
			if (first === 'WebSocket') {
				deliver(resolved);
				expectResumed();
			}
			response.resolve(permissionDecisionAccepted('decision-1'));
			await flushPromises();
			expectResumed();
			if (first === 'HTTP') {
				deliver(resolved);
				expectResumed();
			}
		},
	);

	it('routes reused permission ids to their exact controls and removes only completed occurrences', async () => {
		const firstResponse = deferred<CommandAcceptedResponse>();
		const secondResponse = deferred<CommandAcceptedResponse>();
		const firstControl = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'incarnation-1',
		} satisfies ChatTransientControlAction;
		const secondControl = {
			...firstControl,
			permissionOccurrenceId: 'incarnation-2',
		} satisfies ChatTransientControlAction;
		const { deps } = createDeps();
		deps.conversationUi.pendingPermissionRequests = [
			{
				permissionOccurrenceId: 'incarnation-1',
				requestedTool: new BashToolUseMessage('', 'tool-1', 'printf first'),
				control: firstControl,
			},
			{
				permissionOccurrenceId: 'incarnation-2',
				requestedTool: new BashToolUseMessage('', 'tool-2', 'printf second'),
				control: secondControl,
			},
		];
		mockSendPermissionDecision.mockImplementation(({ control }) => {
			if (control === firstControl) return firstResponse.promise;
			if (control === secondControl) return secondResponse.promise;
			throw new Error('Unexpected permission control');
		});
		const controller = new ConversationSessionController(deps);

		controller.handlePermissionDecisionForChat('chat-1', 'incarnation-1', { allow: true });
		controller.handlePermissionDecisionForChat('chat-1', 'incarnation-2', { allow: false });

		expect(mockSendPermissionDecision).toHaveBeenNthCalledWith(
			1,
			expect.objectContaining({
				permissionOccurrenceId: 'incarnation-1',
				control: firstControl,
				allow: true,
			}),
		);
		expect(mockSendPermissionDecision).toHaveBeenNthCalledWith(
			2,
			expect.objectContaining({
				permissionOccurrenceId: 'incarnation-2',
				control: secondControl,
				allow: false,
			}),
		);
		expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(2);

		secondResponse.resolve(permissionDecisionAccepted('decision-2'));
		await flushPromises();
		expect(
			deps.conversationUi.pendingPermissionRequests.map(
				(request) => request.permissionOccurrenceId,
			),
		).toEqual(['incarnation-1']);

		firstResponse.resolve(permissionDecisionAccepted('decision-1'));
		await flushPromises();
		expect(deps.conversationUi.pendingPermissionRequests).toEqual([]);
	});

	it('does not recreate permission state when a decision settles after chat deletion', async () => {
		const response = deferred<CommandAcceptedResponse>();
		const control = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'permission-1',
		} satisfies ChatTransientControlAction;
		const { deps } = createDeps();
		deps.conversationUi.pendingPermissionRequests = [
			{
				permissionOccurrenceId: 'permission-1',
				requestedTool: new BashToolUseMessage('', 'tool-1', 'printf hello'),
				control,
			},
		];
		mockSendPermissionDecision.mockReturnValue(response.promise);
		const controller = new ConversationSessionController(deps);

		controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
		delete deps.sessions.byId['chat-1'];
		response.resolve(permissionDecisionAccepted('decision-1'));
		await flushPromises();

		expect(deps.conversationUi.updatePendingPermissionsForChat).not.toHaveBeenCalled();
		expect(deps.lifecycleForChat).not.toHaveBeenCalled();
	});

	describe('permission answer delivery', () => {
		const control = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'permission-1',
		} satisfies ChatTransientControlAction;

		function pendingPermissionController() {
			const { deps } = createDeps();
			deps.conversationUi.pendingPermissionRequests = [
				{
					permissionOccurrenceId: 'permission-1',
					requestedTool: new BashToolUseMessage('', 'tool-1', 'printf hello'),
					control,
				},
			];
			return { deps, controller: new ConversationSessionController(deps) };
		}

		it('shares one in-flight decision across duplicate question controls', async () => {
			const response = deferred<CommandAcceptedResponse>();
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockReturnValue(response.promise);

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: false });
			controller.handleExitPlanModeForChat('chat-1', 'permission-1', 'deny', 'Synthetic plan');

			expect(mockSendPermissionDecision).toHaveBeenCalledOnce();
			expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(1);
			response.resolve(permissionDecisionAccepted('decision-1'));
			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));
		});

		it('admits a different permission occurrence while the first answer is pending', async () => {
			const firstResponse = deferred<CommandAcceptedResponse>();
			const secondResponse = deferred<CommandAcceptedResponse>();
			const { deps, controller } = pendingPermissionController();
			deps.conversationUi.pendingPermissionRequests.push({
				permissionOccurrenceId: 'permission-2',
				requestedTool: new BashToolUseMessage('', 'tool-2', 'printf second'),
				control: { ...control, permissionOccurrenceId: 'permission-2' },
			});
			mockSendPermissionDecision
				.mockReturnValueOnce(firstResponse.promise)
				.mockReturnValueOnce(secondResponse.promise);

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: false });
			controller.handlePermissionDecisionForChat('chat-1', 'permission-2', { allow: false });

			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
			expect(mockSendPermissionDecision).toHaveBeenNthCalledWith(
				2,
				expect.objectContaining({ permissionOccurrenceId: 'permission-2', allow: false }),
			);
			firstResponse.resolve(permissionDecisionAccepted('decision-1'));
			secondResponse.resolve(permissionDecisionAccepted('decision-2'));
			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));
		});

		it('permits a deliberate retry after a definite delivery failure', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision
				.mockRejectedValueOnce(
					new ApiError(503, 'not sent', 'PERMISSION_DECISION_NOT_DELIVERED', undefined, true),
				)
				.mockResolvedValueOnce(permissionDecisionAccepted('decision-2'));

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() =>
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledOnce(),
			);
			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));

			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
			const [first, second] = mockSendPermissionDecision.mock.calls.map(([request]) => request);
			expect(second.clientRequestId).not.toBe(first.clientRequestId);
			expect(second.control).toBe(first.control);
		});

		it('retries a lost reply under the same request identity', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision
				.mockRejectedValueOnce(new TypeError('connection reset'))
				.mockResolvedValueOnce(permissionDecisionAccepted('decision-1'));

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));

			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
			const [first, second] = mockSendPermissionDecision.mock.calls.map(([request]) => request);
			expect(second).toEqual(first);
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it.each([
			[
				'not sent while the executor is unavailable',
				new ApiError(503, 'not sent', 'PERMISSION_DECISION_NOT_DELIVERED', undefined, true),
				'your permission answer was not sent. Answer again once it reconnects.',
			],
			[
				'unconfirmed by the server',
				new ApiError(500, 'could not be confirmed', 'PERMISSION_DECISION_OUTCOME_UNKNOWN'),
				'Could not confirm whether your permission answer reached the agent.',
			],
		])('keeps the prompt and explains an answer %s', async (_label, error, notice) => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValueOnce(error);

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining(notice),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledOnce();
			expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(1);
		});

		it('keeps a plan prompt whose denial was not sent', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValueOnce(
				new ApiError(503, 'not sent', 'PERMISSION_DECISION_NOT_DELIVERED', undefined, true),
			);

			controller.handleExitPlanModeForChat('chat-1', 'permission-1', 'deny', 'Synthetic plan');
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining('Answer again once it reconnects.'),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledWith(
				expect.objectContaining({ control, allow: false, alwaysAllow: false }),
			);
			expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(1);
		});

		it('removes a plan prompt once its denial is accepted', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockResolvedValueOnce(permissionDecisionAccepted('decision-1'));

			controller.handleExitPlanModeForChat('chat-1', 'permission-1', 'deny', 'Synthetic plan');

			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it('reports an unconfirmed answer after two lost replies', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValue(new TypeError('connection reset'));

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: false });
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining(
					'Could not confirm whether your permission answer reached the agent.',
				),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
		});
	});

	it('does not recreate lifecycle state when plan approval settles after chat deletion', async () => {
		const response = deferred<Awaited<ReturnType<typeof runChat>>>();
		mockRunChat.mockReturnValue(response.promise);
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);
		delete deps.sessions.byId['chat-1'];
		response.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		await flushPromises();

		expect(deps.lifecycleForChat).not.toHaveBeenCalled();
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
	});

	it('submits image attachments as native data URLs', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'describe this';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				images: [
					{ data: 'data:text/plain;base64,aGVsbG8=', name: 'hello.txt', mimeType: 'text/plain' },
				],
			}),
		);
	});

	it('clears the optimistic user message and restores composer input on REST rejection', async () => {
		mockRunChat.mockRejectedValueOnce(new ApiError(400, 'request rejected', 'VALIDATION_FAILED'));
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'please send';
		const controller = new ConversationSessionController(deps);

		const outcome = await controller.submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Failed to send message: request rejected',
		});
		expect(deps.composerState.inputText).toBe('please send');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])(
		'settles an unavailable rejection before refreshing the captured %s project',
		async (executorId) => {
			const pending = deferred<Awaited<ReturnType<typeof runChat>>>();
			const refresh = deferred<void>();
			mockRunChat.mockReturnValueOnce(pending.promise);
			const { deps } = createDeps(createRunningChat({ executorId }));
			deps.onProjectUnavailable.mockReturnValueOnce(refresh.promise);
			deps.agentState.model = 'opus';
			deps.composerState.inputText = 'check this project';
			const submission = new ConversationSessionController(deps).submitForChat('chat-1');

			deps.sessions.byId['chat-1'] = {
				...deps.sessions.byId['chat-1'],
				projectPath: '/workspace/replacement',
			};
			pending.reject(new ApiError(409, 'Project folder unavailable', 'PROJECT_UNAVAILABLE'));
			await expect(submission).resolves.toBe('rejected');

			expect(deps.onProjectUnavailable).toHaveBeenCalledOnce();
			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'chat',
				executorId,
				chatId: 'chat-1',
				projectPath: '/workspace/project',
			});
			expect(deps.composerState.inputText).toBe('check this project');
			expect(deps.chatState.localNotices[0]).toMatchObject({
				noticeType: 'error',
				content: 'Failed to send message: Project folder unavailable',
			});
			refresh.resolve();
		},
	);

	it('retries an ambiguous direct response once with the same identity', async () => {
		mockRunChat.mockRejectedValueOnce(new TypeError('connection closed')).mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-retry',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'duplicate',
			acceptedAt: '2026-07-19T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'send exactly once';

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledTimes(2);
		expect(mockRunChat.mock.calls[1][0]).toEqual(mockRunChat.mock.calls[0][0]);
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('keeps an ambiguous direct outcome optimistic without restoring the composer', async () => {
		mockRunChat.mockRejectedValue(new TypeError('connection closed'));
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'possibly delivered';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledTimes(2);
		expect(mockRunChat.mock.calls[1][0]).toEqual(mockRunChat.mock.calls[0][0]);
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content:
				'Message delivery could not be confirmed. Check the conversation before sending it again.',
		});
	});

	it('removes the optimistic row and refreshes control once on direct admission conflict', async () => {
		mockRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Another turn acquired execution first', 'SESSION_BUSY', undefined, true),
		);
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'preserve this message';

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(deps.chatState.clearOptimisticUserInput).toHaveBeenCalledOnce();
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(mockGetChatExecutionControl).toHaveBeenCalledTimes(1);
		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			emptyControl(),
		);
		expect(deps.composerState.inputText).toBe('preserve this message');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
	});

	it('queues text while a turn is processing without adding a transcript user message', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'queue this';
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			entryId: 'entry-1',
			control: controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'queue this',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
					],
					recentlyDispatched: [],
				},
				{
					version: 1,
					updatedAt: '2026-05-14T00:00:00.000Z',
				},
			),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'queue this',
			expectedAgentId: 'claude',
			expectedAgentOwnershipEpoch: 'epoch-1',
			expectedQueueDestination: {
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				tailEntryId: null,
			},
			expectedModel: undefined,
			excludedResendOrdinals: [],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.chatState.chatMessages).toHaveLength(0);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1');
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({
				queue: expect.objectContaining({
					entries: expect.arrayContaining([expect.objectContaining({ id: 'entry-1' })]),
				}),
			}),
		);
	});

	it('uses the target chat transcript view for a background submission', async () => {
		const foreground = createRunningChat({ id: 'chat-1', isProcessing: true });
		const background = createRunningChat({ id: 'chat-2', isProcessing: true });
		const { deps } = createDeps(foreground);
		deps.sessions.byId['chat-2'] = background;
		deps.chatState.getCursor.mockReturnValue({
			transcriptViewId: 'foreground-generation',
			lastOrdinal: 10,
		});
		deps.chatState.getCursorForChat.mockImplementation((chatId) => ({
			transcriptViewId: chatId === 'chat-2' ? 'background-generation' : 'foreground-generation',
			lastOrdinal: chatId === 'chat-2' ? 20 : 10,
		}));
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-background',
			chatId: 'chat-2',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			entryId: 'entry-background',
			control: emptyControl(),
		});

		await new ConversationSessionController(deps).submitForChat('chat-2', 'background message');

		expect(deps.chatState.getCursorForChat).toHaveBeenCalledWith('chat-2');
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-2',
				transcriptViewId: 'background-generation',
				content: 'background message',
			}),
		);
	});

	it.each(['submitted', 'confirmed'] as const)('uses Ctrl+Enter preference to steer an active turn without queueing (%s)', async steerAcknowledgement => {
		const chat = createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/review the failing contract literally';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer-hotkey',
			steerAcknowledgement,
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(mockSteerChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				content: '/review the failing contract literally',
			}),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'preserves literal source and bypasses controller slash commands through %s',
		async (submit) => {
			const { deps } = createDeps(
				createRunningChat({
					agentId: 'codex',
					model: 'variant',
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
					isProcessing: false,
				}),
			);
			deps.agentState.model = 'variant';
			deps.modelCatalog.getAgent.mockImplementation((id) =>
				id !== 'codex'
					? null
					: {
							selectionLabel: 'Model',
							inputFormatByModel: { variant: 'markdown' },
							id,
							label: 'Literal test',
							executionPolicy: 'literal',
							defaultModel: 'variant',
							supportsCompact: false,
							supportsFork: false,
							supportsForkAtMessage: false,
							supportsForkWhileRunning: false,
							supportsUpdateProjectPath: false,
							supportsSteering: false,
							supportsSingleQuery: true,
							supportsImages: false,
							fileAttachmentMimeTypes: [],
							acceptsApiProviderEndpoints: false,
							supportedProtocols: [],
							authLoginSupported: false,
							supportedPermissionModes: [],
							supportedThinkingModes: [],
							settings: [],
							defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
						},
			);
			const command = "/compact '  exact source @file  '\n ";
			deps.composerState.inputText = command;
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-literal',
				chatId: 'chat-1',
				turnId: 'literal-turn',
				status: 'accepted',
				acceptedAt: '2026-08-10T00:00:00.000Z',
			});
			const outcome = await new ConversationSessionController(deps)[submit]('chat-1');
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			expect(outcome).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledWith(
				expect.objectContaining({
					command,
					model: 'variant',
					expectedAgentId: 'codex',
					expectedAgentOwnershipEpoch: 'epoch-1',
				}),
			);
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(deps.chatState.optimisticUserInputs).toEqual([
				expect.objectContaining({
					content: command,
					contentMode: 'literal',
					contentFormat: 'markdown',
				}),
			]);
		},
	);

	it('uses normal submission for Ctrl+Enter preference while idle', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'start the next turn';
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-run-hotkey',
			chatId: 'chat-1',
			turnId: 'turn-2',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', command: 'start the next turn' }),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('uses normal submission for image-only Ctrl+Enter preference while idle', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		deps.agentState.model = 'opus';
		deps.composerState.images = [new File(['image'], 'capture.png', { type: 'image/png' })];
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-run-image-hotkey',
			chatId: 'chat-1',
			turnId: 'turn-image',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				images: [
					{
						data: 'data:image/png;base64,aW1hZ2U=',
						name: 'capture.png',
						mimeType: 'image/png',
					},
				],
			}),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it.each(['conversation', 'literal'] as const)(
		'rejects unsupported or attachment steering without clearing or queueing: %s',
		async (executionPolicy) => {
			const unsupported = createDeps(
				createRunningChat({ agentId: 'cursor', model: 'auto', isProcessing: true }),
			);
			const metadata = unsupported.deps.modelCatalog.getAgent('cursor')!;
			unsupported.deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy });
			unsupported.deps.composerState.inputText = 'keep this draft';
			const unsupportedOutcome = await new ConversationSessionController(
				unsupported.deps,
			).submitComposerWithSteerPreference('chat-1');

			expect(unsupportedOutcome).toBe('rejected');
			expect(unsupported.deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				'This agent does not support steering.',
			);
			expect(unsupported.deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();

			const attached = createDeps(
				createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
			);
			attached.deps.composerState.inputText = 'keep this attached draft';
			attached.deps.composerState.images = [
				new File(['image'], 'capture.png', { type: 'image/png' }),
			];
			const attachmentOutcome = await new ConversationSessionController(
				attached.deps,
			).submitComposerWithSteerPreference('chat-1');

			expect(attachmentOutcome).toBe('rejected');
			expect(attached.deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				'Remove attachments before steering the active turn.',
			);
			expect(attached.deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it('blocks Ctrl+Enter submission while an immediate handoff is in flight', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude' }));
		const controller = new ConversationSessionController(deps);
		controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
		deps.composerState.inputText = 'wait and delegate';

		const outcome = await controller.submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('no-op');
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('wait and delegate');
	});

	it('restores the exact Ctrl+Enter draft after definitive steering failure', async () => {
		const { deps } = createDeps(
			createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
		);
		deps.composerState.inputText = '  keep this guidance  ';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'),
		);

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('rejected');
		expect(deps.composerState.inputText).toBe('  keep this guidance  ');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
	});

	it('does not admit Ctrl+Enter steering for an empty or non-selected composer', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');
		deps.composerState.inputText = 'belongs to another chat';
		deps.sessions.selectedChatId = 'chat-2';
		await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');

		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('does not restore a queued draft when both same-ID attempts have ambiguous outcomes', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'possibly queued';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockCreateQueuedInput.mockRejectedValue(new TypeError('connection closed'));

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledTimes(2);
		expect(mockCreateQueuedInput.mock.calls[1][0]).toEqual(mockCreateQueuedInput.mock.calls[0][0]);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content:
				'Could not confirm whether the message was added to the queue. Check the queue before sending it again.',
		});
	});

	it('creates a distinct entry when an idle chat already has queued input', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'second queued message';
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'first queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
					],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{
					version: 1,
					updatedAt: '2026-05-14T00:00:00.000Z',
				},
			),
		);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue-2',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'first queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
						{
							id: 'entry-2',
							content: 'second queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:01.000Z',
							updatedAt: '2026-05-14T00:00:01.000Z',
						},
					],
					recentlyDispatched: [],
					pause: null,
				},
				{
					version: 2,
					updatedAt: '2026-05-14T00:00:01.000Z',
				},
			),
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'second queued message',
			expectedAgentId: 'claude',
			expectedAgentOwnershipEpoch: 'epoch-1',
			expectedQueueDestination: {
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				tailEntryId: null,
			},
			expectedModel: undefined,
			excludedResendOrdinals: [],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('queues attachments behind existing queued input', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'queue with attachment';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		const queuedEntry: QueueEntry = {
			id: 'entry-1',
			content: 'first queued message',
			kind: 'turn',
			attachments: [],
			revision: 1,
			createdAt: '2026-05-14T00:00:00.000Z',
			updatedAt: '2026-05-14T00:00:00.000Z',
		};
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue(
				{
					entries: [queuedEntry],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{ version: 1, updatedAt: '2026-05-14T00:00:00.000Z' },
			),
		);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue-image',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: controlWithQueue(
				{
					entries: [
						queuedEntry,
						{
							...queuedEntry,
							id: 'entry-2',
							content: 'queue with attachment',
							attachments: [{ name: 'test.png', mimeType: 'image/png' }],
						},
					],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{ version: 2, updatedAt: '2026-05-14T00:00:01.000Z' },
			),
		});

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				content: 'queue with attachment',
				images: [
					{
						data: 'data:image/png;base64,aW1hZ2U=',
						name: 'test.png',
						mimeType: 'image/png',
					},
				],
			}),
		);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(deps.composerState.images).toEqual([]);
	});

	it('restores queued attachments to the composer when the queue rejects them', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		const image = new File(['image'], 'test.png', { type: 'image/png' });
		deps.composerState.inputText = 'queue with attachment';
		deps.composerState.images = [image];
		mockCreateQueuedInput.mockRejectedValueOnce(
			new ApiError(422, 'Attachments unsupported for agent: claude', 'UNSUPPORTED_AGENT'),
		);

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ images: [expect.objectContaining({ name: 'test.png' })] }),
		);
		expect(deps.composerState.inputText).toBe('queue with attachment');
		expect(deps.composerState.images).toEqual([image]);
	});

	it('starts directly once a dequeued entry has left the visible queue', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'wait behind the in-flight entry';
		const dispatchingControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [],
				recentlyDispatched: [
					{
						entryId: 'entry-sending',
						revision: 1,
						dispatchedAt: '2026-05-14T00:00:00.000Z',
					},
				],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-05-14T00:00:00.000Z',
			},
		);
		deps.conversationUi.getExecutionControl.mockReturnValue(dispatchingControl);
		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ command: 'wait behind the in-flight entry' }),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('waits for chat-switch queue reconciliation before choosing run or queue', async () => {
		const queueRefresh = deferred<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		mockGetChatExecutionControl.mockReturnValueOnce(queueRefresh.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: false, status: 'running' }));
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitch('chat-1');
		deps.composerState.inputText = 'preserve FIFO';

		const submission = controller.submitForChat('chat-1');
		await flushPromises();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();

		const pausedControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [
					{
						id: 'entry-1',
						content: 'first',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-05-14T00:00:00.000Z',
						updatedAt: '2026-05-14T00:00:00.000Z',
					},
				],
				recentlyDispatched: [],
				pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
			},
			{
				version: 1,
				updatedAt: '2026-05-14T00:00:00.000Z',
			},
		);
		queueRefresh.resolve({ success: true, chatId: 'chat-1', control: pausedControl });
		deps.conversationUi.getExecutionControl.mockReturnValue(pausedControl);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queued',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: pausedControl,
		});
		await submission;

		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', content: 'preserve FIFO' }),
		);
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('does not let out-of-order queue failures overwrite newer composer text', async () => {
		const firstRequest = deferred<Awaited<ReturnType<typeof createQueuedInput>>>();
		const secondRequest = deferred<Awaited<ReturnType<typeof createQueuedInput>>>();
		mockCreateQueuedInput
			.mockReturnValueOnce(firstRequest.promise)
			.mockReturnValueOnce(secondRequest.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = 'first queued message';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'second queued message';
		const secondSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'newer unsent draft';

		firstRequest.reject(new Error('first failed'));
		await firstSubmission;
		secondRequest.reject(new Error('second failed'));
		await secondSubmission;

		expect(deps.composerState.inputText).toBe('newer unsent draft');
	});

	it('restores an earlier failed rapid submission after a later submission succeeds', async () => {
		const firstRequest = deferred<Awaited<ReturnType<typeof createQueuedInput>>>();
		const secondRequest = deferred<Awaited<ReturnType<typeof createQueuedInput>>>();
		mockCreateQueuedInput
			.mockReturnValueOnce(firstRequest.promise)
			.mockReturnValueOnce(secondRequest.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = 'first queued message';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'second queued message';
		const secondSubmission = controller.submitForChat('chat-1');
		await flushPromises();

		firstRequest.reject(new Error('first failed'));
		await firstSubmission;
		secondRequest.resolve({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-second',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-second',
			control: controlWithQueue(
				{},
				{
					version: 2,
					updatedAt: '2026-05-14T00:00:01.000Z',
				},
			),
		});
		await secondSubmission;

		expect(deps.composerState.inputText).toBe('first queued message');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('first queued message'),
		);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1');
	});

	it('retries queue creation with the same command identity', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const nextControl = controlWithQueue(
			{},
			{
				version: 3,
				updatedAt: '2026-05-14T00:00:02.000Z',
			},
		);
		mockCreateQueuedInput
			.mockRejectedValueOnce(new TypeError('connection closed'))
			.mockResolvedValueOnce({
				success: true,
				commandType: 'queue-entry-create',
				clientRequestId: 'req-create',
				chatId: 'chat-1',
				status: 'duplicate',
				acceptedAt: '2026-05-14T00:00:02.000Z',
				entryId: 'entry-2',
				control: nextControl,
			});

		await new ConversationSessionController(deps).createQueueEntryForChat(
			'chat-1',
			'recovered draft',
			{
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				model: 'sonnet',
			},
		);

		expect(mockCreateQueuedInput).toHaveBeenCalledTimes(2);
		expect(mockCreateQueuedInput.mock.calls[1][0]).toEqual(mockCreateQueuedInput.mock.calls[0][0]);
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			nextControl,
		);
	});

	it('replaces and deletes queued entries by ID through separate commands', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const nextControl = controlWithQueue(
			{},
			{
				version: 3,
				updatedAt: '2026-05-14T00:00:02.000Z',
			},
		);
		mockReplaceQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-replace',
			clientRequestId: 'req-replace',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:02.000Z',
			entryId: 'entry-2',
			control: nextControl,
		});
		mockDeleteQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-delete',
			clientRequestId: 'req-delete',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:03.000Z',
			entryId: 'entry-3',
			control: nextControl,
		});
		const controller = new ConversationSessionController(deps);

		await controller.replaceQueueEntryForChat('chat-1', 'entry-2', 'edited', 4);
		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-3');

		expect(mockReplaceQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			chatId: 'chat-1',
			entryId: 'entry-2',
			content: 'edited',
			expectedRevision: 4,
		});
		expect(mockDeleteQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			chatId: 'chat-1',
			entryId: 'entry-3',
		});
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledTimes(2);
	});

	it('applies a conflict queue snapshot before rethrowing the edit error', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const conflictControl = controlWithQueue(
			{
				entries: [
					{
						id: 'entry-1',
						content: 'edited elsewhere',
						kind: 'turn',
						attachments: [],
						revision: 2,
						createdAt: '2026-05-14T00:00:00.000Z',
						updatedAt: '2026-05-14T00:00:01.000Z',
					},
				],
				recentlyDispatched: [],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-05-14T00:00:01.000Z',
			},
		);
		const error = new ApiError(
			409,
			'This queued message changed before it could be saved',
			'QUEUE_ENTRY_REVISION_CONFLICT',
			undefined,
			false,
			{
				success: false,
				error: 'This queued message changed before it could be saved',
				errorCode: 'QUEUE_ENTRY_REVISION_CONFLICT',
				retryable: false,
				control: conflictControl,
			},
		);
		mockReplaceQueuedInput.mockRejectedValueOnce(error);
		const controller = new ConversationSessionController(deps);

		await expect(
			controller.replaceQueueEntryForChat('chat-1', 'entry-1', 'local draft', 1),
		).rejects.toBe(error);
		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			conflictControl,
		);
	});

	it('reconciles a departed inline delete without showing a failure notice', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const latestControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [],
				recentlyDispatched: [
					{
						entryId: 'entry-1',
						revision: 1,
						dispatchedAt: '2026-07-16T00:00:00.000Z',
					},
				],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		mockDeleteQueuedInput.mockRejectedValueOnce(
			new ApiError(
				409,
				'This queued message has already been sent',
				'QUEUE_ENTRY_ALREADY_SENT',
				undefined,
				false,
				{
					success: false,
					error: 'This queued message has already been sent',
					errorCode: 'QUEUE_ENTRY_ALREADY_SENT',
					retryable: false,
					control: latestControl,
				},
			),
		);
		const controller = new ConversationSessionController(deps);

		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-1');

		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			latestControl,
		);
		expect(deps.chatState.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('reports an inline queue delete failure against the admitted chat', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockDeleteQueuedInput.mockRejectedValueOnce(new ApiError(500, 'Connection lost'));
		const controller = new ConversationSessionController(deps);

		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-1');

		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Failed to remove queued message: Connection lost',
		);
	});

	it('steers a rendered queue observation without touching composer turn state', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = 'draft stays here';
		const control = emptyControl();
		mockSteerQueuedEntry.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-steer',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-02T00:00:00.000Z',
			turnId: 'turn-active',
			serverInstanceId: control.serverInstanceId,
			control,
		});
		const controller = new ConversationSessionController(deps);
		const queued: QueueEntry = {
			id: 'entry-1',
			content: 'queued guidance',
			kind: 'turn',
			attachments: [],
			revision: 3,
			createdAt: '2026-08-02T00:00:00.000Z',
			updatedAt: '2026-08-02T00:00:00.000Z',
		};

		await controller.handleSteerQueuedInputForChat('chat-1', queued, 7);

		expect(mockSteerQueuedEntry).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				entryId: 'entry-1',
				expectedRevision: 3,
				expectedReorderRevision: 7,
			}),
		);
		expect(deps.composerState.inputText).toBe('draft stays here');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.chatState.upsertOptimisticUserInput).not.toHaveBeenCalled();
	});

	it('applies authoritative pause and resume snapshots using the rendered pause ID', async () => {
		const { deps } = createDeps();
		const pausedControl: ChatExecutionControlState = controlWithQueue(
			{},
			{
				version: 2,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		mockPauseChatQueue.mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control: pausedControl,
		});
		mockResumeChatQueue.mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control: { ...pausedControl, version: 3 },
		});
		const controller = new ConversationSessionController(deps);

		await controller.pauseQueueForChat('chat-1');
		await controller.resumeQueueForChat('chat-1', 'pause-rendered');

		expect(mockPauseChatQueue).toHaveBeenCalledWith('chat-1');
		expect(mockResumeChatQueue).toHaveBeenCalledWith('chat-1', 'pause-rendered');
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenNthCalledWith(
			1,
			'chat-1',
			pausedControl,
		);
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenNthCalledWith(
			2,
			'chat-1',
			expect.objectContaining({ version: 3 }),
		);
	});

	it('applies the latest queue snapshot before rethrowing a pause conflict', async () => {
		const { deps } = createDeps();
		const latestControl: ChatExecutionControlState = controlWithQueue(
			{},
			{
				version: 4,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		const error = new ApiError(
			409,
			'The queue pause changed before it could be resumed',
			'QUEUE_PAUSE_CHANGED',
			undefined,
			false,
			{
				success: false,
				error: 'The queue pause changed before it could be resumed',
				errorCode: 'QUEUE_PAUSE_CHANGED',
				retryable: false,
				control: latestControl,
			},
		);
		mockResumeChatQueue.mockRejectedValueOnce(error);
		const controller = new ConversationSessionController(deps);

		await expect(controller.resumeQueueForChat('chat-1', 'pause-stale')).rejects.toBe(error);

		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			latestControl,
		);
	});

	it('steers through the capability without reading or mutating a paused queue', async () => {
		const chat = createRunningChat({
			agentId: 'codex',
			model: 'gpt-5.5',
			isProcessing: true,
		});
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/steer Focus on the failing contract test';
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				entries: [
					{
						id: 'future-entry',
						content: 'Run this later',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-07-11T00:00:00.000Z',
						updatedAt: '2026-07-11T00:00:00.000Z',
					},
				],
				pause: {
					id: 'pause-1',
					kind: 'manual',
					pausedAt: '2026-07-11T00:00:00.000Z',
				},
			}),
		);
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockSteerChat).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'Focus on the failing contract test',
			whenTurnUnavailable: 'queue',
		});
		const steerRequest = mockSteerChat.mock.calls[0][0];
		expect(deps.chatState.optimisticUserInputs[0]).toMatchObject({
			clientMessageId: steerRequest.clientMessageId,
			content: 'Focus on the failing contract test',
			placement: 'live-tail',
		});
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.conversationUi.getExecutionControl).not.toHaveBeenCalled();
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
	});

	it('joins a queued reply through the submitting UI using its current control', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
		const submittingUi = deps.conversationUi;
		const replacementUi = createDeps().deps.conversationUi;
		deps.composerState.inputText = '/steer Keep the current turn';
		const control = controlWithQueue({
			entries: [
				{
					id: 'entry-steer',
					content: 'Keep the current turn',
					kind: 'steer',
					attachments: [],
					revision: 1,
					createdAt: '2026-09-30T00:00:00.000Z',
					updatedAt: '2026-09-30T00:00:00.000Z',
				},
			],
		});
		const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const newer = { ...emptyControl(), version: control.version + 1 };
		submittingUi.getExecutionControl.mockReturnValue(newer);
		const submit = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.conversationUi = replacementUi;
		pending.resolve({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-09-30T00:00:00.000Z',
			delivery: 'queued',
			entryId: 'entry-steer',
			control,
		});

		expect(await submit).toBe('accepted');
		const steerRequest = mockSteerChat.mock.calls[0][0];
		expect(deps.chatState.acceptQueuedSteer).toHaveBeenCalledWith(
			'chat-1',
			{
				clientMessageId: steerRequest.clientMessageId,
				entryId: 'entry-steer',
				serverInstanceId: control.serverInstanceId,
			},
			newer,
		);
		expect(deps.chatState.clearOptimisticUserInput).not.toHaveBeenCalled();
		expect(submittingUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith('chat-1', control);
		expect(replacementUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it.each(['confirmed predecessor', 'newer HTTP instance'] as const)(
		'retires an unbound steer ACK without fetching or replacing the %s',
		async (authority) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
			const loadTranscriptSnapshot = vi.fn(async () => {});
			const { registry, cache, selected, chatId, timestamp, transcriptViewId } =
				mountedTranscriptFixture(loadTranscriptSnapshot);
			const ui = new ConversationUiState((id, control) =>
				registry.reconcileQueuedSteers(id, control),
			);
			ui.confirmExecutionControlSocketInstance('first');
			const previous = { ...emptyControl(), serverInstanceId: 'first' };
			ui.setExecutionControlFromRefresh(chatId, previous);
			const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockReturnValueOnce(pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
				conversationUi: ui,
			}).submitForChat(chatId);
			await flushPromises();
			const current =
				authority === 'confirmed predecessor'
					? previous
					: { ...previous, serverInstanceId: 'third' };
			if (authority === 'newer HTTP instance') {
				ui.markExecutionControlSocketDisconnected();
				ui.setExecutionControlFromRefresh(chatId, current);
			}
			const control = { ...emptyControl(), serverInstanceId: 'second' };
			control.queue.entries = [
				{
					id: 'entry',
					kind: 'steer',
					content: 'guidance',
					attachments: [],
					revision: 1,
					createdAt: timestamp,
					updatedAt: timestamp,
				},
			];
			try {
				pending.resolve({
					success: true,
					commandType: 'steer',
					clientRequestId: 'request',
					chatId,
					status: 'accepted',
					acceptedAt: timestamp,
					delivery: 'queued',
					entryId: 'entry',
					control,
				});
				expect(await submit).toBe('accepted');
				expect(ui.getExecutionControl(chatId)).toEqual(current);
				expect(registry.overlayFor(chatId)?.optimisticInputs).toEqual([]);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
				ui.markExecutionControlSocketDisconnected();
				ui.confirmExecutionControlSocketInstance('second');
				expect(ui.getExecutionControl(chatId)).toBeNull();
				expect(registry.overlayFor(chatId)?.optimisticInputs).toEqual([]);
				expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe(transcriptViewId);
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it('restores untouched steering text after a definitive turn-state failure', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(
				409,
				'The active turn changed before steering could be applied',
				'STEER_TURN_CHANGED',
			),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.composerState.inputText).toBe('/steer Keep the current turn');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'The active turn changed before steering could be applied.',
		});
	});

	it('uses a provider-neutral notice when a turn is not ready for steering', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: "There isn't a turn ready for steering.",
		});
	});

	it('explains when the server has exhausted retained steering identities', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(503, 'Steering capacity exhausted', 'STEER_CAPACITY_EXHAUSTED'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.composerState.inputText).toBe('/steer Keep the current turn');
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Steering is temporarily unavailable until the server restarts.',
		});
	});

	it('does not overwrite newer composer text after a definitive steering failure', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'newer draft';
		deps.composerState.contentRevision += 1;
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.composerState.inputText).toBe('newer draft');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore an older failed steer after a newer steer succeeds', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const first = deferred<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(first.promise).mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-second',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/steer first';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = '/steer second';
		await controller.submitForChat('chat-1');
		first.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));
		await firstSubmission;

		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore steering after the user types and deletes newer text', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer first';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'new text';
		deps.composerState.contentRevision += 1;
		deps.composerState.inputText = '';
		deps.composerState.contentRevision += 1;
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not append a failed steer notice to a newly selected chat', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer first';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.sessions.selectedChatId = 'chat-2';
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.chatState.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('keeps ambiguous steering optimistic without restoring the composer', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValue(
			new ApiError(500, 'Steering delivery could not be confirmed', 'STEER_OUTCOME_UNKNOWN'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockSteerChat).toHaveBeenCalledTimes(2);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Steering could not be confirmed. Check the conversation before sending it again.',
		});
	});

	it.each([false, true])(
		'anchors an unconfirmed steer without resurrecting an applied echo (echo: %s)',
		async (echo) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
			const { cache, registry, panel, selected, timestamp, output } = mountedTranscriptFixture();
			const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockImplementation(() => pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
			}).submitForChat('chat-1');
			await flushPromises();
			const id = registry.overlayFor('chat-1')!.optimisticInputs[0]!.clientMessageId;
			try {
				registry.applyCommittedBatch({
					chatId: 'chat-1',
					transcriptViewId: 'generation-1',
					firstOrdinal: 2,
					lastOrdinal: 2,
					messages: [
						echo
							? {
									ordinal: 2,
									message: new UserMessage(timestamp, 'guidance', undefined, {
										clientMessageId: id,
									}),
								}
							: output(2),
					],
					resendCandidates: [],
					noticeRevision: 0,
				});
				pending.reject(new ApiError(500, 'unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				await submit;
				registry.applyCommittedBatch({
					chatId: 'chat-1',
					transcriptViewId: 'generation-1',
					firstOrdinal: 3,
					lastOrdinal: 3,
					messages: [output(3)],
					resendCandidates: [],
					noticeRevision: 0,
				});
				expect(
					panel.transcript.visibleRows.filter((row) => row.kind === 'message').map((row) => row.id),
				).toEqual([
					'generation-1:1',
					...(echo ? [] : [`optimistic:${id}`]),
					'generation-1:2',
					'generation-1:3',
				]);
				expect(registry.overlayFor('chat-1')!.optimisticInputs).toHaveLength(echo ? 0 : 1);
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it.each([
		{ replyOrder: 'before', outcome: 'accepted' },
		{ replyOrder: 'after', outcome: 'accepted' },
		{ replyOrder: 'before', outcome: 'unknown' },
		{ replyOrder: 'after', outcome: 'unknown' },
	] as const)(
		'retires a buffered echo before an $outcome reply $replyOrder snapshot recovery',
		async ({ replyOrder, outcome }) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
			const loadTranscriptSnapshot = vi.fn(async () => {});
			const { chatId, transcriptViewId, timestamp, output, cache, registry, panel, selected } =
				mountedTranscriptFixture(loadTranscriptSnapshot);
			const pending = deferred<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockImplementation(() => pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
			}).submitForChat(chatId);
			await flushPromises();
			const id = registry.overlayFor(chatId)!.optimisticInputs[0]!.clientMessageId;
			const acknowledge = async () => {
				if (outcome === 'accepted') {
					pending.resolve({
						success: true,
						commandType: 'steer',
						clientRequestId: 'request',
						chatId,
						turnId: 'turn',
						status: 'accepted',
						acceptedAt: timestamp,
					});
				} else {
					pending.reject(new ApiError(500, 'Unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				}
				await submit;
			};
			try {
				selected.applyMessages(chatId, transcriptViewId, [output(2)], 2, 2);
				const replay = registry.beginReconnectReplay(chatId, transcriptViewId);
				selected.applyMessages(
					chatId,
					transcriptViewId,
					[
						{
							ordinal: 3,
							message: new UserMessage(timestamp, 'guidance', undefined, { clientMessageId: id }),
						},
					],
					3,
					3,
				);
				expect(registry.overlayFor(chatId)!.optimisticInputs).toEqual([]);
				expect(cache.readAppliedCursor(chatId)).toMatchObject({ lastOrdinal: 2, stale: false });
				registry.abortReconnectReplay(replay, chatId);
				if (replyOrder === 'before') await acknowledge();
				cache.replace(chatId, transcriptViewId, [output(200)], 200, 200);
				panel.transcript.clearMessages();
				expect(panel.transcript.installCachedSnapshot(chatId)).toBe('applied');
				if (replyOrder === 'after') await acknowledge();
				expect(
					panel.transcript.visibleRows.filter((row) => row.kind === 'message').at(-1),
				).toMatchObject({ id: `${transcriptViewId}:200` });
				expect(registry.overlayFor(chatId)!.optimisticInputs).toEqual([]);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
			} finally {
				pending.reject(new ApiError(500, 'Unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				await submit;
				registry.destroy();
				cache.flush();
			}
		},
	);

	it('rejects steer without guidance but lets the endpoint decide stale processing state', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/steer';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNotice).toHaveBeenLastCalledWith(
			'error',
			'Add guidance after /steer.',
		);

		deps.composerState.inputText = '/steer Continue now';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});
		await controller.submitForChat('chat-1');
		expect(mockSteerChat).toHaveBeenCalledOnce();
	});

	it.each(['accepted', 'rejected'] as const)(
		'settles pending Script policy before a composer send: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Keep this prompt until policy settles';
			const policyWrite = deferred<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'request-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			const submission = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Keep this prompt until policy settles');
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
			expect(await submission).toBe(outcome);
			expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
			if (outcome === 'rejected') {
				expect(deps.composerState.inputText).toBe('Keep this prompt until policy settles');
			}
		},
	);

	it.each(['accepted', 'rejected'] as const)(
		'keeps a held send editable without a duplicate or stale submission: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Original prompt';
			const policyWrite = deferred<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			const submission = controller.submitForChat('chat-1');
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Original prompt');
			await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
			const attachment = new File(['later attachment'], 'later.txt');
			deps.composerState.inputText = 'Later draft';
			deps.composerState.images = [attachment];
			deps.composerState.contentRevision += 2;
			expect(mockRunChat).not.toHaveBeenCalled();
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			expect(await submission).toBe(outcome === 'accepted' ? 'no-op' : 'rejected');
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Later draft');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		},
	);

	it('does not send a held prompt after source ownership changes', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Original prompt';
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitForChat('chat-1');
		deps.sessions.byId['chat-1'] = {
			...deps.sessions.byId['chat-1'],
			agentOwnershipEpoch: 'epoch-new',
		};
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('Original prompt');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('enqueues only once for repeated Enter during a held policy change', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Queue once';
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'request-1',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
			entryId: 'entry-1',
			control: emptyControl(),
		});
		const submission = controller.submitForChat('chat-1');
		expect(deps.composerState.inputText).toBe('Queue once');
		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		policyWrite.resolve();
		await expect(submission).resolves.toBe('accepted');
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
	});

	it.each([
		{ policy: 'accepted', edit: false, expected: 'accepted' },
		{ policy: 'accepted', edit: true, expected: 'no-op' },
		{ policy: 'rejected', edit: false, expected: 'rejected' },
	] as const)(
		'gates steer on policy without losing the visible draft: $policy edit=$edit',
		async ({ policy, edit, expected }) => {
			const { deps } = createDeps(
				createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
			);
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Steer once';
			const policyWrite = deferred<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			mockSteerChat.mockResolvedValueOnce({
				success: true,
				commandType: 'steer',
				clientRequestId: 'request-1',
				steerAcknowledgement: 'confirmed',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-10T00:00:00.000Z',
			});
			const submission = controller.submitComposerWithSteerPreference('chat-1');
			expect(deps.composerState.inputText).toBe('Steer once');
			await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');
			if (edit) {
				deps.composerState.inputText = 'Later steering draft';
				deps.composerState.contentRevision += 1;
			}
			if (policy === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			await expect(submission).resolves.toBe(expected);
			expect(mockSteerChat).toHaveBeenCalledTimes(expected === 'accepted' ? 1 : 0);
			if (expected === 'accepted') expect(deps.composerState.inputText).toBe('');
			else expect(deps.composerState.inputText).toBe(edit ? 'Later steering draft' : 'Steer once');
		},
	);

	it.each([
		{ command: '/fork continue from here', policy: 'accepted' },
		{ command: '/fork continue from here', policy: 'rejected' },
		{ command: '/handoff continue from here', policy: 'accepted' },
		{ command: '/handoff continue from here', policy: 'rejected' },
	] as const)('gates source-chat slash commands on policy: $command $policy', async ({ command, policy }) => {
		const { deps } = createDeps(createRunningChat({ id: '123' }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = command;
		deps.ws.sendMessage = vi.fn(() => true);
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('123', policyWrite.promise);
		const isFork = command.startsWith('/fork');
		const response = {
			success: true as const,
			commandType: isFork ? ('fork-run' as const) : ('self-handoff' as const),
			clientRequestId: 'request-1',
			chatId: '456',
			turnId: 'turn-1',
			status: 'accepted' as const,
			acceptedAt: '2026-03-27T08:00:00.000Z',
			chat: createServerEntry('456'),
		};
		mockForkRunChat.mockResolvedValue(response);
		mockSelfHandoffRunChat.mockResolvedValue(response);
		const submission = controller.submitForChat('123');
		await expect(controller.submitForChat('123')).resolves.toBe('no-op');
		expect(deps.composerState.inputText).toBe(command);
		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
		if (policy === 'accepted') policyWrite.resolve();
		else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
		await expect(submission).resolves.toBe(policy);
		expect(mockForkRunChat).toHaveBeenCalledTimes(isFork && policy === 'accepted' ? 1 : 0);
		expect(mockSelfHandoffRunChat).toHaveBeenCalledTimes(!isFork && policy === 'accepted' ? 1 : 0);
		if (policy === 'rejected') expect(deps.composerState.inputText).toBe(command);
	});

	it('cancels a composer handoff when selection changes during a policy hold', async () => {
		const { deps } = createDeps(createRunningChat({ id: 'chat-1' }));
		const other = createRunningChat({ id: 'chat-2' });
		deps.sessions.byId[other.id] = other;
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = '/handoff continue from A';
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitForChat('chat-1');
		const otherAttachment = new File(['B attachment'], 'b.txt');
		deps.sessions.selectedChatId = other.id;
		deps.sessions.selectedChat = other;
		deps.composerState.inputText = 'B draft';
		deps.composerState.images = [otherAttachment];
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('B draft');
		expect(deps.composerState.images).toEqual([otherAttachment]);
	});

	it('cancels preferred steer when selection changes during a policy hold', async () => {
		const { deps } = createDeps(createRunningChat({ id: 'chat-1', isProcessing: true }));
		const other = createRunningChat({ id: 'chat-2', isProcessing: true });
		deps.sessions.byId[other.id] = other;
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Steer from A';
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitComposerWithSteerPreference('chat-1');
		deps.sessions.selectedChatId = other.id;
		deps.sessions.selectedChat = other;
		deps.composerState.inputText = 'B steering draft';
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('B steering draft');
	});

	it('preserves an explicit non-selected target after a held policy write', async () => {
		const { deps } = createDeps(createRunningChat({ id: 'chat-1' }));
		deps.sessions.selectedChatId = 'other';
		const controller = new ConversationSessionController(deps);
		const policyWrite = deferred<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'request-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const submission = controller.submitForChat('chat-1', 'Background prompt');
		policyWrite.resolve();
		await expect(submission).resolves.toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', command: 'Background prompt' }),
		);
	});

	it.each(['accepted', 'rejected'] as const)(
		'waits for a source Script write before a non-selected transcript-menu fork: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ id: '123' }));
			deps.sessions.selectedChatId = 'other';
			const controller = new ConversationSessionController(deps);
			const policyWrite = deferred<void>();
			trackScriptPolicyWrite('123', policyWrite.promise);
			mockForkChat.mockResolvedValueOnce({ success: true, chat: createServerEntry('456') });
			const fork = controller.forkChat('123');
			await flushPromises();
			expect(mockForkChat).not.toHaveBeenCalled();
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			await fork;
			expect(mockForkChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
		},
	);

	it('keeps local optimistic messages when a REST history load returns an older snapshot', async () => {
		const optimistic: OptimisticUserInput = {
			chatId: 'chat-1',
			clientMessageId: 'msg-1',
			content: 'optimistic',
			createdAt: '2026-05-14T00:00:01.000Z',
			delivery: 'delivered',
		};
		const loaded = [new AssistantMessage('2026-05-14T00:00:00.000Z', 'older server snapshot')];
		const { deps } = createDeps();
		deps.chatState.optimisticUserInputs = [optimistic];
		deps.chatState.activateChat = vi.fn(() => null);
		deps.chatState.loadMessages = vi.fn().mockResolvedValue(loaded);
		const controller = new ConversationSessionController(deps);

		await controller.loadChat('chat-1');

		expect(deps.chatState.optimisticUserInputs).toEqual([optimistic]);
	});

	describe('handleModelSelectionChange', () => {
		it.each(['accepted', 'rejected'] as const)(
			'settles pending settings before a send: %s',
			async (outcome) => {
				const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
				const controller = new ConversationSessionController(deps);
				deps.composerState.inputText = 'Synthetic prompt';
				const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
				mockUpdateChatModel.mockReturnValueOnce(pending.promise);
				mockRunChat.mockResolvedValueOnce({
					success: true,
					commandType: 'agent-run',
					clientRequestId: 'request-1',
					chatId: 'chat-1',
					turnId: 'turn-1',
					status: 'accepted',
					acceptedAt: '2026-05-14T00:00:00.000Z',
				});
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				const submission = controller.submitForChat('chat-1');
				await flushPromises();
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
				expect(mockRunChat).not.toHaveBeenCalled();
				if (outcome === 'accepted')
					pending.resolve({ success: true, chatId: 'chat-1', model: 'opus' });
				else pending.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
				expect(await submission).toBe(outcome);
				expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
				if (outcome === 'rejected')
					expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
			},
		);
		it('applies a same-agent selection through the model update path', () => {
			const { deps } = createDeps(createRunningChat({ agentId: 'claude', model: 'sonnet' }));
			deps.agentState.agentId = 'claude';
			const controller = new ConversationSessionController(deps);

			controller.handleModelSelectionChange({
				agentId: 'claude',
				modelValue: 'opus',
			});

			expect(mockUpdateChatModel).toHaveBeenCalledWith(
				expect.objectContaining({ chatId: 'chat-1', model: 'opus' }),
			);
			expect(deps.chatState.appendLocalNotice).not.toHaveBeenCalled();
		});

		it('commits a new owner before any prompt and preserves composer content', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const attachment = new File(['Synthetic attachment'], 'context.txt');
			deps.composerState.inputText = 'Keep this editable draft';
			deps.composerState.images = [attachment];
			const pending = deferred<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
			expect(deps.agentState.agentId).toBe('claude');
			await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
			const chat = {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-target',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			};
			pending.resolve({ success: true, chatId: chat.id, chat });
			await flushPromises();
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(chat);
			expect(deps.agentState.agentId).toBe('codex');
			expect(deps.composerState.inputText).toBe('Keep this editable draft');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
			expect(mockRunChat).not.toHaveBeenCalled();
		});

		it('keeps a late handoff response out of another active composer', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const pending = deferred<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			const other = createRunningChat({ id: 'chat-2', agentId: 'claude', model: 'opus' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChat = other;
			deps.sessions.selectedChatId = other.id;
			controller.handleChatSwitchIfChanged(other.id);
			deps.composerState.inputText = 'Other draft';
			pending.resolve({
				success: true,
				chatId: 'chat-1',
				chat: {
					...createServerEntry('chat-1'),
					agentId: 'codex',
					model: 'gpt-5.5',
					agentOwnershipEpoch: 'epoch-target',
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
			});
			await flushPromises();
			expect(deps.sessions.byId['chat-1'].agentId).toBe('codex');
			expect(deps.agentState.agentId).toBe('claude');
			expect(deps.composerState.inputText).toBe('Other draft');
		});

		it('does not apply a late handoff response over a newer ownership projection', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const pending = deferred<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			const newer = createRunningChat({
				agentId: 'claude',
				model: 'opus',
				agentOwnershipEpoch: 'epoch-newer',
			});
			deps.sessions.byId[newer.id] = newer;
			deps.sessions.selectedChat = newer;
			pending.resolve({
				success: true,
				chatId: newer.id,
				chat: {
					...createServerEntry(newer.id),
					agentId: 'codex',
					agentOwnershipEpoch: 'epoch-target',
				},
			});
			await vi.waitFor(() => expect(controller.isDirectAdmissionPending(newer.id)).toBe(false));
			expect(deps.sessions.reconcileAcceptedHandoffProjection).not.toHaveBeenCalled();
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(deps.agentState.agentId).toBe('claude');
			expect(deps.agentState.setModelSelection).toHaveBeenLastCalledWith(
				expect.objectContaining({ model: 'opus' }),
			);
		});

		it.each(['rejected', 'unknown'] as const)(
			'preserves input after a %s handoff without resubmitting',
			async (outcome) => {
				const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
				deps.composerState.inputText = 'Retained input';
				mockHandoffChat.mockRejectedValueOnce(
					outcome === 'rejected'
						? new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED')
						: new TypeError('Synthetic connection loss'),
				);
				const controller = new ConversationSessionController(deps);
				controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
				await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());
				expect(mockHandoffChat).toHaveBeenCalledOnce();
				expect(deps.composerState.inputText).toBe('Retained input');
				expect(deps.agentState.agentId).toBe('claude');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(
					outcome === 'unknown' ? 1 : 0,
				);
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
				expect(mockRunChat).not.toHaveBeenCalled();
			},
		);
	});

	describe('queued agent handoff', () => {
		const remoteExecutorId = '22222222-2222-4222-8222-222222222222';

		function busyController(overrides: Partial<ChatSessionRecord> = {}) {
			const { deps } = createDeps(createRunningChat({ isProcessing: true, ...overrides }));
			deps.agentState.setModelSelection.mockImplementation((selection: ResolvedModelSelection) => {
				Object.assign(deps.agentState, selection);
			});
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			function showCodexSwitch(stage: 'pending' | 'queued') {
				if (stage === 'pending') return pickCodex(controller);
				deps.conversationUi.getExecutionControl.mockReturnValue(
					controlWithQueue({ entries: [switchingEntry('codex')] }),
				);
				controller.reconcileDisplayedSelection();
			}
			return { deps, controller, showCodexSwitch };
		}

		function pickCodex(controller: ConversationSessionController): void {
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });

			controller.reconcileDisplayedSelection();
		}

		async function pickRemoteClaude(controller: ConversationSessionController) {
			controller.handleModelSelectionChange({
				executorId: remoteExecutorId,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			await controller.executorHandoff.confirm('/worker/project');
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());
		}

		function queuedResponse() {
			return {
				success: true as const,
				commandType: 'queue-entry-create' as const,
				clientRequestId: 'req-queued',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-08-04T00:00:00.000Z',
				entryId: 'entry-1',
				control: emptyControl(),
			};
		}

		function switchingEntry(agentId: string, owner: Partial<QueueEntryOwner> = {}): QueueEntry {
			return {
				id: `entry-${agentId}`,
				content: 'Synthetic queued prompt',
				kind: 'turn',
				attachments: [],
				owner: { agentId, executorId: 'local', model: 'gpt-5.5', ...owner },
				revision: 1,
				createdAt: '2026-08-04T00:00:00.000Z',
				updatedAt: '2026-08-04T00:00:00.000Z',
			};
		}

		it.each([
			['pending', 'bypass'],
			['pending', 'approve-edits'],
			['pending', 'bypass-new'],
			['queued', 'bypass'],
			['queued', 'bypass-new'],
		] as const)(
			'keeps the %s permission mode when exiting the running plan with %s',
			async (stage, choice) => {
				const { deps, controller, showCodexSwitch } = busyController({ permissionMode: 'plan' });
				showCodexSwitch(stage);
				deps.conversationUi.previousPermissionMode = 'acceptEdits';
				const displayedMode = deps.agentState.permissionMode;
				controller.handleExitPlanModeForChat('chat-1', 'permission-1', choice, 'Synthetic plan');
				await flushPromises();

				expect(deps.conversationUi.finishPlanModeForChat).toHaveBeenCalledWith('chat-1');
				expect(deps.agentState.permissionMode).toBe(displayedMode);
			},
		);

		it('keeps a busy pick pending and shows it in the composer selection', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();

			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			expect(controller.pendingAgentHandoff('chat-1')?.request).toEqual({
				expectedAgentOwnershipEpoch: 'epoch-1',
				target: expect.objectContaining({
					agentId: 'codex',
					model: 'gpt-5.5',
					executorId: 'local',
				}),
			});
			expect(deps.agentState.agentId).toBe('codex');
		});

		function literalChatWithFutureAgent(stage: 'pending' | 'queued') {
			const { deps, controller, showCodexSwitch } = busyController();
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => ({
				...metadata,
				id,
				executionPolicy: id === 'claude' ? 'literal' : 'conversation',
			}));
			showCodexSwitch(stage);
			return { deps, controller };
		}

		it.each(['pending', 'queued'] as const)(
			'keeps literal scheduling on the chat with a %s switch',
			async (stage) => {
				const { deps, controller } = literalChatWithFutureAgent(stage);
				const prompt = '  /usr/bin/date  ';
				deps.composerState.inputText = `/in 5m ${prompt}`;
				mockScheduleChatPrompt.mockRejectedValueOnce(
					new ApiError(409, 'Synthetic schedule rejection'),
				);
				await controller.submitForChat('chat-1');
				expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
					chatId: 'chat-1',
					duration: '5m',
					prompt,
					expectedSelection: {
						agentId: 'claude',
						model: deps.sessions.byId['chat-1'].model,
						agentOwnershipEpoch: 'epoch-1',
					},
				});
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			},
		);

		it('keeps literal fork guards and normalizes ordinary input for the pending conversational agent', async () => {
			const { deps, controller } = literalChatWithFutureAgent('pending');
			deps.composerState.inputText = '/fork';
			deps.composerState.images = [new File(['synthetic'], 'note.txt', { type: 'text/plain' })];
			expect(await controller.submitForChat('chat-1')).toBe('rejected');
			deps.composerState.images = [];
			deps.composerState.inputText = '/fork extra  ';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ content: '/fork extra' }),
			);
			expect(mockForkChat).not.toHaveBeenCalled();
		});

		it('runs a chat fork on its own executor when the pending catalog disappears', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => (id === 'codex' ? null : metadata));
			deps.composerState.inputText = '/fork';
			deps.modelCatalog.supportsForkWhileRunning.mockReturnValue(true);
			mockForkChat.mockRejectedValueOnce(new ApiError(409, 'Synthetic fork failure'));
			await controller.submitForChat('chat-1');
			expect(mockForkChat).toHaveBeenCalledOnce();
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		});

		it.each(['pending', 'queued'] as const)(
			'holds chat commands without owner metadata beside a %s switch',
			async (stage) => {
				const { deps, controller } = literalChatWithFutureAgent(stage);
				const destination = deps.modelCatalog.getAgent('codex')!;
				deps.modelCatalog.getAgent.mockImplementation((id) =>
					id === 'codex' ? destination : null,
				);
				deps.modelCatalog.supportsFork.mockReturnValue(false);
				deps.modelCatalog.supportsSteering.mockReturnValue(false);
				const pending = controller.pendingAgentHandoff('chat-1');
				for (const text of [
					'/fork',
					'/compact',
					'/handoff next',
					'/steer next',
					'/in 5m   echo hi  ',
					'/rename title',
				]) {
					deps.composerState.inputText = text;
					expect(await controller.submitForChat('chat-1')).toBe('no-op');
					expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
					expect(deps.composerState.inputText).toBe(text);
					expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				}
				expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(deps.sessions.renameChat).not.toHaveBeenCalled();

				mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
				deps.composerState.inputText = 'Ordinary input';
				expect(await controller.submitForChat('chat-1')).toBe('accepted');
				expect(mockCreateQueuedInput).toHaveBeenCalledWith(
					expect.objectContaining({ content: 'Ordinary input' }),
				);
			},
		);

		it('allows chat commands when the pending catalog disappears', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => (id === 'codex' ? null : metadata));
			deps.composerState.inputText = '/rename Synthetic title';
			await controller.submitComposerWithSteerPreference('chat-1');
			expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Synthetic title');
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		});

		it('queues the next message with the pick and clears it once accepted', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const pending = controller.pendingAgentHandoff('chat-1');
			deps.composerState.inputText = 'Continue on the new agent';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					content: 'Continue on the new agent',
					expectedAgentId: 'claude',
					expectedAgentOwnershipEpoch: 'epoch-1',
					handoff: pending?.request,
				}),
			);
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('keeps the pick and the draft when queueing is rejected', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Retry me';
			mockCreateQueuedInput.mockRejectedValueOnce(
				new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'),
			);

			expect(await controller.submitForChat('chat-1')).toBe('rejected');

			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(deps.composerState.inputText).toBe('Retry me');
		});

		it.each(['queued', 'dispatched'] as const)(
			'retires the exact pick after a lost reply even if the path is canonicalized (%s)',
			async (observed) => {
				const { deps } = createDeps(createRunningChat({ isProcessing: true }));
				const conversationUi = new ConversationUiState();
				const controller = new ConversationSessionController({ ...deps, conversationUi });
				controller.handleChatSwitchIfChanged('chat-1');
				pickCodex(controller);
				await flushPromises();
				deps.composerState.inputText = 'Synthetic handoff with a lost reply';
				mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
				mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));

				expect(await controller.submitForChat('chat-1')).toBe('unknown');
				expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

				conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
					...emptyControl(),
					version: 2,
				});
				const handoffMessageId = mockCreateQueuedInput.mock.lastCall?.[0].clientMessageId;
				expect(handoffMessageId).toEqual(expect.any(String));
				const entry = switchingEntry('codex', { projectPath: '/canonical/project' });
				const matching =
					observed === 'queued'
						? controlWithQueue({
								entries: [{ ...entry, handoffMessageId }],
							})
						: controlWithQueue({
								recentlyDispatched: [
									{
										entryId: entry.id,
										revision: 1,
										dispatchedAt: entry.updatedAt,
										handoffMessageId,
									},
								],
							});
				conversationUi.setExecutionControlFromLiveUpdate('chat-1', { ...matching, version: 1 });
				expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

				conversationUi.setExecutionControlFromLiveUpdate('chat-1', { ...matching, version: 3 });
				conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
					...emptyControl(),
					version: 4,
				});

				expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
				deps.composerState.inputText = 'Synthetic follow-up on the original agent';
				mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
				expect(await controller.submitForChat('chat-1')).toBe('accepted');
				expect(mockCreateQueuedInput.mock.lastCall?.[0].handoff).toBeUndefined();
			},
		);

		it('runs an idle chat on the pick without same-agent overrides', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const pending = controller.pendingAgentHandoff('chat-1');
			const idle = { ...deps.sessions.byId['chat-1'], isProcessing: false, processingPhase: null };
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Start on the new agent';
			const handedOff = {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-target',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			};
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-run',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-04T00:00:00.000Z',
				chat: handedOff,
			});

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			const request = mockRunChat.mock.calls[0][0];
			expect(request.handoff).toEqual(pending?.request);
			expect(request).not.toHaveProperty('permissionConfirmation');
			for (const override of [
				'model',
				'apiProviderId',
				'modelEndpointId',
				'modelProtocol',
				'permissionMode',
				'thinkingMode',
				'agentSettings',
			])
				expect(request).not.toHaveProperty(override);
			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(handedOff);
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		const rejections = [
			{ errorCode: 'STALE_CHAT_OWNERSHIP', status: 409, stale: true },
			{ errorCode: 'VALIDATION_FAILED', status: 400, stale: false },
		] as const;

		it.each(rejections)(
			'keeps the pick and the draft after a handoff run rejected with $errorCode',
			async ({ errorCode, status, stale }) => {
				const { deps, controller } = busyController();
				pickCodex(controller);
				await flushPromises();
				const pending = controller.pendingAgentHandoff('chat-1');
				const idle = {
					...deps.sessions.byId['chat-1'],
					isProcessing: false,
					processingPhase: null,
				};
				deps.sessions.byId['chat-1'] = idle;
				deps.sessions.selectedChat = idle;
				deps.composerState.inputText = 'Start on the new agent';
				mockRunChat.mockRejectedValueOnce(new ApiError(status, 'Rejected', errorCode));

				expect(await controller.submitForChat('chat-1')).toBe('rejected');

				expect(mockRunChat).toHaveBeenCalledOnce();
				expect(mockRunChat.mock.calls[0][0].handoff).toEqual(pending?.request);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(stale ? 1 : 0);
				expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				expect(deps.composerState.inputText).toBe('Start on the new agent');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
			},
		);

		it.each(rejections)(
			'recovers the queue, the pick and the draft after a handoff message rejected with $errorCode',
			async ({ errorCode, status, stale }) => {
				const { deps, controller } = busyController();
				pickCodex(controller);
				await flushPromises();
				const pending = controller.pendingAgentHandoff('chat-1');
				deps.composerState.inputText = 'Queue on the new agent';
				mockGetChatExecutionControl.mockClear();
				mockCreateQueuedInput.mockRejectedValueOnce(new ApiError(status, 'Rejected', errorCode));

				expect(await controller.submitForChat('chat-1')).toBe('rejected');

				expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
				expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toEqual(pending?.request);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(stale ? 1 : 0);
				expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				expect(deps.composerState.inputText).toBe('Queue on the new agent');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
				if (stale) expect(mockGetChatExecutionControl).toHaveBeenCalledWith('chat-1');
				else expect(mockGetChatExecutionControl).not.toHaveBeenCalled();
			},
		);

		it.each(['run', 'queue'] as const)(
			'refreshes the chat list after a stale background %s message without touching the selected composer',
			async (route) => {
				const { deps } = createDeps(createRunningChat({ isProcessing: true }));
				const background = createRunningChat({ id: 'chat-2', isProcessing: route === 'queue' });
				deps.sessions.byId[background.id] = background;
				deps.composerState.inputText = 'Selected draft';
				const stale = new ApiError(409, 'Ownership changed', 'STALE_CHAT_OWNERSHIP');
				if (route === 'queue') mockCreateQueuedInput.mockRejectedValueOnce(stale);
				else mockRunChat.mockRejectedValueOnce(stale);
				const controller = new ConversationSessionController(deps);

				expect(await controller.submitForChat('chat-2', 'Background message')).toBe('rejected');

				expect(mockRunChat).toHaveBeenCalledTimes(route === 'run' ? 1 : 0);
				expect(mockCreateQueuedInput).toHaveBeenCalledTimes(route === 'queue' ? 1 : 0);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
				expect(deps.composerState.inputText).toBe('Selected draft');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-2',
					'error',
					expect.any(String),
				);
			},
		);

		it('queues a steer-preferred submission with the pick instead of steering', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Steer-shortcut text';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					handoff: expect.objectContaining({ expectedAgentOwnershipEpoch: 'epoch-1' }),
				}),
			);
		});

		it.each(['accepted', 'busy'])(
			'sends an idle selection with a remembered bypass mode without a review: %s',
			async (outcome) => {
				const chat = createRunningChat();
				const { deps } = createDeps(chat);
				const controller = new ConversationSessionController({
					...deps,
					getExecutionDefaults: (id) => ({
						...deps.getExecutionDefaults(id),
						permissionMode: 'bypassPermissions',
					}),
				});
				controller.handleChatSwitchIfChanged(chat.id);
				if (outcome === 'busy')
					mockHandoffChat.mockRejectedValueOnce(
						new ApiError(409, 'Busy', 'AGENT_HANDOFF_REQUIRES_IDLE'),
					);
				pickCodex(controller);
				await vi.waitFor(() => expect(controller.isDirectAdmissionPending(chat.id)).toBe(false));
				expect(mockHandoffChat).toHaveBeenCalledOnce();
				const request = mockHandoffChat.mock.calls[0][0];
				expect(request.handoff.target).toMatchObject({
					agentId: 'codex',
					permissionMode: 'bypassPermissions',
				});
				expect(request).not.toHaveProperty('permissionConfirmation');
				const pending = controller.pendingAgentHandoff(chat.id);
				if (outcome === 'busy') {
					expect(pending?.request.target.permissionMode).toBe('bypassPermissions');
					expect(pending?.selection.permissionMode).toBe('bypassPermissions');
				} else expect(pending).toBeNull();
				expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			},
		);

		it('defers a pick that the server finds busy after a local idle check', async () => {
			const { deps } = createDeps(createRunningChat());
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			mockHandoffChat.mockRejectedValueOnce(
				new ApiError(409, 'Synthetic busy rejection', 'AGENT_HANDOFF_REQUIRES_IDLE'),
			);
			pickCodex(controller);
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it('keeps the next pick when an earlier turn reaches it before an intervening switch', async () => {
			const { deps, controller } = busyController();
			const back = switchingEntry('claude', { model: 'sonnet', projectPath: '/workspace/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex'), back] }),
			);
			pickCodex(controller);
			const moved = createRunningChat({
				isProcessing: true,
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-2',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			});
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [back] }),
			);
			controller.reconcileDisplayedSelection();
			expect(controller.pendingAgentHandoff('chat-1')?.selection.agentId).toBe('codex');
			deps.composerState.inputText = 'After the intervening turn';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0]).toMatchObject({
				handoff: { expectedAgentOwnershipEpoch: 'epoch-2', target: { agentId: 'codex' } },
				expectedQueueDestination: { agentId: 'claude', tailEntryId: back.id },
			});
		});

		it.each(['model', 'executor'] as const)(
			'returns across executors via the %s picker',
			async (source) => {
				const { deps, controller } = busyController();
				await pickRemoteClaude(controller);
				controller.reconcileDisplayedSelection();
				expect(deps.agentState.executorId).toBe(remoteExecutorId);
				controller.handleModelSelectionChange({
					executorId: 'local',
					agentId: 'claude',
					modelValue: 'opus',
					source,
				});
				await flushPromises();
				expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
				if (source === 'model') {
					expect(mockUpdateChatModel).toHaveBeenCalledWith(
						expect.objectContaining({ model: 'opus' }),
					);
				} else {
					expect(mockUpdateChatModel).not.toHaveBeenCalled();
				}
			},
		);

		it('keeps an editor draft off a different queue tail or a different durable owner', async () => {
			const { deps, controller } = busyController();
			const local = {
				agentId: 'claude',
				model: 'sonnet',
				executorId: 'local',
				projectPath: '/workspace/project',
			};
			const remote = {
				agentId: 'codex',
				model: 'gpt-5.5',
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			};
			const tail = { ...switchingEntry('codex'), owner: remote };
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [tail] }),
			);
			await expect(
				controller.createQueueEntryForChat('chat-1', 'saved local draft', local),
			).rejects.toMatchObject({ status: 409, errorCode: 'STALE_CHAT_OWNERSHIP' });
			deps.conversationUi.getExecutionControl.mockReturnValue(emptyControl());
			await expect(
				controller.createQueueEntryForChat('chat-1', 'saved remote draft', remote),
			).rejects.toMatchObject({ status: 409, errorCode: 'STALE_CHAT_OWNERSHIP' });
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();

			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [tail] }),
			);
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			await controller.createQueueEntryForChat('chat-1', 'same remote destination', remote);
			expect(mockCreateQueuedInput.mock.calls[0][0].expectedQueueDestination).toEqual({
				agentId: remote.agentId,
				executorId: remote.executorId,
				projectPath: remote.projectPath,
				tailEntryId: tail.id,
			});
		});

		it('keeps a pick across an ownership change and sends it against the current epoch', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const moved = { ...deps.sessions.byId['chat-1'], agentOwnershipEpoch: 'epoch-2' };
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.agentState.agentId).toBe('codex');
			deps.composerState.inputText = 'Still meant for Codex';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toMatchObject({
				expectedAgentOwnershipEpoch: 'epoch-2',
				target: { agentId: 'codex' },
			});
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('retires a pending pick after a lost direct reply when its destination takes ownership', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const idle = createRunningChat();
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Start with the new agent';
			mockRunChat.mockRejectedValue(new TypeError('connection closed'));
			expect(await controller.submitForChat('chat-1')).toBe('unknown');
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

			const moved = createRunningChat({
				agentId: 'codex',
				agentOwnershipEpoch: 'epoch-2',
				model: 'gpt-5.5',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				isProcessing: true,
			});
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			controller.handleChatSwitchIfChanged('chat-1');
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
			deps.composerState.inputText = 'Continue on this owner';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toBeUndefined();
		});

		it('keeps settings editable when only pins for the current selection remain', () => {
			const { deps, controller } = busyController();
			const head = switchingEntry('claude', { model: 'sonnet', projectPath: '/workspace/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [head] }),
			);
			controller.reconcileDisplayedSelection();

			expect(controller.executionSettingsLocked('chat-1')).toBe(false);
			expect(deps.agentState.agentSettings).toEqual(deps.sessions.selectedChat?.agentSettings);
		});

		it.each(['turn', 'steer'] as const)(
			'restores settings for a paused %s without sending to the hidden queue tail',
			async (kind) => {
				const { deps, controller } = busyController({ isProcessing: false });
				const head = switchingEntry('claude', { model: 'opus', projectPath: '/workspace/project' });
				head.kind = kind;
				const tail = switchingEntry('codex');
				deps.conversationUi.getExecutionControl.mockReturnValue(
					controlWithQueue({
						entries: [head, tail],
						pause: {
							kind: 'queued-turn-failed',
							entryId: head.id,
							id: 'pause',
							pausedAt: head.createdAt,
						},
					}),
				);
				controller.reconcileDisplayedSelection();
				expect(controller.executionSettingsLocked('chat-1')).toBe(false);
				expect(deps.agentState).toMatchObject({ agentId: 'claude', model: 'sonnet' });
				deps.composerState.inputText = 'Keep this draft';
				expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(deps.composerState.inputText).toBe('Keep this draft');
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				await flushPromises();
				expect(mockUpdateChatModel).toHaveBeenCalledWith(
					expect.objectContaining({ model: 'opus' }),
				);
			},
		);

		it.each(['pending', 'queued'] as const)(
			'keeps a %s selection on late durable model confirmation',
			async (kind) => {
				const { deps, controller, showCodexSwitch } = busyController();
				deps.sessions.patchChat.mockImplementation(
					(chatId: string, patch: Partial<ChatSessionRecord>) => {
						Object.assign(deps.sessions.byId[chatId], patch);
					},
				);
				const response = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
				mockUpdateChatModel.mockReturnValueOnce(response.promise);
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				await flushPromises();
				expect(deps.sessions.byId['chat-1'].model).toBe('opus');
				showCodexSwitch(kind);
				response.resolve({
					success: true,
					chatId: 'chat-1',
					model: 'opus',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				});
				await deps.sessions.settingsMutations.pendingFor('chat-1');
				expect(deps.sessions.byId['chat-1'].model).toBe('opus');
				expect(deps.agentState).toMatchObject({ agentId: 'codex', model: 'gpt-5.5' });
			},
		);

		it('applies the chosen model when returning to the durable agent', async () => {
			const { controller } = busyController();
			pickCodex(controller);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
			await flushPromises();
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
			expect(mockUpdateChatModel).toHaveBeenCalledWith(
				expect.objectContaining({
					chatId: 'chat-1',
					expectedAgentOwnershipEpoch: 'epoch-1',
					model: 'opus',
				}),
			);
		});

		it('normalizes thinking mode when changing a pending model', () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			controller.handleThinkingModeChange('high');
			controller.reconcileDisplayedSelection();
			expect(deps.agentState.thinkingMode).toBe('high');
			deps.modelCatalog.getThinkingModes.mockReturnValue(['none']);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5-mini' });
			expect(controller.pendingAgentHandoff('chat-1')?.request.target).toMatchObject({
				model: 'gpt-5.5-mini',
				thinkingMode: 'none',
			});
		});

		it('queues Ctrl+Enter when a pinned tail differs only in permission mode', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('claude', {
				model: 'sonnet',
				projectPath: '/workspace/project',
				permissionMode: 'plan',
			});
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.reconcileDisplayedSelection();
			deps.composerState.inputText = 'Use the pinned plan mode';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					expectedQueueDestination: expect.objectContaining({ tailEntryId: entry.id }),
				}),
			);
		});

		it('queues a steer-preferred submission behind a queued switch instead of steering', async () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			deps.composerState.inputText = 'Meant for the queued agent';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		});

		it('keeps another chat pick across chat switches', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const other = createRunningChat({
				id: 'chat-2',
				agentId: 'amp',
				model: 'smart',
				agentSettings: { ownerId: 'amp', schemaVersion: 1, values: {} },
			});
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handleChatSwitchIfChanged(other.id);
			expect(deps.agentState.agentId).toBe('amp');

			deps.sessions.selectedChatId = 'chat-1';
			deps.sessions.selectedChat = deps.sessions.byId['chat-1'];
			controller.handleChatSwitchIfChanged('chat-1');

			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(deps.agentState.agentId).toBe('codex');
		});

		it('shows the last queued switch target and locks its settings', () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState.agentId).toBe('codex');
			expect(controller.executionSettingsLocked('chat-1')).toBe(true);
			controller.handlePermissionModeChange('plan');
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5-mini' });
			expect(updateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'info',
				m.chat_notice_queued_agent_settings_locked(),
			);

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'sonnet' });
			controller.handleChatSwitchIfChanged('chat-1');
			expect(controller.pendingAgentHandoff('chat-1')?.request.target.agentId).toBe('claude');
			expect(controller.executionSettingsLocked('chat-1')).toBe(false);
			expect(deps.agentState.agentId).toBe('claude');
		});

		it('shows the endpoint and settings a queued owner will run with', () => {
			const { deps, controller } = busyController();
			const agentSettings = { ownerId: 'codex', schemaVersion: 1, values: { effort: 'high' } };
			const entry = switchingEntry('codex', {
				apiProviderId: 'provider-1',
				modelEndpointId: 'endpoint-1',
				permissionMode: 'plan',
				thinkingMode: 'high',
				agentSettings,
			});
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);

			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState).toMatchObject({
				agentId: 'codex',
				permissionMode: 'plan',
				thinkingMode: 'high',
				agentSettings,
			});
			expect(deps.agentState.setModelSelection).toHaveBeenLastCalledWith(
				expect.objectContaining({ apiProviderId: 'provider-1', modelEndpointId: 'endpoint-1' }),
			);
		});

		it('rejects edits to a pick while a submission carrying it is in flight', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const queued = deferred<ReturnType<typeof queuedResponse>>();
			mockCreateQueuedInput.mockReturnValueOnce(queued.promise);
			deps.composerState.inputText = 'Carry the pick';
			const submission = controller.submitForChat('chat-1');
			await vi.waitFor(() => expect(mockCreateQueuedInput).toHaveBeenCalledOnce());

			expect(controller.executionSettingsLocked('chat-1')).toBe(true);
			controller.handlePermissionModeChange('plan');

			expect(controller.pendingAgentHandoff('chat-1')?.selection.permissionMode).toBe('default');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'info',
				m.chat_notice_queued_agent_settings_locked(),
			);
			queued.resolve(queuedResponse());
			expect(await submission).toBe('accepted');
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('rechecks the handoff folder when a run carrying it finds the project unavailable', async () => {
			const { deps, controller } = busyController();
			await pickRemoteClaude(controller);
			const idle = { ...deps.sessions.byId['chat-1'], isProcessing: false, processingPhase: null };
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Run on the worker';
			mockRunChat.mockRejectedValueOnce(
				new ApiError(409, 'Synthetic unavailable project', 'PROJECT_UNAVAILABLE'),
			);

			expect(await controller.submitForChat('chat-1')).toBe('rejected');

			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'path',
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			});
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
		});

		it('defers a pick confirmed while a direct send is still being admitted', async () => {
			const { deps } = createDeps(createRunningChat());
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			controller.handleModelSelectionChange({
				executorId: remoteExecutorId,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			expect(controller.executorHandoff.target?.executorId).toBe(remoteExecutorId);
			const run = deferred<Awaited<ReturnType<typeof runChat>>>();
			mockRunChat.mockReturnValueOnce(run.promise);
			deps.composerState.inputText = 'Direct send';
			const submission = controller.submitForChat('chat-1');
			await vi.waitFor(() => expect(mockRunChat).toHaveBeenCalledOnce());

			await controller.executorHandoff.confirm('/worker/project');
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());

			expect(controller.pendingAgentHandoff('chat-1')?.request.target).toMatchObject({
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			});
			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			run.resolve({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-run',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-04T00:00:00.000Z',
			});
			expect(await submission).toBe('accepted');
		});

		it('queues a message behind a switch to an offline executor instead of dropping it', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex', { executorId: remoteExecutorId });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			deps.canSubmitToExecutor.mockImplementation((executorId) => executorId === 'local');
			controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.agentState.executorId).toBe(remoteExecutorId);
			expect(controller.inheritsQueuedOwner('chat-1')).toBe(true);
			deps.composerState.inputText = 'Run when the worker is back';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ content: 'Run when the worker is back' }),
			);
		});

		it('gates a queued message carrying a pick on the pick target executor', async () => {
			const { deps, controller } = busyController();
			await pickRemoteClaude(controller);
			controller.reconcileDisplayedSelection();
			deps.canSubmitToExecutor.mockImplementation((executorId) => executorId === 'local');
			deps.composerState.inputText = 'Needs the worker now';

			expect(controller.inheritsQueuedOwner('chat-1')).toBe(false);
			expect(await controller.submitForChat('chat-1')).toBe('no-op');
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Needs the worker now');
		});

		it('refreshes a queued model value when its executor catalog becomes available', () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex');
			entry.owner = {
				agentId: 'codex',
				executorId: 'remote',
				projectPath: '/repo',
				model: 'gpt-5.5',
				modelEndpointId: 'endpoint',
			};
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.reconcileDisplayedSelection();
			expect(deps.agentState.model).toBe('gpt-5.5');

			deps.modelCatalog.selectionValueFor.mockReturnValue('endpoint/gpt-5.5');
			controller.reconcileDisplayedSelection();

			expect(deps.agentState.model).toBe('endpoint/gpt-5.5');
			expect(deps.agentState.modelEndpointId).toBe('endpoint');
			expect(controller.displayedSelection('chat-1')?.model).toBe('gpt-5.5');
		});

		it('keeps the displayed queued owner across equivalent queue updates', () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			const applied = deps.agentState.setModelSelection.mock.calls.length;

			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({
					entries: [switchingEntry('codex'), { ...switchingEntry('codex'), id: 'entry-2' }],
				}),
			);
			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState.setModelSelection).toHaveBeenCalledTimes(applied);
		});

		it('keeps a newer pick when a receipt for the same destination arrives', async () => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const conversationUi = new ConversationUiState();
			const controller = new ConversationSessionController({ ...deps, conversationUi });
			controller.handleChatSwitchIfChanged('chat-1');
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Earlier uncertain handoff';
			mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
			mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
			expect(await controller.submitForChat('chat-1')).toBe('unknown');
			const handoffMessageId = mockCreateQueuedInput.mock.lastCall?.[0].clientMessageId;
			controller.handlePermissionModeChange('plan');
			const newer = controller.pendingAgentHandoff('chat-1');
			expect(newer?.request.target.permissionMode).toBe('plan');
			const entry = switchingEntry('codex');
			conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
				...controlWithQueue({ entries: [{ ...entry, handoffMessageId }] }),
				version: 3,
			});
			expect(controller.pendingAgentHandoff('chat-1')).toBe(newer);
		});

		it('keeps the draft and attachments if the captured queue destination changes', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex', { projectPath: '/queued/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			deps.composerState.inputText = 'Compose for the queued executor';
			const attachment = new File(['synthetic'], 'attachment.png', { type: 'image/png' });
			deps.composerState.images = [attachment];
			mockCreateQueuedInput.mockRejectedValueOnce(
				new ApiError(409, 'Queue destination changed', 'STALE_CHAT_OWNERSHIP'),
			);
			expect(await controller.submitForChat('chat-1')).toBe('rejected');
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					expectedAgentOwnershipEpoch: 'epoch-1',
					expectedQueueDestination: {
						agentId: 'codex',
						executorId: 'local',
						projectPath: '/queued/project',
						tailEntryId: entry.id,
					},
				}),
			);
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Compose for the queued executor');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
		});
	});

	describe('pending settings recovery model repair', () => {
		const base = { chatId: 'chat-1', expectedAgentOwnershipEpoch: 'epoch-1' };
		const combinedGuard = { ifSettingsRecoveryPending: true };
		const routeB = {
			model: 'model-b',
			apiProviderId: 'provider-b',
			modelEndpointId: 'endpoint-b',
			modelProtocol: 'openai-compatible' as const,
		};
		const routeC = {
			...routeB,
			model: 'model-c',
			apiProviderId: 'provider-c',
			modelEndpointId: 'endpoint-c',
		};
		const routes: Record<string, ResolvedModelSelection> = {
			[routeB.model]: routeB,
			[routeC.model]: routeC,
		};
		const mockUpdateExecutionSettings = vi.mocked(updateExecutionSettings);

		function setup() {
			const chat = createRunningChat();
			const { deps } = createDeps(chat);
			deps.sessions.patchChat.mockImplementation(
				(chatId: string, patch: Partial<ChatSessionRecord>) => {
					Object.assign(deps.sessions.byId[chatId], patch);
				},
			);
			deps.modelCatalog.selectionFor.mockImplementation(
				(_agentId, model) =>
					routes[model] ?? {
						model,
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
			);
			mockUpdateChatModel.mockReset();
			mockUpdateChatModel.mockResolvedValue({ success: true, chatId: 'chat-1', ...routeB });
			mockUpdateExecutionSettings.mockReset();
			mockUpdateExecutionSettings.mockResolvedValue({
				success: true,
				chatId: 'chat-1',
				permissionMode: 'default',
				agentSettings: chat.agentSettings,
			});
			return { deps, controller: new ConversationSessionController(deps) };
		}

		async function settle(deps: SessionControllerDeps, chatId = 'chat-1') {
			await deps.sessions.settingsMutations.pendingFor(chatId);
			await flushPromises();
		}

		it('repairs with one model PATCH on the next explicit mode without automatic resubmission', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({ ...base, ...routeB });
			expect(mockRunChat).not.toHaveBeenCalled();

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.sessions.byId['chat-1']).toMatchObject({
				...routeB,
				permissionMode: 'acceptEdits',
			});
		});

		it('does not retain a model pick rejected with ordinary SESSION_BUSY', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Busy', 'SESSION_BUSY', undefined, true),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it.each(['accepted', 'rejected'] as const)(
			'clears the retained route on a superseding model pick (%s)',
			async (outcome) => {
				const { deps, controller } = setup();
				mockUpdateChatModel.mockRejectedValueOnce(
					new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
				);
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
				await settle(deps);

				if (outcome === 'accepted')
					mockUpdateChatModel.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
				else mockUpdateChatModel.mockRejectedValueOnce(new ApiError(409, 'Busy', 'SESSION_BUSY'));
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
				await settle(deps);

				controller.handlePermissionModeChange('plan');
				await settle(deps);
				expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
				expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
					...base,
					permissionMode: 'plan',
				});
				expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			},
		);

		it('clears the retained route when the ownership epoch changes', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			deps.sessions.byId['chat-1'].agentOwnershipEpoch = 'epoch-2';
			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				expectedAgentOwnershipEpoch: 'epoch-2',
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('does not apply a retained route when another chat changes permission mode', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			const other = createRunningChat({ id: 'chat-2' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps, other.id);

			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				chatId: 'chat-2',
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('repairs B and consumes it when mode is chosen before a deferred 409 settles', async () => {
			const { deps, controller } = setup();
			const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel.mockReturnValueOnce(pending.promise);
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-after-repair',
				chatId: 'chat-1',
				turnId: 'turn-after-repair',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('bypassPermissions');
			deps.composerState.inputText = 'Send after repair';
			const send = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();

			pending.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			expect(await send).toBe('accepted');
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'bypassPermissions',
			});
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockRunChat).toHaveBeenCalledOnce();

			controller.handlePermissionModeChange('plan');
			await settle(deps);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'plan',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
		});

		it.each(['held', 'in-flight'] as const)(
			'clears model B when a superseding local pick is rejected locally (%s)',
			async (stage) => {
				const { deps, controller } = setup();
				deps.modelCatalog.isLocalModel.mockImplementation(
					(_agentId?: string, model?: string) => model === 'local-c',
				);
				const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
				if (stage === 'held')
					mockUpdateChatModel.mockRejectedValueOnce(
						new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
					);
				else mockUpdateChatModel.mockReturnValueOnce(pending.promise);

				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
				if (stage === 'held') await settle(deps);

				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'local-c' });
				expect(mockUpdateChatModel).toHaveBeenCalledOnce();
				if (stage === 'in-flight') {
					pending.reject(
						new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
					);
					await settle(deps);
				}

				controller.handlePermissionModeChange('acceptEdits');
				await settle(deps);
				expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
				expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
					...base,
					permissionMode: 'acceptEdits',
				});
				expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
			},
		);

		it('repairs superseding model C rather than B when C and mode X queue behind another request', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			const busy = deferred<Awaited<ReturnType<typeof updateExecutionSettings>>>();
			mockUpdateExecutionSettings.mockReturnValueOnce(busy.promise);
			controller.handleThinkingModeChange('high');
			mockUpdateChatModel
				.mockRejectedValueOnce(
					new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
				)
				.mockResolvedValueOnce({
					success: true,
					chatId: 'chat-1',
					...routeC,
					permissionMode: 'plan',
				});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			controller.handlePermissionModeChange('plan');
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();

			busy.resolve({
				success: true,
				chatId: 'chat-1',
				thinkingMode: 'high',
				agentSettings: deps.sessions.byId['chat-1'].agentSettings,
			});
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(3);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeC,
				...combinedGuard,
				permissionMode: 'plan',
			});
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
		});

		it('drops the retained route when the saved permission mode changes externally', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);

			deps.sessions.byId['chat-1'].permissionMode = 'manualBypass';
			controller.handlePermissionModeChange('plan');
			await settle(deps);

			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({ ...base, permissionMode: 'plan' });
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(1);
		});

		it('sends delayed Default against confirmed B so a queued send never runs in saved bypass', async () => {
			const { deps, controller } = setup();
			deps.sessions.byId['chat-1'].permissionMode = 'bypassPermissions';
			const delayedB = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-send',
				chatId: 'chat-1',
				turnId: 'turn-send',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('default');
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			deps.composerState.inputText = 'Send after settings';
			const send = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();

			delayedB.resolve({
				success: true,
				chatId: 'chat-1',
				...routeB,
				permissionMode: 'bypassPermissions',
			});
			expect(await send).toBe('accepted');
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'default',
			});
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');
		});

		it('blocks a waiting send when the mode write fails even though superseding C succeeds', async () => {
			const { deps, controller } = setup();
			deps.sessions.byId['chat-1'].permissionMode = 'bypassPermissions';
			const delayedB = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-1', ...routeC });
			mockUpdateExecutionSettings.mockRejectedValueOnce(
				new ApiError(409, 'Busy', 'SESSION_BUSY', undefined, true),
			);
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-send',
				chatId: 'chat-1',
				turnId: 'turn-send',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('default');
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });
			deps.composerState.inputText = 'Send after settings';
			const send = controller.submitForChat('chat-1');

			delayedB.resolve({
				success: true,
				chatId: 'chat-1',
				...routeB,
				permissionMode: 'bypassPermissions',
			});

			expect(await send).toBe('rejected');
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
			expect(mockRunChat).not.toHaveBeenCalled();
		});

		it('keeps chat 1 delayed recovery when chat 2 picks a model before the refusal arrives', async () => {
			const { deps, controller } = setup();
			const delayedB = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
			mockUpdateChatModel
				.mockReturnValueOnce(delayedB.promise)
				.mockResolvedValueOnce({ success: true, chatId: 'chat-2', ...routeC });

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			const other = createRunningChat({ id: 'chat-2' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeC.model });

			deps.sessions.selectedChatId = 'chat-1';
			deps.sessions.selectedChat = deps.sessions.byId['chat-1'];
			delayedB.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			await settle(deps, 'chat-1');
			await settle(deps, other.id);

			controller.handlePermissionModeChange('acceptEdits');
			await settle(deps, 'chat-1');

			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(3);
			expect(mockUpdateChatModel).toHaveBeenNthCalledWith(2, {
				chatId: 'chat-2',
				expectedAgentOwnershipEpoch: 'epoch-1',
				...routeC,
			});
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'acceptEdits',
			});
		});

		it('applies queued Bypass then Default after a delayed recovery refusal repairs to B', async () => {
			const { deps, controller } = setup();
			const delayedB = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
			const delayedList = deferred<void>();
			mockUpdateChatModel.mockReturnValueOnce(delayedB.promise);
			deps.sessions.quietRefreshChats.mockImplementationOnce(() =>
				delayedList.promise.then(() => undefined),
			);

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			controller.handlePermissionModeChange('bypassPermissions');
			controller.handlePermissionModeChange('default');
			expect(deps.sessions.byId['chat-1'].model).toBe(routeB.model);

			delayedB.reject(new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'));
			await flushPromises();
			expect(mockUpdateChatModel).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();

			delayedList.resolve();
			await settle(deps);

			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'bypassPermissions',
			});
			expect(mockUpdateExecutionSettings).toHaveBeenCalledOnce();
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'default',
			});
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');
		});

		it('refuses a queued mode after a lost combined repair reply marks the route uncertain', async () => {
			const { deps, controller } = setup();
			mockUpdateChatModel.mockRejectedValueOnce(
				new ApiError(409, 'Select a permission mode', 'SETTINGS_RECOVERY_REQUIRED'),
			);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: routeB.model });
			await settle(deps);
			expect(deps.sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
			expect(deps.sessions.byId['chat-1'].model).toBe('sonnet');

			const refreshStarted = deferred<void>();
			const refresh = deferred<void>();
			deps.sessions.quietRefreshChats.mockImplementationOnce(async () => {
				refreshStarted.resolve();
				await refresh.promise;
				Object.assign(deps.sessions.byId['chat-1'], { ...routeB, permissionMode: 'default' });
			});
			mockUpdateChatModel.mockRejectedValueOnce(new TypeError('Synthetic lost reply'));
			controller.handlePermissionModeChange('default');
			await refreshStarted.promise;
			expect(deps.sessions.byId['chat-1'].model).toBe('sonnet');
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('default');

			controller.handlePermissionModeChange('bypassPermissions');
			const batch = deps.sessions.settingsMutations.pendingFor('chat-1');
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);

			refresh.resolve();
			expect(await batch).toBe(false);
			await settle(deps);
			expect(deps.sessions.settingsMutations.pendingFor('chat-1')).toBeNull();
			expect(mockUpdateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(mockUpdateChatModel).toHaveBeenLastCalledWith({
				...base,
				...routeB,
				...combinedGuard,
				permissionMode: 'default',
			});
			expect(deps.sessions.byId['chat-1']).toMatchObject({
				model: routeB.model,
				permissionMode: 'default',
			});

			mockUpdateExecutionSettings.mockResolvedValueOnce({
				success: true,
				chatId: 'chat-1',
				permissionMode: 'acceptEdits',
				agentSettings: deps.sessions.byId['chat-1'].agentSettings,
			});
			controller.handlePermissionModeChange('acceptEdits');
			expect(await deps.sessions.settingsMutations.pendingFor('chat-1')).toBe(true);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledTimes(1);
			expect(mockUpdateExecutionSettings).toHaveBeenCalledWith({
				...base,
				permissionMode: 'acceptEdits',
			});
			expect(mockUpdateChatModel).toHaveBeenCalledTimes(2);
			expect(deps.sessions.byId['chat-1'].permissionMode).toBe('acceptEdits');
		});
	});

describe('literal response choices share session admission', () => {
	const acceptedRun = {
		success: true,
		commandType: 'run',
		clientRequestId: 'choice',
		chatId: 'chat-1',
		turnId: 'turn',
		status: 'accepted',
		acceptedAt: '2026-01-01T00:00:00Z',
	} satisfies Awaited<ReturnType<typeof runChat>>;
	beforeEach(() => {
		mockRunChat.mockResolvedValue(acceptedRun);
		vi.mocked(updateExecutionSettings).mockReset();
	});
	function choice(controller: ConversationSessionController) {
		const entries = [{ ordinal: 1, message: new AssistantMessage('2026-01-01T00:00:00Z', 'Which command do you prefer?\n- /clear\n- Continue') }];
		const transcript = { entries, transcriptViewId: 'generation-1', hasLaterMessages: false, excludedResendOrdinals: [7] } satisfies ChoiceTranscript;
		const question = composerQuestion(entries, [], { isProcessing: false, hasLaterMessages: false });
		if (question?.kind !== 'plain') throw new Error('Expected choice');
		const key = composerQuestionKey(question, 'chat-1', 'generation-1');
		const send = () => controller.choices.submit({ chatId: 'chat-1', transcriptViewId: 'generation-1', questionKey: key, answers: [{ questionId: question.questions[0].id, selectedOptionIds: ['option-1'] }], transcript, isCurrent: () => true, clearResendExclusions: vi.fn() });
		return { send, transcript, key };
	}
	it.each(['accepted', 'rejected'] as const)('waits for a pending model update: %s', async outcome => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
		mockUpdateChatModel.mockReturnValueOnce(pending.promise);
		deps.composerState.inputText = 'Keep my draft';
		const attachment = new File(['generic'], 'generic.txt');
		deps.composerState.images = [attachment];
		controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
		const { send } = choice(controller);
		const submission = send();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(await send()).toBe(false);
		expect(await controller.submitForChat('chat-1')).toBe('no-op');
		if (outcome === 'accepted') pending.resolve({ success: true, chatId: 'chat-1', model: 'opus' });
		else pending.reject(new ApiError(400, 'Rejected', 'VALIDATION_FAILED'));
		expect(await submission).toBe(outcome === 'accepted');
		expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
		if (outcome === 'accepted') expect(mockRunChat).toHaveBeenCalledWith(expect.objectContaining({ command: '/clear', expectedAgentOwnershipEpoch: 'epoch-1' }));
		expect(deps.composerState.inputText).toBe('Keep my draft');
		expect(deps.composerState.images).toEqual([attachment]);
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
	});
	it('waits for a model update started by a previous controller before sending a choice', async () => {
		const { deps } = createDeps();
		const previous = new ConversationSessionController(deps);
		const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
		mockUpdateChatModel.mockReturnValueOnce(pending.promise);
		previous.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
		const current = new ConversationSessionController(deps);
		const submission = choice(current).send();
		expect(current.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(mockRunChat).not.toHaveBeenCalled();
		pending.resolve({ success: true, chatId: 'chat-1', model: 'opus' });
		expect(await submission).toBe(true);
		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(current.isDirectAdmissionPending('chat-1')).toBe(false);
	});
	it('waits for serialized thinking and permission changes before dispatch', async () => {
		const { deps } = createDeps(createRunningChat({ permissionMode: 'bypassPermissions' }));
		const controller = new ConversationSessionController(deps);
		const thinking = deferred<Awaited<ReturnType<typeof updateExecutionSettings>>>();
		const permission = deferred<Awaited<ReturnType<typeof updateExecutionSettings>>>();
		vi.mocked(updateExecutionSettings).mockReturnValueOnce(thinking.promise).mockReturnValueOnce(permission.promise);
		controller.handleThinkingModeChange('high');
		controller.handlePermissionModeChange('default');
		const submission = choice(controller).send();
		expect(mockRunChat).not.toHaveBeenCalled();
		thinking.resolve({ success: true, chatId: 'chat-1', thinkingMode: 'high', agentSettings: deps.agentState.agentSettings });
		await vi.waitFor(() => expect(updateExecutionSettings).toHaveBeenCalledTimes(2));
		expect(mockRunChat).not.toHaveBeenCalled();
		permission.resolve({ success: true, chatId: 'chat-1', permissionMode: 'default', agentSettings: deps.agentState.agentSettings });
		expect(await submission).toBe(true);
		expect(mockRunChat).toHaveBeenCalledOnce();
	});
	it.each(['saved', 'failed', 'question replaced'] as const)('waits for a pending Script permission change: %s', async outcome => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		const policy = deferred<void>();
		const settled = trackScriptPolicyWrite('chat-1', policy.promise);
		const { send, transcript } = choice(controller);
		const submission = send();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		await flushPromises();
		expect(mockRunChat).not.toHaveBeenCalled();
		if (outcome === 'question replaced') transcript.transcriptViewId = 'replacement';
		if (outcome === 'failed') policy.reject(new Error('Synthetic policy save failure'));
		else policy.resolve();
		expect(await settled).toBe(outcome !== 'failed');
		expect(await submission).toBe(outcome === 'saved');
		expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'saved' ? 1 : 0);
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
	});
	it('rejects a choice while an ownership handoff is pending', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		const pending = deferred<Awaited<ReturnType<typeof handoffChat>>>();
		mockHandoffChat.mockReturnValueOnce(pending.promise);
		controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(await choice(controller).send()).toBe(false);
		expect(mockRunChat).not.toHaveBeenCalled();
		pending.resolve({ success: true, chatId: 'chat-1', chat: { ...createServerEntry('chat-1'), agentId: 'codex', agentOwnershipEpoch: 'next' } });
		await vi.waitFor(() => expect(controller.isDirectAdmissionPending('chat-1')).toBe(false));
	});
	it('settles queue refresh before choosing queue admission', async () => {
		const { deps } = createDeps();
		const setExecutionControlFromLiveUpdate = vi.fn();
		vi.spyOn(deps.conversationUi, 'captureExecutionResponse').mockReturnValue({
			...deps.conversationUi, setExecutionControlFromLiveUpdate,
		} satisfies ExecutionResponseReceiver);
		const controller = new ConversationSessionController(deps);
		const pending = deferred<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		mockGetChatExecutionControl.mockReturnValueOnce(pending.promise);
		controller.handleChatSwitch('chat-1');
		const submission = choice(controller).send();
		expect(mockRunChat).not.toHaveBeenCalled();
		const control = controlWithQueue({ pause: { id: 'pause', kind: 'manual', pausedAt: '2026-01-01T00:00:00Z' } });
		mockCreateQueuedInput.mockResolvedValueOnce({ success: true, commandType: 'queue-entry-create', clientRequestId: 'choice', chatId: 'chat-1', status: 'accepted', acceptedAt: '2026-01-01T00:00:00Z', entryId: 'queued', control });
		deps.conversationUi.setExecutionControlFromRefresh.mockImplementation(() => { deps.conversationUi.getExecutionControl.mockReturnValue(control); return true; });
		pending.resolve({ success: true, chatId: 'chat-1', control });
		expect(await submission).toBe(true);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(expect.objectContaining({ content: '/clear' }));
		expect(setExecutionControlFromLiveUpdate).toHaveBeenCalledWith('chat-1', control);
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
	});
	it.each(['view', 'owner', 'selection', 'executor'] as const)('fences a stale %s after settings settle', async change => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		const pending = deferred<Awaited<ReturnType<typeof updateChatModel>>>();
		mockUpdateChatModel.mockReturnValueOnce(pending.promise);
		controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
		const { send, transcript } = choice(controller);
		const submission = send();
		if (change === 'view') transcript.transcriptViewId = 'replacement';
		if (change === 'owner') deps.sessions.byId['chat-1'] = { ...deps.sessions.byId['chat-1'], agentOwnershipEpoch: 'replacement' };
		if (change === 'selection') deps.sessions.selectedChatId = 'other-chat';
		if (change === 'executor') deps.canSubmitToExecutor.mockReturnValue(false);
		pending.resolve({ success: true, chatId: 'chat-1', model: 'opus' });
		expect(await submission).toBe(false);
		expect(mockRunChat).not.toHaveBeenCalled();
	});
});
});
