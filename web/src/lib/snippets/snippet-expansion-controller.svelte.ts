import { expandSnippet } from '$lib/api/snippets.js';
import { ApiError } from '$lib/api/client.js';
import type { ExpandSnippetRequest, ExpandSnippetResponse } from '$shared/snippets';

export function snippetErrorDetail(error: unknown): string {
	if (error instanceof ApiError) return error.details || error.message;
	return error instanceof Error ? error.message : String(error);
}

export type SnippetExpansionResult =
	| { kind: 'expanded'; response: ExpandSnippetResponse }
	| { kind: 'cancelled' };

export interface SnippetExpansionControllerDeps {
	expand?: typeof expandSnippet;
}

export class SnippetExpansionController {
	pending = $state(false);
	pendingShortName = $state<string | null>(null);
	#generation = 0;
	#abortController: AbortController | null = null;

	constructor(private readonly deps: SnippetExpansionControllerDeps = {}) {}

	beginLookup(): () => boolean {
		const generation = ++this.#generation;
		this.pending = true;
		return () => generation === this.#generation;
	}

	async run(request: ExpandSnippetRequest): Promise<SnippetExpansionResult> {
		if (this.pending) return { kind: 'cancelled' };
		const generation = ++this.#generation;
		const controller = new AbortController();
		this.#abortController = controller;
		this.pending = true;
		this.pendingShortName = request.shortName;
		try {
			const expand = this.deps.expand ?? expandSnippet;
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
				this.pendingShortName = null;
				this.#abortController = null;
			}
		}
	}

	cancel(): void {
		this.#generation += 1;
		this.#abortController?.abort();
		this.#abortController = null;
		this.pending = false;
		this.pendingShortName = null;
	}
}
