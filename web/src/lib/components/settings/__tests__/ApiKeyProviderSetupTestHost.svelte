<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { untrack } from 'svelte';
	import {
		activeAuthStore,
		setAuthTestContext,
	} from '$lib/components/auth/__tests__/auth-test-context';
	import ApiKeyProviderSetup from '../ApiKeyProviderSetup.svelte';
	import { setModelCatalog, setApiProviders } from '$lib/context';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte';

	import type { ProviderEditorSnapshot } from '$shared/api-providers';

	const noProviders = (): ProviderEditorSnapshot => ({
		providers: [],
		assignments: { revision: 0, assignments: {} },
	});

	let { auth = activeAuthStore(), readProviders = noProviders } = $props();
	setAuthTestContext(untrack(() => auth));
	setExecutorsTestContext();
	const catalog = new ModelCatalogStore();
	setModelCatalog(catalog);
	const providers = new ApiProvidersStore(() => catalog.invalidateAll(), {
		read: async () => readProviders(),
		delete: async () => {},
	});
	setApiProviders(providers);
</script>

<ApiKeyProviderSetup />
