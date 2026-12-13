import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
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
import { BrowserSurfaceState } from '../browser-surface-state.svelte.js';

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
	it.each([null, ''])('accepts a prompt with response %j', async (promptText) => {
		await mount(
			browserTab({
				dialog: { kind: 'prompt', message: 'Question', defaultPrompt: 'x'.repeat(2000) },
			}),
		);
		if (promptText !== null)
			await fireEvent.input(screen.getByRole('textbox', { name: 'Response' }), {
				target: { value: promptText },
			});
		await fireEvent.click(screen.getByRole('button', { name: 'Accept' }));
		expect(api.dialog).toHaveBeenCalledWith({ ...ref, accept: true, promptText });
	});

	it('forwards input-only text once without duplicating composition or paste', async () => {
		await mount(browserTab({ holder: 'user' }));
		const send = vi.spyOn(registry, 'sendInput');
		const input = document.querySelector('textarea')!;
		await fireEvent.keyDown(input, { key: 'Unidentified', keyCode: 229 });
		await fireEvent.input(input, {
			target: { value: 'soft' },
			inputType: 'insertText',
			data: 'soft',
		});
		await fireEvent.compositionStart(input);
		await fireEvent.input(input, { target: { value: 'draft' }, isComposing: true });
		const end = new Event('compositionend', { bubbles: true });
		Object.defineProperty(end, 'data', { value: 'done' });
		await fireEvent(input, end);
		await fireEvent.input(input, {
			target: { value: 'done' },
			inputType: 'insertFromComposition',
			data: 'done',
		});
		await fireEvent.paste(input, { clipboardData: { getData: () => 'pasted' } });
		await fireEvent.input(input, {
			target: { value: 'pasted' },
			inputType: 'insertFromPaste',
			data: 'pasted',
		});
		expect(send.mock.calls.map(([, event]) => event)).toEqual(
			['soft', 'done', 'pasted'].map((text) => ({ kind: 'text', text })),
		);
		await fireEvent.keyDown(input, { key: 'a', code: 'KeyA' });
		await fireEvent.input(input, { target: { value: 'a' }, inputType: 'insertText', data: 'a' });
		expect(send).toHaveBeenCalledTimes(4);
		expect(send).toHaveBeenLastCalledWith(ref, expect.objectContaining({ kind: 'key', key: 'a' }));
	});

	it('returns focus to the address with Shift+Escape but forwards page navigation keys', async () => {
		await mount(browserTab({ holder: 'user' }));
		const send = vi.spyOn(registry, 'sendInput');
		const input = document.querySelector('textarea')!;
		input.focus();
		await fireEvent.keyDown(input, { key: 'Escape', code: 'Escape', shiftKey: true });
		expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Address' }));
		expect(send).not.toHaveBeenCalled();
		input.focus();
		for (const key of [{ key: 'Tab' }, { key: 'Tab', shiftKey: true }, { key: 'Escape' }]) {
			await fireEvent.keyDown(input, { ...key, code: key.key });
			expect(send).toHaveBeenLastCalledWith(
				ref,
				expect.objectContaining({ key: key.key, action: 'down' }),
			);
			await fireEvent.keyUp(input, { ...key, code: key.key });
		}
	});

	it('releases a native keyboard event on blur', async () => {
		await mount(browserTab({ holder: 'user' }));
		const send = vi.spyOn(registry, 'sendInput');
		const input = document.querySelector('textarea')!;
		const event = new KeyboardEvent('keydown', {
			bubbles: true,
			key: 'a',
			code: 'KeyA',
			repeat: true,
		});
		for (const field of ['key', 'code']) Object.defineProperty(event, field, { enumerable: false });
		await fireEvent(input, event);
		await fireEvent.blur(input);
		expect(send).toHaveBeenLastCalledWith(ref, {
			kind: 'key',
			action: 'up',
			key: 'a',
			code: 'KeyA',
			modifiers: 0,
			repeat: false,
		});
	});

	it('does not focus the keyboard input when watching an agent', async () => {
		await mount(browserTab({ holder: 'agent' }));
		const input = document.querySelector('textarea')!;
		await fireEvent.pointerDown(document.querySelector('canvas')!, { pointerType: 'touch' });
		expect(document.activeElement).not.toBe(input);
		expect(input.disabled).toBe(true);
		await fireEvent.keyDown(input, { key: 'Escape', shiftKey: true });
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Take control' }));
	});

	it('moves viewer focus to Take control when an agent claims the tab', async () => {
		await mount(browserTab({ holder: 'none' }));
		document.querySelector('textarea')!.focus();
		connection.receive({
			type: 'browser-tab-updated',
			executorId: ref.executorId,
			runtimeId: ref.runtimeId,
			tab: browserTab({ holder: 'agent' }),
		});
		const take = await screen.findByRole('button', { name: 'Take control' });
		expect(document.activeElement).toBe(take);
	});

	it('keeps takeover above a scrollable, read-only long agent dialog', async () => {
		const message = 'line\n'.repeat(400);
		await mount(browserTab({ holder: 'agent', dialog: { kind: 'confirm', message } }));
		const banner = screen.getByRole('form');
		banner.parentElement!.style.width = '320px';
		const take = screen.getByRole('button', { name: 'Take control' });
		expect(banner.previousElementSibling).toBe(take.parentElement);
		const content = document.getElementById(banner.getAttribute('aria-describedby')!)!;
		expect(content.classList.contains('overflow-y-auto')).toBe(true);
		expect(content.className).toContain('max-h-');
		for (const button of banner.querySelectorAll('button')) expect(button.disabled).toBe(true);
		await fireEvent.submit(banner);
		expect(api.dialog).not.toHaveBeenCalled();
	});

	it('keeps the stream unobscured and offers keyboard-focusable control above it', async () => {
		await mount(browserTab({ holder: 'agent', openedBy: 'agent' }));
		const viewport = document.querySelector('canvas')!.parentElement!;
		const status = screen.getByText('An agent is using this tab');
		expect(status.getAttribute('role')).toBe('status');
		expect(viewport.previousElementSibling).toBe(status.parentElement);
		expect(document.querySelector('[data-browser-agent-overlay]')).toBeNull();
		const take = screen.getByRole('button', { name: 'Take control' });
		take.focus();
		expect(document.activeElement).toBe(take);
		expect(take.tabIndex).toBe(0);
		await fireEvent.click(take);
		expect(api.control).toHaveBeenCalledWith({ ...ref, action: 'take' });
		await waitFor(() => expect(status.isConnected).toBe(false));
		expect(screen.getAllByRole('button', { name: 'Let agent continue' }).length).toBeGreaterThan(0);
		expect(connection.sent).toContainEqual({ type: 'browser-watch', ...ref });
	});

	it('keeps a newer address draft when navigation completes', async () => {
		await mount(browserTab());
		let finish!: () => void;
		const pending = new Promise<void>((resolve) => (finish = resolve));
		api.navigate.mockImplementationOnce(async () => {
			await pending;
			return { runtimeId: ref.runtimeId, tab: browserTab({ url: 'https://first.example/' }) };
		});
		const surface = new BrowserSurfaceState({ tabs: registry, ref, closeTab: async () => {} });
		surface.setAddressDraft('first.example');
		const submission = surface.submitAddress();
		surface.setAddressDraft('second.example');
		finish();
		await submission;
		expect(registry.tab(ref)?.url).toBe('https://first.example/');
		expect(surface.address).toBe('second.example');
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
