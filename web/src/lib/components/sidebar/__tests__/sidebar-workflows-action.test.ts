import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import SidebarControlsRow from '../SidebarControlsRow.svelte';
import SidebarHost from './SidebarHost.svelte';

function controlsRowProps(onShowWorkflows: () => void) {
	return {
		isLoading: false,
		onOpenSearchDialog: vi.fn(),
		onCreateChat: vi.fn(),
		onShowScheduledPrompts: vi.fn(),
		onShowPreambles: vi.fn(),
		onShowWorkflows,
		onShowUsage: vi.fn(),
		onShowSettings: vi.fn(),
	};
}

afterEach(cleanup);

describe('sidebar Workflows action', () => {
	it('invokes the Workflows callback from the actions menu', async () => {
		const onShowWorkflows = vi.fn();
		render(SidebarControlsRow, controlsRowProps(onShowWorkflows));

		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		const item = await screen.findByRole('menuitem', { name: 'Workflows' });
		await fireEvent.click(item);

		expect(onShowWorkflows).toHaveBeenCalledOnce();
	});

	it.each(['Enter', ' '])('activates Workflows from the keyboard with %j', async (key) => {
		const onShowWorkflows = vi.fn();
		render(SidebarControlsRow, controlsRowProps(onShowWorkflows));

		const trigger = screen.getByRole('button', { name: 'More actions' });
		trigger.focus();
		await fireEvent.keyDown(trigger, { key: 'ArrowDown' });
		const item = await screen.findByRole('menuitem', { name: 'Workflows' });
		item.focus();
		await fireEvent.keyDown(item, { key });

		expect(onShowWorkflows).toHaveBeenCalledOnce();
	});

	it('keeps the Workflows action reachable in the mobile sidebar', async () => {
		const onShowWorkflows = vi.fn();
		render(SidebarHost, { chats: [], isMobile: true, autoLoadSavedSearches: false, onShowWorkflows });

		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Workflows' }));

		expect(onShowWorkflows).toHaveBeenCalledOnce();
	});

	it('orders Snippets, Workflows, Scheduled prompts, Settings and shows Usage on phone only', async () => {
		const coreNames = ['Snippets', 'Workflows', 'Scheduled prompts', 'Usage', 'Settings'];
		const menuCoreOrder = () => Array.from(document.querySelectorAll('[role="menuitem"]'))
			.map((el) => el.textContent?.trim())
			.filter((text) => coreNames.includes(text ?? ''));
		const onShowUsage = vi.fn();
		render(SidebarControlsRow, { ...controlsRowProps(vi.fn()), isMobile: false, onShowUsage });
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menu');
		expect(menuCoreOrder()).toEqual(['Snippets', 'Workflows', 'Scheduled prompts', 'Settings']);
		expect(screen.queryByRole('menuitem', { name: 'Usage' })).toBeNull();

		cleanup();
		render(SidebarControlsRow, { ...controlsRowProps(vi.fn()), isMobile: true, onShowUsage });
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menu');
		expect(menuCoreOrder()).toEqual(['Snippets', 'Workflows', 'Scheduled prompts', 'Usage', 'Settings']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Usage' }));
		expect(onShowUsage).toHaveBeenCalledOnce();

		cleanup();
		render(SidebarHost, { chats: [], isMobile: true, autoLoadSavedSearches: false });
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menu');
		expect(menuCoreOrder()).toEqual(['Snippets', 'Workflows', 'Scheduled prompts', 'Usage', 'Settings']);

		cleanup();
		render(SidebarHost, { chats: [], isMobile: false, autoLoadSavedSearches: false });
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menu');
		expect(menuCoreOrder()).toEqual(['Snippets', 'Workflows', 'Scheduled prompts', 'Settings']);
	});

	it('keeps the Workflows action reachable with an empty chat roster', async () => {
		const onShowWorkflows = vi.fn();
		render(SidebarHost, { chats: [], autoLoadSavedSearches: false, onShowWorkflows });

		expect(screen.getByText('No chats yet')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		const item = await screen.findByRole('menuitem', { name: 'Workflows' });
		expect(screen.getByRole('menuitem', { name: 'Settings' })).toBeTruthy();
		await fireEvent.click(item);

		expect(onShowWorkflows).toHaveBeenCalledOnce();
	});
});
