import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';

interface RecoveryDependencies {
	executors: Pick<ExecutorsStore, 'refresh'>;
	modelCatalog: Pick<ModelCatalogStore, 'markAllReconnectStale' | 'recoverActive'>;
	apiProviders: Pick<ApiProvidersStore, 'reconcileOnReconnect'>;
	canRecover: () => boolean;
	activeExecutorIds: () => readonly (string | null | undefined)[];
}

export class ForegroundRecoveryCoordinator {
	#supersedeStartedBefore = 0;
	#pending: Promise<void> | null = null;
	#connectionObserved = false;
	#transcriptRecovery: (() => Promise<void>) | null = null;

	constructor(private readonly dependencies: RecoveryDependencies) {}

	registerTranscriptRecovery(recover: () => Promise<void>): () => void {
		this.#transcriptRecovery = recover;
		return () => {
			if (this.#transcriptRecovery === recover) this.#transcriptRecovery = null;
		};
	}

	connect(): Promise<void> {
		if (this.#connectionObserved) return this.reconnect();
		this.#connectionObserved = true;
		return this.#recoverRequests();
	}

	#supersede(): void {
		this.#supersedeStartedBefore = Math.max(this.#supersedeStartedBefore, Date.now());
		this.#pending = null;
	}

	visibilityChanged(hidden: boolean): void {
		if (hidden) this.#supersede();
		else void this.recover();
	}

	online(): Promise<void> {
		this.#supersede();
		return this.#recoverRequests();
	}

	pageshow(): Promise<void> {
		this.#supersede();
		return this.recover();
	}

	reconnect(): Promise<void> {
		this.#connectionObserved = true;
		this.#supersede();
		this.dependencies.apiProviders.reconcileOnReconnect();
		this.dependencies.modelCatalog.markAllReconnectStale();
		return this.#recoverRequests();
	}

	recover(): Promise<void> {
		if (this.dependencies.canRecover()) void this.#transcriptRecovery?.().catch(() => {});
		return this.#recoverRequests();
	}

	#recoverRequests(): Promise<void> {
		const { canRecover, executors, modelCatalog, activeExecutorIds } = this.dependencies;
		if (!canRecover()) return Promise.resolve();
		if (this.#pending) return this.#pending;
		const supersedeStartedBefore = this.#supersedeStartedBefore;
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
		this.#transcriptRecovery = null;
	}
}
