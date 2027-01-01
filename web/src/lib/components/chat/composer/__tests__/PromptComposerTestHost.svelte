<script lang="ts">
	import { OverlayBackedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import type { ExecutorSnapshot } from '$shared/executors';
	import PromptComposer from '../PromptComposer.svelte';
	import ComposerAvailabilityNotice from '../ComposerAvailabilityNotice.svelte';
	import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
	import type { MobileSendKey } from '$lib/chat/composer/preference-definitions.js';
	import { chatDockFrameClass } from '$lib/chat/conversation/chat-max-width.js';
	import AgentsButton from '../../AgentsButton.svelte';
	import type { SubagentManagementEntry } from '$lib/chat/transcript/subagent-management.js';
	import ComposerStatusBar from '../ComposerStatusBar.svelte';
	import { onDestroy, untrack } from 'svelte';
	import {
		setAgentState,
		setAppShell,
		setChatSessions,
		setComposerState,
		setLocalSettings,
		setModelCatalog,
		setNotifications,
		setPreambles,
		setChatPreambleSelectionInvalidationHub,
		setProjectResolution,
		setRemoteSettings,
		setTransientLayers,
		setWorkspaceShortcuts,
		setChatDrafts,
	} from '$lib/context';
	import { AgentState } from '$lib/chat/conversation/agent-state.svelte.js';
	import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
	import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
	import { AppShellStore } from '$lib/stores/app-shell.svelte';
	import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
	import type {
		ChatSessionRecord,
		ChatStartupConfig,
		ChatStatus,
		SessionAgentId,
	} from '$lib/chat/sessions/chat-session-types';
	import type { ModelCatalogStore, ModelOption } from '$lib/agents/model-catalog-store.svelte';
	import { findModelForSelection } from '../../../../../test/model-catalog';
	import type { GitQuickSummaryReady } from '$lib/api/git.js';
	import type { RecentAgentSetting, RemoteSettingsSnapshot } from '$shared/settings';
	import type { ChatMaxWidth } from '$lib/chat/conversation/preference-definitions.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import KeyboardShortcuts from '$lib/components/shared/KeyboardShortcuts.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { createChatPreambleSelectionInvalidationHub } from '$lib/preambles/chat-selection-invalidation-hub.js';
	import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
	import type { PreamblesSnapshot } from '$shared/preambles';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
	import { agentLabelFor } from '$lib/agents/agent-labels.js';
	import {
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
	} from '$shared/agents';
	import {
		WorkspaceShortcutDispatcher,
		type WorkspaceShortcutDeps,
	} from '$lib/workspace/workspace-shortcuts.js';
	import { inertClipboardShortcutPorts } from '../../../../../test/clipboard-shortcuts';
	import { CANONICAL_CHAT_SURFACE_ID } from '$lib/workspace/canonical-layout.js';
	import { setCanonicalWorkspaceLayout } from '../../__tests__/workspace-layout-test-context.js';
	import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
	import type { ProjectTarget } from '$shared/project-resolution';
	import type { RecallPrompt } from '$lib/chat/composer/prompt-recall';
	import type { PermissionMode, ThinkingMode } from '$shared/chat-modes';
	import type { InputFormatByModel } from '$shared/input-format';
	import type { ComposerInputMode } from '$lib/chat/composer/markdown-input.js';
	import {
		ANY_FILE_ATTACHMENT_MIME_TYPE,
		type FileAttachmentMimeTypes,
	} from '$shared/attachments';

	interface Props {
		recallPrompts?: readonly RecallPrompt[];
		selectedExecutorId?: string;
		executionExecutorId?: string;
		executors?: readonly ExecutorSnapshot[];
		catalog?: ModelCatalogStore;
		selectedChatId?: string;
		initialDrafts?: Record<string, string>;
		currentSelectionMissing?: boolean;
		projectPath?: string;
		executionProjectPath?: string;
		selectedAgentId?: SessionAgentId;
		executionAgentId?: SessionAgentId;
		missingAgentId?: SessionAgentId;
		selectedThinkingMode?: ChatSessionRecord['thinkingMode'];
		startup?: ChatStartupConfig;
		selectedStatus?: ChatStatus;
		executionPolicy?: 'conversation' | 'literal';
		inputFormatByModel?: InputFormatByModel;
		model?: string;
		fileAttachmentMimeTypes?: FileAttachmentMimeTypes;
		selectedIsProcessing?: boolean;
		isVisible?: boolean;
		isPresented?: boolean;
		focusRequestToken?: number;
		composerEditorOpenRequestId?: number;
		selectableAgents?: SessionAgentId[];
		recentAgentSettings?: RecentAgentSetting[];
		allowDirectChats?: boolean;
		reduceMotion?: boolean;
		sendByShiftEnter?: boolean;
		mobileSendKey?: MobileSendKey;
		isMobile?: boolean;
		keyboardHeight?: number;
		inheritsQueuedOwner?: boolean;
		hasPendingHandoff?: boolean;
		steerWithCtrlEnter?: boolean;
		chatMaxWidth?: ChatMaxWidth;
		snippetTrigger?: string;
		snippetTemplate?: string;
		snippetDefaultArguments?: string;
		preambleSnapshot?: PreamblesSnapshot | null;
		showProjectTargets?: boolean;
		subagents?: readonly SubagentManagementEntry[];
		gitRefreshing?: boolean;
		gitSummary?: GitQuickSummaryReady | null;
		directAdmissionPending?: boolean;
		requiresQueuedSubmission?: boolean;
		fetchProjectResolution?: ConstructorParameters<typeof ProjectResolutionStore>[0];
		scriptPermission?: import('../composer-toolbar-types.js').ComposerScriptPermissionSelection;
		onsubmit?: () => void;
		onSteerPreferredSubmit?: () => void;
		onAbort?: () => void;
		onCommit?: () => void;
		onChooseProjectFolder?: (chatId: string) => void;
		onPermissionModeChange?: (mode: PermissionMode) => void;
		onThinkingModeChange?: (mode: ThinkingMode) => void;
		onAvailabilityNoticeChange?: (notice: ComposerAvailabilityNoticePresentation | null) => void;
	}

	let {
		recallPrompts = [],
		selectedExecutorId = 'local',
		executionExecutorId,
		executors: executorSnapshots,
		catalog,
		selectedChatId = 'chat-1',
		initialDrafts = {},
		currentSelectionMissing = false,
		projectPath = '/workspace/project',
		executionProjectPath,
		selectedAgentId = 'claude',
		executionAgentId,
		missingAgentId,
		selectedThinkingMode = 'none',
		startup,
		selectedStatus = 'running',
		executionPolicy = 'conversation',
		inputFormatByModel = {},
		model,
		fileAttachmentMimeTypes = ANY_FILE_ATTACHMENT_MIME_TYPE,
		selectedIsProcessing = false,
		isVisible = true,
		isPresented,
		focusRequestToken = 0,
		composerEditorOpenRequestId = 0,
		selectableAgents = ['claude'],
		recentAgentSettings = [],
		allowDirectChats = false,
		reduceMotion = false,
		sendByShiftEnter = false,
		mobileSendKey = 'none',
		isMobile = false,
		keyboardHeight = 0,
		inheritsQueuedOwner = false,
		hasPendingHandoff = false,
		steerWithCtrlEnter = true,
		chatMaxWidth = 'medium',
		snippetTrigger = ';;',
		snippetTemplate = 'Review {{arguments}} in {{project_path}}',
		snippetDefaultArguments = '',
		preambleSnapshot = { revision: 0, preambles: [] },
		showProjectTargets = false,
		subagents = [],
		gitRefreshing = false,
		gitSummary = null,
		directAdmissionPending = false,
		requiresQueuedSubmission: requiresQueuedSubmissionOverride,
		fetchProjectResolution,
		scriptPermission,
		onsubmit = () => {},
		onSteerPreferredSubmit = () => {},
		onAbort = () => {},
		onCommit = () => {},
		onChooseProjectFolder,
		onPermissionModeChange = () => {},
		onThinkingModeChange = () => {},
		onAvailabilityNoticeChange,
	}: Props = $props();

	let composerNotice = $state.raw<ComposerAvailabilityNoticePresentation | null>(null);
	const chatDrafts = new ChatDraftStore();
	untrack(() => {
		for (const [chatId, text] of Object.entries(initialDrafts)) {
			chatDrafts.setText(chatId, text);
		}
	});
	const composer = new ComposerState(chatDrafts, {
		get activeChatId() {
			return selectedChatId;
		},
	});
	let restoredChatId: string | undefined;
	$effect(() => {
		const chatId = selectedChatId;
		if (restoredChatId === chatId) return;
		restoredChatId = chatId;
		untrack(() => {
			composer.draftRestoreRequest = { chatId, requestId: 0 };
		});
	});
	const transcript = new OverlayBackedTranscript();

	export function getComposerContentRevision(): number {
		return composer.contentRevision;
	}
	const agent = new AgentState();
	const lifecycle = new ConversationLifecycleState();
	const appShell = new AppShellStore();
	appShell.isMobile = untrack(() => isMobile);
	appShell.keyboardHeight = untrack(() => keyboardHeight);
	$effect(() => {
		appShell.isMobile = isMobile;
		appShell.keyboardHeight = keyboardHeight;
	});
	let sidebarRecenterRequestCount = $state(0);
	const unsubscribeSidebarRecenter = appShell.onSidebarRecenterRequested(() => {
		sidebarRecenterRequestCount += 1;
	});
	const notifications = createNotificationsStore();
	let snippetLoadCount = $state(0);
	let projectResolutionRequestCount = 0;
	export function getProjectResolutionRequestCount(): number {
		return projectResolutionRequestCount;
	}
	function getInitialProjectResolver() {
		return (
			fetchProjectResolution ??
			(async (target: ProjectTarget) => {
				projectResolutionRequestCount += 1;
				return {
					target,
					resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
				};
			})
		);
	}
	const executors = setExecutorsTestContext(untrack(() => executorSnapshots));
	export function applyExecutors(snapshot: readonly ExecutorSnapshot[]): void {
		executors.applySnapshot(snapshot);
	}
	const projectResolution = new ProjectResolutionStore(
		getInitialProjectResolver(),
		undefined,
		executors,
	);
	const modelOptionsByAgent: Record<string, ModelOption[]> = {
		claude: [{ value: 'opus', label: 'Opus', supportsImages: true }],
		codex: [{ value: 'gpt-5', label: 'GPT-5', supportsImages: true }],
		amp: [{ value: 'medium', label: 'Amp Medium', supportsImages: true }],
		[DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID]: [
			{ value: 'chat-model', label: 'Chat Model', supportsImages: true },
		],
		[DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID]: [
			{ value: 'responses-model', label: 'Responses Model', supportsImages: true },
		],
		[DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID]: [
			{ value: 'anthropic-model', label: 'Anthropic Model', supportsImages: true },
		],
	};
	const agentLabels: Record<string, string> = {
		claude: 'Claude',
		codex: 'Codex',
		amp: 'Amp',
	};
	const selectedModel = $derived(model ?? modelOptionsFor(selectedAgentId)[0]?.value ?? 'opus');
	const requiresQueuedSubmission = $derived(
		requiresQueuedSubmissionOverride ?? selectedIsProcessing,
	);
	const remoteSettingsSnapshot = $derived<RemoteSettingsSnapshot>({
		version: 1,
		features: {
			transcriptSearch: { enabled: false },
		},
		ui: {},
		uiEffective: {},
		paths: {
			pinnedProjectPaths: [],
			browseStartPath: '/workspace',
			recentProjectPaths: [],
		},
		pinnedChatIds: [],
		recentAgentSettings,
		executionDefaults: {
			global: {
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettingsById: {},
			},
			byAgent: {},
		},
		projectBasePath: '/workspace',
		telegram: {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			recipientUsername: null,
			recipientDisplayName: null,
			recipientLinked: false,
			pendingLink: false,
			linkUrl: null,
		},
	});

	function labelForAgent(agentId: string): string {
		return agentLabelFor(agentId, agentLabels[agentId] ?? agentId);
	}

	function modelOptionsFor(agentId: string): ModelOption[] {
		return modelOptionsByAgent[agentId] ?? [];
	}

	function modelForSelection(
		agentId: string,
		model: string,
		endpointId?: string | null,
	): ModelOption | null {
		return findModelForSelection(modelOptionsFor(agentId), model, endpointId);
	}

	const selectedChat = $derived<ChatSessionRecord>({
		executorId: selectedExecutorId,
		id: selectedChatId,
		parentChatId: null,
		lineage: null,
		projectPath,
		orderGroup: 'normal',
		title: selectedChatId,
		agentId: selectedAgentId,
		model: selectedModel,
		permissionMode: 'default',
		thinkingMode: selectedThinkingMode,
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: '2026-01-01T00:00:00.000Z',
		lastActivityAt: '2026-01-01T00:00:00.000Z',
		lastReadAt: '2026-01-01T00:00:00.000Z',
		isPinned: false,
		isArchived: false,
		isProcessing: selectedIsProcessing,
		processingPhase: selectedIsProcessing ? 'running' : null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: selectedStatus,
		agentOwnershipEpoch: selectedStatus === 'draft' ? null : 'epoch-1',
		tags: [],
	});

	$effect(() => {
		agent.executorId = executionExecutorId ?? selectedExecutorId;
		agent.projectPath = executionProjectPath ?? '';
		agent.setAgentId(executionAgentId ?? selectedAgentId);
		agent.setThinkingMode(selectedThinkingMode);
		agent.setModelSelection({
			model: selectedModel,
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
	});

	$effect(() => {
		const token = focusRequestToken;
		if (token > 0) appShell.requestComposerFocus();
	});

	setComposerState(composer);
	setChatDrafts(chatDrafts);
	setAgentState(agent);
	setAppShell(appShell);
	let composerInputMode = $state<ComposerInputMode>('source');
	setLocalSettings({
		get composerInputMode() { return composerInputMode; },
		set(key: string, mode: ComposerInputMode) {
			if (key === 'composerInputMode') composerInputMode = mode;
		},
		get sendByShiftEnter() {
			return sendByShiftEnter;
		},
		get mobileSendKey() {
			return mobileSendKey;
		},
		get steerWithCtrlEnter() {
			return steerWithCtrlEnter;
		},
		get reduceMotion() {
			return reduceMotion;
		},
		get snippetTrigger() {
			return snippetTrigger;
		},
		get chatMaxWidth() {
			return chatMaxWidth;
		},
		get allowDirectChats() {
			return allowDirectChats;
		},
	} as never);
	setChatSessions({
		childrenByParent: new Map(),
		get selectedChatId() {
			return selectedChatId;
		},
		isDraft: () => selectedStatus === 'draft',
		get selectedChat() {
			return currentSelectionMissing ? null : selectedChat;
		},
		get byId() {
			return currentSelectionMissing ? {} : { [selectedChatId]: selectedChat };
		},
		get startupByChatId() {
			return startup ? { [selectedChatId]: startup } : {};
		},
	} as never);
	const fallbackCatalog = {
		isValidated: true,
		forExecutor() {
			return this;
		},
		version: 0,
		getSelectableAgents: () => selectableAgents,
		getAgent: (agentId: string) => agentId === missingAgentId ? null : ({
			id: agentId,
			executionPolicy,
			inputFormatByModel,
			label: labelForAgent(agentId),
			description: '',
			supportsFork: agentId !== 'amp',
			supportsForkAtMessage: agentId !== 'amp',
			supportsForkWhileRunning: agentId !== 'amp',
			supportsSteering: agentId === 'codex', supportsSingleQuery: true,
			supportsUpdateProjectPath: true,
			supportsImages: true,
			acceptsApiProviderEndpoints: true,
			supportedProtocols: ['anthropic-messages', 'openai-compatible'],
			authLoginSupported: false,
			defaultModel: modelOptionsFor(agentId)[0]?.value ?? '',
		}),
		getAgentLabel: labelForAgent,
		getModels: modelOptionsFor,
		getDefaultModel: (agentId: string) => modelOptionsFor(agentId)[0]?.value ?? '',
		getPermissionModes: () => [
			'default',
			'acceptEdits',
			'manualBypass',
			'bypassPermissions',
			'plan',
		],
		getThinkingModes: (agentId: string) =>
			agentId === 'amp' ? [] : ['none', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'],
		getAgentSettingsDescriptors: () => [],
		getDefaultAgentSettings: (agentId: string) => ({
			ownerId: agentId,
			schemaVersion: 1,
			values: {},
		}),
		getModelForSelection: modelForSelection,
		supportsImages: (agentId: string, model: string) =>
			modelForSelection(agentId, model)?.supportsImages ?? true,
		fileAttachmentMimeTypes: () => fileAttachmentMimeTypes,
		supportsFork: (agentId: string) => agentId !== 'amp',
		supportsForkWhileRunning: () => true,
		supportsSteering: (agentId: string) => agentId === 'codex',
		supportsUpdateProjectPath: () => true,
		selectionFor: (_agentId: string, model: string) => ({
			model,
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		}),
		selectionValueFor: (_agentId: string, model: string) => model,
		isLocalModel: () => false,
		findEndpoint: () => null,
		refreshIfStale: () => Promise.resolve(),
	} as unknown as ModelCatalogStore;
	setModelCatalog(untrack(() => catalog ?? fallbackCatalog));
	setRemoteSettings({
		get snapshot() {
			return remoteSettingsSnapshot;
		},
		get hasSnapshot() {
			return true;
		},
		ensureLoaded: () => Promise.resolve(remoteSettingsSnapshot),
		ensureLoadedInBackground: () => Promise.resolve(),
		refreshInBackground: () => Promise.resolve(),
		update: () => Promise.resolve(remoteSettingsSnapshot),
		applySnapshot: () => remoteSettingsSnapshot,
		applyOptimisticSnapshot: () => () => {},
	} as never);
	setNotifications(notifications);
	setProjectResolution(projectResolution);
	const reviewPrompt = {
		id: '00000000-0000-4000-8000-0000000000a1',
		enabled: false,
		title: 'Review prompt',
		snippetShortName: 'review',
		content: untrack(() => snippetTemplate),
		...(untrack(() => snippetDefaultArguments)
			? { defaultArguments: untrack(() => snippetDefaultArguments) }
			: {}),
		scope: { type: 'global' } as const,
		agentIds: [],
		tagFilter: { mode: 'any' as const, tags: [] },
		createdAt: '2026-01-01T00:00:00.000Z',
		updatedAt: '2026-01-01T00:00:00.000Z',
	};
	let catalogSnapshot = untrack(() => preambleSnapshot);
	const preambles =
		catalogSnapshot === null
			? createPreamblesStore()
			: createPreamblesStore({
					get: async () => {
						snippetLoadCount += 1;
						return {
							revision: (catalogSnapshot?.revision ?? 1) + 1,
							preambles: [reviewPrompt, ...(catalogSnapshot?.preambles ?? [])],
						};
					},
				});
	if (catalogSnapshot) {
		preambles.applySnapshot({
			revision: catalogSnapshot.revision || 1,
			preambles: [reviewPrompt, ...catalogSnapshot.preambles],
		});
	}
	setPreambles(preambles);
	setChatPreambleSelectionInvalidationHub(createChatPreambleSelectionInvalidationHub());
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	setTransientLayers(transientLayers);
	export function getFocusServices() {
		return { appShell, transientLayers };
	}
	setCanonicalWorkspaceLayout();
	onDestroy(() => {
		unsubscribeSidebarRecenter();
		chatDrafts.destroy();
		projectResolution.destroy();
	});
	const shortcutWorkspace = {
		focusOwner: { kind: 'surface' as const, surfaceId: CANONICAL_CHAT_SURFACE_ID },
		isSurfacePresented: () => true,
		focusPreviousTabInFocusedWindow: () => false,
		focusNextTabInFocusedWindow: () => false,
		cycleWindowFocus: () => undefined,
		toggleWindowFullscreen: async () => undefined,
		isMobile: false,
		layout: {
			surface: () => ({
				id: CANONICAL_CHAT_SURFACE_ID,
				type: 'chat' as const,
				chatId: 'chat-1',
			}),
		},
	} satisfies WorkspaceShortcutDeps['workspace'];
	setWorkspaceShortcuts(
		new WorkspaceShortcutDispatcher({
			workspace: shortcutWorkspace,
			transients: transientLayers,
			appShell,
			navigation: {
				requestNavigateChatAbove: () => undefined,
				requestNavigateChatBelow: () => undefined,
			},
			commands: { execute: async () => false, isEnabled: () => false },
			localSettings: { globalShortcuts: {} },
			clipboard: inertClipboardShortcutPorts,
			onError: () => undefined,
		}),
	);
</script>

<KeyboardShortcuts />
<select
	hidden
	data-testid="composer-input-mode"
	aria-label="Test message format"
	value={composerInputMode}
	onchange={(event) => {
		const mode = event.currentTarget.value;
		if (mode === 'source' || mode === 'formatted') composerInputMode = mode;
	}}
>
	<option value="source">Source</option>
	<option value="formatted">Formatted</option>
</select>
{#if composerNotice}
	<div class={chatDockFrameClass(chatMaxWidth)}>
		<ComposerAvailabilityNotice {...composerNotice} />
	</div>
{/if}
<ComposerStatusBar
	{chatMaxWidth}
	{projectPath}
	processing={selectedIsProcessing
		? {
				isVisible: true,
				status: lifecycle.loadingStatus,
				spinnerSelectionKey: selectedChatId,
				onAbort,
			}
		: undefined}
	items={{
		projectPath: showProjectTargets,
		gitBranch: showProjectTargets,
		commit: Boolean(gitSummary),
		discoverGit: false,
	}}
	summary={gitSummary}
	isRefreshing={gitRefreshing}
	{reduceMotion}
	{onCommit}
>
	{#snippet agents()}
		<AgentsButton
			parentChatId={selectedChatId}
			isMobile={false}
			{subagents}
			onSelect={() => {}}
			onJumpToTool={() => {}}
		/>
	{/snippet}
</ComposerStatusBar>
<PromptComposer
	{scriptPermission}
	transcriptViewId="synthetic-view"
	{recallPrompts}
	recallIdentity={`${selectedChatId}:synthetic-view`}
	{onsubmit}
	{onSteerPreferredSubmit}
	{isVisible}
	{isPresented}
	{composerEditorOpenRequestId}
	{inheritsQueuedOwner}
	{hasPendingHandoff}
	{directAdmissionPending}
	{requiresQueuedSubmission}
	{onChooseProjectFolder}
	{onPermissionModeChange}
	{onThinkingModeChange}
	onAvailabilityNoticeChange={(notice) => {
		composerNotice = notice;
		onAvailabilityNoticeChange?.(notice);
	}}
	resendCandidates={transcript.resendCandidates}
	onExcludeResendCandidate={(ordinal) => transcript.excludeResendCandidate(ordinal)}
/>

<button
	type="button"
	data-testid="append-draft"
	onclick={() => composer.appendDraftBlock(selectedChatId, 'Appended review block')}
	>Append draft</button
>
<button
	type="button"
	data-testid="restore-draft"
	onclick={() => composer.restoreDraft(selectedChatId)}>Restore draft</button
>
<button
	type="button"
	data-testid="clear-draft"
	onclick={() => composer.clearAfterSubmit(selectedChatId)}>Clear draft</button
>

<div data-testid="snippet-load-count">{snippetLoadCount}</div>
<div data-testid="composer-attachment-count">{composer.images.length}</div>
<div data-testid="sidebar-recenter-request-count">{sidebarRecenterRequestCount}</div>
{#each notifications.items as notification (notification.id)}
	<div data-testid="notification">{notification.message}</div>
{/each}
