import { expandPreamble } from '$lib/api/preamble-expansion.js';
import { ApiError } from '$lib/api/client.js';
import type { ExpandPreambleRequest, ExpandPreambleResponse } from '$shared/preambles';

export function snippetErrorDetail(error: unknown): string {
	if (error instanceof ApiError) return error.details || error.message;
	return error instanceof Error ? error.message : String(error);
}

export type SnippetExpansionResult =
	{ kind: 'expanded'; response: ExpandPreambleResponse } | { kind: 'cancelled' };

export interface SnippetExpansionControllerDeps {
	expand?: typeof expandPreamble;
}

export class SnippetExpansionController {
	pending = $state(false);
	pendingId = $state<string | null>(null);
	#generation = 0;
	#abortController: AbortController | null = null;

	constructor(private readonly deps: SnippetExpansionControllerDeps = {}) {}

	beginLookup(): () => boolean {
		const generation = ++this.#generation;
		this.pending = true;
		return () => generation === this.#generation;
	}

	async run(request: ExpandPreambleRequest): Promise<SnippetExpansionResult> {
		if (this.pending) return { kind: 'cancelled' };
		const generation = ++this.#generation;
		const controller = new AbortController();
		this.#abortController = controller;
		this.pending = true;
		this.pendingId = request.id;
		try {
			const expand = this.deps.expand ?? expandPreamble;
			const response = await expand(request, { signal: controller.signal });
			if (controller.signal.aborted || generation !== this.#generation) {
				return { kind: 'cancelled' };
			}
			return { kind: 'expanded', response };
		} catch (error) {
			if (controller.signal.aborted || generation !== this.#generation) {
				return { kind: 'cancelled' };
			}
			throw error;
		} finally {
			if (generation === this.#generation) {
				this.pending = false;
				this.pendingId = null;
				this.#abortController = null;
			}
		}
	}

	cancel(): void {
		this.#generation += 1;
		this.#abortController?.abort();
		this.#abortController = null;
		this.pending = false;
		this.pendingId = null;
	}
}
