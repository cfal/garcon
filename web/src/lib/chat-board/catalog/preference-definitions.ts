import {
	CHAT_BOARD_MAX_COUNT,
	isChatBoardColumnId,
	isChatBoardId,
} from '$shared/chat-boards';
import { parseChatItemLayout, type ChatItemLayout } from '$lib/layout/chat-item-layout.js';
import type { PreferenceDefinition } from '$lib/utils/preference-definition.js';

function parseChatBoardActiveColumns(value: unknown): Record<string, string> {
	if (!value || typeof value !== 'object' || Array.isArray(value)) return {};
	return Object.fromEntries(
		Object.entries(value)
			.filter(
				(entry): entry is [string, string] =>
					isChatBoardId(entry[0]) && isChatBoardColumnId(entry[1]),
			)
			.slice(-CHAT_BOARD_MAX_COUNT),
	);
}

export const CHAT_BOARD_PREFERENCE_DEFINITIONS = [
	{
		key: 'selectedChatBoardId',
		parse: (value: unknown): string | null => (isChatBoardId(value) ? value : null),
	} satisfies PreferenceDefinition<'selectedChatBoardId', string | null>,
	{
		key: 'chatBoardItemLayout',
		parse: parseChatItemLayout,
	} satisfies PreferenceDefinition<'chatBoardItemLayout', ChatItemLayout | null>,
	{
		key: 'chatBoardActiveColumnByBoardId',
		parse: parseChatBoardActiveColumns,
	} satisfies PreferenceDefinition<'chatBoardActiveColumnByBoardId', Record<string, string>>,
] as const satisfies readonly PreferenceDefinition[];
