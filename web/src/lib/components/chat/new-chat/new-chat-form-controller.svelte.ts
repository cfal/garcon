import { mountPathValidationRecovery } from '$lib/chat/new-chat/new-chat-path-recovery.svelte.js';
import { tick, untrack } from 'svelte';
import { nonDirectAgentIds } from '$lib/agents/direct-agents.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { parseSnippetCommand } from '$lib/chat/composer/slash-commands.js';
import { resolveComposerKeydownAction } from '$lib/chat/composer/composer-shortcuts.js';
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
	readonly getWsLastConnectedAt?: () => number | null;
	readonly localSettings: Pick<
		LocalSettingsStore,
		| 'allowDirectChats'
		| 'sendByShiftEnter'
		| 'mobileSendKey'
		| 'composerInputMode'
		| 'snippetTrigger'
	>;
	readonly appShell: Pick<AppShellStore, 'isMobile' | 'keyboardHeight' | 'openPreambles'>;
	readonly modelCatalog: ModelCatalogStore;
	readonly executors: ExecutorsStore;
	readonly remoteSettings: RemoteSettingsStore;
	readonly sessions: Pick<ChatSessionsStore, 'byId'>;
	readonly notifications: Pick<NotificationsStore, 'error' | 'info'>;
	readonly preambles: PreamblesStore;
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
	#startInProgress = false;
	#observedSettings: RemoteSettingsSnapshot | null;

	constructor(options: NewChatFormControllerOptions) {
		const { executors, modelCatalog, promptDrafts, remoteSettings } = options;
		this.#options = options;
		this.#promptDraft = new NewChatPromptDraft(promptDrafts);
		this.#observedSettings = untrack(() => remoteSettings.snapshot);
		const selectableAgentIds = () => this.#selectableAgentIds;
		this.form = new NewChatFormState({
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
		this.composer = new NewChatComposerState(this.form, this.#promptDraft, options);
	}

	mount(): () => void {
		const { executors, remoteSettings, seed } = this.#options;
		const { composer, form } = this;
		composer.restore();
		form.open(seed);
		form.loadSettingsAndModels();
		const projectTarget = $derived(`${form.pathContextKey}\u0000${form.nonblankPath}`);
		$effect(() => this.#settingsChanged(remoteSettings.snapshot));
		$effect(() => {
			if (!form.executorReady) return;
			void this.catalog.version;
			untrack(() => void this.catalog.refreshIfStale());
		});
		$effect(() => form.validateAllModelsAgainstLive());
		$effect(() => {
			const agentIds = this.#selectableAgentIds;
			untrack(() => form.reconcileAgentSelection(agentIds));
		});
		$effect(() => this.#focusPromptWhenReady());
		$effect(() => {
			void projectTarget;
			untrack(() => {
				composer.expansion.cancelRequest();
				form.validateChangedPath();
			});
		});
		const stopRecovery = mountPathValidationRecovery(() => form, this.#options.getWsLastConnectedAt);
		const unsubscribe = executors.onChanged(() => {
			if (form.executorId !== 'local') form.scriptPermissions.invalidateLimits();
		});
		return () => {
			stopRecovery();
			unsubscribe();
		};
	}

	dispose(): void {
		this.composer.dispose();
		this.form.revokeAllImageUrls();
		this.form.dispose();
	}

	get isMobile(): boolean {
		return this.#options.appShell.isMobile;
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

	get #command() {
		return this.composer.conversationInput
			? parseSnippetCommand(this.form.firstMessage)
			: { kind: 'none' as const };
	}

	get sendEnabled(): boolean {
		if (this.composer.transformPending) return false;
		if (this.#command.kind === 'valid') return this.form.canSubmit || this.form.preambles.summaryLoading;
		return this.form.canSubmit && !this.scriptPreviewPendingStart;
	}

	get scriptPreviewPendingStart(): boolean {
		const { composer, form } = this;
		return (
			composer.attachedScripts.length > 0 &&
			form.preambles.choice.mode === 'defaults' &&
			!form.preambles.preview &&
			(form.preambles.previewLoading || form.preambles.summaryLoading)
		);
	}

	submit(): void {
		const { composer, form } = this;
		if (!this.sendEnabled) return;
		const command = this.#command;
		if (command.kind === 'invalid') {
			this.#options.notifications.error(m.prompts_command_alias_required());
			return;
		}
		if (command.kind === 'valid') {
			composer.focus();
			void composer.expandCommand(command);
			return;
		}
		const start = (config: NewChatConfig): void => {
			const chatId = this.#promptDraft.ensureProspectiveChatId();
			if (this.#options.sessions.byId[chatId]) {
				form.error = m.chat_new_chat_errors_chat_id_in_use();
				return;
			}
			if (this.#startInProgress) return;
			this.#startInProgress = true;
			queueMicrotask(() => {
				this.#startInProgress = false;
			});
			this.#options.onStartChat(config, chatId);
			composer.clearDraftScripts();
			this.#promptDraft.discardSubmitted();
		};
		const baseConfig = form.buildConfig();
		if (!baseConfig) return;
		const scripts = composer.attachedScripts;
		if (scripts.length && form.preambles.choice.mode === 'defaults' && !form.preambles.preview) {
			void form.preambles.refreshPreview();
			return;
		}
		const config = scripts.length
			? {
					...baseConfig,
					orderedPreambleIds: composer.mergeDraftScriptIds(
						baseConfig.orderedPreambleIds ??
							form.preambles.preview?.eligiblePreambles.map((entry) => entry.id) ??
							[],
					),
				}
			: baseConfig;
		start(config);
	}

	pressPromptKey(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		const submitOnEnter =
			event.key === 'Enter' &&
			resolveComposerKeydownAction(event, {
				sendByShiftEnter: this.#options.localSettings.sendByShiftEnter,
				mobileSendKey: this.#options.localSettings.mobileSendKey,
				steerWithCtrlEnter: false,
				isMobile: this.isMobile,
				softKeyboardVisible: this.#options.appShell.keyboardHeight > 0,
			}) === 'submit';
		if (this.composer.transformPending) {
			if (submitOnEnter) event.preventDefault();
			return;
		}
		if (submitOnEnter) {
			event.preventDefault();
			this.submit();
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
		const support = this.#attachmentSupport;
		const pastedImages: File[] = [];
		for (const item of items) {
			if (item.kind !== 'file') continue;
			const file = item.getAsFile();
			if (file && isSupportedChatAttachment(file, support)) pastedImages.push(file);
		}
		if (pastedImages.length > 0) {
			this.composer.expansion.cancel();
			this.form.addImages(pastedImages, support);
		}
	}

	changeModel(next: ModelSelectorChange): void {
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
		if (event.key === 'Enter' && !event.isComposing && event.keyCode !== 229) {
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

	#settingsChanged(snapshot: RemoteSettingsSnapshot | null): void {
		const previous = this.#observedSettings;
		this.#observedSettings = snapshot;
		if (previous && snapshot?.version !== previous.version && this.form.executorId === 'local') {
			this.form.scriptPermissions.invalidateLimits();
		}
	}

	#focusPromptWhenReady(): void {
		if (
			!this.#pendingPromptFocus ||
			!this.form.settingsLoaded ||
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

	#canFocusPrompt(): boolean {
		const layers = this.#options.transientLayers;
		return !layers.makesMainInert || layers.ownsTopModalTarget(this.composer.textarea ?? null);
	}
}
