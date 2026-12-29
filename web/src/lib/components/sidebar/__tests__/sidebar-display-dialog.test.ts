import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
import {
	defaultSidebarDisplayPreferences,
	pickSidebarDisplayPreferences,
} from '$lib/sidebar/display/sidebar-display-options';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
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
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	render(SidebarDisplayDialogHost, { settings, transientLayers });
	return { settings, apply, transientLayers };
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
	await fireEvent.click(toggle('Collapse delegated chat trees by default'));
	expect(document.querySelectorAll('[data-sidebar-tree-guides]')).toHaveLength(2);
	expect(summary()).toContain('Failed build (Unread, Chat error), delegate of Verify release');
	await fireEvent.click(tab('Grouping'));
	await fireEvent.click(button('Add Project path grouping'));
	await fireEvent.click(button('Add Executor grouping'));
	expect(screen.queryByRole('combobox', { name: 'Chat layout' })).toBeNull();
	await fireEvent.click(tab('Layout'));
	await select('Chat layout', 'detailed');
	await fireEvent.click(tab('Position'));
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
	await fireEvent.click(button('Add Activity grouping'));
	expect(screen.queryByRole('button', { name: 'Add Activity grouping' })).toBeNull();
	expect(screen.queryByRole('button', { name: 'Reorder Activity' })).toBeNull();
	expect(
		screen.queryByText(
			'Drag to reorder, press the up and down arrow keys, or select for move options',
		),
	).toBeNull();
	await vi.waitFor(() => expect(document.activeElement).toBe(button('Add Status grouping')));
	expect(screen.getByText('Activity, position 1')).toBeTruthy();
	await select('Inactivity duration', '2-weeks');
	await fireEvent.click(button('Add Project path grouping'));
	expect(
		screen.getByText(
			'Drag to reorder, press the up and down arrow keys, or select for move options',
		),
	).toBeTruthy();
	await fireEvent.click(toggle('Combine nested paths'));
	const groupingOrder = () =>
		Array.from(document.querySelectorAll('[data-grouping-field]')).map((row) =>
			row.getAttribute('data-grouping-field'),
		);
	button('Reorder Activity').focus();
	await fireEvent.keyDown(button('Reorder Activity'), { key: 'ArrowUp' });
	expect(groupingOrder()).toEqual(['activity', 'project']);
	await fireEvent.keyDown(button('Reorder Activity'), { key: 'ArrowDown' });
	await vi.waitFor(() => expect(document.activeElement).toBe(button('Reorder Activity')));
	expect(groupingOrder()).toEqual(['project', 'activity']);
	expect(tab('Grouping').textContent).toContain('2');
	expect(screen.getByText('Activity, position 2')).toBeTruthy();
	await fireEvent.keyDown(button('Reorder Activity'), { key: 'ArrowDown' });
	expect(groupingOrder()).toEqual(['project', 'activity']);
	await fireEvent.click(button('Reorder Activity'));
	expect(screen.getByRole('menuitem', { name: 'Move down' }).getAttribute('aria-disabled')).toBe(
		'true',
	);
	await fireEvent.click(screen.getByRole('menuitem', { name: 'Move up' }));
	expect(groupingOrder()).toEqual(['activity', 'project']);
	await vi.waitFor(() => expect(document.activeElement).toBe(button('Reorder Activity')));
	await fireEvent.keyDown(button('Reorder Activity'), { key: 'ArrowDown' });
	await fireEvent.click(button('Remove Activity grouping'));
	await vi.waitFor(() => expect(document.activeElement).toBe(button('Add Activity grouping')));
	expect(screen.queryByText('Activity, position 2')).toBeNull();
	expect(screen.queryByRole('combobox', { name: 'Inactivity duration' })).toBeNull();
	await fireEvent.click(button('Add Activity grouping'));
	expect(screen.getByText('Activity, position 2')).toBeTruthy();
	expect(screen.getByRole('combobox', { name: 'Inactivity duration' })).toHaveProperty(
		'value',
		'2-weeks',
	);
	await fireEvent.click(button('Add Executor grouping'));
	await fireEvent.click(button('Add Status grouping'));
	await vi.waitFor(() => expect(document.activeElement).toBe(button('Reorder Status')));
	expect(screen.queryByRole('group', { name: 'Add grouping' })).toBeNull();
	await fireEvent.click(button('Remove Status grouping'));
	await fireEvent.click(button('Remove Executor grouping'));
	await fireEvent.click(tab('Layout'));
	expect(tab('Layout').getAttribute('aria-selected')).toBe('true');
	expect(screen.queryByRole('group', { name: 'Add grouping' })).toBeNull();
	await fireEvent.click(button('Apply'));
	expect(apply).toHaveBeenCalledOnce();
	expect(settings.sidebarGroupingFields.filter((f) => f.enabled).map((f) => f.field)).toEqual([
		'project',
		'activity',
	]);
	expect(settings.sidebarGroupNestedProjectPaths).toBe(true);
	expect(settings.sidebarSortMode).toBe('manual');
});

it('previews and saves idle filtering independently of the collapse default', async () => {
	createSettings().set('collapseDelegatedChatsByDefault', false);
	const { settings } = setup();
	const collapse = 'Collapse delegated chat trees by default';
	expect(summary()).toContain('Showing 5 of 6 sample chats');
	expect(summary()).not.toContain('Investigate failing tests');
	await select('Show idle delegated chats', 'never');
	expect(summary()).not.toContain('Failed build');
	await select('Show idle delegated chats', 'unread');
	expect(summary()).toContain('Investigate failing tests');
	await fireEvent.click(toggle(collapse));
	for (const mode of ['unread-errors', 'never', 'unread', 'all']) {
		await select('Show idle delegated chats', mode);
		expect(toggle(collapse)).toHaveProperty('disabled', false);
		expect(toggle(collapse).getAttribute('aria-checked')).toBe('true');
		expect(summary()).not.toContain('Failed build');
	}
	await fireEvent.click(toggle('Separate archived delegated chats'));
	expect(summary()).not.toContain('Previous release audit');
	await fireEvent.click(toggle('Nest delegated chats'));
	expect(screen.queryByRole('combobox', { name: 'Show idle delegated chats' })).toBeNull();
	expect(screen.queryByRole('switch', { name: collapse })).toBeNull();
	expect(summary()).toContain('Showing 6 of 6 sample chats');
	await fireEvent.click(toggle('Nest delegated chats'));
	expect(toggle('Separate archived delegated chats').getAttribute('aria-checked')).toBe('false');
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
	settings.set('collapseDelegatedChatsByDefault', false);
	settings.set('sidebarChatItemLayout', 'detailed');
	const original = pickSidebarDisplayPreferences(settings);
	render(SidebarDisplayDialogHost, { settings });
	await fireEvent.click(tab('Position'));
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
	expect(screen.queryByRole('tab', { name: 'Position' })).toBeNull();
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
	await fireEvent.click(tab('Position'));
	const auto = toggle('Auto-hide chat sidebar');
	expect(auto.hasAttribute('disabled')).toBe(false);
	await fireEvent.click(auto);
	expect(auto.hasAttribute('disabled')).toBe(true);
	await fireEvent.click(button('Apply'));
	expect(settings.chatListAutohide).toBe(false);
});

it('handles grouping drag cancellation, unrelated option updates, and menu suppression', async () => {
	const { transientLayers } = setup();
	await fireEvent.click(tab('Grouping'));
	await fireEvent.click(button('Add Project path grouping'));
	await fireEvent.click(button('Add Activity grouping'));
	await fireEvent.click(button('Add Status grouping'));

	const list = document.querySelector<HTMLOListElement>('ol')!;
	const rowHeights = [80, 80, 44];
	const rect = (top: number, height: number): DOMRect => new DOMRect(0, top, 300, height);
	list.getBoundingClientRect = () => rect(100, 204);
	Array.from(list.children).forEach((row, index) => {
		const top = 100 + rowHeights.slice(0, index).reduce((sum, h) => sum + h, 0);
		(row as HTMLElement).getBoundingClientRect = () => rect(top, rowHeights[index]!);
	});

	const statusHandle = button('Reorder Status');
	const captured = new Set<number>();
	statusHandle.setPointerCapture = vi.fn((id: number) => captured.add(id));
	statusHandle.hasPointerCapture = vi.fn((id: number) => captured.has(id));
	statusHandle.releasePointerCapture = vi.fn((id: number) => captured.delete(id));
	const scrollIntoView = vi.fn();
	statusHandle.scrollIntoView = scrollIntoView;

	const groupingOrder = () =>
		Array.from(document.querySelectorAll('[data-grouping-field]')).map((row) =>
			row.getAttribute('data-grouping-field'),
		);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 16,
		button: 0,
		isPrimary: true,
		ctrlKey: true,
		clientX: 20,
		clientY: 280,
	});
	expect(captured.has(16)).toBe(false);
	await fireEvent.pointerMove(statusHandle, { pointerId: 16, clientX: 20, clientY: 130 });
	await fireEvent.pointerUp(statusHandle, { pointerId: 16, clientX: 20, clientY: 130 });
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 17,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.click(statusHandle, { detail: 0 });
	expect(screen.queryByRole('menu')).toBeNull();
	const pendingArrowUp = new KeyboardEvent('keydown', {
		key: 'ArrowUp',
		bubbles: true,
		cancelable: true,
	});
	statusHandle.dispatchEvent(pendingArrowUp);
	expect(pendingArrowUp.defaultPrevented).toBe(true);
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);
	await fireEvent.pointerUp(statusHandle, { pointerId: 17, clientX: 20, clientY: 280 });
	expect(screen.queryByRole('menu')).toBeNull();

	statusHandle.focus();
	scrollIntoView.mockClear();
	await fireEvent.pointerDown(statusHandle, {
		pointerId: 18,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 18, clientX: 20, clientY: 282 });
	await fireEvent.keyDown(window, { key: 'Escape' });
	expect(screen.getByRole('dialog', { name: 'Configure sidebar' })).toBeTruthy();
	expect(captured.has(18)).toBe(false);
	await vi.waitFor(() => expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' }));
	await fireEvent.pointerUp(statusHandle, { pointerId: 18, clientX: 20, clientY: 282 });
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.queryByRole('menu')).toBeNull();
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 19,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	list.getBoundingClientRect = () => rect(160, 204);
	await fireEvent.pointerUp(statusHandle, { pointerId: 19, clientX: 20, clientY: 280 });
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.queryByRole('menu')).toBeNull();
	list.getBoundingClientRect = () => rect(100, 204);

	scrollIntoView.mockClear();
	await fireEvent.click(statusHandle, { detail: 0 });
	expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' });
	expect(screen.getByRole('menu')).toBeTruthy();
	await fireEvent.keyDown(window, { key: 'Escape' });
	await vi.waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

	const registerSpy = vi.spyOn(transientLayers, 'register');
	await fireEvent.pointerDown(statusHandle, {
		pointerId: 20,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	for (let step = 1; step <= 5; step++) {
		await fireEvent.pointerMove(statusHandle, {
			pointerId: 20,
			clientX: 20,
			clientY: 280 - step * 20,
		});
	}
	expect(registerSpy).toHaveBeenCalledTimes(1);
	await fireEvent.keyDown(window, { key: 'Escape' });
	registerSpy.mockRestore();

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 1,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 1, clientX: 60, clientY: 280 });
	await fireEvent.pointerUp(statusHandle, { pointerId: 1, clientX: 60, clientY: 280 });
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.queryByRole('menu')).toBeNull();
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 11,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerUp(statusHandle, { pointerId: 11, clientX: 160, clientY: 280 });
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.queryByRole('menu')).toBeNull();

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 12,
		pointerType: 'touch',
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, {
		pointerId: 12,
		pointerType: 'touch',
		clientX: 26,
		clientY: 286,
	});
	await fireEvent.pointerUp(statusHandle, {
		pointerId: 12,
		pointerType: 'touch',
		clientX: 26,
		clientY: 286,
	});
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.getByRole('menu')).toBeTruthy();
	const moveUpItem = screen.getByRole('menuitem', { name: 'Move up' });
	await fireEvent.pointerDown(moveUpItem, { pointerId: 14, button: 0, isPrimary: true });
	await fireEvent.keyDown(window, { key: 'Escape' });
	await fireEvent.pointerUp(moveUpItem, { pointerId: 14, button: 0, isPrimary: true });
	await fireEvent.click(moveUpItem);
	await vi.waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	statusHandle.focus();
	scrollIntoView.mockClear();
	await fireEvent.pointerDown(statusHandle, {
		pointerId: 15,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 15, clientX: 20, clientY: 130 });
	await fireEvent.pointerUp(statusHandle, { pointerId: 15, clientX: 20, clientY: 280 });
	await vi.waitFor(() => expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' }));
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	statusHandle.focus();
	scrollIntoView.mockClear();
	await fireEvent.pointerDown(statusHandle, {
		pointerId: 13,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 13, clientX: 20, clientY: 130 });
	expect(captured.has(13)).toBe(true);
	(list.children[1] as HTMLElement).getBoundingClientRect = () => rect(180, 56);
	await fireEvent.pointerUp(statusHandle, { pointerId: 13, clientX: 20, clientY: 130 });
	expect(captured.has(13)).toBe(false);
	await vi.waitFor(() => expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' }));
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);
	(list.children[1] as HTMLElement).getBoundingClientRect = () => rect(180, 80);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 2,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 2, clientX: 20, clientY: 130 });
	expect(captured.has(2)).toBe(true);

	await fireEvent.click(statusHandle, { detail: 0 });
	expect(screen.queryByRole('menu')).toBeNull();

	await fireEvent.click(toggle('Combine nested paths'));
	expect(captured.has(2)).toBe(true);

	statusHandle.focus();
	scrollIntoView.mockClear();
	await fireEvent.keyDown(window, { key: 'Escape' });
	expect(screen.getByRole('dialog', { name: 'Configure sidebar' })).toBeTruthy();
	expect(captured.has(2)).toBe(false);
	await vi.waitFor(() => expect(scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' }));
	await fireEvent.click(statusHandle, { detail: 1 });
	expect(screen.queryByRole('menu')).toBeNull();
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	await fireEvent.pointerDown(statusHandle, {
		pointerId: 3,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandle, { pointerId: 3, clientX: 20, clientY: 130 });
	await fireEvent.click(tab('Layout'));
	expect(captured.has(3)).toBe(false);
	await fireEvent.click(tab('Grouping'));
	expect(groupingOrder()).toEqual(['project', 'activity', 'status']);

	const listAfterTab = document.querySelector<HTMLOListElement>('ol')!;
	listAfterTab.getBoundingClientRect = () => rect(100, 204);
	Array.from(listAfterTab.children).forEach((row, index) => {
		const top = 100 + rowHeights.slice(0, index).reduce((sum, h) => sum + h, 0);
		(row as HTMLElement).getBoundingClientRect = () => rect(top, rowHeights[index]!);
	});
	const statusHandleAfterTab = button('Reorder Status');
	statusHandleAfterTab.setPointerCapture = vi.fn((id: number) => captured.add(id));
	statusHandleAfterTab.hasPointerCapture = vi.fn((id: number) => captured.has(id));
	statusHandleAfterTab.releasePointerCapture = vi.fn((id: number) => captured.delete(id));

	await fireEvent.pointerDown(statusHandleAfterTab, {
		pointerId: 4,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 280,
	});
	await fireEvent.pointerMove(statusHandleAfterTab, { pointerId: 4, clientX: 20, clientY: 130 });
	await fireEvent.click(button('Remove Project path grouping'));
	expect(captured.has(4)).toBe(false);
	await fireEvent.pointerUp(statusHandleAfterTab, { pointerId: 4, clientX: 20, clientY: 130 });
	expect(groupingOrder()).toEqual(['activity', 'status']);

	Array.from(listAfterTab.children).forEach((row, index) => {
		const heights = [80, 44];
		const top = 100 + heights.slice(0, index).reduce((sum, h) => sum + h, 0);
		(row as HTMLElement).getBoundingClientRect = () => rect(top, heights[index]!);
	});
	await fireEvent.pointerDown(statusHandleAfterTab, {
		pointerId: 5,
		button: 0,
		isPrimary: true,
		clientX: 20,
		clientY: 200,
	});
	await fireEvent.pointerMove(statusHandleAfterTab, { pointerId: 5, clientX: 20, clientY: 192 });
	await fireEvent.pointerUp(statusHandleAfterTab, { pointerId: 5, clientX: 20, clientY: 110 });
	expect(groupingOrder()).toEqual(['status', 'activity']);

	await fireEvent.click(button('Reset'));
	expect(screen.queryByText('Status, position 1')).toBeNull();
	await fireEvent.click(button('Add Activity grouping'));
	expect(screen.getByText('Activity, position 1')).toBeTruthy();
});
