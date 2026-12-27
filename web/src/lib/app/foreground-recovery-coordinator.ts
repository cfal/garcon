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
	#pending: Promise<void> | null = null;

	constructor(private readonly dependencies: RecoveryDependencies) {}

	visibilityChanged(hidden: boolean): void {
		if (hidden) {
			this.#hiddenAt = Date.now();
			this.#pending = null;
		} else void this.recover();
	}

	reconnect(): void {
		this.#reconnectAt = Date.now();
		this.dependencies.apiProviders.reconcileOnReconnect();
		this.dependencies.modelCatalog.markAllReconnectStale();
		void this.recover();
	}

	recover(): Promise<void> {
		const { canRecover, executors, modelCatalog, activeExecutorIds } = this.dependencies;
		if (!canRecover()) return Promise.resolve();
		if (this.#pending) return this.#pending;
		const supersedeStartedBefore = Math.max(this.#hiddenAt, this.#reconnectAt) || Date.now();
		this.#hiddenAt = this.#reconnectAt = 0;
		const pending = executors.refresh({ supersedeStartedBefore }).then(async () => {
			if (this.#pending !== pending || !canRecover()) return;
			await modelCatalog.recoverActive({
				supersedeStartedBefore: Math.max(supersedeStartedBefore, this.#reconnectAt),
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
