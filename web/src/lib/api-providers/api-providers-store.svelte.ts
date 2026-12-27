import {
	deleteApiProvider,
	getApiProviderManagement,
} from '$lib/api/api-providers.js';
import { isControllerRefusal } from '$lib/api/client.js';
import type { ProviderEditorSnapshot } from '$shared/api-providers';
import { SvelteSet } from 'svelte/reactivity';

export class ApiProvidersStore {
	snapshot = $state.raw<ProviderEditorSnapshot | null>(null);
	error = $state<string | null>(null);
	loading = $state(false);
	mutating = $state(false);
	invalidation = $state(0);
	#outcomeUnknown = $state(false);
	#pending = new SvelteSet<Promise<unknown>>();
	#consumers = 0;
	#request: Promise<void> | null = null;

	constructor(
		private readonly invalidateCatalogs: () => void,
		private readonly api = {
			read: getApiProviderManagement,
			delete: deleteApiProvider,
		},
	) {}

	get changesPaused(): boolean {
		return this.mutating || this.#outcomeUnknown || this.#pending.size > 0;
	}

	trackSave<T>(save: () => Promise<T>): Promise<T> {
		const pending = save().finally(() => this.#pending.delete(pending));
		this.#pending.add(pending);
		return pending;
	}

	async settle(): Promise<void> {
		let version: number;
		do {
			while (this.#pending.size > 0) await Promise.allSettled(this.#pending);
			version = this.invalidation;
			await this.refresh();
		} while (this.#pending.size > 0 || version !== this.invalidation);
	}

	reportUnknownOutcome(): void {
		this.#outcomeUnknown = true;
		this.invalidate();
	}

	get providers() {
		return this.snapshot?.providers ?? [];
	}

	isAssigned(executorId: string, providerId: string): boolean {
		return this.snapshot?.assignments.assignments[executorId]?.includes(providerId) === true;
	}

	executorIdsFor(providerId: string): string[] {
		return Object.entries(this.snapshot?.assignments.assignments ?? {})
			.filter(([, providerIds]) => providerIds.includes(providerId))
			.map(([executorId]) => executorId);
	}

	findEndpoint(endpointId: string) {
		for (const apiProvider of this.providers) {
			const endpoint = apiProvider.endpoints.find((entry) => entry.id === endpointId);
			if (endpoint) return { apiProvider, endpoint };
		}
		return null;
	}

	retain(): () => void {
		this.#consumers++;
		void this.refresh();
		return () => {
			this.#consumers--;
		};
	}

	invalidate(): void {
		this.invalidation++;
		this.#request = null;
		this.invalidateCatalogs();
		if (this.#consumers) void this.refresh();
	}

	refresh(): Promise<void> {
		if (this.#request) return this.#request;
		const version = this.invalidation;
		this.loading = true;
		this.#request = this.api
			.read()
			.then((snapshot) => {
				if (version !== this.invalidation) return;
				this.snapshot = snapshot;
				this.#outcomeUnknown = false;
				this.error = null;
			})
			.catch((error: unknown) => {
				if (version === this.invalidation)
					this.error = error instanceof Error ? error.message : String(error);
			})
			.finally(() => {
				if (version === this.invalidation) {
					this.loading = false;
					this.#request = null;
				}
			});
		return this.#request;
	}

	async deleteProfile(providerId: string, revision: number): Promise<void> {
		if (this.changesPaused) return;
		await this.trackSave(() => this.#mutate(() => this.api.delete(providerId, revision)));
	}

	async #mutate(operation: () => Promise<unknown>): Promise<void> {
		this.mutating = true;
		this.error = null;
		try {
			await operation();
		} catch (error) {
			this.error = error instanceof Error ? error.message : String(error);
			if (!isControllerRefusal(error, ['API_PROVIDER_STORAGE_UNAVAILABLE'])) this.#outcomeUnknown = true;
		} finally {
			const error = this.error;
			this.invalidate();
			await this.refresh();
			this.error ??= error;
			this.mutating = false;
		}
	}
}
