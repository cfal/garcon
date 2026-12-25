import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import HiddenToolCallsSettingTestHost from './HiddenToolCallsSettingTestHost.svelte';
import { HIDEABLE_TOOL_GROUPS } from '$lib/chat/tools/hideable-tool-groups.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
import { setTestLocalSettingsStore } from './local-settings-test-context';

const allToolTypes = HIDEABLE_TOOL_GROUPS.flatMap((group) => group.toolTypes);

function toolTypesOf(id: (typeof HIDEABLE_TOOL_GROUPS)[number]['id']) {
	return HIDEABLE_TOOL_GROUPS.find((group) => group.id === id)!.toolTypes;
}

let store: LocalSettingsStore | null = null;

function renderSetting(): LocalSettingsStore {
	store = new LocalSettingsStore();
	setTestLocalSettingsStore(store);
	render(HiddenToolCallsSettingTestHost);
	return store;
}

function menuTrigger(): HTMLElement {
	return screen.getByRole('button', { name: /^Choose hidden tool calls:/ });
}

describe('HiddenToolCallsSetting', () => {
	beforeEach(() => {
		localStorage.clear();
	});

	afterEach(() => {
		store?.destroy();
		store = null;
	});

	it('hides and shows every tool call type from one switch', async () => {
		const store = renderSetting();
		const hideAll = screen.getByRole('switch', { name: 'Hide all tool call types' });
		expect(hideAll.getAttribute('aria-checked')).toBe('false');
		expect(menuTrigger().textContent).toContain('None hidden');

		await fireEvent.click(hideAll);
		expect(store.areToolTypesHidden(allToolTypes)).toBe(true);
		expect(hideAll.getAttribute('aria-checked')).toBe('true');
		expect(menuTrigger().textContent).toContain('All types hidden');

		await fireEvent.click(hideAll);
		expect(store.hiddenToolTypes).toEqual([]);
		expect(hideAll.getAttribute('aria-checked')).toBe('false');
	});

	it('hides every remaining type when the switch is flipped from a partial selection', async () => {
		const store = renderSetting();
		store.setToolTypesHidden(toolTypesOf('bash'), true);
		const hideAll = screen.getByRole('switch', { name: 'Hide all tool call types' });
		await fireEvent.click(hideAll);
		expect(store.areToolTypesHidden(allToolTypes)).toBe(true);
	});

	it('toggles individual tool call types from the dropdown without closing it', async () => {
		const store = renderSetting();
		await fireEvent.click(menuTrigger());
		const items = screen.getAllByRole('menuitemcheckbox');
		expect(items.map((item) => item.textContent?.trim())).toEqual([
			'Bash',
			'Exec',
			'File reads and searches',
			'File changes',
			'Web searches and fetches',
			'Tasks and plans',
			'Garcon Scripts',
			'Provider and MCP tools',
		]);

		const bash = screen.getByRole('menuitemcheckbox', { name: 'Bash' });
		await fireEvent.click(bash);
		expect(store.areToolTypesHidden(toolTypesOf('bash'))).toBe(true);
		expect(bash.getAttribute('aria-checked')).toBe('true');

		await fireEvent.click(
			screen.getByRole('menuitemcheckbox', { name: 'Web searches and fetches' }),
		);
		expect(store.areToolTypesHidden(toolTypesOf('web'))).toBe(true);
		expect(menuTrigger().textContent).toContain('2 of 8 hidden');
		expect(
			screen.getByRole('switch', { name: 'Hide all tool call types' }).getAttribute('aria-checked'),
		).toBe('false');

		const hideAll = screen.getByRole('switch', { name: 'Hide all tool call types' });
		const describedBy = hideAll.getAttribute('aria-describedby')!.split(' ');
		expect(describedBy.map((id) => document.getElementById(id)?.textContent?.trim())).toContain(
			'2 of 8 hidden',
		);

		await fireEvent.click(screen.getByRole('menuitemcheckbox', { name: 'Bash' }));
		expect(store.areToolTypesHidden(toolTypesOf('bash'))).toBe(false);
		expect(store.areToolTypesHidden(toolTypesOf('web'))).toBe(true);
	});

	it('keeps the Garcon Scripts hide group independent from Bash', async () => {
		const store = renderSetting();
		await fireEvent.click(menuTrigger());
		const scripts = screen.getByRole('menuitemcheckbox', { name: 'Garcon Scripts' });
		await fireEvent.click(scripts);
		expect(store.areToolTypesHidden(toolTypesOf('garcon-script'))).toBe(true);
		expect(store.areToolTypesHidden(toolTypesOf('bash'))).toBe(false);
		expect(menuTrigger().textContent).toContain('1 of 8 hidden');
		expect(scripts.getAttribute('aria-checked')).toBe('true');
	});

	it('reflects selections applied outside the control', async () => {
		const store = renderSetting();
		store.setToolTypesHidden(allToolTypes, true);
		await tick();
		expect(
			screen.getByRole('switch', { name: 'Hide all tool call types' }).getAttribute('aria-checked'),
		).toBe('true');
		await fireEvent.click(menuTrigger());
		for (const item of screen.getAllByRole('menuitemcheckbox')) {
			expect(item.getAttribute('aria-checked')).toBe('true');
		}
	});
});
