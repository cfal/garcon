<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import {
		setAppShell,
		setChatSessions,
		setLocalSettings,
		setModelCatalog,
		setPreambles,
		setRemoteSettings,
	} from '$lib/context';
	import { createAppShellStore, type AppShellStore } from '$lib/stores/app-shell.svelte';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { PreamblesStore } from '$lib/preambles/preambles-store.svelte';
	import type { ScheduledPromptFormState } from '../scheduled-prompt-form-state.svelte';
	import ScheduledNewChatComposer from '../ScheduledNewChatComposer.svelte';

	let {
		startup,
		executionPolicy = 'conversation',
		modelCatalog,
		selectableAgentIds,
		isMobile,
		onAppShell,
	}: {
		startup: NewChatFormState;
		executionPolicy?: ScheduledPromptFormState['executionPolicy'];
		modelCatalog: ModelCatalogStore;
		selectableAgentIds: readonly SessionAgentId[];
		isMobile: boolean;
		onAppShell?: (appShell: AppShellStore) => void;
	} = $props();

	const appShell = createAppShellStore();
	appShell.isMobile = untrack(() => isMobile);
	const preambles = new PreamblesStore();
	preambles.applySnapshot({ revision: 0, preambles: [] });
	untrack(() => onAppShell?.(appShell));
	setAppShell(appShell);
	setPreambles(preambles);
	setExecutorsTestContext();
	setModelCatalog(untrack(() => modelCatalog));
	setRemoteSettings(new RemoteSettingsStore());
	setChatSessions(new ChatSessionsStore());
	const localSettings = setLocalSettings(new LocalSettingsStore());
	onDestroy(() => localSettings.destroy());
	const form = $derived({
		startup,
		executionPolicy,
		prompt: '',
	} as unknown as ScheduledPromptFormState);
</script>

<ScheduledNewChatComposer
	{form}
	getSelectableAgentIds={() => selectableAgentIds}
	onKeydown={() => {}}
/>
