import { resolve } from '$app/paths';
import { TerminalClientIdentity } from '$lib/workspace/terminal-client-identity.svelte.js';
import { onMount, onDestroy, untrack } from 'svelte';
import { installNativeConnectionNotification } from '$lib/native/connection-notification.js';
import { AUTH_UNAVAILABLE_CLOSE_CODE } from '$shared/ws-auth';
import { ExecutorInventoryChanges } from '$lib/executors/executor-inventory-changes.js';
import { createWsReconnectEffect } from '$lib/ws/reconnect-effect.svelte.js';
import { StartupOnboardingState } from '$lib/onboarding/startup-onboarding.js';
import type { ThemeControllerDeps } from '$lib/theme/theme-controller.svelte.js';
import type { AuthStore } from '$lib/stores/auth.svelte.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { createWorkspaceRuntime, type WorkspaceEnvironment } from './workspace-runtime.js';

export interface WorkspacePresentation {
	visible: boolean;
	terminalPresentation: Parameters<ThemeControllerDeps['setTerminalPresentation']>[0] | null;
	editorPresentation: Parameters<ThemeControllerDeps['setEditorPresentation']>[0] | null;
}

export function useWorkspaceRuntime(
	auth: AuthStore,
	localSettings: LocalSettingsStore,
	presentation: () => WorkspacePresentation,
	env: WorkspaceEnvironment,
) {
	let terminalIdentity = $state.raw(new TerminalClientIdentity());
	const runtime = createWorkspaceRuntime(localSettings, () => presentation().visible, () => terminalIdentity, env);
	const {
		fileImages, executors, modelCatalog, chatSessions, workspaceServices, ws,
		ticketsInvalidations, browserNotifications, browserNotificationsRouter,
		remoteSettings, notifications, transcriptSearchStatus, scheduledPrompts,
		preambles, snippets, apiProviders, chatPreambleSelectionInvalidationHub,
		chatBoardInvalidations, sidebarSearch, appShell,
	} = runtime;
	const { terminals, files: fileSessions, workflows: workflowWorkspace } = workspaceServices;

	$effect(() => fileImages.setIdleBudget(localSettings.imageCacheSizeMiB * 1024 * 1024));
	const executorInventory = new ExecutorInventoryChanges();
	$effect(() => {
		const snapshots = executors.executors;
		if (!executors.hasSnapshot) return;
		untrack(() => {
			modelCatalog.reconcileExecutors(snapshots);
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
	$effect(() => {
		const workspaceVisible = presentation().visible;
		const hide = () => {
			workflowWorkspace.persistAll();
			workflowWorkspace.suspendRequests();
		};
		const show = (event: PageTransitionEvent) => {
			if (!event.persisted) return;
			workflowWorkspace.resumeRequests();
			if (workspaceVisible) void chatSessions.quietRefreshChats();
		};
		const visibility = () => {
			if (document.visibilityState !== 'visible') return;
			workflowWorkspace.invalidateDefinitionCatalog();
			if (workspaceVisible) void chatSessions.quietRefreshChats();
		};
		window.addEventListener('pagehide', hide);
		window.addEventListener('pageshow', show);
		document.addEventListener('visibilitychange', visibility);
		return () => {
			window.removeEventListener('pagehide', hide);
			window.removeEventListener('pageshow', show);
			document.removeEventListener('visibilitychange', visibility);
		};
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
	createWsReconnectEffect(
		() => ws.connectionStatus,
		() => {
			void transcriptSearchStatus.refresh();
			void scheduledPrompts.refreshIfLoaded();
			void preambles.refreshIfLoaded();
			void snippets.refreshIfLoaded();
			void executors.refresh();
			apiProviders.invalidate();
			void modelCatalog.refreshIfStale();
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
		const removeCompletionSoundUnlockListeners = env.installCompletionSoundUnlockListeners(
			() => localSettings.completionSoundMode !== 'off',
		);
		return () => {
			removeCompletionSoundUnlockListeners();
			ws.onAuthFailure = null;
		};
	});

	function handlePageHide() {
		terminals.authChanged(false);
		terminalIdentity.destroy();
	}

	function handlePageShow(event: PageTransitionEvent) {
		if (event.persisted) terminalIdentity = new TerminalClientIdentity();
	}

	onMount(() => {
		window.addEventListener('pagehide', handlePageHide);
		window.addEventListener('pageshow', handlePageShow);
		return () => {
			window.removeEventListener('pagehide', handlePageHide);
			window.removeEventListener('pageshow', handlePageShow);
		};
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

	onDestroy(runtime.destroy);
	return runtime;
}
