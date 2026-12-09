import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
import SidebarDisplayDialogHost from './SidebarDisplayDialogHost.svelte';

beforeEach(() => localStorage.clear());
afterEach(cleanup);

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
	expect(preview.querySelectorAll('[data-typography-chat-list]')).toHaveLength(4);
	expect(preview.querySelectorAll('[data-sidebar-project-header]')).toHaveLength(3);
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
	expect(screen.getAllByRole('option')).toHaveLength(9);
	await fireEvent.change(screen.getByRole('combobox'), { target: { value: '2-weeks' } });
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
	settings.set('sidebarSeparateArchivedBranches', true);
	settings.set('sidebarHideIdleDelegatedChats', false);
	settings.set('sidebarChatItemLayout', 'detailed');
	settings.toggle('sidebarNestDelegatedChats');
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
	expect(settings.sidebarChatItemLayout).toBe('detailed');
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	expect(settings.sidebarSeparateArchivedBranches).toBe(true);
	expect(screen.getByRole('checkbox', { name: 'Separate archived branches' })).toHaveProperty(
		'checked',
		false,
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
	expect(screen.getByRole('combobox')).toHaveProperty('disabled', true);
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
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(2);
	await fireEvent.click(separate);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(1);
	expect(settings.sidebarSeparateArchivedBranches).toBe(false);
	await fireEvent.click(nesting);
	expect(separate).toHaveProperty('disabled', true);
	expect(separate).toHaveProperty('checked', true);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(0);
	await fireEvent.click(nesting);
	expect(separate).toHaveProperty('checked', true);
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(1);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarSeparateArchivedBranches).toBe(true);
	const restored = createLocalSettingsStore();
	expect(restored.sidebarSeparateArchivedBranches).toBe(true);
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
	const summary = () => preview.querySelector(':scope > .sr-only')?.textContent;
	expect(hideIdle).toHaveProperty('checked', true);
	expect(rows()).toHaveLength(3);
	expect(preview.textContent).not.toContain('Previous release audit');
	expect(summary()).toMatch(/^Three sample chats/);
	const separate = screen.getByRole('checkbox', { name: 'Separate archived branches' });
	await fireEvent.click(separate);
	expect(rows()).toHaveLength(4);
	expect(summary()).toMatch(/^Four sample chats/);
	await fireEvent.click(separate);
	await fireEvent.click(nesting);
	expect(hideIdle).toHaveProperty('disabled', true);
	expect(hideIdle).toHaveProperty('checked', true);
	expect(rows()).toHaveLength(4);
	expect(summary()).toMatch(/^Four sample chats/);
	await fireEvent.click(nesting);
	await fireEvent.click(hideIdle);
	expect(rows()).toHaveLength(4);
	expect(preview.textContent).toContain('Previous release audit');
	expect(summary()).toMatch(/^Four sample chats/);
	expect(settings.sidebarHideIdleDelegatedChats).toBe(true);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarHideIdleDelegatedChats).toBe(false);
	const restored = createLocalSettingsStore();
	expect(restored.sidebarHideIdleDelegatedChats).toBe(false);
	restored.destroy();
	settings.destroy();
});

it('discards an idle delegate opt-out on Cancel', async () => {
	const settings = createLocalSettingsStore();
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Hide idle delegated chats' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect(settings.sidebarHideIdleDelegatedChats).toBe(true);
	settings.destroy();
});

it('discards archive separation on Cancel', async () => {
	const settings = createLocalSettingsStore();
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Separate archived branches' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect(settings.sidebarSeparateArchivedBranches).toBe(false);
	settings.destroy();
});

it('applies nested, ungrouped defaults after Reset', async () => {
	const settings = createLocalSettingsStore();
	settings.set('collapseDelegatedChatsByDefault', false);
	settings.set('sidebarNestDelegatedChats', false);
	settings.set('sidebarGroupingFields', [{ field: 'project', enabled: true }]);
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(screen.getByRole('button', { name: 'Reset to defaults' }));
	expect(settings.collapseDelegatedChatsByDefault).toBe(false);
	expect(settings.sidebarNestDelegatedChats).toBe(false);
	expect(settings.sidebarGroupingFields.find((field) => field.field === 'project')?.enabled).toBe(
		true,
	);
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	expect(settings.sidebarNestDelegatedChats).toBe(true);
	expect(settings.sidebarGroupingFields.filter((field) => field.enabled)).toEqual([]);
	const restored = createLocalSettingsStore();
	expect(restored.collapseDelegatedChatsByDefault).toBe(false);
	restored.destroy();
	settings.destroy();
});
