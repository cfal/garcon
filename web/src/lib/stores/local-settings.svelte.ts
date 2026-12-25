import { untrack } from 'svelte';
import type { FontPreference } from '$lib/theme/fonts.js';
import {
	getTypographySurface,
	parseFontSizePreference,
	parseSurfaceFont,
	type FontSizePreference,
	type TypographySurface,
} from '$lib/theme/typography.js';
import { getLocalStorageItem, LOCAL_STORAGE_KEYS, setLocalStorageItem } from '$lib/utils/local-persistence';
import { pickSidebarDisplayPreferences, type SidebarDisplayPreferences } from '$lib/sidebar/display/sidebar-display-options';
import { normalizeSidebarGroupingFields } from '$lib/sidebar/display/sidebar-preferences';
import { parseIdleDelegateVisibility } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
import { withMobileNavigationExtra, type MobileNavigationExtra } from '$lib/layout/mobile-navigation.js';
import type { ChatBoard } from '$shared/chat-boards';
import { normalizeHiddenToolTypes, type HideableToolType } from '$lib/chat/tools/hideable-tool-groups.js';
import {
	booleanPreference,
	parsePreferences,
	preferenceParsers,
	type PreferenceDefinition,
	type PreferenceValues,
} from '$lib/utils/preference-definition.js';
import { THEME_PREFERENCE_DEFINITIONS } from '$lib/theme/preference-definitions.js';
import { OVERLAY_PREFERENCE_DEFINITIONS } from '$lib/overlays/preference-definitions.js';
import { COMPOSER_PREFERENCE_DEFINITIONS } from '$lib/chat/composer/preference-definitions.js';
import { CHAT_CONVERSATION_PREFERENCE_DEFINITIONS } from '$lib/chat/conversation/preference-definitions.js';
import { CHAT_TRANSCRIPT_PREFERENCE_DEFINITIONS } from '$lib/chat/transcript/preference-definitions.js';
import { TOOL_VISIBILITY_PREFERENCE_DEFINITIONS } from '$lib/chat/tools/preference-definitions.js';
import { EDITOR_PREFERENCE_DEFINITIONS } from '$lib/files/editor/preference-definitions.js';
import { FILE_SESSION_PREFERENCE_DEFINITIONS } from '$lib/files/sessions/preference-definitions.js';
import { IMAGE_PREFERENCE_DEFINITIONS } from '$lib/files/images/preference-definitions.js';
import { LAYOUT_PREFERENCE_DEFINITIONS } from '$lib/layout/preference-definitions.js';
import { SIDEBAR_DISPLAY_PREFERENCE_DEFINITIONS } from '$lib/sidebar/display/preference-definitions.js';
import { SIDEBAR_SEARCH_PREFERENCE_DEFINITIONS } from '$lib/sidebar/search/preference-definitions.js';
import { CHAT_BOARD_PREFERENCE_DEFINITIONS } from '$lib/chat-board/catalog/preference-definitions.js';
import { WORKSPACE_PREFERENCE_DEFINITIONS } from '$lib/workspace/preference-definitions.js';
import { NOTIFICATION_PREFERENCE_DEFINITIONS } from '$lib/notifications/preference-definitions.js';

export const LOCAL_SETTING_DEFINITIONS = [
	...THEME_PREFERENCE_DEFINITIONS,
	...OVERLAY_PREFERENCE_DEFINITIONS,
	...COMPOSER_PREFERENCE_DEFINITIONS,
	...CHAT_CONVERSATION_PREFERENCE_DEFINITIONS,
	...CHAT_TRANSCRIPT_PREFERENCE_DEFINITIONS,
	...TOOL_VISIBILITY_PREFERENCE_DEFINITIONS,
	...EDITOR_PREFERENCE_DEFINITIONS,
	...FILE_SESSION_PREFERENCE_DEFINITIONS,
	...IMAGE_PREFERENCE_DEFINITIONS,
	...LAYOUT_PREFERENCE_DEFINITIONS,
	...SIDEBAR_DISPLAY_PREFERENCE_DEFINITIONS,
	...SIDEBAR_SEARCH_PREFERENCE_DEFINITIONS,
	...CHAT_BOARD_PREFERENCE_DEFINITIONS,
	...WORKSPACE_PREFERENCE_DEFINITIONS,
	...NOTIFICATION_PREFERENCE_DEFINITIONS,
	booleanPreference('reduceMotion', false),
] as const satisfies readonly PreferenceDefinition[];

export type LocalSettingsSnapshot = PreferenceValues<typeof LOCAL_SETTING_DEFINITIONS>;

type SettingKey = keyof LocalSettingsSnapshot;

type SettingParsers = {
	[K in SettingKey]: (value: unknown) => LocalSettingsSnapshot[K];
};

const SETTING_PARSERS: SettingParsers = preferenceParsers(LOCAL_SETTING_DEFINITIONS);

type BooleanPreferenceKey = {
	[K in SettingKey]: LocalSettingsSnapshot[K] extends boolean ? K : never;
}[SettingKey];
type BooleanLocalSettingKey = Exclude<BooleanPreferenceKey, 'browserNotifications'>;

function parseSetting<K extends SettingKey>(key: K, value: unknown): LocalSettingsSnapshot[K] {
	return SETTING_PARSERS[key](value);
}

function parseFromRaw(parsed: Record<string, unknown>): LocalSettingsSnapshot {
	return parsePreferences(LOCAL_SETTING_DEFINITIONS, ({ key }) => parsed[key]);
}

function sameSetting(left: unknown, right: unknown): boolean {
	if (Object.is(left, right)) return true;
	if (Array.isArray(left) && Array.isArray(right)) {
		return left.length === right.length && left.every((value, i) => sameSetting(value, right[i]));
	}
	if (
		!left ||
		!right ||
		typeof left !== 'object' ||
		typeof right !== 'object' ||
		Array.isArray(left) ||
		Array.isArray(right)
	)
		return false;
	const entries = Object.entries(left);
	return (
		entries.length === Object.keys(right).length &&
		entries.every(
			([key, value]) => Object.hasOwn(right, key) && sameSetting(value, Reflect.get(right, key)),
		)
	);
}

function assignSetting<K extends SettingKey>(
	settings: LocalSettingsSnapshot,
	key: K,
	value: LocalSettingsSnapshot[K],
): boolean {
	if (untrack(() => sameSetting(settings[key], value))) return false;
	settings[key] = value;
	return true;
}

function readPersistedLocalSettings(): LocalSettingsSnapshot | null {
	try {
		const raw = getLocalStorageItem(LOCAL_STORAGE_KEYS.localSettings);
		if (!raw) return null;
		const parsed = JSON.parse(raw);
		if (
			!parsed ||
			typeof parsed !== 'object' ||
			Array.isArray(parsed) ||
			Object.keys(parsed).length === 0
		) {
			return null;
		}
		return parseFromRaw(parsed);
	} catch {
		return null;
	}
}

function persistLocalSettings(snapshot: LocalSettingsSnapshot): void {
	setLocalStorageItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify(snapshot));
}

interface SettingCell<T> {
	readonly read: () => T;
	readonly write: (value: T) => void;
}

function createSettingCell<T>(initial: T): SettingCell<T> {
	let current = $state.raw(initial);
	return {
		read: () => current,
		write: (value) => {
			current = value;
		},
	};
}

function preferenceCells<D extends readonly PreferenceDefinition[]>(
	definitions: D,
): new () => PreferenceValues<D> {
	const cells = new WeakMap<object, Map<string, SettingCell<unknown>>>();
	class PreferenceCells {
		constructor() {
			const instanceCells = new Map<string, SettingCell<unknown>>();
			for (const definition of definitions) {
				instanceCells.set(definition.key, createSettingCell<unknown>(definition.parse(undefined)));
			}
			cells.set(this, instanceCells);
		}
	}
	for (const definition of definitions) {
		Object.defineProperty(PreferenceCells.prototype, definition.key, {
			configurable: true,
			get(this: PreferenceCells) {
				return cells.get(this)?.get(definition.key)?.read();
			},
			set(this: PreferenceCells, value: unknown) {
				cells.get(this)?.get(definition.key)?.write(value);
			},
		});
	}
	return PreferenceCells as new () => PreferenceValues<D>;
}

export class LocalSettingsStore extends preferenceCells(LOCAL_SETTING_DEFINITIONS) {
	readonly hadSavedSettingsOnLoad: boolean;
	readonly activeCombineToolUseMessages: boolean;

	#storageListener = (event: StorageEvent) => {
		if (event.storageArea !== window.localStorage) return;
		if (event.key !== null && event.key !== LOCAL_STORAGE_KEYS.localSettings) return;
		this.#apply(readPersistedLocalSettings() ?? parseFromRaw({}));
	};

	constructor() {
		super();
		const initial = readPersistedLocalSettings();
		this.hadSavedSettingsOnLoad = initial !== null;
		if (initial) this.#apply(initial);
		this.activeCombineToolUseMessages = this.combineToolUseMessages;
		if (typeof window !== 'undefined') {
			window.addEventListener('storage', this.#storageListener);
		}
	}

	destroy(): void {
		if (typeof window !== 'undefined') {
			window.removeEventListener('storage', this.#storageListener);
		}
	}

	save(): void {
		persistLocalSettings(untrack(() => this.#readSettings()));
	}

	set<K extends SettingKey>(key: K, value: LocalSettingsSnapshot[K]): void {
		if (assignSetting(this, key, parseSetting(key, value))) this.save();
	}

	setTypography(surface: TypographySurface, font: FontPreference, size: FontSizePreference): void {
		const { fontKey, sizeKey } = getTypographySurface(surface);
		const changedFont = assignSetting(this, fontKey, parseSurfaceFont(surface, font));
		const changedSize = assignSetting(this, sizeKey, parseFontSizePreference(size));
		if (changedFont || changedSize) this.save();
	}

	setSidebarDisplay(preferences: SidebarDisplayPreferences): void {
		const next = pickSidebarDisplayPreferences(preferences);
		next.sidebarGroupingFields = normalizeSidebarGroupingFields(next.sidebarGroupingFields);
		next.sidebarNestDelegatedChats = Boolean(next.sidebarNestDelegatedChats);
		next.sidebarSeparateArchivedBranches = Boolean(next.sidebarSeparateArchivedBranches);
		next.sidebarHideIdleDelegatedChats = Boolean(next.sidebarHideIdleDelegatedChats);
		next.sidebarIdleDelegateVisibility = parseIdleDelegateVisibility(
			next.sidebarIdleDelegateVisibility,
		);
		if (this.#apply(next)) this.save();
	}

	toggle(key: BooleanLocalSettingKey): void {
		this.set(key, !this[key]);
	}

	areToolTypesHidden(toolTypes: readonly HideableToolType[]): boolean {
		return toolTypes.every((toolType) => this.hiddenToolTypes.includes(toolType));
	}

	setToolTypesHidden(toolTypes: readonly HideableToolType[], hidden: boolean): void {
		const selected = new Set(normalizeHiddenToolTypes(toolTypes));
		const hiddenToolTypes = hidden
			? Array.from(new Set([...this.hiddenToolTypes, ...selected]))
			: this.hiddenToolTypes.filter((toolType) => !selected.has(toolType));
		this.set('hiddenToolTypes', hiddenToolTypes);
	}

	setMobileNavigationExtraShown(extra: MobileNavigationExtra, shown: boolean): void {
		this.set(
			'mobileNavigationExtras',
			withMobileNavigationExtra(this.mobileNavigationExtras, extra, shown),
		);
	}

	pruneChatBoardActiveColumns(boards: readonly ChatBoard[]): void {
		const columnsByBoardId = new Map(
			boards.map((board) => [board.id, new Set(board.columns.map((column) => column.id))]),
		);
		const retained = Object.fromEntries(
			Object.entries(this.chatBoardActiveColumnByBoardId).filter(([boardId, columnId]) =>
				columnsByBoardId.get(boardId)?.has(columnId),
			),
		);
		if (Object.keys(retained).length === Object.keys(this.chatBoardActiveColumnByBoardId).length) {
			return;
		}
		this.set('chatBoardActiveColumnByBoardId', retained);
	}

	snapshot(): LocalSettingsSnapshot {
		const snapshot = this.#readSettings();
		return {
			...snapshot,
			themePreference: { ...snapshot.themePreference },
			sidebarGroupingFields: snapshot.sidebarGroupingFields.map((entry) => ({ ...entry })),
			chatBoardActiveColumnByBoardId: { ...snapshot.chatBoardActiveColumnByBoardId },
			hiddenToolTypes: [...snapshot.hiddenToolTypes],
			mobileNavigationExtras: [...snapshot.mobileNavigationExtras],
			globalShortcuts: { ...snapshot.globalShortcuts },
		};
	}

	#readSettings(): LocalSettingsSnapshot {
		return Object.fromEntries(
			LOCAL_SETTING_DEFINITIONS.map(({ key }) => [key, this[key]]),
		) as LocalSettingsSnapshot;
	}

	#apply(snapshot: Partial<LocalSettingsSnapshot>): boolean {
		let changed = false;
		for (const key of Object.keys(snapshot) as SettingKey[]) {
			const value = snapshot[key];
			if (value !== undefined && assignSetting(this, key, value)) changed = true;
		}
		return changed;
	}
}

export function createLocalSettingsStore(): LocalSettingsStore {
	return new LocalSettingsStore();
}
