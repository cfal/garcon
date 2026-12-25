import { booleanPreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

export const OVERLAY_PREFERENCE_DEFINITIONS = [
	booleanPreference('overlayBackdropEffects', true),
] as const satisfies readonly PreferenceDefinition[];
