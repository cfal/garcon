import { tick } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import {
	ComposerSnippetController,
	type SnippetCommand,
} from '$lib/chat/composer/composer-snippet-controller.js';
import {
	applySnippetTriggerReplacement,
	findSnippetTrigger,
	type SnippetTrigger,
} from '$lib/chat/composer/snippet-trigger.js';
import { acceptsMarkdownInput } from '$lib/chat/composer/markdown-input.js';
import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import type { NewChatPromptDraft } from '$lib/chat/new-chat/new-chat-prompt-draft';
import {
	promptEditorSelectionFromTextarea,
	restorePromptEditorSelection,
} from '$lib/prompt-editor/prompt-editor-selection.js';
import type { PaletteItem } from '$lib/snippets/selectable-snippet.js';
import type { NamedPreamble } from '$lib/chat/composer/chat-draft-store.svelte.js';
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
	get draftScripts(): readonly NamedPreamble[] {
		return this.form.scripts;
	}

	set draftScripts(value: readonly NamedPreamble[]) {
		this.form.scripts = value;
	}
	readonly #markdownState: NewChatMarkdownState;
	#interactionGeneration = $state(0);

	constructor(
		private readonly form: NewChatFormState,
		promptDraft: NewChatPromptDraft,
		private readonly options: NewChatFormControllerOptions,
	) {
		const { preambles, notifications, localSettings, transientLayers, workspaceShortcuts } =
			options;
		this.expansion = new ComposerSnippetController<string>({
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

	get #scriptsSupported(): boolean {
		return this.conversationInput && this.options.executors.supportsScripts(this.form.executorId);
	}

	get attachedScripts(): NamedPreamble[] {
		if (!this.#scriptsSupported) return [];
		return this.draftScripts.map((item) => ({ id: item.id, name: item.name }));
	}

	get selectionCount(): number | undefined {
		return this.form.preambles.configurable ? this.#preambleIds.length : undefined;
	}

	get scriptAttach():
		{ onAttach: (script: PaletteItem) => void; inSelection: (id: string) => boolean } | undefined {
		if (!this.#scriptsSupported) return undefined;
		return { onAttach: this.attachScriptFromPalette, inSelection: this.hasPreamble };
	}

	attachScriptFromPalette = (script: PaletteItem): void => {
		this.#addScript(script);
		this.expansion.removeTrigger(this.palette);
	};

	detachScript(id: string): void {
		this.draftScripts = this.draftScripts.filter((item) => item.id !== id);
	}

	clearDraftScripts(): void {
		this.draftScripts = [];
	}

	mergeDraftScriptIds(base: readonly PreambleId[]): PreambleId[] {
		const merged = [...base];
		if (!this.#scriptsSupported) return merged;
		for (const item of this.draftScripts) {
			if (!merged.some((id) => preambleCatalogId(id) === item.id)) merged.push(item.id);
		}
		return merged;
	}

	async finishPaletteSelection(
		saved: boolean,
		trigger: SnippetTrigger | null,
		caret?: number,
	): Promise<void> {
		if (saved) {
			const selected = this.#preambleIds;
			this.draftScripts = this.draftScripts.filter(
				(item) => !selected.some((id) => preambleCatalogId(id) === item.id),
			);
			if (trigger) {
				const replacement = applySnippetTriggerReplacement(
					this.form.firstMessage,
					trigger,
					trigger.words ?? '',
				);
				this.form.firstMessage = replacement.text;
				caret = replacement.caret;
			}
		}
		await tick();
		const input = this.textarea;
		if (!input) return;
		input.focus({ preventScroll: true });
		if (caret !== undefined) input.setSelectionRange(caret, caret);
	}

	get #preambleIds(): readonly PreambleId[] {
		const { choice, preview } = this.form.preambles;
		if (choice.mode === 'explicit') return choice.orderedPreambleIds;
		return preview?.eligiblePreambles.map((entry) => entry.id) ?? [];
	}

	hasPreamble = (id: string): boolean =>
		this.#preambleIds.some((entry) => preambleCatalogId(entry) === id);

	#addScript = (script: PaletteItem): void => {
		if (this.hasPreamble(script.id)) return;
		if (this.draftScripts.some((item) => item.id === script.id)) return;
		this.draftScripts = [...this.draftScripts, { id: script.id, name: script.title }];
	};

	expandCommand(command: SnippetCommand): Promise<void> {
		return this.expansion.expandInvocation(command, {
			palette: this.palette,
			attachScript: this.#scriptsSupported ? this.#addScript : undefined,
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
