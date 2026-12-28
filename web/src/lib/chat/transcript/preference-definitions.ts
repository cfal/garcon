import { booleanPreference, choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

export const USER_MESSAGE_ALIGNMENT_VALUES = ['left', 'right'] as const;
export type UserMessageAlignment = (typeof USER_MESSAGE_ALIGNMENT_VALUES)[number];

export function isUserMessageAlignment(value: unknown): value is UserMessageAlignment {
	return (
		typeof value === 'string' &&
		USER_MESSAGE_ALIGNMENT_VALUES.includes(value as UserMessageAlignment)
	);
}

export const INLINE_IMAGE_THUMBNAIL_SIZE_VALUES = ['small', 'medium', 'large', 'full'] as const;
export type InlineImageThumbnailSize = (typeof INLINE_IMAGE_THUMBNAIL_SIZE_VALUES)[number];

export function isInlineImageThumbnailSize(value: unknown): value is InlineImageThumbnailSize {
	return (
		typeof value === 'string' &&
		INLINE_IMAGE_THUMBNAIL_SIZE_VALUES.includes(value as InlineImageThumbnailSize)
	);
}

export const INLINE_MERMAID_THUMBNAIL_SIZE_VALUES = ['small', 'medium', 'large', 'full'] as const;
export type InlineMermaidThumbnailSize = (typeof INLINE_MERMAID_THUMBNAIL_SIZE_VALUES)[number];

export function isInlineMermaidThumbnailSize(value: unknown): value is InlineMermaidThumbnailSize {
	return (
		typeof value === 'string' &&
		INLINE_MERMAID_THUMBNAIL_SIZE_VALUES.includes(value as InlineMermaidThumbnailSize)
	);
}

export const CHAT_TRANSCRIPT_PREFERENCE_DEFINITIONS = [
	booleanPreference('autoExpandTools', false),
	booleanPreference('combineToolUseMessages', true),
	booleanPreference('alwaysExpandCliMessages', false),
	booleanPreference('showThinking', false),
	booleanPreference('autoScrollToBottom', true),
	choicePreference('userMessageAlignment', isUserMessageAlignment, 'left'),
	booleanPreference('autoHideChatScrollbar', true),
	choicePreference('inlineImageThumbnailSize', isInlineImageThumbnailSize, 'medium'),
	choicePreference('inlineMermaidThumbnailSize', isInlineMermaidThumbnailSize, 'medium'),
] as const satisfies readonly PreferenceDefinition[];
