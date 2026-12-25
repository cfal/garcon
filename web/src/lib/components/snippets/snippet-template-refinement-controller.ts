import { DraftRefinementController } from '$lib/prompt-editor/draft-refinement-controller.js';
import { SNIPPET_TEMPLATE_MAX_LENGTH } from '$shared/snippets';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import type { PromptEditorDialogState } from '$lib/prompt-editor/prompt-editor-dialog-state.svelte.js';
import type { SnippetFormState } from './snippet-form-state.svelte.js';

interface SnippetTemplateRefinementOptions {
	form: SnippetFormState;
	editor: PromptEditorDialogState;
	notifications: Pick<NotificationsStore, 'info' | 'error'>;
	transientLayers: TransientLayerRegistry;
	get textarea(): HTMLTextAreaElement | null;
	get startBlocked(): boolean;
	isCurrentForm(): boolean;
}

export function createSnippetTemplateRefinementController(
	options: SnippetTemplateRefinementOptions,
) {
	return new DraftRefinementController({
		notifications: options.notifications,
		transientLayers: options.transientLayers,
		layer: 'snippet-template-refinement',
		target: 'snippet-template',
		maxLength: SNIPPET_TEMPLATE_MAX_LENGTH,

		get startBlocked() {
			return options.startBlocked;
		},
		get text() {
			return options.form.template;
		},
		read: () => options.form.templateRevision,
		isActive: () => options.isCurrentForm(),
		isCurrent: () => true,
		changed: (revision, draft) =>
			options.form.templateRevision !== revision || options.form.template !== draft,
		write(_, text) {
			options.form.template = text;
		},
		focus: () => ({
			expanded: options.editor.open ? options.editor : undefined,
			get textarea() {
				return options.textarea;
			},
		}),
	});
}
