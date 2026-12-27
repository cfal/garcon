import type { SidebarInactivityDuration, SidebarSortMode } from './preference-definitions.js';
import { DEFAULT_CHAT_LIST_DOCK, type ChatListDock } from '$lib/layout/desktop-layout.js';
import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import type { PinnedInsertPosition } from '$shared/settings';
import {
	DEFAULT_IDLE_DELEGATE_VISIBILITY,
	type IdleDelegateVisibility,
} from './sidebar-idle-delegated-chats';
import { defaultSidebarGroupingFields, type SidebarGroupingSelection } from './sidebar-preferences';

export interface SidebarDisplayOptions {
	groupingFields: readonly SidebarGroupingSelection[];
	nestDelegatedChats: boolean;
	collapseDelegatedChatsByDefault: boolean;
	separateArchivedBranches: boolean;
	hideIdleDelegatedChats: boolean;
	idleDelegateVisibility: IdleDelegateVisibility;
	inactivityDuration: SidebarInactivityDuration;
	groupNestedProjectPaths: boolean;
	chatItemLayout: ChatItemLayout;
	showProjectPath: boolean;
	chatFontScale: number;
	uiScale?: number;
	densityScale?: number;
	sortMode: SidebarSortMode;
	pinnedInsertPosition: PinnedInsertPosition;
}

export type SidebarRowSizing = Pick<
	SidebarDisplayOptions,
	'chatItemLayout' | 'showProjectPath' | 'chatFontScale' | 'uiScale' | 'densityScale'
>;

export type SidebarDisplaySection = 'overview' | 'grouping' | 'delegation' | 'position';

export interface SidebarDisplayPreferences {
	chatListDock: ChatListDock;
	chatListAutohide: boolean;
	fullscreenCoversSidebar: boolean;
	collapseDelegatedChatsByDefault: boolean;
	sidebarGroupingFields: SidebarGroupingSelection[];
	sidebarNestDelegatedChats: boolean;
	sidebarSeparateArchivedBranches: boolean;
	sidebarHideIdleDelegatedChats: boolean;
	sidebarIdleDelegateVisibility: IdleDelegateVisibility;
	sidebarInactivityDuration: SidebarInactivityDuration;
	sidebarGroupNestedProjectPaths: boolean;
	sidebarChatItemLayout: ChatItemLayout;
	sidebarShowProjectPath: boolean;
}

export function pickSidebarDisplayPreferences(
	settings: SidebarDisplayPreferences,
): SidebarDisplayPreferences {
	return {
		chatListDock: settings.chatListDock,
		chatListAutohide: settings.chatListAutohide,
		fullscreenCoversSidebar: settings.fullscreenCoversSidebar,
		collapseDelegatedChatsByDefault: settings.collapseDelegatedChatsByDefault,
		sidebarGroupingFields: settings.sidebarGroupingFields,
		sidebarNestDelegatedChats: settings.sidebarNestDelegatedChats,
		sidebarSeparateArchivedBranches: settings.sidebarSeparateArchivedBranches,
		sidebarHideIdleDelegatedChats: settings.sidebarHideIdleDelegatedChats,
		sidebarIdleDelegateVisibility: settings.sidebarIdleDelegateVisibility,
		sidebarInactivityDuration: settings.sidebarInactivityDuration,
		sidebarGroupNestedProjectPaths: settings.sidebarGroupNestedProjectPaths,
		sidebarChatItemLayout: settings.sidebarChatItemLayout,
		sidebarShowProjectPath: settings.sidebarShowProjectPath,
	};
}

export function defaultSidebarDisplayPreferences(
	preserveDesktopFrom?: SidebarDisplayPreferences,
): SidebarDisplayPreferences {
	return {
		chatListDock: preserveDesktopFrom?.chatListDock ?? DEFAULT_CHAT_LIST_DOCK,
		chatListAutohide: preserveDesktopFrom?.chatListAutohide ?? false,
		fullscreenCoversSidebar: preserveDesktopFrom?.fullscreenCoversSidebar ?? true,
		collapseDelegatedChatsByDefault: false,
		sidebarGroupingFields: defaultSidebarGroupingFields(),
		sidebarNestDelegatedChats: true,
		sidebarSeparateArchivedBranches: true,
		sidebarHideIdleDelegatedChats: true,
		sidebarIdleDelegateVisibility: DEFAULT_IDLE_DELEGATE_VISIBILITY,
		sidebarInactivityDuration: '3-days',
		sidebarGroupNestedProjectPaths: false,
		sidebarChatItemLayout: 'single-line',
		sidebarShowProjectPath: false,
	};
}

export function sidebarDisplayOptions(
	preferences: SidebarDisplayPreferences,
	ambient: Pick<
		SidebarDisplayOptions,
		'sortMode' | 'pinnedInsertPosition' | 'chatFontScale' | 'uiScale' | 'densityScale'
	>,
): SidebarDisplayOptions {
	return {
		groupingFields: preferences.sidebarGroupingFields,
		collapseDelegatedChatsByDefault: preferences.collapseDelegatedChatsByDefault,
		nestDelegatedChats: preferences.sidebarNestDelegatedChats,
		separateArchivedBranches: preferences.sidebarSeparateArchivedBranches,
		hideIdleDelegatedChats: preferences.sidebarHideIdleDelegatedChats,
		idleDelegateVisibility: preferences.sidebarIdleDelegateVisibility,
		inactivityDuration: preferences.sidebarInactivityDuration,
		groupNestedProjectPaths: preferences.sidebarGroupNestedProjectPaths,
		chatItemLayout: preferences.sidebarChatItemLayout,
		showProjectPath: preferences.sidebarShowProjectPath,
		...ambient,
	};
}

export const DEFAULT_SIDEBAR_DISPLAY_OPTIONS = sidebarDisplayOptions(
	defaultSidebarDisplayPreferences(),
	{ chatFontScale: 1, sortMode: 'recent', pinnedInsertPosition: 'top' },
);
