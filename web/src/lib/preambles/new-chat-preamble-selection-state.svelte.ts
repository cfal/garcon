import {
	preambleSelectionPreview,
	type PreambleSelectionPreviewResponse,
} from '$lib/api/chat-preambles.js';
import type { PathValidationStatus } from '$lib/chat/new-chat/new-chat-submit.js';
import { normalizeTags } from '$lib/utils/tags.js';
import { effectiveExecutorId } from '$shared/executors';
import type { AgentId } from '$shared/agents';
import type {
	PreambleId,
	PreambleSelectionChoice,
	PreambleSelectionProjection,
} from '$shared/preambles';

interface NewChatPreambleSelectionStateOptions {
	readonly executorId?: string;
	readonly nonblankPath: string;
	readonly validationStatus: PathValidationStatus;
	readonly agentId: AgentId;
	readonly chatTags: readonly string[];
}

function copyPreambleSelectionChoice(choice: PreambleSelectionChoice): PreambleSelectionChoice {
	if (choice.mode === 'defaults') return { mode: 'defaults' };
	return {
		mode: 'explicit',
		orderedPreambleIds: [...choice.orderedPreambleIds],
	};
}

export class NewChatPreambleSelectionState {
	choice = $state<PreambleSelectionChoice>({ mode: 'defaults' });
	preview = $state<PreambleSelectionProjection | null>(null);
	previewError = $state<string>();
	previewLoading = $state(false);

	get summaryLoading(): boolean {
		const { nonblankPath, validationStatus } = this.options;
		return !!nonblankPath && (validationStatus === 'idle' || validationStatus === 'checking' || this.previewLoading);
	}

	canonicalProjectPath = $state('');

	#previewVersion = 0;
	#previewSourceContext = '';

	constructor(private readonly options: NewChatPreambleSelectionStateOptions) {}

	get projectPath(): string {
		return this.canonicalProjectPath || this.options.nonblankPath;
	}

	get executorId(): string {
		return effectiveExecutorId(this.options.executorId);
	}

	get configurable(): boolean {
		return this.choice.mode === 'explicit' || this.preview !== null;
	}

	get canLoadAutomaticPreview(): boolean {
		return this.options.nonblankPath.length > 0 && this.options.validationStatus === 'valid';
	}

	get creationFields(): { orderedPreambleIds?: PreambleId[] } {
		if (this.choice.mode === 'explicit') {
			return { orderedPreambleIds: [...this.choice.orderedPreambleIds] };
		}
		return {};
	}

	get choiceSnapshot(): PreambleSelectionChoice {
		return copyPreambleSelectionChoice(this.choice);
	}

	restoreChoice(choice: PreambleSelectionChoice): void {
		this.choice = copyPreambleSelectionChoice(choice);
		this.invalidatePreview();
	}

	setExplicit(orderedPreambleIds: readonly PreambleId[]): void {
		this.choice = { mode: 'explicit', orderedPreambleIds: [...orderedPreambleIds] };
		this.invalidatePreview();
		void this.refreshPreview();
	}

	resetToDefaults(): void {
		this.choice = { mode: 'defaults' };
		this.invalidatePreview();
		void this.refreshPreview();
	}

	pathValidationStarted(): void {
		const context = this.#previewContext();
		this.#previewVersion += 1;
		this.previewLoading = false;
		if (
			this.options.validationStatus === 'invalid' || this.options.validationStatus === 'error' ||
			(this.#previewSourceContext !== '' && context.key !== this.#previewSourceContext)
		) {
			this.#clearPreview();
		}
	}

	automaticFiltersChanged(): void {
		if (this.choice.mode === 'explicit') return;
		this.#refreshForCurrentContext();
	}

	catalogChanged(): void {
		this.#refreshForCurrentContext();
	}

	invalidatePreview(): void {
		this.#previewVersion += 1;
		this.#clearPreview();
	}

	async refreshPreview(): Promise<void> {
		this.previewError = undefined;
		const context = this.#previewContext();
		const projectPath = context.projectPath;
		if (!projectPath || this.options.validationStatus === 'invalid' || this.options.validationStatus === 'error') {
			this.invalidatePreview();
			return;
		}

		const version = ++this.#previewVersion;
		this.previewLoading = true;

		try {
			const preview = await preambleSelectionPreview({
				executorId: this.options.executorId,
				projectPath,
				agentId: context.agentId,
				tags: context.tags,
				...this.creationFields,
			});
			if (!this.#isCurrentPreview(version, context.key)) return;
			this.preview = preview.projection;
			this.canonicalProjectPath = preview.canonicalProjectPath;
			this.#previewSourceContext = context.key;
		} catch (error) {
			if (!this.#isCurrentPreview(version, context.key)) return;
			this.#clearPreview();
			this.previewError = error instanceof Error ? error.message : String(error);
		} finally {
			if (version === this.#previewVersion) this.previewLoading = false;
		}
	}

	async loadAutomaticPreview(): Promise<PreambleSelectionPreviewResponse> {
		const context = this.#previewContext();
		if (!this.canLoadAutomaticPreview) {
			throw new Error('Preamble defaults are unavailable for the current project path');
		}
		return preambleSelectionPreview({
			executorId: this.options.executorId,
			projectPath: context.projectPath,
			agentId: context.agentId,
			tags: context.tags,
		});
	}

	reset(): void {
		this.choice = { mode: 'defaults' };
		this.#refreshForCurrentContext();
	}

	#clearPreview(): void {
		this.preview = null;
		this.previewLoading = false;
		this.canonicalProjectPath = '';
		this.#previewSourceContext = '';
	}

	#refreshForCurrentContext(): void {
		this.invalidatePreview();
		if (this.options.validationStatus === 'valid') void this.refreshPreview();
	}

	#previewContext(): {
		readonly projectPath: string;
		readonly agentId: AgentId;
		readonly tags: readonly string[];
		readonly key: string;
	} {
		const projectPath = this.options.nonblankPath;
		const agentId = this.options.agentId;
		const tags = normalizeTags(this.options.chatTags);
		let key = `${projectPath}\u0000explicit`;
		if (this.choice.mode === 'defaults') {
			key = `${projectPath}\u0000${agentId}\u0000${tags.join('\u0000')}`;
		}
		return {
			projectPath,
			agentId,
			tags,
			key: `${this.executorId}\u0000${key}`,
		};
	}

	#isCurrentPreview(version: number, contextKey: string): boolean {
		return version === this.#previewVersion && contextKey === this.#previewContext().key;
	}
}
