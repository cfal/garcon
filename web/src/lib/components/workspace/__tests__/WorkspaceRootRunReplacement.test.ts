import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import {
	WorkspaceLayoutStore,
	reduceWorkspaceLayout,
} from '$lib/workspace/workspace-layout.svelte.js';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import { SurfaceFrameRegistry } from '$lib/workspace/surface-frame-registry.js';
import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import {
	chatViewSurfaceId,
	workflowRunSurface,
	type FocusOwner,
	type WorkspaceLayoutMutation,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from '$lib/workspace/surface-types.js';
import { collectWindowNodes, windowIdOfSurface } from '$lib/workspace/window-tree.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { TerminalClientSession } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import type { ChatSurfaceTransferPort } from '$lib/workspace/chat-surface-transfer.js';
import type {
	ConversationPanelPresentationPort,
	ConversationPanelRegistry,
} from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import type {
	ChatHistoryResponse,
	ChatMessagesRequest,
	TranscriptMessage,
} from '$shared/chat-view';
import type { TranscriptAnchorPage, TranscriptAnchorRequest } from '$shared/transcript-anchor-page';
import {
	isCompleteTranscriptAnchorResponse,
	isTranscriptAnchor,
	parseTranscriptAnchorResponse,
} from '$shared/transcript-anchor-page';
import { AssistantMessage, BashToolUseMessage, UserMessage } from '$shared/chat-types';
import type { ProjectTarget } from '$shared/project-resolution';
import type { GhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { WsPushEvents } from '$lib/ws/connection-types.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { terminalDisplayName } from '$lib/terminal/sessions/terminal-display-name.js';
import { findWorkspaceChatPlacement } from '$lib/workspace/placement/conversation-placement.js';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';
import { INITIAL_VISIBLE_MESSAGES } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import { panelMounts } from './ConversationPanelTestStub.svelte';
import { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';

const loadSchedules = vi.fn(async () => {});
const testContext = vi.hoisted(() => ({ current: null as Record<string, unknown> | null }));
const chatApiMocks = vi.hoisted(() => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

vi.mock('$lib/context', () => ({
	getAuth: () => ({ token: null, isAuthenticated: true }),
	getScheduledPrompts: () => ({ loadSummaryInBackground: loadSchedules }),
	getSidebarSearch: () => ({ transcript: { discardStaleTranscriptResult: vi.fn() } }),
	setTicketSourceNavigation: () => {},
	getAppShell: () => testContext.current?.appShell,
	getChatSessions: () => testContext.current?.sessions,
	getFileSessions: () => testContext.current?.fileSessions,
	getWorkflowWorkspace: () => ({ draft: () => null, run: () => null }),
	getGhCapability: () => testContext.current?.ghCapability,
	getExecutors: () => testContext.current?.executors,
	getWorkspaceContext: () =>
		({ currentTarget: null }) satisfies Pick<WorkspaceContextStore, 'currentTarget'>,
	getGitBranchActions: () => testContext.current?.gitBranchActions,
	getLocalSettings: () => testContext.current?.localSettings,
	getGitQuickSummary: () => testContext.current?.gitQuickSummary,
	getChatProcessingReconciler: () => testContext.current?.processingReconciler,
	getWs: () => ({ onMessageType: () => () => {} }) satisfies WsPushEvents,
	getConversationPanels: () => testContext.current?.conversationPanels,
	getModelCatalog: () => testContext.current?.modelCatalog,
	getNotifications: () => testContext.current?.notifications,
	getProjectResolution: () => testContext.current?.projectResolution,
	getSurfaceFrames: () => testContext.current?.surfaceFrames,
	getTerminalRegistry: () => testContext.current?.terminals,
	getBrowserTabs: () =>
		({
			hosts: [],
			hasRemoteHosts: false,
			canCreate: () => false,
			orderedTabs: [],
			executorLabel: (executorId: string) => executorId,
			tab: () => null,
		}) satisfies Pick<
			BrowserTabRegistry,
			'hosts' | 'hasRemoteHosts' | 'canCreate' | 'orderedTabs' | 'executorLabel' | 'tab'
		>,
	getWorkspaceCoordinator: () => testContext.current?.workspace,
	getWorkspaceHostGeometry: () => testContext.current?.hostGeometry,
	getConversationCommands: () => testContext.current?.conversationCommands,
	getWorkspaceWindowDnd: () => testContext.current?.windowDnd,
	getOptionalTransientLayers: () => null,
	setConversationUi: (value: unknown) => {
		if (testContext.current) testContext.current.conversationUi = value;
	},
	setConversationLifecycles: (value: unknown) => {
		if (testContext.current) testContext.current.conversationLifecycles = value;
	},
	setConversationPanels: (value: unknown) => {
		if (testContext.current) testContext.current.conversationPanels = value;
	},
}));

vi.mock('$lib/components/chat/ChatSurface.svelte', async () => ({
	default: (await import('./ChatSurfaceTestStub.svelte')).default,
}));
vi.mock('$lib/components/chat/ConversationPanel.svelte', async () => ({
	default: (await import('./ConversationPanelTestStub.svelte')).default,
}));
vi.mock('$lib/components/workspace/PortableSurfaceContent.svelte', async () => ({
	default: (await import('./SurfaceRendererTestStub.svelte')).default,
}));
vi.mock('$lib/api/chats.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/chats.js')>();
	return {
		...actual,
		getChatMessages: chatApiMocks.getChatMessages,
		getCombinedChatMessages: chatApiMocks.getCombinedChatMessages,
	};
});

const WorkspaceRoot = (await import('../WorkspaceRoot.svelte')).default;

const timestamp = '2026-12-20T00:00:00.000Z';
const EXPANDED_MESSAGE_COUNT = INITIAL_VISIBLE_MESSAGES + 20;

function expandedTranscript(): TranscriptMessage[] {
	return [
		{ ordinal: 1, message: new UserMessage(timestamp, 'Synthetic prompt 1') },
		...Array.from({ length: EXPANDED_MESSAGE_COUNT - 2 }, (_, index) => ({
			ordinal: index + 2,
			message: new BashToolUseMessage(
				timestamp,
				`synthetic-tool-${index + 2}`,
				`echo ${index + 2}`,
			),
		})),
		{
			ordinal: EXPANDED_MESSAGE_COUNT,
			message: new AssistantMessage(timestamp, 'Synthetic final answer'),
		},
	];
}

function nonCombinedPage(request: ChatMessagesRequest): ChatHistoryResponse {
	const entries = expandedTranscript();
	const limit = request.limit ?? 50;
	const lastOrdinal = entries.at(-1)!.ordinal;
	const effectiveBefore = Math.min(request.beforeOrdinal ?? lastOrdinal + 1, lastOrdinal + 1);
	const pageNewestOrdinal = effectiveBefore - 1;
	const rawContinuation = pageNewestOrdinal - limit + 1;
	const nextBeforeOrdinal = rawContinuation > 1 ? rawContinuation : null;
	const floor = nextBeforeOrdinal ?? 1;
	const windowed = entries.filter(
		(entry) => entry.ordinal >= floor && entry.ordinal <= pageNewestOrdinal,
	);
	return {
		historyState: { kind: 'complete' },
		chatId: request.chatId,
		transcriptViewId: `view-${request.chatId}`,
		messages: windowed,
		lastOrdinal,
		pageOldestOrdinal: windowed[0]?.ordinal ?? 0,
		pageNewestOrdinal,
		nextBeforeOrdinal,
		hasMore: nextBeforeOrdinal !== null,
		limit,
		resendCandidates: [],
	};
}

function combinedPage(request: TranscriptAnchorRequest): TranscriptAnchorPage {
	const entries = expandedTranscript();
	const head = entries.at(-1)!.ordinal;
	const byOrdinal = new Map(entries.map((entry) => [entry.ordinal, entry]));
	const watermark = request.watermarkOrdinal ?? head;
	const backward = request.direction === 'backward';
	const cursor = request.cursorOrdinal ?? (backward ? watermark + 1 : 0);
	let remaining = request.anchorsRemaining;
	let position = backward ? cursor - 1 : cursor + 1;
	let consumed = 0;
	const messages: TranscriptMessage[] = [];
	while (position >= 1 && position <= watermark) {
		const entry = byOrdinal.get(position);
		const anchor = entry !== undefined && isTranscriptAnchor(entry.message);
		if (anchor && remaining === 0) break;
		if (entry) messages.push(entry);
		if (anchor) remaining -= 1;
		consumed += 1;
		position += backward ? -1 : 1;
	}
	const atEdge = backward ? position === 0 : position === watermark + 1;
	const boundary = byOrdinal.get(position);
	let pageStatus: TranscriptAnchorPage['pageStatus'] = 'partial';
	if (atEdge) pageStatus = 'exhausted';
	else if (remaining === 0 && boundary && isTranscriptAnchor(boundary.message))
		pageStatus = 'complete';
	const page = parseTranscriptAnchorResponse(request, {
		chatId: request.chatId,
		transcriptViewId: `view-${request.chatId}`,
		historyState: { kind: 'complete' },
		direction: request.direction,
		lastOrdinal: head,
		watermarkOrdinal: watermark,
		anchorsRemaining: remaining,
		startOrdinal: backward ? cursor - consumed : cursor + 1,
		endOrdinal: backward ? cursor : cursor + consumed + 1,
		messages: backward ? messages.reverse() : messages,
		resendCandidates: [],
		pageStatus,
	});
	if (!isCompleteTranscriptAnchorResponse(page)) {
		throw new Error('Expected complete anchor history page');
	}
	return page;
}

function chat(id: string, title: string): ChatSessionRecord {
	return {
		id,
		parentChatId: null,
		lineage: null,
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		title,
		agentId: 'codex',
		model: 'default',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: null,
		tags: [],
	};
}

function installContext({ combineToolUseMessages }: { combineToolUseMessages: boolean }) {
	localStorage.setItem(
		LOCAL_STORAGE_KEYS.localSettings,
		JSON.stringify({ combineToolUseMessages }),
	);
	const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
	]);
	const layout = new WorkspaceLayoutStore(initial);
	const runtime: {
		currentWindowId: WorkspaceWindowId;
		focusOwner: FocusOwner;
		composerAnchorSurfaceId: ReturnType<typeof chatViewSurfaceId> | null;
	} = {
		currentWindowId: 'window-main',
		focusOwner: { kind: 'surface', surfaceId: chatViewSurfaceId('window-main') },
		composerAnchorSurfaceId: chatViewSurfaceId('window-main'),
	};
	const commit = (mutations: readonly WorkspaceLayoutMutation[]): void => {
		const next = reduceWorkspaceLayout(layout.snapshot, mutations);
		if (!layout.publish(layout.revision, next)) throw new Error('Test publication failed');
	};
	const focusSurface = vi.fn(async (surfaceId: string) => {
		const windowId = windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId);
		if (!windowId) return;
		runtime.currentWindowId = windowId;
		runtime.focusOwner = { kind: 'surface', surfaceId };
		const surface = layout.snapshot.surfaces[surfaceId];
		if (surface?.type === 'chat') {
			runtime.composerAnchorSurfaceId = surfaceId as ReturnType<typeof chatViewSurfaceId>;
			const sessions = testContext.current?.sessions as
				| {
						selectedChatId: string | null;
						selectedChat: ChatSessionRecord | null;
						byId: Record<string, ChatSessionRecord>;
				  }
				| undefined;
			if (sessions && surface.chatId) {
				sessions.selectedChatId = surface.chatId;
				sessions.selectedChat = sessions.byId[surface.chatId] ?? null;
			}
		}
		commit([{ type: 'activate-window-tab', windowId, surfaceId }]);
	});
	let chatSurfaceTransferPort: ChatSurfaceTransferPort | null = null;
	const workspace = {
		layout,
		attachmentErrors: {} as Record<string, string>,
		get currentWindowId() {
			void layout.revision;
			return runtime.currentWindowId;
		},
		get focusOwner() {
			void layout.revision;
			return runtime.focusOwner;
		},
		get composerAnchorSurfaceId() {
			void layout.revision;
			return runtime.composerAnchorSurfaceId;
		},
		get defaultWindowId() {
			return layout.defaultWindowId;
		},
		get windowCount() {
			return collectWindowNodes(layout.snapshot.desktopRoot).length;
		},
		get isChatInteractive() {
			return true;
		},
		registerChatSurfaceTransferPort: vi.fn((port: ChatSurfaceTransferPort) => {
			chatSurfaceTransferPort = port;
			return () => {
				if (chatSurfaceTransferPort === port) chatSurfaceTransferPort = null;
			};
		}),
		frameVersion: () => 0,
		windowOf: (surfaceId: string) => windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId),
		noteSurfaceFocus: vi.fn((surfaceId: string) => {
			const windowId = windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId);
			if (windowId) {
				runtime.currentWindowId = windowId;
				runtime.focusOwner = { kind: 'surface', surfaceId };
			}
			if (layout.snapshot.surfaces[surfaceId]?.type === 'chat') {
				runtime.composerAnchorSurfaceId = surfaceId as ReturnType<typeof chatViewSurfaceId>;
			}
		}),
		noteWindowChromeFocus: vi.fn((windowId: WorkspaceWindowId) => {
			runtime.currentWindowId = windowId;
		}),
		activateWindow: vi.fn(),
		beginWindowPointerInteraction: vi.fn(),
		commitWindowPointerInteraction: vi.fn(),
		releaseWindowPointerInteraction: vi.fn(),
		cancelWindowPointerInteraction: vi.fn(),
		focusSurface,
		closeSurface: vi.fn(async (surfaceId: string) => {
			commit([{ type: 'remove-surface', surfaceId }]);
			return true;
		}),
		closeWindow: vi.fn(async (windowId: WorkspaceWindowId) => {
			commit([{ type: 'close-window', windowId }]);
			return true;
		}),
		isSurfaceCloseBlocked: () => false,
		isWindowCloseBlocked: (windowId: WorkspaceWindowId) =>
			collectWindowNodes(layout.snapshot.desktopRoot).length === 1 ||
			!collectWindowNodes(layout.snapshot.desktopRoot).some((item) => item.id === windowId),
		isOtherTabsCloseBlocked: () => true,
		closeOtherTabs: vi.fn(async () => false),
		isOtherWindowsCloseBlocked: () => true,
		closeOtherWindows: vi.fn(async () => false),
		enterWindowFullscreen: vi.fn(async (windowId: WorkspaceWindowId) => {
			commit([{ type: 'set-fullscreen-window', windowId }]);
			runtime.currentWindowId = windowId;
			return true;
		}),
		toggleWindowFullscreen: vi.fn(async () => undefined),
		exitWindowFullscreen: vi.fn(async () => {
			commit([{ type: 'set-fullscreen-window', windowId: null }]);
		}),
		setPartitionRatio: vi.fn(async () => undefined),
		resolvePartitionRatioBounds: () => ({ min: 0.15, max: 0.85, adjustable: true }),
		resolveSplitAdmission: (
			targetWindowId: WorkspaceWindowId,
			edge: WorkspaceWindowEdge,
			movingSurfaceId?: string,
		) =>
			resolveUnmeasuredWorkspaceSplit(layout.snapshot, {
				targetWindowId,
				edge,
				movingSurfaceId,
			}),
		showChatInWindow: vi.fn(async (chatId: string, windowId: WorkspaceWindowId) => {
			const existing = findWorkspaceChatPlacement(layout.snapshot, chatId);
			const destinationWindowId = existing?.windowId ?? windowId;
			const surfaceId = existing?.surfaceId ?? chatViewSurfaceId(windowId);
			commit(
				existing
					? [{ type: 'activate-window-tab', windowId: destinationWindowId, surfaceId }]
					: [{ type: 'set-window-chat', windowId, chatId }],
			);
			runtime.currentWindowId = destinationWindowId;
			return surfaceId;
		}),
		openChatInNewWindow: vi.fn(),
		openSingletonAsTab: vi.fn(async () => undefined),
		terminateTerminalSession: vi.fn(async () => true),
		retryPresentation: vi.fn(async () => undefined),
		mobileBack: vi.fn(async () => undefined),
		focusChat: vi.fn(async () => undefined),
	};
	const sessionRecords: Record<string, ChatSessionRecord> = {
		'chat-a': chat('chat-a', 'Chat A'),
		'chat-b': chat('chat-b', 'Chat B'),
	};
	const sessions = new ChatSessionsStore();
	sessions.byId = sessionRecords;
	sessions.order = ['chat-a', 'chat-b'];
	sessions.isLoadingChats = false;
	sessions.selectedChatId = 'chat-a';
	const localSettings = new LocalSettingsStore();
	const projectResolution = new ProjectResolutionStore(
		vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		})),
	);
	const windowDnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);

	testContext.current = {
		hostGeometry: { size: null, attach: () => undefined },
		appShell: { isMobile: false, openNewChatDialog: vi.fn() },
		workspace,
		conversationCommands: new ConversationCommandsRegistry(),
		windowDnd,
		surfaceFrames: new SurfaceFrameRegistry(),
		fileSessions: {
			get: () => null,
			get guardRequest() {
				return null;
			},
			get overwriteRequest() {
				return null;
			},
			get thresholdRequest() {
				return null;
			},
		},
		terminals: {
			hasRemoteHosts: false,
			hosts: [{ id: 'local', label: 'Local', available: true, full: false }],
			canCreate: () => true,
			executorIdFor: () => 'local',
			executorLabel: () => 'Local',
			displayName: (metadata: { title: string | null; displaySequence: number }) =>
				terminalDisplayName(metadata, 'Local'),
			orderedSessions: [] as TerminalClientSession[],
			sessions: {} as Record<string, TerminalClientSession>,
			listStatus: 'ready',
			ensureRuntime: vi.fn(),
			reattach: vi.fn(),
			rename: vi.fn(async () => undefined),
		},
		localSettings,
		sessions: Object.assign(sessions, {
			chatForPresentation: (chatId: string) => sessionRecords[chatId] ?? null,
		}),
		processingReconciler: { addPresentation: () => () => {} },
		modelCatalog: {
			forExecutor() {
				return this;
			},
			supportsFork: () => false,
			supportsForkWhileRunning: () => false,
			supportsUpdateProjectPath: () => false,
		},
		gitBranchActions: { showNewBranchModal: false },
		gitQuickSummary: {
			isEnabled: false,
			setVisibleProjects: vi.fn(),
			reconcilePolling: vi.fn(),
		},
		executors: new ExecutorsStore(),
		ghCapability: {
			forExecutor: () =>
				({ hasChecked: true, available: true }) satisfies Pick<
					ReturnType<GhCapabilityStore['forExecutor']>,
					'hasChecked' | 'available'
				>,
		},
		notifications: { error: vi.fn() },
		projectResolution,
	};

	const publish = (mutations: readonly WorkspaceLayoutMutation[]) => commit(mutations);

	return { layout, publish, localSettings };
}

const chatActions = {
	requestDelete: vi.fn(),
	requestRename: vi.fn(),
	requestDetails: vi.fn(),
	requestShare: vi.fn(),
	requestProjectPath: vi.fn(),
	requestParent: vi.fn(),
	toggleArchive: vi.fn(),
	configurePreambles: vi.fn(),
	fork: vi.fn(),
	reload: vi.fn(),
};

function panelPresentation(
	target: ReturnType<ConversationPanelPresentationPort['captureRestoreTarget']>,
): ConversationPanelPresentationPort {
	return {
		getScrollContainer: () => null,
		getViewport: () => null,
		getQueueContainer: () => undefined,
		captureRestoreTarget: () => target,
		closeTransients: () => {},
		prepareForHide: () => {},
	};
}

function registry(): ConversationPanelRegistry {
	return testContext.current!.conversationPanels as ConversationPanelRegistry;
}

function replaceWindowChatWithRun(publish: (m: readonly WorkspaceLayoutMutation[]) => void): void {
	publish([
		{
			type: 'register-surface',
			surface: workflowRunSurface('run-1'),
			windowId: 'window-main',
		},
	]);
}

describe('WorkspaceRoot run replacement reading position', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.clearAllMocks();
		panelMounts.length = 0;
		chatApiMocks.getChatMessages.mockReset();
		chatApiMocks.getChatMessages.mockImplementation(async (request: ChatMessagesRequest) =>
			nonCombinedPage(request),
		);
		chatApiMocks.getCombinedChatMessages.mockReset();
		chatApiMocks.getCombinedChatMessages.mockImplementation(
			async (request: TranscriptAnchorRequest) => combinedPage(request),
		);
		vi.stubGlobal('ResizeObserver', undefined);
	});

	afterEach(() => {
		cleanup();
		panelMounts.length = 0;
		const current = testContext.current;
		if (current?.localSettings instanceof LocalSettingsStore) current.localSettings.destroy();
		if (current?.projectResolution instanceof ProjectResolutionStore) {
			current.projectResolution.destroy();
		}
		testContext.current = null;
		vi.unstubAllGlobals();
	});

	it('switches fullscreen and hidden panels on storage changes and drops parked chats', async () => {
		const { publish, localSettings } = installContext({ combineToolUseMessages: true });
		publish([{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' }]);
		render(WorkspaceRoot, { isMobile: false, chatActions });
		const panels = registry();
		const main = chatViewSurfaceId('window-main');
		const files = chatViewSurfaceId('window-files');
		const first = panels.panel(main);
		const second = panels.panel(files);
		if (!first || !second) throw new Error('Expected both panels');
		await waitFor(() => expect(first.transcript.loadStatus).toBe('loaded'));
		first.attachPresentation(panelPresentation({ kind: 'end' }));
		second.attachPresentation(panelPresentation({ kind: 'end' }));
		publish([{ type: 'set-fullscreen-window', windowId: 'window-main' }]);
		await tick();
		const key = LOCAL_STORAGE_KEYS.localSettings;
		const newValue = JSON.stringify({ combineToolUseMessages: false });
		localStorage.setItem(key, newValue);
		window.dispatchEvent(new StorageEvent('storage', { key, newValue, storageArea: localStorage }));
		await tick();
		expect(panels.panel(main)).toBe(first);
		expect(first.transcript.pagingPolicy.windowVisibleRows).toBe(true);
		expect(second.transcript.pagingPolicy.windowVisibleRows).toBe(true);
		publish([{ type: 'set-fullscreen-window', windowId: null }]);
		localSettings.toggle('combineToolUseMessages');
		await tick();
		expect(panels.panel(files)).toBe(second);
		expect(second.transcript.pagingPolicy.windowVisibleRows).toBe(false);
		replaceWindowChatWithRun(publish);
		await tick();
		expect(panels.hasInactiveWindow('chat-a')).toBe(true);
		localSettings.toggle('combineToolUseMessages');
		await tick();
		expect(panels.hasInactiveWindow('chat-a')).toBe(false);
	});

	it('warm-restores the parked transcript and reading target for a surviving window without full panel mounts or extra fetches', async () => {
		const { publish, localSettings } = installContext({ combineToolUseMessages: true });
		expect(localSettings.combineToolUseMessages).toBe(true);
		const { container } = render(WorkspaceRoot, { isMobile: false, chatActions });

		const panels = registry();
		const surfaceId = chatViewSurfaceId('window-main');
		const source = panels.panel(surfaceId);
		if (!source) throw new Error('Expected source panel');
		await waitFor(() => {
			expect(source.transcript.transcriptViewId).toBe('view-chat-a');
			expect(source.transcript.entries).toHaveLength(EXPANDED_MESSAGE_COUNT);
			expect(source.transcript.isLoadingMessages).toBe(false);
		});
		expect(panelMounts).toHaveLength(1);
		expect(panelMounts[0]?.panel).toBe(source);

		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-chat-a',
			ordinal: 50,
			viewportOffset: -23,
		};
		source.attachPresentation(panelPresentation(target));
		const fetchCallsBeforeRun = chatApiMocks.getCombinedChatMessages.mock.calls.length;

		replaceWindowChatWithRun(publish);
		await tick();

		expect(panels.panel(surfaceId)).toBeNull();
		expect(screen.queryByTestId('conversation-panel')).toBeNull();
		expect(
			container.querySelector('[data-workspace-surface-id="workflow-run:run-1"]'),
		).not.toBeNull();
		expect(panels.hasInactiveWindow('chat-a')).toBe(true);
		expect(source.transcript.entries).toHaveLength(EXPANDED_MESSAGE_COUNT);
		expect(panels.transcriptCache.get('chat-a')?.messages.length).toBe(INITIAL_VISIBLE_MESSAGES);
		expect(panelMounts).toHaveLength(1);

		publish([{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' }]);
		await tick();

		const restored = panels.panel(surfaceId);
		if (!restored) throw new Error('Expected restored panel');
		expect(restored.transcript).toBe(source.transcript);
		expect(restored.transcript.entries).toHaveLength(EXPANDED_MESSAGE_COUNT);
		expect(panels.hasInactiveWindow('chat-a')).toBe(false);

		const jump = vi.spyOn(restored.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		restored.attachPresentation(panelPresentation({ kind: 'end' }));
		await waitFor(() =>
			expect(jump).toHaveBeenCalledWith(
				{ chatId: 'chat-a', transcriptViewId: 'view-chat-a', rowId: 'view-chat-a:50' },
				{ viewportOffset: -23 },
				expect.any(AbortSignal),
			),
		);
		expect(restored.scroll.isPinnedToBottom).toBe(false);
		expect(chatApiMocks.getCombinedChatMessages.mock.calls.length).toBe(fetchCallsBeforeRun);
		expect(panelMounts).toHaveLength(2);
		expect(panelMounts[1]?.panel).toBe(restored);
	});

	it('restores the reading target from the bounded recent cache when combination is disabled', async () => {
		const { publish, localSettings } = installContext({ combineToolUseMessages: false });
		expect(localSettings.combineToolUseMessages).toBe(false);
		render(WorkspaceRoot, { isMobile: false, chatActions });

		const panels = registry();
		const surfaceId = chatViewSurfaceId('window-main');
		const source = panels.panel(surfaceId);
		if (!source) throw new Error('Expected source panel');
		await waitFor(() => {
			expect(source.transcript.transcriptViewId).toBe('view-chat-a');
			expect(source.transcript.isLoadingMessages).toBe(false);
		});
		const cached = panels.transcriptCache.get('chat-a');
		expect(cached?.messages.length).toBeGreaterThan(0);
		expect(cached?.messages.length ?? 0).toBeLessThanOrEqual(INITIAL_VISIBLE_MESSAGES);

		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-chat-a',
			ordinal: EXPANDED_MESSAGE_COUNT - 5,
			viewportOffset: -17,
		};
		source.attachPresentation(panelPresentation(target));

		replaceWindowChatWithRun(publish);
		await tick();

		expect(panels.panel(surfaceId)).toBeNull();
		expect(screen.queryByTestId('conversation-panel')).toBeNull();
		expect(panels.hasInactiveWindow('chat-a')).toBe(false);

		publish([{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' }]);
		await tick();

		const restored = panels.panel(surfaceId);
		if (!restored) throw new Error('Expected restored panel');
		const jump = vi.spyOn(restored.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		restored.attachPresentation(panelPresentation({ kind: 'end' }));
		await waitFor(() =>
			expect(jump).toHaveBeenCalledWith(
				{
					chatId: 'chat-a',
					transcriptViewId: 'view-chat-a',
					rowId: `view-chat-a:${EXPANDED_MESSAGE_COUNT - 5}`,
				},
				{ viewportOffset: -17 },
				expect.any(AbortSignal),
			),
		);
		expect(restored.scroll.isPinnedToBottom).toBe(false);
	});

	it('discards retained restoration state when the window itself is removed', async () => {
		const { publish } = installContext({ combineToolUseMessages: true });
		publish([{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' }]);
		render(WorkspaceRoot, { isMobile: false, chatActions });

		const panels = registry();
		const surfaceId = chatViewSurfaceId('window-main');
		const source = panels.panel(surfaceId);
		if (!source) throw new Error('Expected source panel');
		await waitFor(() => {
			expect(source.transcript.transcriptViewId).toBe('view-chat-a');
			expect(source.transcript.entries.length).toBeGreaterThan(0);
			expect(source.transcript.isLoadingMessages).toBe(false);
		});

		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-chat-a',
			ordinal: 50,
			viewportOffset: -23,
		};
		source.attachPresentation(panelPresentation(target));

		replaceWindowChatWithRun(publish);
		await tick();
		expect(panels.hasInactiveWindow('chat-a')).toBe(true);

		publish([{ type: 'close-window', windowId: 'window-main' }]);
		await tick();
		expect(panels.hasInactiveWindow('chat-a')).toBe(false);

		publish([{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-a' }]);
		await tick();

		const returned = panels.panel(chatViewSurfaceId('window-files'));
		if (!returned) throw new Error('Expected chat-a panel in surviving window-files');
		const jump = vi.spyOn(returned.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		returned.attachPresentation(panelPresentation({ kind: 'end' }));
		await Promise.resolve();
		await tick();
		await Promise.resolve();
		expect(returned.scroll.isPinnedToBottom).toBe(true);
		expect(jump).not.toHaveBeenCalled();
	});
});
