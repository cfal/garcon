import {
	booleanPreference,
	choicePreference,
	type PreferenceDefinition,
} from '$lib/utils/preference-definition.js';

export const COMPLETION_SOUND_MODE_VALUES = ['off', 'default', 'custom'] as const;
export type CompletionSoundMode = (typeof COMPLETION_SOUND_MODE_VALUES)[number];

const COMPLETION_SOUND_VISIBILITY_VALUES = ['always', 'unfocused'] as const;
export type CompletionSoundVisibility = (typeof COMPLETION_SOUND_VISIBILITY_VALUES)[number];

const DEFAULT_COMPLETION_SOUND_VOLUME = 0.7;

function isCompletionSoundMode(value: unknown): value is CompletionSoundMode {
	return (
		typeof value === 'string' &&
		COMPLETION_SOUND_MODE_VALUES.includes(value as CompletionSoundMode)
	);
}

function isCompletionSoundVisibility(value: unknown): value is CompletionSoundVisibility {
	return (
		typeof value === 'string' &&
		COMPLETION_SOUND_VISIBILITY_VALUES.includes(value as CompletionSoundVisibility)
	);
}

function parseCompletionSoundVolume(value: unknown): number {
	return typeof value === 'number' && Number.isFinite(value)
		? Math.min(1, Math.max(0, value))
		: DEFAULT_COMPLETION_SOUND_VOLUME;
}

export const NOTIFICATION_PREFERENCE_DEFINITIONS = [
	booleanPreference('browserNotifications', false),
	choicePreference('completionSoundMode', isCompletionSoundMode, 'off'),
	{
		key: 'completionSoundVolume',
		parse: parseCompletionSoundVolume,
	} satisfies PreferenceDefinition<'completionSoundVolume', number>,
	choicePreference('completionSoundVisibility', isCompletionSoundVisibility, 'unfocused'),
	{
		key: 'customCompletionSoundName',
		parse: (value: unknown): string | null => (typeof value === 'string' ? value : null),
	} satisfies PreferenceDefinition<'customCompletionSoundName', string | null>,
] as const satisfies readonly PreferenceDefinition[];
