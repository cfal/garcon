import { DraftRefinementController } from '$lib/prompt-editor/draft-refinement-controller.js';
import { PROMPT_REFINEMENT_DRAFT_MAX_LENGTH } from '$shared/prompt-refinement';
import type { QueuedInputEditorState } from '$lib/chat/conversation/queued-input-editor-state.svelte.js';
import type { PromptEditorDialogState } from '$lib/prompt-editor/prompt-editor-dialog-state.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';

interface QueuedInputRefinementOptions {
	get chatId(): string;
	get executionKey(): string;
	editor: QueuedInputEditorState;
	expandedEditor: PromptEditorDialogState;
	notifications: Pick<NotificationsStore, 'info' | 'error'>;
	transientLayers: TransientLayerRegistry;
	get textarea(): HTMLTextAreaElement | null;
	get startBlocked(): boolean;
}

export function createQueuedInputRefinementController(options: QueuedInputRefinementOptions) {
	return new DraftRefinementController({
		notifications: options.notifications,
		transientLayers: options.transientLayers,
		layer: 'queued-input-refinement',
		target: 'prompt',
		maxLength: PROMPT_REFINEMENT_DRAFT_MAX_LENGTH,

		get startBlocked() {
			const { editor } = options;
			return (
				options.startBlocked ||
				editor.phase === 'closed' ||
				editor.phase === 'steering' ||
				editor.mutationBlocked ||
				editor.mutation !== 'idle' ||
				editor.queueDraftOutcomeUnknown
			);
		},
		get text() {
			return options.editor.draft;
		},
		read() {
			const { editor } = options;
			const { entryId, sessionRevision } = editor;
			if (!entryId) return null;
			return {
				editor,
				entryId,
				sessionRevision,
				executionKey: options.executionKey,
				chatId: options.chatId,
			};
		},
		isCurrent: (source) => !options.startBlocked && options.executionKey === source.executionKey,
		changed: (source, draft) =>
			options.chatId !== source.chatId ||
			!source.editor.matchesSession(source.entryId, source.sessionRevision) ||
			source.editor.draft !== draft,
		write(source, text) {
			source.editor.draft = text;
		},
		focus: () => ({
			expanded: options.expandedEditor.open ? options.expandedEditor : undefined,
			get textarea() {
				return options.textarea;
			},
		}),
	});
}
