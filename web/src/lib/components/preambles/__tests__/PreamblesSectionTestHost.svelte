<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	setExecutorsTestContext();
	import PreamblesSection from '../PreamblesSection.svelte';
	import { getThemeProfile } from '$lib/theme/themes.js';
	import { setThemeRuntime, setWorkspaceShortcuts } from '$lib/context';
	import type { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts';
	setThemeRuntime({ profile: getThemeProfile('phosphor-light') });
	setWorkspaceShortcuts({
		matchesGlobalShortcut: () => false,
		registerLocalShortcutOwner: (element: HTMLElement, owner: (event: KeyboardEvent) => void) => {
			element.addEventListener('keydown', owner);
			return () => element.removeEventListener('keydown', owner);
		},
	} as unknown as WorkspaceShortcutDispatcher);
	import {
		setAppShell,
		setChatSessions,
		setLocalSettings,
		setMinuteClock,
		setModelCatalog,
		setPreambles,
		setSidebarSearch,
		setWs,
	} from '$lib/context';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
	import { createAppShellStore, type AppShellStore } from '$lib/stores/app-shell.svelte';
	import { MinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
	import { WsConnection } from '$lib/ws/connection.svelte.js';
	import type { ChatListEntry } from '$shared/chat-list';
	import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import { PreamblesStore, type PreamblesStoreDeps } from '$lib/preambles/preambles-store.svelte';
	import {
		createModelCatalogStore,
		type AgentMetadata,
	} from '$lib/agents/model-catalog-store.svelte';
	import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
	import { nativeCatalogAgent } from '../../../../test/model-catalog';
	import {
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
	} from '$shared/agents';
	import type { PreamblesSnapshot } from '$shared/preambles';
	import { onDestroy, untrack } from 'svelte';

	function agentMetadata(id: string, label: string): AgentMetadata {
		return { ...nativeCatalogAgent(id), label };
	}

	let {
		snapshot,
		deps = {},
		allowDirectChats = false,
		chats = [],
		onStore,
		onContexts,
	}: {
		snapshot: PreamblesSnapshot;
		deps?: PreamblesStoreDeps;
		allowDirectChats?: boolean;
		chats?: ChatListEntry[];
		onStore?: (store: PreamblesStore) => void;
		onContexts?: (contexts: { ws: WsConnection; appShell: AppShellStore }) => void;
	} = $props();
	const preambles = new PreamblesStore(untrack(() => deps));
	preambles.applySnapshot(untrack(() => snapshot));
	untrack(() => onStore?.(preambles));
	const appShell = createAppShellStore();
	import { setTransientLayers, setNotifications } from '$lib/context';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
	setNotifications(createNotificationsStore());
	setAppShell(appShell);
	appShell.showPreambles = true;
	const sessions = new ChatSessionsStore();
	sessions.upsertFromServer(untrack(() => chats));
	setChatSessions(sessions);
	const clock = new MinuteClockStore();
	setMinuteClock(clock);
	const ws = new WsConnection();
	ws.isConnected = true;
	setWs(ws);
	untrack(() => onContexts?.({ ws, appShell }));
	onDestroy(() => {
		clock.destroy();
		ws.disconnect();
	});
	const localSettings = createLocalSettingsStore();
	localSettings.allowDirectChats = untrack(() => allowDirectChats);
	setLocalSettings(localSettings);
	onDestroy(() => localSettings.destroy());
	const modelCatalog = createModelCatalogStore();
	modelCatalog.agentMetadata = {
		claude: agentMetadata('claude', 'Claude'),
		codex: agentMetadata('codex', 'Codex'),
		[DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID]: agentMetadata(
			DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
			'Direct Chat Completions',
		),
		[DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID]: agentMetadata(
			DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
			'Direct Responses',
		),
		[DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID]: agentMetadata(
			DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
			'Direct Anthropic',
		),
	};
	setModelCatalog(modelCatalog);
	setPreambles(preambles);
	setSidebarSearch(
		createSidebarSearchStore({
			getChats: () => [],
			getSelectedChatId: () => null,
			getTranscriptSearchEnabled: () => false,
			getSearchResultSort: () => 'relevance',
			notifyError: () => undefined,
		}),
	);
</script>

{#if appShell.showPreambles}<PreamblesSection />{/if}
