import { choicePreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

export type FileOpenPlacementPreference = 'same-window' | 'new-window' | 'dialog';
export const FILE_OPEN_PLACEMENT_VALUES = [
	'same-window',
	'new-window',
	'dialog',
] as const satisfies readonly FileOpenPlacementPreference[];

export function isFileOpenPlacement(value: unknown): value is FileOpenPlacementPreference {
	return (
		typeof value === 'string' &&
		FILE_OPEN_PLACEMENT_VALUES.includes(value as FileOpenPlacementPreference)
	);
}

export const FILE_SESSION_PREFERENCE_DEFINITIONS = [
	choicePreference('textEditorOpenPlacement', isFileOpenPlacement, 'same-window'),
	choicePreference('imageViewerOpenPlacement', isFileOpenPlacement, 'same-window'),
	choicePreference('markdownViewerOpenPlacement', isFileOpenPlacement, 'same-window'),
] as const satisfies readonly PreferenceDefinition[];
