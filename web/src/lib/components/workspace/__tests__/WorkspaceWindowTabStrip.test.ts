import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { browserSurfaceDescriptor, TERMINAL_LAUNCHER_ID } from '$lib/workspace/surface-types';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
import type { NotificationsStore } from '$lib/stores/notifications.svelte';
import Host from './WorkspaceWindowTabStripHost.svelte';

afterEach(cleanup);

function setup() {
	const layout = createWorkspaceLayoutStore();
	const browsers = ['local', 'remote'].map((executorId) =>
		browserSurfaceDescriptor({ executorId, runtimeId: 'runtime', tabId: 'same' }),
	);
	vi.spyOn(layout, 'surface').mockImplementation((id) =>
		id === TERMINAL_LAUNCHER_ID
			? { id, type: 'terminal-launcher' }
			: (browsers.find((tab) => tab.id === id) ?? null),
	);
	const order = [...browsers.map((tab) => tab.id), TERMINAL_LAUNCHER_ID];
	const workspace = {
		layout,
		closeSurface: vi.fn<WorkspaceCoordinator['closeSurface']>().mockResolvedValue(true),
		isSurfaceCloseBlocked: (id: string) => id === browsers[0].id,
	} satisfies Pick<WorkspaceCoordinator, 'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'>;
	const notifications = {
		error: vi.fn<NotificationsStore['error']>().mockReturnValue('notice'),
	} satisfies Pick<NotificationsStore, 'error'>;
	const onSelect = vi.fn();
	const onFocus = vi.fn();
	const strip = {
		windowId: 'window-main' as const,
		tabs: { order, activeId: order[0], mru: order },
		hiddenSurfaceIds: [],
		labelFor: (id: string) => browsers.find((tab) => tab.id === id)?.executorId ?? 'Launcher',
		onSelect,
		onFocus,
		dnd: new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit),
		isCurrent: true,
		readControlsWidth: () => 0,
	};
	const { rerender } = render(Host, { workspace, notifications, strip });
	Object.defineProperty(screen.getByRole('tablist', { name: 'Window views' }), 'clientWidth', {
		value: 800,
	});
	const tab = (name: string) => screen.getByRole('tab', { name });
	return { rerender, tab, workspace, notifications, strip, onSelect, onFocus, order };
}

it.each([
	['local', 'ArrowLeft', 'Launcher'],
	['Launcher', 'ArrowRight', 'local'],
	['remote', 'Home', 'local'],
	['remote', 'End', 'Launcher'],
])('moves focus from %s with %s without selecting', async (from, key, to) => {
	const { tab, onFocus, onSelect, strip } = setup();
	tab(from).focus();
	await fireEvent.keyDown(tab(from), { key });
	expect(document.activeElement).toBe(tab(to));
	expect(onFocus).toHaveBeenLastCalledWith(
		strip.tabs.order.find((id) => strip.labelFor(id) === to),
	);
	expect(onSelect).not.toHaveBeenCalled();
	expect(tab('local').getAttribute('aria-selected')).toBe('true');
});

it.each(['Enter', ' '])('selects the focused remote tab with %j', async (key) => {
	const { tab, onSelect, order } = setup();
	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key });
	expect(onSelect).toHaveBeenCalledExactlyOnceWith(order[1]);
});

it('distinguishes hosts for matching browser identities without a page URL', () => {
	const { tab } = setup();
	expect(tab('remote').title).toBe('remote\nHost remote');
	expect(tab('local').title).toBe('local\nHost local');
});

it('ignores Delete for a blocked tab and the launcher', async () => {
	const { tab, workspace } = setup();
	await fireEvent.keyDown(tab('local'), { key: 'Delete' });
	await fireEvent.keyDown(tab('Launcher'), { key: 'Delete' });
	expect(workspace.closeSurface).not.toHaveBeenCalled();
	expect(tab('Launcher').hasAttribute('aria-keyshortcuts')).toBe(false);
});

it('reports a late close failure without stealing focus from a different tab', async () => {
	const { rerender, tab, workspace, notifications, order, strip } = setup();
	const pending = Promise.withResolvers<boolean>();
	workspace.closeSurface.mockReturnValueOnce(pending.promise);
	const remote = tab('remote');
	remote.focus();
	await fireEvent.keyDown(remote, { key: 'Delete' });
	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	const remaining = order.filter((id) => id !== order[1]);
	await rerender({
		strip: { ...strip, tabs: { order: remaining, activeId: order[0], mru: remaining } },
	});
	expect(remote.isConnected).toBe(false);
	tab('Launcher').focus();
	pending.reject(new Error('Cannot close'));
	await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith('Cannot close'));
	await tick();
	expect(document.activeElement).toBe(tab('Launcher'));
});
