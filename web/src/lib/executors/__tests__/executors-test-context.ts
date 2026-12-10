import { setExecutors } from '$lib/context';
import type { ExecutorSnapshot } from '$shared/executors';
import { ExecutorsStore } from '../executors-store.svelte.js';
import { localExecutor } from './fixtures';

export function setExecutorsTestContext(
	executors: readonly ExecutorSnapshot[] | null = [localExecutor],
): ExecutorsStore {
	const store = new ExecutorsStore(async () => executors ?? []);
	if (executors) store.applySnapshot(executors);
	setExecutors(store);
	return store;
}
