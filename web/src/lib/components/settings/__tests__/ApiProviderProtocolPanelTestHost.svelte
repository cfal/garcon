<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { setAuthTestContext } from '$lib/components/auth/__tests__/auth-test-context';
	import ApiProviderProtocolPanel from '../ApiProviderProtocolPanel.svelte';
	import { setModelCatalog, setApiProviders } from '$lib/context';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte';
	import { untrack } from 'svelte';
	import type { ApiProtocol, ApiProviderCatalogEntry } from '$shared/api-providers';
	import type { ExecutorSnapshot } from '$shared/executors';

	let {
		protocol,
		title,
		description,
		addLabel,
		apiProviderCatalog = [],
		executors,
		assignments,
		onDelete,
	}: {
		protocol: ApiProtocol;
		title: string;
		description: string;
		addLabel: string;
		apiProviderCatalog?: ApiProviderCatalogEntry[];
		executors?: readonly ExecutorSnapshot[];
		assignments?: Record<string, string[]>;
		onDelete?: (id: string, revision: number) => void;
	} = $props();
	setAuthTestContext();
	setExecutorsTestContext(untrack(() => executors));

	const catalog = new ModelCatalogStore();
	setModelCatalog(catalog);
	const snapshot = () => ({
		providers: apiProviderCatalog.map(profile => ({ proxy: { mode: 'inherit' as const }, ...profile })),
		assignments: {
			revision: 0,
			assignments: assignments ?? { local: apiProviderCatalog.map((profile) => profile.id) },
		},
	});
	const providers = new ApiProvidersStore(() => catalog.invalidateAll(), {
		read: async () => snapshot(),
		delete: async (id, revision) => {
			onDelete?.(id, revision);
		},
	});
	$effect.pre(() => {
		providers.snapshot = snapshot();
	});
	providers.snapshot = untrack(snapshot);
	setApiProviders(providers);
</script>

<ApiProviderProtocolPanel {protocol} {title} {description} {addLabel} />
