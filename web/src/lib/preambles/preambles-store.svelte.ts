import { RevisionedCatalogStore } from '$lib/stores/revisioned-catalog-store.svelte.js';
import {
	createPreamble,
	getPreambles,
	removePreamble,
	restorePreambles,
	reorderPreambles,
	updatePreamble,
} from '$lib/api/preambles.js';
import {
	PREAMBLE_ERROR_CODES,
	type PreambleDefinitionInput,
	type PreamblesSnapshot,
} from '$shared/preambles';
import * as m from '$lib/paraglide/messages.js';

export interface PreamblesStoreDeps {
	get?: typeof getPreambles;
	create?: typeof createPreamble;
	update?: typeof updatePreamble;
	remove?: typeof removePreamble;
	restore?: typeof restorePreambles;
	reorder?: typeof reorderPreambles;
}

export class PreamblesStore extends RevisionedCatalogStore<PreamblesSnapshot> {
	invalidationVersion = $state(0);
	#moveQueue: Promise<void> = Promise.resolve();

	constructor(private readonly deps: PreamblesStoreDeps = {}) {
		super({
			get: deps.get ?? getPreambles,
			loadFailure: m.preambles_load_failed(),
			codes: PREAMBLE_ERROR_CODES,
		});
	}

	override refreshIfLoaded(): Promise<void> {
		this.invalidationVersion += 1;
		return super.refreshIfLoaded();
	}

	get preambles() {
		const { preambles = [], textErrors, scriptErrors } = this.snapshot ?? {};
		if (!textErrors && !scriptErrors) return preambles;
		return preambles.map((entry) => {
			if (!textErrors?.[entry.id] && !scriptErrors?.[entry.id]) return entry;
			return {
				...entry,
				content: '',
				...(entry.script === undefined ? {} : { script: '' }),
			};
		});
	}

	async create(definition: PreambleDefinitionInput): Promise<PreamblesSnapshot> {
		const current = this.confirmed ?? (await this.ensureLoaded());
		const create = this.deps.create ?? createPreamble;
		return this.change(() => create({ expectedRevision: current.revision, preamble: definition }));
	}

	async update(
		id: string,
		definition: PreambleDefinitionInput,
		expectedRevision: number,
	): Promise<PreamblesSnapshot> {
		if (!this.confirmed) await this.ensureLoaded();
		const update = this.deps.update ?? updatePreamble;
		return this.change(() => update({ expectedRevision, id, preamble: definition }));
	}

	async restore(ids: readonly string[], expectedRevision: number): Promise<PreamblesSnapshot> {
		if (!this.confirmed) await this.ensureLoaded();
		const restore = this.deps.restore ?? restorePreambles;
		return this.change(() => restore({ expectedRevision, ids }));
	}

	async remove(id: string, expectedRevision: number): Promise<PreamblesSnapshot> {
		if (!this.confirmed) await this.ensureLoaded();
		const remove = this.deps.remove ?? removePreamble;
		return this.change(() => remove({ expectedRevision, id }));
	}

	move(id: string, direction: 'up' | 'down'): Promise<void> {
		const run = this.#moveQueue.then(() => this.#runMove(id, direction));
		this.#moveQueue = run.catch(() => undefined);
		return run;
	}

	async #runMove(id: string, direction: 'up' | 'down'): Promise<void> {
		if (!this.confirmed) await this.ensureLoaded();
		const current = this.confirmed;
		if (!current) return;
		const index = current.preambles.findIndex((preamble) => preamble.id === id);
		const target = direction === 'up' ? index - 1 : index + 1;
		if (index < 0 || target < 0 || target >= current.preambles.length) return;
		const preambles = [...current.preambles];
		[preambles[index], preambles[target]] = [preambles[target], preambles[index]];
		this.snapshot = { ...current, preambles };
		try {
			const reorder = this.deps.reorder ?? reorderPreambles;
			const result = await reorder({
				expectedRevision: current.revision,
				orderedPreambleIds: preambles.map((preamble) => preamble.id),
			});
			this.applySnapshot(result.snapshot);
		} catch (error) {
			if (this.confirmed === current) this.snapshot = this.confirmed;
			await this.refreshAfterConflict(error);
			throw error;
		}
	}
}

export function createPreamblesStore(deps?: PreamblesStoreDeps): PreamblesStore {
	return new PreamblesStore(deps);
}
