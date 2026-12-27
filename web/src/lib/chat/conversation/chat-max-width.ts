import type { ChatMaxWidth } from './preference-definitions.js';
import { cn } from '$lib/utils/cn';

export const CHAT_FEED_CONTENT_BASE_CLASS = 'flex w-full flex-col gap-2 sm:gap-3';

export const CHAT_DOCK_SHELL_BASE_CLASS = 'flex-shrink-0';

export const CHAT_DOCK_SURFACE_CLASS =
	'overflow-hidden rounded-2xl border border-border bg-card shadow-sm';

const CHAT_CONSTRAINED_OUTER_GUTTER_CLASS =
	'px-2 lg:px-[clamp(0.5rem,3%,1.5rem)]';
const CHAT_CONSTRAINED_FEED_INSET_CLASS =
	'px-[clamp(0.5rem,3%,1.3125rem)] lg:px-[clamp(0.5rem,3%,1.25rem)]';

export const CHAT_MAX_WIDTH_FEED_VIEWPORT_CLASS: Record<ChatMaxWidth, string> = {
	none: 'lg:px-0',
	large: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
	medium: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
	small: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
};

export const CHAT_MAX_WIDTH_FEED_CONTENT_CLASS: Record<ChatMaxWidth, string> = {
	none: 'px-4 lg:px-5',
	large: cn(CHAT_CONSTRAINED_FEED_INSET_CLASS, 'lg:mx-auto lg:max-w-5xl'),
	medium: cn(CHAT_CONSTRAINED_FEED_INSET_CLASS, 'lg:mx-auto lg:max-w-4xl'),
	small: cn(CHAT_CONSTRAINED_FEED_INSET_CLASS, 'lg:mx-auto lg:max-w-3xl'),
};

export const CHAT_MAX_WIDTH_DOCK_SHELL_CLASS: Record<ChatMaxWidth, string> = {
	none: 'px-2 lg:px-3',
	large: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
	medium: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
	small: CHAT_CONSTRAINED_OUTER_GUTTER_CLASS,
};

export const CHAT_MAX_WIDTH_COMPOSER_SPACING_CLASS: Record<ChatMaxWidth, string> = {
	none: 'pb-[max(calc(var(--spacing)*2),var(--desktop-safe-area-inset-bottom,0px))]',
	large: 'pb-[max(calc(var(--spacing)*2),var(--desktop-safe-area-inset-bottom,0px))] lg:pb-[max(calc(var(--spacing)*4),var(--desktop-safe-area-inset-bottom,0px))]',
	medium: 'pb-[max(calc(var(--spacing)*2),var(--desktop-safe-area-inset-bottom,0px))] lg:pb-[max(calc(var(--spacing)*4),var(--desktop-safe-area-inset-bottom,0px))]',
	small: 'pb-[max(calc(var(--spacing)*2),var(--desktop-safe-area-inset-bottom,0px))] lg:pb-[max(calc(var(--spacing)*4),var(--desktop-safe-area-inset-bottom,0px))]',
};

export const CHAT_MAX_WIDTH_DOCK_FRAME_CLASS: Record<ChatMaxWidth, string> = {
	none: '',
	large: 'lg:mx-auto lg:max-w-5xl',
	medium: 'lg:mx-auto lg:max-w-4xl',
	small: 'lg:mx-auto lg:max-w-3xl',
};

export function chatDockFrameClass(chatMaxWidth: ChatMaxWidth): string {
	return cn('w-full', CHAT_MAX_WIDTH_DOCK_FRAME_CLASS[chatMaxWidth]);
}
