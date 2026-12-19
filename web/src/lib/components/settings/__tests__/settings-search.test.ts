import { describe, expect, it } from 'vitest';
import { SETTINGS_TABS } from '$lib/stores/app-shell.svelte';
import { TYPOGRAPHY_SURFACES, type TypographySurface } from '$lib/theme/typography.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { searchSettings, settingsSearchEntries } from '../settings-search';

describe('settings search', () => {
	it('finds sidebar sections and excludes desktop positioning on mobile', () => {
		expect(searchSettings(settingsSearchEntries(), 'inactivity')[0].sidebar).toBe('grouping');
		expect(searchSettings(settingsSearchEntries(), 'collapse delegated')[0].sidebar).toBe(
			'delegation',
		);
		expect(searchSettings(settingsSearchEntries({ isMobile: true }), 'dock chat sidebar')).toEqual(
			[],
		);
	});
	it('finds the chat-swap preference under Behavior', () => {
		expect(searchSettings(settingsSearchEntries(), 'swap chats')).toContainEqual({
			tab: 'behavior',
			label: 'Swap already open chats on drag or delegated chat selection',
			section: 'Behavior',
		});
	});
	it.each([
		'Model controls on the left',
		'User message alignment',
		'Auto-hide chat scrollbar',
		'Composer status bar',
		'Project path',
		'Git branch',
		'Commit button with diff',
		'Mobile navigation bar',
		'Workflows',
		'Browser',
	])('finds %s under Appearance', (label) => {
		expect(searchSettings(settingsSearchEntries(), label)).toContainEqual({
			tab: 'appearance',
			label,
			section: 'Appearance',
		});
	});
	it('finds individual hidden tool call types under Behavior', () => {
		expect(searchSettings(settingsSearchEntries(), 'web searches')).toContainEqual({
			tab: 'behavior',
			label: 'Hide tool calls: Web searches and fetches',
			section: 'Behavior',
		});
	});
	it('omits the retired quick commit tray setting', () => {
		expect(searchSettings(settingsSearchEntries(), 'quick commit tray')).toEqual([]);
	});
	const surfaceLabels: Record<TypographySurface, string> = {
		interface: 'Interface',
		'chat-list': 'Chat List',
		'chat-feed': 'Chat Feed',
		'chat-code': 'Chat Code & Commands',
		'chat-output': 'Plain Tool Output',
		'code-editor': 'File Editors',
		'expanded-editor': 'Expanded Text Editors',
		'code-diff': 'Code Diffs',
		terminal: 'Terminal',
	};

	it.each(TYPOGRAPHY_SURFACES)('lists separate font and size controls for $id', ({ id }) => {
		const surfaceLabel = surfaceLabels[id];
		const results = searchSettings(settingsSearchEntries(), `${surfaceLabel} font`);
		expect(results).toEqual([
			{ tab: 'appearance', label: `${surfaceLabel} Font`, section: 'Appearance' },
			{ tab: 'appearance', label: `${surfaceLabel} Font Size`, section: 'Appearance' },
		]);
	});
	it('covers all tabs with unique translated entries', () => {
		const entries = settingsSearchEntries();
		expect(new Set(entries.map((entry) => entry.tab))).toEqual(new Set(SETTINGS_TABS));
		expect(new Set(entries.map((entry) => `${entry.tab}:${entry.label}`)).size).toBe(
			entries.length,
		);
	});
	it('links permission rules, workspace reads, built-in profiles, CLI and management', () => {
		const entries = settingsSearchEntries();
		expect(searchSettings(entries, 'list chats')).toContainEqual({
			tab: 'permissions',
			label: 'List chats',
			section: 'Permissions',
			permissionTarget: { section: 'scripts', ruleKey: 'list_chats' },
		});
		expect(searchSettings(entries, 'read chat')).toContainEqual({
			tab: 'permissions',
			label: 'Read chat',
			section: 'Permissions',
			permissionTarget: { section: 'scripts', ruleKey: 'read_chat' },
		});
		expect(searchSettings(entries, 'list_chats')).toContainEqual({
			tab: 'permissions',
			label: 'List chats',
			section: 'Permissions',
			permissionTarget: { section: 'scripts', ruleKey: 'list_chats' },
		});
		expect(searchSettings(entries, 'workspace reads')).toContainEqual({
			tab: 'permissions',
			label: 'Workspace reads',
			section: 'Permissions',
			permissionTarget: { section: 'executors' },
		});
		for (const profile of ['Read-only', 'User', 'Delegator', 'Admin']) {
			expect(searchSettings(entries, profile)).toContainEqual({
				tab: 'permissions',
				label: profile,
				section: 'Permissions',
				permissionTarget: { section: 'scripts' },
			});
		}
		expect(searchSettings(entries, 'remote cli defaults')).toContainEqual({
			tab: 'permissions',
			label: 'Remote CLI defaults',
			section: 'Permissions',
			permissionTarget: { section: 'cli' },
		});
		expect(searchSettings(entries, 'executor management')).toContainEqual({
			tab: 'permissions',
			label: 'Executor management',
			section: 'Permissions',
			permissionTarget: { section: 'executors' },
		});
	});
	it('finds executors by label and links to their permissions row', () => {
		const entries = settingsSearchEntries({ executors: [localExecutor, remoteExecutor] });
		expect(searchSettings(entries, 'worker')).toContainEqual({
			tab: 'permissions',
			label: 'Worker',
			section: 'Permissions',
			permissionTarget: { section: 'executors', executorId: remoteExecutor.id },
		});
		expect(searchSettings(entries, 'local')).toContainEqual({
			tab: 'permissions',
			label: 'Local',
			section: 'Permissions',
			permissionTarget: { section: 'executors', executorId: localExecutor.id },
		});
	});
	it('matches all query words against setting and section and ignores empty searches', () => {
		const entries = settingsSearchEntries();
		expect(searchSettings(entries, '  COMMIT model ')).toEqual([
			{ tab: 'automation', label: 'Commit message model', section: 'Automation' },
		]);
		expect(searchSettings(entries, 'appearance theme').length).toBeGreaterThan(0);
		expect(searchSettings(entries, 'image cache')).toEqual([
			{ tab: 'behavior', label: 'Inline image cache size', section: 'Behavior' },
		]);
		expect(searchSettings(entries, 'Mermaid')).toEqual([
			{ tab: 'appearance', label: 'Inline Mermaid thumbnail size (px)', section: 'Appearance' },
		]);
		expect(searchSettings(entries, 'message format')).toEqual([
			{ tab: 'behavior', label: 'Message format', section: 'Behavior' },
		]);
		expect(searchSettings(entries, 'paste key')).toEqual([
			{ tab: 'providers', label: 'Paste an API key', section: 'Providers' },
		]);
		expect(searchSettings(entries, ' ')).toEqual([]);
		expect(searchSettings(entries, 'not-a-setting')).toEqual([]);
	});
});
