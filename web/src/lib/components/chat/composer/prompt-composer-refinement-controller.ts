import { DraftRefinementController } from '$lib/prompt-editor/draft-refinement-controller.js';
import { PROMPT_REFINEMENT_DRAFT_MAX_LENGTH } from '$shared/prompt-refinement';
import type { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import type { PromptComposerUiState } from './prompt-composer-state.svelte.js';

interface PromptComposerRefinementOptions {
	get executionKey(): string;
	composer: Pick<
		ComposerState,
		'inputText' | 'contentRevision' | 'queueDraftSave' | 'isDragActive'
	>;
	sessions: Pick<ChatSessionsStore, 'selectedChatId'>;
	notifications: Pick<NotificationsStore, 'info' | 'error'>;
	ui: PromptComposerUiState;
	transientLayers: TransientLayerRegistry;
	get textarea(): HTMLTextAreaElement | undefined;
	get visible(): boolean;
	get presented(): boolean;
	get startBlocked(): boolean;
}

export function createPromptComposerRefinementController(options: PromptComposerRefinementOptions) {
	return new DraftRefinementController({
		notifications: options.notifications,
		transientLayers: options.transientLayers,
		layer: 'prompt-refinement',
		target: 'prompt',
		maxLength: PROMPT_REFINEMENT_DRAFT_MAX_LENGTH,

		get startBlocked() {
			return options.startBlocked;
		},
		get text() {
			return options.composer.inputText;
		},
		read() {
			const chatId = options.sessions.selectedChatId;
			if (!chatId || options.startBlocked) return null;
			return {
				chatId,
				executionKey: options.executionKey,
				revision: options.composer.contentRevision,
			};
		},
		onStart() {
			options.ui.closeFileMenu();
			options.ui.closeSlashMenu();
			options.ui.snippetPalette.dismiss();
			options.composer.isDragActive = false;
		},
		isCurrent: (source) => options.executionKey === source.executionKey && !options.startBlocked,
		changed: (source, draft) =>
			options.sessions.selectedChatId !== source.chatId ||
			options.composer.contentRevision !== source.revision ||
			options.composer.inputText !== draft,
		focusBeforeWrite: true,
		write(source, text) {
			options.composer.inputText = text;
			options.composer.queueDraftSave(source.chatId, text);
		},
		focus(source) {
			const chatId = source?.chatId ?? options.sessions.selectedChatId;
			if (!chatId) return null;
			const { ui } = options;
			return {
				expanded:
					ui.composerEditorOpen && ui.composerEditorChatId === chatId && options.presented
						? {
								requestFocus: () => ui.requestComposerEditorFocus(),
								moveCaretToEnd: (caret: number) => ui.moveComposerEditorCaretToEnd(chatId, caret),
							}
						: undefined,
				get textarea() {
					return options.sessions.selectedChatId === chatId && options.visible
						? options.textarea
						: null;
				},
			};
		},
	});
}
