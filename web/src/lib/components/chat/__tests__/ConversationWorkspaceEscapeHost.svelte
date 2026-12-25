<script lang="ts">
	import { ChatArchiveProjectionState } from '$lib/chat/sessions/chat-archive-projection-state.svelte.js';
	import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
	import { ChatSettingsMutations } from '$lib/chat/sessions/chat-settings-mutations.js';
	import { COMPOSER_STATUS_BAR_DEFAULTS } from '$lib/chat/composer/composer-status-bar.js';
	import { unusedSingletonFactories } from '$lib/app/__tests__/unused-singleton-factories';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	setExecutorsTestContext();
	import { onDestroy, tick, untrack } from 'svelte';
	import ConversationWorkspace from '../ConversationWorkspace.svelte';
	import ConversationPanel from '../ConversationPanel.svelte';
	import {
		setAppShell,
		setChatSessions,
		setScheduledPrompts,
		setSidebarOrder,
		setLocalSettings,
		setModelCatalog,
		setNotifications,
		setReadReceiptOutbox,
		setRemoteSettings,
		setWs,
		setConversationEvents,
		getWs,
		setWorkspaceCoordinator,
		setWorkflowWorkspace,
		setWorkspaceShortcuts,
		setTransientLayers,
		setGitQuickSummary,
		setGitBranchActions,
		setChatProcessingReconciler,
		setChatDrafts,
		setConversationUi,
		setConversationLifecycles,
		setConversationPanels,
		setProjectResolution,
		setSingletonSurfaces,
		setConversationCommands,
	} from '$lib/context';
	import { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
	import {
		ConversationCommandsRegistry,
		type ConversationCommands,
	} from '$lib/app/conversation-commands.svelte.js';
	import { createGitSurfaceTestDeps } from '$lib/git/__tests__/git-surface-test-deps.js';
	import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
	import { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
	import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import { ConversationEvents } from '$lib/chat/sync/conversation-events.js';
	import type {
		ChatProcessingPresentation,
		ChatProcessingPresentationRegistry,
	} from '$lib/chat/sync/chat-processing-reconciler.svelte.js';
	import KeyboardShortcuts from '$lib/components/shared/KeyboardShortcuts.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import {
		WorkspaceShortcutDispatcher,
		type WorkspaceShortcutDeps,
	} from '$lib/workspace/workspace-shortcuts';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import { CANONICAL_CHAT_SURFACE_ID } from '$lib/workspace/canonical-layout.js';
	import { GitQuickSummaryStore } from '$lib/git/surface/git-quick-summary.svelte.js';
	import { GitBranchSelectorState } from '$lib/git/targets/git-branch-selector-state.svelte.js';
	import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
	import { AsyncQuestionController } from '$lib/chat/conversation/async-question-controller.svelte.js';
	import { setAsyncQuestionController } from '$lib/chat/conversation/async-question-context.js';
	import { ConversationLifecycleRegistry } from '$lib/chat/conversation/conversation-lifecycle-registry.svelte.js';
	import { ConversationPanelRegistry } from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
	import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
	import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
	import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
	import GitBranchSelector from '$lib/components/git/GitBranchSelector.svelte';
	import type { FocusOwner, ChatViewSurfaceId, WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import type { WorkflowSidebarRun } from '$shared/workflow-types.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { AgentMetadata } from '$lib/agents/model-catalog-store.svelte.js';
	import { sameFocusOwner } from '$lib/workspace/workspace-presentation-controller.svelte.js';
	import type { ChatProcessingPhase, ScriptResultContent } from '$shared/chat-types';
	import type { ScriptPermissionDenialNavigationController } from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
	import { setScriptPermissionDenialNavigation } from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
	import { seedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
	import GarconScriptResultSummary from '../transcript/rows/GarconScriptResultSummary.svelte';

	interface ConversationWorkspaceEscapeHostProps {
		gitControls?: boolean;
		executionPolicy?: 'conversation' | 'literal' | null;
		onPatchActivity?: (chatId: string, timestamp: string) => void;
		fetchProjectResolution?: ConstructorParameters<typeof ProjectResolutionStore>[0];
		commit?: CommitController;
		quickSummary?: GitQuickSummaryStore;
		onOpenCommit?: WorkspaceCoordinator['openSingletonAsTab'];
		notifications?: ReturnType<typeof createNotificationsStore>;
		permissionNavigation?: ScriptPermissionDenialNavigationController;
		transcriptViewId?: string;
		denialContent?: ScriptResultContent;
		denialPanelChatId?: string;
		policyConnected?: boolean;
		owningRuns?: readonly WorkflowSidebarRun[];
		swapDraggedOpenChats?: boolean;
		mobile?: boolean;
		sourceWindowId?: WorkspaceWindowId;
		usePanelActions?: boolean;
		onOpenDelegate?: WorkspaceCoordinator['openRelated'];
		onOpenOwningRun?: (request: OwningRunRequest) => Promise<unknown>;
		workflowOwnerEpoch?: number;
	}

	export type OwningRunRequest = Parameters<WorkspaceCoordinator['openRelated']>[0] & {
		target: { kind: 'run'; runId: string };
	};

	let {
		gitControls = false,
		executionPolicy = 'conversation',
		onPatchActivity,
		fetchProjectResolution,
		commit,
		quickSummary,
		onOpenCommit,
		notifications,
		permissionNavigation,
		transcriptViewId,
		denialContent,
		denialPanelChatId = 'chat-1',
		policyConnected = false,
		owningRuns = [],
		swapDraggedOpenChats = true,
		mobile = false,
		sourceWindowId = 'window-main',
		usePanelActions = false,
		onOpenDelegate,
		onOpenOwningRun,
		workflowOwnerEpoch = 0,
	}: ConversationWorkspaceEscapeHostProps = $props();

	untrack(() => {
		if (permissionNavigation) setScriptPermissionDenialNavigation(permissionNavigation);
	});

	let selectedChat = $state<ChatSessionRecord>({
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		title: 'Running chat',
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: '2026-01-01T00:00:00.000Z',
		lastActivityAt: '2026-01-01T00:00:00.000Z',
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: true,
		processingPhase: 'running',
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
	});
	const chatDrafts = new ChatDraftStore();
	setChatDrafts(chatDrafts);
	const conversationCommands = new ConversationCommandsRegistry();
	setConversationCommands(conversationCommands);
	setAsyncQuestionController(new AsyncQuestionController());
	const gitDeps = createGitSurfaceTestDeps();
	const singletonSurfaces = new SingletonSurfaceRegistry({
		...unusedSingletonFactories,
		...gitDeps,
		createCommit: () => commit ?? new CommitController(gitDeps),
		createPullRequests: () => new PullRequestsStore(),
	});
	setSingletonSurfaces(singletonSurfaces);
	onDestroy(() => singletonSurfaces.destroy());
	function getInitialProjectResolver() {
		return (
			fetchProjectResolution ??
			(async (target) => ({
				target,
				resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
			}))
		);
	}
	const projectResolution = new ProjectResolutionStore(getInitialProjectResolver());
	setProjectResolution(projectResolution);
	onDestroy(() => projectResolution.destroy());
	const conversationUi = new ConversationUiState();
	setConversationUi(conversationUi);

	const archive = new ChatArchiveProjectionState();
	let delegate = $state<ChatSessionRecord | null>(null);
	const sessions = {
		childrenByParent: new Map<string, readonly ChatSessionRecord[]>(),
		get workflowRuns() {
			return owningRuns;
		},
		settingsMutations: new ChatSettingsMutations(),
		get selectedChatId() {
			return selectedChat.id;
		},
		get selectedChat() {
			return selectedChat;
		},
		get byId() {
			const records = { [selectedChat.id]: selectedChat };
			if (delegate) records[delegate.id] = delegate;
			return archive.projectRecords(records);
		},
		get orderedChats() {
			return [selectedChat];
		},
		get order() {
			return [selectedChat.id];
		},
		startupByChatId: {},
		hasChat: (chatId: string) => chatId === selectedChat.id,
		isDraft: () => false,
		isChatProcessing: (chatId: string) => chatId === selectedChat.id && selectedChat.isProcessing,
		processingPhase: () => selectedChat.processingPhase,
		patchDraftStartup: () => {},
		patchPreview: () => {},
		patchActivity: (chatId: string, timestamp: string) => onPatchActivity?.(chatId, timestamp),
		patchChat: () => {},
		patchLastReadAt: () => {},
		applyStartEntry: () => {},
		upsertServerChat: () => {},
		applyServerDeletion: () => {},
		setSelectedChatId: () => {},
		applyProcessingEvent: () => {},
		reconcileProcessing: () => {},
		quietRefreshChats: () => Promise.resolve(),
	};

	setScheduledPrompts(new ScheduledPromptsStore());
	setChatSessions(sessions as never);
	const workflowWorkspace = {
		get ownerEpoch() {
			return workflowOwnerEpoch;
		},
	} satisfies Pick<WorkflowWorkspace, 'ownerEpoch'>;
	setWorkflowWorkspace(workflowWorkspace as WorkflowWorkspace);
	setSidebarOrder({ moveChatToBoundary: async () => null });
	setLocalSettings({
		hiddenToolTypes: [],
		...COMPOSER_STATUS_BAR_DEFAULTS,
		get swapDraggedOpenChats() {
			return swapDraggedOpenChats;
		},
		autoScrollToBottom: true,
		get composerStatusBarCommit() {
			return gitControls;
		},
		get composerStatusBarGitBranch() {
			return gitControls;
		},
		chatMaxWidth: 'default',
	} as never);
	setNotifications(untrack(() => notifications ?? createNotificationsStore()));
	setAppShell({
		get isMobile() {
			return mobile;
		},
		requestComposerFocus: () => {},
		openNewChatDialog: () => {},
	} as never);
	setWs({
		get isConnected() {
			return policyConnected;
		},
		onMessageType: () => () => {},
		onConnectionChange: () => () => {},
		addMessageConsumer: () => () => {},
		sendRequest: () => Promise.resolve({}),
	} as never);
	setConversationEvents(new ConversationEvents(getWs()));
	let processingPresentation: ChatProcessingPresentation | null = null;
	const processingReconciler = {
		addPresentation: (presentation: ChatProcessingPresentation) => {
			processingPresentation = presentation;
			return () => {
				if (processingPresentation === presentation) processingPresentation = null;
			};
		},
	} satisfies ChatProcessingPresentationRegistry;
	setChatProcessingReconciler(processingReconciler);
	setReadReceiptOutbox({
		enqueue: () => {},
	} as never);
	setRemoteSettings({} as never);
	setModelCatalog({
		isValidated: true,
		getAgent: (id: string): AgentMetadata | null => executionPolicy === null ? null : ({
			selectionLabel: 'Model',
			inputFormatByModel: {},
			id, label: id, executionPolicy, defaultModel: 'sonnet',
			supportsCompact: false, supportsFork: true, supportsForkAtMessage: true,
			supportsForkWhileRunning: true, supportsUpdateProjectPath: true, supportsSteering: true, supportsSingleQuery: true,
			supportsImages: false, fileAttachmentMimeTypes: [], acceptsApiProviderEndpoints: false,
			supportedProtocols: [], authLoginSupported: false, supportedPermissionModes: [],
			supportedThinkingModes: [], settings: [], defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
		}),
		forExecutor() {
			return this;
		},
		selectionValueFor: (_agentId: string, model: string) => model,
		selectionFor: (_agentId: string, model: string) => ({
			model,
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		}),
		isLocalModel: () => false,
		getAgentLabel: (agentId: string) => agentId,
		getDefaultAgentSettings: (agentId: string) => ({
			ownerId: agentId,
			schemaVersion: 1,
			values: {},
		}),
		getPermissionModes: () => ['default', 'acceptEdits', 'manualBypass', 'bypassPermissions'],
		getThinkingModes: () => ['none', 'low', 'medium', 'high', 'xhigh', 'max'],
		supportsUpdateProjectPath: () => true,
		supportsFork: () => true,
		supportsForkWhileRunning: () => true,
		supportsSteering: (agentId: string) => agentId === 'claude' || agentId === 'codex',
	} as never);

	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const transientLayers = new TransientLayerRegistry(workspaceInteractionGate);
	type WorkspaceTestPort = WorkspaceShortcutDeps['workspace'] &
		Pick<
			WorkspaceCoordinator,
			| 'currentWindowId'
			| 'composerAnchorSurfaceId'
			| 'focusChat'
			| 'focusMobileSingleton'
			| 'openForkedChat'
			| 'openSingletonAsTab'
			| 'windowOf'
			| 'focusOwnerRevision'
		>;
	let workspaceFocusOwner = $state<FocusOwner>({
		kind: 'surface',
		surfaceId: CANONICAL_CHAT_SURFACE_ID,
	});
	let workspaceFocusOwnerRevision = $state(0);
	const openedForkChatIds: string[] = [];
	const workspace: WorkspaceTestPort & {
		openRelated(request: Parameters<WorkspaceCoordinator['openRelated']>[0]): Promise<unknown>;
	} = {
		get focusOwner() {
			return workspaceFocusOwner;
		},
		set focusOwner(owner: FocusOwner) {
			if (sameFocusOwner(workspaceFocusOwner, owner)) return;
			workspaceFocusOwner = owner;
			workspaceFocusOwnerRevision += 1;
		},
		get focusOwnerRevision() {
			return workspaceFocusOwnerRevision;
		},
		isSurfacePresented: (surfaceId: string) => surfaceId === CANONICAL_CHAT_SURFACE_ID,
		focusPreviousTabInFocusedWindow: () => false,
		focusNextTabInFocusedWindow: () => false,
		cycleWindowFocus: () => undefined,
		toggleWindowFullscreen: async () => undefined,
		isMobile: false,
		layout: {
			surface: (surfaceId: string) =>
				surfaceId === CANONICAL_CHAT_SURFACE_ID
					? { id: CANONICAL_CHAT_SURFACE_ID, type: 'chat' as const, chatId: 'chat-1' }
					: null,
		},
		get currentWindowId() {
			return 'window-main' as const;
		},
		get composerAnchorSurfaceId() {
			return CANONICAL_CHAT_SURFACE_ID;
		},
		focusChat: () => Promise.resolve(),
		focusMobileSingleton: () => Promise.resolve(),
		openSingletonAsTab: (...args) => onOpenCommit?.(...args) ?? Promise.resolve(),
		openForkedChat: (chatId: string) => {
			openedForkChatIds.push(chatId);
			return Promise.resolve(CANONICAL_CHAT_SURFACE_ID);
		},
		windowOf: () => sourceWindowId,
		openRelated(request) {
			const { target } = request;
			if (target.kind === 'chat') return onOpenDelegate?.(request) ?? Promise.resolve(null);
			return onOpenOwningRun?.({ ...request, target }) ?? Promise.resolve(null);
		},
	};
	const workspaceShortcuts = new WorkspaceShortcutDispatcher({
		workspace,
		transients: transientLayers,
		appShell: {} as never,
		navigation: {} as never,
		commands: { execute: async () => false, isEnabled: () => false },
		localSettings: { globalShortcuts: {} } as never,
		onError: () => undefined,
	});
	setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
	setWorkspaceShortcuts(workspaceShortcuts);
	setTransientLayers(transientLayers);
	function getQuickSummary(): GitQuickSummaryStore {
		return quickSummary ?? new GitQuickSummaryStore();
	}
	setGitQuickSummary(getQuickSummary());
	const quickGitBranches = new GitBranchSelectorState();
	setGitBranchActions(quickGitBranches);
	const conversationLifecycles = new ConversationLifecycleRegistry({
		sessions,
		processing: processingReconciler,
		conversationUi,
	});
	setConversationLifecycles(conversationLifecycles);
	const conversationPanels = new ConversationPanelRegistry({
		cache: new ChatTranscriptCache({ limit: 100 }),
		lifecycle: conversationLifecycles,
		overlays: new ConversationTranscriptOverlayStore(),
		getComposerAnchorSurfaceId: () => workspace.composerAnchorSurfaceId,
		getSelectedChatId: () => sessions.selectedChatId,
	});
	conversationPanels.reconcile([
		{
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
			chatId: 'chat-1',
			snapshotAdmission: 'admitted',
			presentation: 'window-main',
			windowId: 'window-main',
		},
	]);
	setConversationPanels(conversationPanels);
	const conversationPanel = conversationPanels.panel(CANONICAL_CHAT_SURFACE_ID)!;
	untrack(() => {
		if (!transcriptViewId) return;
		seedTranscript(conversationPanel.transcript, selectedChat.id, transcriptViewId, [], {
			lastOrdinal: 0,
			pageOldestOrdinal: 0,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
	});

	const panelActions = $derived(conversationCommands.current?.panelActions ?? null);
	let branchAction = Promise.resolve();
	let showTestLayer = $state(false);
	let testLayerIsComposerEditor = $state(false);
	let testLayerElement = $state<HTMLElement | null>(null);
	$effect(() => {
		if (!showTestLayer || !testLayerElement) return;
		return transientLayers.register({
			id: 'test-dialog',
			kind: 'application-dialog',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => testLayerElement,
			onEscape: () => {
				showTestLayer = false;
				return true;
			},
			restoreFocus: () => {},
		});
	});

	function startBranchToggle(): void {
		branchAction =
			panelActions?.toggleBranch(CANONICAL_CHAT_SURFACE_ID, selectedChat.id) ?? Promise.resolve();
	}

	export async function waitForBranchAction(): Promise<void> {
		await branchAction;
		await tick();
	}

	export function moveChatExecutor(executorId: string): void {
		selectedChat.executorId = executorId;
	}

	export function requestDelegate(): void {
		delegate = { ...selectedChat, id: 'child', parentChatId: selectedChat.id };
		panelActions?.selectDelegate(CANONICAL_CHAT_SURFACE_ID, selectedChat.id, delegate.id);
	}

	export function archiveDelegate() {
		archive.admit(sessions.byId, ['child'], true);
		return sessions.byId.child;
	}

	export function requestOwningRun(surfaceId: ChatViewSurfaceId, chatId: string, runId: string): void {
		panelActions?.openOwningRun?.(surfaceId, chatId, runId);
	}

	export function hasPanelActions(): boolean {
		return conversationCommands.current !== null;
	}

	export function currentCommands(): ConversationCommands | null {
		return conversationCommands.current;
	}

	export function draftText(chatId: string): string {
		return chatDrafts.snapshot(chatId).text;
	}

	export function setDraftText(chatId: string, text: string): void {
		chatDrafts.setTextAndFlush(chatId, text);
	}

	export function selectedAgentId(): string | null {
		return selectedChat.agentId;
	}

	export function openedForks(): readonly string[] {
		return [...openedForkChatIds];
	}

	export function processingPhase(chatId: string): ChatProcessingPhase | 'idle' {
		return conversationLifecycles.get(chatId)?.phase ?? 'idle';
	}

	export function hasExecutionControl(chatId: string): boolean {
		return conversationUi.getExecutionControl(chatId) !== null;
	}

	export function pushProcessing(chatId: string, phase: ChatProcessingPhase | null): void {
		if (!processingPresentation) throw new Error('Processing presentation is not mounted');
		processingPresentation.applyProcessingPhase(chatId, phase);
	}

	export function failTurn(chatId: string, turnId: string): void {
		conversationLifecycles.recordTurnEnded(chatId, turnId);
	}

	let conversationMounted = $state(true);
	let conversationGeneration = $state(0);

	export function removeConversation(): void {
		conversationMounted = false;
	}

	export function replaceConversation(): void {
		conversationGeneration += 1;
	}
</script>

<KeyboardShortcuts />
<button
	type="button"
	onclick={() => {
		testLayerIsComposerEditor = false;
		showTestLayer = true;
	}}>Open test layer</button
>
<button
	type="button"
	onclick={() => {
		testLayerIsComposerEditor = true;
		showTestLayer = true;
	}}>Open composer editor layer</button
>
<button type="button" onclick={() => (selectedChat.agentId = 'claude')}>Use Claude</button>
<button type="button" onclick={() => (selectedChat.agentId = 'codex')}>Use Codex</button>
<button type="button" onclick={() => (selectedChat.agentId = 'opencode')}
	>Use unsupported agent</button
>
<button
	type="button"
	onclick={() => {
		selectedChat.isProcessing = !selectedChat.isProcessing;
		selectedChat.processingPhase = selectedChat.isProcessing ? 'running' : null;
	}}>Toggle processing</button
>
<button type="button" onclick={() => (selectedChat.status = 'draft')}>Set draft status</button>
<button type="button" onclick={startBranchToggle}>Open branch dropdown</button>
<button
	type="button"
	onclick={() => panelActions?.openCommit(CANONICAL_CHAT_SURFACE_ID, selectedChat.id)}
	>Open quick commit</button
>
<button type="button" onclick={() => (workspace.focusOwner = { kind: 'chat-list' })}
	>Move command ownership</button
>
<button
	type="button"
	onclick={() => (workspace.focusOwner = { kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID })}
	>Restore command ownership</button
>
<button
	type="button"
	onclick={() => (workspace.focusOwner = { kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID })}
	>Refocus command surface</button
>
<div data-testid="branch-dropdown-open">{quickGitBranches.showBranchDropdown}</div>
<div data-testid="new-branch-dialog-open">{quickGitBranches.showNewBranchModal}</div>
<GitBranchSelector
	currentBranch={quickGitBranches.currentBranch}
	refs={quickGitBranches.refs}
	sort={quickGitBranches.branchSort}
	isOpen={quickGitBranches.showBranchDropdown}
	isLoading={quickGitBranches.isLoadingBranches}
	onToggle={startBranchToggle}
	onClose={() => panelActions?.closeBranch(CANONICAL_CHAT_SURFACE_ID, selectedChat.id)}
	onCreateBranch={() => panelActions?.createBranch(CANONICAL_CHAT_SURFACE_ID, selectedChat.id)}
	onSwitchBranch={(branch) =>
		panelActions?.switchBranch(CANONICAL_CHAT_SURFACE_ID, selectedChat.id, branch)}
	onSortRefs={(key, query) =>
		panelActions?.sortBranches(CANONICAL_CHAT_SURFACE_ID, selectedChat.id, key, query)}
/>
{#if showTestLayer}
	<div
		bind:this={testLayerElement}
		role="dialog"
		tabindex="-1"
		aria-label="Test dialog"
		data-workspace-surface-id={testLayerIsComposerEditor ? CANONICAL_CHAT_SURFACE_ID : undefined}
		data-prompt-editor-dialog={testLayerIsComposerEditor ? '' : undefined}
	>
		{#if testLayerIsComposerEditor}
			<button type="button" aria-label="Composer editor chrome">Editor chrome</button>
		{/if}
	</div>
{/if}
{#if conversationMounted}
	{#key conversationGeneration}
		<ConversationWorkspace isVisible={!showTestLayer} isPresented={true} />
	{/key}
{/if}
<ConversationPanel
	surfaceId={CANONICAL_CHAT_SURFACE_ID}
	chat={selectedChat}
	panel={conversationPanel}
	isCommandOwner={true}
	ownsComposer={true}
	actions={usePanelActions ? panelActions : null}
/>
{#if denialContent}
	<div data-conversation-panel="probe" data-conversation-panel-chat-id={denialPanelChatId}>
		<GarconScriptResultSummary content={denialContent} />
	</div>
{/if}
