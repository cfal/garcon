<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
	import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte.js';
	import { NewChatPromptDraftStore } from '$lib/chat/new-chat/new-chat-prompt-draft.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { NewChatFormController } from '../new-chat-form-controller.svelte.js';

	interface Props {
		getWsLastConnectedAt?: () => number | null;
		catalog: ModelCatalogStore;
		executors: ExecutorsStore;
		remoteSettings: RemoteSettingsStore;
		onController: (controller: NewChatFormController) => void;
	}

	let { catalog, executors, remoteSettings, onController, getWsLastConnectedAt }: Props = $props();

	const controller = untrack(() => new NewChatFormController({
		localSettings: {
			allowDirectChats: false,
			sendByShiftEnter: false,
			mobileSendKey: 'none',
			composerInputMode: 'source',
			snippetTrigger: ';;',
		},
		appShell: { isMobile: false, keyboardHeight: 0, openSnippets: () => {} },
		modelCatalog: catalog,
		getWsLastConnectedAt,
		executors,
		remoteSettings,
		sessions: { byId: {} },
		notifications: { error: () => '', info: () => '' },
		preambles: new PreamblesStore({ get: async () => ({ revision: 0, preambles: [] }) }),
		snippets: createSnippetsStore({ get: async () => ({ revision: 0, snippets: [] }) }),
		transientLayers: new TransientLayerRegistry(new WorkspaceInteractionGate()),
		workspaceShortcuts: null,
		promptDrafts: new NewChatPromptDraftStore(),
		get seed() {
			return null;
		},
		get onStartChat() {
			return () => {};
		},
		get onCancel() {
			return undefined;
		},
	}));
	untrack(() => onController(controller));
	onMount(() => controller.mount());
	onDestroy(() => controller.dispose());
</script>
