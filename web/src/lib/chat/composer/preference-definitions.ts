import { COMPOSER_STATUS_BAR_DEFAULTS } from './composer-status-bar.js';
import type { ComposerInputMode } from './markdown-input.js';
import { normalizeSnippetTrigger } from './snippet-trigger.js';
import { booleanPreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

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
	booleanPreference('mobileSendByShiftEnter', true),
	booleanPreference('steerWithCtrlEnter', true),
	{
		key: 'snippetTrigger',
		parse: normalizeSnippetTrigger,
	} satisfies PreferenceDefinition<'snippetTrigger', string>,
] as const satisfies readonly PreferenceDefinition[];
