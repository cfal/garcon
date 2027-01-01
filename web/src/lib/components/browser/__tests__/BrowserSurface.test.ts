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
import { BROWSER_MAX_TEXT_BYTES, type BrowserTab } from '$shared/browser';
import BrowserSurface from '../BrowserSurface.svelte';
import { BrowserSurfaceState } from '../browser-surface-state.svelte.js';
import { BrowserViewerController } from '$lib/browser/viewer/browser-viewer-controller.svelte.js';
import { bindIosContextMenuSuppression } from '$lib/components/layout/suppress-ios-context-menu.js';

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
const busyNotice = 'The tab was busy. Check the page before retrying.';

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

function rejectInput() {
	connection.receive({
		type: 'browser-error',
		executorId: ref.executorId,
		tabId: ref.tabId,
		code: 'BROWSER_AGENT_IN_CONTROL',
		message: 'An agent controls this browser tab. Take control to use it.',
	});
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
	it.each([
		['connecting', 'Connecting to preview...'],
		['reconnecting', 'Reconnecting to preview...'],
		['live', 'Waiting for the page...'],
		['unavailable', /proxy.*ws\/browser-preview/],
	] as const)('shows the %s preview state', async (status, message) => {
		const preview = vi.spyOn(BrowserTabRegistry.prototype, 'previewStatus', 'get').mockReturnValue(status);
		try {
			await mount(browserTab());
			expect(screen.getByText(message)).toBeTruthy();
			if (status !== 'unavailable') expect(screen.queryByText(/proxy/)).toBeNull();
		} finally {
			preview.mockRestore();
		}
	});

	it.each([6000, null])('recovers after retry timeout with first decode settling at %s ms', async (firstAt) => {
		const attach = vi.spyOn(BrowserTabRegistry.prototype, 'attachViewer');
		let resolve!: (image: Pick<ImageBitmap, 'close'>) => void;
		const decode = vi.fn(() => new Promise<Pick<ImageBitmap, 'close'>>((done) => (resolve = done)));
		vi.stubGlobal('createImageBitmap', decode);
		try {
			await mount(browserTab());
			vi.useFakeTimers();
			const consume = vi.fn();
			attach.mock.calls[0][1]({
				...ref,
				type: 'browser-frame',
				watchId: 'watch',
				seq: 1,
				jpeg: new Uint8Array([1]),
				width: 10,
				height: 10,
				viewportWidth: 10,
				viewportHeight: 10,
				isCurrent: () => true,
				consume,
			});
			const first = resolve;
			if (firstAt !== null) {
				await vi.advanceTimersByTimeAsync(firstAt);
				const closeFirst = vi.fn();
				first({ close: closeFirst });
				await vi.advanceTimersByTimeAsync(0);
				expect(closeFirst).toHaveBeenCalledOnce();
				expect(consume).not.toHaveBeenCalled();
			}
			await vi.advanceTimersByTimeAsync(10000 - (firstAt ?? 0));
			expect(screen.getByText(/Preview paused/)).toBeTruthy();
			await vi.advanceTimersByTimeAsync(30000);
			expect(decode).toHaveBeenCalledTimes(2);
			expect(consume).toHaveBeenCalledOnce();
			expect(attach).toHaveBeenCalledOnce();
			const close = vi.fn();
			resolve({ close });
			await vi.advanceTimersByTimeAsync(0);
			expect(close).toHaveBeenCalledOnce();
			expect(screen.queryByText(/Preview paused/)).toBeNull();
			expect(attach).toHaveBeenCalledTimes(2);
		} finally {
			vi.useRealTimers();
			vi.unstubAllGlobals();
			attach.mockRestore();
		}
	});

	it('releases demand while hidden and returns with a fresh watch', async () => {
		const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		try {
			await mount(browserTab());
			const watches = () => connection.sent.filter((message) => message.type === 'browser-watch');
			expect(watches()).toHaveLength(0);
			for (const next of ['visible', 'hidden', 'visible'] as const) {
				visibility.mockReturnValue(next);
				await fireEvent(document, new Event('visibilitychange'));
				if (next === 'hidden') expect(connection.sent.at(-1)?.type).toBe('browser-unwatch');
			}
			expect(watches()).toHaveLength(2);
			expect(watches()[0].watchId).not.toBe(watches()[1].watchId);
		} finally {
			visibility.mockRestore();
		}
	});

	it.each([null, ''])('accepts a prompt with response %j', async (promptText) => {
		await mount(
			browserTab({
				dialog: {
					dialogId: 'd',
					kind: 'prompt',
					message: 'Question',
					defaultPrompt: 'x'.repeat(2000),
				},
			}),
		);
		if (promptText !== null)
			await fireEvent.input(screen.getByRole('textbox', { name: 'Response' }), {
				target: { value: promptText },
			});
		await fireEvent.click(screen.getByRole('button', { name: 'Accept' }));
		expect(api.dialog).toHaveBeenCalledWith({ ...ref, dialogId: 'd', accept: true, promptText });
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

	it('keeps the hidden textarea focused and keys forwarding on canvas right-click and Ctrl+Click', async () => {
		await mount(browserTab({ holder: 'user' }));
		const send = vi.spyOn(registry, 'sendInput');
		const releaseKeys = vi.spyOn(BrowserViewerController.prototype, 'releaseKeys');
		const canvas = document.querySelector('canvas')!;
		const input = document.querySelector('textarea')!;
		const cleanup = bindIosContextMenuSuppression(true)!;
		try {
			expect(canvas.hasAttribute('data-owns-pointer-focus')).toBe(true);
			expect(input.hasAttribute('data-browser-viewer-input')).toBe(true);
			input.focus();
			expect(document.activeElement).toBe(input);

			await fireEvent.pointerDown(canvas, {
				button: 2,
				pointerType: 'mouse',
				pointerId: 1,
			});
			await fireEvent.mouseDown(canvas, { button: 2 });
			expect(
				canvas.dispatchEvent(
					new MouseEvent('contextmenu', {
						bubbles: true,
						cancelable: true,
						button: 2,
					}),
				),
			).toBe(false);
			expect(document.activeElement).toBe(input);
			expect(releaseKeys).not.toHaveBeenCalled();

			await fireEvent.keyDown(input, { key: 'ArrowDown', code: 'ArrowDown' });
			expect(send).toHaveBeenCalledWith(
				ref,
				expect.objectContaining({ kind: 'key', key: 'ArrowDown', action: 'down' }),
			);
			await fireEvent.keyUp(input, { key: 'ArrowDown', code: 'ArrowDown' });
			expect(document.activeElement).toBe(input);

			await fireEvent.pointerDown(canvas, {
				button: 0,
				ctrlKey: true,
				pointerType: 'mouse',
				pointerId: 2,
			});
			await fireEvent.mouseDown(canvas, { button: 0, ctrlKey: true });
			expect(
				canvas.dispatchEvent(
					new MouseEvent('contextmenu', {
						bubbles: true,
						cancelable: true,
						button: 0,
						ctrlKey: true,
					}),
				),
			).toBe(false);
			expect(document.activeElement).toBe(input);
			expect(releaseKeys).not.toHaveBeenCalled();

			send.mockClear();
			await fireEvent.keyDown(input, { key: 'ArrowDown', code: 'ArrowDown' });
			await fireEvent.keyUp(input, { key: 'ArrowDown', code: 'ArrowDown' });
			expect(send).toHaveBeenCalledWith(
				ref,
				expect.objectContaining({ kind: 'key', key: 'ArrowDown', action: 'down' }),
			);

			expect(
				await fireEvent.keyDown(input, {
					key: 'Escape',
					code: 'Escape',
					shiftKey: true,
				}),
			).toBe(false);
			expect(document.activeElement).toBe(
				screen.getByRole('textbox', { name: 'Address' }),
			);
		} finally {
			cleanup();
			releaseKeys.mockRestore();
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

	it('asks for a manual retry when an agent close blocks input and later fails', async () => {
		await mount(browserTab({ holder: 'user' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Let agent continue' }));
		await waitFor(() => expect(registry.tab(ref)?.holder).toBe('none'));
		const send = vi.spyOn(registry, 'sendInput');
		const input = document.querySelector('textarea')!;
		await fireEvent.paste(input, { clipboardData: { getData: () => 'first' } });
		expect(send).toHaveBeenCalledWith(ref, { kind: 'text', text: 'first' });
		rejectInput();
		expect((await screen.findByRole('alert')).textContent).toContain(busyNotice);
		api.list.mockResolvedValueOnce(browserList({ tabs: [browserTab({ holder: 'none' })] }));
		await registry.list(ref.executorId);
		expect(screen.getByRole('alert').textContent).toContain(busyNotice);
		await fireEvent.click(screen.getByRole('button', { name: 'Dismiss error' }));
		expect(screen.queryByRole('alert')).toBeNull();
		expect(send).toHaveBeenCalledTimes(1);
		await fireEvent.paste(input, { clipboardData: { getData: () => 'retry' } });
		expect(send).toHaveBeenCalledTimes(2);
		expect(send).toHaveBeenLastCalledWith(ref, { kind: 'text', text: 'retry' });
	});

	it('warns without replaying a paste when only its first chunk was accepted', async () => {
		await mount(browserTab({ holder: 'none' }));
		const send = vi.spyOn(registry, 'sendInput').mockReturnValue(true);
		const first = 'a'.repeat(BROWSER_MAX_TEXT_BYTES);
		await fireEvent.paste(document.querySelector('textarea')!, {
			clipboardData: { getData: () => `${first}tail` },
		});
		expect(send.mock.calls).toEqual([
			[ref, { kind: 'text', text: first }],
			[ref, { kind: 'text', text: 'tail' }],
		]);
		connection.receive({
			type: 'browser-tab-updated',
			executorId: ref.executorId,
			runtimeId: ref.runtimeId,
			tab: browserTab({ holder: 'user' }),
		});
		rejectInput();
		expect((await screen.findByRole('alert')).textContent).toContain(busyNotice);
		expect(send).toHaveBeenCalledTimes(2);
	});

	it('shows the busy notice for a rejected resize without any user input', async () => {
		await mount(browserTab({ holder: 'none' }));
		const send = vi.spyOn(registry, 'sendInput');
		const detach = registry.attachViewer(ref, vi.fn(), (result) => result?.resizeId === 'resize');
		connection.receive({
			...ref,
			type: 'browser-resize-result',
			resizeId: 'resize',
			ok: false,
			retryable: false,
			code: 'BROWSER_AGENT_IN_CONTROL',
			message: 'Resize failed',
		});
		detach();
		expect((await screen.findByRole('alert')).textContent).toContain(busyNotice);
		expect(send).not.toHaveBeenCalled();
	});

	it('moves viewer focus to Take control when an agent claims the tab', async () => {
		await mount(browserTab({ holder: 'none' }));
		document.querySelector('textarea')!.focus();
		rejectInput();
		await screen.findByRole('alert');
		connection.receive({
			type: 'browser-tab-updated',
			executorId: ref.executorId,
			runtimeId: ref.runtimeId,
			tab: browserTab({ holder: 'agent' }),
		});
		const take = await screen.findByRole('button', { name: 'Take control' });
		expect(screen.queryByRole('alert')).toBeNull();
		expect(document.activeElement).toBe(take);
	});

	it('keeps takeover above a scrollable, read-only long agent dialog', async () => {
		const message = 'line\n'.repeat(400);
		await mount(
			browserTab({ holder: 'agent', dialog: { dialogId: 'd', kind: 'confirm', message } }),
		);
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

	it('suppresses input while Take is pending even after a holder update', async () => {
		await mount(browserTab({ holder: 'agent' }));
		const send = vi.spyOn(registry, 'sendInput');
		let finish!: () => void;
		const pending = new Promise<void>((resolve) => {
			finish = resolve;
		});
		const tab = browserTab({ holder: 'user' });
		api.control.mockImplementationOnce(async () => {
			await pending;
			return { runtimeId: ref.runtimeId, tab };
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Take control' }));
		connection.receive({
			type: 'browser-tab-updated',
			executorId: ref.executorId,
			runtimeId: ref.runtimeId,
			tab,
		});
		await waitFor(() => expect(registry.tab(ref)?.holder).toBe('user'));
		const input = document.querySelector('textarea')!;
		await fireEvent.keyDown(input, { key: 'a', code: 'KeyA' });
		expect(send).not.toHaveBeenCalled();
		finish();
		await waitFor(() =>
			expect(screen.getAllByRole('button', { name: 'Let agent continue' })[0]).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.keyDown(input, { key: 'b', code: 'KeyB' });
		expect(send).toHaveBeenCalledOnce();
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
		expect(connection.sent).toContainEqual({
			type: 'browser-watch',
			...ref,
			watchId: expect.any(String),
		});
	});

	it('retains a failed address for correction on the same tab', async () => {
		await mount(browserTab());
		api.navigate.mockRejectedValueOnce(new Error('Navigation failed'));
		const address = screen.getByRole<HTMLInputElement>('textbox', { name: 'Address' });
		await fireEvent.input(address, { target: { value: 'failed.example' } });
		await fireEvent.submit(address.closest('form')!);
		await screen.findByText('Navigation failed');
		expect(address.value).toBe('failed.example');
		expect(registry.tab(ref)).not.toBeNull();
		await fireEvent.input(address, { target: { value: 'corrected.example' } });
		await fireEvent.submit(address.closest('form')!);
		expect(api.navigate).toHaveBeenLastCalledWith({
			...ref,
			navigation: { kind: 'url', url: 'corrected.example' },
		});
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

	it('resets a draft even for an identical replacement prompt', async () => {
		const dialog = {
			dialogId: 'first',
			kind: 'prompt' as const,
			message: 'Question',
			defaultPrompt: 'default',
		};
		await mount(browserTab({ dialog }));
		const response = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Response' });
		await fireEvent.input(response(), { target: { value: 'private draft' } });
		connection.receive({
			type: 'browser-tab-updated',
			executorId: ref.executorId,
			runtimeId: ref.runtimeId,
			tab: browserTab({ dialog: { ...dialog, dialogId: 'second' } }),
		});
		await waitFor(() => expect(response().value).toBe('default'));
		await fireEvent.click(screen.getByRole('button', { name: 'Accept' }));
		expect(api.dialog).toHaveBeenCalledWith({
			...ref,
			dialogId: 'second',
			accept: true,
			promptText: null,
		});
	});

	it('answers a prompt dialog with the typed text or dismisses it', async () => {
		await mount(
			browserTab({
				dialog: { dialogId: 'd', kind: 'prompt', message: 'Your name?', defaultPrompt: 'Ada' },
			}),
		);
		expect(screen.getByText('Your name?')).toBeTruthy();
		const response = screen.getByRole<HTMLInputElement>('textbox', { name: 'Response' });
		expect(response.value).toBe('Ada');
		await fireEvent.input(response, { target: { value: 'Grace' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Accept' }));
		expect(api.dialog).toHaveBeenCalledWith({
			...ref,
			dialogId: 'd',
			accept: true,
			promptText: 'Grace',
		});
	});

	it('dismisses a confirm dialog without prompt text', async () => {
		await mount(browserTab({ dialog: { dialogId: 'd', kind: 'confirm', message: 'Continue?' } }));
		await fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
		expect(api.dialog).toHaveBeenCalledWith({
			...ref,
			dialogId: 'd',
			accept: false,
			promptText: null,
		});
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
