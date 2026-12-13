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
const menuLabel = 'Hide idle delegated chats';

function row(container: HTMLElement, id: string): HTMLElement | null {
	return container.querySelector<HTMLElement>(`[data-sidebar-virtual-row="${id}"]`);
}

async function openMoreActions(): Promise<void> {
	await fireEvent.click(screen.getAllByRole('button', { name: 'More actions' })[0]);
	await waitFor(() => expect(screen.getByRole('menu')).toBeTruthy());
}

it('hides idle delegates but keeps idle top-level chats, toggled from the menu', async () => {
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
	await openMoreActions();
	const toggle = screen.getByRole('menuitemcheckbox', { name: menuLabel });
	expect(toggle.getAttribute('aria-checked')).toBe('true');
	await fireEvent.click(toggle);
	await waitFor(() => expect(row(container, 'idle')).toBeTruthy());
	await openMoreActions();
	const unread = screen.getByRole('menuitemradio', { name: 'Unread' });
	expect(unread.getAttribute('aria-disabled')).toBe('true');
	expect(unread.getAttribute('aria-checked')).toBe('true');
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Never' }));
	await fireEvent.click(screen.getByRole('menuitemcheckbox', { name: menuLabel }));
	await waitFor(() => expect(row(container, 'idle')).toBeNull());
	expect(row(container, 'finished')).toBeTruthy();
});

it('changes which unread delegates are listed from More actions', async () => {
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
	await openMoreActions();
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Unread' }));
	await waitFor(() => expect(row(container, 'finished')).toBeTruthy());
	expect(row(container, 'failed')).toBeTruthy();
	await openMoreActions();
	expect(screen.getByRole('menuitemradio', { name: 'Unread' }).getAttribute('aria-checked')).toBe(
		'true',
	);
	await fireEvent.click(screen.getByRole('menuitemradio', { name: 'Never' }));
	await waitFor(() => expect(row(container, 'failed')).toBeNull());
	expect(row(container, 'finished')).toBeNull();
	expect(row(container, 'working')).toBeTruthy();
	expect(
		row(container, 'parent')?.querySelector('[data-sidebar-branch-summary]')?.textContent,
	).toContain('2 unread');
});

it('omits the menu toggle without the nested layout', async () => {
	const { container } = render(SidebarHost, {
		chats: [chat('parent'), delegated('idle', 'parent')],
		sidebarHideIdleDelegatedChats: true,
		autoLoadSavedSearches: false,
	});
	expect(row(container, 'idle')).toBeTruthy();
	await openMoreActions();
	expect(screen.queryByRole('menuitemcheckbox', { name: menuLabel })).toBeNull();
	expect(screen.queryByRole('menuitemradio', { name: 'Unread with errors' })).toBeNull();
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
