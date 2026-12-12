import { untrack } from 'svelte';
import { page } from '$app/state';
import { appPathname } from '$lib/deployment/paths';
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
import { selectedWorkflowRunFromUrl } from '$lib/workflows/runs/workflow-run-link.js';
import { workflowOriginFromUrl } from '$lib/workflows/runs/workflow-origin-link.js';
import { workflowRunSurface } from '$lib/workspace/surface-types.js';
import { restoreChatIdForBareRoute, selectedChatIdFromRoute } from './app-shell-route';
import { shouldSynchronizeFocusedChat } from './app-shell-chat-navigation';
import type { AppShellChatNavigationController } from './app-shell-chat-navigation-controller.svelte.js';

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
	let handledOrigin: string | null = null;
	let handledWorkflowRun: string | null = null;
	let handledTicketLink: string | null = null;

	$effect(() => {
		const origin = routeOrigin;
		if (!origin || routeTicketId || routeWorkflowRunId) {
			handledOrigin = null;
			return;
		}
		const key = JSON.stringify(origin);
		if (handledOrigin === key) return;
		handledOrigin = key;
		untrack(() => {
			if (origin.kind === 'schedule') appShell.openScheduledPrompts(origin.scheduleId);
			else void workspace.openSingletonAsTab('pull-requests', workspace.currentWindowId).catch((error) =>
				notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()));
		});
	});

	$effect(() => {
		const id = routeWorkflowRunId;
		if (!id) {
			handledWorkflowRun = null;
			return;
		}
		if (id === handledWorkflowRun || !workflows.ownerReady || routeTicketId) return;
		handledWorkflowRun = id;
		untrack(() => {
			workflows.openRun(id);
			void workspace.openWorkflowSurface(workflowRunSurface(id)).catch((error) =>
				notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()));
		});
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
		const lastSelectedChatId = sessions.lastSelectedChatId;
		const target = restoreChatIdForBareRoute({
			pathname: appPathname(page.url.pathname),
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
		const currentWindowId = workspace.currentWindowId;
		const chatId = workspace.focusedChatId;
		if (
			!chatId ||
			!shouldSynchronizeFocusedChat({
				focusedWindowId: currentWindowId,
				focusedChatId: chatId,
				focusedChatExists: sessions.hasChat(chatId),
				selectedChatId: sessions.selectedChatId,
				pendingChatTarget: chatNavigation.pendingChatTarget,
				pendingWindowId: chatNavigation.pendingWindowId,
			})
		) {
			return;
		}
		untrack(() => void chatNavigation.synchronizeFocusedChat(chatId));
	});

	$effect(() => {
		const selected = sessions.selectedChat;
		if (!selected || selected.status === 'draft') return;
		const chatId = selected.id;
		untrack(() => sessions.rememberSelectedChat(chatId));
	});
}
