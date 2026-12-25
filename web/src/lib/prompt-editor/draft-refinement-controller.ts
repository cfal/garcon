import { tick } from 'svelte';
import type { PromptRefinementTarget } from '$shared/prompt-refinement';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { transientLayerAttachment } from '$lib/workspace/transient-layer-action.js';
import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id.js';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { PromptRefinementController } from './prompt-refinement-controller.svelte.js';
import { promptRefinementErrorMessage } from './prompt-refinement-error-message.js';
import type { PromptEditorDialogState } from './prompt-editor-dialog-state.svelte.js';

interface DraftAdapter<Source> {
	notifications: Pick<NotificationsStore, 'info' | 'error'>;
	transientLayers: TransientLayerRegistry;
	layer: string;
	target: PromptRefinementTarget;
	maxLength: number;
	get startBlocked(): boolean;
	get text(): string;
	read(): Source | null;
	onStart?(): void;
	isCurrent(source: Source): boolean;
	isActive?(): boolean;
	changed(source: Source, draft: string): boolean;
	write(source: Source, text: string): void;
	focus(source?: Source): {
		expanded?: Pick<PromptEditorDialogState, 'requestFocus' | 'moveCaretToEnd'>;
		get textarea(): HTMLTextAreaElement | null | undefined;
	} | null;
	focusBeforeWrite?: boolean;
}

export class DraftRefinementController<Source> {
	readonly layerAttachment;
	readonly #request = new PromptRefinementController();
	#destroyed = false;

	constructor(private readonly adapter: DraftAdapter<Source>) {
		this.layerAttachment = transientLayerAttachment({
			registry: adapter.transientLayers,
			id: allocateTransientLayerId(adapter.layer),
			kind: 'prompt-transform',
			modality: 'nonmodal',
			onEscape: () => {
				this.cancel();
				return true;
			},
			restoreFocus: () => void this.#focus(),
		});
	}

	get pending() {
		return this.#request.pending;
	}

	get canStart() {
		const { text, startBlocked, maxLength } = this.adapter;
		return (
			this.#active &&
			!startBlocked &&
			!this.pending &&
			text.trim().length > 0 &&
			text.length <= maxLength
		);
	}

	handleAction(): void {
		if (this.pending) this.cancel();
		else if (this.canStart) void this.#run();
	}

	cancel(): void {
		if (!this.pending) return;
		this.abort();
		void this.#focus();
	}

	abort(): void {
		this.#request.cancel();
	}

	destroy(): void {
		this.#destroyed = true;
		this.abort();
	}

	async #run(): Promise<void> {
		const adapter = this.adapter;
		const draft = adapter.text;
		const source = adapter.read();
		if (source === null) return;
		adapter.onStart?.();
		try {
			const result = await this.#request.run({ draft, target: adapter.target });
			if (result.kind !== 'refined' || !this.#active || !adapter.isCurrent(source)) return;
			const text = result.response.refinedPrompt;
			if (adapter.changed(source, draft)) {
				adapter.notifications.info(m.prompt_refinement_draft_changed());
			} else if (text === draft) {
				adapter.notifications.info(m.prompt_refinement_unchanged());
			} else {
				const focus = adapter.focusBeforeWrite ? this.#focus(source, text.length) : undefined;
				adapter.write(source, text);
				adapter.notifications.info(m.prompt_refinement_refined());
				await (focus ?? this.#focus(source, text.length));
				return;
			}
			await this.#focus(source);
		} catch (error) {
			if (!this.#active) return;
			adapter.notifications.error(promptRefinementErrorMessage(error));
			await this.#focus(source);
		}
	}

	get #active() {
		return !this.#destroyed && (this.adapter.isActive?.() ?? true);
	}

	async #focus(source?: Source, caret?: number): Promise<void> {
		if (!this.#active) return;
		const target = this.adapter.focus(source);
		if (!target) return;
		if (target.expanded) {
			if (caret === undefined) target.expanded.requestFocus();
			else target.expanded.moveCaretToEnd(caret);
			await tick();
			return;
		}
		await tick();
		if (!this.#active) return;
		const textarea = target.textarea;
		if (!textarea) return;
		if (caret !== undefined) textarea.setSelectionRange(caret, caret);
		textarea.focus({ preventScroll: true });
	}
}
