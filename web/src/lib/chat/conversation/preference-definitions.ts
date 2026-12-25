import { booleanPreference, choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

const CHAT_MAX_WIDTH_VALUES = ['none', 'large', 'medium', 'small'] as const;
export type ChatMaxWidth = (typeof CHAT_MAX_WIDTH_VALUES)[number];

export function isChatMaxWidth(value: unknown): value is ChatMaxWidth {
	return typeof value === 'string' && CHAT_MAX_WIDTH_VALUES.includes(value as ChatMaxWidth);
}

export const CHAT_CONVERSATION_PREFERENCE_DEFINITIONS = [
	booleanPreference('allowDirectChats', false),
	choicePreference('chatMaxWidth', isChatMaxWidth, 'none'),
] as const satisfies readonly PreferenceDefinition[];
