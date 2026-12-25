import {
	sanitizeGlobalShortcutOverrides,
	type GlobalShortcutOverrides,
} from './global-shortcuts.js';
import { booleanPreference, choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

export const WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MIN_PX = -2;
export const WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MAX_PX = 6;

const DEFAULT_TITLEBAR_HEIGHT_DELTA_PX = 0;

function parseWorkspaceWindowTitlebarHeightDeltaPx(value: unknown): number {
	if (typeof value !== 'number' || !Number.isFinite(value)) {
		return DEFAULT_TITLEBAR_HEIGHT_DELTA_PX;
	}
	return Math.min(
		WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MAX_PX,
		Math.max(WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MIN_PX, Math.round(value)),
	);
}

export const FORK_OPEN_PLACEMENT_VALUES = ['split-auto', 'split-right', 'split-below', 'replace'] as const;
export type ForkOpenPlacementPreference = (typeof FORK_OPEN_PLACEMENT_VALUES)[number];

export function isForkOpenPlacement(value: unknown): value is ForkOpenPlacementPreference {
	return (
		typeof value === 'string' &&
		FORK_OPEN_PLACEMENT_VALUES.includes(value as ForkOpenPlacementPreference)
	);
}

export const WORKSPACE_PREFERENCE_DEFINITIONS = [
	booleanPreference('highlightActiveWindow', true),
	{
		key: 'workspaceWindowTitlebarHeightDeltaPx',
		parse: parseWorkspaceWindowTitlebarHeightDeltaPx,
	} satisfies PreferenceDefinition<'workspaceWindowTitlebarHeightDeltaPx', number>,
	choicePreference('forkOpenPlacement', isForkOpenPlacement, 'split-auto'),
	booleanPreference('swapDraggedOpenChats', true),
	{
		key: 'globalShortcuts',
		parse: sanitizeGlobalShortcutOverrides,
	} satisfies PreferenceDefinition<'globalShortcuts', GlobalShortcutOverrides>,
] as const satisfies readonly PreferenceDefinition[];
