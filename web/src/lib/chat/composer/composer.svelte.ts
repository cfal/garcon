import {
	isSupportedChatAttachment,
	type ChatAttachmentSupport,
} from '$lib/chat/composer/image-attachment.svelte.js';
import type {
	ChatDraftAppendOptions,
	ChatDraftAppendResult,
} from '$lib/chat/composer/chat-draft-append.js';
import {
	ChatDraftStore,
	type NamedPreamble,
	type ChatDraftSnapshot,
} from '$lib/chat/composer/chat-draft-store.svelte.js';

interface ComposerStateOptions {
	readonly activeChatId: string | null;
}

export class ComposerState {
	isDragActive = $state(false);
	draftAppendRequest = $state<{ chatId: string; requestId: number } | null>(null);
	#nextDraftAppendRequestId = 0;
	draftRestoreRequest = $state<{ chatId: string; requestId: number } | null>(null);
	#nextDraftRestoreRequestId = 0;

	constructor(
		private readonly drafts: ChatDraftStore,
		private readonly options: ComposerStateOptions,
	) {}

	#activeChatId(): string {
		return this.options.activeChatId ?? '';
	}

	get inputText(): string {
		return this.drafts.view(this.#activeChatId()).text;
	}

	set inputText(value: string) {
		this.drafts.setText(this.#activeChatId(), value);
	}

	get preambles(): readonly NamedPreamble[] {
		return this.drafts.view(this.#activeChatId()).preambles ?? [];
	}

	set preambles(value: readonly NamedPreamble[]) {
		this.drafts.setPreambles(this.#activeChatId(), value);
	}

	removePreamble(chatId: string, chip: NamedPreamble): void {
		const items = this.drafts.view(chatId).preambles;
		if (items?.includes(chip)) {
			this.drafts.setPreambles(chatId, items.filter(item => item !== chip));
		}
	}

	get images(): File[] {
		return [...this.drafts.view(this.#activeChatId()).attachments];
	}

	set images(value: File[]) {
		this.drafts.setAttachments(this.#activeChatId(), value);
	}

	get contentRevision(): number {
		return this.drafts.view(this.#activeChatId()).revision;
	}

	appendDraftBlock(
		chatId: string,
		block: string,
		options?: ChatDraftAppendOptions,
	): ChatDraftAppendResult {
		const result = this.drafts.appendBlock(chatId, block, options);
		if (result !== 'appended') return result;
		this.#nextDraftAppendRequestId += 1;
		this.draftAppendRequest = { chatId, requestId: this.#nextDraftAppendRequestId };
		return result;
	}

	saveDraft(chatId: string): void {
		this.drafts.flushChat(chatId);
	}

	queueDraftSave(chatId: string, text: string, delayMs?: number): void {
		this.drafts.queuePersist(chatId, text, delayMs);
	}

	restoreDraft(chatId: string): void {
		this.drafts.load(chatId);
		this.#requestRestore(chatId);
	}

	#requestRestore(chatId: string): void {
		this.#nextDraftRestoreRequestId += 1;
		this.draftRestoreRequest = { chatId, requestId: this.#nextDraftRestoreRequestId };
	}

	draftSnapshot(chatId: string): ChatDraftSnapshot {
		return this.drafts.snapshot(chatId);
	}

	draftRevision(chatId: string): number {
		return this.drafts.view(chatId).revision;
	}

	restoreDraftIfRevision(
		chatId: string,
		expectedRevision: number,
		text: string,
		images: readonly File[],
		preambles = this.drafts.view(chatId).preambles,
	): boolean {
		const restored = this.drafts.restoreIfRevision(chatId, expectedRevision, {
			text,
			attachments: images,
			preambles,
		});
		if (restored && chatId === this.options.activeChatId) this.#requestRestore(chatId);
		return restored;
	}

	isDraftEmpty(chatId: string): boolean {
		const draft = this.drafts.view(chatId);
		return !draft.preambles && draft.text.length === 0 && draft.attachments.length === 0;
	}

	addImages(files: File[], support?: ChatAttachmentSupport): void {
		const images = this.images;
		const seen = new Set(images);
		const newFiles = files.filter((file) => {
			if (seen.has(file) || !isSupportedChatAttachment(file, support)) return false;
			seen.add(file);
			return true;
		});
		if (newFiles.length > 0) this.images = [...images, ...newFiles];
	}

	removeImage(index: number): void {
		this.images = this.images.filter((_, i) => i !== index);
	}

	clearImages(): void {
		this.images = [];
	}

	clearAfterSubmit(chatId: string, withPreambles = false): number {
		const revision = this.drafts.clear(chatId, withPreambles);
		if (chatId === this.options.activeChatId) this.#requestRestore(chatId);
		return revision;
	}
}
