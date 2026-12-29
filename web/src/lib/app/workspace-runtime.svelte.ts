import { visibleChatPresentations } from '$lib/workspace/visible-presentations.js';
import { ForegroundRecoveryCoordinator } from './foreground-recovery-coordinator.js';
import { canDispatchAuthenticated } from '$lib/auth/session';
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
import { TerminalClientIdentity } from '$lib/workspace/terminal-client-identity.svelte.js';
import {
	isTerminalLauncherDismissed,
	serializeTerminalLauncherDismissal,
} from '$lib/workspace/terminal-launcher-dismissal.js';
import { createWorkspaceServices } from '$lib/app/workspace-services.js';
import { createChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import { TicketChatController } from '$lib/tickets/chat/ticket-chat-controller.svelte.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { DisposalStack } from './disposal-stack.js';
import { ConversationCommandsRegistry } from './conversation-commands.svelte.js';
import { resolve } from '$app/paths';
import { onMount, onDestroy, untrack } from 'svelte';
import { installNativeConnectionNotification } from '$lib/native/connection-notification.js';
import { AUTH_UNAVAILABLE_CLOSE_CODE } from '$shared/ws-auth';
import { ExecutorInventoryChanges } from '$lib/executors/executor-inventory-changes.js';
import { createWsReconnectEffect } from '$lib/ws/reconnect-effect.svelte.js';
import { StartupOnboardingState } from '$lib/onboarding/startup-onboarding.js';
import type { ThemeControllerDeps } from '$lib/theme/theme-controller.svelte.js';
import type { AuthStore } from '$lib/stores/auth.svelte.js';

export interface WorkspacePresentation {
	visible: boolean;
	terminalPresentation: Parameters<ThemeControllerDeps['setTerminalPresentation']>[0] | null;
	editorPresentation: Parameters<ThemeControllerDeps['setEditorPresentation']>[0] | null;
}

export function createWorkspaceRuntime(
	auth: AuthStore,
	localSettings: LocalSettingsStore,
	presentation: () => WorkspacePresentation,
) {
	const lifetime = new DisposalStack();
	let terminalIdentity = $state.raw(new TerminalClientIdentity());
	lifetime.defer(() => terminalIdentity.destroy());
	const fileImages = new FileImageCache({
		budgetBytes: localSettings.imageCacheSizeMiB * 1024 * 1024,
		owner: null,
	});
	lifetime.defer(() => fileImages.destroy());
	const remoteSettings = createRemoteSettingsStore();
	const scheduledPrompts = createScheduledPromptsStore();
	const preambles = createPreamblesStore();
	const executors = new ExecutorsStore();
	lifetime.defer(() => executors.destroy());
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
	const ws = createWsConnection();
	lifetime.defer(() => ws.disconnect());
	const conversationEvents = new ConversationEvents(ws);
	lifetime.defer(() => conversationEvents.destroy());
	chatSessions.setConnected(ws.isConnected);
	const chatProcessingReconciler = new ChatProcessingReconciler(ws, chatSessions);
	lifetime.defer(() => chatProcessingReconciler.destroy());
	const readReceiptOutbox = createReadReceiptOutbox(chatSessions);
	lifetime.defer(() => readReceiptOutbox.destroy());
	const modelCatalog = createModelCatalogStore({
		onExecutorInstanceMismatch: () => executors.refresh({ force: true }),
	});
	lifetime.defer(() => modelCatalog.dispose());
	lifetime.defer(executors.onChanged(() => {
		modelCatalog.reconcileExecutors(executors.executors);
	}));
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
		get terminalIdentity() { return terminalIdentity; },
		ws,
		chatBoardInvalidations,
		ticketsInvalidations,
		getRouteIdentity: () => page.url.pathname,
		onTerminalLauncherDismissed: () => {
			const clientId = terminalIdentity.clientId;
			if (!clientId) return;
			setSessionStorageItem(
				SESSION_STORAGE_KEYS.terminalLauncherDismissed,
				serializeTerminalLauncherDismissal(clientId),
			);
		},
		isTerminalLauncherDismissed: () =>
			isTerminalLauncherDismissed(
				getSessionStorageItem(SESSION_STORAGE_KEYS.terminalLauncherDismissed),
				terminalIdentity.clientId,
			),
	});
	lifetime.defer(() => workspaceServices.destroy());
	const { terminals, files: fileSessions, workflows: workflowWorkspace } = workspaceServices;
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
		enabled: () => presentation().visible && ws.isConnected && localSettings.browserNotifications,
		openChat: gotoChat,
		isFocused: tabHasFocus,
	});
	lifetime.defer(() => browserNotifications.destroy());
	const soundEnabled = () =>
		presentation().visible &&
		ws.isConnected &&
		localSettings.completionSoundMode !== 'off' &&
		localSettings.completionSoundVolume > 0;
	const completionSound = new BrowserNotificationCoordinator(COMPLETION_SOUND_CHANNEL, {
		isFocused: () => localSettings.completionSoundVisibility === 'unfocused' && tabHasFocus(),
		eligible: () => soundEnabled() && isCompletionSoundRunning(),
	});
	lifetime.defer(() => completionSound.destroy());

	const soundLifetime = new AbortController();
	lifetime.defer(() => soundLifetime.abort());

	async function soundForTurn(tag: string) {
		if (!soundEnabled() || !(await unlockCompletionSound()) || soundLifetime.signal.aborted) return;
		await completionSound.run(tag, () => {
			void playCompletionSound(
				{
					mode: localSettings.completionSoundMode,
					volume: localSettings.completionSoundVolume,
					visibility: localSettings.completionSoundVisibility,
				},
				{ signal: soundLifetime.signal },
			);
		});
	}

	const browserNotificationsRouter = new BrowserNotificationsRouter(ws, browserNotifications, {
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
		workflows: workflowWorkspace,
	});
	lifetime.defer(unsubscribeWorkspaceEvents);
	browserNotificationsRouter.start();
	transcriptSearchStatus.start();

	$effect(() => fileImages.setIdleBudget(localSettings.imageCacheSizeMiB * 1024 * 1024));
	const executorInventory = new ExecutorInventoryChanges();
	$effect(() => {
		const snapshots = executors.executors;
		if (!executors.hasSnapshot) return;
		untrack(() => {
			if (executorInventory.observe(snapshots)) void chatSessions.quietRefreshChats();
		});
	});
	$effect(() => {
		const terminal = presentation().terminalPresentation;
		if (terminal) untrack(() => terminals.setThemePresentation(terminal));
	});
	$effect(() => {
		const editor = presentation().editorPresentation;
		if (!editor) return;
		untrack(() => {
			fileSessions.setThemePresentation(editor);
			workflowWorkspace.setThemePresentation(editor);
		});
	});
	let fileRecoveryInitialized = false;
	$effect(() => {
		if (!presentation().visible) {
			untrack(() => ws.pause('workspace-inactive'));
		} else if (auth.isAuthenticated) {
			const token = auth.token;
			const authDisabled = auth.authDisabled;
			if (!fileRecoveryInitialized) {
				const userId = untrack(() => auth.user?.id);
				if (authDisabled || userId) {
					fileRecoveryInitialized = true;
					const namespace = authDisabled ? 'local' : `user:${userId}`;
					untrack(() => {
						void fileSessions.initializeRecovery(namespace);
					});
				}
			}
			untrack(() => ws.connect(token, authDisabled));
		} else untrack(() => ws.pause('missing-auth'));
	});

	let presentationOwnerKey: string | null = null;
	$effect(() => {
		const authenticated = auth.isAuthenticated;
		const owner = auth.presentationOwner;
		const verifiedLogout = auth.logoutPending;
		const key = owner ? JSON.stringify([owner.mode, owner.key]) : null;
		untrack(() => {
			fileImages.setOwner(key);
			modelCatalog.setOwner(key);
			workflowWorkspace.setOwner(authenticated ? key : null, { verifiedLogout });
			chatSessions.setOwner(key, { active: authenticated, verifiedLogout });
			if (key !== presentationOwnerKey) {
				presentationOwnerKey = key;
				ticketsInvalidations.publishAuthority(authenticated);
			} else ticketsInvalidations.publishAvailability(authenticated);
		});
	});

	let terminalsInitialized = false;
	$effect(() => {
		const authenticated = auth.isAuthenticated;
		const identity = terminalIdentity;
		let current = true;
		untrack(() => {
			if (!identity.established) terminals.authChanged(false);
			void identity.ready.then(async (clientId) => {
				if (!current || clientId === null || !identity.established) return;
				if (!authenticated) {
					terminals.authChanged(false);
					return;
				}
				if (!terminalsInitialized) {
					terminalsInitialized = true;
					await terminals.initialize();
					return;
				}
				terminals.authChanged(true);
			});
		});
		return () => {
			current = false;
		};
	});

	onMount(() => {
		browserNotifications.start();
		return ws.onConnectionChange((connected) => {
			chatSessions.setConnected(connected);
			if (connected) {
				void remoteSettings.refreshLatest().catch((error: unknown) =>
					console.warn('Failed to refresh remote settings on connection:', error));
			} else browserNotificationsRouter.releasePermissions();
		});
	});
	onMount(() =>
		installNativeConnectionNotification(
			ws,
			notifications,
			new URL(resolve('/'), window.location.origin),
		),
	);
	const recovery = new ForegroundRecoveryCoordinator({
		executors, modelCatalog, apiProviders,
		canRecover: () => document.visibilityState !== 'hidden' && presentation().visible && canDispatchAuthenticated(),
		activeExecutorIds: () => {
			const visible = visibleChatPresentations(
				workspaceServices.layout.snapshot,
				workspaceServices.coordinator.isMobile ? 'mobile' : 'desktop',
			);
			return [
				chatSessions.selectedChat?.executorId,
				...visible.map(({ chatId }) => chatSessions.chatForPresentation(chatId)?.executorId),
			];
		},
	});
	lifetime.defer(() => recovery.dispose());
	createWsReconnectEffect(
		() => ws.connectionStatus,
		() => {
			void transcriptSearchStatus.refresh();
			void scheduledPrompts.refreshIfLoaded();
			void preambles.refreshIfLoaded();
			void snippets.refreshIfLoaded();
			void (ws.connectionStatus.lastDisconnectedAt !== null ? recovery.reconnect() : recovery.connect());
			chatPreambleSelectionInvalidationHub.publishReconnect();
			chatBoardInvalidations.publishReconnect();
			ticketsInvalidations.publishReconnect();
			workflowWorkspace.invalidateDefinitionCatalog();
			return () => transcriptSearchStatus.cancelRefresh();
		},
	);

	onMount(() => {
		ws.onAuthFailure = (token, code) => {
			if (code !== 1006)
				auth.sessionRejected(
					token,
					code === AUTH_UNAVAILABLE_CLOSE_CODE
						? 'AUTH_STORAGE_UNAVAILABLE'
						: 'AUTH_SESSION_INVALID',
				);
			void auth.reconcile().then(() => {
				if (!auth.isAuthenticated) return;
				if (code === 1006) ws.retryAfterAuthProbe();
				else ws.resumeForAuth(auth.token, auth.authDisabled);
			});
		};
		const removeCompletionSoundUnlockListeners = installCompletionSoundUnlockListeners(
			() => localSettings.completionSoundMode !== 'off',
		);
		return () => {
			removeCompletionSoundUnlockListeners();
			ws.onAuthFailure = null;
		};
	});

	const refreshVisibleChats = () => {
		if (presentation().visible) void chatSessions.quietRefreshChats();
	};
	onMount(() => {
		const listeners = new AbortController();
		const { signal } = listeners;
		const suspendWorkflows = () => {
			workflowWorkspace.persistAll();
			workflowWorkspace.suspendRequests();
		};
		const releaseTerminals = () => {
			terminals.authChanged(false);
			terminalIdentity.destroy();
		};
		const resumeWorkflows = (event: PageTransitionEvent) => {
			if (!event.persisted) return;
			void recovery.pageshow();
			workflowWorkspace.resumeRequests();
			refreshVisibleChats();
		};
		const renewTerminals = (event: PageTransitionEvent) => {
			if (event.persisted) terminalIdentity = new TerminalClientIdentity();
		};
		window.addEventListener('pagehide', suspendWorkflows, { signal });
		window.addEventListener('pagehide', releaseTerminals, { signal });
		window.addEventListener('pageshow', resumeWorkflows, { signal });
		window.addEventListener('pageshow', renewTerminals, { signal });
		window.addEventListener('online', () => void recovery.online(), { signal });
		const showDocument = () => {
			recovery.visibilityChanged(document.visibilityState === 'hidden');
			if (document.visibilityState !== 'visible') return;
			workflowWorkspace.invalidateDefinitionCatalog();
			refreshVisibleChats();
			void terminals.refresh();
		};
		document.addEventListener('visibilitychange', showDocument, { signal });
		return () => listeners.abort();
	});

	$effect(() => {
		if (!auth.isAuthenticated) {
			if (!auth.presentationOwner) appShell.projectBasePath = '/';
			return;
		}
		untrack(() => {
			void workspaceServices.browserTabs.initialize();
			void remoteSettings.ensureLoadedInBackground();
			void sidebarSearch.loadSavedSearches();
			void modelCatalog.refreshIfStale();
			void executors.refresh();
		});
		$effect(() => {
			const projectBasePath = remoteSettings.snapshot?.projectBasePath;
			if (projectBasePath) appShell.projectBasePath = projectBasePath;
		});
	});

	const startupOnboarding = new StartupOnboardingState();
	$effect(() => {
		const decision = startupOnboarding.resolve({
			isAuthenticated: auth.isAuthenticated,
			isPublicRoute: !presentation().visible,
			logoutPending: auth.logoutPending,
			hadSavedSettingsOnLoad: localSettings.hadSavedSettingsOnLoad,
		});
		if (decision === 'open') {
			appShell.openOnboardingWizard();
		}
	});
	onDestroy(() => lifetime.dispose());

	return {
		workspaceServices,
		fileImages,
		remoteSettings,
		scheduledPrompts,
		preambles,
		executors,
		chatPreambleSelectionInvalidationHub,
		snippets,
		navigation,
		notifications,
		sidebarProjectCollapse,
		chatSessions,
		appShell,
		conversationCommands,
		ws,
		conversationEvents,
		chatProcessingReconciler,
		readReceiptOutbox,
		modelCatalog,
		ghCapability,
		recovery,
		ticketChat,
		minuteClock,
		sidebarSearch,
		apiProviders,
	};
}
