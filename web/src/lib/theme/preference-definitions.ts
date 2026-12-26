import type { FontPreference } from './fonts.js';
import {
	parseDisplayDensityPreference,
	parseUiZoomPreference,
	type DisplayDensityPreference,
	type UiZoomPreference,
} from './display-scale.js';
import {
	TYPOGRAPHY_SURFACES,
	parseFontSizePreference,
	parseSurfaceFont,
	type FontSizePreference,
} from './typography.js';
import { parseThemePreference, type ThemePreference } from './themes.js';
import { booleanPreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

type Surface = (typeof TYPOGRAPHY_SURFACES)[number];
type TypographyPreferenceDefinition =
	| PreferenceDefinition<Surface['fontKey'], FontPreference>
	| PreferenceDefinition<Surface['sizeKey'], FontSizePreference>;

const TYPOGRAPHY_PREFERENCE_DEFINITIONS: readonly TypographyPreferenceDefinition[] =
	TYPOGRAPHY_SURFACES.flatMap(({ id, fontKey, sizeKey }) => [
		{
			key: fontKey,
			parse: (value: unknown) => parseSurfaceFont(id, value),
		},
		{
			key: sizeKey,
			parse: parseFontSizePreference,
		},
	]);

export const THEME_PREFERENCE_DEFINITIONS = [
	{
		key: 'themePreference',
		parse: parseThemePreference,
	} satisfies PreferenceDefinition<'themePreference', ThemePreference>,
	booleanPreference('terminalAppearance', false),
	{
		key: 'uiZoom',
		parse: parseUiZoomPreference,
	} satisfies PreferenceDefinition<'uiZoom', UiZoomPreference>,
	{
		key: 'displayDensity',
		parse: parseDisplayDensityPreference,
	} satisfies PreferenceDefinition<'displayDensity', DisplayDensityPreference>,
	...TYPOGRAPHY_PREFERENCE_DEFINITIONS,
] as const satisfies readonly PreferenceDefinition[];
