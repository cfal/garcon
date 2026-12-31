import { untrack } from 'svelte';
import { goto } from '$app/navigation';
import { page } from '$app/state';
import { appPath, appPathname } from '$lib/deployment/paths';
import {
	getAppShell,
	getChatSessions,
	getNotifications,
	getSingletonSurfaces,
	getWorkspaceCoordinator,
	getWorkflowWorkspace,
} from '$lib/context';
import * as m from '$lib/paraglide/messages.js';
import { selectedTicketFromUrl } from '$lib/tickets/catalog/ticket-deep-link.js';
import {
	selectedWorkflowRunFromUrl,
	workflowRunHref,
} from '$lib/workflows/runs/workflow-run-link.js';
import { workflowOriginFromUrl } from '$lib/workflows/runs/workflow-origin-link.js';
import { workflowRunSurface } from '$lib/workspace/surface-types.js';
import {
	isBareChatRoute,
	restoreChatIdForBareRoute,
	selectedChatIdFromRoute,
} from './app-shell-route';
import {
	focusedConversationTarget,
	uncommittedChatAnchorWindowId,
	INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC,
	reduceFocusedConversationRoute,
	removedPresentedRunRoute,
	trackPresentedRunRoute,
	type FocusedConversationRouteSyncState,
} from './app-shell-chat-navigation';
import type { AppShellChatNavigationController } from './app-shell-chat-navigation-controller.svelte.js';

function navigateToWorkflowRunRoute(runId: string): Promise<void> {
	return goto(appPath(workflowRunHref(runId)), { reset: false });
}

export function bindAppShellRoute(chatNavigation: AppShellChatNavigationController): void {
	const sessions = getChatSessions();
	const notifications = getNotifications();
	const workspace = getWorkspaceCoordinator();
	const singletonSurfaces = getSingletonSurfaces();
	const workflows = getWorkflowWorkspace();
	const appShell = getAppShell();
	const routeTicketId = $derived(selectedTicketFromUrl(page.url));
	const routeWorkflowRunId = $derived(selectedWorkflowRunFromUrl(page.url));
	const routeOrigin = $derived(workflowOriginFromUrl(page.url.searchParams));
	let previousUrl = untrack(() => page.url.href);
	let handledOrigin: string | null = null;
	let handledWorkflowRun: string | null = null;
	let presentedRunRouteId: string | null = null;
	let pendingExternalRunId = $state<string | null>(null);
	let focusedRouteSyncState: FocusedConversationRouteSyncState =
		INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC;
	let handledTicketLink: string | null = null;

	$effect(() => {
		const before = previousUrl;
		const href = page.url.href;
		previousUrl = href;
		const origin = routeOrigin;
		if (!origin || routeTicketId || routeWorkflowRunId) {
			handledOrigin = null;
			return;
		}
		const key = JSON.stringify(origin);
		if (handledOrigin === key) return;
		handledOrigin = key;
		untrack(() => {
			appShell.openScheduledPrompts(origin.scheduleId, () => {
				if (page.url.href !== href || before === href) return;
				const prior = workflowOriginFromUrl(new URL(before).searchParams);
				handledOrigin = prior ? JSON.stringify(prior) : null;
				void goto(before, { replaceState: true, reset: false });
			});
		});
	});

	$effect(() => {
		const id = routeWorkflowRunId;
		if (!id) {
			handledWorkflowRun = null;
			return;
		}
		if (id === handledWorkflowRun || !workflows.ownerReady || routeTicketId) return;
		const isEcho = chatNavigation.consumeWorkflowRunRouteEcho(id);
		handledWorkflowRun = id;
		if (isEcho) return;
		let active = true;
		const clearPending = () => {
			if (!active || pendingExternalRunId !== id) return;
			untrack(() => {
				pendingExternalRunId = null;
			});
		};
		untrack(() => {
			chatNavigation.beginExternalWorkflowRunRoute();
			pendingExternalRunId = id;
			if (workflows.libraryOpen) workflows.closeLibrary();
			const focusedTarget = focusedConversationTarget({
				snapshot: workspace.layout.snapshot,
				currentWindowId: workspace.currentWindowId,
				isMobile: workspace.isMobile,
				hasChat: (chatId) => sessions.hasChat(chatId),
			});
			if (focusedTarget?.kind === 'run' && focusedTarget.runId === id) {
				pendingExternalRunId = null;
				return;
			}
			void workspace.openWorkflowSurface(workflowRunSurface(id)).then(clearPending, (error) => {
				clearPending();
				notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
			});
		});
		return () => {
			active = false;
			untrack(() => {
				if (pendingExternalRunId === id) pendingExternalRunId = null;
			});
		};
	});

	$effect(() => {
		const id = routeTicketId;
		if (!id) {
			handledTicketLink = null;
			return;
		}
		if (id === handledTicketLink) return;
		handledTicketLink = id;
		let canceled = false;
		untrack(() => {
			void workspace
				.openSingletonAsTab('tickets', workspace.currentWindowId)
				.then(() => {
					if (!canceled) singletonSurfaces.tickets().select(id);
				})
				.catch((error) =>
					notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()),
				);
		});
		return () => {
			canceled = true;
		};
	});

	$effect(() => {
		if (routeTicketId || routeWorkflowRunId || routeOrigin) return;
		const chatId = page.params.id as string | undefined;
		const selectedChatId = selectedChatIdFromRoute(appPathname(page.url.pathname), chatId);
		if (selectedChatId === undefined) return;
		untrack(() => chatNavigation.handleRouteChat(selectedChatId));
	});

	$effect(() => {
		if (routeTicketId || routeWorkflowRunId || routeOrigin) return;
		const pathname = appPathname(page.url.pathname);
		if (isBareChatRoute(pathname) && chatNavigation.suppressBareRoute) return;
		const lastSelectedChatId = sessions.lastSelectedChatId;
		const target = restoreChatIdForBareRoute({
			pathname,
			routeChatId: page.params.id as string | undefined,
			isLoadingChats: sessions.isLoadingChats,
			lastSelectedChatId,
			lastSelectedChatExists: lastSelectedChatId ? sessions.hasChat(lastSelectedChatId) : false,
			selectedChatId: sessions.selectedChatId,
		});
		if (!target) return;
		untrack(() => void chatNavigation.showChatInCurrentWindow(target, { navigate: true }));
	});

	$effect(() => {
		const snapshot = workspace.layout.snapshot;
		const isMobile = workspace.isMobile;
		const currentWindowId = workspace.currentWindowId;
		const composerAnchorSurfaceId = workspace.composerAnchorSurfaceId;
		const pendingRunId = chatNavigation.pendingWorkflowRunTarget;
		const activeRunRouteId = routeWorkflowRunId ?? pendingRunId;
		const anchorWindowId = uncommittedChatAnchorWindowId({
			snapshot,
			currentWindowId,
			isMobile,
			composerAnchorSurfaceId,
		});
		const presentedRunRemoved =
			activeRunRouteId !== null &&
			presentedRunRouteId === activeRunRouteId &&
			!snapshot.surfaces[workflowRunSurface(activeRunRouteId).id];
		const routeKey = page.url.pathname + page.url.search;
		if (anchorWindowId && !presentedRunRemoved) {
			focusedRouteSyncState = { ...focusedRouteSyncState, routeKey };
			return;
		}
		const target = focusedConversationTarget({
			snapshot,
			currentWindowId: anchorWindowId ?? currentWindowId,
			isMobile,
			hasChat: (chatId) => sessions.hasChat(chatId),
		});
		const routeChatId = selectedChatIdFromRoute(
			appPathname(page.url.pathname),
			page.params.id as string | undefined,
		);
		presentedRunRouteId = trackPresentedRunRoute({
			presentedRunId: presentedRunRouteId,
			routeRunId: routeWorkflowRunId ?? pendingRunId,
			target,
		});
		const decision = reduceFocusedConversationRoute(focusedRouteSyncState, {
			routeKey,
			target,
			routeChatId,
			routeRunId: routeWorkflowRunId,
			routeIsInternal: chatNavigation.hasInternalRouteEcho({
				chatId: routeChatId,
				runId: routeWorkflowRunId,
			}),
			internalRouteKey: chatNavigation.pendingInternalRouteKey,
			pendingChatTarget: chatNavigation.pendingChatTarget,
			externalRoutePending: pendingExternalRunId !== null,
			runRouteReady: workflows.ownerReady,
		});
		focusedRouteSyncState = decision.state;
		const targetToSync = decision.target;
		if (!targetToSync) {
			const vacation =
				target === null && pendingExternalRunId === null
					? removedPresentedRunRoute({
							snapshot,
							currentWindowId,
							isMobile,
							presentedRunId: presentedRunRouteId,
							routeRunId: routeWorkflowRunId,
							pendingRunId,
						})
					: null;
			if (vacation === null) return;
			presentedRunRouteId = null;
			untrack(() => {
				void chatNavigation.vacateWorkflowRunRoute({
					holdPresentation: vacation === 'hold-presentation',
				});
			});
			return;
		}
		untrack(() => {
			if (targetToSync.kind === 'chat') {
				void chatNavigation.synchronizeFocusedChat(targetToSync.chatId);
			} else {
				void chatNavigation.synchronizeFocusedWorkflowRun(
					targetToSync.runId,
					navigateToWorkflowRunRoute,
				);
			}
		});
	});

	$effect(() => {
		const selected = sessions.selectedChat;
		if (!selected || selected.status === 'draft') return;
		const chatId = selected.id;
		untrack(() => sessions.rememberSelectedChat(chatId));
	});
}
