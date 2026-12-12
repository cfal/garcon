import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import {
	FakeBrowserExecutors,
	browserList,
	browserLocal,
	browserTab,
	fakeBrowserApi,
} from '$lib/browser/tabs/__tests__/browser-test-fixtures.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import { FakePrimaryConnection } from '$lib/ws/__tests__/fake-primary-connection.js';
import type { BrowserTab } from '$shared/browser';
import BrowserSurface from '../BrowserSurface.svelte';

const harness = vi.hoisted(() => ({
	registry: null as unknown,
	workspace: null as unknown,
}));

vi.mock('$lib/context', () => ({
	getBrowserTabs: () => harness.registry,
	getWorkspaceCoordinator: () => harness.workspace,
	getOptionalTransientLayers: () => null,
}));

const ref: BrowserTabRef = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };

let registry: BrowserTabRegistry;
let api: ReturnType<typeof fakeBrowserApi>;
let connection: FakePrimaryConnection;
let workspace: Pick<
	WorkspaceCoordinator,
	'closeBrowserTab' | 'closeSurface' | 'isSurfaceCloseBlocked'
>;

async function mount(tab: BrowserTab | null, list = browserList({ tabs: tab ? [tab] : [] })) {
	api = fakeBrowserApi({ local: list });
	connection = new FakePrimaryConnection();
	connection.isConnected = true;
	registry = new BrowserTabRegistry({
		connection,
		executors: new FakeBrowserExecutors([browserLocal]),
		api,
	});
	harness.registry = registry;
	await registry.list('local');
	render(BrowserSurface, { tab: ref, presentation: 'window-main', visible: true });
}

beforeEach(() => {
	workspace = {
		closeBrowserTab: vi.fn(async () => undefined),
		closeSurface: vi.fn(async () => true),
		isSurfaceCloseBlocked: vi.fn(() => false),
	};
	harness.workspace = workspace;
});

afterEach(() => {
	cleanup();
	registry?.destroy();
});

describe('BrowserSurface', () => {
	it('blocks the page while an agent holds the tab and takes control on request', async () => {
		await mount(browserTab({ holder: 'agent', openedBy: 'agent' }));
		const overlay = document.querySelector<HTMLElement>('[data-browser-agent-overlay]');
		expect(overlay).not.toBeNull();
		expect(within(overlay!).getByText('An agent is using this tab')).toBeTruthy();
		await fireEvent.click(within(overlay!).getByRole('button', { name: 'Take control' }));
		expect(api.control).toHaveBeenCalledWith({ ...ref, action: 'take' });
		await waitFor(() => expect(document.querySelector('[data-browser-agent-overlay]')).toBeNull());
		expect(screen.getAllByRole('button', { name: 'Let agent continue' }).length).toBeGreaterThan(0);
		expect(connection.sent).toContainEqual({ type: 'browser-watch', ...ref });
	});

	it('navigates from the address bar and the history buttons', async () => {
		await mount(browserTab({ canGoBack: true }));
		api.navigate.mockImplementation(async () => ({
			runtimeId: ref.runtimeId,
			tab: browserTab({ canGoBack: true }),
		}));
		const address = screen.getByRole<HTMLInputElement>('textbox', { name: 'Address' });
		expect(address.value).toBe('http://localhost:3000/');
		await fireEvent.focus(address);
		await fireEvent.input(address, { target: { value: 'example.com' } });
		await fireEvent.submit(address.closest('form')!);
		expect(api.navigate).toHaveBeenCalledWith({
			...ref,
			navigation: { kind: 'url', url: 'example.com' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		expect(api.navigate).toHaveBeenLastCalledWith({ ...ref, navigation: { kind: 'back' } });
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Forward' }).disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
		expect(api.navigate).toHaveBeenLastCalledWith({ ...ref, navigation: { kind: 'reload' } });
	});

	it('answers a prompt dialog with the typed text or dismisses it', async () => {
		await mount(
			browserTab({ dialog: { kind: 'prompt', message: 'Your name?', defaultPrompt: 'Ada' } }),
		);
		expect(screen.getByText('Your name?')).toBeTruthy();
		const response = screen.getByRole<HTMLInputElement>('textbox', { name: 'Response' });
		expect(response.value).toBe('Ada');
		await fireEvent.input(response, { target: { value: 'Grace' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Accept' }));
		expect(api.dialog).toHaveBeenCalledWith({ ...ref, accept: true, promptText: 'Grace' });
	});

	it('dismisses a confirm dialog without prompt text', async () => {
		await mount(browserTab({ dialog: { kind: 'confirm', message: 'Continue?' } }));
		await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
		expect(api.dialog).toHaveBeenCalledWith({ ...ref, accept: false, promptText: null });
	});

	it('explains why a tab ended and why the browser cannot start', async () => {
		await mount(browserTab());
		connection.receive({ type: 'browser-tab-closed', ...ref, reason: 'crashed' });
		expect(await screen.findByText('This browser tab is closed')).toBeTruthy();
		expect(screen.getByText('The page crashed.')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Close view' }));
		expect(workspace.closeSurface).toHaveBeenCalled();
		cleanup();
		registry.destroy();
		await mount(
			null,
			browserList({ available: false, unavailableReason: 'Install Chromium on Worker.' }),
		);
		expect(screen.getByText('Install Chromium on Worker.')).toBeTruthy();
	});

	it('closes the tab on its executor through the toolbar', async () => {
		await mount(browserTab());
		await fireEvent.click(screen.getByRole('button', { name: 'Close browser tab' }));
		expect(workspace.closeBrowserTab).toHaveBeenCalledWith(ref);
	});
});
