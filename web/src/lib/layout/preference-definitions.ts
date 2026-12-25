import { normalizeMobileNavigationExtras, type MobileNavigationExtra } from './mobile-navigation.js';
import type { PreferenceDefinition } from '$lib/utils/preference-definition.js';

const DEFAULT_SIDEBAR_WIDTH = 320;

function parseSidebarWidth(value: unknown): number {
	if (typeof value === 'number' && Number.isFinite(value) && value > 0) return value;
	return DEFAULT_SIDEBAR_WIDTH;
}

export const LAYOUT_PREFERENCE_DEFINITIONS = [
	{
		key: 'mobileNavigationExtras',
		parse: normalizeMobileNavigationExtras,
	} satisfies PreferenceDefinition<'mobileNavigationExtras', MobileNavigationExtra[]>,
	{
		key: 'sidebarWidth',
		parse: parseSidebarWidth,
	} satisfies PreferenceDefinition<'sidebarWidth', number>,
] as const satisfies readonly PreferenceDefinition[];
