import { COMPOSER_STATUS_BAR_DEFAULTS } from './composer-status-bar.js';
import type { ComposerInputMode } from './markdown-input.js';
import { normalizeSnippetTrigger } from './snippet-trigger.js';
import {
	booleanPreference,
	choicePreference,
	type PreferenceDefinition,
} from '$lib/utils/preference-definition.js';

export const MOBILE_SEND_KEY_VALUES = ['none', 'shift-enter', 'enter'] as const;
export type MobileSendKey = (typeof MOBILE_SEND_KEY_VALUES)[number];

export function isMobileSendKey(value: unknown): value is MobileSendKey {
	return typeof value === 'string' && (MOBILE_SEND_KEY_VALUES as readonly string[]).includes(value);
}

export const COMPOSER_PREFERENCE_DEFINITIONS = [
	booleanPreference(
		'composerStatusBarProjectPath',
		COMPOSER_STATUS_BAR_DEFAULTS.composerStatusBarProjectPath,
	),
	booleanPreference(
		'composerStatusBarGitBranch',
		COMPOSER_STATUS_BAR_DEFAULTS.composerStatusBarGitBranch,
	),
	booleanPreference('composerStatusBarCommit', COMPOSER_STATUS_BAR_DEFAULTS.composerStatusBarCommit),
	booleanPreference(
		'composerStatusBarAlwaysShowScheduledTasks',
		COMPOSER_STATUS_BAR_DEFAULTS.composerStatusBarAlwaysShowScheduledTasks,
	),
	booleanPreference('modelControlsLeft', true),
	{
		key: 'composerInputMode',
		parse: (value: unknown): ComposerInputMode => (value === 'source' ? 'source' : 'formatted'),
	} satisfies PreferenceDefinition<'composerInputMode', ComposerInputMode>,
	booleanPreference('sendByShiftEnter', false),
	choicePreference('mobileSendKey', isMobileSendKey, 'none'),
	booleanPreference('steerWithCtrlEnter', true),
	{
		key: 'snippetTrigger',
		parse: normalizeSnippetTrigger,
	} satisfies PreferenceDefinition<'snippetTrigger', string>,
] as const satisfies readonly PreferenceDefinition[];
