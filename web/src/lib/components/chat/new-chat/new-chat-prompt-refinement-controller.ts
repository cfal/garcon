import { DraftRefinementController } from '$lib/prompt-editor/draft-refinement-controller.js';
import { PROMPT_REFINEMENT_DRAFT_MAX_LENGTH } from '$shared/prompt-refinement';
import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import type { NewChatComposerEditorState } from './new-chat-composer-editor-state.svelte.js';

interface NewChatPromptRefinementOptions {
	form: Pick<NewChatFormState, 'firstMessage' | 'contentRevision' | 'agentId' | 'executorId'>;
	notifications: Pick<NotificationsStore, 'info' | 'error'>;
	transientLayers: TransientLayerRegistry;
	editor: NewChatComposerEditorState;
	get textarea(): HTMLTextAreaElement | undefined;
	get startBlocked(): boolean;
	closePromptSurfaces(): void;
}

export function createNewChatPromptRefinementController(options: NewChatPromptRefinementOptions) {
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
			return options.form.firstMessage;
		},
		read() {
			const revision = options.form.contentRevision;
			options.closePromptSurfaces();
			const { agentId, executorId } = options.form;
			return { revision, agentId, executorId };
		},
		isCurrent: () => !options.startBlocked,
		changed: (source, draft) =>
			options.form.agentId !== source.agentId ||
			options.form.executorId !== source.executorId ||
			options.form.contentRevision !== source.revision ||
			options.form.firstMessage !== draft,
		write(_, text) {
			options.form.firstMessage = text;
		},
		focus: () => ({
			expanded: options.editor.open ? options.editor : undefined,
			get textarea() {
				return options.textarea;
			},
		}),
	});
}
