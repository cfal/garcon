import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { EditorPresentationSettings } from './code-editor-controller.svelte.js';
import { booleanPreference, type PreferenceDefinition } from '$lib/utils/preference-definition.js';

const DEFAULT_MARKDOWN_VIEWER_FONT_SIZE = '12';

function parseMarkdownViewerFontSize(value: unknown): string {
	return typeof value === 'string' ? value : DEFAULT_MARKDOWN_VIEWER_FONT_SIZE;
}

export const EDITOR_PREFERENCE_DEFINITIONS = [
	booleanPreference('codeEditorWordWrap', false),
	booleanPreference('textEditorWordWrap', true),
	booleanPreference('textEditorLineNumbers', false),
	booleanPreference('codeEditorVimMode', false),
	booleanPreference('codeEditorLineNumbers', true),
	{
		key: 'markdownViewerFontSize',
		parse: parseMarkdownViewerFontSize,
	} satisfies PreferenceDefinition<'markdownViewerFontSize', string>,
] as const satisfies readonly PreferenceDefinition[];

export function sourceEditorSettings(
	settings: LocalSettingsStore,
	text = false,
): Omit<EditorPresentationSettings, 'editorThemeId'> {
	return {
		text,
		wordWrap: text ? settings.textEditorWordWrap : settings.codeEditorWordWrap,
		showLineNumbers: text ? settings.textEditorLineNumbers : settings.codeEditorLineNumbers,
		fontSize: Number.parseInt(settings.codeEditorFontSize, 10) || 12,
		vimMode: settings.codeEditorVimMode,
	};
}
