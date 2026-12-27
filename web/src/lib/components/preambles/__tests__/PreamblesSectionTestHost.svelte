<script lang="ts">
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	setExecutorsTestContext();
	import PreamblesSection from '../PreamblesSection.svelte';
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
	import { createEmptyAgentSettings } from '$shared/agent-settings';
	import {
		DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
		DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
	} from '$shared/agents';
	import type { PreamblesSnapshot } from '$shared/preambles';
	import { onDestroy, untrack } from 'svelte';

	function agentMetadata(id: string, label: string): AgentMetadata {
		return {
			executionPolicy: 'conversation',
			selectionLabel: 'Model',
			inputFormatByModel: {},
			id,
			label,
			supportsCompact: false,
			supportsFork: false,
			supportsForkAtMessage: false,
			supportsForkWhileRunning: false,
			supportsUpdateProjectPath: false,
			supportsSteering: false, supportsSingleQuery: true,
			supportsImages: false,
			fileAttachmentMimeTypes: [],
			acceptsApiProviderEndpoints: false,
			supportedProtocols: [],
			authLoginSupported: false,
			supportedPermissionModes: [],
			supportedThinkingModes: [],
			settings: [],
			defaultSettings: createEmptyAgentSettings(id),
			defaultModel: '',
		};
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
	setAppShell(appShell);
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

<PreamblesSection active={true} />
