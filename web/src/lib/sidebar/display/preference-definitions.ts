import { normalizeChatListDock, type ChatListDock } from '$lib/layout/desktop-layout.js';
import { parseChatItemLayout, type ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import {
	booleanPreference,
	choicePreference,
	type PreferenceDefinition,
} from '$lib/utils/preference-definition.js';
import { defaultSidebarDisplayPreferences } from './sidebar-display-options.js';
import {
	parseIdleDelegateVisibility,
	type IdleDelegateVisibility,
} from './sidebar-idle-delegated-chats.js';
import {
	normalizeSidebarGroupingFields,
	type SidebarGroupingSelection,
} from './sidebar-preferences.js';

export const SIDEBAR_INACTIVITY_DURATION_VALUES = [
	'2-days',
	'3-days',
	'4-days',
	'5-days',
	'1-week',
	'2-weeks',
	'1-month',
	'2-months',
	'3-months',
] as const;
export type SidebarInactivityDuration = (typeof SIDEBAR_INACTIVITY_DURATION_VALUES)[number];

export function isSidebarInactivityDuration(value: unknown): value is SidebarInactivityDuration {
	return (
		typeof value === 'string' &&
		SIDEBAR_INACTIVITY_DURATION_VALUES.includes(value as SidebarInactivityDuration)
	);
}

const SIDEBAR_SORT_MODE_VALUES = ['manual', 'recent'] as const;
export type SidebarSortMode = (typeof SIDEBAR_SORT_MODE_VALUES)[number];

function isSidebarSortMode(value: unknown): value is SidebarSortMode {
	return (
		typeof value === 'string' && SIDEBAR_SORT_MODE_VALUES.includes(value as SidebarSortMode)
	);
}

const defaults = defaultSidebarDisplayPreferences();

function parseSidebarChatItemLayout(value: unknown): ChatItemLayout {
	return parseChatItemLayout(value) ?? defaults.sidebarChatItemLayout;
}

export const SIDEBAR_DISPLAY_PREFERENCE_DEFINITIONS = [
	{
		key: 'chatListDock',
		parse: normalizeChatListDock,
	} satisfies PreferenceDefinition<'chatListDock', ChatListDock>,
	booleanPreference('chatListAutohide', defaults.chatListAutohide),
	booleanPreference('fullscreenCoversSidebar', defaults.fullscreenCoversSidebar),
	booleanPreference('collapseDelegatedChatsByDefault', defaults.collapseDelegatedChatsByDefault),
	{
		key: 'sidebarGroupingFields',
		parse: normalizeSidebarGroupingFields,
	} satisfies PreferenceDefinition<'sidebarGroupingFields', SidebarGroupingSelection[]>,
	booleanPreference('sidebarNestDelegatedChats', defaults.sidebarNestDelegatedChats),
	booleanPreference('sidebarSeparateArchivedBranches', defaults.sidebarSeparateArchivedBranches),
	booleanPreference('sidebarHideIdleDelegatedChats', defaults.sidebarHideIdleDelegatedChats),
	{
		key: 'sidebarIdleDelegateVisibility',
		parse: parseIdleDelegateVisibility,
	} satisfies PreferenceDefinition<'sidebarIdleDelegateVisibility', IdleDelegateVisibility>,
	choicePreference(
		'sidebarInactivityDuration',
		isSidebarInactivityDuration,
		defaults.sidebarInactivityDuration,
	),
	booleanPreference('sidebarGroupNestedProjectPaths', defaults.sidebarGroupNestedProjectPaths),
	{
		key: 'sidebarChatItemLayout',
		parse: parseSidebarChatItemLayout,
	} satisfies PreferenceDefinition<'sidebarChatItemLayout', ChatItemLayout>,
	booleanPreference('sidebarShowProjectPath', defaults.sidebarShowProjectPath),
	choicePreference('sidebarSortMode', isSidebarSortMode, 'recent'),
] as const satisfies readonly PreferenceDefinition[];
