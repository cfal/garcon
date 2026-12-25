import { tick, untrack } from 'svelte';
import { nonDirectAgentIds } from '$lib/agents/direct-agents.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { parseSnippetCommand } from '$lib/chat/composer/slash-commands.js';
import { shouldSubmitOnEnter } from '$lib/chat/composer/composer-shortcuts.js';
import {
	chatAttachmentAccept,
	hasChatAttachmentSupport,
	isSupportedChatAttachment,
	type ChatAttachmentSupport,
} from '$lib/chat/composer/image-attachment.svelte.js';
import { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import {
	NewChatPromptDraft,
	type NewChatPromptDraftStore,
} from '$lib/chat/new-chat/new-chat-prompt-draft';
import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
import { NewChatScriptPermissionsState } from '$lib/chat/new-chat/new-chat-script-permissions-state.svelte.js';
import type { NewChatConfig, SessionAgentId } from '$lib/chat/sessions/chat-session-types.js';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
import type { SnippetsStore } from '$lib/snippets/snippets-store.svelte.js';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import type { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts';
import type { ChatId } from '$shared/chat-id';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import { ANY_FILE_ATTACHMENT_MIME_TYPE } from '$shared/attachments';
import * as m from '$lib/paraglide/messages.js';
import { NewChatComposerState } from './new-chat-composer-state.svelte.js';

export interface NewChatFormControllerOptions {
	readonly localSettings: Pick<
		LocalSettingsStore,
		'allowDirectChats' | 'sendByShiftEnter' | 'composerInputMode' | 'snippetTrigger'
	>;
	readonly appShell: Pick<AppShellStore, 'isMobile' | 'openSnippets'>;
	readonly modelCatalog: ModelCatalogStore;
	readonly executors: ExecutorsStore;
	readonly remoteSettings: RemoteSettingsStore;
	readonly sessions: Pick<ChatSessionsStore, 'byId'>;
	readonly notifications: Pick<NotificationsStore, 'error' | 'info'>;
	readonly preambles: PreamblesStore;
	readonly snippets: SnippetsStore;
	readonly transientLayers: TransientLayerRegistry;
	readonly workspaceShortcuts: WorkspaceShortcutDispatcher | null;
	readonly promptDrafts: NewChatPromptDraftStore;
	get seed(): NewChatDialogSeed | null;
	get onStartChat(): (config: NewChatConfig, chatId: ChatId) => void;
	get onCancel(): (() => void) | undefined;
}

export class NewChatFormController {
	readonly form: NewChatFormState;
	readonly composer: NewChatComposerState;
	pathInput = $state<HTMLInputElement | null>(null);
	imageInput = $state<HTMLInputElement>();

	readonly #options: NewChatFormControllerOptions;
	readonly #promptDraft: NewChatPromptDraft;
	#pendingPromptFocus = $state(true);
	#observedSettings: RemoteSettingsSnapshot | null;
	#settingsObserved: boolean;
	#expansionProjectPath = '';

	constructor(options: NewChatFormControllerOptions) {
		const { appShell, executors, localSettings, modelCatalog, promptDrafts, remoteSettings } =
			options;
		this.#options = options;
		this.#promptDraft = new NewChatPromptDraft(promptDrafts);
		this.#observedSettings = untrack(() => remoteSettings.snapshot);
		this.#settingsObserved = this.#observedSettings !== null;
		const selectableAgentIds = () => this.#selectableAgentIds;
		const catalog = () => this.catalog;
		const form: NewChatFormState = new NewChatFormState({
			modelCatalog,
			executors,
			remoteSettings,
			promptDraft: this.#promptDraft,
			scriptPermissions: new NewChatScriptPermissionsState(),
			get selectableAgentIds() {
				return selectableAgentIds();
			},
			onWorktreeSelected: () => void tick().then(() => this.composer.focus()),
		});
		this.form = form;
		this.composer = new NewChatComposerState({
			form,
			promptDraft: this.#promptDraft,
			snippets: options.snippets,
			preambles: options.preambles,
			notifications: options.notifications,
			appShell,
			localSettings,
			transientLayers: options.transientLayers,
			workspaceShortcuts: options.workspaceShortcuts,
			get catalog() {
				return catalog();
			},
			get contentReady() {
				return form.settingsLoaded;
			},
		});
	}

	mount(): () => void {
		const { executors, remoteSettings } = this.#options;
		const form = this.form;
		this.composer.restore();
		this.#open();
		const projectTarget = $derived(`${form.pathContextKey}\u0000${form.nonblankPath}`);
		$effect(() => this.#settingsChanged(remoteSettings.snapshot));
		$effect(() => {
			if (!form.executorReady) return;
			this.#refreshStaleCatalog(this.catalog.version);
		});
		$effect(() => this.#revalidateModels(this.catalog.version));
		$effect(() => this.#reconcileAgent(this.#selectableAgentIds));
		$effect(() => this.#focusPromptWhenReady());
		$effect(() => this.#projectTargetChanged(projectTarget));
		return executors.onChanged(() => this.#executorListChanged());
	}

	dispose(): void {
		this.composer.dispose();
		this.form.revokeAllImageUrls();
		this.form.dispose();
	}

	get isMobile(): boolean {
		return this.#options.appShell.isMobile;
	}

	get contentReady(): boolean {
		return this.form.settingsLoaded;
	}

	get catalog(): ModelCatalogStore {
		return this.#options.modelCatalog.forExecutor(this.form.executorId);
	}

	get #selectableAgentIds(): readonly SessionAgentId[] {
		return this.selectableAgentsFor(this.form.executorId);
	}

	get #attachmentSupport(): ChatAttachmentSupport {
		return {
			allowImages: this.catalog.supportsImages(this.form.agentId, this.form.modelValue),
			fileMimeTypes:
				this.catalog.fileAttachmentMimeTypes?.(this.form.agentId) ?? ANY_FILE_ATTACHMENT_MIME_TYPE,
		};
	}

	get canAttach(): boolean {
		return hasChatAttachmentSupport(this.#attachmentSupport);
	}

	get attachmentAccept(): string {
		return chatAttachmentAccept(this.#attachmentSupport);
	}

	selectableAgentsFor(executorId: string): readonly SessionAgentId[] {
		const allAgentIds = this.#options.modelCatalog.forExecutor(executorId).getSelectableAgents();
		return this.#options.localSettings.allowDirectChats
			? allAgentIds
			: nonDirectAgentIds(allAgentIds);
	}

	startSession(): void {
		const { composer, form } = this;
		if (!form.canSubmit || composer.transformPending) return;
		const command = composer.conversationInput
			? parseSnippetCommand(form.firstMessage)
			: { kind: 'none' as const };
		if (command.kind === 'invalid') {
			this.#options.notifications.error(
				command.error === 'short-name-required'
					? m.snippets_command_name_required()
					: m.snippets_command_name_invalid(),
			);
			return;
		}
		if (command.kind === 'valid') {
			composer.focus();
			void composer.expandCommand(command);
			return;
		}
		const config = form.buildConfig();
		if (!config) return;
		const chatId = this.#promptDraft.ensureProspectiveChatId();
		if (this.#options.sessions.byId[chatId]) {
			form.error = m.chat_new_chat_errors_chat_id_in_use();
			return;
		}
		this.#options.onStartChat(config, chatId);
		this.#promptDraft.discardSubmitted();
	}

	pressPromptKey(event: KeyboardEvent): void {
		const submitOnEnter =
			event.key === 'Enter' &&
			shouldSubmitOnEnter({
				sendByShiftEnter: this.#options.localSettings.sendByShiftEnter,
				shiftKey: event.shiftKey,
				ctrlKey: event.ctrlKey,
				metaKey: event.metaKey,
				isComposing: event.isComposing,
				isMobile: this.isMobile,
			});
		if (this.composer.transformPending) {
			if (submitOnEnter) event.preventDefault();
			return;
		}
		if (submitOnEnter) {
			event.preventDefault();
			this.startSession();
		}
		if (event.key === 'Escape' && this.#options.onCancel) {
			event.preventDefault();
			event.stopPropagation();
			this.cancel();
		}
	}

	cancel(): void {
		this.composer.cancel();
		this.#options.onCancel?.();
	}

	pickAttachment(): void {
		if (this.composer.transformPending) return;
		this.imageInput?.click();
	}

	addPickedAttachments(event: Event): void {
		const input = event.target as HTMLInputElement;
		if (this.composer.transformPending) {
			input.value = '';
			return;
		}
		if (!input.files) return;
		this.form.addImages(Array.from(input.files), this.#attachmentSupport);
		input.value = '';
	}

	paste(event: ClipboardEvent): void {
		if (this.composer.refinement.pending) return;
		const items = event.clipboardData?.items;
		if (!items) return;
		const pastedImages: File[] = [];
		for (const item of items) {
			if (item.kind !== 'file') continue;
			const file = item.getAsFile();
			if (file && isSupportedChatAttachment(file, this.#attachmentSupport)) pastedImages.push(file);
		}
		if (pastedImages.length > 0) {
			this.composer.cancelExpansion();
			this.form.addImages(pastedImages, this.#attachmentSupport);
		}
	}

	changeModel(next: ModelSelectorChange): void {
		if (
			!this.#options.localSettings.allowDirectChats &&
			nonDirectAgentIds([next.agentId]).length === 0
		)
			return;
		if (next.executorId !== this.form.executorId) return;
		if (!this.#selectableAgentIds.includes(next.agentId)) return;
		this.form.selectAgent(next.agentId);
		this.form.selectModel(next.modelValue, next);
	}

	retryCatalog(): void {
		void this.catalog.forceRefresh();
	}

	focusProjectPath(event: FocusEvent & { currentTarget: HTMLInputElement }): void {
		if (this.isMobile && this.form.filesAvailable) event.currentTarget.blur();
		if (this.form.isUpdatingPinnedPath) return;
		this.form.handlePathFocus();
	}

	tapProjectPath(): void {
		if (this.isMobile && !this.form.isUpdatingPinnedPath) this.form.handlePathFocus();
	}

	editProjectPath(): void {
		this.form.clearError();
		this.form.resetTabCompletions();
	}

	pressProjectPathKey(event: KeyboardEvent): void {
		if (event.key === 'Tab' && this.form.filesAvailable) {
			event.preventDefault();
			if (this.form.isUpdatingPinnedPath) return;
			void this.form.handleTabCompletion();
		}
		if (event.key === 'Enter') {
			event.preventDefault();
			this.form.showBrowser = false;
			this.composer.focus();
		}
	}

	selectBrowsedPath(path: string): void {
		if (this.form.isUpdatingPinnedPath) return;
		this.form.selectProjectPath(path);
	}

	async closeFileBrowser(reason: 'select' | 'dismiss'): Promise<void> {
		this.form.showBrowser = false;
		await tick();
		if (reason === 'select') this.composer.focus();
		else this.pathInput?.focus({ preventScroll: true });
	}

	#open(): void {
		const form = this.form;
		form.open(this.#options.seed);
		form.loadSettingsAndModels();
	}

	#executorListChanged(): void {
		if (this.form.executorId !== 'local') this.form.scriptPermissions.invalidateLimits();
	}

	#settingsChanged(snapshot: RemoteSettingsSnapshot | null): void {
		if (!this.#settingsObserved) {
			this.#observedSettings = snapshot;
			this.#settingsObserved = snapshot !== null;
			return;
		}
		if (snapshot === this.#observedSettings) return;
		const versionChanged = snapshot?.version !== this.#observedSettings?.version;
		this.#observedSettings = snapshot;
		if (versionChanged && this.form.executorId === 'local') {
			this.form.scriptPermissions.invalidateLimits();
		}
	}

	#refreshStaleCatalog(_catalogVersion: number): void {
		untrack(() => void this.catalog.refreshIfStale());
	}

	#revalidateModels(_catalogVersion: number): void {
		this.form.validateAllModelsAgainstLive();
	}

	#reconcileAgent(selectableAgentIds: readonly SessionAgentId[]): void {
		untrack(() => this.form.reconcileAgentSelection(selectableAgentIds));
	}

	#focusPromptWhenReady(): void {
		if (
			!this.#pendingPromptFocus ||
			!this.contentReady ||
			this.form.showBrowser ||
			!this.#canFocusPrompt()
		) {
			return;
		}
		const textarea = this.composer.textarea;
		if (!textarea) return;
		if (this.#options.seed?.prefill) {
			textarea.setSelectionRange(0, 0);
			textarea.scrollTop = 0;
		}
		textarea.focus();
		this.#pendingPromptFocus = false;
	}

	#projectTargetChanged(projectTarget: string): void {
		if (projectTarget !== this.#expansionProjectPath) {
			this.#expansionProjectPath = projectTarget;
			this.composer.cancelExpansion();
		}
		untrack(() => this.form.validateChangedPath());
	}

	#canFocusPrompt(): boolean {
		const layers = this.#options.transientLayers;
		return !layers.makesMainInert || layers.ownsTopModalTarget(this.composer.textarea ?? null);
	}
}
