import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';

interface RecoveryDependencies {
	executors: Pick<ExecutorsStore, 'refresh'>;
	modelCatalog: Pick<ModelCatalogStore, 'markAllReconnectStale' | 'recoverActive'>;
	apiProviders: Pick<ApiProvidersStore, 'reconcileOnReconnect'>;
	canRecover: () => boolean;
	activeExecutorIds: () => readonly string[];
}

export class ForegroundRecoveryCoordinator {
	#hiddenAt = 0;
	#reconnectAt = 0;
	#onlineAt = 0;
	#reconnectGeneration = 0;
	#pendingStartedAt = 0;
	#pendingReconnectGeneration = 0;
	#pending: Promise<void> | null = null;

	constructor(private readonly dependencies: RecoveryDependencies) {}

	visibilityChanged(hidden: boolean): void {
		if (hidden) {
			this.#hiddenAt = Date.now();
			this.#pending = null;
		} else void this.recover();
	}

	online(): Promise<void> {
		this.#onlineAt = Date.now();
		return this.recover();
	}

	reconnect(): Promise<void> {
		this.#reconnectGeneration++;
		this.#reconnectAt = Date.now();
		this.dependencies.apiProviders.reconcileOnReconnect();
		this.dependencies.modelCatalog.markAllReconnectStale();
		return this.recover();
	}

	recover(): Promise<void> {
		const { canRecover, executors, modelCatalog, activeExecutorIds } = this.dependencies;
		if (!canRecover()) return Promise.resolve();
		const supersedeStartedBefore = Math.max(this.#hiddenAt, this.#onlineAt, this.#reconnectAt);
		if (this.#pending && supersedeStartedBefore <= this.#pendingStartedAt &&
			this.#pendingReconnectGeneration === this.#reconnectGeneration) return this.#pending;
		this.#pendingStartedAt = Date.now();
		this.#pendingReconnectGeneration = this.#reconnectGeneration;
		const pending = executors.refresh({ supersedeStartedBefore }).then(async () => {
			if (this.#pending !== pending || !canRecover()) return;
			await modelCatalog.recoverActive({
				supersedeStartedBefore,
				activeExecutorIds: activeExecutorIds(),
			});
		}).finally(() => {
			if (this.#pending === pending) this.#pending = null;
		});
		this.#pending = pending;
		return pending;
	}

	dispose(): void {
		this.#pending = null;
	}
}
