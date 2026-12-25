import { subscribeWorkspaceEvents } from '$lib/events/workspace-router.js';
import { BrowserNotificationsRouter } from '$lib/events/browser-notifications-router.js';
import { BrowserNotificationService } from '$lib/notifications/browser-notifications.js';
import {
	BrowserNotificationCoordinator,
	COMPLETION_SOUND_CHANNEL,
} from '$lib/notifications/browser-notification-coordinator.js';
import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
import { page } from '$app/state';
import { FileImageCache } from '$lib/files/images/file-image-cache.svelte.js';
import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import { createScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte.js';
import { createChatPreambleSelectionInvalidationHub } from '$lib/preambles/chat-selection-invalidation-hub.js';
import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte.js';
import { createMinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
import { createNavigationStore } from '$lib/stores/navigation.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { createWsConnection } from '$lib/ws/connection.svelte.js';
import { ConversationEvents } from '$lib/chat/sync/conversation-events.js';
import { ChatProcessingReconciler } from '$lib/chat/sync/chat-processing-reconciler.svelte.js';
import { createReadReceiptOutbox } from '$lib/chat/sessions/read-receipt-outbox.svelte.js';
import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import {
	installCompletionSoundUnlockListeners,
	isCompletionSoundRunning,
	unlockCompletionSound,
	playCompletionSound,
} from '$lib/notifications/completion-sound.js';
import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import { createGhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import { createSidebarProjectCollapseStore } from '$lib/sidebar/projects/sidebar-project-collapse.svelte.js';
import { TranscriptSearchStatusController } from '$lib/events/transcript-search-status-controller.js';
import { searchChatTranscripts } from '$lib/api/chats';
import {
	getSessionStorageItem,
	SESSION_STORAGE_KEYS,
	setSessionStorageItem,
} from '$lib/utils/local-persistence';
import type { TerminalClientIdentity } from '$lib/workspace/terminal-client-identity.svelte.js';
import {
	isTerminalLauncherDismissed,
	serializeTerminalLauncherDismissal,
} from '$lib/workspace/terminal-launcher-dismissal.js';
import { createWorkspaceServices } from '$lib/app/workspace-services.js';
import { createChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import { TicketChatController } from '$lib/tickets/chat/ticket-chat-controller.svelte.js';
import { createWorkflowWorkspace } from '$lib/workflows/workflow-workspace-factory.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { DisposalStack } from './disposal-stack.js';
import { ConversationCommandsRegistry } from './conversation-commands.svelte.js';

export function browserWorkspace() {
	return {
		createWsConnection,
		createWorkflowWorkspace,
		getSessionStorageItem,
		setSessionStorageItem,
		getRouteIdentity: () => page.url.pathname,
		gotoChat,
		installCompletionSoundUnlockListeners,
		isCompletionSoundRunning,
		unlockCompletionSound,
		playCompletionSound,
		createCoordinator: (...args: ConstructorParameters<typeof BrowserNotificationCoordinator>) =>
			new BrowserNotificationCoordinator(...args),
		createRouter: (...args: ConstructorParameters<typeof BrowserNotificationsRouter>) =>
			new BrowserNotificationsRouter(...args),
	};
}

export type WorkspaceEnvironment = ReturnType<typeof browserWorkspace>;

export function createWorkspaceRuntime(
	localSettings: LocalSettingsStore,
	visible: () => boolean,
	identity: () => TerminalClientIdentity,
	env: WorkspaceEnvironment,
) {
	const lifetime = new DisposalStack();
	lifetime.defer(() => identity().destroy());
	const fileImages = new FileImageCache({
		budgetBytes: localSettings.imageCacheSizeMiB * 1024 * 1024,
		owner: null,
	});
	lifetime.defer(() => fileImages.destroy());
	const remoteSettings = createRemoteSettingsStore();
	const scheduledPrompts = createScheduledPromptsStore();
	const preambles = createPreamblesStore();
	const executors = new ExecutorsStore();
	const chatPreambleSelectionInvalidationHub = createChatPreambleSelectionInvalidationHub();
	const chatBoardInvalidations = createChatBoardInvalidationHub();
	const ticketsInvalidations = new TicketsInvalidationHub();
	const snippets = createSnippetsStore();
	const navigation = createNavigationStore();
	const notifications = createNotificationsStore();
	const sidebarProjectCollapse = createSidebarProjectCollapseStore();
	lifetime.defer(() => sidebarProjectCollapse.destroy());
	const chatSessions = createChatSessionsStore({
		notifyError: (message) => notifications.error(message),
		onChatDeleted: (id) => sidebarProjectCollapse.forgetDeletedChat(id),
	});
	lifetime.defer(() => chatSessions.setOwner(null, { verifiedLogout: true }));
	const appShell = createAppShellStore();
	const conversationCommands = new ConversationCommandsRegistry();
	const ws = env.createWsConnection();
	lifetime.defer(() => ws.disconnect());
	const conversationEvents = new ConversationEvents(ws);
	lifetime.defer(() => conversationEvents.destroy());
	chatSessions.setConnected(ws.isConnected);
	const chatProcessingReconciler = new ChatProcessingReconciler(ws, chatSessions);
	lifetime.defer(() => chatProcessingReconciler.destroy());
	const readReceiptOutbox = createReadReceiptOutbox(chatSessions);
	lifetime.defer(() => readReceiptOutbox.destroy());
	const modelCatalog = createModelCatalogStore();
	lifetime.defer(() => modelCatalog.dispose());
	const ghCapability = createGhCapabilityStore(executors);
	lifetime.defer(() => ghCapability.destroy());
	const workspaceServices = createWorkspaceServices({
		localProjectBasePath: () => remoteSettings.snapshot?.projectBasePath ?? null,
		executors,
		appShell,
		chatSessions,
		ghCapability,
		localSettings,
		modelCatalog,
		navigation,
		notifications,
		get terminalIdentity() { return identity(); },
		ws,
		chatBoardInvalidations,
		ticketsInvalidations,
		getRouteIdentity: env.getRouteIdentity,
		createWorkflows: env.createWorkflowWorkspace,
		onTerminalLauncherDismissed: () => {
			const clientId = identity().clientId;
			if (!clientId) return;
			env.setSessionStorageItem(
				SESSION_STORAGE_KEYS.terminalLauncherDismissed,
				serializeTerminalLauncherDismissal(clientId),
			);
		},
		isTerminalLauncherDismissed: () =>
			isTerminalLauncherDismissed(
				env.getSessionStorageItem(SESSION_STORAGE_KEYS.terminalLauncherDismissed),
				identity().clientId,
			),
	});
	lifetime.defer(() => workspaceServices.destroy());
	const ticketChat = new TicketChatController({
		remoteSettings,
		notifications,
		appShell,
	});
	const minuteClock = createMinuteClockStore();
	lifetime.defer(() => minuteClock.destroy());
	const sidebarSearch = createSidebarSearchStore({
		getChats: () => chatSessions.orderedChats,
		getSelectedChatId: () => chatSessions.selectedChatId,
		getTranscriptSearchEnabled: () =>
			remoteSettings.snapshot?.features?.transcriptSearch.enabled === true,
		getSearchResultSort: () => localSettings.sidebarSearchResultSort,
		notifyError: (message) => notifications.error(message),
		searchChatTranscripts,
		logError: (message, error) => {
			console.error(message, error);
		},
	});
	lifetime.defer(() => sidebarSearch.destroy());
	const tabHasFocus = () => document.visibilityState === 'visible' && document.hasFocus();
	const browserNotifications = new BrowserNotificationService({
		enabled: () => visible() && ws.isConnected && localSettings.browserNotifications,
		openChat: env.gotoChat,
		isFocused: tabHasFocus,
	});
	lifetime.defer(() => browserNotifications.destroy());
	const soundEnabled = () =>
		visible() &&
		ws.isConnected &&
		localSettings.completionSoundMode !== 'off' &&
		localSettings.completionSoundVolume > 0;
	const completionSound = env.createCoordinator(COMPLETION_SOUND_CHANNEL, {
		isFocused: () => localSettings.completionSoundVisibility === 'unfocused' && tabHasFocus(),
		eligible: () => soundEnabled() && env.isCompletionSoundRunning(),
	});
	lifetime.defer(() => completionSound.destroy());

	const soundLifetime = new AbortController();
	lifetime.defer(() => soundLifetime.abort());

	async function soundForTurn(tag: string) {
		if (!soundEnabled() || !(await env.unlockCompletionSound()) || soundLifetime.signal.aborted) return;
		await completionSound.run(tag, () => {
			void env.playCompletionSound(
				{
					mode: localSettings.completionSoundMode,
					volume: localSettings.completionSoundVolume,
					visibility: localSettings.completionSoundVisibility,
				},
				{ signal: soundLifetime.signal },
			);
		});
	}

	const browserNotificationsRouter = env.createRouter(ws, browserNotifications, {
		enabled: () => localSettings.browserNotifications,
		isFocused: tabHasFocus,
		isChatProcessing: (id) => chatSessions.isChatProcessing(id),
		allowsNotifications: (id) => {
			const chat = chatSessions.byId[id];
			return (
				!!chat &&
				modelCatalog.forExecutor(chat.executorId).getAgent(chat.agentId)?.executionPolicy ===
					'conversation'
			);
		},
		onTurnFinished: (tag) => {
			void soundForTurn(tag).catch(() => {});
		},
	});
	lifetime.defer(() => browserNotificationsRouter.destroy());
	const transcriptSearchStatus = new TranscriptSearchStatusController(ws, (status) =>
		sidebarSearch.applyTranscriptSearchStatus(status),
	);
	lifetime.defer(() => transcriptSearchStatus.destroy());
	const apiProviders = new ApiProvidersStore(() => modelCatalog.invalidateAll());
	const unsubscribeWorkspaceEvents = subscribeWorkspaceEvents(ws, {
		apiProviders,
		chatBoardInvalidations,
		executors,
		preambles,
		preambleSelections: chatPreambleSelectionInvalidationHub,
		remoteSettings,
		scheduledPrompts,
		snippets,
		ticketsInvalidations,
		chatSessions,
		workflows: workspaceServices.workflows,
	});
	lifetime.defer(unsubscribeWorkspaceEvents);
	browserNotificationsRouter.start();
	transcriptSearchStatus.start();

	return {
		fileImages, remoteSettings, scheduledPrompts, preambles, executors,
		chatPreambleSelectionInvalidationHub, chatBoardInvalidations, ticketsInvalidations,
		snippets, navigation, notifications, sidebarProjectCollapse, chatSessions, appShell,
		conversationCommands, ws, conversationEvents, chatProcessingReconciler, readReceiptOutbox, modelCatalog,
		ghCapability, workspaceServices, ticketChat, minuteClock, sidebarSearch,
		browserNotifications, browserNotificationsRouter, transcriptSearchStatus, apiProviders,
		destroy: () => lifetime.dispose(),
	};
}
