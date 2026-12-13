import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
import { defaultSidebarDisplayPreferences } from '$lib/sidebar/display/sidebar-display-options';
import SidebarDisplayFields from '../SidebarDisplayFields.svelte';
import SidebarDisplayDialogHost from './SidebarDisplayDialogHost.svelte';

beforeEach(() => localStorage.clear());
afterEach(cleanup);

function idleVisibility(name: string) {
	const group = screen.getByRole('group', { name: 'Show idle delegated chats when' });
	return within(group).getByRole('radio', { name });
}

function previewSummary() {
	return document.querySelector('[data-sidebar-display-preview] > .sr-only')?.textContent;
}

it('keeps display and onboarding radio selections independent when both are mounted', async () => {
	const value = defaultSidebarDisplayPreferences();
	const dialog = render(SidebarDisplayFields, { value, onChange: vi.fn() });
	const onboarding = render(SidebarDisplayFields, { value, onChange: vi.fn() });
	for (const [original, alternative] of [
		['Unread with errors', 'Never'],
		['Single-line', 'Detailed'],
	]) {
		await fireEvent.click(within(onboarding.container).getByRole('radio', { name: alternative }));
		expect(within(dialog.container).getByRole('radio', { name: original })).toHaveProperty(
			'checked',
			true,
		);
	}
});

it('previews drafts without writes and discards Cancel', async () => {
	const settings = createLocalSettingsStore();
	settings.set('sidebarNestDelegatedChats', false);
	settings.set('sidebarHideIdleDelegatedChats', false);
	const apply = vi.spyOn(settings, 'setSidebarDisplay');
	render(SidebarDisplayDialogHost, { settings });
	expect(document.querySelector('[data-sidebar-tree-guides]')).toBeNull();
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Nest delegated chats' }));
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(2);
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Project path' }));
	await fireEvent.click(screen.getByRole('radio', { name: 'Detailed' }));
	const preview = document.querySelector('[data-sidebar-display-preview]')!;
	expect(preview.querySelectorAll('[data-typography-chat-list]')).toHaveLength(5);
	expect(preview.querySelectorAll('[data-sidebar-project-header]')).toHaveLength(4);
	expect(preview.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(0);
	expect(preview.querySelectorAll('[data-sidebar-delegation-arrow]')).toHaveLength(2);
	expect(preview.querySelector('[inert]')).toBeTruthy();
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Executor' }));
	expect(
		[...preview.querySelectorAll('[data-sidebar-executor-header]')].map((header) =>
			header.getAttribute('title'),
		),
	).toEqual(['Local', 'Remote']);
	expect(settings.sidebarChatItemLayout).toBe('single-line');
	expect(apply).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect(apply).not.toHaveBeenCalled();
	expect(screen.queryByRole('dialog')).toBeNull();
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	settings.destroy();
});

it('retains moved-field focus, applies nesting with display fields, and preserves sort mode', async () => {
	const settings = createLocalSettingsStore();
	settings.set('sidebarNestDelegatedChats', false);
	settings.set('sidebarSortMode', 'manual');
	const apply = vi.spyOn(settings, 'setSidebarDisplay');
	render(SidebarDisplayDialogHost, { settings });
	const up = screen.getByRole('button', { name: 'Move Project path up' });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Nest delegated chats' }));
	up.focus();
	await fireEvent.click(up);
	expect(
		document.activeElement?.closest('[data-grouping-field]')?.getAttribute('data-grouping-field'),
	).toBe('project');
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Project path' }));
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Combine nested paths' }));
	await fireEvent.click(screen.getByRole('radio', { name: 'Compact' }));
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Activity' }));
	const duration = screen.getByRole('combobox', { name: 'Inactivity duration' });
	expect(within(duration).getAllByRole('option')).toHaveLength(9);
	await fireEvent.change(duration, { target: { value: '2-weeks' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(apply).toHaveBeenCalledOnce();
	expect(settings.sidebarGroupingFields[0]).toEqual({ field: 'project', enabled: true });
	expect(settings.sidebarChatItemLayout).toBe('compact');
	expect(settings.sidebarInactivityDuration).toBe('2-weeks');
	expect(settings.sidebarGroupNestedProjectPaths).toBe(true);
	expect(settings.sidebarNestDelegatedChats).toBe(true);
	expect(settings.sidebarSortMode).toBe('manual');
	settings.destroy();
});

it('resets only the draft and keeps inactive options disabled', async () => {
	const settings = createLocalSettingsStore();
	settings.set('sidebarSeparateArchivedBranches', false);
	settings.set('sidebarHideIdleDelegatedChats', false);
	settings.set('sidebarIdleDelegateVisibility', 'never');
	settings.set('sidebarChatItemLayout', 'detailed');
	settings.toggle('sidebarNestDelegatedChats');
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
	expect(settings.sidebarChatItemLayout).toBe('detailed');
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	expect(settings.sidebarSeparateArchivedBranches).toBe(false);
	expect(screen.getByRole('checkbox', { name: 'Separate archived branches' })).toHaveProperty(
		'checked',
		true,
	);
	expect(screen.getByRole('checkbox', { name: 'Nest delegated chats' })).toHaveProperty(
		'checked',
		true,
	);
	expect(screen.getByRole('checkbox', { name: 'Hide idle delegated chats' })).toHaveProperty(
		'checked',
		true,
	);
	expect(settings.sidebarHideIdleDelegatedChats).toBe(false);
	expect(screen.getByRole('radio', { name: 'Single-line' })).toHaveProperty('checked', true);
	expect(screen.getByRole('checkbox', { name: 'Combine nested paths' })).toHaveProperty(
		'disabled',
		true,
	);
	expect(screen.getByRole('combobox', { name: 'Inactivity duration' })).toHaveProperty(
		'disabled',
		true,
	);
	expect(idleVisibility('Unread with errors')).toHaveProperty('checked', true);
	expect(settings.sidebarIdleDelegateVisibility).toBe('never');
	expect(within(screen.getByRole('dialog')).queryByRole('radio', { name: 'Manual' })).toBeNull();
	await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
	expect(settings.sidebarChatItemLayout).toBe('detailed');
	settings.destroy();
});

it('previews archive separation and retains its draft while nesting is disabled', async () => {
	const settings = createLocalSettingsStore();
	settings.set('sidebarHideIdleDelegatedChats', false);
	render(SidebarDisplayDialogHost, { settings });
	const separate = screen.getByRole('checkbox', { name: 'Separate archived branches' });
	const nesting = screen.getByRole('checkbox', { name: 'Nest delegated chats' });
	expect(separate).toHaveProperty('disabled', false);
	expect(separate).toHaveProperty('checked', true);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(2);
	await fireEvent.click(separate);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(3);
	expect(settings.sidebarSeparateArchivedBranches).toBe(true);
	await fireEvent.click(nesting);
	expect(separate).toHaveProperty('disabled', true);
	expect(separate).toHaveProperty('checked', false);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(0);
	await fireEvent.click(nesting);
	expect(separate).toHaveProperty('checked', false);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(3);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarSeparateArchivedBranches).toBe(false);
	const restored = createLocalSettingsStore();
	expect(restored.sidebarSeparateArchivedBranches).toBe(false);
	restored.destroy();
	settings.destroy();
});

it('hides idle delegates in the preview by default and applies an opt-out', async () => {
	const settings = createLocalSettingsStore();
	render(SidebarDisplayDialogHost, { settings });
	const hideIdle = screen.getByRole('checkbox', { name: 'Hide idle delegated chats' });
	const nesting = screen.getByRole('checkbox', { name: 'Nest delegated chats' });
	const preview = document.querySelector('[data-sidebar-display-preview]')!;
	const rows = () => preview.querySelectorAll('[data-typography-chat-list]');
	expect(hideIdle).toHaveProperty('checked', true);
	expect(rows()).toHaveLength(4);
	expect(previewSummary()).toContain('Showing 4 of 5 sample chats');
	expect(previewSummary()).toContain('Release audit, parent chat on Local');
	expect(previewSummary()).toContain(
		'Failed build (Unread, Chat error), delegate of Release audit on Local',
	);
	expect(previewSummary()).toContain('Weekly notes, independent chat on Remote');
	expect(previewSummary()).toContain(
		'Previous release audit (Archived), delegate of Release audit on Local',
	);
	expect(previewSummary()).not.toContain('Investigate failing tests');
	const separate = screen.getByRole('checkbox', { name: 'Separate archived branches' });
	await fireEvent.click(separate);
	expect(rows()).toHaveLength(3);
	expect(preview.textContent).not.toContain('Previous release audit');
	expect(previewSummary()).toContain('Showing 3 of 5 sample chats');
	await fireEvent.click(separate);
	await fireEvent.click(nesting);
	expect(hideIdle).toHaveProperty('disabled', true);
	expect(hideIdle).toHaveProperty('checked', true);
	expect(idleVisibility('Unread with errors')).toHaveProperty('disabled', true);
	expect(rows()).toHaveLength(5);
	expect(previewSummary()).toContain('Showing 5 of 5 sample chats');
	await fireEvent.click(nesting);
	await fireEvent.click(hideIdle);
	expect(idleVisibility('Unread with errors')).toHaveProperty('disabled', true);
	expect(rows()).toHaveLength(5);
	expect(preview.textContent).toContain('Investigate failing tests');
	expect(previewSummary()).toContain('Showing 5 of 5 sample chats');
	expect(settings.sidebarHideIdleDelegatedChats).toBe(true);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarHideIdleDelegatedChats).toBe(false);
	const restored = createLocalSettingsStore();
	expect(restored.sidebarHideIdleDelegatedChats).toBe(false);
	restored.destroy();
	settings.destroy();
});

it('previews each idle delegate choice and keeps it when the master switch is off', async () => {
	const settings = createLocalSettingsStore();
	settings.set('sidebarSeparateArchivedBranches', false);
	render(SidebarDisplayDialogHost, { settings });
	const unread = idleVisibility('Unread');
	const preview = document.querySelector('[data-sidebar-display-preview]')!;
	const hideIdle = screen.getByRole('checkbox', { name: 'Hide idle delegated chats' });
	expect(idleVisibility('Unread with errors')).toHaveProperty('checked', true);
	expect(preview.querySelector('[data-status="error"]')).toBeTruthy();
	await fireEvent.click(idleVisibility('Never'));
	expect(preview.querySelector('[data-status="error"]')).toBeNull();
	expect(previewSummary()).toContain('Showing 2 of 5 sample chats');
	await fireEvent.click(unread);
	expect(preview.textContent).toContain('Investigate failing tests');
	expect(previewSummary()).toContain('Investigate failing tests (Unread)');
	expect(previewSummary()).toContain('Failed build (Unread, Chat error)');
	expect(preview.querySelector('[data-status="error"]')).toBeTruthy();
	expect(previewSummary()).toContain('Showing 4 of 5 sample chats');
	await fireEvent.click(hideIdle);
	expect(previewSummary()).toContain('Showing 5 of 5 sample chats');
	expect(unread).toHaveProperty('disabled', true);
	expect(unread).toHaveProperty('checked', true);
	expect(settings.sidebarIdleDelegateVisibility).toBe('unread-errors');
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	const restored = createLocalSettingsStore();
	expect(restored.sidebarIdleDelegateVisibility).toBe('unread');
	expect(restored.sidebarHideIdleDelegatedChats).toBe(false);
	restored.destroy();
	settings.destroy();
});

it('discards an idle delegate opt-out on Cancel', async () => {
	const settings = createLocalSettingsStore();
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(idleVisibility('Never'));
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Hide idle delegated chats' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect(settings.sidebarHideIdleDelegatedChats).toBe(true);
	expect(settings.sidebarIdleDelegateVisibility).toBe('unread-errors');
	settings.destroy();
});

it('discards archive separation on Cancel', async () => {
	const settings = createLocalSettingsStore();
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Separate archived branches' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect(settings.sidebarSeparateArchivedBranches).toBe(true);
	settings.destroy();
});

it('applies nested, ungrouped defaults after Reset', async () => {
	const settings = createLocalSettingsStore();
	settings.set('collapseDelegatedChatsByDefault', true);
	settings.set('sidebarNestDelegatedChats', false);
	settings.set('sidebarGroupingFields', [{ field: 'project', enabled: true }]);
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
	expect(settings.collapseDelegatedChatsByDefault).toBe(true);
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	expect(settings.sidebarGroupingFields.find((field) => field.field === 'project')?.enabled).toBe(
		true,
	);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarNestDelegatedChats).toBe(true);
	expect(settings.sidebarGroupingFields.filter((field) => field.enabled)).toEqual([]);
	const restored = createLocalSettingsStore();
	expect(restored.collapseDelegatedChatsByDefault).toBe(true);
	restored.destroy();
	settings.destroy();
});
