import { untrack } from 'svelte';
import { CatalogRefresh, runCatalogLoad } from './catalog-refresh.js';
import { ApiError } from '$lib/api/client.js';

export type CatalogStatus = 'idle' | 'loading' | 'ready' | 'error';

interface CatalogConfig<T> {
	get: () => Promise<T>;
	loadFailure: string;
	codes: { revisionConflict: string; notFound: string };
}

export abstract class RevisionedCatalogStore<T extends { revision: number }> {
	status = $state<CatalogStatus>('idle');
	snapshot = $state<T | null>(null);
	error = $state<string | null>(null);
	isRefreshing = $state(false);
	#loadPromise: Promise<T> | null = null;
	protected confirmed: T | null = null;
	readonly #refreshLoop = new CatalogRefresh(() => this.refresh(), () => this.#loadPromise !== null);

	protected constructor(private readonly config: CatalogConfig<T>) {}

	get hasLoaded(): boolean {
		return this.snapshot !== null;
	}

	async ensureLoaded(): Promise<T> {
		return this.snapshot ?? this.refresh();
	}

	async refresh(): Promise<T> {
		if (this.#loadPromise) return this.#loadPromise;
		if (!this.snapshot) this.status = 'loading';
		else this.isRefreshing = true;
		this.error = null;
		const startRevision = this.confirmed?.revision ?? -1;
		const get = this.config.get;
		this.#loadPromise = get()
			.then((next) => this.applySnapshot(next))
			.catch((error) => {
				if ((this.confirmed?.revision ?? -1) === startRevision) {
					this.error = error instanceof Error ? error.message : this.config.loadFailure;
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
		if (!this.snapshot && this.status === 'idle') return Promise.resolve();
		return untrack(() => this.#refreshLoop.request());
	}

	protected async change(run: () => Promise<{ snapshot: T }>): Promise<T> {
		try {
			const { snapshot } = await run();
			this.applySnapshot(snapshot);
			return snapshot;
		} catch (error) {
			await this.refreshAfterConflict(error);
			throw error;
		}
	}

	applySnapshot(next: T): T {
		if (this.confirmed && next.revision < this.confirmed.revision) {
			return this.snapshot ?? this.confirmed;
		}
		this.snapshot = next;
		this.confirmed = next;
		this.status = 'ready';
		this.error = null;
		return next;
	}

	protected async refreshAfterConflict(error: unknown): Promise<void> {
		if (
			error instanceof ApiError &&
			(error.errorCode === this.config.codes.revisionConflict ||
				error.errorCode === this.config.codes.notFound)
		) {
			await this.refreshIfLoaded();
		}
	}
}
