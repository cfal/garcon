import { describe, expect, it } from 'vitest';
import { SETTINGS_TABS } from '$lib/stores/app-shell.svelte';
import { TYPOGRAPHY_SURFACES, type TypographySurface } from '$lib/theme/typography.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { searchSettings, settingsSearchEntries } from '../settings-search';

describe('settings search', () => {
	it('limits GitHub settings to executor CLI status', () => {
		const entries = settingsSearchEntries().filter((entry) => entry.tab === 'github');
		expect(entries.map((entry) => entry.label)).toEqual(['GitHub', 'GitHub CLI']);
	});
	it('finds sidebar sections and excludes desktop positioning on mobile', () => {
		expect(searchSettings(settingsSearchEntries(), 'sidebar position')[0].sidebar).toBe('position');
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
	it('finds the language setting under Appearance', () => {
		expect(searchSettings(settingsSearchEntries(), 'Language')).toContainEqual({
			tab: 'appearance',
			label: 'Language',
			section: 'Appearance',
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
	it('finds the mobile send key and steering settings under Shortcuts', () => {
		const entries = settingsSearchEntries();
		expect(searchSettings(entries, 'mobile layout send key')).toContainEqual({
			tab: 'shortcuts',
			label: 'Send key (mobile layout)',
			section: 'Shortcuts',
		});
		expect(searchSettings(entries, 'Cmd+Enter steer')).toContainEqual({
			tab: 'shortcuts',
			label: 'Steer with Ctrl+Enter or Cmd+Enter',
			section: 'Shortcuts',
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
	it('routes both executor defaults labels to initial permissions', () => {
		const entries = settingsSearchEntries();
		for (const label of ['Defaults', 'Initial permissions']) {
			expect(searchSettings(entries, label)).toContainEqual({
				tab: 'executors',
				label,
				section: 'Executors',
				permissionTarget: { section: 'defaults' },
			});
		}
		expect(searchSettings(entries, 'Remote CLI defaults')).toEqual([]);
	});
	it('finds executors by label and links to their permissions row', () => {
		const entries = settingsSearchEntries({ executors: [localExecutor, remoteExecutor] });
		expect(searchSettings(entries, 'worker')).toContainEqual({
			tab: 'executors',
			label: 'Worker',
			section: 'Executors',
			permissionTarget: { section: 'executors', executorId: remoteExecutor.id },
		});
		expect(searchSettings(entries, 'local')).toContainEqual({
			tab: 'executors',
			label: 'Local',
			section: 'Executors',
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
	it('finds the new Script permission rules by label and groups them for Local editing', () => {
		const entries = settingsSearchEntries();
		expect(searchSettings(entries, 'Delete child chats')).toContainEqual({
			tab: 'executors',
			label: 'Delete child chats',
			section: 'Executors',
			permissionTarget: { section: 'scripts', ruleKey: 'delete_child_chat' },
		});
		expect(searchSettings(entries, 'schedules in this chat')).toContainEqual({
			tab: 'executors',
			label: 'Create, change and delete schedules in this chat',
			section: 'Executors',
			permissionTarget: { section: 'scripts', ruleKey: 'schedules' },
		});
		expect(searchSettings(entries, 'list chats')).toEqual([]);
		expect(searchSettings(entries, 'Read tickets')).toContainEqual({
			tab: 'executors',
			label: 'Read tickets',
			section: 'Executors',
			permissionTarget: { section: 'scripts', ruleKey: 'read_tickets' },
		});
	});
});
