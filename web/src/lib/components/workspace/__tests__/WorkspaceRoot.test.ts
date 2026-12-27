import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { mount, tick, unmount, type Component } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { page } from '$app/state';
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
	portableSingletonDescriptor,
	terminalSurfaceId,
	type FocusOwner,
	type PortableSingletonKind,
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
import type { ChatMessagesRequest } from '$lib/api/chats.js';
import type { TranscriptAnchorRequest } from '$shared/transcript-anchor-page';
import type { ProjectTarget } from '$shared/project-resolution';
import * as m from '$lib/paraglide/messages.js';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';
import { findWorkspaceChatPlacement } from '$lib/workspace/placement/conversation-placement.js';
import {
	dispatchSidebarDrop,
	type SidebarDropRequest,
} from '$lib/workspace/workspace-sidebar-drop.js';
import type { ConversationContent } from '$lib/workspace/workspace-conversation-slot.js';
import { terminalDisplayName } from '$lib/terminal/sessions/terminal-display-name.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { GhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { WsPushEvents } from '$lib/ws/connection-types.js';
import { panelMounts } from './ConversationPanelTestStub.svelte';
import { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';
import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
import { workflowRunSurface } from '$lib/workspace/surface-types.js';
import { WorkspacePresentationController } from '$lib/workspace/workspace-presentation-controller.svelte.js';
import { WorkspaceTransitionArbiter } from '$lib/workspace/workspace-transition-arbiter.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import { bindAppShellRoute } from '$lib/components/layout/app-shell-route-sync.svelte.js';
import { AppShellChatNavigationController } from '$lib/components/layout/app-shell-chat-navigation-controller.svelte.js';
import { WorkspaceWindowDestructionService } from '$lib/workspace/workspace-window-destruction-service.js';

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
	getWorkflowWorkspace: () => ({ draft: () => null, run: () => null, ownerReady: true, libraryOpen: false, closeLibrary: () => {} }),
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
	getBrowserTabs: () => ({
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
	getSingletonSurfaces: () => ({ tickets: () => ({ select: () => {} }) }),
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
		setLastSelectedChat: vi.fn(async (chatId: string | null) => ({
			success: true as const,
			lastSelectedChatId: chatId,
		})),
	};
});

const WorkspaceRoot = (await import('../WorkspaceRoot.svelte')).default;

function chat(
	id: string,
	title: string,
	overrides: Partial<ChatSessionRecord> = {},
): ChatSessionRecord {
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
		...overrides,
	};
}

function emptyChatHistory(request: ChatMessagesRequest) {
	return {
		historyState: { kind: 'complete' as const },
		chatId: request.chatId,
		transcriptViewId: `view-${request.chatId}`,
		messages: [],
		lastOrdinal: 0,
		pageOldestOrdinal: 0,
		pageNewestOrdinal: 0,
		nextBeforeOrdinal: null,
		hasMore: false,
		limit: request.limit ?? 50,
		resendCandidates: [],
	};
}

function installContext({
	gitControls = false,
	supportsUpdateProjectPath = false,
}: { gitControls?: boolean; supportsUpdateProjectPath?: boolean } = {}) {
	const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
	]);
	const layout = new WorkspaceLayoutStore(initial);
	const runtime: {
		currentWindowId: WorkspaceWindowId;
		focusOwner: FocusOwner;
		composerAnchorSurfaceId: ReturnType<typeof chatViewSurfaceId> | null;
		partitionRatioBounds: { min: number; max: number; adjustable: boolean };
	} = {
		currentWindowId: 'window-main' as WorkspaceWindowId,
		focusOwner: { kind: 'surface' as const, surfaceId: chatViewSurfaceId('window-main') },
		composerAnchorSurfaceId: chatViewSurfaceId('window-main'),
		partitionRatioBounds: { min: 0.15, max: 0.85, adjustable: true },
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
	function droppedChat(target: ConversationContent) {
		if (target.kind !== 'chat') throw new Error('Unexpected workflow run drop');
		return target.chatId;
	}
	const workspace = {
		dropSidebarConversation(request: SidebarDropRequest): Promise<unknown> {
			return dispatchSidebarDrop(request, {
				showInWindow: (target, id) => this.showChatInWindow(droppedChat(target), id),
				swapIntoWindow: (target, id, displaced) =>
					this.swapChatIntoWindow(droppedChat(target), id, displaced),
				openInNewWindow: (target, id, edge) => {
					if (!id || !edge) throw new Error('Expected an exact edge drop');
					return this.openChatInNewWindow(droppedChat(target), id, edge);
				},
			} satisfies Parameters<typeof dispatchSidebarDrop>[1]);
		},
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
		beginWindowPointerInteraction: vi.fn((windowId: WorkspaceWindowId) => {
			const activeId = collectWindowNodes(layout.snapshot.desktopRoot).find(
				(item) => item.id === windowId,
			)?.tabs.activeId;
			if (!activeId) return;
			runtime.currentWindowId = windowId;
			runtime.focusOwner = { kind: 'surface', surfaceId: activeId };
		}),
		commitWindowPointerInteraction: vi.fn((windowId: WorkspaceWindowId) => {
			const activeId = collectWindowNodes(layout.snapshot.desktopRoot).find(
				(item) => item.id === windowId,
			)?.tabs.activeId;
			if (!activeId) return;
			runtime.currentWindowId = windowId;
			runtime.focusOwner = { kind: 'surface', surfaceId: activeId };
			if (layout.snapshot.surfaces[activeId]?.type === 'chat') {
				runtime.composerAnchorSurfaceId = activeId as ReturnType<typeof chatViewSurfaceId>;
			}
		}),
		releaseWindowPointerInteraction: vi.fn(),
		cancelWindowPointerInteraction: vi.fn(),
		focusSurface,
		isOtherTabsCloseBlocked: () => true,
		closeOtherTabs: vi.fn(async () => false),
		isOtherWindowsCloseBlocked: () => true,
		closeOtherWindows: vi.fn(async () => false),
		isWindowCloseBlocked: (windowId: WorkspaceWindowId) =>
			collectWindowNodes(layout.snapshot.desktopRoot).length === 1 ||
			!collectWindowNodes(layout.snapshot.desktopRoot).some((item) => item.id === windowId),
		isSurfaceCloseBlocked: () => false,
		closeSurface: vi.fn(async (surfaceId: string) => {
			commit([{ type: 'remove-surface', surfaceId }]);
			return true;
		}),
		closeWindow: vi.fn(async (windowId: WorkspaceWindowId) => {
			commit([{ type: 'close-window', windowId }]);
			runtime.currentWindowId = layout.defaultWindowId;
			return true;
		}),
		enterWindowFullscreen: vi.fn(async (windowId: WorkspaceWindowId) => {
			commit([{ type: 'set-fullscreen-window', windowId }]);
			runtime.currentWindowId = windowId;
			return true;
		}),
		toggleWindowFullscreen: vi.fn(
			async (
				windowId: WorkspaceWindowId = layout.snapshot.fullscreenWindowId ?? runtime.currentWindowId,
			) => {
				commit([
					{
						type: 'set-fullscreen-window',
						windowId: layout.snapshot.fullscreenWindowId === windowId ? null : windowId,
					},
				]);
				runtime.currentWindowId = windowId;
			},
		),
		exitWindowFullscreen: vi.fn(async () => {
			commit([{ type: 'set-fullscreen-window', windowId: null }]);
		}),
		setPartitionRatio: vi.fn(async () => undefined),
		resolvePartitionRatioBounds: () => runtime.partitionRatioBounds,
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
		moveTabToWindow: vi.fn(
			async (surfaceId: string, destinationWindowId: WorkspaceWindowId, index?: number) => {
				const surface = layout.snapshot.surfaces[surfaceId];
				const sourceWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId);
				if (
					surface?.type === 'chat' &&
					surface.chatId &&
					sourceWindowId &&
					sourceWindowId !== destinationWindowId
				) {
					const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);
					const publication = chatSurfaceTransferPort?.prepareChatSurfaceTransfer({
						sourceSurfaceId: surface.id,
						destinationSurfaceId,
						chatId: surface.chatId,
					});
					publication?.publish();
					try {
						commit([
							{
								type: 'move-chat-to-window',
								sourceWindowId,
								destinationWindowId,
								index,
							},
						]);
					} catch (error) {
						publication?.rollback();
						throw error;
					}
					return;
				}
				commit([{ type: 'move-tab', surfaceId, destinationWindowId, index }]);
			},
		),
		moveTabToNewWindow: vi.fn(
			async (surfaceId: string, targetWindowId: WorkspaceWindowId, edge: WorkspaceWindowEdge) => {
				commit([
					{
						type: 'move-tab-to-new-window',
						surfaceId,
						targetWindowId,
						edge,
						newWindowId: 'window-dropped',
						partitionId: 'partition-dropped',
					},
				]);
			},
		),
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
		swapChatIntoWindow: vi.fn(
			async (
				chatId: string,
				windowId: WorkspaceWindowId,
				expectedDisplaced: ConversationContent,
			) => {
				const source = findWorkspaceChatPlacement(layout.snapshot, chatId);
				if (!source) throw new Error('Expected placed Chat');
				const destinationSurfaceId = chatViewSurfaceId(windowId);
				if (expectedDisplaced.kind === 'chat' && chatSurfaceTransferPort) {
					const moved = chatSurfaceTransferPort.prepareChatSurfaceTransfer({
						sourceSurfaceId: source.surfaceId,
						destinationSurfaceId,
						chatId,
					});
					const displaced = chatSurfaceTransferPort.prepareChatSurfaceTransfer({
						sourceSurfaceId: destinationSurfaceId,
						destinationSurfaceId: source.surfaceId,
						chatId: expectedDisplaced.chatId,
					});
					moved?.publish();
					displaced?.publish();
				}
				commit([
					{
						type: 'swap-window-conversations',
						firstWindowId: source.windowId,
						secondWindowId: windowId,
					},
				]);
				await focusSurface(destinationSurfaceId);
				return destinationSurfaceId;
			},
		),
		openChatInNewWindow: vi.fn(
			async (chatId: string, targetWindowId: WorkspaceWindowId, edge: WorkspaceWindowEdge) => {
				const existing = findWorkspaceChatPlacement(layout.snapshot, chatId);
				if (existing) {
					await focusSurface(existing.surfaceId);
					return existing.windowId;
				}
				commit([
					{
						type: 'open-chat-in-new-window',
						chatId,
						targetWindowId,
						edge,
						newWindowId: 'window-chat-drop',
						partitionId: 'partition-chat-drop',
					},
				]);
				return 'window-chat-drop' as WorkspaceWindowId;
			},
		),
		openWorkflowSurface: vi.fn(async () => {}),
		openSingletonAsTab: vi.fn(async (kind: PortableSingletonKind, windowId: WorkspaceWindowId) => {
			const surfaceId = `singleton:${kind}`;
			const descriptor = layout.snapshot.surfaces[surfaceId];
			commit(
				descriptor
					? [{ type: 'move-tab', surfaceId, destinationWindowId: windowId }]
					: [{ type: 'register-surface', surface: portableSingletonDescriptor(kind), windowId }],
			);
		}),
		createTerminal: vi.fn(async () => 'terminal-created'),
		terminalCreationExecutorIdFor: () => 'local',
		terminateTerminalSession: vi.fn(async () => true),
		openTerminalSession: vi.fn(async () => undefined),
		retryPresentation: vi.fn(async () => undefined),
		mobileBack: vi.fn(async () => undefined),
		focusChat: vi.fn(async () => undefined),
	};
	const terminals = {
		hasRemoteHosts: false,
		hosts: [{ id: 'local', label: 'Local', available: true, full: false }],
		canCreate: (executorId: string) => executorId === 'local',
		executorIdFor: () => 'local',
		executorLabel: () => 'Local',
		displayName: (metadata: { title: string | null; displaySequence: number }) =>
			terminalDisplayName(metadata, 'Local'),
		orderedSessions: [] as TerminalClientSession[],
		sessions: {} as Record<string, TerminalClientSession>,
		listStatus: 'ready' as const,
		ensureRuntime: vi.fn(async () => ({
			clipboardMessage: '',
			pasteFromClipboard: vi.fn(async () => true),
		})),
		reattach: vi.fn(),
		rename: vi.fn(async (_terminalId: string, _title: string | null) => undefined),
	};
	const localSettings = new LocalSettingsStore();
	localSettings.composerStatusBarCommit = gitControls;
	localSettings.composerStatusBarGitBranch = gitControls;
	const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
		target,
		resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
	}));
	const projectResolution = new ProjectResolutionStore(fetchProjectResolution);
	const hostGeometry = {
		size: null,
		attach: () => undefined,
	};
	const windowDnd = new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit);
	const sessionRecords: Record<string, ChatSessionRecord> = {
		'chat-a': chat('chat-a', 'Chat A'),
		'chat-b': chat('chat-b', 'Chat B'),
	};
	testContext.current = {
		hostGeometry,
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
		terminals,
		localSettings,
		sessions: {
			selectedChatId: 'chat-a',
			selectedChat: chat('chat-a', 'Chat A'),
			byId: sessionRecords,
			isLoadingChats: false,
			isChatProcessing: () => false,
			processingPhase: () => null,
			isArchiveMutationPending: () => false,
			chatForPresentation(chatId: string) {
				return sessionRecords[chatId] ?? null;
			},
		},
		processingReconciler: { addPresentation: () => () => {} },
		modelCatalog: {
			forExecutor() {
				return this;
			},
			supportsFork: () => false,
			supportsForkWhileRunning: () => false,
			supportsUpdateProjectPath: () => supportsUpdateProjectPath,
		},
		gitBranchActions: { showNewBranchModal: false },
		gitQuickSummary: {
			isEnabled: true,
			setVisibleProjects: vi.fn(),
			reconcilePolling: vi.fn(),
		},
		executors: new ExecutorsStore(),
		ghCapability: {
			forExecutor: (_executorId: string) =>
				({ hasChecked: true, available: true }) satisfies Pick<
					ReturnType<GhCapabilityStore['forExecutor']>,
					'hasChecked' | 'available'
				>,
		},
		notifications: { error: vi.fn() },
		projectResolution,
	};
	return {
		layout,
		runtime,
		workspace,
		windowDnd,
		terminals,
		localSettings,
		hostGeometry,
		projectResolution,
		fetchProjectResolution,
	};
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

function renderRoot(isMobile = false) {
	return render(WorkspaceRoot, { isMobile, chatActions });
}

function useChatCatalog(records: ChatSessionRecord[]) {
	const sessions = new ChatSessionsStore();
	sessions.byId = Object.fromEntries(records.map((chat) => [chat.id, chat]));
	sessions.order = records.map((chat) => chat.id);
	sessions.isLoadingChats = false;
	sessions.selectedChatId = 'chat-a';
	testContext.current!.sessions = sessions;
	return sessions;
}

function positionedDragEvent(type: string, clientX: number, clientY: number): DragEvent {
	const event = new DragEvent(type, { bubbles: true, cancelable: true });
	Object.defineProperties(event, {
		clientX: { value: clientX },
		clientY: { value: clientY },
	});
	return event;
}

function dropResultText(scope: ParentNode): string | undefined {
	return scope.querySelector('[data-workspace-window-drop-result]')?.textContent?.trim();
}

async function openWindowMenu(container: HTMLElement, windowId: WorkspaceWindowId) {
	const trigger = container.querySelector(`[data-workspace-window-menu-trigger="${windowId}"]`);
	if (!trigger) throw new Error(`Missing window menu trigger for ${windowId}`);
	await fireEvent.click(trigger);
	return screen.findByRole('menu');
}

async function closeOpenMenu(): Promise<void> {
	await fireEvent.keyDown(document, { key: 'Escape' });
	await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
}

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

describe('WorkspaceRoot', () => {
	beforeEach(() => {
		loadSchedules.mockClear();
		localStorage.clear();
		vi.clearAllMocks();
		chatApiMocks.getChatMessages.mockReset();
		chatApiMocks.getChatMessages.mockImplementation(async (request: ChatMessagesRequest) =>
			emptyChatHistory(request),
		);
		chatApiMocks.getCombinedChatMessages.mockReset();
		chatApiMocks.getCombinedChatMessages.mockImplementation(
			async (request: TranscriptAnchorRequest) => ({
				chatId: request.chatId,
				transcriptViewId: `view-${request.chatId}`,
				historyState: { kind: 'complete' },
				direction: request.direction,
				lastOrdinal: 0,
				watermarkOrdinal: 0,
				startOrdinal: 1,
				endOrdinal: 1,
				anchorsRemaining: request.anchorsRemaining,
				pageStatus: 'exhausted',
				messages: [],
				resendCandidates: [],
			}),
		);
		vi.stubGlobal('ResizeObserver', undefined);
	});

	afterEach(() => {
		cleanup();
		panelMounts.length = 0;
		(testContext.current?.localSettings as LocalSettingsStore | undefined)?.destroy();
		(testContext.current?.projectResolution as ProjectResolutionStore | undefined)?.destroy();
		testContext.current = null;
		vi.unstubAllGlobals();
	});

	it('renders one in-flow title bar per window and no global tab list', () => {
		installContext();
		const { container } = renderRoot();

		expect(container.querySelectorAll('[data-workspace-window-titlebar]')).toHaveLength(2);
		expect(container.querySelectorAll('[role="tablist"]')).toHaveLength(2);
		expect(screen.getByRole('tab', { name: 'Chat A' }).getAttribute('draggable')).toBe('true');
		expect(container.querySelectorAll('[data-workspace-window-close]')).toHaveLength(2);
		const panel = container.querySelector(
			'[data-workspace-surface-id="chat-view:window-main"]',
		) as HTMLElement;
		expect(panel.tabIndex).toBe(-1);
		expect(panel.getAttribute('aria-labelledby')).toBe('window-main-tab-chat-view:window-main');
		expect(document.getElementById('window-main-tab-chat-view:window-main')).not.toBeNull();
		expect(container.querySelector('[data-workspace-window-focus-ring]')).toBeNull();
		expect(container.querySelector('[data-workspace-window-active-border]')).not.toBeNull();
	});

	it('moves the optional border without remounting windows or the composer', async () => {
		const { localSettings, workspace } = installContext();
		localSettings.set('highlightActiveWindow', false);
		const { container } = renderRoot();
		const windows = [...container.querySelectorAll('[data-workspace-window-id]')];
		const composer = container.querySelector('[data-workspace-live-chat-body]');
		const border = () => container.querySelector('[data-workspace-window-active-border]');
		localSettings.set('highlightActiveWindow', true);
		await tick();
		expect(border()?.getAttribute('data-workspace-window-active-border')).toBe('window-main');
		expect(border()?.getAttribute('aria-hidden')).toBe('true');
		expect(border()?.classList.contains('pointer-events-none')).toBe(true);

		await workspace.focusSurface('singleton:files');
		await tick();
		expect(border()?.getAttribute('data-workspace-window-active-border')).toBe('window-files');
		for (const element of windows) {
			const id = element.getAttribute('data-workspace-window-id');
			expect(container.querySelector(`[data-workspace-window-id="${id}"]`)).toBe(element);
		}
		expect(container.querySelector('[data-workspace-live-chat-body]')).toBe(composer);
		localSettings.set('highlightActiveWindow', false);
		await tick();
		expect(border()).toBeNull();
	});

	it('suppresses the enabled border in fullscreen, mobile, and the last remaining window', async () => {
		const { localSettings, workspace } = installContext();
		const { container, rerender } = renderRoot();
		const border = () => container.querySelector('[data-workspace-window-active-border]');
		expect(border()).not.toBeNull();
		await workspace.enterWindowFullscreen('window-main');
		await tick();
		expect(border()).toBeNull();
		await workspace.exitWindowFullscreen();
		await tick();
		expect(border()).not.toBeNull();
		await rerender({ isMobile: true, chatActions });
		expect(border()).toBeNull();
		await rerender({ isMobile: false, chatActions });
		expect(border()).not.toBeNull();
		await workspace.closeWindow('window-files');
		await tick();
		expect(container.querySelectorAll('[data-workspace-window-id]')).toHaveLength(1);
		expect(border()).toBeNull();
		expect(localSettings.highlightActiveWindow).toBe(true);
	});

	it('keeps fine-pointer content flush while reserving coarse-pointer separator gutters', () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-files',
					edge: 'right',
					newWindowId: 'window-edge',
					partitionId: 'partition-edge',
				},
				{ type: 'set-partition-ratio', partitionId: 'partition-main', ratio: 0.3 },
				{ type: 'set-partition-ratio', partitionId: 'partition-edge', ratio: 0.5 },
			]),
		);
		const { container } = renderRoot();
		const contentFor = (windowId: string) =>
			container.querySelector<HTMLElement>(`[data-workspace-window-content="${windowId}"]`)!;

		const chatContent = contentFor('window-main');
		const filesContent = contentFor('window-files');
		const edgeContent = contentFor('window-edge');
		const composerBody = container.querySelector<HTMLElement>('[data-workspace-live-chat-body]')!;

		function expectGutters(
			element: HTMLElement,
			expected: { left: boolean; right: boolean },
		): void {
			expect(element.classList.contains('ml-3')).toBe(false);
			expect(element.classList.contains('mr-3')).toBe(false);
			expect(element.classList.contains('any-pointer-coarse:ml-3')).toBe(expected.left);
			expect(element.classList.contains('any-pointer-coarse:mr-3')).toBe(expected.right);
			expect(element.getAttribute('data-workspace-left-separator')).toBe(
				expected.left ? 'true' : null,
			);
			expect(element.getAttribute('data-workspace-right-separator')).toBe(
				expected.right ? 'true' : null,
			);
		}

		expectGutters(chatContent, { left: false, right: true });
		expectGutters(composerBody, { left: false, right: true });
		expectGutters(filesContent, { left: true, right: true });
		expectGutters(edgeContent, { left: true, right: false });
	});

	it('admits a placed draft only when its catalog record becomes server-backed', async () => {
		installContext();
		const sessions = useChatCatalog([]);
		renderRoot();
		expect(screen.queryByTestId('conversation-panel')).toBeNull();
		sessions.byId = { 'chat-a': chat('chat-a', 'Chat A', { status: 'draft', orderGroup: null }) };
		await tick();
		const draftPanel = screen.getByTestId('conversation-panel');
		expect(draftPanel.dataset.chatId).toBe('chat-a');
		expect(loadSchedules).not.toHaveBeenCalled();
		expect(chatApiMocks.getChatMessages).not.toHaveBeenCalled();
		expect(chatApiMocks.getCombinedChatMessages).not.toHaveBeenCalled();

		sessions.patchChat('chat-a', { status: 'running', orderGroup: 'normal' });
		await waitFor(() => expect(draftPanel.dataset.transcriptViewId).toBe('view-chat-a'));
		expect(screen.getByTestId('conversation-panel')).toBe(draftPanel);
		expect(loadSchedules).toHaveBeenCalledOnce();
		sessions.byId = {};
		await tick();
		expect(screen.queryByTestId('conversation-panel')).toBeNull();
	});

	it('does not reconcile four unchanged panels for an unplaced chat completion', async () => {
		const { layout } = installContext();
		const sessions = useChatCatalog(['a', 'b', 'c', 'd', 'e'].map((id) => chat(`chat-${id}`, id)));
		sessions.applyProcessingEvent('chat-c', 'running');
		sessions.patchChat('chat-c', { activityStatus: 'working' });
		const place = (changes: WorkspaceLayoutMutation[]) =>
			expect(layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, changes))).toBe(
				true,
			);
		place([
			{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
			{
				type: 'open-chat-in-new-window',
				targetWindowId: 'window-main',
				edge: 'bottom',
				newWindowId: 'window-d',
				partitionId: 'partition-d',
				chatId: 'chat-d',
			},
			{
				type: 'open-chat-in-new-window',
				targetWindowId: 'window-files',
				edge: 'bottom',
				newWindowId: 'window-e',
				partitionId: 'partition-e',
				chatId: 'chat-e',
			},
		]);
		renderRoot();
		expect(loadSchedules).toHaveBeenCalledOnce();
		await waitFor(() =>
			expect(
				screen
					.getAllByTestId('conversation-panel')
					.map((n) => n.dataset.transcriptViewId)
					.sort(),
			).toEqual(['view-chat-a', 'view-chat-b', 'view-chat-d', 'view-chat-e']),
		);
		const registry = testContext.current!.conversationPanels as ConversationPanelRegistry;
		const original = panelMounts.map(({ panel }) => panel);
		expect(original).toHaveLength(4);
		const lookup = registry.panel.bind(registry);
		using prepare = vi.spyOn(registry, 'prepareForReconcile');
		using reconcile = vi.spyOn(registry, 'reconcile');
		using cacheMounts = vi.spyOn(registry.transcriptCache, 'setMountedChatIds');
		using reads = vi.spyOn(registry, 'panel');
		const revision = layout.revision;
		const complete = () => sessions.patchChat('chat-c', { activityStatus: 'complete' });
		for (const [update, replacesRoster] of [
			[complete, true],
			[() => sessions.applyProcessingEvent('chat-c', null), true],
			[complete, false],
		] as const) {
			const previous = sessions.byId;
			update();
			await tick();
			expect(sessions.byId !== previous).toBe(replacesRoster);
			expect(prepare).not.toHaveBeenCalled();
			expect(reconcile).not.toHaveBeenCalled();
			expect(cacheMounts).not.toHaveBeenCalled();
			expect(reads).not.toHaveBeenCalled();
			expect(layout.revision).toBe(revision);
			for (const panel of original) {
				expect(sessions.byId[panel.chatId]).toBe(previous[panel.chatId]);
				expect(lookup(panel.surfaceId)).toBe(panel);
			}
		}
		place([{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-c' }]);
		await tick();
		expect(prepare).toHaveBeenCalledOnce();
		expect(reconcile).toHaveBeenCalledOnce();
		expect(cacheMounts).toHaveBeenCalledOnce();
		expect(reads).toHaveBeenCalled();
		for (const panel of original) {
			const current = lookup(panel.surfaceId);
			if (panel.chatId === 'chat-b') expect(current?.chatId).toBe('chat-c');
			else expect(current).toBe(panel);
		}
	});

	it('keeps visible project resolution stable across chat record updates', async () => {
		const { layout, fetchProjectResolution } = installContext({
			gitControls: true,
		});
		renderRoot();
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
		const sessions = testContext.current?.sessions as {
			byId: Record<string, ChatSessionRecord>;
		};

		for (const patch of [
			{ lastActivityAt: '2026-09-06T00:00:01.000Z' },
			{ lastMessage: 'Updated preview' },
			{ isProcessing: true, processingPhase: 'running' as const },
		]) {
			sessions.byId['chat-a'] = { ...sessions.byId['chat-a'], ...patch };
			layout.publish(layout.revision, { ...layout.snapshot });
			await tick();
		}

		expect(fetchProjectResolution).toHaveBeenCalledOnce();
	});

	it('adds Chat actions to the tab context menu', async () => {
		installContext();
		renderRoot();

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));

		const share = await screen.findByRole('menuitem', { name: m.share_button() });
		expect(share.getAttribute('data-slot')).toBe('context-menu-item');
		expect(screen.getByRole('menuitem', { name: m.sidebar_chats_details() })).toBeTruthy();
		expect(
			screen.getByRole('menuitem', { name: m.sidebar_tooltips_edit_chat_name() }),
		).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.sidebar_tooltips_delete_chat() })).toBeTruthy();
	});

	it('reloads the selected chat from the window menu', async () => {
		installContext();
		useChatCatalog([chat('chat-a', 'Chat A', { canReloadFromNativeHistory: true })]);
		const { container } = renderRoot();

		await openWindowMenu(container, 'window-main');
		await fireEvent.click(await screen.findByRole('menuitem', { name: m.sidebar_chats_reload() }));

		expect(chatActions.reload).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ id: 'chat-a' }),
		);
	});

	it('offers the user message navigator only for the selected chat, also while the conversation is hidden', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-other',
					partitionId: 'partition-other',
				},
			]),
		);
		const { container } = renderRoot();
		const conversation = screen.getByTestId('chat-surface-stub');

		await openWindowMenu(container, 'window-main');
		await fireEvent.click(
			await screen.findByRole('menuitem', { name: m.chat_user_message_navigator_menu() }),
		);
		expect(conversation.dataset.navigatorOpenCount).toBe('1');

		await openWindowMenu(container, 'window-other');
		expect(await screen.findByRole('menuitem', { name: m.chat_parent_title() })).toBeTruthy();
		expect(
			screen.queryByRole('menuitem', { name: m.chat_user_message_navigator_menu() }),
		).toBeNull();
		await closeOpenMenu();

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('chat-map'),
					windowId: 'window-main',
				},
				{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: 'singleton:chat-map' },
			]),
		);
		await waitFor(() => expect(conversation.dataset.visible).toBe('false'));

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', { name: m.chat_user_message_navigator_menu() }),
		);
		expect(conversation.dataset.navigatorOpenCount).toBe('2');
	});

	it('appends the review comment of another surface to the conversation draft, also while the conversation is hidden', async () => {
		const attach = vi.spyOn(ConversationCommandsRegistry.prototype, 'attach');
		const { layout } = installContext();
		const { container } = renderRoot();
		const detachConversation = attach.mock.results[0]?.value;
		if (typeof detachConversation !== 'function') throw new Error('Expected conversation commands');
		const conversation = screen.getByTestId('chat-surface-stub');
		const draft = () => conversation.querySelector('textarea')!.value;
		const filesWindow = within(
			container.querySelector('[data-workspace-window-id="window-files"]')!,
		);

		await fireEvent.click(filesWindow.getByRole('button', { name: 'Append review comment' }));
		expect(draft()).toBe('Git review comment');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('chat-map'),
					windowId: 'window-main',
				},
				{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: 'singleton:chat-map' },
			]),
		);
		await waitFor(() => expect(conversation.dataset.visible).toBe('false'));

		await fireEvent.click(filesWindow.getByRole('button', { name: 'Append review comment' }));
		expect(draft()).toBe('Git review comment\n\nGit review comment');

		detachConversation();
		await tick();

		await fireEvent.click(filesWindow.getByRole('button', { name: 'Append review comment' }));
		expect(filesWindow.getByTestId('append-result').textContent).toBe('unavailable');
		expect(draft()).toBe('Git review comment\n\nGit review comment');
	});

	it('archives the chat owned by the tab context menu', async () => {
		installContext();
		renderRoot();

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: m.sidebar_chats_archive() }));

		expect(chatActions.toggleArchive).toHaveBeenCalledWith(
			expect.objectContaining({ id: 'chat-a' }),
		);
	});

	it.each([false, true])(
		'closes a tab context menu when its chat changes (multiple tabs: %s)',
		async (multipleTabs) => {
			const { layout } = installContext();
			if (multipleTabs) {
				layout.publish(
					layout.revision,
					reduceWorkspaceLayout(layout.snapshot, [
						{
							type: 'register-surface',
							surface: portableSingletonDescriptor('chat-map'),
							windowId: 'window-main',
						},
					]),
				);
			}
			renderRoot();
			await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
			expect(await screen.findByRole('menuitem', { name: m.chat_parent_title() })).toBeTruthy();
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
				]),
			);
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			expect(chatActions.requestParent).not.toHaveBeenCalled();

			await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat B' }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: m.chat_parent_title() }));
			expect(chatActions.requestParent).toHaveBeenCalledWith(
				expect.objectContaining({ id: 'chat-b' }),
			);
		},
	);

	it.each(['chat', 'surface'] as const)(
		'closes the window menu when its %s identity changes',
		async (target) => {
			const { layout } = installContext();
			const { container } = renderRoot();
			const trigger = container.querySelector('[data-workspace-window-menu-trigger="window-main"]');
			if (!trigger) throw new Error('Missing window menu trigger');
			await fireEvent.click(trigger);
			expect(await screen.findByRole('menuitem', { name: m.chat_parent_title() })).toBeTruthy();

			const mutations: WorkspaceLayoutMutation[] =
				target === 'chat'
					? [{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' }]
					: [
							{
								type: 'register-surface',
								surface: portableSingletonDescriptor('chat-map'),
								windowId: 'window-main',
							},
							{
								type: 'activate-window-tab',
								windowId: 'window-main',
								surfaceId: 'singleton:chat-map',
							},
						];
			layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, mutations));
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			expect(chatActions.requestParent).not.toHaveBeenCalled();
		},
	);

	it('configures the exact chat and transcript view from a nonselected window menu', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		renderRoot();
		await waitFor(() => {
			const panel = screen
				.getAllByTestId('conversation-panel')
				.find((entry) => entry.dataset.chatId === 'chat-b');
			expect(panel?.dataset.transcriptViewId).toBe('view-chat-b');
		});

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat B' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', { name: m.sidebar_chats_configure_preambles() }),
		);

		expect(chatActions.configurePreambles).toHaveBeenCalledWith(
			expect.objectContaining({ id: 'chat-b' }),
			'view-chat-b',
		);
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat B' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: m.chat_parent_title() }));
		expect(chatActions.requestParent).toHaveBeenCalledWith(
			expect.objectContaining({ id: 'chat-b' }),
		);
	});

	it('adds terminal actions to both tab menus', async () => {
		const { layout, workspace, terminals } = installContext();
		const terminalId = 'terminal-1';
		const surfaceId = terminalSurfaceId(terminalId);
		const terminal: TerminalClientSession = {
			metadata: {
				terminalId,
				displaySequence: 1,
				title: 'Dev server',
				initialWorkingDirectory: '/workspace/project',
				processStatus: 'running',
				attachmentStatus: 'attached',
				createdAt: '2026-08-31T00:00:00.000Z',
				exitCode: null,
				latestOutputSequence: 0,
			},
			attachmentState: 'attached',
			runtimeState: 'ready',
			runtimeError: null,
			runtimeErrorRequiresPageReload: false,
			lastReceivedSequence: 0,
			replayTruncatedAt: null,
		};
		terminals.sessions[terminalId] = terminal;
		terminals.orderedSessions = [terminal];
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: { id: surfaceId, type: 'terminal', terminalId },
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId,
				},
			]),
		);
		const { container } = renderRoot();
		expect(screen.getByRole('tab', { name: 'Dev server' })).toBeTruthy();
		const mainWindow = container.querySelector(
			'[data-workspace-window-id="window-main"]',
		) as HTMLElement;

		await fireEvent.click(
			within(mainWindow).getByRole('button', { name: m.workspace_window_actions() }),
		);

		expect(screen.getByRole('menuitem', { name: m.terminal_rename() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.terminal_paste() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: /Font size 13px/ })).toBeTruthy();
		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() =>
			expect(screen.queryByRole('menuitem', { name: m.terminal_rename() })).toBeNull(),
		);

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Dev server' }));
		const rename = await screen.findByRole('menuitem', { name: m.terminal_rename() });
		expect(rename.getAttribute('data-slot')).toBe('context-menu-item');
		expect(screen.getByRole('menuitem', { name: m.terminal_paste() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: /Font size 13px/ }).getAttribute('data-slot')).toBe(
			'context-menu-sub-trigger',
		);
		await fireEvent.click(rename);
		await waitFor(() => expect(rename.isConnected).toBe(false));
		const renameInput = await screen.findByRole('textbox', { name: m.terminal_name() });
		expect((renameInput as HTMLInputElement).value).toBe('Dev server');
		await fireEvent.input(renameInput, { target: { value: 'Build logs' } });
		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_save() }));
		await waitFor(() => expect(terminals.rename).toHaveBeenCalledWith(terminalId, 'Build logs'));

		await fireEvent.click(
			within(mainWindow).getByRole('button', { name: m.workspace_window_actions() }),
		);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.terminal_terminate() }));
		expect(workspace.terminateTerminalSession).toHaveBeenCalledWith(terminalId);
	});

	it('labels an occupied Chat center drop as replacement', async () => {
		const { layout, windowDnd } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		const { container } = renderRoot();
		const sourceTab = screen.getByRole('tab', { name: 'Chat A' });
		const destination = container.querySelector(
			'[data-workspace-window-id="window-2"]',
		) as HTMLElement;
		vi.spyOn(destination, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
		windowDnd.beginSurfaceTabDrag(
			chatViewSurfaceId('window-main'),
			'window-main',
			0,
			positionedDragEvent('dragstart', 0, 0),
		);
		await tick();

		await fireEvent(destination, positionedDragEvent('dragover', 50, 50));

		expect(sourceTab.getAttribute('draggable')).toBe('true');
		expect(
			container.querySelector('[data-workspace-window-drop-result]')?.textContent?.trim(),
		).toBe(m.workspace_drop_zone_replace_chat());
	});

	it('adds a sidebar Chat to the exact Chat-less center destination', async () => {
		const { layout, windowDnd, workspace } = installContext();
		const { container } = renderRoot();
		const destination = container.querySelector(
			'[data-workspace-window-id="window-files"]',
		) as HTMLElement;
		vi.spyOn(destination, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
		windowDnd.beginChatDrag('chat-b');
		await tick();

		await fireEvent(destination, positionedDragEvent('dragover', 50, 50));
		expect(
			destination.querySelector('[data-workspace-window-drop-result]')?.textContent?.trim(),
		).toBe(m.workspace_drop_zone_add_tab());
		await fireEvent(destination, positionedDragEvent('drop', 50, 50));

		await waitFor(() =>
			expect(workspace.showChatInWindow).toHaveBeenCalledWith('chat-b', 'window-files'),
		);
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({ chatId: 'chat-b' });
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, chatViewSurfaceId('window-files'))).toBe(
			'window-files',
		);
		expect(collectWindowNodes(layout.snapshot.desktopRoot)).toHaveLength(2);
	});

	it.each([
		{ initial: true, enabled: true },
		{ initial: false, enabled: false },
		{ initial: true, enabled: false },
		{ initial: false, enabled: true },
	])(
		'previews and applies the chat-swap preference: $initial -> $enabled',
		async ({ initial, enabled }) => {
			const { layout, windowDnd, workspace, localSettings } = installContext();
			localSettings.set('swapDraggedOpenChats', initial);
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'open-chat-in-new-window',
						chatId: 'chat-b',
						targetWindowId: 'window-main',
						edge: 'right',
						newWindowId: 'window-2',
						partitionId: 'partition-1',
					},
				]),
			);
			const { container } = renderRoot();
			const destination = container.querySelector(
				'[data-workspace-window-id="window-2"]',
			) as HTMLElement;
			vi.spyOn(destination, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
			windowDnd.beginChatDrag('chat-a');
			await tick();

			await fireEvent(destination, positionedDragEvent('dragover', 50, 50));
			expect(dropResultText(destination)).toBe(
				initial ? m.workspace_drop_zone_swap_chats() : m.workspace_show_existing_chat(),
			);
			localSettings.set('swapDraggedOpenChats', enabled);
			await tick();
			expect(dropResultText(destination)).toBe(
				enabled ? m.workspace_drop_zone_swap_chats() : m.workspace_show_existing_chat(),
			);
			await fireEvent(destination, positionedDragEvent('drop', 50, 50));

			await waitFor(() => {
				if (enabled) {
					expect(workspace.swapChatIntoWindow).toHaveBeenCalledWith('chat-a', 'window-2', {
						kind: 'chat',
						chatId: 'chat-b',
					});
					expect(workspace.showChatInWindow).not.toHaveBeenCalled();
				} else {
					expect(workspace.showChatInWindow).toHaveBeenCalledWith('chat-a', 'window-2');
					expect(workspace.swapChatIntoWindow).not.toHaveBeenCalled();
				}
			});
			expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({
				chatId: enabled ? 'chat-b' : 'chat-a',
			});
			expect(layout.surface(chatViewSurfaceId('window-2'))).toMatchObject({
				chatId: enabled ? 'chat-a' : 'chat-b',
			});
			expect(windowIdOfSurface(layout.snapshot.desktopRoot, chatViewSurfaceId('window-main'))).toBe(
				'window-main',
			);
			expect(collectWindowNodes(layout.snapshot.desktopRoot)).toHaveLength(3);
		},
	);

	it.each([
		{ zone: 'top', x: 50, y: 1 },
		{ zone: 'bottom', x: 50, y: 99 },
		{ zone: 'left', x: 1, y: 50 },
		{ zone: 'right', x: 99, y: 50 },
	] as const)(
		'keeps focus-existing behavior for an open Chat dropped at the $zone edge',
		async ({ zone, x, y }) => {
			const { layout, windowDnd, workspace } = installContext();
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
				]),
			);
			const before = layout.snapshot.surfaces;
			const { container } = renderRoot();
			const destination = container.querySelector(
				'[data-workspace-window-id="window-files"]',
			) as HTMLElement;
			vi.spyOn(destination, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
			windowDnd.beginChatDrag('chat-a');
			await fireEvent(destination, positionedDragEvent('dragover', x, y));
			expect(dropResultText(destination)).toBe(m.workspace_show_existing_chat());
			expect(
				destination.querySelector('[data-workspace-window-drop-result="center"]'),
			).toBeTruthy();

			await fireEvent(destination, positionedDragEvent('drop', x, y));

			expect(workspace.openChatInNewWindow).toHaveBeenCalledWith('chat-a', 'window-files', zone);
			expect(workspace.swapChatIntoWindow).not.toHaveBeenCalled();
			expect(layout.snapshot.surfaces).toEqual(before);
			expect(collectWindowNodes(layout.snapshot.desktopRoot)).toHaveLength(2);
		},
	);

	it('rechecks a target whose Chat tab becomes hidden after the swap preview', async () => {
		const { layout, windowDnd, workspace } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
			]),
		);
		const { container } = renderRoot();
		const destination = container.querySelector(
			'[data-workspace-window-id="window-files"]',
		) as HTMLElement;
		vi.spyOn(destination, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
		windowDnd.beginChatDrag('chat-a');
		await fireEvent(destination, positionedDragEvent('dragover', 50, 50));
		expect(dropResultText(destination)).toBe(m.workspace_drop_zone_swap_chats());

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'activate-window-tab', windowId: 'window-files', surfaceId: 'singleton:files' },
			]),
		);
		await tick();
		expect(dropResultText(destination)).toBe(m.workspace_show_existing_chat());
		await fireEvent(destination, positionedDragEvent('drop', 50, 50));

		expect(workspace.showChatInWindow).toHaveBeenCalledWith('chat-a', 'window-files');
		expect(workspace.swapChatIntoWindow).not.toHaveBeenCalled();
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({ chatId: 'chat-b' });
	});

	it('keeps one live Chat surface mounted while its local tab becomes hidden', async () => {
		const { layout, workspace } = installContext();
		const { container } = renderRoot();
		const liveChat = screen.getByTestId('chat-surface-stub');
		const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		if (!composerLayer) throw new Error('Expected composer layer');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: 'singleton:git',
				},
			]),
		);
		await tick();

		expect(screen.getByTestId('chat-surface-stub')).toBe(liveChat);
		expect(liveChat.getAttribute('data-visible')).toBe('false');
		expect(composerLayer.getAttribute('aria-hidden')).toBe('true');
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(container.querySelectorAll('[role="tablist"]')).toHaveLength(2);
		const chatTab = screen.getByRole('tab', { name: 'Chat A' });
		const chatPanelId = chatTab.getAttribute('aria-controls');
		expect(chatPanelId).not.toBeNull();
		expect(document.getElementById(chatPanelId!)).not.toBeNull();
		expect(document.getElementById(chatPanelId!)?.getAttribute('aria-hidden')).toBe('true');
		await workspace.focusSurface(chatViewSurfaceId('window-main'));
		await tick();
		expect(screen.getByTestId('chat-surface-stub')).toBe(liveChat);
		expect(liveChat.getAttribute('data-visible')).toBe('true');
		expect(composerLayer.getAttribute('aria-hidden')).toBe('false');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
	});

	it.each(['chat', 'viewport'])(
		'does not mount an outgoing mobile chat in a fullscreen-hidden desktop host on %s change',
		async (change) => {
			const { layout } = installContext();
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'open-chat-in-new-window',
						chatId: 'chat-b',
						targetWindowId: 'window-main',
						edge: 'right',
						newWindowId: 'window-2',
						partitionId: 'partition-1',
					},
					{ type: 'set-fullscreen-window', windowId: 'window-main' },
					{
						type: 'set-mobile-presentation',
						activeId: chatViewSurfaceId(change === 'viewport' ? 'window-2' : 'window-main'),
						returnStack: [],
					},
				]),
			);
			const { container, rerender } = renderRoot(true);
			await tick();
			const desktopMounts: Node[] = [];
			const observer = new MutationObserver((records) => {
				for (const record of records) {
					if (
						!(record.target instanceof Element) ||
						!record.target.closest('[data-workspace-window-id="window-2"]')
					)
						continue;
					for (const node of record.addedNodes) {
						if (
							node instanceof Element &&
							(node.matches('[data-testid="conversation-panel"]') ||
								node.querySelector('[data-testid="conversation-panel"]'))
						)
							desktopMounts.push(node);
					}
				}
			});
			observer.observe(container, { childList: true, subtree: true });
			if (change === 'viewport') await rerender({ isMobile: false, chatActions });
			else
				layout.publish(
					layout.revision,
					reduceWorkspaceLayout(layout.snapshot, [
						{
							type: 'set-mobile-presentation',
							activeId: chatViewSurfaceId('window-2'),
							returnStack: [],
						},
					]),
				);
			await tick();
			await Promise.resolve();
			observer.disconnect();
			expect(desktopMounts).toEqual([]);
			expect(screen.getAllByTestId('conversation-panel')).toHaveLength(1);
		},
	);

	it('mounts a retained desktop chat only once when handed to mobile', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
				{
					type: 'set-mobile-presentation',
					activeId: chatViewSurfaceId('window-2'),
					returnStack: [],
				},
			]),
		);
		const { rerender } = renderRoot();
		const panels = testContext.current?.conversationPanels as ConversationPanelRegistry;
		const panel = panels.panel(chatViewSurfaceId('window-2'))!;
		await waitFor(() => expect(panel.transcript.isLoadingMessages).toBe(false));
		panel.attachPresentation(panelPresentation({ kind: 'end' }));
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-fullscreen-window', windowId: 'window-main' },
			]),
		);
		await tick();
		expect(panels.panel(chatViewSurfaceId('window-2'))).toBe(panel);
		expect(panel.isPresentationVisible).toBe(false);
		panelMounts.length = 0;
		await rerender({ isMobile: true, chatActions });
		await Promise.resolve();
		expect(panelMounts).toHaveLength(1);
		expect(panelMounts[0]?.visible).toBe(true);
		expect(screen.getAllByTestId('conversation-panel')).toHaveLength(1);
	});

	it('keeps one runtime while both windows render conversation panels', async () => {
		const { layout, workspace } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		const { container } = renderRoot();
		const liveChat = screen.getByTestId('chat-surface-stub');
		const liveChatBody = container.querySelector<HTMLElement>('[data-workspace-live-chat-body]')!;
		const panelA = screen
			.getAllByTestId('conversation-panel')
			.find((panel) => panel.dataset.chatId === 'chat-a')!;
		const panelB = screen
			.getAllByTestId('conversation-panel')
			.find((panel) => panel.dataset.chatId === 'chat-b')!;
		expect(panelA.dataset.commandOwner).toBe('true');
		expect(panelA.dataset.ownsComposer).toBe('true');
		expect(panelB.dataset.commandOwner).toBe('false');
		expect(panelB.dataset.ownsComposer).toBe('false');
		expect(liveChatBody.style.top).toBe('40px');
		expect(liveChatBody.dataset.workspaceLiveChatBodyTopPx).toBe('40');
		expect(liveChatBody.classList.contains('inset-0')).toBe(false);
		expect(container.querySelector('[data-workspace-window-focus-ring]')).toBeNull();

		await workspace.focusSurface(chatViewSurfaceId('window-2'));
		await tick();

		expect(screen.getByTestId('chat-surface-stub')).toBe(liveChat);
		expect(screen.getAllByTestId('conversation-panel')).toEqual(
			expect.arrayContaining([panelA, panelB]),
		);
		expect(panelA.dataset.commandOwner).toBe('false');
		expect(panelA.dataset.ownsComposer).toBe('false');
		expect(panelB.dataset.commandOwner).toBe('true');
		expect(panelB.dataset.ownsComposer).toBe('true');
		expect(liveChatBody.style.top).toBe('40px');
		expect(container.querySelectorAll('[data-workspace-window-titlebar]')).toHaveLength(3);
	});

	it.each([
		['-2 px', -2, 38, 26, 11],
		['+6 px', 6, 46, 34, 14],
	] as const)(
		'keeps desktop chrome aligned at a %s adjustment',
		async (_label, delta, height, controlSize, fontSize) => {
			const { localSettings, layout, windowDnd } = installContext();
			localSettings.workspaceWindowTitlebarHeightDeltaPx = delta;
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'open-chat-in-new-window',
						chatId: 'chat-b',
						targetWindowId: 'window-main',
						edge: 'right',
						newWindowId: 'window-2',
						partitionId: 'partition-1',
					},
				]),
			);
			const { container } = renderRoot();
			expect(
				container.querySelector<HTMLElement>('[data-workspace-window-titlebar]')?.style.height,
			).toBe(`${height}px`);
			const tab = container.querySelector<HTMLElement>('[role="tab"]');
			expect(tab?.style.height).toBe(`${controlSize}px`);
			expect(tab?.style.fontSize).toBe(`calc(${fontSize}px * var(--interface-font-scale, 1))`);
			expect(
				container.querySelector<HTMLElement>('[data-workspace-window-resize-hit-area]')?.style.top,
			).toBe(`${height}px`);
			expect(
				container.querySelector<HTMLElement>('[data-workspace-live-chat-body]')?.style.top,
			).toBe(`${height}px`);
			windowDnd.beginSurfaceTabDrag(
				chatViewSurfaceId('window-main'),
				'window-main',
				0,
				positionedDragEvent('dragstart', 0, 0),
			);
			await tick();
			expect(container.querySelector('[data-workspace-window-drop-layer] > *')).toBeNull();
			expect(container.querySelector('[data-workspace-window-drop-result]')).toBeNull();
			const target = container.querySelector<HTMLElement>('[data-workspace-window-id="window-2"]')!;
			vi.spyOn(target, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
			await fireEvent(target, positionedDragEvent('dragover', 70, 50));
			expect(container.querySelectorAll('[data-workspace-window-drop-result]')).toHaveLength(1);
			expect(target.querySelector('[data-workspace-window-drop-result="right"]')).toBeTruthy();
			expect(
				target.querySelector<HTMLElement>('[data-workspace-window-drop-layer]')?.style.top,
			).toBe(`${height}px`);
		},
	);

	it('restores a rekeyed Chat panel at its transferred row target', async () => {
		const { layout, workspace } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		const { container } = renderRoot();
		const panels = testContext.current?.conversationPanels as ConversationPanelRegistry;
		const source = panels.panel(chatViewSurfaceId('window-main'));
		if (!source) throw new Error('Expected source panel');
		await waitFor(() => expect(source.transcript.transcriptViewId).toBe('view-chat-a'));
		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-chat-a',
			ordinal: 1,
			viewportOffset: -23,
		};
		source.attachPresentation(panelPresentation(target));

		await workspace.moveTabToWindow(chatViewSurfaceId('window-main'), 'window-2');

		await waitFor(() => expect(screen.getAllByTestId('conversation-panel')).toHaveLength(1));
		const destination = panels.panel(chatViewSurfaceId('window-2'));
		if (!destination) throw new Error('Expected destination panel');
		destination.attachPresentation(panelPresentation({ kind: 'end' }));
		await waitFor(() => expect(destination.scroll.isPinnedToBottom).toBe(false));
		expect(container.querySelectorAll('[data-workspace-window-id]')).toHaveLength(2);
		expect(screen.getByTestId('conversation-panel').dataset.chatId).toBe('chat-a');
		expect(screen.getByTestId('conversation-panel').dataset.transcriptViewId).toBe('view-chat-a');
		expect(screen.getByTestId('conversation-panel').dataset.panelPinned).toBe('false');
	});

	it('keeps one composer mounted and hidden during anchor-selection reconciliation', async () => {
		const { layout, runtime } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		const { container } = renderRoot();
		const composer = screen.getByTestId('chat-surface-stub');
		const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		if (!composerLayer) throw new Error('Expected composer layer');
		const sessions = testContext.current?.sessions as {
			selectedChatId: string | null;
			selectedChat: ChatSessionRecord | null;
			byId: Record<string, ChatSessionRecord>;
		};

		sessions.selectedChatId = 'chat-b';
		sessions.selectedChat = sessions.byId['chat-b'];
		layout.publish(layout.revision, { ...layout.snapshot });
		await tick();

		expect(screen.getByTestId('chat-surface-stub')).toBe(composer);
		expect(composer.dataset.visible).toBe('false');
		expect(composerLayer.getAttribute('aria-hidden')).toBe('true');
		expect(composerLayer.hasAttribute('inert')).toBe(true);

		runtime.composerAnchorSurfaceId = chatViewSurfaceId('window-chat');
		layout.publish(layout.revision, { ...layout.snapshot });
		await tick();

		expect(screen.getByTestId('chat-surface-stub')).toBe(composer);
		expect(composer.dataset.visible).toBe('true');
		expect(composerLayer.getAttribute('aria-hidden')).toBe('false');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
	});

	it('never dips live composer inert or visibility across chat-to-chat switches while still inerting non-chat tabs and empty chats', async () => {
		const { layout } = installContext();
		useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		const { container } = renderRoot();
		const { dips, records, composerLayer, liveChat, reset, disconnect } =
			watchLiveChatLayerDips(container);
		const focusTarget = liveChat.querySelector('textarea')!;
		focusTarget.focus();
		expect(document.activeElement).toBe(focusTarget);

		const sample = (label: string) => {
			if (composerLayer.hasAttribute('inert')) dips.push(`${label}-inert`);
			if (liveChat.dataset.visible !== 'true') dips.push(`${label}-hidden`);
		};
		const settleObserver = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

		try {
			sample('pre-pulse');
			expect(dips).toEqual([]);
			composerLayer.setAttribute('inert', '');
			composerLayer.removeAttribute('inert');
			liveChat.dataset.visible = 'false';
			liveChat.dataset.visible = 'true';
			await settleObserver();
			expect(records.length).toBeGreaterThan(0);
			expect(dips).toContain('inert');
			expect(dips).toContain('data-visible');
			reset();
			expect(dips).toEqual([]);
			expect(records).toEqual([]);

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
				]),
			);
			sample('layout-sync');
			await Promise.resolve();
			sample('layout-microtask');
			await tick();
			sample('layout-tick');

			const sessions = testContext.current?.sessions as {
				setSelectedChatId: (id: string | null) => void;
			};
			sessions.setSelectedChatId('chat-b');
			sample('selection-sync');
			await Promise.resolve();
			sample('selection-microtask');
			await tick();
			sample('selection-tick');
			await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
			sample('after-frame');
			await settleObserver();

			expect(dips).toEqual([]);
			expect(records).toEqual([]);
			expect(composerLayer.hasAttribute('inert')).toBe(false);
			expect(liveChat.dataset.visible).toBe('true');
			expect(document.activeElement).toBe(focusTarget);

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
				]),
			);
			sessions.setSelectedChatId('chat-a');
			await tick();

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-main', chatId: null },
				]),
			);
			sessions.setSelectedChatId(null);
			await tick();
			expect(composerLayer.hasAttribute('inert')).toBe(true);
			expect(liveChat.dataset.visible).toBe('false');

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
				]),
			);
			sessions.setSelectedChatId('chat-b');
			await tick();
			expect(composerLayer.hasAttribute('inert')).toBe(false);
			expect(liveChat.dataset.visible).toBe('true');

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'register-surface',
						surface: portableSingletonDescriptor('git'),
						windowId: 'window-main',
					},
					{
						type: 'activate-window-tab',
						windowId: 'window-main',
						surfaceId: 'singleton:git',
					},
				]),
			);
			await tick();
			expect(composerLayer.hasAttribute('inert')).toBe(true);
			expect(liveChat.dataset.visible).toBe('false');
		} finally {
			disconnect();
		}
	});

	it('keeps live composer inert when switching to a missing chat and clears bridge anchor on non-chat tabs', async () => {
		const { layout } = installContext();
		useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		const { container } = renderRoot();
		const liveChat = screen.getByTestId('chat-surface-stub');
		const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		if (!composerLayer) throw new Error('Expected composer layer');
		const sessions = testContext.current?.sessions as {
			selectedChatId: string | null;
			setSelectedChatId: (id: string | null) => void;
		};

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-ghost' },
			]),
		);
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');

		await new Promise((resolve) => setTimeout(resolve, 30));
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			]),
		);
		sessions.setSelectedChatId('chat-a');
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
			]),
		);
		sessions.setSelectedChatId('chat-b');
		await tick();

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: 'singleton:git',
				},
			]),
		);
		sessions.selectedChatId = null;
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(true);

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: chatViewSurfaceId('window-main'),
				},
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
			]),
		);
		sessions.selectedChatId = 'chat-a';
		sessions.setSelectedChatId('chat-a');
		await tick();
		await new Promise((resolve) => setTimeout(resolve, 30));
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');
	});

	it('expires unacknowledged selection-lag bridge after macrotask settlement', async () => {
		const { layout } = installContext();
		useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		const { container } = renderRoot();
		const liveChat = screen.getByTestId('chat-surface-stub');
		const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		if (!composerLayer) throw new Error('Expected composer layer');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-b' },
			]),
		);
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);

		await new Promise((resolve) => setTimeout(resolve, 30));
		await tick();
		const sessions = testContext.current?.sessions as { selectedChatId: string | null };
		expect(sessions.selectedChatId).toBe('chat-a');
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');
	});

	it('bridges cross-window split chat switches without inert/visibility dips while expiring unacknowledged lag and inerting non-chat tabs', async () => {
		const { layout, runtime } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		const { container } = renderRoot();
		const { dips, records, composerLayer, liveChat, disconnect } =
			watchLiveChatLayerDips(container);
		const focusTarget = liveChat.querySelector('textarea')!;
		focusTarget.focus();
		expect(document.activeElement).toBe(focusTarget);

		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		const sessions = testContext.current?.sessions as {
			selectedChatId: string | null;
			setSelectedChatId: (id: string | null) => void;
		};
		const surfaceMain = chatViewSurfaceId('window-main');
		const surfaceSecond = chatViewSurfaceId('window-2');

		runtime.composerAnchorSurfaceId = surfaceSecond;
		layout.publish(layout.revision, { ...layout.snapshot });
		await tick();
		expect(sessions.selectedChatId).toBe('chat-a');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');
		expect(document.activeElement).toBe(focusTarget);
		expect(screen.getByTestId('chat-surface-stub')).toBe(liveChat);

		sessions.setSelectedChatId('chat-b');
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');
		expect(document.activeElement).toBe(focusTarget);

		await new Promise((resolve) => setTimeout(resolve, 30));
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');
		expect(document.activeElement).toBe(focusTarget);

		runtime.composerAnchorSurfaceId = surfaceMain;
		layout.publish(layout.revision, { ...layout.snapshot });
		await tick();
		expect(sessions.selectedChatId).toBe('chat-b');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		sessions.setSelectedChatId('chat-a');
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		await new Promise((resolve) => setTimeout(resolve, 0));
		disconnect();
		expect(records).toEqual([]);
		expect(dips).toEqual([]);

		runtime.composerAnchorSurfaceId = surfaceSecond;
		layout.publish(layout.revision, { ...layout.snapshot });
		await tick();
		expect(sessions.selectedChatId).toBe('chat-a');
		expect(composerLayer.hasAttribute('inert')).toBe(false);

		await new Promise((resolve) => setTimeout(resolve, 30));
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');

		sessions.setSelectedChatId('chat-b');
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-2',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-2',
					surfaceId: 'singleton:git',
				},
			]),
		);
		sessions.selectedChatId = null;
		await tick();
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(liveChat.dataset.visible).toBe('false');
	});

	it('lets the first pointer gesture act in a visible Files pane without moving the composer', async () => {
		const { runtime, workspace } = installContext();
		const { container } = renderRoot();
		const filesWindow = container.querySelector<HTMLElement>(
			'[data-workspace-window-id="window-files"]',
		)!;
		const filesContent = filesWindow.querySelector<HTMLElement>('[data-workspace-window-content]')!;
		const filesRenderer = filesWindow.querySelector<HTMLElement>(
			'[data-testid="surface-renderer-stub"]',
		)!;
		const clicked = vi.fn();
		const wheeled = vi.fn();
		const contextMenu = vi.fn();
		filesRenderer.addEventListener('click', clicked);
		filesRenderer.addEventListener('wheel', wheeled);
		filesRenderer.addEventListener('contextmenu', contextMenu);

		expect(filesContent.hasAttribute('inert')).toBe(false);
		expect(filesContent.hasAttribute('aria-hidden')).toBe(false);
		expect(filesWindow.querySelector('[data-workspace-window-activation-shield]')).toBeNull();
		expect(screen.getByTestId('chat-surface-stub').dataset.visible).toBe('true');

		await fireEvent.pointerDown(filesRenderer, { pointerId: 1, button: 0 });
		await fireEvent.pointerUp(filesRenderer, { pointerId: 1, button: 0 });
		await fireEvent.click(filesRenderer);
		await tick();

		expect(clicked).toHaveBeenCalledOnce();
		expect(workspace.beginWindowPointerInteraction).toHaveBeenCalledWith('window-files', 1);
		expect(workspace.releaseWindowPointerInteraction).toHaveBeenCalledWith('window-files', 1);
		expect(workspace.commitWindowPointerInteraction).toHaveBeenCalledWith('window-files');
		expect(runtime.currentWindowId).toBe('window-files');
		expect(runtime.composerAnchorSurfaceId).toBe(chatViewSurfaceId('window-main'));
		expect(screen.getByTestId('chat-surface-stub').dataset.visible).toBe('true');

		await fireEvent.wheel(filesRenderer, { deltaY: 100 });
		expect(wheeled).toHaveBeenCalledOnce();
		expect(runtime.currentWindowId).toBe('window-files');
		await fireEvent.contextMenu(filesRenderer);
		expect(contextMenu).toHaveBeenCalledOnce();
	});

	it('restores Chat ownership from the detached composer without opening a window gesture', async () => {
		const { runtime, workspace } = installContext();
		const { container } = renderRoot();
		const filesRenderer = container.querySelector<HTMLElement>(
			'[data-workspace-window-id="window-files"] [data-testid="surface-renderer-stub"]',
		)!;
		await fireEvent.pointerDown(filesRenderer, { pointerId: 1, button: 0 });
		await fireEvent.pointerUp(filesRenderer, { pointerId: 1, button: 0 });
		await fireEvent.click(filesRenderer);
		expect(runtime.currentWindowId).toBe('window-files');

		vi.mocked(workspace.noteSurfaceFocus).mockClear();
		vi.mocked(workspace.beginWindowPointerInteraction).mockClear();
		const composerBody = container.querySelector<HTMLElement>('[data-workspace-live-chat-body]')!;
		await fireEvent.pointerDown(composerBody, { pointerId: 2, button: 0 });

		expect(workspace.noteSurfaceFocus).toHaveBeenCalledWith(chatViewSurfaceId('window-main'));
		expect(workspace.beginWindowPointerInteraction).not.toHaveBeenCalled();
		expect(runtime.currentWindowId).toBe('window-main');
	});

	it('releases a pane pointer interaction when pointer-up lands outside its window', async () => {
		const { workspace } = installContext();
		const { container } = renderRoot();
		const filesRenderer = container.querySelector<HTMLElement>(
			'[data-workspace-window-id="window-files"] [data-testid="surface-renderer-stub"]',
		)!;

		await fireEvent.pointerDown(filesRenderer, { pointerId: 9, button: 0 });
		await fireEvent.pointerUp(document.body, { pointerId: 9, button: 0 });

		expect(workspace.releaseWindowPointerInteraction).toHaveBeenCalledWith('window-files', 9);
	});

	it('lets the first click invoke an explicitly targeted action in another Chat panel', async () => {
		const { layout, runtime } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		renderRoot();
		const panelB = screen
			.getAllByTestId('conversation-panel')
			.find((panel) => panel.dataset.chatId === 'chat-b');
		if (!panelB) throw new Error('Expected Chat B panel');

		await fireEvent.pointerDown(panelB, { pointerId: 7, button: 0 });
		await fireEvent.pointerUp(panelB, { pointerId: 7, button: 0 });
		await fireEvent.click(panelB);
		await tick();

		expect(screen.getByTestId('chat-surface-stub').dataset.panelAction).toBe(
			'chat-view:window-chat:chat-b:pause',
		);
		expect(runtime.currentWindowId).toBe('window-chat');
		expect(runtime.composerAnchorSurfaceId).toBe(chatViewSurfaceId('window-chat'));
	});

	it('renders only the active mobile conversation panel in mobile mode', () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);

		renderRoot(true);

		expect(screen.getAllByTestId('conversation-panel')).toHaveLength(1);
		expect(screen.getByTestId('conversation-panel').dataset.chatId).toBe('chat-a');
		expect(screen.getByTestId('chat-surface-stub').dataset.visible).toBe('true');
	});

	it('follows a same-ID owner change in the mobile panel without remounting', async () => {
		installContext();
		const previous = chat('chat-a', 'Chat A', {
			executorId: 'executor-a',
			agentOwnershipEpoch: 'epoch-1',
		});
		const replacement = chat('chat-a', 'Chat A', {
			executorId: 'executor-b',
			agentOwnershipEpoch: 'epoch-2',
		});
		const sessions = useChatCatalog([previous]);
		sessions.confirmController('controller-1');
		renderRoot(true);
		const panel = screen.getByTestId('conversation-panel');
		expect(panelMounts).toHaveLength(1);
		expect(panel.dataset.executor).toBe('executor-a');
		expect(panel.dataset.epoch).toBe('epoch-1');

		sessions.setConnected(false);
		sessions.confirmController('controller-2');
		sessions.setConnected(true);
		await tick();
		expect(sessions.selectedChat).toBeNull();
		expect(screen.getByTestId('conversation-panel')).toBe(panel);
		expect(panelMounts).toHaveLength(1);
		expect(panel.dataset.executor).toBe('executor-a');
		expect(panel.dataset.epoch).toBe('epoch-1');

		sessions.byId = { 'chat-a': replacement };
		await tick();
		expect(screen.getByTestId('conversation-panel')).toBe(panel);
		expect(panelMounts).toHaveLength(1);
		expect(panel.dataset.executor).toBe('executor-b');
		expect(panel.dataset.epoch).toBe('epoch-2');
	});

	it('keeps empty mobile chat chrome interactive without binding the composer', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: null },
			]),
		);
		const { container } = renderRoot(true);
		const chatSurface = screen.getByTestId('chat-surface-stub');
		const layer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		expect(chatSurface.dataset.visible).toBe('false');
		expect(chatSurface.dataset.interactive).toBe('true');
		expect(layer?.getAttribute('aria-hidden')).toBe('false');
		expect(layer?.hasAttribute('inert')).toBe(false);

		const map = portableSingletonDescriptor('chat-map');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'register-surface', surface: map },
				{ type: 'set-mobile-presentation', activeId: map.id, returnStack: [] },
			]),
		);
		await tick();
		expect(screen.getByTestId('chat-surface-stub')).toBe(chatSurface);
		expect(chatSurface.dataset.interactive).toBe('false');
		expect(layer?.hasAttribute('inert')).toBe(true);
	});

	it('replaces the active mobile Chat panel with a transient singleton', async () => {
		const { layout } = installContext();
		const { container } = renderRoot(true);
		const history = portableSingletonDescriptor('git-history');

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [{ type: 'register-surface', surface: history }]),
		);
		await tick();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-mobile-presentation', activeId: history.id, returnStack: [] },
			]),
		);
		await tick();

		expect(screen.queryByTestId('conversation-panel')).toBeNull();
		expect(
			container.querySelector(
				`[role="tabpanel"][data-workspace-surface-id="${history.id}"][aria-hidden="false"]`,
			),
		).not.toBeNull();
	});

	it.each(['chat-board', 'chat-map', 'chat-canvas', 'pull-requests'] as const)(
		'gives mobile %s explicit Back and Close controls',
		async (kind) => {
			const { layout, workspace } = installContext();
			const surface = portableSingletonDescriptor(kind);
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'register-surface', surface },
					{ type: 'set-mobile-presentation', activeId: surface.id, returnStack: [] },
				]),
			);
			renderRoot(true);

			await fireEvent.click(screen.getByRole('button', { name: m.workspace_back() }));
			expect(workspace.mobileBack).toHaveBeenCalledOnce();

			await fireEvent.click(screen.getByRole('button', { name: m.workspace_close_view() }));
			expect(workspace.closeSurface).toHaveBeenCalledWith(surface.id);
		},
	);

	it.each(['chat-map', 'chat-canvas', 'pull-requests'] as const)(
		'disables mobile %s Close while destruction is blocked',
		async (kind) => {
			const { layout, workspace } = installContext();
			const surface = portableSingletonDescriptor(kind);
			workspace.isSurfaceCloseBlocked = () => true;
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'register-surface', surface },
					{ type: 'set-mobile-presentation', activeId: surface.id, returnStack: [] },
				]),
			);
			renderRoot(true);
			const close = screen.getByRole<HTMLButtonElement>('button', {
				name: m.workspace_close_view(),
			});
			expect(close.disabled).toBe(true);
			await fireEvent.click(close);
			expect(workspace.closeSurface).not.toHaveBeenCalled();
		},
	);

	it('opens the selected chat folder picker from a desktop portable surface', async () => {
		installContext({ supportsUpdateProjectPath: true });
		const { container } = renderRoot();
		const files = container.querySelector('[data-workspace-window-id="window-files"]');
		if (!(files instanceof HTMLElement)) throw new Error('Expected the desktop Files window');

		await fireEvent.click(within(files).getByRole('button', { name: 'Choose chat folder' }));
		expect(chatActions.requestProjectPath).toHaveBeenCalledWith(
			expect.objectContaining({ id: 'chat-a' }),
		);
	});

	it('fullscreen hides other windows and restores their exact keyed layout on exit', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		const { container } = renderRoot();
		const beforeRoot = layout.snapshot.desktopRoot;
		const mainWindow = container.querySelector('[data-workspace-window-id="window-main"]')!;
		const gitWindow = container.querySelector('[data-workspace-window-id="window-2"]')!;
		const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
		if (!composerLayer) throw new Error('Expected composer layer');
		expect(container.querySelectorAll('[data-workspace-window-id]')).toHaveLength(3);

		await fireEvent.click(
			container.querySelector('[data-workspace-window-fullscreen="window-2"]') as HTMLButtonElement,
		);

		await waitFor(() => expect(layout.snapshot.fullscreenWindowId).toBe('window-2'));
		expect(container.querySelectorAll('[data-workspace-window-id]')).toHaveLength(3);
		expect(container.querySelector('[data-workspace-window-id="window-main"]')).toBe(mainWindow);
		expect(container.querySelector('[data-workspace-window-id="window-2"]')).toBe(gitWindow);
		expect(mainWindow.classList.contains('hidden')).toBe(true);
		expect(mainWindow.getAttribute('aria-hidden')).toBe('true');
		expect(mainWindow.hasAttribute('inert')).toBe(true);
		expect(composerLayer.getAttribute('aria-hidden')).toBe('true');
		expect(composerLayer.hasAttribute('inert')).toBe(true);
		expect(gitWindow.getAttribute('style')).toContain('width: 100%');
		expect(layout.snapshot.desktopRoot).toBe(beforeRoot);
		expect(layout.snapshot.fullscreenWindowId).toBe('window-2');
		expect(container.querySelectorAll('[data-workspace-window-focus-ring]')).toHaveLength(0);
		const gitPanel = container.querySelector(
			'[data-workspace-surface-id="singleton:git"]',
		) as HTMLElement;
		const labelledBy = gitPanel.getAttribute('aria-labelledby');
		expect(labelledBy).toBe('window-2-tab-singleton:git');
		expect(document.getElementById(labelledBy!)).not.toBeNull();

		await fireEvent.click(
			container.querySelector('[data-workspace-window-fullscreen="window-2"]') as HTMLButtonElement,
		);
		await waitFor(() => expect(layout.snapshot.fullscreenWindowId).toBeNull());
		expect(layout.snapshot.desktopRoot).toBe(beforeRoot);
		expect(mainWindow.classList.contains('hidden')).toBe(false);
		expect(mainWindow.getAttribute('aria-hidden')).toBe('false');
		expect(mainWindow.hasAttribute('inert')).toBe(false);
		expect(composerLayer.getAttribute('aria-hidden')).toBe('false');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(gitWindow.getAttribute('style')).not.toContain('width: 100%');
	});

	it('passes committed dynamic bounds to partition resizers', async () => {
		const { layout, runtime } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		runtime.partitionRatioBounds = { min: 0.3, max: 0.7, adjustable: true };
		renderRoot();
		const separator = screen
			.getAllByRole('separator', { name: m.layout_resize_windows() })
			.find((candidate) => candidate.getAttribute('aria-valuenow') === '50');
		if (!separator) throw new Error('Expected nested partition separator');

		expect(separator.getAttribute('aria-valuemin')).toBe('30');
		expect(separator.getAttribute('aria-valuemax')).toBe('70');
		expect(separator.getAttribute('aria-disabled')).toBe('false');

		runtime.partitionRatioBounds = { min: 0.5, max: 0.5, adjustable: false };
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-partition-ratio', partitionId: 'partition-1', ratio: 0.51 },
			]),
		);
		await tick();
		expect(separator.getAttribute('aria-disabled')).toBe('true');
		expect(separator.getAttribute('tabindex')).toBe('-1');
	});

	it('keeps surviving keyed window identity when another window closes', async () => {
		const { layout } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor('git'),
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
			]),
		);
		const { container } = renderRoot();
		const mainWindow = container.querySelector('[data-workspace-window-id="window-main"]');

		await fireEvent.click(
			container.querySelector('[data-workspace-window-close="window-2"]') as HTMLButtonElement,
		);

		await waitFor(() =>
			expect(container.querySelectorAll('[data-workspace-window-id]')).toHaveLength(2),
		);
		expect(container.querySelector('[data-workspace-window-id="window-main"]')).toBe(mainWindow);
	});

	it('uses the root window drop layer for a chat regardless of active surface kind', async () => {
		const { layout, windowDnd, workspace } = installContext();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: 'singleton:git',
				},
			]),
		);
		const { container } = renderRoot();
		windowDnd.beginChatDrag('chat-b');
		await tick();
		const target = container.querySelector(
			'[data-workspace-window-id="window-main"]',
		) as HTMLElement;
		vi.spyOn(target, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));

		await fireEvent(target, positionedDragEvent('dragover', 95, 50));
		await fireEvent(target, positionedDragEvent('drop', 95, 50));

		await waitFor(() =>
			expect(workspace.openChatInNewWindow).toHaveBeenCalledWith('chat-b', 'window-main', 'right'),
		);
	});

	it('previews window drops outside a registered canvas while leaving canvas drops unobstructed', async () => {
		const { windowDnd, workspace } = installContext();
		const { container } = renderRoot();
		const target = container.querySelector<HTMLElement>(
			'[data-workspace-window-id="window-main"]',
		)!;
		vi.spyOn(target, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
		const canvasElement = document.createElement('div');
		canvasElement.getBoundingClientRect = () => new DOMRect(20, 20, 60, 60);
		target.append(canvasElement);
		const drop = vi.fn();
		const release = windowDnd.registerChatDropTarget('window-main', canvasElement, drop);
		windowDnd.beginChatDrag('chat-b');
		await fireEvent(target, positionedDragEvent('dragover', 50, 50));
		expect(target.querySelector('[data-workspace-window-drop-layer]')).toBeNull();
		await fireEvent(target, positionedDragEvent('dragover', 95, 50));
		expect(target.querySelector('[data-workspace-window-drop-result]')).not.toBeNull();
		await fireEvent(target, positionedDragEvent('dragover', 50, 50));
		expect(target.querySelector('[data-workspace-window-drop-layer]')).toBeNull();
		await fireEvent(target, positionedDragEvent('dragover', 95, 50));
		await fireEvent(target, positionedDragEvent('drop', 95, 50));
		expect(drop).not.toHaveBeenCalled();
		await waitFor(() =>
			expect(workspace.openChatInNewWindow).toHaveBeenCalledWith('chat-b', 'window-main', 'right'),
		);
		release();
	});

	it.each([
		{ label: 'trackpad press -> wait -> click', mode: 'trackpad-click' },
		{ label: 'touch press -> pointerup -> 30ms delay -> click', mode: 'touch-delayed-click' },
		{ label: 'pointercancel (+ 30ms wait)', mode: 'pointer-cancel' },
		{ label: 'pointerup with no click (+ 30ms wait)', mode: 'release-no-click' },
	] as const)(
		'cross-window active chat tab $label syncs selection without inert/visibility/focus dips',
		async ({ mode }) => {
			const originalMatchMedia = window.matchMedia;
			const navNames = ['vendor', 'maxTouchPoints', 'userAgent'] as const;
			const savedNav = new Map<string, PropertyDescriptor | undefined>(
				navNames.map((name) => [name, Object.getOwnPropertyDescriptor(window.navigator, name)]),
			);
			if (mode === 'trackpad-click' || mode === 'release-no-click') {
				window.matchMedia = ((query: string) =>
					query === '(pointer: coarse)'
						? {
								matches: true,
								media: query,
								onchange: null,
								addListener() {},
								removeListener() {},
								addEventListener() {},
								removeEventListener() {},
								dispatchEvent: () => false,
							}
						: originalMatchMedia.call(window, query)) as typeof window.matchMedia;
				Object.defineProperty(window.navigator, 'vendor', {
					value: 'Apple Computer, Inc.',
					configurable: true,
				});
				Object.defineProperty(window.navigator, 'maxTouchPoints', {
					value: 5,
					configurable: true,
				});
				Object.defineProperty(window.navigator, 'userAgent', {
					value:
						'Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1',
					configurable: true,
				});
			}

			const { layout } = installContext();
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'open-chat-in-new-window',
						chatId: 'chat-b',
						targetWindowId: 'window-main',
						edge: 'right',
						newWindowId: 'window-2',
						partitionId: 'partition-1',
					},
				]),
			);
			const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
			const controller = installRealPresentationWorkspace(layout);
			const surfaceMain = chatViewSurfaceId('window-main');
			const surfaceSecond = chatViewSurfaceId('window-2');
			controller.noteSurfaceFocus(surfaceMain);

			const savedUrl = page.url;
			const savedParams = page.params;
			page.url = new URL('http://localhost/chat/chat-a');
			page.params = { id: 'chat-a' };

			const { chatNavigation, navigateToChat, reportOpenError } = createRealChatNavigation(
				sessions,
				async (id: string) => {
					page.url = new URL(`http://localhost/chat/${id}`);
					page.params = { id };
				},
				{
					navigateToBareRoute: async () => {
						page.url = new URL('http://localhost/');
						page.params = {};
					},
				},
			);

			const { container } = renderRoot();
			let routeSync: ReturnType<typeof mountRealRouteSync> | null = null;

			try {
				routeSync = mountRealRouteSync(chatNavigation);
				const { dips, composerLayer, liveChat, disconnect } =
					watchLiveChatLayerDips(container);
				const focusTarget = liveChat.querySelector('textarea')!;
				focusTarget.setAttribute('data-composer-plain-input', '');
				focusTarget.focus();

				await tick();
				await tick();
				expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
				expect(sessions.selectedChatId).toBe('chat-a');
				expect(composerLayer.hasAttribute('inert')).toBe(false);
				expect(liveChat.dataset.visible).toBe('true');
				expect(document.activeElement).toBe(focusTarget);

				const focusLosses: string[] = [];
				focusTarget.addEventListener('blur', () => focusLosses.push('blur'));
				focusTarget.addEventListener('focusout', () => focusLosses.push('focusout'));

				try {
					const windowB = container.querySelector<HTMLElement>(
						'[data-workspace-window-id="window-2"]',
					)!;
					const tabB = Array.from(
						windowB.querySelectorAll<HTMLButtonElement>('button[role="tab"]'),
					).find((el) => el.id === `window-2-tab-${surfaceSecond}`)!;
					expect(tabB).toBeTruthy();
					expect(tabB.getAttribute('aria-selected')).toBe('true');

					const pointerType = mode === 'touch-delayed-click' ? 'touch' : 'mouse';
					const pointerId = mode === 'touch-delayed-click' ? 21 : 7;
					const pointer = (type: 'pointerdown' | 'pointerup' | 'pointercancel') => {
						const event = new PointerEvent(type, {
							bubbles: true,
							cancelable: true,
							pointerType,
							pointerId,
							button: 0,
						});
						Object.defineProperty(event, 'pointerType', { value: pointerType });
						Object.defineProperty(event, 'pointerId', { value: pointerId });
						Object.defineProperty(event, 'button', { value: 0 });
						return event;
					};
					const waitMs = (ms: number) =>
						act(async () => {
							await new Promise((resolve) => setTimeout(resolve, ms));
						});

					await fireEvent(tabB, pointer('pointerdown'));
					if (mode === 'trackpad-click' || mode === 'release-no-click') {
						const downEvent = new MouseEvent('mousedown', {
							bubbles: true,
							cancelable: true,
							button: 0,
						});
						await fireEvent(tabB, downEvent);
						expect(downEvent.defaultPrevented).toBe(true);
						expect(document.activeElement).toBe(focusTarget);
					}

					if (mode === 'pointer-cancel') {
						await fireEvent(tabB, pointer('pointercancel'));
						await waitMs(30);
					} else if (mode === 'release-no-click') {
						await fireEvent(tabB, pointer('pointerup'));
						await waitMs(30);
					} else {
						await fireEvent(tabB, pointer('pointerup'));
						await waitMs(mode === 'trackpad-click' ? 20 : 30);
						expect(sessions.selectedChatId).toBe('chat-a');
						expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
						expect(composerLayer.hasAttribute('inert')).toBe(false);
						expect(liveChat.dataset.visible).toBe('true');
						expect(document.activeElement).toBe(focusTarget);
						expect(navigateToChat).not.toHaveBeenCalled();

						await fireEvent(
							tabB,
							new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }),
						);
						await waitFor(() => expect(sessions.selectedChatId).toBe('chat-b'));
					}

					await waitMs(30);
					await tick();
					expect(reportOpenError).not.toHaveBeenCalled();

					if (mode === 'trackpad-click' || mode === 'touch-delayed-click') {
						expect(sessions.selectedChatId).toBe('chat-b');
						expect(controller.composerAnchorSurfaceId).toBe(surfaceSecond);
						expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-b']);
					} else {
						expect(sessions.selectedChatId).toBe('chat-a');
						expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
						expect(navigateToChat).not.toHaveBeenCalled();
					}
					expect(composerLayer.hasAttribute('inert')).toBe(false);
					expect(liveChat.dataset.visible).toBe('true');
					expect(document.activeElement).toBe(focusTarget);
					expect(focusLosses).toEqual([]);
					expect(dips).toEqual([]);
				} finally {
					disconnect();
				}
			} finally {
				if (routeSync) await routeSync.dispose();
				page.url = savedUrl;
				page.params = savedParams;
				window.matchMedia = originalMatchMedia;
				for (const name of navNames) {
					const descriptor = savedNav.get(name);
					if (descriptor) Object.defineProperty(window.navigator, name, descriptor);
					else Reflect.deleteProperty(window.navigator, name);
				}
			}
		},
	);

	function installRealPresentationWorkspace(layout: WorkspaceLayoutStore) {
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const controller = new WorkspacePresentationController({
		arbiter: new WorkspaceTransitionArbiter(layout, layout),
		terminals: { prepareRendererTransfer: vi.fn(), sessions: {} },
		workspaceContext: { current: null },
		appShell: { isMobile: false, requestComposerFocus: vi.fn() },
		workspaceInteractionGate,
		transientLayers: new TransientLayerRegistry(workspaceInteractionGate),
		files: { get: () => null },
		workflows: { draft: () => null, run: () => null, reconcileRunSessions: vi.fn() },
		singletons: { disposeSurface: vi.fn(), setPresentationVisible: vi.fn() },
		getRouteIdentity: () => page.url.pathname,
	} satisfies ConstructorParameters<typeof WorkspacePresentationController>[0]);

	const baseWorkspace = (testContext.current as Record<string, unknown>).workspace;
	const realWorkspace = Object.create(
		Object.getPrototypeOf(baseWorkspace),
		Object.getOwnPropertyDescriptors(baseWorkspace as object),
	) as Record<string, unknown>;
	Object.defineProperties(realWorkspace, {
		layout: { get: () => controller.layout },
		currentWindowId: { get: () => controller.currentWindowId },
		composerAnchorSurfaceId: { get: () => controller.composerAnchorSurfaceId },
		focusOwner: { get: () => controller.focusOwner },
		focusOwnerRevision: { get: () => controller.focusOwnerRevision },
		isMobile: { get: () => false },
		isChatInteractive: { get: () => controller.isChatInteractive },
	});
	Object.assign(realWorkspace, {
		windowOf: (id: string) => controller.windowOf(id),
		beginWindowPointerInteraction: (w: WorkspaceWindowId, p: number) =>
			controller.beginWindowPointerInteraction(w, p),
		releaseWindowPointerInteraction: (w: WorkspaceWindowId, p: number) =>
			controller.releaseWindowPointerInteraction(w, p),
		cancelWindowPointerInteraction: (w: WorkspaceWindowId, p: number) =>
			controller.cancelWindowPointerInteraction(w, p),
		commitWindowPointerInteraction: (w: WorkspaceWindowId) =>
			controller.commitWindowPointerInteraction(w),
		noteWindowChromeFocus: (w: WorkspaceWindowId, s: string) =>
			controller.noteWindowChromeFocus(w, s),
		noteSurfaceFocus: (s: string) => controller.noteSurfaceFocus(s),
		focusSurface: (s: string) => controller.focusSurface(s, new Set()),
		activateWindow: (w: WorkspaceWindowId) => controller.activateWindow(w),
		openWorkflowSurface: vi.fn(async () => {}),
	});
	(testContext.current as Record<string, unknown>).workspace = realWorkspace;
	return controller;
}

function attachRealWindowCloseService(controller: WorkspacePresentationController) {
	const destruction = new WorkspaceWindowDestructionService({
		layout: controller.layout,
		files: {
			prepareDestructiveViews: vi.fn(async () => vi.fn()),
			destroy: vi.fn(),
			get: vi.fn(() => null),
		},
		workflows: {
			needsCloseConfirmation: () => false,
			captureDraftClose: () => null,
			disposeSurface: () => {},
			reconcileRunSessions: () => {},
			draft: () => null,
			run: () => null,
		},
		singletons: {
			tickets: () => ({ select: () => {} }),
			ticketsIfPresent: () => null,
			disposeSurface: () => {},
			setPresentationVisible: () => {},
			commitIfPresent: () => null,
			chatCanvasIfPresent: () => null,
		},
		surfaceReservations: new Set<string>(),
		windowReservations: new Set<WorkspaceWindowId>(),
		commitDestroyedRemovals: (surfaceIds, plan, resolveTarget) =>
			controller.commitDestroyedRemovals(surfaceIds, plan, resolveTarget),
		confirmClose: vi.fn(async () => true),
		clearAttachmentError: () => {},
		afterTerminalReleased: vi.fn(async () => {}),
		present: (surfaceId) => controller.presentSurface(surfaceId),
	} satisfies ConstructorParameters<typeof WorkspaceWindowDestructionService>[0]);
	return {
		closeWindow: (windowId: WorkspaceWindowId): Promise<boolean> => destruction.close(windowId),
	};
}

function publishWindowABRunLayout(layout: WorkspaceLayoutStore) {
	const runSurface = workflowRunSurface('run-1');
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [
			{
				type: 'open-chat-in-new-window',
				chatId: 'chat-b',
				targetWindowId: 'window-main',
				edge: 'right',
				newWindowId: 'window-2',
				partitionId: 'partition-2',
			},
			{
				type: 'register-surface-in-new-window',
				surface: runSurface,
				targetWindowId: 'window-main',
				edge: 'bottom',
				newWindowId: 'window-3',
				partitionId: 'partition-3',
			},
			{
				type: 'activate-window-tab',
				windowId: 'window-3',
				surfaceId: runSurface.id,
			},
		]),
	);
	return runSurface;
}

it.each([
	{ label: 'immediate navigate', deferredNav: false, failFirstPublish: false },
	{ label: 'deferred navigate', deferredNav: true, failFirstPublish: false },
	{ label: 'retry after one failed publish with deferred navigate', deferredNav: true, failFirstPublish: true },
] as const)(
	'real closeWindow on focused run window atomically anchors Window A and routes once to chat-a ($label)',
	async ({ deferredNav, failFirstPublish }) => {
		const errorSpy = failFirstPublish
			? vi.spyOn(console, 'error').mockImplementation(() => {})
			: null;
		const { layout } = installContext();
		const runSurface = publishWindowABRunLayout(layout);
		const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		sessions.setSelectedChatId('chat-b');

		const controller = installRealPresentationWorkspace(layout);
		const { closeWindow } = attachRealWindowCloseService(controller);
		const surfaceMain = chatViewSurfaceId('window-main');
		const surfaceB = chatViewSurfaceId('window-2');
		const runWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, runSurface.id)!;
		expect(runWindowId).toBeTruthy();

		const route = installReactiveRouteUrl('/', '?workflowRun=run-1');
		const navGate = Promise.withResolvers<void>();
		let firstNav = true;
		const { chatNavigation, navigateToChat } = createRealChatNavigation(
			sessions,
			async (id: string) => {
				if (deferredNav && firstNav) {
					firstNav = false;
					await navGate.promise;
				}
				route.setChatRoute(id);
			},
		);

		const { container } = renderRoot();
		let routeSync: ReturnType<typeof mountRealRouteSync> | null = null;
		try {
			await tick();
			await tick();

			controller.noteSurfaceFocus(surfaceB);
			controller.noteSurfaceFocus(runSurface.id);
			expect(controller.composerAnchorSurfaceId).toBe(surfaceB);
			routeSync = mountRealRouteSync(chatNavigation);
			await tick();
			await tick();
			expect(navigateToChat).not.toHaveBeenCalled();

			const layerBefore = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
			const stubBefore =
				layerBefore?.querySelector<HTMLElement>('[data-testid="chat-surface-stub"]') ??
				screen.getByTestId<HTMLElement>('chat-surface-stub');
			expect(layerBefore?.hasAttribute('inert')).toBe(false);
			expect(stubBefore.dataset.visible).toBe('true');

			const originalPublish = layout.publish.bind(layout);
			let failedPublishOnce = false;
			const publishSpy = failFirstPublish
				? vi.spyOn(layout, 'publish').mockImplementation((rev, next) => {
						if (!failedPublishOnce) {
							failedPublishOnce = true;
							return false;
						}
						return originalPublish(rev, next);
					})
				: null;

			const { dips, composerLayer, liveChat, disconnect } = watchLiveChatLayerDips(container);
			try {
				const closing = closeWindow(runWindowId);
				await waitFor(() => expect(navigateToChat).toHaveBeenCalled());

				if (deferredNav) navGate.resolve();
				await expect(closing).resolves.toBe(true);
				if (failFirstPublish) expect(failedPublishOnce).toBe(true);
				await waitTimeout(40);
				await tick();
				await tick();

				expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-a']);
				expect(navigateToChat).toHaveBeenCalledTimes(1);
				expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
				expect(sessions.selectedChatId).toBe('chat-a');
				expect(composerLayer.hasAttribute('inert')).toBe(false);
				expect(liveChat.dataset.visible).toBe('true');
				expect(dips).toEqual([]);
			} finally {
				disconnect();
				publishSpy?.mockRestore();
			}
		} finally {
			if (routeSync) await routeSync.dispose();
			route.restore();
			errorSpy?.mockRestore();
		}
	},
);


function installReactiveRouteUrl(initialPathname: string, initialSearch = '', initialId?: string) {
	const originalUrlDesc = Object.getOwnPropertyDescriptor(page, 'url');
	const originalParamsDesc = Object.getOwnPropertyDescriptor(page, 'params');
	const state = new SvelteMap<string, string>([
		['pathname', initialPathname],
		['search', initialSearch],
	]);
	if (initialId !== undefined) state.set('id', initialId);
	Object.defineProperty(page, 'url', {
		configurable: true,
		get: () =>
			new URL(`http://localhost${state.get('pathname') ?? '/'}${state.get('search') ?? ''}`),
	});
	Object.defineProperty(page, 'params', {
		configurable: true,
		get: () => {
			const id = state.get('id');
			return id !== undefined ? { id } : {};
		},
	});
	return {
		setChatRoute(id: string) {
			state.set('pathname', `/chat/${id}`);
			state.set('search', '');
			state.set('id', id);
		},
		restore() {
			if (originalUrlDesc) Object.defineProperty(page, 'url', originalUrlDesc);
			if (originalParamsDesc) Object.defineProperty(page, 'params', originalParamsDesc);
		},
	};
}

function mountRealRouteSync(chatNavigation: AppShellChatNavigationController) {
	const routeHost = document.createElement('div');
	document.body.appendChild(routeHost);
	const RouteSyncHost = (() => {
		bindAppShellRoute(chatNavigation);
		return {};
	}) as unknown as Component;
	const mounted = mount(RouteSyncHost, { target: routeHost });
	return {
		async dispose() {
			await unmount(mounted);
			routeHost.remove();
		},
	};
}

function createRealChatNavigation(
	sessions: ChatSessionsStore,
	navigateToChat: (id: string) => Promise<void>,
	options: { navigateToBareRoute?: () => Promise<void> } = {},
) {
	const navigateSpy = vi.fn(navigateToChat);
	const reportOpenError = vi.fn();
	const controller = new AppShellChatNavigationController({
		get routeChatId() {
			return page.params.id as string | undefined;
		},
		get selectedChatId() {
			return sessions.selectedChatId;
		},
		isLoadingChats: false,
		get focusedChatId() {
			return sessions.selectedChatId;
		},
		hasChat: (id: string) => sessions.hasChat(id),
		showChatInCurrentWindow: async (id: string) => {
			sessions.setSelectedChatId(id);
		},
		setSelectedChatId: (id: string | null) => {
			sessions.setSelectedChatId(id);
		},
		navigateToChat: navigateSpy,
		navigateToBareRoute: options.navigateToBareRoute ?? (async () => {}),
		requestComposerFocus: () => {},
		requestSidebarRecenter: () => {},
		reportOpenError,
		reportDeleteError: () => {},
	});
	return { chatNavigation: controller, navigateToChat: navigateSpy, reportOpenError };
}

function watchLiveChatLayerDips(container: HTMLElement) {
	const liveChat = screen.getByTestId('chat-surface-stub');
	const composerLayer = container.querySelector('[data-workspace-live-chat-body]')?.parentElement;
	if (!composerLayer) throw new Error('Expected composer layer');
	const dips: string[] = [];
	const records: MutationRecord[] = [];
	const afterValue = (
		record: MutationRecord,
		batch: readonly MutationRecord[],
		index: number,
	): string | null => {
		if (!(record.target instanceof Element) || !record.attributeName) return null;
		for (let next = index + 1; next < batch.length; next += 1) {
			const candidate = batch[next];
			if (
				candidate.target === record.target &&
				candidate.attributeName === record.attributeName
			) {
				return candidate.oldValue;
			}
		}
		if (record.oldValue === null) return record.target.getAttribute(record.attributeName);
		if (record.attributeName === 'inert') return null;
		if (record.attributeName === 'data-visible') {
			return record.oldValue === 'true' ? 'false' : 'true';
		}
		return record.target.getAttribute(record.attributeName);
	};
	const observer = new MutationObserver((batch) => {
		batch.forEach((record, index) => {
			records.push(record);
			if (record.type !== 'attributes') return;
			if (
				record.target === composerLayer &&
				record.attributeName === 'inert' &&
				(record.oldValue === null || afterValue(record, batch, index) !== null)
			) {
				dips.push('inert');
			}
			if (
				record.target === liveChat &&
				record.attributeName === 'data-visible' &&
				afterValue(record, batch, index) !== 'true'
			) {
				dips.push('data-visible');
			}
		});
	});
	observer.observe(composerLayer, {
		attributes: true,
		attributeFilter: ['inert'],
		attributeOldValue: true,
	});
	observer.observe(liveChat, {
		attributes: true,
		attributeFilter: ['data-visible'],
		attributeOldValue: true,
	});
	return {
		dips,
		records,
		composerLayer,
		liveChat,
		reset() {
			dips.length = 0;
			records.length = 0;
		},
		disconnect() {
			observer.disconnect();
		},
	};
}

function tabButtonForWindow(container: HTMLElement, windowId: string, surfaceId: string) {
	const win = container.querySelector<HTMLElement>(`[data-workspace-window-id="${windowId}"]`)!;
	const tab = Array.from(win.querySelectorAll<HTMLButtonElement>('button[role="tab"]')).find(
		(el) => el.id === `${windowId}-tab-${surfaceId}`,
	);
	if (!tab) throw new Error(`Expected tab for ${windowId} ${surfaceId}`);
	return tab;
}

function windowPointerEvent(
	type: 'pointerdown' | 'pointerup' | 'pointercancel',
	pointerType: string,
	pointerId: number,
) {
	const event = new PointerEvent(type, {
		bubbles: true,
		cancelable: true,
		pointerType,
		pointerId,
		button: 0,
	});
	Object.defineProperty(event, 'pointerType', { value: pointerType });
	Object.defineProperty(event, 'pointerId', { value: pointerId });
	Object.defineProperty(event, 'button', { value: 0 });
	return event;
}

async function waitTimeout(ms: number) {
	await act(async () => {
		await new Promise((resolve) => setTimeout(resolve, ms));
	});
}

it.each(['click', 'pointercancel'] as const)(
	'3-window run route %s on Window 2 chat tab never navigates to anchor chat A on pointerdown',
	async (mode) => {
		const { layout } = installContext();
		const runSurface = publishWindowABRunLayout(layout);
		const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
		sessions.setSelectedChatId('chat-a');

		const controller = installRealPresentationWorkspace(layout);
		const surfaceMain = chatViewSurfaceId('window-main');
		const surfaceSecond = chatViewSurfaceId('window-2');
		const window3Id = windowIdOfSurface(layout.snapshot.desktopRoot, runSurface.id)!;
		expect(window3Id).toBeTruthy();

		const route = installReactiveRouteUrl('/', '?workflowRun=run-1');
		const runUrlHref = `http://localhost${workflowRunHref('run-1')}`;
		const { chatNavigation, navigateToChat } = createRealChatNavigation(sessions, async () => {});
		navigateToChat.mockImplementation(async (id: string) => {
			route.setChatRoute(id);
		});

		const { container } = renderRoot();
		let routeSync: ReturnType<typeof mountRealRouteSync> | null = null;
		try {
			const liveChat = screen.getByTestId('chat-surface-stub');
			const focusTarget = liveChat.querySelector('textarea')!;
			focusTarget.focus();
			await tick();
			await tick();

			controller.noteSurfaceFocus(surfaceMain);
			controller.noteSurfaceFocus(runSurface.id);
			expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
			expect(controller.currentWindowId).toBe(window3Id);
			routeSync = mountRealRouteSync(chatNavigation);
			await tick();
			await tick();

			expect(navigateToChat).not.toHaveBeenCalled();
			expect(page.url.href).toBe(runUrlHref);

			const tabB = tabButtonForWindow(container, 'window-2', surfaceSecond);
			await fireEvent(tabB, windowPointerEvent('pointerdown', 'mouse', 31));
			await tick();
			await tick();
			expect(navigateToChat).not.toHaveBeenCalled();
			expect(sessions.selectedChatId).toBe('chat-a');
			expect(page.url.href).toBe(runUrlHref);

			if (mode === 'pointercancel') {
				await fireEvent(tabB, windowPointerEvent('pointercancel', 'mouse', 31));
				await waitTimeout(30);
				await tick();
				expect(navigateToChat).not.toHaveBeenCalled();
				expect(page.url.href).toBe(runUrlHref);
				expect(page.url.searchParams.get('workflowRun')).toBe('run-1');
				expect(sessions.selectedChatId).toBe('chat-a');
			} else {
				await fireEvent(
					tabB,
					new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }),
				);
				await waitFor(() => expect(sessions.selectedChatId).toBe('chat-b'));
				await waitTimeout(30);
				await tick();
				expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-b']);
				expect(navigateToChat).toHaveBeenCalledTimes(1);
			}
		} finally {
			if (routeSync) await routeSync.dispose();
			route.restore();
		}
	},
);

it('deferred navigateToChat(B) settling while A tab is pressed syncs A exactly once on click with zero dips', async () => {
	const { layout } = installContext();
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [
			{
				type: 'open-chat-in-new-window',
				chatId: 'chat-b',
				targetWindowId: 'window-main',
				edge: 'right',
				newWindowId: 'window-2',
				partitionId: 'partition-2',
			},
		]),
	);
	const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
	sessions.setSelectedChatId('chat-a');

	const controller = installRealPresentationWorkspace(layout);
	const surfaceMain = chatViewSurfaceId('window-main');
	const surfaceSecond = chatViewSurfaceId('window-2');
	controller.noteSurfaceFocus(surfaceMain);

	const route = installReactiveRouteUrl('/chat/chat-a', '', 'chat-a');
	const firstGate = Promise.withResolvers<void>();
	let callIndex = 0;
	const { chatNavigation, navigateToChat } = createRealChatNavigation(
		sessions,
		async (id: string) => {
			const current = ++callIndex;
			if (current === 1) {
				await firstGate.promise;
			}
			route.setChatRoute(id);
		},
	);

	const { container } = renderRoot();
	const routeSync = mountRealRouteSync(chatNavigation);
	const { dips, composerLayer, liveChat, disconnect } = watchLiveChatLayerDips(container);
	const focusTarget = liveChat.querySelector('textarea')!;

	try {
		await tick();
		await tick();
		focusTarget.focus();
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		const tabB = tabButtonForWindow(container, 'window-2', surfaceSecond);
		const tabA = tabButtonForWindow(container, 'window-main', surfaceMain);
		await fireEvent(tabB, windowPointerEvent('pointerdown', 'mouse', 5));
		await fireEvent(tabB, windowPointerEvent('pointerup', 'mouse', 5));
		await fireEvent(tabB, new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
		await waitFor(() => expect(navigateToChat).toHaveBeenCalledTimes(1));
		expect(navigateToChat.mock.calls[0]?.[0]).toBe('chat-b');

		await fireEvent(tabA, windowPointerEvent('pointerdown', 'mouse', 6));
		await tick();
		await tick();
		expect(controller.currentWindowId).toBe('window-main');
		expect(controller.composerAnchorSurfaceId).toBe(surfaceSecond);

		firstGate.resolve();
		await act(async () => {
			await firstGate.promise;
			await tick();
		});
		await waitTimeout(20);
		await tick();
		expect(page.url.pathname).toBe('/chat/chat-b');
		expect(page.params.id).toBe('chat-b');
		expect(navigateToChat).toHaveBeenCalledTimes(1);
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');

		await fireEvent(tabA, windowPointerEvent('pointerup', 'mouse', 6));
		await fireEvent(tabA, new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
		await waitFor(() => expect(navigateToChat).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(sessions.selectedChatId).toBe('chat-a'));
		await waitTimeout(30);
		await tick();

		expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-b', 'chat-a']);
		expect(sessions.selectedChatId).toBe('chat-a');
		expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
		expect(page.url.pathname).toBe('/chat/chat-a');
		expect(page.params.id).toBe('chat-a');
		expect(composerLayer.hasAttribute('inert')).toBe(false);
		expect(liveChat.dataset.visible).toBe('true');
		expect(document.activeElement).toBe(focusTarget);
		expect(dips).toEqual([]);
	} finally {
		disconnect();
		await routeSync.dispose();
		route.restore();
	}
});

it('removing focused workflow run from layout syncs back to anchored chat B via navigateToChat', async () => {
	const { layout } = installContext();
	const runSurface = publishWindowABRunLayout(layout);
	const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
	sessions.setSelectedChatId('chat-b');

	const controller = installRealPresentationWorkspace(layout);
	const surfaceB = chatViewSurfaceId('window-2');
	const window3Id = windowIdOfSurface(layout.snapshot.desktopRoot, runSurface.id)!;
	controller.noteSurfaceFocus(surfaceB);

	const route = installReactiveRouteUrl('/', '?workflowRun=run-1');
	const { chatNavigation, navigateToChat } = createRealChatNavigation(
		sessions,
		async (id: string) => {
			route.setChatRoute(id);
		},
	);

	renderRoot();
	let routeSync: ReturnType<typeof mountRealRouteSync> | null = null;
	try {
		const focusTarget = screen.getByTestId('chat-surface-stub').querySelector('textarea')!;
		focusTarget.focus();
		await tick();
		controller.noteSurfaceFocus(runSurface.id);
		expect(controller.composerAnchorSurfaceId).toBe(surfaceB);
		expect(controller.currentWindowId).toBe(window3Id);
		routeSync = mountRealRouteSync(chatNavigation);
		await tick();
		await tick();
		expect(navigateToChat).not.toHaveBeenCalled();

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [{ type: 'close-window', windowId: window3Id }]),
		);
		expect(layout.surface(runSurface.id)).toBeNull();

		await waitFor(() => expect(navigateToChat).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(sessions.selectedChatId).toBe('chat-b'));
		expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-b']);
	} finally {
		if (routeSync) await routeSync.dispose();
		route.restore();
	}
});

it('cancelled press on B while viewing run still syncs back to anchor A when run is deleted', async () => {
	const { layout } = installContext();
	const runSurface = publishWindowABRunLayout(layout);
	const sessions = useChatCatalog([chat('chat-a', 'Chat A'), chat('chat-b', 'Chat B')]);
	sessions.setSelectedChatId('chat-a');

	const controller = installRealPresentationWorkspace(layout);
	const surfaceMain = chatViewSurfaceId('window-main');
	const surfaceSecond = chatViewSurfaceId('window-2');
	const window3Id = windowIdOfSurface(layout.snapshot.desktopRoot, runSurface.id)!;
	controller.noteSurfaceFocus(surfaceMain);

	const route = installReactiveRouteUrl('/', '?workflowRun=run-1');
	const { chatNavigation, navigateToChat } = createRealChatNavigation(
		sessions,
		async (id: string) => {
			route.setChatRoute(id);
		},
	);

	const { container } = renderRoot();
	let routeSync: ReturnType<typeof mountRealRouteSync> | null = null;
	try {
		const focusTarget = screen.getByTestId('chat-surface-stub').querySelector('textarea')!;
		focusTarget.focus();
		await tick();
		controller.noteSurfaceFocus(runSurface.id);
		expect(controller.composerAnchorSurfaceId).toBe(surfaceMain);
		routeSync = mountRealRouteSync(chatNavigation);
		await tick();
		await tick();
		expect(navigateToChat).not.toHaveBeenCalled();

		const tabB = tabButtonForWindow(container, 'window-2', surfaceSecond);
		await fireEvent(tabB, windowPointerEvent('pointerdown', 'mouse', 41));
		await tick();
		await tick();
		await fireEvent(tabB, windowPointerEvent('pointercancel', 'mouse', 41));
		await waitTimeout(30);
		await tick();
		expect(navigateToChat).not.toHaveBeenCalled();

		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [{ type: 'close-window', windowId: window3Id }]),
		);
		expect(layout.surface(runSurface.id)).toBeNull();

		await waitFor(() => expect(navigateToChat).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(sessions.selectedChatId).toBe('chat-a'));
		expect(navigateToChat.mock.calls.map(([id]) => id)).toEqual(['chat-a']);
	} finally {
		if (routeSync) await routeSync.dispose();
		route.restore();
	}
});
});
