import { stableJsonStringify } from '$shared/json';
import type { WorkflowPreviewResponse } from '$shared/workflow-types';
import { isAbortError } from '$lib/utils/is-abort-error.js';
import { previewApproved } from '../launch/workflow-preview-approval.js';

type WorkflowTriggerPreview = { configDigest: string; preview: WorkflowPreviewResponse };

export class WorkflowTriggerPreviewState<Config, Preview extends WorkflowTriggerPreview> {
	#current = $state.raw<{ key: string; response: Preview } | null>(null);
	#confirmed = $state(false);
	#request: AbortController | null = null;
	loading = $state(false);
	error = $state<string | null>(null);

	constructor(private readonly request: (config: Config, signal: AbortSignal) => Promise<Preview>) {}

	get result(): Preview | null {
		return this.#current?.response ?? null;
	}

	get confirmed(): boolean {
		return this.#confirmed;
	}

	confirm(value: boolean): void {
		this.#confirmed = value;
	}

	approval(config: Config | null): Preview | null {
		return this.#confirmed ? this.eligiblePreview(config) : null;
	}

	eligiblePreview(config: Config | null): Preview | null {
		const current = this.#current;
		if (!current || config === null || this.loading || !current.response.configDigest.trim() ||
			current.key !== stableJsonStringify(config) || current.response.preview.requiresBypassConfirmation || !previewApproved(current.response.preview)) return null;
		return current.response;
	}

	async preview(config: Config): Promise<void> {
		this.invalidate();
		const key = stableJsonStringify(config);
		const controller = new AbortController();
		this.#request = controller;
		this.loading = true;
		try {
			const response = await this.request(config, controller.signal);
			if (!controller.signal.aborted) this.#current = { key, response };
		} catch (error) {
			if (!controller.signal.aborted && !isAbortError(error)) this.error = error instanceof Error ? error.message : String(error);
		} finally {
			if (this.#request === controller) {
				this.#request = null;
				this.loading = false;
			}
		}
	}

	invalidate(): void {
		this.#request?.abort();
		this.#request = null;
		this.#current = null;
		this.#confirmed = false;
		this.loading = false;
		this.error = null;
	}
}
