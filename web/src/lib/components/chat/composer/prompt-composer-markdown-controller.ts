import { tick } from 'svelte';
import type { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { findSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
import type { PromptComposerUiState } from './prompt-composer-state.svelte.js';
import { isComposerMarkdownSized } from './composer-markdown-limits.js';
import type { ComposerInputMode } from '$lib/chat/composer/markdown-input.js';
import {
	parseComposerMarkdownInWorker,
	serializeComposerMarkdownPasteInWorker,
} from './composer-markdown-worker.js';
import type {
	ComposerMarkdownDocument,
	ComposerMarkdownPasteRequest,
} from './composer-markdown-parser.js';
import { loadComposerMarkdownEditor } from './composer-markdown-editor-loader.js';

function reportMarkdownFailure(error: unknown): null {
	console.error('Failed to load or process composer Markdown', error);
	return null;
}

export interface ComposerMarkdownMention {
	query: string;
	insert(path: string): void;
}

interface PromptComposerMarkdownOptions {
	ui: PromptComposerUiState;
	composer: Pick<ComposerState, 'inputText' | 'draftRestoreRequest'>;
	get chatId(): string | null;
	get textarea(): HTMLTextAreaElement | undefined;
	get canFormat(): boolean;
	get sourcePaletteOpen(): boolean;
	get acceptsMarkdown(): boolean;
	get preferredMode(): ComposerInputMode;
	get interactionGeneration(): number;
	get snippetTrigger(): string;
	onChange(text: string): void;
	onSourceCaret(text: string, caret: number): void;
	onUnavailable(): void;
}

const SWITCH_PARSE_DEADLINE_MS = 3_000;

interface SwitchOperation {
	chatId: string | null;
	source: string;
	buffer: string;
	composing: boolean;
	workerPending: boolean;
	restored: boolean;
	parsed: { source: string; document: ComposerMarkdownDocument } | null;
}

function createEmptyMarkdownDocument(): ComposerMarkdownDocument {
	return {
		document: { type: 'doc', content: [{ type: 'paragraph' }] },
		sources: [''],
		selection: 1,
	};
}

export class PromptComposerMarkdownController {
	#workerAbort: AbortController | null = null;
	#switchingChat: SwitchOperation | null = null;
	#destroyed = false;
	#focusGeneration = -1;
	#mention: ComposerMarkdownMention | null = null;
	#composing = false;
	#restoreRequest: ComposerState['draftRestoreRequest'] | undefined;
	#restoreMode: ComposerInputMode | undefined;
	#formatIntent: 'explicit' | 'restore' | null = null;
	#editorLoaded = false;

	constructor(private readonly options: PromptComposerMarkdownOptions) {}

	input(event: InputEvent): void {
		const intent = this.options.sourcePaletteOpen ? null : this.#formatIntent;
		this.reset();
		this.#formatIntent = intent;
		this.#composing = event.isComposing;
		if (intent) void this.#format();
	}

	inputFormatChanged(): void {
		if (!this.options.ui.formattedPastePending) this.reset();
		this.#restoreRequest = undefined;
	}

	restore(): void {
		const request = this.options.composer.draftRestoreRequest;
		const mode = this.options.preferredMode;
		if (this.#switchingChat) {
			this.#restoreRequest = request;
			this.#restoreMode = mode;
			this.#advanceSwitch(true);
			return;
		}
		if (request !== this.#restoreRequest || mode !== this.#restoreMode) {
			const modeChanged = this.#restoreMode !== undefined && mode !== this.#restoreMode;
			if (!this.options.ui.formattedPastePending) this.reset();
			this.#restoreRequest = request;
			this.#restoreMode = mode;
			this.#formatIntent = null;
			if (mode === 'formatted') this.#formatIntent = modeChanged ? 'explicit' : 'restore';
		}
		if (mode === 'source') {
			if (this.options.ui.formattedDraft && !this.options.ui.formattedPastePending) this.reset();
			return;
		}
		if (this.#formatIntent && !this.options.ui.formattedDraft && !this.#workerAbort) {
			void this.#format();
		}
	}

	reset(): void {
		this.#formatIntent = null;
		this.#composing = false;
		this.#switchingChat = null;
		this.#workerAbort?.abort();
		this.#workerAbort = null;
		this.options.ui.closeFormattedDraft();
		this.#focusGeneration = -1;
		if (this.#mention) this.mention(null);
	}

	replaceWithSourcePreservingFocus(): void {
		const hadEditorFocus =
			document.activeElement === this.options.ui.formattedTarget &&
			Boolean(this.options.ui.formattedTarget?.isConnected);
		const chatId = this.options.chatId;
		this.reset();
		if (hadEditorFocus) void this.#focusSourceAfterFallback(chatId);
	}

	handleChatSwitch(chatId: string | null): boolean {
		const { ui, composer } = this.options;
		const source = composer.inputText;
		const canStayFormatted =
			chatId !== null &&
			ui.formattedDraft !== null &&
			Boolean(ui.formattedTarget?.isConnected) &&
			this.options.preferredMode === 'formatted' &&
			this.options.canFormat &&
			this.options.acceptsMarkdown;

		if (chatId !== ui.previousChatId) {
			const hadEditorFocus =
				ui.formattedDraft !== null &&
				document.activeElement === ui.formattedTarget &&
				Boolean(ui.formattedTarget?.isConnected);
			const changed = ui.resetOnChatSwitch(chatId, canStayFormatted);
			if (!changed) return false;
			this.#formatIntent = null;
			this.#composing = false;
			this.mention(null);
			if (canStayFormatted) {
				this.#startSwitchSource(chatId, source, true);
			} else {
				this.reset();
				if (hadEditorFocus) void this.#focusSourceAfterFallback(chatId);
			}
			return true;
		}

		if (this.#switchingChat) {
			this.#advanceSwitch();
			return false;
		}
		if (ui.formattedDraft && ui.formattedDraft.source !== source) {
			this.replaceWithSourcePreservingFocus();
		}
		return false;
	}

	updateSwitchBuffer(buffer: string): void {
		const switching = this.#switchingChat;
		if (!switching || !this.options.ui.formattedSwitchPending) return;
		if (switching.buffer === buffer) return;
		switching.buffer = buffer;
		const nextSource = switching.source + switching.buffer;
		if (this.options.composer.inputText !== nextSource) this.options.onChange(nextSource);
		if (this.options.ui.formattedDraft) {
			this.options.ui.formattedDraft = {
				...this.options.ui.formattedDraft,
				source: nextSource,
			};
		}
		this.#advanceSwitch();
	}

	handleSwitchCompositionChange(active: boolean): void {
		const switching = this.#switchingChat;
		if (!switching) return;
		switching.composing = active;
		this.#advanceSwitch();
	}

	#startSwitchSource(chatId: string | null, source: string, freshDocument: boolean): void {
		const restored = freshDocument ? false : (this.#switchingChat?.restored ?? false);
		this.#workerAbort?.abort();
		this.#workerAbort = null;
		this.#switchingChat = null;
		this.#formatIntent = null;
		this.#composing = false;
		this.#focusGeneration = -1;
		this.mention(null);
		this.options.ui.formattedSwitchPending = false;
		if (!isComposerMarkdownSized(source)) {
			void this.#fallbackSwitchToSource(chatId, source);
			return;
		}

		if (source === '') {
			const empty = createEmptyMarkdownDocument();
			this.options.ui.formattedDraft = { source: '', ...empty };
			this.#editorLoaded = true;
			this.#switchingChat = restored
				? null
				: {
						chatId,
						source: '',
						buffer: '',
						composing: false,
						workerPending: false,
						restored,
						parsed: { source: '', document: empty },
					};
			return;
		}

		const op: SwitchOperation = {
			chatId,
			source,
			buffer: '',
			composing: false,
			workerPending: true,
			restored,
			parsed: null,
		};
		this.#switchingChat = op;
		this.options.ui.formattedSwitchPending = true;
		this.options.ui.formattedDraft = { source, ...createEmptyMarkdownDocument() };
		this.options.ui.closeFileMenu();
		this.options.ui.closeSlashMenu();
		this.#runSwitchParse(op);
	}

	#runSwitchParse(switching: SwitchOperation): void {
		const targetSource = switching.source + switching.buffer;
		if (!isComposerMarkdownSized(targetSource)) {
			void this.#fallbackSwitchToSource(switching.chatId, targetSource);
			return;
		}
		this.#workerAbort?.abort();
		const abort = new AbortController();
		this.#workerAbort = abort;
		switching.workerPending = true;
		switching.parsed = null;
		const timer = setTimeout(() => {
			if (
				this.#destroyed ||
				this.#switchingChat !== switching ||
				this.#workerAbort !== abort ||
				abort.signal.aborted
			)
				return;
			abort.abort();
			if (this.#workerAbort === abort) this.#workerAbort = null;
			switching.workerPending = false;
			switching.parsed = null;
			this.#advanceSwitch();
		}, SWITCH_PARSE_DEADLINE_MS);
		abort.signal.addEventListener('abort', () => clearTimeout(timer), { once: true });
		void this.#completeFormattedSwitch(switching, abort, timer);
	}

	async #completeFormattedSwitch(
		switching: SwitchOperation,
		abort: AbortController,
		timer: ReturnType<typeof setTimeout>,
	): Promise<void> {
		try {
			const targetSource = switching.source + switching.buffer;
			const parsed = await parseComposerMarkdownInWorker(
				{ source: targetSource, caret: targetSource.length },
				abort.signal,
			).catch(reportMarkdownFailure);
			if (this.#destroyed || abort.signal.aborted || this.#switchingChat !== switching) return;
			if (this.options.chatId !== switching.chatId) return;
			if (this.#workerAbort === abort) this.#workerAbort = null;
			switching.workerPending = false;
			switching.parsed = parsed ? { source: targetSource, document: parsed } : null;
		} finally {
			clearTimeout(timer);
		}
		this.#advanceSwitch();
	}

	#advanceSwitch(fromRestore = false): void {
		const switching = this.#switchingChat;
		if (!switching) return;
		if (fromRestore) switching.restored = true;
		if (this.options.preferredMode !== 'formatted' || !this.options.acceptsMarkdown) {
			this.reset();
			return;
		}
		if (!this.options.canFormat) {
			this.#formatIntent = 'restore';
			return;
		}
		const inputSource = this.options.composer.inputText;
		if (inputSource !== switching.source + switching.buffer) {
			this.#startSwitchSource(switching.chatId, inputSource, false);
			return;
		}
		if (switching.parsed?.source === '' && !switching.restored) return;
		if (switching.workerPending || switching.composing) return;
		const targetSource = switching.source + switching.buffer;
		if (switching.parsed && switching.parsed.source !== targetSource) {
			this.#runSwitchParse(switching);
			return;
		}
		if (!switching.parsed) {
			void this.#fallbackSwitchToSource(switching.chatId, targetSource);
			return;
		}
		const finalSource = switching.parsed.source;
		const parsedDocument = switching.parsed.document;
		this.#switchingChat = null;
		this.#workerAbort = null;
		this.#formatIntent = null;
		this.#focusGeneration = -1;
		this.options.ui.formattedSwitchPending = false;
		if (this.options.composer.inputText !== finalSource) this.options.onChange(finalSource);
		this.options.ui.formattedDraft = { source: finalSource, ...parsedDocument };
	}

	async #fallbackSwitchToSource(chatId: string | null, finalSource: string): Promise<void> {
		const hadEditorFocus =
			document.activeElement === this.options.ui.formattedTarget &&
			Boolean(this.options.ui.formattedTarget?.isConnected);
		this.reset();
		if (this.options.composer.inputText !== finalSource) this.options.onChange(finalSource);
		if (hadEditorFocus) await this.#focusSourceAfterFallback(chatId);
	}

	async #focusSourceAfterFallback(chatId: string | null): Promise<void> {
		const generation = this.options.interactionGeneration;
		await tick();
		if (
			this.#destroyed ||
			this.options.chatId !== chatId ||
			this.options.ui.formattedDraft !== null ||
			generation !== this.options.interactionGeneration
		)
			return;
		const textarea = this.options.textarea;
		if (
			!textarea?.isConnected ||
			textarea.disabled ||
			textarea.readOnly ||
			textarea.closest('[hidden], [inert]')
		)
			return;
		textarea.focus({ preventScroll: true });
		const length = textarea.value.length;
		textarea.setSelectionRange(length, length);
		textarea.scrollTop = textarea.scrollHeight;
	}

	mention(mention: ComposerMarkdownMention | null): void {
		this.#mention = mention;
		this.options.ui.setFileMentionTrigger(
			mention ? { start: 0, end: 0, query: mention.query } : null,
		);
	}

	insertFileMention(path: string): void {
		const mention = this.#mention;
		this.mention(null);
		mention?.insert(path);
	}

	plain(text: string, caret: number): void {
		if (!this.options.canFormat || !this.options.ui.formattedDraft) return;
		this.#workerAbort?.abort();
		this.options.onChange(text);
		void this.edit(caret);
	}

	get snippetTrigger(): string {
		return this.options.snippetTrigger;
	}

	snippet(text: string, caret: number): boolean {
		const trigger = findSnippetTrigger(text, caret, this.options.snippetTrigger);
		if (!trigger || !this.options.ui.snippetPalette.opensFor(trigger, text)) return false;
		this.plain(text, caret);
		return true;
	}

	change(text: string): void {
		if (this.options.ui.formattedSwitchPending) return;
		if (!this.options.canFormat || !this.options.ui.formattedDraft) return;
		this.#switchingChat = null;
		this.#workerAbort?.abort();
		this.options.onChange(text);
		this.options.ui.snippetPalette.updateDetectedTrigger(null, text);
		this.options.ui.formattedDraft = { ...this.options.ui.formattedDraft, source: text };
	}

	overflow(text: string): void {
		this.change(text);
		this.options.onUnavailable();
		void this.edit();
	}

	async pasteMarkdown(
		text: string,
		caret: number,
		apply: (parsed: ComposerMarkdownDocument) => void,
	): Promise<void> {
		if (this.options.ui.formattedSwitchPending) return;
		if (!this.options.canFormat || !this.options.ui.formattedDraft) return;
		const chatId = this.options.chatId;
		const generation = this.options.interactionGeneration;
		const hadFocus = document.activeElement === this.options.ui.formattedTarget;
		this.#switchingChat = null;
		this.#workerAbort?.abort();
		const abort = new AbortController();
		this.#workerAbort = abort;
		const draft = { ...this.options.ui.formattedDraft, source: text };
		this.options.ui.formattedDraft = draft;
		this.options.onChange(text);
		this.options.ui.formattedPastePending = true;
		const parsed = isComposerMarkdownSized(text)
			? await parseComposerMarkdownInWorker({ source: text, caret }, abort.signal, { paste: true }).catch(
					reportMarkdownFailure,
				)
			: null;
		if (this.#workerAbort === abort) {
			this.#workerAbort = null;
			this.options.ui.formattedPastePending = false;
		}
		if (
			this.#destroyed ||
			abort.signal.aborted ||
			this.options.chatId !== chatId ||
			this.options.composer.inputText !== text ||
			this.options.ui.formattedDraft !== draft
		)
			return;
		this.#formatIntent = null;
		if (
			parsed?.selection !== undefined &&
			this.options.canFormat &&
			this.options.acceptsMarkdown &&
			this.options.preferredMode === 'formatted'
		) {
			this.#focusGeneration = hadFocus ? generation : -1;
			apply(parsed);
		} else if (
			generation === this.options.interactionGeneration ||
			document.activeElement === this.options.ui.formattedTarget
		) {
			void this.edit(text.slice(0, caret).replace(/\r\n?/g, '\n').length);
		} else {
			this.reset();
		}
	}

	async pasteSource(request: ComposerMarkdownPasteRequest): Promise<void> {
		if (this.options.ui.formattedSwitchPending) return;
		const draft = this.options.ui.formattedDraft;
		if (!this.options.canFormat || !draft) return;
		this.#workerAbort?.abort();
		const abort = new AbortController();
		this.#workerAbort = abort;
		this.options.ui.formattedPastePending = true;
		const chatId = this.options.chatId;
		const generation = this.options.interactionGeneration;
		const text = await serializeComposerMarkdownPasteInWorker(request, abort.signal).catch(
			reportMarkdownFailure,
		);
		if (this.#workerAbort === abort) {
			this.#workerAbort = null;
			this.options.ui.formattedPastePending = false;
		}
		if (
			this.#destroyed ||
			abort.signal.aborted ||
			this.options.chatId !== chatId ||
			this.options.ui.formattedDraft !== draft ||
			this.options.composer.inputText !== draft.source
		)
			return;
		if (text === null) {
			let separator = '';
			if (draft.source && !draft.source.endsWith('\n\n')) {
				separator = draft.source.endsWith('\n') ? '\n' : '\n\n';
			}
			this.options.onChange(draft.source + separator + request.text);
			this.options.onUnavailable();
		} else {
			this.options.onChange(text);
		}
		if (
			generation === this.options.interactionGeneration ||
			document.activeElement === this.options.ui.formattedTarget
		) {
			void this.edit();
		} else this.reset();
	}

	focus(target: HTMLElement): void {
		this.options.ui.formattedTarget = target;
		if (
			!this.#destroyed &&
			this.options.canFormat &&
			this.options.ui.formattedDraft?.source === this.options.composer.inputText &&
			this.#focusGeneration === this.options.interactionGeneration &&
			(document.activeElement === document.body ||
				document.activeElement === this.options.textarea ||
				this.options.textarea?.closest('[data-composer]')?.contains(document.activeElement))
		)
			target.focus({ preventScroll: true });
	}

	async edit(caret?: number): Promise<void> {
		const chatId = this.options.chatId;
		const generation = this.options.interactionGeneration;
		this.reset();
		await tick();
		if (
			!this.#destroyed &&
			this.options.canFormat &&
			this.options.chatId === chatId &&
			generation === this.options.interactionGeneration
		) {
			const textarea = this.options.textarea;
			if (!textarea) return;
			const position = caret ?? textarea.value.length;
			textarea.focus({ preventScroll: true });
			textarea.setSelectionRange(position, position);
			if (caret !== undefined) this.options.onSourceCaret(textarea.value, position);
		}
	}

	async openSnippets(): Promise<void> {
		const chatId = this.options.chatId;
		if (this.options.ui.formattedDraft) await this.edit();
		else this.reset();
		if (!this.#destroyed && this.options.canFormat && this.options.chatId === chatId) {
			this.options.ui.snippetPalette.openFromMenu();
		}
	}

	async #format(): Promise<void> {
		const source = this.options.composer.inputText;
		if (!this.options.canFormat || !this.options.acceptsMarkdown || this.#composing) return;
		if (!isComposerMarkdownSized(source)) {
			this.#formatUnavailable();
			return;
		}
		this.#workerAbort?.abort();
		const abort = new AbortController();
		this.#workerAbort = abort;
		const chatId = this.options.chatId;
		const generation = this.options.interactionGeneration;
		const caret = this.options.textarea?.selectionStart;
		const selectionEnd = this.options.textarea?.selectionEnd;
		const empty = createEmptyMarkdownDocument();
		if (source === '' && this.#editorLoaded) {
			this.#workerAbort = null;
			this.#showFormatted(source, empty, generation);
			return;
		}
		const [parsed, editor] = await Promise.all([
			source === ''
				? Promise.resolve(empty)
				: parseComposerMarkdownInWorker(
						{ source, ...(caret !== undefined ? { caret } : {}) },
						abort.signal,
					).catch(reportMarkdownFailure),
			loadComposerMarkdownEditor().catch(reportMarkdownFailure),
		]);
		if (this.#workerAbort === abort) {
			this.#workerAbort = null;
		}
		if (this.#destroyed || abort.signal.aborted) return;
		if (this.options.chatId !== chatId || this.options.composer.inputText !== source) {
			this.#formatIntent = null;
			return;
		}
		if (!this.options.canFormat || !this.options.acceptsMarkdown) return;
		if (!parsed || !editor) {
			this.#formatUnavailable();
			return;
		}
		this.#editorLoaded = true;
		if (
			caret !== undefined &&
			(this.options.textarea?.selectionStart !== caret ||
				this.options.textarea?.selectionEnd !== selectionEnd)
		) {
			void this.#format();
			return;
		}
		if (
			parsed.selection === undefined &&
			caret !== this.options.textarea?.value.length &&
			document.activeElement === this.options.textarea
		) {
			this.#formatUnavailable();
			return;
		}
		this.#showFormatted(source, parsed, generation);
	}

	#formatUnavailable(): void {
		const notify = this.#formatIntent === 'explicit';
		this.#formatIntent = null;
		if (notify) this.options.onUnavailable();
	}

	#showFormatted(source: string, parsed: ComposerMarkdownDocument, generation: number): void {
		this.#formatIntent = null;
		this.#focusGeneration =
			document.activeElement === this.options.textarea
				? this.options.interactionGeneration
				: generation;
		this.options.ui.formattedDraft = { source, ...parsed };
		this.options.ui.closeFileMenu();
		this.options.ui.closeSlashMenu();
		this.options.ui.snippetPalette.dismiss();
	}

	destroy(): void {
		this.#destroyed = true;
		this.reset();
	}
}
