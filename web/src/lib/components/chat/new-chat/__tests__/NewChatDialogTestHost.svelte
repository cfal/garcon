<script lang="ts">
	import { untrack } from 'svelte';
	import type { AppShellStore } from '$lib/stores/app-shell.svelte';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	setExecutorsTestContext();
	import NewChatDialog from '../NewChatDialog.svelte';
	import {
		setAppShell,
		setNewChatPromptDrafts,
		setChatSessions,
		setLocalSettings,
		setModelCatalog,
		setNotifications,
		setPreambles,
		setRemoteSettings,
		setSnippets,
		setTransientLayers,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { NewChatPromptDraftStore } from '$lib/chat/new-chat/new-chat-prompt-draft.js';
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
	import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
	import { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
	import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte.js';
	import { setCanonicalWorkspaceLayout } from '../../__tests__/workspace-layout-test-context.js';

	interface Props {
		snippetTemplate?: string | null;
		onCreateDraft?: (draft: unknown) => void;
		shell?: AppShellStore;
		initialSeed?: NewChatDialogSeed;
		sessions?: ChatSessionsStore;
	}

	let { snippetTemplate = null, onCreateDraft = () => {}, shell, initialSeed, sessions: suppliedSessions }: Props = $props();

	const appShell = untrack(() => shell ?? createAppShellStore());
	appShell.isMobile = window.matchMedia('(max-width: 768px)').matches;
	setCanonicalWorkspaceLayout();
	appShell.projectBasePath = '/workspace';
	appShell.openNewChatDialog(untrack(() => initialSeed));

	setAppShell(appShell);
	setNewChatPromptDrafts(new NewChatPromptDraftStore());
	setLocalSettings({
		sendByShiftEnter: false,
		mobileSendByShiftEnter: true,
	} as never);
	setRemoteSettings(createRemoteSettingsStore());
	setNotifications(createNotificationsStore());
	const preambles = new PreamblesStore();
	preambles.applySnapshot({ revision: 0, preambles: [] });
	setPreambles(preambles);
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	setTransientLayers(transientLayers);
	setSnippets(
		createSnippetsStore({
			get: async () => ({
				revision: 0,
				snippets: snippetTemplate
					? [
							{
								id: 'snippet-handoff',
								shortName: 'handoff',
								template: snippetTemplate,
								defaultArguments: '',
								createdAt: '2026-01-01T00:00:00.000Z',
								updatedAt: '2026-01-01T00:00:00.000Z',
							},
						]
					: [],
			}),
		}),
	);
	const sessions = untrack(() => suppliedSessions ?? new ChatSessionsStore());
	const createDraft = sessions.createDraft.bind(sessions);
	sessions.createDraft = draft => {
		onCreateDraft(draft);
		createDraft(draft);
	};
	setChatSessions(sessions);
	setWorkspaceCoordinator({
		focusChat: () => Promise.resolve(),
	} as never);
	setModelCatalog({
		forExecutor() { return this; },
		isValidated: true,
		lastValidatedAt: 1,
		isRefreshing: false,
		error: null,
		version: 0,
		agentMetadata: {
			claude: { label: 'Claude' },
		},
		getAgents() {
			return ['claude'];
		},
		getSelectableAgents() {
			return ['claude'];
		},
		getAgent(agentId: string) {
			return {
				id: agentId,
				label: 'Claude',
				description: '',
				supportsFork: true,
				supportsUpdateProjectPath: true,
				supportsImages: true,
				acceptsApiProviderEndpoints: true,
				supportedProtocols: ['anthropic-messages'],
				defaultModel: 'opus',
			};
		},
		getAgentLabel() {
			return 'Claude';
		},
		getDefaultModel() {
			return 'opus';
		},
		getPermissionModes() {
			return ['default', 'acceptEdits', 'manualBypass', 'bypassPermissions', 'plan'];
		},
		getThinkingModes() {
			return ['none', 'low', 'medium', 'high', 'xhigh', 'max'];
		},
		getAgentSettingsDescriptors() {
			return [];
		},
		getDefaultAgentSettings() {
			return { ownerId: 'claude', schemaVersion: 1, values: {} };
		},
		getModels() {
			return [{ value: 'opus', label: 'Opus' }];
		},
		supportsImages() {
			return true;
		},
		getModelForSelection(_agentId: string, model: string) {
			return model === 'opus' ? { value: 'opus', label: 'Opus' } : null;
		},
		selectionFor(_agentId: string, model: string) {
			return {
				model,
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			};
		},
		selectionValueFor(_agentId: string, model: string) {
			return model;
		},
		refreshIfStale() {
			return Promise.resolve();
		},
		findEndpoint() {
			return null;
		},
	} as never);
</script>

<svelte:window onkeydowncapture={(event) => transientLayers.handleEscape(event)} />
<NewChatDialog />

<button type="button" data-testid="reopen-new-chat" onclick={() => appShell.openNewChatDialog()}>
	Reopen
</button>
<button
	type="button"
	data-testid="reopen-new-chat-prefilled"
	onclick={() => appShell.openNewChatDialog({ prefill: 'Prefilled prompt' })}
>
	Reopen prefilled
</button>
