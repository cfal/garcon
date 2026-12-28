import {
	defaultSidebarGroupingFields,
	normalizeSidebarGroupingFields,
	type SidebarGroupingField,
} from '$lib/sidebar/display/sidebar-preferences';
import { flushSync } from 'svelte';
import { observeSetting } from './observe-setting.svelte.js';
import { beforeEach, describe, expect, it } from 'vitest';
import { createLocalSettingsStore } from '../local-settings.svelte.ts';
import { HIDEABLE_TOOL_GROUPS } from '$lib/chat/tools/hideable-tool-groups.js';
import {
	INLINE_IMAGE_THUMBNAIL_SIZE_VALUES,
	INLINE_MERMAID_THUMBNAIL_SIZE_VALUES,
	USER_MESSAGE_ALIGNMENT_VALUES,
} from '$lib/chat/transcript/preference-definitions.js';
import { IMAGE_CACHE_SIZE_MIB_VALUES } from '$lib/files/images/preference-definitions.js';
import { SIDEBAR_INACTIVITY_DURATION_VALUES } from '$lib/sidebar/display/preference-definitions.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { DEFAULT_THEME_PREFERENCE } from '$lib/theme/themes.js';
import { CHAT_BOARD_MAX_COUNT, type ChatBoard } from '$shared/chat-boards';
import { COMPOSER_STATUS_BAR_DEFAULTS } from '$lib/chat/composer/composer-status-bar.js';
import { DEFAULT_SIDEBAR_DISPLAY_OPTIONS } from '../../sidebar/display/sidebar-display-options';

function grouping(...fields: SidebarGroupingField[]) {
	return normalizeSidebarGroupingFields(fields.map((field) => ({ field, enabled: true })));
}

describe('LocalSettingsStore', () => {
	beforeEach(() => {
		localStorage.clear();
	});

	it('does not invalidate compound settings or persist an unchanged primitive', () => {
		const store = createLocalSettingsStore();
		let runs = 0;
		const readCompoundSettings = () => [
			store.sidebarGroupingFields,
			store.chatBoardActiveColumnByBoardId,
			store.globalShortcuts,
			store.hiddenToolTypes,
			store.themePreference,
		];
		const original = readCompoundSettings();
		const stop = observeSetting(readCompoundSettings, () => runs++);
		try {
			flushSync();
			flushSync(() => store.set('sidebarWidth', 320));
			expect(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)).toBeNull();
			flushSync(() => store.set('sidebarWidth', 360));
			expect(store.sidebarWidth).toBe(360);

			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ ...store.snapshot(), sidebarWidth: 400 }),
			);
			flushSync(() => window.dispatchEvent(new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				storageArea: localStorage,
			})));
			expect(store.sidebarWidth).toBe(400);
			expect(runs).toBe(1);
			readCompoundSettings().forEach((value, index) => expect(value).toBe(original[index]));
		} finally {
			stop();
			store.destroy();
		}
	});

	it.each([undefined, null, 'true', 1])('defaults delegated trees to expanded for %j', (value) => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ collapseDelegatedChatsByDefault: value }),
		);
		const store = createLocalSettingsStore();
		expect(store.collapseDelegatedChatsByDefault).toBe(false);
		store.destroy();
	});

	it('remembers opting into collapsed delegated trees', () => {
		const store = createLocalSettingsStore();
		expect(store.collapseDelegatedChatsByDefault).toBe(false);
		store.toggle('collapseDelegatedChatsByDefault');
		const restored = createLocalSettingsStore();
		expect(restored.collapseDelegatedChatsByDefault).toBe(true);
		store.destroy();
		restored.destroy();
	});

	it('applies only dialog-owned preferences against the latest settings', () => {
		const store = createLocalSettingsStore();
		store.set('sidebarNestDelegatedChats', false);
		const draft = store.snapshot();
		store.set('sidebarSortMode', 'manual');
		store.toggle('sidebarNestDelegatedChats');
		store.set('chatListFontSize', '16');
		store.setSidebarDisplay({
			...draft,
			chatListDock: 'right',
			chatListAutohide: true,
			fullscreenCoversSidebar: false,
			collapseDelegatedChatsByDefault: true,
			sidebarSeparateArchivedBranches: false,
			sidebarHideIdleDelegatedChats: false,
			sidebarIdleDelegateVisibility: 'never',
			sidebarGroupingFields: [
				{ field: 'status', enabled: false },
				{ field: 'project', enabled: true },
			],
			sidebarInactivityDuration: '1-week',
			sidebarGroupNestedProjectPaths: true,
			sidebarChatItemLayout: 'compact',
			sidebarShowProjectPath: true,
		});
		const restored = createLocalSettingsStore();
		expect(restored.snapshot()).toMatchObject({
			sidebarSortMode: 'manual',
			sidebarNestDelegatedChats: false,
			sidebarSeparateArchivedBranches: false,
			sidebarHideIdleDelegatedChats: false,
			sidebarIdleDelegateVisibility: 'never',
			chatListDock: 'right',
			chatListAutohide: true,
			fullscreenCoversSidebar: false,
			collapseDelegatedChatsByDefault: true,
			chatListFontSize: '16',
			sidebarInactivityDuration: '1-week',
			sidebarGroupNestedProjectPaths: true,
			sidebarChatItemLayout: 'compact',
			sidebarShowProjectPath: true,
		});
		expect(restored.sidebarGroupingFields).toEqual([
			{ field: 'status', enabled: false },
			{ field: 'project', enabled: true },
			{ field: 'executor', enabled: false },
			{ field: 'activity', enabled: false },
		]);
		store.destroy();
		restored.destroy();
	});

	it.each([
		[undefined, true],
		[null, true],
		['false', true],
		[0, true],
		[{}, true],
		[false, false],
	])('restores archive separation from %j as %s', (value, expected) => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarSeparateArchivedBranches: value }),
		);
		const store = createLocalSettingsStore();
		expect(store.sidebarSeparateArchivedBranches).toBe(expected);
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.separateArchivedBranches).toBe(true);
		store.destroy();
	});

	it.each([
		[undefined, true],
		[null, true],
		['false', true],
		[0, true],
		[{}, true],
		[false, false],
	])('restores idle delegate hiding from %j as %s', (value, expected) => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarHideIdleDelegatedChats: value }),
		);
		const store = createLocalSettingsStore();
		expect(store.sidebarHideIdleDelegatedChats).toBe(expected);
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.hideIdleDelegatedChats).toBe(true);
		store.destroy();
	});

	it.each([
		[undefined, 'unread-errors'],
		[false, 'unread-errors'],
		['invalid', 'unread-errors'],
		['never', 'never'],
		['unread', 'unread'],
	])('restores idle delegate visibility from %j as %s', (value, expected) => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarIdleDelegateVisibility: value }),
		);
		const store = createLocalSettingsStore();
		expect(store.sidebarIdleDelegateVisibility).toBe(expected);
		store.destroy();
	});

	it.each([false, true])('persists archive separation independently of nesting (%s)', (enabled) => {
		const store = createLocalSettingsStore();
		store.set('sidebarSeparateArchivedBranches', enabled);
		store.set('sidebarNestDelegatedChats', false);
		const restored = createLocalSettingsStore();
		expect(restored.sidebarSeparateArchivedBranches).toBe(enabled);
		restored.set('sidebarNestDelegatedChats', true);
		expect(restored.sidebarSeparateArchivedBranches).toBe(enabled);
		store.destroy();
		restored.destroy();
	});

	it('normalizes grouping fields immediately and before persistence through set', () => {
		const store = createLocalSettingsStore();
		expect(store.sidebarNestDelegatedChats).toBe(true);
		store.set('sidebarGroupingFields', [
			{ field: 'project', enabled: true },
			{ field: 'project', enabled: false },
		]);
		const expected = [
			{ field: 'project', enabled: true },
			{ field: 'executor', enabled: false },
			{ field: 'activity', enabled: false },
			{ field: 'status', enabled: false },
		];
		expect(store.sidebarGroupingFields).toEqual(expected);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!).sidebarGroupingFields,
		).toEqual(expected);
		store.destroy();
	});

	it('uses the grouping default when another tab writes broken settings', () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: false }));
		const store = createLocalSettingsStore();
		expect(store.combineToolUseMessages).toBe(false);
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, '{');
		window.dispatchEvent(new StorageEvent('storage', {
			key: LOCAL_STORAGE_KEYS.localSettings, newValue: '{', storageArea: localStorage,
		}));
		expect(store.combineToolUseMessages).toBe(true);
	});

	it.each([false, true])(
		'applies the grouping choice immediately and resets it on storage clear (%s)',
		(combined) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ combineToolUseMessages: combined }),
			);
			const store = createLocalSettingsStore();
			store.toggle('combineToolUseMessages');
			expect(store.combineToolUseMessages).toBe(!combined);
			const refreshed = createLocalSettingsStore();
			expect(refreshed.combineToolUseMessages).toBe(!combined);
			localStorage.clear();
			window.dispatchEvent(new StorageEvent('storage', { key: null, storageArea: localStorage }));
			expect(store.combineToolUseMessages).toBe(true);
			expect(refreshed.combineToolUseMessages).toBe(true);
			store.destroy();
			refreshed.destroy();
		},
	);

	it.each([undefined, null, 'false', 0, {}])(
		'defaults chat swapping on for a missing or malformed preference: %s',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ swapDraggedOpenChats: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.swapDraggedOpenChats).toBe(true);
			store.destroy();
		},
	);

	it('persists, synchronizes and resets the chat-swap opt-out', () => {
		const store = createLocalSettingsStore();
		store.toggle('swapDraggedOpenChats');
		const restored = createLocalSettingsStore();
		expect(restored.swapDraggedOpenChats).toBe(false);
		expect(restored.snapshot().swapDraggedOpenChats).toBe(false);
		store.set('swapDraggedOpenChats', true);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				storageArea: localStorage,
			}),
		);
		expect(restored.swapDraggedOpenChats).toBe(true);
		store.toggle('swapDraggedOpenChats');
		localStorage.clear();
		window.dispatchEvent(new StorageEvent('storage', { key: null, storageArea: localStorage }));
		expect(store.swapDraggedOpenChats).toBe(true);
		store.destroy();
		restored.destroy();
	});

	it.each([null, '', '{}', 'null', '[]', '42', '{invalid'])(
		'offers setup without usable saved preferences: %s',
		(raw) => {
			if (raw !== null) localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, raw);
			const store = createLocalSettingsStore();
			expect(store.hadSavedSettingsOnLoad).toBe(false);
			store.destroy();
		},
	);

	it('saves default preferences on dismissal without adding an onboarding flag', () => {
		const store = createLocalSettingsStore();
		store.save();
		const restored = createLocalSettingsStore();
		expect(restored.hadSavedSettingsOnLoad).toBe(true);
		expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toEqual(
			store.snapshot(),
		);
		expect(store.hadSavedSettingsOnLoad).toBe(false);
		store.destroy();
		restored.destroy();
	});

	it('recognizes existing preferences and captures freshness before early setting writes', () => {
		const store = createLocalSettingsStore();
		store.set('sidebarGroupingFields', grouping('executor', 'project'));
		expect(store.hadSavedSettingsOnLoad).toBe(false);
		const restored = createLocalSettingsStore();
		expect(restored.hadSavedSettingsOnLoad).toBe(true);
		expect(restored.sidebarGroupingFields).toEqual(grouping('executor', 'project'));
		store.destroy();
		restored.destroy();
	});

	it('normalizes and toggles mobile navigation extras', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ mobileNavigationExtras: ['browser', 'chat', 'terminal'] }),
		);
		const store = createLocalSettingsStore();
		expect(store.mobileNavigationExtras).toEqual(['terminal', 'browser']);
		store.setMobileNavigationExtraShown('workflows', true);
		store.setMobileNavigationExtraShown('terminal', false);
		expect(store.mobileNavigationExtras).toEqual(['workflows', 'browser']);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!).mobileNavigationExtras,
		).toEqual(['workflows', 'browser']);
		store.destroy();
	});

	it('defaults the item preferences independently of obsolete settings', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				composerStatusBarGitProjects: false,
				composerStatusBarNonGitProjects: true,
			}),
		);
		const store = createLocalSettingsStore();
		expect(store.hadSavedSettingsOnLoad).toBe(true);
		expect(store.composerStatusBarGitBranch).toBe(true);
		expect(store.composerStatusBarCommit).toBe(true);
		expect(store.composerStatusBarAlwaysShowScheduledTasks).toBe(false);
		store.save();
		const saved = JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!);
		expect(saved.composerStatusBarGitProjects).toBeUndefined();
		expect(saved.composerStatusBarNonGitProjects).toBeUndefined();
		store.destroy();
		const restored = createLocalSettingsStore();
		expect(restored.composerStatusBarGitBranch).toBe(true);
		restored.destroy();
	});

	const composerDefaults = { ...COMPOSER_STATUS_BAR_DEFAULTS, modelControlsLeft: true };
	it.each(
		Object.keys(composerDefaults) as (keyof typeof composerDefaults)[],
	)('persists, synchronizes, validates and resets %s independently', (key) => {
		const store = createLocalSettingsStore();
		const initial = composerDefaults[key];
		expect(store[key]).toBe(initial);
		store.toggle(key);
		const restored = createLocalSettingsStore();
		expect(restored[key]).toBe(!initial);
		const changed = JSON.stringify({ ...store.snapshot(), [key]: initial });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, changed);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: changed,
				storageArea: localStorage,
			}),
		);
		expect(restored[key]).toBe(initial);
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ [key]: 'invalid' }));
		const invalid = createLocalSettingsStore();
		expect(invalid[key]).toBe(initial);
		localStorage.clear();
		window.dispatchEvent(
			new StorageEvent('storage', { key: null, newValue: null, storageArea: localStorage }),
		);
		expect(restored.snapshot()).toMatchObject(composerDefaults);
		store.destroy();
		restored.destroy();
		invalid.destroy();
	});

	it.each([true, false, 'true', 1, null, [], {}])(
		'validates terminal appearance independently: %j',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ terminalAppearance: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.terminalAppearance).toBe(value === true);
			expect(store.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
			store.destroy();
		},
	);

	it('persists and synchronizes terminal appearance independently of the palette', () => {
		const store = createLocalSettingsStore();
		store.set('terminalAppearance', true);
		const restored = createLocalSettingsStore();
		expect(restored.terminalAppearance).toBe(true);
		expect(restored.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		const changed = JSON.stringify({ ...store.snapshot(), terminalAppearance: false });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, changed);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: changed,
				storageArea: localStorage,
			}),
		);
		expect(restored.terminalAppearance).toBe(false);
		expect(restored.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		store.destroy();
		restored.destroy();
	});

	it.each(['departure-mono', 'default', 'serif', null, true, [], {}])(
		'validates font preferences: %j',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({
					terminalAppearance: true,
					interfaceFont: value,
					chatCodeFont: value,
				}),
			);
			const store = createLocalSettingsStore();
			expect(store.interfaceFont).toBe(value === 'departure-mono' ? value : 'default');
			expect(store.chatCodeFont).toBe(store.interfaceFont);
			expect(store.terminalAppearance).toBe(true);
			store.destroy();
		},
	);

	it('persists and synchronizes fonts independently, including storage removal', () => {
		const store = createLocalSettingsStore();
		store.set('interfaceFont', 'departure-mono');
		const restored = createLocalSettingsStore();
		expect(restored.interfaceFont).toBe('departure-mono');
		expect(restored.chatCodeFont).toBe('default');
		store.set('chatCodeFont', 'departure-mono');
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				storageArea: localStorage,
			}),
		);
		expect(restored.chatCodeFont).toBe('departure-mono');
		expect(restored.terminalAppearance).toBe(false);
		expect(restored.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		localStorage.clear();
		window.dispatchEvent(new StorageEvent('storage', { key: null, storageArea: localStorage }));
		expect(restored.interfaceFont).toBe('default');
		expect(restored.chatCodeFont).toBe('default');
		store.destroy();
		restored.destroy();
	});

	it('defaults max chat width and file opening preferences', () => {
		const store = createLocalSettingsStore();

		expect(store.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		expect(store.chatListDock).toBe('left');
		expect(store.terminalAppearance).toBe(false);
		expect(store.chatListAutohide).toBe(false);
		expect(store.fullscreenCoversSidebar).toBe(true);
		expect(store.chatMaxWidth).toBe('none');
		expect(store.userMessageAlignment).toBe('left');
		expect(store.inlineImageThumbnailSize).toBe('medium');
		expect(store.imageCacheSizeMiB).toBe(64);
		expect(store.inlineMermaidThumbnailSize).toBe('medium');
		expect(store.overlayBackdropEffects).toBe(true);
		expect(store.highlightActiveWindow).toBe(true);
		expect(store.alwaysExpandCliMessages).toBe(false);
		expect(store.combineToolUseMessages).toBe(true);
		expect(store.allowDirectChats).toBe(false);
		expect(store.sidebarGroupingFields).toEqual(defaultSidebarGroupingFields());
		expect(store.sidebarNestDelegatedChats).toBe(true);
		expect(store.sidebarInactivityDuration).toBe('3-days');
		expect(store.sidebarGroupNestedProjectPaths).toBe(false);
		expect(store.sidebarChatItemLayout).toBe('single-line');
		expect(store.sidebarShowProjectPath).toBe(false);
		expect(store.selectedChatBoardId).toBeNull();
		expect(store.chatBoardItemLayout).toBeNull();
		expect(store.chatBoardActiveColumnByBoardId).toEqual({});
		expect(store.sidebarSortMode).toBe('recent');
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.groupingFields).toEqual(store.sidebarGroupingFields);
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.nestDelegatedChats).toBe(
			store.sidebarNestDelegatedChats,
		);
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.idleDelegateVisibility).toBe('unread-errors');
		expect(DEFAULT_SIDEBAR_DISPLAY_OPTIONS.sortMode).toBe(store.sidebarSortMode);
		expect(store.sidebarSearchResultSort).toBe('relevance');
		expect(store.reduceMotion).toBe(false);
		expect(store.composerStatusBarGitBranch).toBe(true);
		expect(store.textEditorOpenPlacement).toBe('same-window');
		expect(store.imageViewerOpenPlacement).toBe('same-window');
		expect(store.markdownViewerOpenPlacement).toBe('same-window');
		expect(store.forkOpenPlacement).toBe('split-auto');
		expect(store.terminalFontSize).toBe('default');
		expect(store.hiddenToolTypes).toEqual([]);
		expect(store.mobileNavigationExtras).toEqual([]);
		expect(store.steerWithCtrlEnter).toBe(true);
		expect(store.codeEditorVimMode).toBe(false);

		store.destroy();
	});

	it.each(USER_MESSAGE_ALIGNMENT_VALUES)('persists and restores %s user messages', (alignment) => {
		const store = createLocalSettingsStore();
		store.set('userMessageAlignment', alignment === 'left' ? 'right' : 'left');
		store.set('userMessageAlignment', alignment);
		expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
			userMessageAlignment: alignment,
		});
		const restored = createLocalSettingsStore();
		expect(restored.userMessageAlignment).toBe(alignment);
		expect(restored.snapshot().userMessageAlignment).toBe(alignment);
		store.destroy();
		restored.destroy();
	});

	it.each([undefined, 'center', 'RIGHT', '', null, 1, {}])(
		'defaults missing or malformed user message alignment %j to left',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ chatListDock: 'left', userMessageAlignment: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.userMessageAlignment).toBe('left');
			store.destroy();
		},
	);

	it.each(IMAGE_CACHE_SIZE_MIB_VALUES)('persists the %i MiB image cache budget', (size) => {
		const store = createLocalSettingsStore();
		if (size === store.imageCacheSizeMiB) store.set('imageCacheSizeMiB', 32);
		store.set('imageCacheSizeMiB', size);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ imageCacheSizeMiB: size });
		const restored = createLocalSettingsStore();
		expect(restored.imageCacheSizeMiB).toBe(size);
		store.destroy();
		restored.destroy();
	});

	it.each([0, -8, 9, 1024, '64', null, {}])('rejects invalid image cache budget %j', (size) => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ imageCacheSizeMiB: size }),
		);
		const store = createLocalSettingsStore();
		expect(store.imageCacheSizeMiB).toBe(64);
		store.destroy();
	});

	it.each(INLINE_IMAGE_THUMBNAIL_SIZE_VALUES)(
		'persists the %s inline image thumbnail limit',
		(size) => {
			const store = createLocalSettingsStore();
			if (size === store.inlineImageThumbnailSize) store.set('inlineImageThumbnailSize', 'small');
			store.set('inlineImageThumbnailSize', size);
			expect(
				JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
			).toMatchObject({ inlineImageThumbnailSize: size });
			const restored = createLocalSettingsStore();
			expect(restored.inlineImageThumbnailSize).toBe(size);
			store.destroy();
			restored.destroy();
		},
	);

	it.each(['unbounded', '', null, 960, {}, ['large']])(
		'rejects invalid stored thumbnail size %j',
		(size) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ inlineImageThumbnailSize: size }),
			);
			const store = createLocalSettingsStore();
			expect(store.inlineImageThumbnailSize).toBe('medium');
			store.destroy();
		},
	);

	it.each(INLINE_MERMAID_THUMBNAIL_SIZE_VALUES)(
		'persists the %s inline Mermaid thumbnail limit independently of image sizing',
		(size) => {
			const store = createLocalSettingsStore();
			if (size === store.inlineMermaidThumbnailSize) store.set('inlineMermaidThumbnailSize', 'small');
			store.set('inlineMermaidThumbnailSize', size);
			expect(
				JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
			).toMatchObject({ inlineMermaidThumbnailSize: size });
			const restored = createLocalSettingsStore();
			expect(restored.inlineMermaidThumbnailSize).toBe(size);
			expect(restored.inlineImageThumbnailSize).toBe('medium');
			store.destroy();
			restored.destroy();
		},
	);

	it.each(['unbounded', '', null, 960, {}, ['large']])(
		'rejects invalid stored Mermaid thumbnail size %j',
		(size) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ inlineMermaidThumbnailSize: size }),
			);
			const store = createLocalSettingsStore();
			expect(store.inlineMermaidThumbnailSize).toBe('medium');
			store.destroy();
		},
	);

	it.each([undefined, null, 'false', 0])(
		'defaults missing or invalid delegation nesting %j to enabled without grouping',
		(sidebarNestDelegatedChats) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ sidebarNestDelegatedChats }),
			);
			const store = createLocalSettingsStore();
			expect(store.sidebarNestDelegatedChats).toBe(true);
			expect(store.sidebarGroupingFields.filter((field) => field.enabled)).toEqual([]);
			store.destroy();
		},
	);

	it.each([false, true])('persists an explicit delegation nesting preference of %s', (enabled) => {
		const store = createLocalSettingsStore();
		store.set('sidebarNestDelegatedChats', enabled);
		const restored = createLocalSettingsStore();
		expect(restored.sidebarNestDelegatedChats).toBe(enabled);
		store.destroy();
		restored.destroy();
	});

	it('preserves explicitly saved sidebar grouping and manual order', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				sidebarGroupingFields: grouping('executor', 'activity', 'project'),
				sidebarSortMode: 'manual',
			}),
		);
		const store = createLocalSettingsStore();
		expect(store.sidebarGroupingFields).toEqual(grouping('executor', 'activity', 'project'));
		expect(store.sidebarSortMode).toBe('manual');
		store.destroy();
	});

	it('persists the Vim toggle', () => {
		const store = createLocalSettingsStore();
		store.set('codeEditorVimMode', true);
		const restored = createLocalSettingsStore();
		expect(restored.codeEditorVimMode).toBe(true);
		store.destroy();
		restored.destroy();
	});

	it.each(['source', 'formatted'] as const)(
		'defaults to Formatted and persists an explicit %s preference',
		(mode) => {
			const store = createLocalSettingsStore();
			expect(store.composerInputMode).toBe('formatted');
			store.set('composerInputMode', mode);
			const restored = createLocalSettingsStore();
			expect(restored.composerInputMode).toBe(mode);
			store.destroy();
			restored.destroy();
		},
	);

	it.each([undefined, 'automatic', '', null, true, {}])(
		'defaults missing or invalid composer mode %j to Formatted',
		(mode) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ composerInputMode: mode }),
			);
			const store = createLocalSettingsStore();
			expect(store.composerInputMode).toBe('formatted');
			store.destroy();
		},
	);

	it('ignores the unused language key in saved settings', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ language: 'fr', codeEditorVimMode: true }),
		);
		const store = createLocalSettingsStore();
		expect(store.codeEditorVimMode).toBe(true);
		expect(store.snapshot()).not.toHaveProperty('language');
		store.destroy();
	});

	it('persists and restores the active-window highlight toggle', () => {
		const store = createLocalSettingsStore();
		for (const enabled of [false, true]) {
			store.toggle('highlightActiveWindow');
			expect(store.highlightActiveWindow).toBe(enabled);
			expect(store.snapshot().highlightActiveWindow).toBe(enabled);
			const restored = createLocalSettingsStore();
			expect(restored.highlightActiveWindow).toBe(enabled);
			restored.destroy();
		}
		store.destroy();
	});

	it('enables the active-window highlight when saved settings omit the preference', () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ reduceMotion: true }));
		const store = createLocalSettingsStore();
		expect(store.highlightActiveWindow).toBe(true);
		expect(store.reduceMotion).toBe(true);
		store.destroy();
	});

	it.each(['true', 'false', 1, null, {}, []])(
		'rejects invalid stored active-window highlight %j',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ highlightActiveWindow: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.highlightActiveWindow).toBe(true);
			store.destroy();
		},
	);

	it('persists fullscreen sidebar coverage independently of auto-hide', () => {
		const store = createLocalSettingsStore();
		store.toggle('fullscreenCoversSidebar');
		store.set('chatListAutohide', true);
		expect(store.snapshot().fullscreenCoversSidebar).toBe(false);
		const restored = createLocalSettingsStore();
		expect(restored.fullscreenCoversSidebar).toBe(false);
		restored.set('chatListAutohide', false);
		expect(restored.fullscreenCoversSidebar).toBe(false);
		restored.toggle('fullscreenCoversSidebar');
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ fullscreenCoversSidebar: true });
		store.destroy();
		restored.destroy();
	});

	it.each([undefined, 'true', 'false', 1, null, {}, []])(
		'defaults missing or malformed fullscreen sidebar coverage %j to enabled',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ fullscreenCoversSidebar: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.fullscreenCoversSidebar).toBe(true);
			store.destroy();
		},
	);

	it('defaults, clamps, and restores the workspace titlebar adjustment', () => {
		const store = createLocalSettingsStore();
		expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(0);
		store.set('workspaceWindowTitlebarHeightDeltaPx', 6);
		expect(store.snapshot().workspaceWindowTitlebarHeightDeltaPx).toBe(6);
		const restored = createLocalSettingsStore();
		expect(restored.workspaceWindowTitlebarHeightDeltaPx).toBe(6);
		store.set('workspaceWindowTitlebarHeightDeltaPx', -9);
		expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(-2);
		store.set('workspaceWindowTitlebarHeightDeltaPx', 9);
		expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(6);
		store.destroy();
		restored.destroy();
	});

	it('normalizes malformed persisted workspace titlebar adjustments', () => {
		for (const [value, expected] of [
			[-9, -2],
			[9, 6],
			[2.4, 2],
			['6', 0],
			[null, 0],
		] as const) {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ workspaceWindowTitlebarHeightDeltaPx: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(expected);
			store.destroy();
		}
	});

	it('applies workspace titlebar adjustments from another tab and storage clear', () => {
		const store = createLocalSettingsStore();
		const changed = JSON.stringify({
			...store.snapshot(),
			workspaceWindowTitlebarHeightDeltaPx: -2,
		});
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, changed);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: changed,
				storageArea: localStorage,
			}),
		);
		expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(-2);
		localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: null,
				storageArea: localStorage,
			}),
		);
		expect(store.workspaceWindowTitlebarHeightDeltaPx).toBe(0);
		store.destroy();
	});

	it('persists tool-use combination independently of tool expansion', () => {
		const store = createLocalSettingsStore();
		store.toggle('combineToolUseMessages');
		expect(store.combineToolUseMessages).toBe(false);
		expect(store.autoExpandTools).toBe(false);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ combineToolUseMessages: false, autoExpandTools: false });
		const restored = createLocalSettingsStore();
		expect(restored.combineToolUseMessages).toBe(false);
		restored.set('combineToolUseMessages', true);
		expect(restored.combineToolUseMessages).toBe(true);
		store.destroy();
		restored.destroy();
	});

	it('ignores malformed persisted tool-use combination values', () => {
		for (const value of [null, 1, 'true', {}, []]) {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ combineToolUseMessages: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.combineToolUseMessages).toBe(true);
			store.destroy();
		}
	});

	it('synchronizes tool-use combination from another tab and storage clear', () => {
		const store = createLocalSettingsStore();
		const changed = JSON.stringify({ ...store.snapshot(), combineToolUseMessages: false });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, changed);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: changed,
				storageArea: localStorage,
			}),
		);
		expect(store.combineToolUseMessages).toBe(false);
		localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: null,
				storageArea: localStorage,
			}),
		);
		expect(store.combineToolUseMessages).toBe(true);
		store.destroy();
	});

	it('persists fixed and System theme preferences atomically', () => {
		const store = createLocalSettingsStore();
		store.set('themePreference', { mode: 'fixed', themeId: 'classic-dark' });

		let restored = createLocalSettingsStore();
		expect(restored.themePreference).toEqual({ mode: 'fixed', themeId: 'classic-dark' });
		restored.destroy();

		store.set('themePreference', {
			mode: 'system',
			lightThemeId: 'colorblind-light',
			darkThemeId: 'phosphor-dark',
		});
		restored = createLocalSettingsStore();
		expect(restored.themePreference).toEqual({
			mode: 'system',
			lightThemeId: 'colorblind-light',
			darkThemeId: 'phosphor-dark',
		});

		store.destroy();
		restored.destroy();
	});

	it('cleanly cuts legacy and malformed theme settings over to the default', () => {
		for (const value of [
			{ theme: 'dark', colorblindMode: true },
			{ themePreference: { mode: 'fixed', themeId: 'unknown' } },
			{
				themePreference: {
					mode: 'system',
					lightThemeId: 'classic-dark',
					darkThemeId: 'classic-light',
				},
			},
		]) {
			localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify(value));
			const store = createLocalSettingsStore();
			expect(store.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
			expect(store.snapshot()).not.toHaveProperty('theme');
			expect(store.snapshot()).not.toHaveProperty('colorblindMode');
			store.destroy();
		}
	});

	it('persists the CLI message expansion preference', () => {
		const store = createLocalSettingsStore();
		store.toggle('alwaysExpandCliMessages');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ alwaysExpandCliMessages: true });
		const restored = createLocalSettingsStore();
		expect(restored.alwaysExpandCliMessages).toBe(true);

		store.destroy();
		restored.destroy();
	});

	it('persists every chat item layout and defaults malformed values to single-line', () => {
		const store = createLocalSettingsStore();

		store.set('sidebarChatItemLayout', 'compact');
		store.set('sidebarChatItemLayout', 'single-line');
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ sidebarChatItemLayout: 'single-line' });

		const restored = createLocalSettingsStore();
		expect(restored.sidebarChatItemLayout).toBe('single-line');
		store.destroy();
		restored.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarChatItemLayout: 'condensed' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.sidebarChatItemLayout).toBe('single-line');
		malformed.destroy();
	});

	it('persists the project path toggle independently of grouping and layout', () => {
		const store = createLocalSettingsStore();
		store.toggle('sidebarShowProjectPath');
		store.set('sidebarGroupingFields', grouping('executor', 'project'));
		store.set('sidebarChatItemLayout', 'compact');
		const restored = createLocalSettingsStore();
		expect(restored.sidebarShowProjectPath).toBe(true);
		expect(restored.sidebarChatItemLayout).toBe('compact');
		restored.set('sidebarGroupingFields', defaultSidebarGroupingFields());
		restored.set('sidebarChatItemLayout', 'detailed');
		expect(restored.sidebarShowProjectPath).toBe(true);
		store.destroy();
		restored.destroy();
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarShowProjectPath: 'yes' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.sidebarShowProjectPath).toBe(false);
		malformed.destroy();
	});

	it('migrates the legacy default chat layout to detailed', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarChatItemLayout: 'default' }),
		);

		const store = createLocalSettingsStore();
		expect(store.sidebarChatItemLayout).toBe('detailed');
		store.save();
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ sidebarChatItemLayout: 'detailed' });
		store.destroy();
	});

	it('persists and validates browser-local Chat Board presentation', () => {
		const boardId = '11111111-1111-4111-8111-111111111111';
		const columnId = '22222222-2222-4222-8222-222222222222';
		const store = createLocalSettingsStore();
		store.set('selectedChatBoardId', boardId);
		store.set('chatBoardItemLayout', 'detailed');
		store.set('chatBoardActiveColumnByBoardId', { [boardId]: columnId });
		store.destroy();

		const restored = createLocalSettingsStore();
		expect(restored.selectedChatBoardId).toBe(boardId);
		expect(restored.chatBoardItemLayout).toBe('detailed');
		expect(restored.chatBoardActiveColumnByBoardId).toEqual({ [boardId]: columnId });
		restored.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				selectedChatBoardId: 'invalid',
				chatBoardItemLayout: 'wide',
				chatBoardActiveColumnByBoardId: { invalid: columnId, [boardId]: 'invalid' },
			}),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.selectedChatBoardId).toBeNull();
		expect(malformed.chatBoardItemLayout).toBeNull();
		expect(malformed.chatBoardActiveColumnByBoardId).toEqual({});
		malformed.destroy();
	});

	it('keeps the newest active-column preference after deleted boards are pruned', () => {
		const boardIds = Array.from(
			{ length: CHAT_BOARD_MAX_COUNT + 1 },
			(_, index) => `${String(index + 1).padStart(8, '0')}-1111-4111-8111-111111111111`,
		);
		const columnIds = Array.from(
			{ length: CHAT_BOARD_MAX_COUNT + 1 },
			(_, index) => `${String(index + 1).padStart(8, '0')}-2222-4222-8222-222222222222`,
		);
		const store = createLocalSettingsStore();
		store.set(
			'chatBoardActiveColumnByBoardId',
			Object.fromEntries(
				boardIds
					.slice(0, CHAT_BOARD_MAX_COUNT)
					.map((boardId, index) => [boardId, columnIds[index]!]),
			),
		);
		const retainedBoards: ChatBoard[] = boardIds
			.slice(1, CHAT_BOARD_MAX_COUNT)
			.map((boardId, index) => ({
				id: boardId,
				name: boardId,
				columns: [{ id: columnIds[index + 1]!, name: 'Ready', match: 'all', tags: ['ready'] }],
			}));
		store.pruneChatBoardActiveColumns(retainedBoards);
		store.set('chatBoardActiveColumnByBoardId', {
			...store.chatBoardActiveColumnByBoardId,
			[boardIds[CHAT_BOARD_MAX_COUNT]!]: columnIds[CHAT_BOARD_MAX_COUNT]!,
		});
		store.destroy();

		const restored = createLocalSettingsStore();
		expect(Object.keys(restored.chatBoardActiveColumnByBoardId)).toHaveLength(CHAT_BOARD_MAX_COUNT);
		expect(restored.chatBoardActiveColumnByBoardId[boardIds[CHAT_BOARD_MAX_COUNT]!]).toBe(
			columnIds[CHAT_BOARD_MAX_COUNT],
		);
		restored.destroy();
	});

	it('restores the newest active-column preferences from an oversized snapshot', () => {
		const columnId = '22222222-2222-4222-8222-222222222222';
		const boardIds = Array.from(
			{ length: CHAT_BOARD_MAX_COUNT + 1 },
			(_, index) => `${String(index + 1).padStart(8, '0')}-3333-4333-8333-333333333333`,
		);
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				chatBoardActiveColumnByBoardId: Object.fromEntries(
					boardIds.map((boardId) => [boardId, columnId]),
				),
			}),
		);

		const restored = createLocalSettingsStore();
		expect(restored.chatBoardActiveColumnByBoardId[boardIds[0]!]).toBeUndefined();
		expect(restored.chatBoardActiveColumnByBoardId[boardIds[CHAT_BOARD_MAX_COUNT]!]).toBe(columnId);
		restored.destroy();
	});

	it('persists Ctrl+Enter steering and defaults malformed values to enabled', () => {
		const store = createLocalSettingsStore();
		store.toggle('steerWithCtrlEnter');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ steerWithCtrlEnter: false });
		const restored = createLocalSettingsStore();
		expect(restored.steerWithCtrlEnter).toBe(false);
		store.destroy();
		restored.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ steerWithCtrlEnter: 'enabled' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.steerWithCtrlEnter).toBe(true);
		malformed.destroy();
	});

	it('persists and restores the chat list dock', () => {
		const store = createLocalSettingsStore();
		store.set('chatListDock', 'right');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({
			chatListDock: 'right',
		});

		const restored = createLocalSettingsStore();
		expect(restored.chatListDock).toBe('right');

		store.destroy();
		restored.destroy();
	});

	it('persists and restores chat list autohide', () => {
		const store = createLocalSettingsStore();
		store.toggle('chatListAutohide');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ chatListAutohide: true });

		const restored = createLocalSettingsStore();
		expect(restored.chatListAutohide).toBe(true);

		store.destroy();
		restored.destroy();
	});

	it('defaults malformed chat list autohide values to disabled', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ chatListAutohide: 'enabled' }),
		);

		const store = createLocalSettingsStore();
		expect(store.chatListAutohide).toBe(false);
		store.destroy();
	});

	it('persists and sanitizes global shortcut overrides', () => {
		const store = createLocalSettingsStore();
		store.set('globalShortcuts', {
			'delete-chat': { key: 'X', ctrl: true },
			'new-chat': null,
		});

		const restored = createLocalSettingsStore();
		expect(restored.globalShortcuts).toEqual({
			'delete-chat': { key: 'x', ctrl: true },
			'new-chat': null,
		});

		store.destroy();
		restored.destroy();
	});

	it('drops malformed persisted global shortcuts', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				globalShortcuts: {
					'delete-chat': { key: 'Control', ctrl: true },
					unknown: { key: 'x', ctrl: true },
				},
			}),
		);

		const store = createLocalSettingsStore();
		expect(store.globalShortcuts).toEqual({});
		store.destroy();
	});

	it('copies chat-list dock values between stores and snapshots', () => {
		const first = createLocalSettingsStore();
		const second = createLocalSettingsStore();

		expect(first.chatListDock).toBe(second.chatListDock);

		first.destroy();
		second.destroy();
	});

	it('normalizes malformed chat-list dock values passed to set', () => {
		const store = createLocalSettingsStore();

		store.set('chatListDock', 'middle' as never);

		expect(store.chatListDock).toBe('left');
		store.destroy();
	});

	it('persists and restores disabled overlay backdrop effects', () => {
		const store = createLocalSettingsStore();
		store.set('overlayBackdropEffects', false);

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ overlayBackdropEffects: false });

		const restored = createLocalSettingsStore();
		expect(restored.overlayBackdropEffects).toBe(false);

		store.destroy();
		restored.destroy();
	});

	it('defaults malformed overlay backdrop effects to enabled', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ overlayBackdropEffects: 'disabled' }),
		);

		const store = createLocalSettingsStore();

		expect(store.overlayBackdropEffects).toBe(true);
		store.destroy();
	});

	it('persists direct chat opt-in and rejects malformed persisted values', () => {
		const store = createLocalSettingsStore();
		store.toggle('allowDirectChats');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ allowDirectChats: true });

		const restored = createLocalSettingsStore();
		expect(restored.allowDirectChats).toBe(true);
		restored.destroy();
		store.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ allowDirectChats: 'enabled' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.allowDirectChats).toBe(false);
		malformed.destroy();
	});

	it('persists the terminal font size', () => {
		const store = createLocalSettingsStore();
		store.set('terminalFontSize', '18');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ terminalFontSize: '18' });

		const restored = createLocalSettingsStore();
		expect(restored.terminalFontSize).toBe('18');

		store.destroy();
		restored.destroy();
	});

	it('falls back to a valid terminal font size for malformed persisted settings', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ terminalFontSize: '-1' }),
		);

		const store = createLocalSettingsStore();

		expect(store.terminalFontSize).toBe('default');
		store.destroy();
	});

	it('persists and restores independent file opening preferences', () => {
		const store = createLocalSettingsStore();
		store.set('textEditorOpenPlacement', 'new-window');
		store.set('imageViewerOpenPlacement', 'dialog');
		store.set('markdownViewerOpenPlacement', 'same-window');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({
			textEditorOpenPlacement: 'new-window',
			imageViewerOpenPlacement: 'dialog',
			markdownViewerOpenPlacement: 'same-window',
		});

		const restored = createLocalSettingsStore();
		expect(restored.textEditorOpenPlacement).toBe('new-window');
		expect(restored.imageViewerOpenPlacement).toBe('dialog');
		expect(restored.markdownViewerOpenPlacement).toBe('same-window');

		store.destroy();
		restored.destroy();
	});

	it('persists the fork opening preference and rejects unknown values', () => {
		const store = createLocalSettingsStore();
		store.set('forkOpenPlacement', 'split-below');
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ forkOpenPlacement: 'split-below' });
		const restored = createLocalSettingsStore();
		expect(restored.forkOpenPlacement).toBe('split-below');
		store.destroy();
		restored.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ forkOpenPlacement: 'sideways' }),
		);
		const invalid = createLocalSettingsStore();
		expect(invalid.forkOpenPlacement).toBe('split-auto');
		invalid.destroy();
	});

	it('defaults missing file opening preferences to the same window', () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({}));

		const store = createLocalSettingsStore();

		expect(store.textEditorOpenPlacement).toBe('same-window');
		expect(store.imageViewerOpenPlacement).toBe('same-window');
		expect(store.markdownViewerOpenPlacement).toBe('same-window');
		store.destroy();
	});

	it('falls back independently for invalid file opening placements', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				textEditorOpenPlacement: 'floating',
				imageViewerOpenPlacement: 'retired-value',
				markdownViewerOpenPlacement: 42,
			}),
		);

		const store = createLocalSettingsStore();

		expect(store.textEditorOpenPlacement).toBe('same-window');
		expect(store.imageViewerOpenPlacement).toBe('same-window');
		expect(store.markdownViewerOpenPlacement).toBe('same-window');
		store.destroy();
	});

	it('persists hidden tool groups', () => {
		const store = createLocalSettingsStore();
		const bash = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'bash');
		if (!bash) throw new Error('expected Bash tool group');
		store.setToolTypesHidden(bash.toolTypes, true);

		expect(store.areToolTypesHidden(bash.toolTypes)).toBe(true);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ hiddenToolTypes: bash.toolTypes });

		const restored = createLocalSettingsStore();
		expect(restored.areToolTypesHidden(bash.toolTypes)).toBe(true);
		restored.setToolTypesHidden(bash.toolTypes, false);
		expect(restored.hiddenToolTypes).toEqual([]);

		store.destroy();
		restored.destroy();
	});

	it.each([
		['bash', ['fx-shell-tool-use', 'fx-monitor-tool-use']],
		['tasks', ['fx-subagent-tool-use']],
		['provider', ['fx-vision-tool-use', 'fx-install-skill-tool-use', 'opencode-wait-tool-use', 'opencode-cancel-tool-use']],
	] as const)('toggles provider tools with the %s group', (id, types) => {
		const store = createLocalSettingsStore();
		const group = HIDEABLE_TOOL_GROUPS.find(group => group.id === id)!;
		store.setToolTypesHidden(group.toolTypes, true);
		for (const type of types) expect(store.hiddenToolTypes).toContain(type);
		store.setToolTypesHidden(group.toolTypes, false);
		for (const type of types) expect(store.hiddenToolTypes).not.toContain(type);
		store.destroy();
	});

	it('groups Claude Monitor with shell tools', () => {
		expect(HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'bash')?.toolTypes).toContain(
			'claude-monitor-tool-use',
		);
	});

	it('hides Pi and Claude tool search with the provider tool group', () => {
		const store = createLocalSettingsStore();
		const provider = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'provider');
		if (!provider) throw new Error('expected provider tool group');
		expect(provider.toolTypes).toContain('pi-tool-search-tool-use');
		expect(provider.toolTypes).toContain('claude-tool-search-tool-use');
		store.setToolTypesHidden(provider.toolTypes, true);
		expect(store.hiddenToolTypes).toContain('pi-tool-search-tool-use');
		expect(store.hiddenToolTypes).toContain('claude-tool-search-tool-use');
		store.setToolTypesHidden(provider.toolTypes, false);
		expect(store.hiddenToolTypes).not.toContain('pi-tool-search-tool-use');
		store.destroy();
	});

	it('normalizes partial families and drops unsupported persisted tool types', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ hiddenToolTypes: ['bash-tool-use', 'unknown-tool-use', 'bash-tool-use'] }),
		);

		const store = createLocalSettingsStore();

		const bash = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'bash');
		if (!bash) throw new Error('expected Bash tool group');
		expect(store.hiddenToolTypes).toEqual(bash.toolTypes);
		expect(store.areToolTypesHidden(bash.toolTypes)).toBe(true);
		store.destroy();
	});

	it('keeps Bash and Exec visibility independent', () => {
		const store = createLocalSettingsStore();
		const bash = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'bash');
		const exec = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'exec');
		if (!bash || !exec) throw new Error('expected Bash and Exec tool groups');

		store.setToolTypesHidden(bash.toolTypes, true);

		expect(store.hiddenToolTypes).toEqual(bash.toolTypes);
		expect(store.areToolTypesHidden(bash.toolTypes)).toBe(true);
		expect(store.areToolTypesHidden(exec.toolTypes)).toBe(false);

		store.setToolTypesHidden(exec.toolTypes, true);
		store.setToolTypesHidden(bash.toolTypes, false);

		expect(store.hiddenToolTypes).toEqual(exec.toolTypes);
		expect(store.areToolTypesHidden(bash.toolTypes)).toBe(false);
		expect(store.areToolTypesHidden(exec.toolTypes)).toBe(true);
		store.destroy();
	});

	it('preserves legacy combined command selections across the split', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				hiddenToolTypes: [
					'bash-tool-use',
					'exec-tool-use',
					'wait-tool-use',
					'write-stdin-tool-use',
				],
			}),
		);

		const store = createLocalSettingsStore();
		const bash = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'bash');
		const exec = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'exec');
		if (!bash || !exec) throw new Error('expected Bash and Exec tool groups');

		expect(store.areToolTypesHidden(bash.toolTypes)).toBe(true);
		expect(store.areToolTypesHidden(exec.toolTypes)).toBe(true);
		store.destroy();
	});

	it('drops persisted hidden tool selections with no supported family member', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ hiddenToolTypes: ['unknown-tool-use', null, 42] }),
		);

		const store = createLocalSettingsStore();

		expect(store.hiddenToolTypes).toEqual([]);
		store.destroy();
	});

	it('keeps family selections complete when hidden tool types are set directly', () => {
		const store = createLocalSettingsStore();
		const fileReads = HIDEABLE_TOOL_GROUPS.find((group) => group.id === 'file-reads');
		if (!fileReads) throw new Error('expected file read tool group');

		store.set('hiddenToolTypes', ['grep-tool-use']);

		expect(store.hiddenToolTypes).toEqual(fileReads.toolTypes);
		expect(store.areToolTypesHidden(fileReads.toolTypes)).toBe(true);
		store.destroy();
	});

	it('persists and restores the sidebar sort mode', () => {
		const store = createLocalSettingsStore();
		store.set('sidebarSortMode', 'manual');
		store.set('sidebarSortMode', 'recent');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ sidebarSortMode: 'recent' });

		const restored = createLocalSettingsStore();
		expect(restored.sidebarSortMode).toBe('recent');

		store.destroy();
		restored.destroy();
	});

	it('falls back to recent activity for invalid sidebar sort mode', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarSortMode: 'chronological' }),
		);

		const store = createLocalSettingsStore();

		expect(store.sidebarSortMode).toBe('recent');

		store.destroy();
	});

	it('persists search result sorting and rejects invalid values', () => {
		const store = createLocalSettingsStore();
		for (const sort of ['activity', 'created', 'relevance'] as const) {
			store.set('sidebarSearchResultSort', sort);
			const restored = createLocalSettingsStore();
			expect(restored.sidebarSearchResultSort).toBe(sort);
			restored.destroy();
		}
		store.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarSearchResultSort: 'oldest' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.sidebarSearchResultSort).toBe('relevance');
		malformed.destroy();
	});

	it('persists every sidebar inactivity duration and rejects malformed values', () => {
		for (const duration of SIDEBAR_INACTIVITY_DURATION_VALUES) {
			const store = createLocalSettingsStore();
			store.set('sidebarInactivityDuration', duration === '1-week' ? '3-days' : '1-week');
			store.set('sidebarInactivityDuration', duration);

			expect(
				JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
			).toMatchObject({ sidebarInactivityDuration: duration });

			const restored = createLocalSettingsStore();
			expect(restored.sidebarInactivityDuration).toBe(duration);
			store.destroy();
			restored.destroy();
		}

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarInactivityDuration: '6-days' }),
		);
		const malformed = createLocalSettingsStore();
		expect(malformed.sidebarInactivityDuration).toBe('3-days');
		malformed.destroy();
	});

	it('persists activity grouping and ignores the old preset key', () => {
		const store = createLocalSettingsStore();
		store.set('sidebarGroupingFields', grouping('executor', 'activity'));

		const restored = createLocalSettingsStore();
		expect(restored.sidebarGroupingFields).toEqual(grouping('executor', 'activity'));
		store.destroy();
		restored.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sidebarGrouping: 'project' }),
		);
		const oldToken = createLocalSettingsStore();
		expect(oldToken.sidebarGroupingFields).toEqual(defaultSidebarGroupingFields());
		oldToken.destroy();
	});

	it('persists status grouping', () => {
		const store = createLocalSettingsStore();
		store.set('sidebarGroupingFields', grouping('executor', 'status'));

		const restored = createLocalSettingsStore();
		expect(restored.sidebarGroupingFields).toEqual(grouping('executor', 'status'));
		store.destroy();
		restored.destroy();
	});

	it('defaults to auto-hiding the chat scrollbar and persists an explicit opt-out', () => {
		const store = createLocalSettingsStore();
		expect(store.autoHideChatScrollbar).toBe(true);
		store.toggle('autoHideChatScrollbar');
		expect(store.autoHideChatScrollbar).toBe(false);
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({
			autoHideChatScrollbar: false,
		});
		const restored = createLocalSettingsStore();
		expect(restored.autoHideChatScrollbar).toBe(false);
		store.destroy();
		restored.destroy();
	});

	it.each([undefined, null, 0, 1, '', 'true', {}, []])(
		'defaults missing or malformed scrollbar preferences: %j',
		(value) => {
			localStorage.setItem(
				LOCAL_STORAGE_KEYS.localSettings,
				JSON.stringify({ autoHideChatScrollbar: value }),
			);
			const store = createLocalSettingsStore();
			expect(store.autoHideChatScrollbar).toBe(true);
			store.destroy();
		},
	);

	it('synchronizes scrollbar auto-hide across tabs and restores its default on storage removal', () => {
		const store = createLocalSettingsStore();
		const newValue = JSON.stringify({ ...store.snapshot(), autoHideChatScrollbar: false });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, newValue);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue,
				storageArea: localStorage,
			}),
		);
		expect(store.autoHideChatScrollbar).toBe(false);
		localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: null,
				storageArea: localStorage,
			}),
		);
		expect(store.autoHideChatScrollbar).toBe(true);
		store.destroy();
	});

	it('persists max chat width', () => {
		const store = createLocalSettingsStore();

		store.set('chatMaxWidth', 'medium');
		store.set('sidebarGroupingFields', grouping('executor', 'activity', 'project'));
		store.set('sidebarInactivityDuration', '2-weeks');
		store.set('sidebarGroupNestedProjectPaths', true);
		store.set('sidebarChatItemLayout', 'compact');
		store.set('composerStatusBarGitBranch', false);
		store.toggle('reduceMotion');

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({
			chatMaxWidth: 'medium',
			sidebarGroupingFields: grouping('executor', 'activity', 'project'),
			sidebarInactivityDuration: '2-weeks',
			sidebarGroupNestedProjectPaths: true,
			sidebarChatItemLayout: 'compact',
			composerStatusBarGitBranch: false,
			reduceMotion: true,
		});

		const restored = createLocalSettingsStore();
		expect(restored.reduceMotion).toBe(true);
		restored.destroy();

		store.destroy();
	});

	it('syncs settings across storage events', () => {
		const firstStore = createLocalSettingsStore();
		const secondStore = createLocalSettingsStore();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				...firstStore.snapshot(),
				chatMaxWidth: 'small',
				inlineImageThumbnailSize: 'large',
				inlineMermaidThumbnailSize: 'full',
				overlayBackdropEffects: false,
				highlightActiveWindow: false,
				fullscreenCoversSidebar: false,
				sidebarGroupingFields: grouping('executor', 'project'),
				sidebarInactivityDuration: '1-month',
				sidebarGroupNestedProjectPaths: true,
				sidebarChatItemLayout: 'compact',
				sidebarShowProjectPath: true,
				composerStatusBarGitBranch: false,
				allowDirectChats: true,
				steerWithCtrlEnter: false,
				chatListAutohide: true,
				chatListDock: 'right',
				textEditorOpenPlacement: 'same-window',
				imageViewerOpenPlacement: 'new-window',
				markdownViewerOpenPlacement: 'same-window',
				themePreference: { mode: 'fixed', themeId: 'colorblind-dark' },
			}),
		);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings),
				storageArea: localStorage,
			}),
		);

		expect(secondStore.chatMaxWidth).toBe('small');
		expect(secondStore.inlineImageThumbnailSize).toBe('large');
		expect(secondStore.inlineMermaidThumbnailSize).toBe('full');
		expect(secondStore.overlayBackdropEffects).toBe(false);
		expect(secondStore.highlightActiveWindow).toBe(false);
		expect(secondStore.fullscreenCoversSidebar).toBe(false);
		expect(secondStore.sidebarGroupingFields).toEqual(grouping('executor', 'project'));
		expect(secondStore.sidebarInactivityDuration).toBe('1-month');
		expect(secondStore.sidebarGroupNestedProjectPaths).toBe(true);
		expect(secondStore.sidebarChatItemLayout).toBe('compact');
		expect(secondStore.sidebarShowProjectPath).toBe(true);
		expect(secondStore.composerStatusBarGitBranch).toBe(false);
		expect(secondStore.allowDirectChats).toBe(true);
		expect(secondStore.steerWithCtrlEnter).toBe(false);
		expect(secondStore.chatListAutohide).toBe(true);
		expect(secondStore.chatListDock).toBe('right');
		expect(secondStore.textEditorOpenPlacement).toBe('same-window');
		expect(secondStore.imageViewerOpenPlacement).toBe('new-window');
		expect(secondStore.markdownViewerOpenPlacement).toBe('same-window');
		expect(secondStore.themePreference).toEqual({
			mode: 'fixed',
			themeId: 'colorblind-dark',
		});
		firstStore.destroy();
		secondStore.destroy();
	});

	it('restores defaults when the settings key is removed or local storage is cleared', () => {
		const store = createLocalSettingsStore();
		store.set('highlightActiveWindow', false);
		store.set('themePreference', { mode: 'fixed', themeId: 'classic-dark' });
		store.set('inlineImageThumbnailSize', 'large');
		store.set('inlineMermaidThumbnailSize', 'full');

		localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: null,
				storageArea: localStorage,
			}),
		);
		expect(store.highlightActiveWindow).toBe(true);
		expect(store.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		expect(store.inlineImageThumbnailSize).toBe('medium');
		expect(store.inlineMermaidThumbnailSize).toBe('medium');

		store.set('themePreference', { mode: 'fixed', themeId: 'classic-dark' });
		store.set('inlineImageThumbnailSize', 'small');
		store.set('inlineMermaidThumbnailSize', 'small');
		store.set('highlightActiveWindow', false);
		localStorage.clear();
		window.dispatchEvent(
			new StorageEvent('storage', { key: null, newValue: null, storageArea: localStorage }),
		);
		expect(store.highlightActiveWindow).toBe(true);
		expect(store.themePreference).toEqual(DEFAULT_THEME_PREFERENCE);
		expect(store.inlineImageThumbnailSize).toBe('medium');
		expect(store.inlineMermaidThumbnailSize).toBe('medium');
		store.destroy();
	});

	it('ignores unrelated and session-storage events, including session clear', () => {
		const store = createLocalSettingsStore();
		store.set('themePreference', { mode: 'fixed', themeId: 'classic-dark' });
		const externalSnapshot = JSON.stringify({
			themePreference: { mode: 'fixed', themeId: 'classic-light' },
		});
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, externalSnapshot);

		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: externalSnapshot,
				storageArea: sessionStorage,
			}),
		);
		expect(store.themePreference).toEqual({ mode: 'fixed', themeId: 'classic-dark' });

		window.dispatchEvent(
			new StorageEvent('storage', { key: null, newValue: null, storageArea: sessionStorage }),
		);
		expect(store.themePreference).toEqual({ mode: 'fixed', themeId: 'classic-dark' });

		window.dispatchEvent(
			new StorageEvent('storage', {
				key: 'unrelated',
				newValue: externalSnapshot,
				storageArea: localStorage,
			}),
		);
		expect(store.themePreference).toEqual({ mode: 'fixed', themeId: 'classic-dark' });

		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue: externalSnapshot,
				storageArea: localStorage,
			}),
		);
		expect(store.themePreference).toEqual({ mode: 'fixed', themeId: 'classic-light' });
		store.destroy();
	});

	it('falls back to default for invalid nested project grouping setting', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				sidebarGroupNestedProjectPaths: 'yes',
			}),
		);

		const store = createLocalSettingsStore();

		expect(store.sidebarGroupNestedProjectPaths).toBe(false);

		store.destroy();
	});

	it('defaults the snippet trigger and persists valid values', () => {
		const store = createLocalSettingsStore();
		expect(store.snippetTrigger).toBe(';;');

		store.set('snippetTrigger', '!!');
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ snippetTrigger: '!!' });

		const restored = createLocalSettingsStore();
		expect(restored.snippetTrigger).toBe('!!');

		store.destroy();
		restored.destroy();
	});

	it('coerces invalid snippet triggers on set and on parse', () => {
		const store = createLocalSettingsStore();

		store.set('snippetTrigger', ';');
		expect(store.snippetTrigger).toBe(';;');
		store.set('snippetTrigger', 'ab');
		expect(store.snippetTrigger).toBe(';;');
		store.set('snippetTrigger', ';@');
		expect(store.snippetTrigger).toBe(';;');
		store.set('snippetTrigger', ';;ok');
		expect(store.snippetTrigger).toBe(';;ok');

		store.destroy();

		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ snippetTrigger: 'way-too-long' }),
		);
		const restored = createLocalSettingsStore();
		expect(restored.snippetTrigger).toBe(';;');
		restored.destroy();
	});

	it('defaults, persists, and restores completion sound preferences', () => {
		const store = createLocalSettingsStore();
		expect(store.completionSoundMode).toBe('off');
		expect(store.completionSoundVolume).toBe(0.7);
		expect(store.completionSoundVisibility).toBe('unfocused');

		store.set('completionSoundMode', 'custom');
		store.set('completionSoundVolume', 0.45);
		store.set('completionSoundVisibility', 'always');
		store.set('customCompletionSoundName', 'done.ogg');

		const restored = createLocalSettingsStore();
		expect(restored.completionSoundMode).toBe('custom');
		expect(restored.completionSoundVolume).toBe(0.45);
		expect(restored.completionSoundVisibility).toBe('always');
		expect(restored.customCompletionSoundName).toBe('done.ogg');
		store.destroy();
		restored.destroy();
	});

	it('sanitizes malformed completion sound preferences', () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				completionSoundMode: 'loud',
				completionSoundVolume: 3,
				completionSoundVisibility: 'sometimes',
				customCompletionSoundName: 42,
			}),
		);
		const store = createLocalSettingsStore();
		expect(store.completionSoundMode).toBe('off');
		expect(store.completionSoundVolume).toBe(1);
		expect(store.completionSoundVisibility).toBe('unfocused');
		expect(store.customCompletionSoundName).toBeNull();
		store.destroy();
	});
});
