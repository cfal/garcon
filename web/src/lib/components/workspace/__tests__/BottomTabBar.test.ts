import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import BottomTabBar from '../BottomTabBar.svelte';
import { browserTab } from '$lib/browser/tabs/__tests__/browser-test-fixtures.svelte.js';

const ref = { executorId: 'remote', runtimeId: 'runtime', tabId: 'agent-tab' };
const workspace = {
	browserCreationExecutorId: 'local',
	openBrowserTab: vi.fn(async () => undefined),
	createBrowserTab: vi.fn(async () => ref),
};

vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getWorkspaceCoordinator: () => workspace,
	getNotifications: () => ({ error: vi.fn() }),
	getBrowserTabs: () => ({
		hosts: [{ id: 'remote', label: 'Build host', available: true, full: false }],
		hasRemoteHosts: true,
		canCreate: (id: string) => id === 'remote',
		executorLabel: () => 'Build host',
		orderedTabs: [
			{
				ref,
				tab: browserTab({ tabId: ref.tabId, title: 'Preview', holder: 'agent', openedBy: 'agent' }),
			},
		],
	}),
}));

afterEach(cleanup);

describe('BottomTabBar', () => {
	it('fills the home indicator area without stacking safe-area padding', () => {
		render(BottomTabBar, { activeItem: 'chat', extras: [], onTabChange: vi.fn(), onMenuClick: vi.fn() });
		const nav = screen.getByRole('navigation');
		expect(nav.classList).toContain('bg-card');
		expect(nav.classList).not.toContain('pb-safe');
		expect(nav.firstElementChild?.classList).toContain('pt-1');
		expect(nav.firstElementChild?.classList).toContain('pb-[max(var(--spacing),calc(env(safe-area-inset-bottom,0px)-calc(var(--spacing)*1.5)))]');
	});

	it('opens agent tabs and creates browser tabs on the chosen executor', async () => {
		render(BottomTabBar, {
			activeItem: 'chat',
			extras: ['browser'],
			onTabChange: vi.fn(),
			onMenuClick: vi.fn(),
		});
		const trigger = screen.getByRole('button', { name: m.browser_tab_actions() });
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Preview/ }));
		expect(workspace.openBrowserTab).toHaveBeenCalledWith(ref);
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByText(m.browser_new_tab()));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Build host' }));
		expect(workspace.createBrowserTab).toHaveBeenCalledWith('remote');
	});

	it('shows only the default destinations without extras', () => {
		render(BottomTabBar, {
			activeItem: 'terminal',
			extras: [],
			onTabChange: vi.fn(),
			onMenuClick: vi.fn(),
		});

		expect(screen.getAllByRole('button').map((button) => button.textContent?.trim())).toEqual([
			m.mobile_menu(),
			m.sidebar_navigation_chat(),
			m.sidebar_navigation_git(),
			m.sidebar_navigation_files(),
		]);
		expect(screen.queryByRole('button', { current: 'page' })).toBeNull();
	});

	it('adds enabled extras in canonical order and routes their actions', async () => {
		const onTabChange = vi.fn();
		const onMenuClick = vi.fn();
		render(BottomTabBar, {
			activeItem: 'git',
			extras: ['terminal', 'workflows', 'browser'],
			onTabChange,
			onMenuClick,
		});

		expect(screen.getAllByRole('button').map((button) => button.textContent?.trim())).toEqual([
			m.mobile_menu(),
			m.sidebar_navigation_chat(),
			m.sidebar_navigation_git(),
			m.sidebar_navigation_files(),
			m.sidebar_navigation_terminal(),
			m.workflow_sidebar_title(),
			m.workspace_surface_browser(),
		]);
		expect(
			screen.getByRole('button', { name: m.sidebar_navigation_git() }).getAttribute('aria-current'),
		).toBe('page');

		await fireEvent.click(screen.getByRole('button', { name: m.mobile_menu() }));
		expect(onMenuClick).toHaveBeenCalledOnce();
		for (const [id, label] of [
			['chat', m.sidebar_navigation_chat()],
			['git', m.sidebar_navigation_git()],
			['files', m.sidebar_navigation_files()],
			['terminal', m.sidebar_navigation_terminal()],
			['workflows', m.workflow_sidebar_title()],
		]) {
			await fireEvent.click(screen.getByRole('button', { name: label }));
			expect(onTabChange).toHaveBeenLastCalledWith(id);
		}
	});
});
