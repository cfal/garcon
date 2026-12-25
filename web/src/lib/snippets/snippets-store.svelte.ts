import { RevisionedCatalogStore, type CatalogStatus } from '$lib/stores/revisioned-catalog-store.svelte.js';
import { createSnippet, getSnippets, removeSnippet, updateSnippet } from '$lib/api/snippets.js';
import {
	SNIPPET_ERROR_CODES,
	type SnippetDefinitionInput,
	type SnippetsSnapshot,
} from '$shared/snippets';

export type SnippetsStatus = CatalogStatus;

export interface SnippetsStoreDeps {
	get?: typeof getSnippets;
	create?: typeof createSnippet;
	update?: typeof updateSnippet;
	remove?: typeof removeSnippet;
}

export class SnippetsStore extends RevisionedCatalogStore<SnippetsSnapshot> {
	constructor(private readonly deps: SnippetsStoreDeps = {}) {
		super({
			get: deps.get ?? getSnippets,
			loadFailure: 'Failed to load snippets',
			codes: SNIPPET_ERROR_CODES,
		});
	}

	get snippets() {
		return this.snapshot?.snippets ?? [];
	}

	async create(definition: SnippetDefinitionInput): Promise<SnippetsSnapshot> {
		const current = await this.ensureLoaded();
		const create = this.deps.create ?? createSnippet;
		return this.change(() => create({ expectedRevision: current.revision, snippet: definition }));
	}

	async update(
		id: string,
		definition: SnippetDefinitionInput,
		expectedRevision: number,
	): Promise<SnippetsSnapshot> {
		await this.ensureLoaded();
		const update = this.deps.update ?? updateSnippet;
		return this.change(() => update({ expectedRevision, id, snippet: definition }));
	}

	async remove(id: string, expectedRevision: number): Promise<SnippetsSnapshot> {
		await this.ensureLoaded();
		const remove = this.deps.remove ?? removeSnippet;
		return this.change(() => remove({ expectedRevision, id }));
	}
}

export function createSnippetsStore(deps?: SnippetsStoreDeps): SnippetsStore {
	return new SnippetsStore(deps);
}
