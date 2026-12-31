import { tick } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import {
	ComposerSnippetController,
	type SnippetCommand,
} from '$lib/chat/composer/composer-snippet-controller.js';
import { findSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
import { acceptsMarkdownInput } from '$lib/chat/composer/markdown-input.js';
import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import type { NewChatPromptDraft } from '$lib/chat/new-chat/new-chat-prompt-draft';
import {
	promptEditorSelectionFromTextarea,
	restorePromptEditorSelection,
} from '$lib/prompt-editor/prompt-editor-selection.js';
import { selectableScripts, type SelectableScript } from '$lib/snippets/selectable-snippet.js';
import { transientLayerAttachment } from '$lib/workspace/transient-layer-action.js';
import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id.js';
import * as m from '$lib/paraglide/messages.js';
import { preambleCatalogId, type PreambleId } from '$shared/preambles';
import { NewChatComposerEditorState } from './new-chat-composer-editor-state.svelte.js';
import { NewChatMarkdownState } from './new-chat-markdown-state.svelte.js';
import type { NewChatFormControllerOptions } from './new-chat-form-controller.svelte.js';
import { createNewChatPromptRefinementController } from './new-chat-prompt-refinement-controller.js';

export class NewChatComposerState {
	textarea = $state<HTMLTextAreaElement>();

	readonly expansion: ComposerSnippetController<string>;
	readonly expansionLayer: Attachment<HTMLElement>;
	readonly editor = new NewChatComposerEditorState();
	readonly refinement: ReturnType<typeof createNewChatPromptRefinementController>;
	readonly #markdownState: NewChatMarkdownState;
	#previewLoaded?: () => void;
	#interactionGeneration = $state(0);

	constructor(
		private readonly form: NewChatFormState,
		promptDraft: NewChatPromptDraft,
		private readonly options: NewChatFormControllerOptions,
	) {
		const {
			snippets,
			preambles,
			notifications,
			localSettings,
			transientLayers,
			workspaceShortcuts,
		} = options;
		this.expansion = new ComposerSnippetController<string>({
			snippets,
			preambles,
			notifications,
			getExecutionKey: () => this.#executionKey,
			isConversationInput: () => this.conversationInput,
			isTransformPending: () => this.transformPending,
			getText: () => form.firstMessage,
			getSelection: () => {
				const textarea = this.textarea;
				return textarea ? { start: textarea.selectionStart, end: textarea.selectionEnd } : null;
			},
			hasProjectPath: () => Boolean(form.nonblankPath),
			getLocalChatId: () => promptDraft.ensureProspectiveChatId(),
			onMissingProjectPath: () =>
				notifications.error(m.chat_new_chat_errors_project_path_required()),
			buildServerContext: () => {
				const projectPath = form.nonblankPath;
				const executorId = form.executorId;
				return {
					requestContext: {
						type: 'new-chat' as const,
						chatId: promptDraft.ensureProspectiveChatId(),
						projectPath,
						executorId,
					},
					prepared: projectPath,
				};
			},
			matchesServerContext: (projectPath, response) =>
				form.nonblankPath === projectPath &&
				response.contextProjectPath === projectPath &&
				response.contextExecutorId === form.executorId,
			onExpanded: async (text, caret) => {
				form.firstMessage = text;
				await this.#settleAfterSnippet(caret);
			},
			onSettled: () => this.#settleAfterSnippet(),
		});
		this.expansionLayer = transientLayerAttachment({
			registry: transientLayers,
			id: allocateTransientLayerId('snippet-expansion'),
			kind: 'prompt-transform',
			modality: 'nonmodal',
			onEscape: () => {
				this.expansion.cancel();
				return true;
			},
			restoreFocus: () => this.focus(),
		});
		const generation = () => this.#interactionGeneration;
		const textarea = () => this.textarea;
		const canFormat = () => this.#canFormat;
		const acceptsMarkdown = () => this.#acceptsMarkdown;
		const snippetTrigger = () => this.snippetTrigger;
		const refinementBlocked = () =>
			!form.settingsLoaded ||
			this.expansion.pending ||
			this.#markdownState.ui.formattedPastePending;
		this.#markdownState = new NewChatMarkdownState({
			form,
			get generation() {
				return generation();
			},
			get textarea() {
				return textarea();
			},
			get canFormat() {
				return canFormat();
			},
			get acceptsMarkdown() {
				return acceptsMarkdown();
			},
			get preferredMode() {
				return localSettings.composerInputMode;
			},
			get interactionGeneration() {
				return workspaceShortcuts?.userInteractionGeneration ?? 0;
			},
			get snippetTrigger() {
				return snippetTrigger();
			},
			onUnavailable() {
				notifications.error(m.chat_composer_format_unavailable());
			},
		});
		this.refinement = createNewChatPromptRefinementController({
			form,
			notifications,
			transientLayers,
			editor: this.editor,
			get textarea() {
				return textarea();
			},
			get startBlocked() {
				return refinementBlocked();
			},
			closePromptSurfaces: () => {
				this.palette.dismiss();
				this.markdown.reset();
			},
		});
		$effect(() => {
			if (!this.expansion.pending || !form.preambles.summaryLoading) this.#previewLoaded?.();
		});
		const executionKey = $derived(this.#executionKey);
		$effect(() => {
			void executionKey;
			return () => {
				this.expansion.cancel();
				this.refinement.abort();
			};
		});
	}

	get conversationInput(): boolean {
		return Boolean(this.#executionAgent && this.#executionAgent.executionPolicy !== 'literal');
	}

	get draft() {
		return this.#markdownState.draft;
	}

	get markdown() {
		return this.#markdownState.controller;
	}

	get palette() {
		return this.#markdownState.ui.snippetPalette;
	}

	get transformPending(): boolean {
		return (
			this.expansion.pending ||
			this.refinement.pending ||
			this.#markdownState.ui.formattedPastePending
		);
	}

	get transformStatus(): string {
		return this.#markdownState.ui.formattedPastePending
			? m.chat_composer_pasting()
			: this.refinement.pending
				? m.chat_composer_refining_prompt()
				: m.snippets_expanding();
	}

	get snippetTrigger(): string {
		return this.conversationInput ? this.options.localSettings.snippetTrigger : '';
	}

	get interactionKey(): string {
		return `${this.#interactionGeneration}\u0000${this.form.executorId}\u0000${this.form.nonblankPath}`;
	}

	restore(): void {
		this.markdown.reset();
		this.#interactionGeneration += 1;
	}

	type(event: Event): void {
		const input = event.currentTarget as HTMLTextAreaElement;
		if (this.refinement.pending) {
			input.value = this.form.firstMessage;
			return;
		}
		if (this.expansion.pending) this.expansion.cancel();
		this.form.firstMessage = input.value;
		this.markdown.input(event as InputEvent);
		if (!this.conversationInput || (event as InputEvent).isComposing) return;
		this.palette.updateDetectedTrigger(
			findSnippetTrigger(
				input.value,
				input.selectionStart,
				this.options.localSettings.snippetTrigger,
			),
			input.value,
		);
	}

	focus(): void {
		(this.draft ? this.#markdownState.ui.formattedTarget : this.textarea)?.focus({
			preventScroll: true,
		});
	}

	cancelPaletteInsertion(): void {
		const caret = this.palette.trigger?.end;
		this.palette.dismiss();
		void this.#settleAfterSnippet(caret);
	}

	get scripts(): SelectableScript[] {
		const { preambles, executorId } = this.form;
		if (!this.conversationInput || !preambles.configurable) return [];
		if (!this.options.executors.supportsScripts(executorId)) return [];
		return selectableScripts(this.options.preambles.preambles, preambles.projectPath, executorId);
	}

	get #preambleIds(): readonly PreambleId[] {
		const { choice, preview } = this.form.preambles;
		if (choice.mode === 'explicit') return choice.orderedPreambleIds;
		return preview?.eligiblePreambles.map((entry) => entry.id) ?? [];
	}

	hasPreamble = (id: string): boolean =>
		this.#preambleIds.some((entry) => preambleCatalogId(entry) === id);

	#addScript = ({ id }: SelectableScript): void => {
		if (!this.hasPreamble(id)) this.form.preambles.setExplicit([...this.#preambleIds, id]);
	};

	pickScript = (script: SelectableScript): boolean => {
		this.#addScript(script);
		return !this.expansion.removeTrigger(this.palette);
	};

	async #waitForPreview(current: () => boolean): Promise<boolean> {
		const { preambles } = this.form;
		if (preambles.summaryLoading) {
			await new Promise<void>((resolve) => (this.#previewLoaded = resolve));
		}
		if (!current() || this.form.validationStatus !== 'valid') return false;
		if (!preambles.previewError) return true;
		this.options.notifications.error(preambles.previewError);
		return false;
	}

	expandCommand(command: SnippetCommand): Promise<void> {
		return this.expansion.expandInvocation(command, {
			palette: this.palette,
			prepare: (current) => this.#waitForPreview(current),
			scripts: () => this.scripts,
			add: this.#addScript,
		});
	}

	openExpandedEditor(): void {
		const textarea = this.textarea;
		if (this.transformPending || !textarea) return;
		if (this.draft) {
			textarea.setSelectionRange(
				this.form.firstMessage.length,
				this.form.firstMessage.length,
			);
		}
		this.markdown.reset();
		this.palette.dismiss();
		const selection = promptEditorSelectionFromTextarea(textarea);
		textarea.focus({ preventScroll: true });
		this.editor.show(selection);
	}

	async closeExpandedEditor(): Promise<void> {
		const selection = this.editor.selection;
		this.editor.close();
		await tick();
		const textarea = this.textarea;
		if (!textarea) return;
		restorePromptEditorSelection(textarea, selection);
		textarea.focus({ preventScroll: true });
	}

	typeInExpandedEditor(text: string): void {
		if (this.transformPending || !this.editor.open || this.form.firstMessage === text)
			return;
		this.form.firstMessage = text;
	}

	refinePrompt(): void {
		this.focus();
		this.refinement.handleAction();
	}

	editSnippets(): void {
		this.palette.dismiss();
		this.options.appShell.openSnippets(() => {
			void tick().then(() => this.textarea?.focus());
		});
	}

	cancel(): void {
		this.expansion.cancel();
		this.refinement.abort();
		this.editor.close();
	}

	dispose(): void {
		this.expansion.cancel();
		this.refinement.destroy();
		this.markdown.destroy();
	}

	async #settleAfterSnippet(caret?: number): Promise<void> {
		await tick();
		if (caret !== undefined) this.textarea?.setSelectionRange(caret, caret);
	}

	get #executionAgent() {
		return this.options.modelCatalog.forExecutor(this.form.executorId).getAgent(this.form.agentId);
	}

	get #executionKey(): string {
		return JSON.stringify([
			this.form.executorId,
			this.form.agentId,
			this.#executionAgent?.executionPolicy,
		]);
	}

	get #canFormat(): boolean {
		return (
			this.form.settingsLoaded &&
			!this.editor.open &&
			!this.refinement.pending &&
			!this.expansion.pending
		);
	}

	get #acceptsMarkdown(): boolean {
		return acceptsMarkdownInput(this.#executionAgent, this.form.modelValue);
	}
}
