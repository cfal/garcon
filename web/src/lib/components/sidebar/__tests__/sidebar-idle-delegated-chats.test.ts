import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, expect, it, onTestFinished } from 'vitest';
import { SidebarProjectCollapseStore } from '$lib/sidebar/projects/sidebar-project-collapse.svelte';
import { chat, delegated } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import SidebarHost from './SidebarHost.svelte';

afterEach(() => {
	cleanup();
	localStorage.removeItem(LOCAL_STORAGE_KEYS.sidebarProjectCollapse);
});

const working = { isProcessing: true, processingPhase: 'running' } as const;
const hideIdleLabel = 'Hide idle delegated chats';

function row(container: HTMLElement, id: string): HTMLElement | null {
	return container.querySelector<HTMLElement>(`[data-sidebar-virtual-row="${id}"]`);
}

async function openDisplay(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
	const menu = within(await screen.findByRole('menu'));
	expect(menu.queryByRole('menuitemcheckbox', { name: hideIdleLabel })).toBeNull();
	expect(menu.queryByRole('menuitemradio', { name: 'Unread with errors' })).toBeNull();
	await fireEvent.click(menu.getByRole('menuitem', { name: 'Configure sidebar' }));
	await screen.findByRole('dialog');
	await fireEvent.click(screen.getByRole('button', { name: 'Delegated chats' }));
}

async function applyDisplay(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Apply' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
}

it('gives active branches the same indentation when one has a hidden inactive delegate', async () => {
	const recent = { createdAt: '2025-01-01T00:00:00Z', lastActivityAt: '2025-01-01T12:00:00Z' };
	const { container } = render(SidebarHost, {
		chats: [
			chat('first', recent),
			delegated('first-task', 'first', { ...recent, ...working }),
			chat('second', recent),
			delegated('second-task', 'second', { ...recent, ...working }),
			delegated('old', 'second', { createdAt: '2024-12-01T00:00:00Z', lastActivityAt: null }),
		],
		sidebarGroupingFields: [{ field: 'activity', enabled: true }],
		sidebarChatItemLayout: 'single-line',
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	const sections = () =>
		[...container.querySelectorAll('[data-sidebar-section-header]')].map((header) =>
			header.getAttribute('data-sidebar-section-header'),
		);
	expect(row(container, 'old')).toBeNull();
	expect(sections()).toEqual(['active']);
	for (const id of ['first-task', 'second-task']) {
		expect(row(container, id)?.getAttribute('data-sidebar-row-depth')).toBe('2');
	}
	await openDisplay();
	await fireEvent.change(screen.getByRole('combobox', { name: 'Show idle chats' }), { target: { value: 'all' } });
	await applyDisplay();
	await waitFor(() => expect(row(container, 'old')).toBeTruthy());
	expect(sections()).toEqual(['active', 'active', 'inactive']);
});

it('hides idle delegates but keeps idle top-level chats, toggled from Sidebar display', async () => {
	const { container } = render(SidebarHost, {
		chats: [
			chat('parent'),
			delegated('idle', 'parent'),
			delegated('finished', 'parent', { isUnread: true, activityStatus: 'complete' }),
			delegated('working', 'parent', working),
			chat('solo'),
		],
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		sidebarIdleDelegateVisibility: 'unread',
		autoLoadSavedSearches: false,
	});
	expect(row(container, 'parent')).toBeTruthy();
	expect(row(container, 'solo')).toBeTruthy();
	expect(row(container, 'working')).toBeTruthy();
	expect(row(container, 'idle')).toBeNull();
	await openDisplay();
	const visibility = screen.getByRole('combobox', { name: 'Show idle chats' });
	expect(visibility).toHaveProperty('value', 'unread');
	await fireEvent.change(visibility, { target: { value: 'all' } });
	await applyDisplay();
	await waitFor(() => expect(row(container, 'idle')).toBeTruthy());
	await openDisplay();
	const next = screen.getByRole('combobox', { name: 'Show idle chats' });
	expect(next).toHaveProperty('value', 'all');
	await fireEvent.change(next, { target: { value: 'unread' } });
	await applyDisplay();
	await waitFor(() => expect(row(container, 'idle')).toBeNull());
	expect(row(container, 'finished')).toBeTruthy();
});

it('changes which unread delegates are listed from Sidebar display', async () => {
	const { container } = render(SidebarHost, {
		chats: [
			chat('parent'),
			delegated('failed', 'parent', { isUnread: true, activityStatus: 'error' }),
			delegated('finished', 'parent', { isUnread: true, activityStatus: 'complete' }),
			delegated('working', 'parent', working),
		],
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	expect(row(container, 'failed')?.querySelector('[data-status="error"]')).toBeTruthy();
	expect(row(container, 'finished')).toBeNull();
	await openDisplay();
	await fireEvent.change(screen.getByRole('combobox', { name: 'Show idle chats' }), {
		target: { value: 'unread' },
	});
	await applyDisplay();
	await waitFor(() => expect(row(container, 'finished')).toBeTruthy());
	expect(row(container, 'failed')).toBeTruthy();
	await openDisplay();
	expect(screen.getByRole('combobox', { name: 'Show idle chats' })).toHaveProperty(
		'value',
		'unread',
	);
	await fireEvent.change(screen.getByRole('combobox', { name: 'Show idle chats' }), {
		target: { value: 'never' },
	});
	await applyDisplay();
	await waitFor(() => expect(row(container, 'failed')).toBeNull());
	expect(row(container, 'finished')).toBeNull();
	expect(row(container, 'working')).toBeTruthy();
	expect(
		row(container, 'parent')?.querySelector('[data-sidebar-branch-summary]')?.textContent,
	).toContain('2 unread');
});

it('hides the idle selector without the nested layout', async () => {
	const { container } = render(SidebarHost, {
		chats: [chat('parent'), delegated('idle', 'parent')],
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	expect(row(container, 'idle')).toBeTruthy();
	await openDisplay();
	expect(screen.queryByRole('combobox', { name: 'Show idle chats' })).toBeNull();
});

it('disables the branch toggle when every delegated chat is hidden', async () => {
	const projectCollapse = new SidebarProjectCollapseStore();
	onTestFinished(() => projectCollapse.destroy());
	const { container } = render(SidebarHost, {
		chats: [chat('parent', working), delegated('child', 'parent')],
		projectCollapse,
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	await fireEvent.click(
		within(row(container, 'parent')!).getByRole('button', { name: 'Chat actions' }),
	);
	const collapse = await screen.findByRole('menuitem', { name: 'Collapse delegated chats' });
	expect(collapse.getAttribute('aria-disabled')).toBe('true');
	await fireEvent.click(collapse);
	expect(projectCollapse.snapshot().collapsedProjectKeys).toEqual([]);
});

it('labels boundary moves as filtered only among delegated siblings', async () => {
	const { container } = render(SidebarHost, {
		chats: [
			chat('parent'),
			delegated('idle', 'parent'),
			delegated('first', 'parent', working),
			delegated('second', 'parent', working),
			chat('peer'),
		],
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	await fireEvent.click(
		within(row(container, 'second')!).getByRole('button', { name: 'Chat actions' }),
	);
	expect(await screen.findByRole('menuitem', { name: 'First in filtered group' })).toBeTruthy();
	await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
	await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	await fireEvent.click(
		within(row(container, 'peer')!).getByRole('button', { name: 'Chat actions' }),
	);
	expect(await screen.findByRole('menuitem', { name: 'First in this group' })).toBeTruthy();
});

it('collapses an expanded-by-default branch on the first toggle', async () => {
	const projectCollapse = new SidebarProjectCollapseStore();
	onTestFinished(() => projectCollapse.destroy());
	const { container } = render(SidebarHost, {
		chats: [chat('parent'), delegated('child', 'parent', working)],
		projectCollapse,
		sidebarNestDelegatedChats: true,
		sidebarHideIdleDelegatedChats: true,
		collapseDelegatedChatsByDefault: true,
		autoLoadSavedSearches: false,
	});
	expect(row(container, 'child')).toBeTruthy();
	await fireEvent.click(
		within(row(container, 'parent')!).getByRole('button', { name: 'Chat actions' }),
	);
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Collapse delegated chats' }));
	await waitFor(() => expect(row(container, 'child')).toBeNull());
	expect(projectCollapse.snapshot().collapsedProjectKeys).toEqual(['delegation:parent']);
});
