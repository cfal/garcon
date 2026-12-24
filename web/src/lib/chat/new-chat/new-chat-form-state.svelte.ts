import { ProjectPathCompletionController } from '$lib/project-paths/project-path-completion.js';
import { projectPathKey } from '$shared/project-path-preferences';
import { effectiveExecutorId } from '$shared/executors';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { NewChatPathValidationController } from './new-chat-path-validation-controller.js';
import {
	ImageAttachmentState,
	isSupportedChatAttachment,
	type ChatAttachmentSupport,
} from '$lib/chat/composer/image-attachment.svelte.js';
import { NewChatWorktreeState } from './new-chat-worktree-state.svelte';
import { WorktreePickerSession } from '$lib/git/targets/worktree-picker-session.svelte.js';
import type { NewChatConfig, SessionAgentId } from '$lib/chat/sessions/chat-session-types.js';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat.js';
import type { AgentSettingDescriptor, AgentSettingsEnvelope } from '$shared/agent-integration';
import type { JsonValue } from '$shared/json';
import { DEFAULT_AGENT_ID } from '$shared/agents';
import type {
	RecentAgentSetting,
	RemoteExecutionDefaults,
	RemoteSettingsSnapshot,
} from '$shared/settings';
import { NewChatAgentSettingsState } from './new-chat-agent-settings-state.svelte';
import type { ModelCatalogStore, ModelOption } from '$lib/agents/model-catalog-store.svelte.js';
import {
	firstSelectableExecutorRecent,
	newChatExecutorPreferences,
} from './new-chat-executor-preferences';
import type { NewChatPromptDraft } from './new-chat-prompt-draft';
import type { NewChatProjectTarget, NewChatStartupSeed } from './new-chat-seed';
import { resolveNewChatModelSelection } from './new-chat-model-selection';
import type { ChatId } from '$shared/chat-id';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import type { ResolvedModelSelection } from '$shared/start-selection';
import {
	executionDefaultsForAgent,
	isPermissionModeSupported,
	isThinkingModeSupported,
	normalizeSupportedPermissionMode,
	normalizeSupportedThinkingMode,
} from '$shared/execution-defaults';
import { canSubmitNewChat, type PathValidationStatus } from '$lib/chat/new-chat/new-chat-submit.js';
import { NewChatPreambleSelectionState } from '$lib/preambles/new-chat-preamble-selection-state.svelte.js';
import {
	isPinnedProjectPath,
	nextPinnedProjectPaths,
} from '$lib/project-paths/project-pinned-paths.js';
import {
	executorPinnedProjectPaths,
	savePinnedProjectPathsOptimistically,
} from '$lib/project-paths/pinned-project-path-settings.js';
import { normalizeTagSlug } from '$lib/utils/tags.js';
import { NewChatScriptPermissionsState } from './new-chat-script-permissions-state.svelte.js';
import * as m from '$lib/paraglide/messages.js';

export interface NewChatFormStateOptions {
	modelCatalog: ModelCatalogStore;
	executors?: ExecutorsStore;
	remoteSettings: RemoteSettingsStore;
	get selectableAgentIds(): readonly SessionAgentId[];
	promptDraft?: NewChatPromptDraft;
	scriptPermissions?: NewChatScriptPermissionsState | null;
	onWorktreeSelected?: () => void;
}

export class NewChatFormState {
	agentId = $state<SessionAgentId>(DEFAULT_AGENT_ID);
	executorId = $state('local');
	selectedModelsByAgent = $state.raw<Record<string, string>>({});
	#selectedModelTargetsByAgent = $state.raw<Record<string, ResolvedModelSelection>>({});
	#catalogRefreshCompleted = $state(false);
	#executorModelCandidate: ResolvedModelSelection | null = null;
	#executorSelectionExplicit = false;

	projectPath = $state('');
	#selectedProjectPath = $state<string | null>(null);
	#showProjectCard = $state(false);
	#pinnedProjectPaths = $state.raw<string[]>([]);
	browseStartPath = $state('');
	#localProjectBasePath = $state('/');

	validationStatus = $state<PathValidationStatus>('idle');
	validationError = $state<string | null>(null);
	readonly #pathValidation = new NewChatPathValidationController(this);

	permissionMode = $state<PermissionMode>('default');
	thinkingMode = $state<ThinkingMode>('none');
	readonly #agentSettings = new NewChatAgentSettingsState();
	#permissionModeTouched = false;
	#thinkingModeTouched = false;
	#executionDefaults: RemoteExecutionDefaults | null = null;
	#startupRecents: RecentAgentSetting[] = [];
	#startupSelectionAutomatic = true;
	#startupSelectionPending = true;

	chatTags = $state.raw<string[]>([]);
	showTagInput = $state(false);

	readonly preambles: NewChatPreambleSelectionState;
	readonly scriptPermissions: NewChatScriptPermissionsState;

	#firstMessage = $state('');
	#contentRevision = 0;
	error = $state<string | null>(null);
	showBrowser = $state(false);
	settingsLoaded = $state(false);
	isUpdatingPinnedPath = $state(false);

	gitRepoStatus = $state<'unknown' | 'git' | 'non-git'>('unknown');

	readonly worktrees: NewChatWorktreeState;
	readonly worktreePicker = new WorktreePickerSession({
		target: () => ({ executorId: this.executorId, projectPath: this.nonblankPath }),
		servingContext: () => this.gitAvailable ? (this.#options.executors?.gitContextKey(this.executorId) ?? this.executorId) : null,
		servingInstanceId: () => this.#options.executors?.get(this.executorId)?.instanceId ?? null,
		select: (path) => {
			this.#selectWorktreePath(path);
			this.#options.onWorktreeSelected?.();
		},
	});
	readonly #images = new ImageAttachmentState();

	readonly #options: NewChatFormStateOptions;
	readonly #pathCompletion: ProjectPathCompletionController;

	constructor(options: NewChatFormStateOptions) {
		this.#options = options;
		this.scriptPermissions = options.scriptPermissions ?? new NewChatScriptPermissionsState();
		const getForm = () => this;
		this.#pathCompletion = new ProjectPathCompletionController({
			get executorId() { return getForm().executorId; },
			get filesAvailable() { return getForm().filesAvailable; },
			get pathContextKey() { return getForm().pathContextKey; },
			get projectPath() { return getForm().projectPath; },
			set projectPath(path) { getForm().editProjectPath(path); },
			get showBrowser() { return getForm().showBrowser; },
			set showBrowser(open) { getForm().showBrowser = open; },
		});
		this.worktrees = new NewChatWorktreeState({
			getExecutorId: () => this.executorId,
			getProjectPath: () => this.nonblankPath,
			getContextKey: () => this.#worktreeContextKey,
			getInstanceId: () => this.#options.executors?.get(this.executorId)?.instanceId ?? null,
			isAvailable: () => this.#worktreesAvailable,
			isSelectionDisabled: () => this.isUpdatingPinnedPath,
			selectPath: (path) => this.#selectWorktreePath(path),
		});
		this.preambles = new NewChatPreambleSelectionState(this);
	}

	#selectScriptExecutor(executorId: string): void {
		if (this.#options.scriptPermissions === null) return;
		this.scriptPermissions.selectExecutor(executorId);
	}

	get pinnedProjectPaths(): string[] {
		return this.isUpdatingPinnedPath || !this.#remoteSettings.snapshot
			? this.#pinnedProjectPaths
			: executorPinnedProjectPaths(this.#remoteSettings.snapshot, this.executorId);
	}
	set pinnedProjectPaths(paths: string[]) {
		this.#pinnedProjectPaths = paths;
	}

	get #modelCatalog(): ModelCatalogStore {
		return this.executorId === 'local'
			? this.#options.modelCatalog
			: this.#options.modelCatalog.forExecutor(this.executorId);
	}

	get isLocalExecutor(): boolean {
		return this.executorId === 'local';
	}
	get projectBasePath(): string {
		return this.isLocalExecutor
			? this.#localProjectBasePath
			: (this.#options.executors?.get(this.executorId)?.projectBasePath ?? '');
	}
	get pathContextKey(): string {
		return this.#options.executors?.pathContextKey(this.executorId) ?? this.executorId;
	}
	get filesAvailable(): boolean {
		return this.#options.executors?.filesAvailable(this.executorId) ?? this.isLocalExecutor;
	}
	get gitAvailable(): boolean {
		return this.#options.executors?.gitAvailable(this.executorId) ?? this.isLocalExecutor;
	}
	get #worktreesAvailable(): boolean {
		const bulk = this.#options.executors?.get(this.executorId)?.bulk;
		return this.gitAvailable && (!bulk || bulk.availability === 'ready');
	}
	get #worktreeContextKey(): string {
		return JSON.stringify([
			this.pathContextKey,
			this.gitAvailable,
			this.#options.executors?.get(this.executorId)?.bulk?.availability,
		]);
	}
	get executorReady(): boolean {
		return this.#options.executors?.isReady(this.executorId) ?? true;
	}
	get modelCatalogValidated(): boolean {
		return this.#modelCatalog.isValidated;
	}

	selectExecutor(value?: string | null): void {
		const executorId = effectiveExecutorId(value);
		this.#executorSelectionExplicit = true;
		if (executorId === this.executorId) return;
		this.#executorModelCandidate ??= this.resolvedModelSelection ?? this.modelSelectionTarget;
		this.executorId = executorId;
		this.#selectedProjectPath = null;
		this.#showProjectCard = false;
		this.#selectScriptExecutor(executorId);
		this.#catalogRefreshCompleted = false;
		this.#startupSelectionAutomatic = false;
		this.#pathValidation.clear();
		this.worktrees.cancelLoad();
		this.worktreePicker.close();
		this.showBrowser = false;
		this.resetTabCompletions();
		this.selectedModelsByAgent = {};
		this.#selectedModelTargetsByAgent = {};
		const snapshot = this.#remoteSettings.snapshot;
		this.#localProjectBasePath = snapshot?.projectBasePath ?? '';
		Object.assign(this, newChatExecutorPreferences(snapshot, executorId, this.projectBasePath));
		this.validateAllModelsAgainstLive();
		this.validatePath();
		void this.#refreshModelsInBackground();
	}

	get #remoteSettings(): RemoteSettingsStore {
		return this.#options.remoteSettings;
	}

	get #selectableAgentIds(): readonly SessionAgentId[] {
		return this.#options.selectableAgentIds;
	}

	get nonblankPath(): string {
		return this.projectPath.trim() ? this.projectPath : '';
	}

	get selectedProjectPath(): string {
		return this.#selectedProjectPath ?? this.nonblankPath;
	}

	get projectCardPath(): string | null {
		return this.#showProjectCard ? this.selectedProjectPath : null;
	}

	dismissProjectCard(path: string): void {
		if (projectPathKey(path) === projectPathKey(this.selectedProjectPath))
			this.#showProjectCard = false;
	}

	get isPinnedPath(): boolean {
		return isPinnedProjectPath(this.pinnedProjectPaths, this.nonblankPath);
	}

	get permissionModes(): PermissionMode[] {
		return [...this.#modelCatalog.getPermissionModes(this.agentId)];
	}

	get thinkingModes(): ThinkingMode[] {
		return [...this.#modelCatalog.getThinkingModes(this.agentId, this.modelValue)];
	}

	get canSubmit(): boolean {
		return (
			this.settingsLoaded &&
			this.executorReady &&
			this.modelCatalogValidated &&
			this.#selectableAgentIds.includes(this.agentId) &&
			!this.modelSelectionPending &&
			!this.modelSelectionError &&
			!this.executionModeError &&
			!this.attachmentError &&
			this.scriptPermissions.canLaunch &&
			canSubmitNewChat(
				this.nonblankPath,
				this.validationStatus,
				this.firstMessage,
				this.attachedImages.length,
			)
		);
	}

	get firstMessage(): string {
		return this.#firstMessage;
	}

	set firstMessage(value: string) {
		this.#firstMessage = value;
		this.#contentChanged();
	}

	#contentChanged(): void {
		this.#contentRevision += 1;
		this.#options.promptDraft?.retain(this.#firstMessage, this.#images.images);
	}

	get contentRevision(): number {
		return this.#contentRevision;
	}

	get placeholder(): string {
		return m.chat_new_chat_placeholder();
	}

	get modelValue(): string {
		return (
			this.selectedModelsByAgent[this.agentId] ?? this.#modelCatalog.getDefaultModel(this.agentId)
		);
	}

	get modelSelectionTarget(): ResolvedModelSelection | null {
		return this.#selectedModelTargetsByAgent[this.agentId] ?? null;
	}

	get resolvedModelSelection(): ResolvedModelSelection | null {
		return resolveNewChatModelSelection(
			this.#modelCatalog,
			this.agentId,
			this.modelValue,
			this.modelSelectionTarget,
		);
	}

	get modelSelectionPending(): boolean {
		if (!this.executorReady) return false;
		if (!this.modelCatalogValidated)
			return this.#modelCatalog.isRefreshing || !this.#modelCatalog.error;
		return (
			!this.resolvedModelSelection &&
			!this.#catalogRefreshCompleted &&
			this.#modelCatalog.getModels(this.agentId).length === 0
		);
	}

	get modelSelectionError(): string | null {
		if (!this.executorReady) return 'Executor is unavailable';
		if (this.modelSelectionPending) return null;
		if (!this.modelCatalogValidated)
			return this.#modelCatalog.error ?? m.model_selector_unavailable();
		if (this.resolvedModelSelection) return null;
		return m.model_selector_unavailable();
	}

	get agentSelectionError(): string | null {
		return this.settingsLoaded &&
			this.modelCatalogValidated &&
			!this.#selectableAgentIds.includes(this.agentId)
			? m.chat_new_chat_errors_agent_unavailable()
			: null;
	}

	get executionModeError(): string | null {
		if (!this.modelCatalogValidated) return null;
		if (
			!isPermissionModeSupported(this.permissionMode, this.permissionModes) ||
			!isThinkingModeSupported(this.thinkingMode, this.thinkingModes)
		) {
			return m.chat_new_chat_errors_execution_modes_unavailable();
		}
		return null;
	}

	get scriptPermissionError(): string | null {
		if (this.scriptPermissions.value.mode === 'custom' && this.scriptPermissions.limitsChanged) {
			return this.scriptPermissions.limitsStatus === 'error'
				? m.chat_new_chat_script_limits_unavailable()
				: m.chat_new_chat_script_limits_loading();
		}
		if (this.scriptPermissions.canLaunch) return null;
		return this.scriptPermissions.limitsStatus === 'error'
			? m.chat_new_chat_script_limits_unavailable()
			: m.chat_new_chat_script_limits_loading();
	}

	get attachmentError(): string | null {
		if (this.attachedImages.length === 0) return null;
		const agent = this.#modelCatalog.getAgent(this.agentId);
		if (!agent) return null;
		const support = {
			allowImages: this.#modelCatalog.supportsImages(
				this.agentId,
				this.modelValue,
				this.modelSelectionTarget?.modelEndpointId,
			),
			fileMimeTypes: this.#modelCatalog.fileAttachmentMimeTypes(this.agentId),
		};
		return this.attachedImages.some((file) => !isSupportedChatAttachment(file, support))
			? m.chat_composer_remove_attachments({ agent: agent.label })
			: null;
	}

	get agentSettings(): AgentSettingsEnvelope {
		return this.#agentSettings.forAgent(this.agentId, this.#modelCatalog);
	}

	get agentSettingsById(): Record<string, AgentSettingsEnvelope> {
		return this.#agentSettings.byId;
	}

	set agentSettingsById(value: Record<string, AgentSettingsEnvelope>) {
		this.#agentSettings.byId = value;
	}

	get agentSettingDescriptors(): readonly AgentSettingDescriptor[] {
		return this.#modelCatalog.getAgentSettingsDescriptors(this.agentId);
	}

	selectAgent(next: SessionAgentId): void {
		if (!this.#selectableAgentIds.includes(next)) return;
		this.#executorModelCandidate = null;
		this.#startupSelectionAutomatic = false;
		this.#applyAgent(next);
	}

	#applyAgent(next: SessionAgentId): void {
		const changed = this.agentId !== next;
		this.agentId = next;
		if (changed) {
			this.#applyExecutionDefaultsForAgent(next);
			this.permissionMode = normalizeSupportedPermissionMode(
				this.permissionMode,
				this.#modelCatalog.getPermissionModes(next),
			);
			this.thinkingMode = normalizeSupportedThinkingMode(
				this.thinkingMode,
				this.thinkingModes,
			);
		}
		this.#agentSettings.ensure(next, this.#modelCatalog);
		if (changed) this.preambles.automaticFiltersChanged();
	}

	setPermissionMode(mode: PermissionMode): void {
		this.#startupSelectionAutomatic = false;
		this.permissionMode = normalizeSupportedPermissionMode(mode, this.permissionModes);
		this.#permissionModeTouched = true;
	}

	setThinkingMode(mode: ThinkingMode): void {
		this.#startupSelectionAutomatic = false;
		this.#executorModelCandidate = null;
		this.thinkingMode = normalizeSupportedThinkingMode(mode, this.thinkingModes);
		this.#thinkingModeTouched = true;
	}

	restoreExecutionModes(permissionMode: PermissionMode, thinkingMode: ThinkingMode): void {
		this.#startupSelectionAutomatic = false;
		this.#executorModelCandidate = null;
		this.#permissionModeTouched = true;
		this.#thinkingModeTouched = true;
		this.permissionMode = permissionMode;
		this.thinkingMode = thinkingMode;
	}

	setAgentSetting(descriptor: AgentSettingDescriptor, value: JsonValue): void {
		this.#startupSelectionAutomatic = false;
		this.#agentSettings.setSetting(this.agentId, descriptor, value, this.#modelCatalog);
	}

	replaceAgentSettingsById(settingsById: Record<string, AgentSettingsEnvelope>): void {
		this.#agentSettings.restore(settingsById, this.#selectableAgentIds, this.#modelCatalog);
	}

	selectModel(value: string, selection?: ResolvedModelSelection): void {
		this.#executorModelCandidate = null;
		this.#startupSelectionAutomatic = false;
		this.#setModelSelection(
			this.agentId,
			value,
			selection ?? this.#modelCatalog.selectionFor(this.agentId, value),
		);
		this.thinkingMode = normalizeSupportedThinkingMode(this.thinkingMode, this.thinkingModes);
	}

	restoreSelection(agentId: SessionAgentId, selection: ResolvedModelSelection): void {
		this.#executorModelCandidate = null;
		this.#startupSelectionAutomatic = false;
		this.agentId = agentId;
		this.#setModelSelection(
			agentId,
			this.#modelCatalog.selectionValueFor(agentId, selection.model, selection.modelEndpointId),
			selection,
		);
	}

	validateModelAgainstLive(agentId: SessionAgentId): void {
		if (this.selectedModelsByAgent[agentId]) return;
		const liveModels = this.#modelCatalog.getModels(agentId);
		if (liveModels[0]) this.#selectCatalogModel(agentId, liveModels[0]);
	}

	validateAllModelsAgainstLive(): void {
		if (!this.#modelCatalog.isValidated) return;
		if (this.settingsLoaded && this.#startupSelectionPending) this.#reconcileStartupSelection();
		const candidate = this.#executorModelCandidate;
		if (candidate && !this.executorReady) return;
		if (
			candidate &&
			this.#modelCatalog.getModelForSelection(
				this.agentId,
				candidate.model,
				candidate.modelEndpointId,
			)
		) {
			this.restoreSelection(this.agentId, candidate);
		}
		for (const agentId of this.#selectableAgentIds) {
			this.validateModelAgainstLive(agentId);
		}
		if (this.#executorModelCandidate && this.selectedModelsByAgent[this.agentId]) {
			this.thinkingMode = normalizeSupportedThinkingMode(this.thinkingMode, this.thinkingModes);
			this.#executorModelCandidate = null;
		}
	}

	reconcileAgentSelection(
		selectableAgentIds: readonly SessionAgentId[] = this.#selectableAgentIds,
	): void {
		if (selectableAgentIds.includes(this.agentId)) return;
		if (!this.#startupSelectionAutomatic) return;

		const recent = this.#firstSelectableRecent(this.#startupRecents, selectableAgentIds);
		const nextAgentId = recent
			? (recent.agentId as SessionAgentId)
			: this.#resolveStartupAgent(DEFAULT_AGENT_ID, selectableAgentIds);
		if (!selectableAgentIds.includes(nextAgentId)) return;

		this.#applyAgent(nextAgentId);
		if (recent) {
			this.applyResolvedModel(nextAgentId, recent.model, recent.modelEndpointId);
		} else {
			this.applyResolvedModel(nextAgentId, this.#modelCatalog.getDefaultModel(nextAgentId));
		}
	}

	#resolveStartupAgent(
		agentId: string,
		agents: readonly SessionAgentId[] = this.#selectableAgentIds,
	): SessionAgentId {
		if (agents.includes(agentId as SessionAgentId)) return agentId as SessionAgentId;
		if (agents.includes(DEFAULT_AGENT_ID)) return DEFAULT_AGENT_ID;
		return agents[0] ?? DEFAULT_AGENT_ID;
	}

	applyResolvedModel(
		agentId: SessionAgentId,
		model: string,
		modelEndpointId?: string | null,
	): void {
		const liveModels = this.#modelCatalog.getModels(agentId);
		const selected = this.#modelCatalog.getModelForSelection(agentId, model, modelEndpointId);
		const resolvedModel = selected ?? liveModels[0];
		if (resolvedModel) {
			this.#selectCatalogModel(agentId, resolvedModel);
			return;
		}
		this.#setModelSelection(agentId, model, null);
	}

	#selectCatalogModel(agentId: SessionAgentId, model: ModelOption): void {
		this.#setModelSelection(
			agentId,
			model.value,
			this.#modelCatalog.selectionFor(agentId, model.value, model.endpointId),
		);
	}

	#setModelSelection(
		agentId: SessionAgentId,
		modelValue: string,
		selection: ResolvedModelSelection | null,
	): void {
		this.selectedModelsByAgent = {
			...this.selectedModelsByAgent,
			[agentId]: modelValue,
		};
		const targets = { ...this.#selectedModelTargetsByAgent };
		if (selection) targets[agentId] = selection;
		else delete targets[agentId];
		this.#selectedModelTargetsByAgent = targets;
	}

	get attachedImages(): File[] {
		return this.#images.images;
	}

	set attachedImages(files: File[]) {
		this.#images.images = files;
		this.#images.syncUrls();
		this.#contentChanged();
	}

	get attachmentPreviewUrls(): ReadonlyMap<File, string> {
		return this.#images.urls;
	}

	addImages(files: File[], support?: ChatAttachmentSupport): void {
		const previousImages = this.#images.images;
		this.#images.add(files, support);
		if (this.#images.images !== previousImages) {
			this.#images.syncUrls();
			this.#contentChanged();
		}
	}

	removeImage(index: number): void {
		const previousImages = this.#images.images;
		this.#images.remove(index);
		if (this.#images.images !== previousImages) this.#contentChanged();
	}

	revokeAllImageUrls(): void {
		this.#images.revokeAll();
	}

	#selectWorktreePath(worktreePath: string): void {
		const projectPath = this.selectedProjectPath;
		const showProjectCard = this.#showProjectCard;
		this.selectProjectPath(worktreePath);
		this.#selectedProjectPath = projectPath;
		this.#showProjectCard = showProjectCard;
	}

	selectPinnedPath(executorId: string, path: string): void {
		this.selectExecutor(executorId);
		this.selectProjectPath(path);
		this.showBrowser = false;
	}

	selectProjectPath(path: string): void {
		this.resetTabCompletions();
		this.#updateProjectPath(path);
		this.#pathValidation.validateSelectedPath();
	}

	editProjectPath(path: string): void {
		this.#updateProjectPath(path);
		this.#pathValidation.validateChangedPath();
	}

	#updateProjectPath(path: string): void {
		this.projectPath = path;
		this.#selectedProjectPath = path;
		this.#showProjectCard = true;
		this.clearError();
	}

	validateChangedPath(): void {
		this.#pathValidation.validateChangedPath();
	}

	validatePath(): void {
		this.#pathValidation.validatePath();
	}

	async togglePinnedPath(): Promise<void> {
		const path = this.nonblankPath;
		const executorId = this.executorId;
		if (!path || this.isUpdatingPinnedPath) return;
		const previous = this.pinnedProjectPaths;
		const next = nextPinnedProjectPaths(this.pinnedProjectPaths, path);
		this.pinnedProjectPaths = next;
		this.isUpdatingPinnedPath = true;
		try {
			const snap = await savePinnedProjectPathsOptimistically(this.#remoteSettings, next, {
				executorId,
				browseStartPath: this.browseStartPath || path,
			});
			if (executorId === this.executorId) {
				this.pinnedProjectPaths =
					executorId === 'local'
						? snap.paths.pinnedProjectPaths
						: (snap.paths.byExecutor?.[executorId]?.pinnedPaths ?? []);
				if (executorId === 'local') this.browseStartPath = snap.paths.browseStartPath;
			}
		} catch (err) {
			if (executorId === this.executorId) this.pinnedProjectPaths = previous;
			console.warn('[NewChatFormState] Failed to persist pinned project paths', err);
		} finally {
			this.isUpdatingPinnedPath = false;
		}
	}

	toggleTagInput(): void {
		this.showTagInput = !this.showTagInput;
	}

	addTag(raw: string): boolean {
		const normalized = normalizeTagSlug(raw);
		if (!normalized) return false;
		if (this.chatTags.some((t) => t.toLowerCase() === normalized)) return false;
		this.chatTags = [...this.chatTags, normalized];
		this.preambles.automaticFiltersChanged();
		return true;
	}

	removeTag(tag: string): void {
		const nextTags = this.chatTags.filter((t) => t !== tag);
		if (nextTags.length === this.chatTags.length) return;
		this.chatTags = nextTags;
		this.preambles.automaticFiltersChanged();
	}

	dispose(): void {
		this.worktrees.cancelLoad();
		this.scriptPermissions.dispose();
		this.worktreePicker.close();
		this.#pathCompletion.reset();
		this.#pathValidation.dispose();
	}

	clearError(): void {
		if (this.error) this.error = null;
	}

	buildConfig(): NewChatConfig | null {
		if (!this.executorReady) {
			this.error = 'Executor is unavailable';
			return null;
		}
		if (!this.settingsLoaded) {
			this.error = m.chat_new_chat_errors_defaults_loading();
			return null;
		}
		if (!this.scriptPermissions.canLaunch) {
			this.error = this.scriptPermissionError;
			return null;
		}
		if (!this.#selectableAgentIds.includes(this.agentId)) {
			this.error = m.chat_new_chat_errors_agent_unavailable();
			return null;
		}
		if (
			!this.modelCatalogValidated ||
			this.modelSelectionPending ||
			this.modelSelectionError ||
			this.executionModeError ||
			this.attachmentError
		)
			return null;
		if (!this.nonblankPath) {
			this.error = m.chat_new_chat_errors_project_path_required();
			return null;
		}
		if (this.validationStatus === 'checking') {
			this.error = m.chat_new_chat_errors_invalid_directory();
			return null;
		}
		if (this.validationStatus === 'invalid' || this.validationStatus === 'idle') {
			this.error = this.validationError || m.chat_new_chat_errors_invalid_directory();
			return null;
		}
		if (!this.firstMessage.trim() && this.attachedImages.length === 0) {
			this.error = m.chat_messages_send_first_message();
			return null;
		}
		this.error = null;
		const selection = this.resolvedModelSelection;
		if (!selection) return null;
		const chatScriptPermissions = this.scriptPermissions.launchValue;

		return {
			agentId: this.agentId,
			executorId: this.executorId,
			projectPath: this.nonblankPath,
			model: selection.model,
			apiProviderId: selection.apiProviderId,
			modelEndpointId: selection.modelEndpointId,
			modelProtocol: selection.modelProtocol,
			permissionMode: this.permissionMode,
			thinkingMode: this.thinkingMode,
			...(chatScriptPermissions ? { chatScriptPermissions } : {}),
			agentSettings: this.agentSettings,
			firstMessage: this.firstMessage,
			initialImages: this.attachedImages,
			tags: this.chatTags.length > 0 ? this.chatTags : undefined,
			...this.preambles.creationFields,
		};
	}

	seedProject(project: NewChatProjectTarget): void {
		this.selectExecutor(project.executorId);
		this.#executorModelCandidate = null;
		this.#startupSelectionAutomatic = true;
		this.selectProjectPath(project.projectPath);
	}

	restoreStartup(seed: NewChatStartupSeed): void {
		this.selectExecutor(seed.executorId);
		this.restoreSelection(seed.agentId, {
			model: seed.model,
			apiProviderId: seed.apiProviderId,
			modelEndpointId: seed.modelEndpointId,
			modelProtocol: seed.modelProtocol,
		});
		this.projectPath = seed.projectPath;
		this.#selectedProjectPath = null;
		this.#showProjectCard = true;
		this.restoreExecutionModes(seed.permissionMode, seed.thinkingMode);
		this.replaceAgentSettingsById(seed.agentSettingsById);
		this.chatTags = [...seed.tags];
		this.showTagInput = false;
		this.preambles.restoreChoice(seed.preambleChoice);
		this.validateChangedPath();
	}

	reseed(prefill: string, prospectiveChatId?: ChatId): void {
		this.#selectedProjectPath = null;
		this.#showProjectCard = false;
		this.scriptPermissions.reset();
		this.#pathCompletion.reset();
		const retained = this.#options.promptDraft?.seed(prefill, prospectiveChatId);
		this.#firstMessage = retained?.text ?? prefill;
		this.#images.images = [...(retained?.attachments ?? [])];
		this.#images.syncUrls();
		this.#contentRevision += 1;
		this.error = null;
		this.showBrowser = false;
		this.gitRepoStatus = 'unknown';
		this.worktrees.clear();
		this.worktreePicker.close();
		this.chatTags = [];
		this.showTagInput = false;
		this.#permissionModeTouched = false;
		this.#thinkingModeTouched = false;
		this.preambles.reset();
	}

	async loadSettingsAndModels(): Promise<void> {
		this.#catalogRefreshCompleted = false;
		this.#selectScriptExecutor(this.executorId);
		try {
			this.#applySettings(await this.#remoteSettings.refreshLatest());
			this.validateAllModelsAgainstLive();
		} catch (err) {
			console.warn('[NewChatFormState] Failed to load settings', err);
			if (this.#remoteSettings.snapshot) {
				this.#applySettings(this.#remoteSettings.snapshot);
				this.validateAllModelsAgainstLive();
				return;
			}
			if (this.#startupSelectionAutomatic) {
				for (const agentId of this.#selectableAgentIds) {
					this.applyResolvedModel(agentId, this.#modelCatalog.getDefaultModel(agentId));
				}
			}
			if (!this.projectPath) this.projectPath = this.projectBasePath;
		} finally {
			this.#selectScriptExecutor(this.executorId);
			this.settingsLoaded = true;
			void this.#refreshModelsInBackground();
		}
	}

	async #refreshModelsInBackground(): Promise<void> {
		const catalog = this.#modelCatalog;
		try {
			await catalog.refreshIfStale();
			if (catalog !== this.#modelCatalog) return;
			this.#catalogRefreshCompleted = true;
			this.#agentSettings.reconcileCatalog(this.#selectableAgentIds, catalog);
			this.#reconcileStartupSelection();
			this.validateAllModelsAgainstLive();
		} catch (err) {
			console.warn('[NewChatFormState] Failed to refresh models', err);
		}
	}

	#reconcileStartupSelection(): void {
		if (!this.#startupSelectionAutomatic || !this.#modelCatalog.isValidated) return;
		this.#startupSelectionPending = false;
		const previousAgentId = this.agentId;
		const recent = this.#firstSelectableRecent(this.#startupRecents);
		if (recent) {
			this.agentId = recent.agentId as SessionAgentId;
			this.applyResolvedModel(this.agentId, recent.model, recent.modelEndpointId);
		} else if (!this.selectedModelsByAgent[this.agentId]) {
			this.agentId = this.#resolveStartupAgent(DEFAULT_AGENT_ID);
			this.applyResolvedModel(this.agentId, this.#modelCatalog.getDefaultModel(this.agentId));
		}
		this.#applyExecutionDefaultsForAgent(this.agentId);
		if (this.agentId !== previousAgentId) this.preambles.automaticFiltersChanged();
	}

	#applySettings(snap: RemoteSettingsSnapshot): void {
		this.#localProjectBasePath = snap.projectBasePath;
		this.#executionDefaults = snap.executionDefaults;
		this.#startupRecents = snap.recentAgentSettings;

		if (
			!this.settingsLoaded &&
			this.#startupSelectionAutomatic &&
			!this.#executorSelectionExplicit &&
			!this.projectPath
		) {
			const executorId = effectiveExecutorId(snap.recentAgentSettings[0]?.executorId);
			if (executorId !== this.executorId) {
				this.executorId = executorId;
				this.selectedModelsByAgent = {};
				this.#selectedModelTargetsByAgent = {};
			}
		}

		const preferences = newChatExecutorPreferences(snap, this.executorId, this.projectBasePath);
		this.pinnedProjectPaths = preferences.pinnedProjectPaths;
		this.browseStartPath = preferences.browseStartPath;
		if (!this.projectPath) this.projectPath = preferences.projectPath;

		this.#agentSettings.hydrate(
			snap.executionDefaults,
			this.#selectableAgentIds,
			this.#modelCatalog,
		);
		if (!this.#startupSelectionAutomatic) {
			this.#applyExecutionDefaultsForAgent(this.agentId);
			return;
		}

		const recent = this.#firstSelectableRecent(snap.recentAgentSettings);
		if (recent) {
			this.agentId = recent.agentId as SessionAgentId;
			this.applyResolvedModel(this.agentId, recent.model, recent.modelEndpointId);
			this.#applyExecutionDefaultsForAgent(this.agentId);
			return;
		}

		this.agentId = this.#resolveStartupAgent(DEFAULT_AGENT_ID);
		for (const agentId of this.#selectableAgentIds) {
			this.applyResolvedModel(agentId, this.#modelCatalog.getDefaultModel(agentId));
		}
		this.#applyExecutionDefaultsForAgent(this.agentId);
	}

	#firstSelectableRecent(
		recents: RecentAgentSetting[],
		selectableAgentIds: readonly SessionAgentId[] = this.#selectableAgentIds,
	): RecentAgentSetting | null {
		return firstSelectableExecutorRecent(
			recents,
			this.executorId,
			selectableAgentIds,
			this.#modelCatalog,
		);
	}

	#applyExecutionDefaultsForAgent(agentId: SessionAgentId): void {
		const modes = executionDefaultsForAgent(this.#executionDefaults, agentId);
		if (!this.#permissionModeTouched) {
			this.permissionMode = normalizeSupportedPermissionMode(
				modes.permissionMode,
				this.#modelCatalog.getPermissionModes(agentId),
			);
		}
		if (!this.#thinkingModeTouched) {
			this.thinkingMode = normalizeSupportedThinkingMode(
				modes.thinkingMode,
				this.#modelCatalog.getThinkingModes(agentId, this.modelValue),
			);
		}
		this.#agentSettings.applyDefault(agentId, modes.agentSettingsById[agentId], this.#modelCatalog);
	}

	handlePathFocus(): void {
		if (this.filesAvailable) this.showBrowser = true;
	}

	handleTabCompletion(): Promise<void> {
		return this.#pathCompletion.complete();
	}

	resetTabCompletions(): void {
		this.#pathCompletion.reset();
	}
}
