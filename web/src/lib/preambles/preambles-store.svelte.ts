import { untrack } from 'svelte';
import { ApiError } from '$lib/api/client.js';
import { CatalogRefresh, runCatalogLoad } from '$lib/stores/catalog-refresh.js';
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

export class PreamblesStore {
	status = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
	snapshot = $state.raw<PreamblesSnapshot | null>(null);
	error = $state<string | null>(null);
	isRefreshing = $state(false);
	invalidationVersion = $state(0);
	#moveQueue: Promise<void> = Promise.resolve();
	#loadPromise: Promise<PreamblesSnapshot> | null = null;
	#confirmed: PreamblesSnapshot | null = null;
	readonly #refreshLoop = new CatalogRefresh(() => this.refresh(), () => this.#loadPromise !== null);

	constructor(private readonly deps: PreamblesStoreDeps = {}) {}

	get textErrors(): Readonly<Record<string, string>> | undefined {
		return this.snapshot?.textErrors;
	}

	get scriptErrors(): Readonly<Record<string, string>> | undefined {
		return this.snapshot?.scriptErrors;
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

	get hasLoaded(): boolean {
		return this.snapshot !== null;
	}

	async ensureLoaded(): Promise<PreamblesSnapshot> {
		return this.snapshot ?? this.refresh();
	}

	async refresh(): Promise<PreamblesSnapshot> {
		if (this.#loadPromise) return this.#loadPromise;
		if (!this.snapshot) this.status = 'loading';
		else this.isRefreshing = true;
		this.error = null;
		const startRevision = this.#confirmed?.revision ?? -1;
		const get = this.deps.get ?? getPreambles;
		this.#loadPromise = get()
			.then((next) => this.applySnapshot(next))
			.catch((error) => {
				if ((this.#confirmed?.revision ?? -1) === startRevision) {
					this.error = error instanceof Error ? error.message : m.preambles_load_failed();
					if (!this.snapshot) this.status = 'error';
				}
				throw error;
			})
			.finally(() => {
				this.isRefreshing = false;
				this.#loadPromise = null;
			});
		return this.#loadPromise;
	}

	loadInBackground(): Promise<void> {
		return runCatalogLoad(() => this.ensureLoaded());
	}

	refreshInBackground(): Promise<void> {
		return runCatalogLoad(() => this.refresh());
	}

	refreshIfLoaded(): Promise<void> {
		this.invalidationVersion += 1;
		if (!this.snapshot && this.status === 'idle') return Promise.resolve();
		return untrack(() => this.#refreshLoop.request());
	}

	async #change(run: () => Promise<{ snapshot: PreamblesSnapshot }>): Promise<PreamblesSnapshot> {
		try {
			const { snapshot } = await run();
			this.applySnapshot(snapshot);
			return snapshot;
		} catch (error) {
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	applySnapshot(next: PreamblesSnapshot): PreamblesSnapshot {
		if (this.#confirmed && next.revision < this.#confirmed.revision) {
			return this.snapshot ?? this.#confirmed;
		}
		this.snapshot = next;
		this.#confirmed = next;
		this.status = 'ready';
		this.error = null;
		return next;
	}

	async #refreshAfterConflict(error: unknown): Promise<void> {
		if (
			error instanceof ApiError &&
			(error.errorCode === PREAMBLE_ERROR_CODES.revisionConflict ||
				error.errorCode === PREAMBLE_ERROR_CODES.notFound)
		) {
			await this.refreshIfLoaded();
		}
	}

	async create(definition: PreambleDefinitionInput): Promise<PreamblesSnapshot> {
		const current = this.#confirmed ?? (await this.ensureLoaded());
		const create = this.deps.create ?? createPreamble;
		return this.#change(() => create({ expectedRevision: current.revision, preamble: definition }));
	}

	async update(
		id: string,
		definition: PreambleDefinitionInput,
	): Promise<PreamblesSnapshot> {
		const current = this.#confirmed ?? (await this.ensureLoaded());
		const update = this.deps.update ?? updatePreamble;
		return this.#change(() =>
			update({ expectedRevision: current.revision, id, preamble: definition }),
		);
	}

	async restore(ids: readonly string[], expectedRevision: number): Promise<PreamblesSnapshot> {
		if (!this.#confirmed) await this.ensureLoaded();
		const restore = this.deps.restore ?? restorePreambles;
		return this.#change(() => restore({ expectedRevision, ids }));
	}

	async remove(id: string, expectedRevision: number): Promise<PreamblesSnapshot> {
		if (!this.#confirmed) await this.ensureLoaded();
		const remove = this.deps.remove ?? removePreamble;
		return this.#change(() => remove({ expectedRevision, id }));
	}

	move(id: string, direction: 'up' | 'down'): Promise<void> {
		const run = this.#moveQueue.then(() => this.#runMove(id, direction));
		this.#moveQueue = run.catch(() => undefined);
		return run;
	}

	async #runMove(id: string, direction: 'up' | 'down'): Promise<void> {
		if (!this.#confirmed) await this.ensureLoaded();
		const current = this.#confirmed;
		if (!current) return;
		const index = current.preambles.findIndex((preamble) => preamble.id === id);
		if (!current.preambles[index]?.enabled) return;
		const step = direction === 'up' ? -1 : 1;
		let target = index + step;
		while (current.preambles[target] && !current.preambles[target].enabled) target += step;
		if (!current.preambles[target]) return;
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
			if (this.#confirmed === current) this.snapshot = this.#confirmed;
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}
}

export function createPreamblesStore(deps?: PreamblesStoreDeps): PreamblesStore {
	return new PreamblesStore(deps);
}
