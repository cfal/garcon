import { CHAT_SEARCH_SORT_VALUES, type ChatSearchSort } from '$shared/chat-search';
import { choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

function isChatSearchSort(value: unknown): value is ChatSearchSort {
	return typeof value === 'string' && CHAT_SEARCH_SORT_VALUES.includes(value as ChatSearchSort);
}

export const SIDEBAR_SEARCH_PREFERENCE_DEFINITIONS = [
	choicePreference('sidebarSearchResultSort', isChatSearchSort, 'relevance'),
] as const satisfies readonly PreferenceDefinition[];
