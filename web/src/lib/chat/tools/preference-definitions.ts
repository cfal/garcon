import type { PreferenceDefinition } from '$lib/utils/preference-definition.js';
import { normalizeHiddenToolTypes, type HideableToolType } from './hideable-tool-groups.js';

export const TOOL_VISIBILITY_PREFERENCE_DEFINITIONS = [
	{
		key: 'hiddenToolTypes',
		parse: normalizeHiddenToolTypes,
	} satisfies PreferenceDefinition<'hiddenToolTypes', HideableToolType[]>,
] as const satisfies readonly PreferenceDefinition[];
