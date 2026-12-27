import { formatRequestErrorMessage } from '$lib/api/request-error-message.js';
import {
	deleteApiProvider,
	getApiProviderManagement,
} from '$lib/api/api-providers.js';
import type { ProviderEditorSnapshot } from '$shared/api-providers';

export class ApiProvidersStore {
	snapshot = $state.raw<ProviderEditorSnapshot | null>(null);
	error = $state<string | null>(null);
	loading = $state(false);
	mutating = $state(false);
	invalidation = $state(0);
	#consumers = 0;
	#controller: AbortController | null = null;
	#requestStartedAt = 0;
	#request: Promise<void> | null = null;

	constructor(
		private readonly invalidateCatalogs: () => void,
		private readonly api = {
			read: getApiProviderManagement,
			delete: deleteApiProvider,
		},
	) {}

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
		this.invalidateCatalogs();
		this.reconcileOnReconnect();
	}

	reconcileOnReconnect(options: { supersedeStartedBefore?: number } = {}): void {
		this.invalidation++;
		if (options.supersedeStartedBefore === undefined || this.#requestStartedAt < options.supersedeStartedBefore) {
			this.#controller?.abort();
			this.#controller = null;
			this.#request = null;
			this.loading = false;
		}
		if (this.#consumers) void this.refresh();
	}

	refresh(): Promise<void> {
		if (this.#request) return this.#request;
		this.#requestStartedAt = Date.now();
		this.#controller = new AbortController();
		const { signal } = this.#controller;
		this.loading = true;
		const request = this.api
			.read({ signal })
			.then((snapshot) => {
				if (signal.aborted) return;
				this.snapshot = snapshot;
				this.error = null;
			})
			.catch((error: unknown) => {
				if (!signal.aborted)
					this.error = formatRequestErrorMessage(error);
			})
			.finally(() => {
				if (this.#request === request) {
					this.#controller = null;
					this.loading = false;
					this.#request = null;
				}
			});
		this.#request = request;
		return request;
	}

	async deleteProfile(providerId: string): Promise<void> {
		await this.#mutate(() => this.api.delete(providerId));
	}

	async #mutate(operation: () => Promise<unknown>): Promise<void> {
		if (this.mutating) return;
		this.mutating = true;
		this.error = null;
		try {
			await operation();
		} catch (error) {
			this.error = formatRequestErrorMessage(error);
		} finally {
			const error = this.error;
			this.invalidate();
			await this.refresh();
			this.error ??= error;
			this.mutating = false;
		}
	}
}
