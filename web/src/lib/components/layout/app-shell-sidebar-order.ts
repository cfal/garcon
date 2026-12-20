import { sidebarEntries } from '$lib/sidebar/display/sidebar-workflow-rows';
import { untrack } from 'svelte';
import {
	getChatSessions,
	getWorkflowWorkspace,
	getExecutors,
	getLocalSettings,
	getMinuteClock,
	getNotifications,
	getRemoteSettings,
	getSidebarProjectCollapse,
	getSidebarSearch,
	setSidebarOrder,
} from '$lib/context';
import { reorderChat, sortChatOrder } from '$lib/api/chats';
import { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
import { hidesIdleDelegatedChats } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
import { sidebarOrderErrorMessage } from '../sidebar/sidebar-order-notifications';

export function createAppShellSidebarOrder(): SidebarOrderController {
	const sidebar = getWorkflowWorkspace().sidebar;
	const sessions = getChatSessions();
	const executors = getExecutors();
	const localSettings = getLocalSettings();
	const minuteClock = getMinuteClock();
	const notifications = getNotifications();
	const remoteSettings = getRemoteSettings();
	const projectCollapse = getSidebarProjectCollapse();
	const sidebarSearch = getSidebarSearch();
	const controller = new SidebarOrderController({
		get input() {
			const pinnedInsertPosition = remoteSettings.snapshot?.ui?.pinnedInsertPosition ?? 'top';
			const groupingFields = localSettings.sidebarGroupingFields;
			const groupByActivity = groupingFields.some(
				({ field, enabled }) => field === 'activity' && enabled,
			);
			const nestDelegatedChats = localSettings.sidebarNestDelegatedChats;
			const hideIdleDelegatedChats = localSettings.sidebarHideIdleDelegatedChats;
			const matchingChatIds = sidebarSearch.activeQuery.trim()
				? new Set(sidebarSearch.filteredChats.map((chat) => chat.id))
				: undefined;
			const keepsSelectedChatListed =
				!matchingChatIds && hidesIdleDelegatedChats({ nestDelegatedChats, hideIdleDelegatedChats });
			return {
				...sidebarEntries(
					sessions.orderedChats,
					sidebar.snapshot,
					sidebarSearch.activeQuery,
					matchingChatIds,
					pinnedInsertPosition,
				),
				executorOrder: executors.executors.map((executor) => executor.id),
				groupingFields,
				nestDelegatedChats,
				separateArchivedBranches: localSettings.sidebarSeparateArchivedBranches,
				hideIdleDelegatedChats,
				idleDelegateVisibility: localSettings.sidebarIdleDelegateVisibility,
				selectedChatId: keepsSelectedChatListed ? sessions.selectedChatId : null,
				currentTime: groupByActivity
					? minuteClock.currentTime
					: untrack(() => minuteClock.currentTime),
				inactivityDuration: localSettings.sidebarInactivityDuration,
				sortMode: localSettings.sidebarSortMode,
				pinnedInsertPosition,
				isChatOptimisticallyArchived: (chatId: string) =>
					sessions.isChatOptimisticallyArchived(chatId),
				groupNestedProjectPaths: localSettings.sidebarGroupNestedProjectPaths,
				collapsedProjectKeys: projectCollapse.collapsedProjectKeys,
				expandedDelegationKeys: projectCollapse.expandedDelegationKeys,
				collapseDelegatedChatsByDefault: localSettings.collapseDelegatedChatsByDefault,
			};
		},
		write: reorderChat,
		refresh: async () => {
			const [chats, sharedOrder] = await Promise.all([
				sessions.refreshOrderSnapshot(),
				sidebar.refreshOrder(),
			]);
			return chats && sharedOrder;
		},
		sort: (sortKey) => sortChatOrder({ sortKey }),
		onError: (_error, outcome) => notifications.error(sidebarOrderErrorMessage(outcome)),
	});
	setSidebarOrder(controller);
	return controller;
}
