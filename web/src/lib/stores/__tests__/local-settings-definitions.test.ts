import { flushSync } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { observeSetting } from './observe-setting.svelte.js';
import {
	createLocalSettingsStore,
	LOCAL_SETTING_DEFINITIONS,
	type LocalSettingsSnapshot,
	LocalSettingsStore,
} from '../local-settings.svelte.ts';

type PreferenceValue = LocalSettingsSnapshot[keyof LocalSettingsSnapshot];

interface PreferenceSample {
	default: PreferenceValue;
	valid: PreferenceValue;
	invalid: unknown;
}

const BOARD_ID = '11111111-1111-4111-8111-111111111111';
const COLUMN_ID = '22222222-2222-4222-8222-222222222222';

const SAMPLES = {
	themePreference: {
		default: { mode: 'system', lightThemeId: 'phosphor-light', darkThemeId: 'phosphor-dark' },
		valid: { mode: 'fixed', themeId: 'classic-dark' },
		invalid: { mode: 'fixed', themeId: 'unknown' },
	},
	terminalAppearance: { default: false, valid: true, invalid: 'true' },
	uiZoom: { default: '100', valid: '85', invalid: '100%' },
	displayDensity: { default: 'default', valid: 'compact', invalid: 'dense' },
	interfaceFont: { default: 'default', valid: 'inter', invalid: 'serif' },
	interfaceFontSize: { default: 'default', valid: '16', invalid: 16 },
	chatListFont: { default: 'default', valid: 'inter', invalid: 'serif' },
	chatListFontSize: { default: 'default', valid: '16', invalid: null },
	chatFeedFont: { default: 'default', valid: 'inter', invalid: 42 },
	chatFeedFontSize: { default: 'default', valid: '16', invalid: [] },
	chatCodeFont: { default: 'default', valid: 'jetbrains-mono', invalid: 'inter' },
	chatCodeFontSize: { default: 'default', valid: '18', invalid: '-1' },
	chatOutputFont: { default: 'default', valid: 'source-serif-4', invalid: 'serif' },
	chatOutputFontSize: { default: 'default', valid: '18', invalid: {} },
	codeEditorFont: { default: 'default', valid: 'source-code-pro', invalid: 'system-sans' },
	codeEditorFontSize: { default: 'default', valid: '14', invalid: 14 },
	expandedEditorFont: { default: 'default', valid: 'roboto', invalid: 'roboto-mono' },
	expandedEditorFontSize: { default: 'default', valid: '15', invalid: '15px' },
	codeDiffFont: { default: 'default', valid: 'ibm-plex-mono', invalid: 'system-serif' },
	gitDiffFontSize: { default: 'default', valid: '13', invalid: true },
	terminalFont: { default: 'default', valid: 'departure-mono', invalid: 'arimo' },
	terminalFontSize: { default: 'default', valid: '18', invalid: '-1' },
	overlayBackdropEffects: { default: true, valid: false, invalid: 'true' },
	highlightActiveWindow: { default: true, valid: false, invalid: 'true' },
	collapseDelegatedChatsByDefault: { default: true, valid: false, invalid: null },
	autoExpandTools: { default: false, valid: true, invalid: 1 },
	combineToolUseMessages: { default: true, valid: false, invalid: 'false' },
	alwaysExpandCliMessages: { default: false, valid: true, invalid: 0 },
	showThinking: { default: false, valid: true, invalid: {} },
	allowDirectChats: { default: false, valid: true, invalid: [] },
	reduceMotion: { default: false, valid: true, invalid: 'true' },
	modelControlsLeft: { default: true, valid: false, invalid: 'true' },
	composerStatusBarProjectPath: { default: true, valid: false, invalid: 'true' },
	composerStatusBarGitBranch: { default: true, valid: false, invalid: 'true' },
	composerStatusBarCommit: { default: true, valid: false, invalid: 'true' },
	composerStatusBarAlwaysShowScheduledTasks: { default: false, valid: true, invalid: 'true' },
	autoScrollToBottom: { default: true, valid: false, invalid: 'true' },
	sendByShiftEnter: { default: false, valid: true, invalid: 'true' },
	mobileSendKey: { default: 'none', valid: 'shift-enter', invalid: 'always' },
	composerInputMode: { default: 'formatted', valid: 'source', invalid: 'automatic' },
	steerWithCtrlEnter: { default: true, valid: false, invalid: 'true' },
	snippetTrigger: { default: ';;', valid: '!!', invalid: ';' },
	chatMaxWidth: { default: 'none', valid: 'medium', invalid: 'unbounded' },
	userMessageAlignment: { default: 'left', valid: 'right', invalid: 'center' },
	autoHideChatScrollbar: { default: true, valid: false, invalid: 'true' },
	inlineImageThumbnailSize: { default: 'medium', valid: 'large', invalid: 'unbounded' },
	imageCacheSizeMiB: { default: 64, valid: 32, invalid: 9 },
	inlineMermaidThumbnailSize: { default: 'medium', valid: 'small', invalid: 960 },
	workspaceWindowTitlebarHeightDeltaPx: { default: 0, valid: -2, invalid: '6' },
	mobileNavigationExtras: { default: [], valid: ['terminal', 'browser'], invalid: 'browser' },
	sidebarWidth: { default: 320, valid: 360, invalid: -5 },
	chatListDock: { default: 'left', valid: 'right', invalid: 'middle' },
	chatListAutohide: { default: false, valid: true, invalid: 'true' },
	fullscreenCoversSidebar: { default: true, valid: false, invalid: 'true' },
	sidebarGroupingFields: {
		default: [
			{ field: 'executor', enabled: false },
			{ field: 'project', enabled: false },
			{ field: 'activity', enabled: false },
			{ field: 'status', enabled: false },
		],
		valid: [
			{ field: 'executor', enabled: true },
			{ field: 'project', enabled: false },
			{ field: 'activity', enabled: false },
			{ field: 'status', enabled: false },
		],
		invalid: 'project',
	},
	sidebarNestDelegatedChats: { default: true, valid: false, invalid: 'true' },
	sidebarSeparateArchivedBranches: { default: true, valid: false, invalid: 'true' },
	sidebarHideIdleDelegatedChats: { default: true, valid: false, invalid: 'true' },
	sidebarIdleDelegateVisibility: { default: 'unread-errors', valid: 'never', invalid: 'invalid' },
	sidebarInactivityDuration: { default: '3-days', valid: '1-week', invalid: '6-days' },
	sidebarGroupNestedProjectPaths: { default: false, valid: true, invalid: 'true' },
	sidebarChatItemLayout: { default: 'single-line', valid: 'compact', invalid: 'condensed' },
	sidebarShowProjectPath: { default: false, valid: true, invalid: 'true' },
	selectedChatBoardId: { default: null, valid: BOARD_ID, invalid: 'invalid' },
	chatBoardItemLayout: { default: null, valid: 'detailed', invalid: 'wide' },
	chatBoardActiveColumnByBoardId: {
		default: {},
		valid: { [BOARD_ID]: COLUMN_ID },
		invalid: [],
	},
	sidebarSortMode: { default: 'recent', valid: 'manual', invalid: 'chronological' },
	sidebarSearchResultSort: { default: 'relevance', valid: 'activity', invalid: 'oldest' },
	textEditorWordWrap: { default: true, valid: false, invalid: 'true' },
	textEditorLineNumbers: { default: false, valid: true, invalid: 'true' },
	codeEditorWordWrap: { default: false, valid: true, invalid: 'true' },
	codeEditorVimMode: { default: false, valid: true, invalid: 'true' },
	codeEditorLineNumbers: { default: true, valid: false, invalid: 'true' },
	markdownViewerFontSize: { default: '12', valid: '14', invalid: 14 },
	textEditorOpenPlacement: { default: 'same-window', valid: 'new-window', invalid: 'floating' },
	imageViewerOpenPlacement: { default: 'same-window', valid: 'dialog', invalid: 'retired-value' },
	markdownViewerOpenPlacement: { default: 'same-window', valid: 'new-window', invalid: 42 },
	forkOpenPlacement: { default: 'split-auto', valid: 'split-below', invalid: 'sideways' },
	swapDraggedOpenChats: { default: true, valid: false, invalid: 'true' },
	hiddenToolTypes: {
		default: [],
		valid: [
			'bash-tool-use',
			'write-stdin-tool-use',
			'claude-monitor-tool-use',
			'fx-shell-tool-use',
			'fx-monitor-tool-use',
		],
		invalid: 'bash-tool-use',
	},
	globalShortcuts: {
		default: {},
		valid: { 'delete-chat': { key: 'x', ctrl: true } },
		invalid: 'x',
	},
	browserNotifications: { default: false, valid: true, invalid: 'true' },
	completionSoundMode: { default: 'off', valid: 'custom', invalid: 'loud' },
	completionSoundVolume: { default: 0.7, valid: 0.45, invalid: 'loud' },
	completionSoundVisibility: { default: 'unfocused', valid: 'always', invalid: 'sometimes' },
	customCompletionSoundName: { default: null, valid: 'done.ogg', invalid: 42 },
} satisfies Record<keyof LocalSettingsSnapshot, PreferenceSample>;

function openStore(stored: Record<string, unknown> | null): LocalSettingsStore {
	localStorage.clear();
	if (stored !== null) {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify(stored));
	}
	return createLocalSettingsStore();
}

function storedSettings(): Record<string, unknown> {
	const raw = localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings);
	return raw === null ? {} : (JSON.parse(raw) as Record<string, unknown>);
}

describe('local setting definitions', () => {
	beforeEach(() => {
		localStorage.clear();
	});

	it('defines every preference exactly once', () => {
		const keys = LOCAL_SETTING_DEFINITIONS.map(({ key }) => key);
		expect(new Set(keys).size).toBe(keys.length);
	});

	it('stores exactly the defined preferences under the same storage key', () => {
		const store = openStore(null);
		store.save();
		expect(Object.keys(storedSettings())).toEqual(LOCAL_SETTING_DEFINITIONS.map(({ key }) => key));
		store.destroy();
	});

	it('keeps directly assigned live values in snapshots and saved settings', () => {
		const store = openStore(null);
		try {
			store.hiddenToolTypes = ['grep-tool-use'];
			expect(store.hiddenToolTypes).toEqual(['grep-tool-use']);
			expect(store.snapshot().hiddenToolTypes).toEqual(['grep-tool-use']);
			store.sidebarWidth = -5;
			expect(store.sidebarWidth).toBe(-5);
			expect(store.snapshot().sidebarWidth).toBe(-5);
			store.save();
			expect(storedSettings().hiddenToolTypes).toEqual(['grep-tool-use']);
			expect(storedSettings().sidebarWidth).toBe(-5);
		} finally {
			store.destroy();
		}
	});

	it('supports getter spies on preference accessors', () => {
		const store = openStore(null);
		const sidebarWidth = vi.spyOn(store, 'sidebarWidth', 'get').mockReturnValue(400);
		try {
			expect(store.sidebarWidth).toBe(400);
			expect(sidebarWidth).toHaveBeenCalledTimes(1);
		} finally {
			sidebarWidth.mockRestore();
			store.destroy();
		}
	});

	it('supports subclass field overrides and super preference accessors', () => {
		class OverriddenSettingsStore extends LocalSettingsStore {
			override sidebarWidth = 360;

			baseSidebarWidth(): number {
				return super.sidebarWidth;
			}
		}

		const store = new OverriddenSettingsStore();
		try {
			expect(store.sidebarWidth).toBe(360);
			expect(store.baseSidebarWidth()).toBe(320);
			store.sidebarWidth = 400;
			expect(store.baseSidebarWidth()).toBe(320);
			expect(store.snapshot().sidebarWidth).toBe(400);
		} finally {
			store.destroy();
		}
	});

	it.each(LOCAL_SETTING_DEFINITIONS)(
		'keeps $key in a reactive cell of its own',
		(definition) => {
			const store = openStore(null);
			const others = LOCAL_SETTING_DEFINITIONS.filter(({ key }) => key !== definition.key);
			let ownReads = 0;
			let otherReads = 0;
			const stopOwn = observeSetting(
				() => store[definition.key],
				() => {
					ownReads += 1;
				},
			);
			const stopOthers = observeSetting(
				() => others.map(({ key }) => store[key]),
				() => {
					otherReads += 1;
				},
			);
			try {
				flushSync();
				expect(ownReads).toBe(1);
				expect(otherReads).toBe(1);

				flushSync(() => store.set(definition.key, SAMPLES[definition.key].valid));

				expect(ownReads).toBe(2);
				expect(otherReads).toBe(1);
			} finally {
				stopOwn();
				stopOthers();
				store.destroy();
			}
		},
	);
});

describe.each(LOCAL_SETTING_DEFINITIONS)('preference $key', (definition) => {
	const { default: expectedDefault, valid, invalid } = SAMPLES[definition.key];

	beforeEach(() => {
		localStorage.clear();
	});

	it('starts at its default, which is also what a missing value parses to', () => {
		const store = openStore(null);
		try {
			expect(definition.parse(undefined)).toEqual(expectedDefault);
			expect(store[definition.key]).toEqual(expectedDefault);
			expect(store.snapshot()[definition.key]).toEqual(expectedDefault);
		} finally {
			store.destroy();
		}
	});

	it('restores a valid stored value', () => {
		const store = openStore({ [definition.key]: valid });
		try {
			expect(store[definition.key]).toEqual(valid);
			expect(store.snapshot()[definition.key]).toEqual(valid);
		} finally {
			store.destroy();
		}
	});

	it('falls back to its default for an invalid stored value', () => {
		const store = openStore({ [definition.key]: invalid });
		try {
			expect(store[definition.key]).toEqual(expectedDefault);
		} finally {
			store.destroy();
		}
	});

	it('falls back to its default when stored settings omit it', () => {
		const other = LOCAL_SETTING_DEFINITIONS.find(({ key }) => key !== definition.key);
		if (!other) throw new Error('expected another preference');
		const store = openStore({ [other.key]: SAMPLES[other.key].valid });
		try {
			expect(store.hadSavedSettingsOnLoad).toBe(true);
			expect(store[definition.key]).toEqual(expectedDefault);
		} finally {
			store.destroy();
		}
	});

	it('validates values passed to set', () => {
		const store = openStore(null);
		try {
			store.set(definition.key, valid);
			expect(store[definition.key]).toEqual(valid);
			expect(storedSettings()[definition.key]).toEqual(valid);

			store.set(definition.key, invalid as never);
			expect(store[definition.key]).toEqual(expectedDefault);
			expect(storedSettings()[definition.key]).toEqual(expectedDefault);
		} finally {
			store.destroy();
		}
	});
});
