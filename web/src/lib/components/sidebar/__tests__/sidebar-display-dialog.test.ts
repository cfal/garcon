import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
import {
	defaultSidebarDisplayPreferences,
	pickSidebarDisplayPreferences,
} from '$lib/sidebar/display/sidebar-display-options';
import SidebarDisplayDialogHost from './SidebarDisplayDialogHost.svelte';

beforeEach(() => localStorage.clear());
afterEach(cleanup);

function createSettings() {
	const settings = createLocalSettingsStore();
	onTestFinished(() => settings.destroy());
	return settings;
}

function setup() {
	const settings = createSettings();
	const apply = vi.spyOn(settings, 'setSidebarDisplay');
	render(SidebarDisplayDialogHost, { settings });
	return { settings, apply };
}

function button(name: string) {
	return screen.getByRole('button', { name });
}

function tab(name: string) {
	return screen.getByRole('tab', { name });
}

function toggle(name: string) {
	return screen.getByRole('switch', { name });
}

function select(name: string, value: string) {
	return fireEvent.change(screen.getByRole('combobox', { name }), { target: { value } });
}

function summary() {
	return document.querySelector('[data-sidebar-display-preview] > span.sr-only')?.textContent;
}

it('previews nested drafts without writes and discards Cancel', async () => {
	const { settings, apply } = setup();
	expect(screen.getByRole('dialog', { name: 'Configure sidebar' })).toBeTruthy();
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(2);
	expect(summary()).toContain('Failed build (Unread, Chat error), delegate of Verify release');
	await fireEvent.click(tab('Grouping'));
	await select('Add grouping', 'project');
	await select('Add grouping', 'executor');
	expect(screen.queryByRole('combobox', { name: 'Chat layout' })).toBeNull();
	await fireEvent.click(tab('Layout'));
	await select('Chat layout', 'detailed');
	await fireEvent.click(screen.getByRole('radio', { name: 'Right' }));
	const preview = document.querySelector('[data-sidebar-display-preview]')!;
	expect(preview.querySelectorAll('[data-typography-chat-list]')).toHaveLength(5);
	expect(preview.querySelectorAll('[data-sidebar-project-header]').length).toBeGreaterThan(1);
	expect(preview.querySelector('[data-sidebar-executor-header]')).toBeTruthy();
	expect(preview.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(0);
	expect(preview.querySelectorAll('[data-sidebar-delegation-arrow]')).toHaveLength(2);
	expect(preview.querySelector('[inert]')).toBeTruthy();
	expect(apply).not.toHaveBeenCalled();
	await fireEvent.click(button('Cancel'));
	expect(screen.queryByRole('dialog')).toBeNull();
	expect(pickSidebarDisplayPreferences(settings)).toEqual(defaultSidebarDisplayPreferences());
});

it('orders only active groups, keeps keyboard focus and preserves dependent choices', async () => {
	const { settings, apply } = setup();
	settings.set('sidebarSortMode', 'manual');
	await fireEvent.click(tab('Grouping'));
	expect(screen.queryByRole('combobox', { name: 'Inactivity duration' })).toBeNull();
	expect(screen.queryByRole('switch', { name: 'Combine nested paths' })).toBeNull();
	await select('Add grouping', 'activity');
	expect(screen.queryByRole('option', { name: 'Activity' })).toBeNull();
	expect(screen.queryByRole('button', { name: 'Move Activity up' })).toBeNull();
	await select('Inactivity duration', '2-weeks');
	await select('Add grouping', 'project');
	await fireEvent.click(toggle('Combine nested paths'));
	const up = button('Move Project path up');
	up.focus();
	await fireEvent.click(up);
	expect(
		document.activeElement?.closest('[data-grouping-field]')?.getAttribute('data-grouping-field'),
	).toBe('project');
	expect(tab('Grouping').textContent).toContain('2');
	await fireEvent.click(button('Remove Activity grouping'));
	expect(screen.queryByRole('combobox', { name: 'Inactivity duration' })).toBeNull();
	await select('Add grouping', 'activity');
	expect(screen.getByRole('combobox', { name: 'Inactivity duration' })).toHaveProperty(
		'value',
		'2-weeks',
	);
	await fireEvent.click(tab('Layout'));
	expect(tab('Layout').getAttribute('aria-selected')).toBe('true');
	expect(screen.queryByRole('combobox', { name: 'Add grouping' })).toBeNull();
	await fireEvent.click(button('Apply'));
	expect(apply).toHaveBeenCalledOnce();
	expect(settings.sidebarGroupingFields.filter((f) => f.enabled).map((f) => f.field)).toEqual([
		'project',
		'activity',
	]);
	expect(settings.sidebarGroupNestedProjectPaths).toBe(true);
	expect(settings.sidebarSortMode).toBe('manual');
});

it('previews each idle filter and enables the collapse default only for unfiltered trees', async () => {
	const { settings } = setup();
	const collapse = 'Collapse delegated chat trees by default';
	const hint = 'Set “Show idle chats” to “All” to enable this option.';
	const filtered = screen.getByRole('switch', { name: collapse, description: hint });
	expect(filtered).toHaveProperty('disabled', true);
	await fireEvent.click(filtered);
	expect(filtered.getAttribute('aria-checked')).toBe('false');
	expect(summary()).toContain('Showing 5 of 6 sample chats');
	expect(summary()).not.toContain('Investigate failing tests');
	await select('Show idle chats', 'never');
	expect(toggle(collapse)).toHaveProperty('disabled', true);
	expect(summary()).not.toContain('Failed build');
	await select('Show idle chats', 'unread');
	expect(toggle(collapse)).toHaveProperty('disabled', true);
	expect(summary()).toContain('Investigate failing tests');
	await select('Show idle chats', 'all');
	expect(toggle(collapse)).toHaveProperty('disabled', false);
	expect(screen.queryByText(hint)).toBeNull();
	await fireEvent.click(toggle(collapse));
	expect(summary()).not.toContain('Failed build');
	await select('Show idle chats', 'unread-errors');
	expect(toggle(collapse)).toHaveProperty('disabled', true);
	expect(toggle(collapse).getAttribute('aria-checked')).toBe('true');
	expect(summary()).toContain('Failed build');
	await select('Show idle chats', 'unread');
	expect(summary()).toContain('Investigate failing tests');
	await select('Show idle chats', 'all');
	expect(toggle(collapse).getAttribute('aria-checked')).toBe('true');
	await fireEvent.click(toggle('Separate archived branches'));
	expect(summary()).not.toContain('Previous release audit');
	await fireEvent.click(toggle('Nest delegated chats'));
	expect(screen.queryByRole('combobox', { name: 'Show idle chats' })).toBeNull();
	expect(screen.queryByRole('switch', { name: collapse })).toBeNull();
	expect(summary()).toContain('Showing 6 of 6 sample chats');
	await fireEvent.click(toggle('Nest delegated chats'));
	expect(toggle('Separate archived branches').getAttribute('aria-checked')).toBe('false');
	expect(settings.collapseDelegatedChatsByDefault).toBe(false);
	await fireEvent.click(button('Apply'));
	const restored = createSettings();
	expect(restored.sidebarSeparateArchivedBranches).toBe(false);
	expect(restored.sidebarHideIdleDelegatedChats).toBe(false);
	expect(restored.sidebarIdleDelegateVisibility).toBe('unread');
	expect(restored.collapseDelegatedChatsByDefault).toBe(true);
});

it.each(['Escape', 'Apply'])('resets the draft only until Apply (%s)', async (action) => {
	const settings = createSettings();
	settings.set('chatListDock', 'right');
	settings.set('chatListAutohide', true);
	settings.set('fullscreenCoversSidebar', false);
	settings.set('collapseDelegatedChatsByDefault', true);
	settings.set('sidebarChatItemLayout', 'detailed');
	const original = pickSidebarDisplayPreferences(settings);
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(button('Reset'));
	expect(screen.getByRole('radio', { name: 'Left' })).toHaveProperty('checked', true);
	expect(pickSidebarDisplayPreferences(settings)).toEqual(original);
	if (action === 'Apply') await fireEvent.click(button(action));
	else await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
	expect(pickSidebarDisplayPreferences(settings)).toEqual(
		action === 'Apply' ? defaultSidebarDisplayPreferences() : original,
	);
});

it('excludes desktop options from mobile display and reset', async () => {
	const settings = createSettings();
	settings.set('chatListDock', 'right');
	settings.set('chatListAutohide', true);
	settings.set('fullscreenCoversSidebar', false);
	render(SidebarDisplayDialogHost, { settings, isMobile: true });
	expect(screen.queryByRole('radiogroup', { name: 'Position' })).toBeNull();
	expect(screen.queryByRole('switch', { name: 'Auto-hide chat sidebar' })).toBeNull();
	await fireEvent.click(button('Reset'));
	await fireEvent.click(button('Apply'));
	expect(settings.chatListDock).toBe('right');
	expect(settings.chatListAutohide).toBe(true);
	expect(settings.fullscreenCoversSidebar).toBe(false);
});

it('lets non-hover devices disable an existing auto-hide preference', async () => {
	vi.stubGlobal(
		'matchMedia',
		(media: string) =>
			({
				media,
				matches: false,
				addEventListener: () => undefined,
				removeEventListener: () => undefined,
			}) satisfies Pick<
				MediaQueryList,
				'media' | 'matches' | 'addEventListener' | 'removeEventListener'
			>,
	);
	onTestFinished(() => {
		vi.unstubAllGlobals();
	});
	const settings = createSettings();
	settings.set('chatListAutohide', true);
	render(SidebarDisplayDialogHost, { settings });
	const auto = toggle('Auto-hide chat sidebar');
	expect(auto.hasAttribute('disabled')).toBe(false);
	await fireEvent.click(auto);
	expect(auto.hasAttribute('disabled')).toBe(true);
	await fireEvent.click(button('Apply'));
	expect(settings.chatListAutohide).toBe(false);
});
