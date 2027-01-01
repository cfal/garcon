import { render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
	assignGlobalShortcut,
	type GlobalShortcutBinding,
	type GlobalShortcutOverrides,
} from '$lib/workspace/global-shortcuts.js';
import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';
import * as m from '$lib/paraglide/messages.js';
import { TerminalRuntime } from '$lib/terminal/runtime/terminal-runtime.svelte.js';
import KeyboardShortcutsHost from './KeyboardShortcutsHost.svelte';

function createMockAppShell() {
	return {
		openSidebarSearch: vi.fn(),
		requestNewChat: vi.fn(),
		requestRenameSelectedChat: vi.fn(),
		requestRenameRun: vi.fn(),
		requestDeleteSelectedChat: vi.fn(),
		openSettings: vi.fn(),
	};
}

function createMockNavigation() {
	return {
		requestNavigateChatAbove: vi.fn(),
		requestNavigateChatBelow: vi.fn(),
	};
}

describe('copy and paste shortcuts', () => {
	const restorations: (() => void)[] = [];

	function override(target: object, key: string, value: unknown): void {
		const original = Object.getOwnPropertyDescriptor(target, key);
		Object.defineProperty(target, key, { configurable: true, value });
		restorations.push(() => {
			if (original) Object.defineProperty(target, key, original);
			else Reflect.deleteProperty(target, key);
		});
	}

	function stubExecCommand() {
		const execCommand = vi.fn();
		override(document, 'execCommand', execCommand);
		return execCommand;
	}

	function stubPlatform(platform: string): void {
		override(window.navigator, 'platform', platform);
	}

	function assignedShortcuts(
		copy: GlobalShortcutBinding,
		paste: GlobalShortcutBinding,
	): GlobalShortcutOverrides {
		const assignedCopy = assignGlobalShortcut({}, 'copy', copy);
		return assignGlobalShortcut(assignedCopy.overrides, 'paste', paste).overrides;
	}

	function clipboardShortcuts(): GlobalShortcutOverrides {
		return assignedShortcuts({ key: 'c', alt: true }, { key: 'v', alt: true });
	}

	function clipboardPorts(ports: Partial<ClipboardShortcutPorts> = {}): ClipboardShortcutPorts {
		return {
			readClipboardText: vi.fn(async () => 'pasted text'),
			requestNativePaste: () => false,
			onClipboardError: vi.fn(),
			...ports,
		};
	}

	function chord(key: 'c' | 'v', init: KeyboardEventInit = {}): KeyboardEvent {
		return new KeyboardEvent('keydown', {
			key,
			altKey: true,
			bubbles: true,
			cancelable: true,
			...init,
		});
	}

	function chordWith(key: 'c' | 'v', modifier: 'ctrl' | 'meta'): KeyboardEvent {
		return new KeyboardEvent('keydown', {
			key,
			ctrlKey: modifier === 'ctrl',
			metaKey: modifier === 'meta',
			bubbles: true,
			cancelable: true,
		});
	}

	function chatInput(): HTMLTextAreaElement {
		return screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Chat input' });
	}

	function selectedChatInput(): {
		input: HTMLTextAreaElement;
		localKeydown: ReturnType<typeof vi.fn>;
	} {
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();
		input.value = 'selected text';
		input.setSelectionRange(0, 8);
		return { input, localKeydown };
	}

	async function mountTerminal(): Promise<TerminalRuntime> {
		const runtime = new TerminalRuntime({
			onInput: vi.fn(),
			onResize: vi.fn(),
			onOutputDrained: vi.fn(),
			initialTheme: {},
			fontResolver: { load: async () => 'monospace' },
		});
		const host = document.createElement('div');
		host.dataset.terminalHost = '';
		document.body.append(host);
		restorations.push(() => {
			runtime.dispose();
			host.remove();
		});
		await runtime.attach(host).ready;
		runtime.focus();
		return runtime;
	}

	function observePaste(target: HTMLElement): ClipboardEvent[] {
		const events: ClipboardEvent[] = [];
		target.addEventListener('paste', (event) => events.push(event as ClipboardEvent));
		return events;
	}

	afterEach(() => {
		for (const restore of restorations.splice(0)) restore();
		vi.restoreAllMocks();
	});

	it.each([
		{ key: 'c', ctrlKey: true },
		{ key: 'v', ctrlKey: true },
		{ key: 'c', metaKey: true },
		{ key: 'v', metaKey: true },
	])('leaves the system $key chord alone while Copy and Paste are unassigned', (init) => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			clipboard: clipboardPorts({ readClipboardText }),
		});
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();

		const event = new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true });
		input.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(localKeydown).toHaveBeenCalledOnce();
		expect(execCommand).not.toHaveBeenCalled();
		expect(readClipboardText).not.toHaveBeenCalled();
	});

	it.each(['MacIntel', 'iPad'])(
		'leaves Command+C and Command+V to the system on %s when they are assigned',
		async (platform) => {
			stubPlatform(platform);
			const execCommand = stubExecCommand();
			const readClipboardText = vi.fn(async () => 'pasted text');
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', meta: true }, { key: 'v', meta: true }),
				clipboard: clipboardPorts({ readClipboardText }),
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'meta');
			const paste = chordWith('v', 'meta');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);
			await Promise.resolve();

			expect(copy.defaultPrevented).toBe(false);
			expect(paste.defaultPrevented).toBe(false);
			expect(localKeydown).toHaveBeenCalledTimes(2);
			expect(execCommand).not.toHaveBeenCalled();
			expect(readClipboardText).not.toHaveBeenCalled();
		},
	);

	it.each(['MacIntel', 'iPad'])(
		'takes Ctrl+C and Ctrl+V as custom shortcuts on %s',
		async (platform) => {
			stubPlatform(platform);
			const execCommand = stubExecCommand();
			const readClipboardText = vi.fn(async () => 'pasted text');
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', ctrl: true }, { key: 'v', ctrl: true }),
				clipboard: clipboardPorts({ readClipboardText }),
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'ctrl');
			const paste = chordWith('v', 'ctrl');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);
			await vi.waitFor(() => expect(execCommand).toHaveBeenCalledOnce());

			expect(execCommand.mock.calls).toEqual([['copy'], ['insertText', false, 'pasted text']]);
			expect(copy.defaultPrevented).toBe(true);
			expect(paste.defaultPrevented).toBe(true);
			expect(readClipboardText).toHaveBeenCalledOnce();
			expect(localKeydown).not.toHaveBeenCalled();
		},
	);

	it.each(['Linux x86_64', 'Win32'])(
		'leaves Ctrl+C and Ctrl+V to the system on %s when they are assigned',
		async (platform) => {
			stubPlatform(platform);
			const execCommand = stubExecCommand();
			const readClipboardText = vi.fn(async () => 'pasted text');
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', ctrl: true }, { key: 'v', ctrl: true }),
				clipboard: clipboardPorts({ readClipboardText }),
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'ctrl');
			const paste = chordWith('v', 'ctrl');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);
			await Promise.resolve();

			expect(copy.defaultPrevented).toBe(false);
			expect(paste.defaultPrevented).toBe(false);
			expect(localKeydown).toHaveBeenCalledTimes(2);
			expect(execCommand).not.toHaveBeenCalled();
			expect(readClipboardText).not.toHaveBeenCalled();
		},
	);

	it.each(['Linux x86_64', 'Win32'])(
		'takes Command+C and Command+V as custom shortcuts on %s',
		async (platform) => {
			stubPlatform(platform);
			const execCommand = stubExecCommand();
			const readClipboardText = vi.fn(async () => 'pasted text');
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', meta: true }, { key: 'v', meta: true }),
				clipboard: clipboardPorts({ readClipboardText }),
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'meta');
			const paste = chordWith('v', 'meta');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);
			await vi.waitFor(() => expect(execCommand).toHaveBeenCalledOnce());

			expect(execCommand.mock.calls).toEqual([['copy'], ['insertText', false, 'pasted text']]);
			expect(readClipboardText).toHaveBeenCalledOnce();
			expect(localKeydown).not.toHaveBeenCalled();
		},
	);

	it('leaves Ctrl+V to the browser in a terminal when Paste is assigned to it', async () => {
		stubPlatform('Linux x86_64');
		const readClipboardText = vi.fn(async () => 'pasted text');
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', alt: true }, { key: 'v', ctrl: true }),
			clipboard: clipboardPorts({ readClipboardText }),
		});
		const runtime = await mountTerminal();

		const press = chordWith('v', 'ctrl');
		runtime.terminal.textarea!.dispatchEvent(press);
		await Promise.resolve();

		expect(press.defaultPrevented).toBe(false);
		expect(readClipboardText).not.toHaveBeenCalled();
	});

	it('asks the iPad app to paste into the terminal on Ctrl+V from a PC keyboard', async () => {
		stubPlatform('iPad');
		const readClipboardText = vi.fn(async () => 'pasted text');
		const requestNativePaste = vi.fn(() => true);
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', alt: true }, { key: 'v', ctrl: true }),
			clipboard: clipboardPorts({ readClipboardText, requestNativePaste }),
		});
		const runtime = await mountTerminal();

		const press = chordWith('v', 'ctrl');
		runtime.terminal.textarea!.dispatchEvent(press);
		await Promise.resolve();

		expect(requestNativePaste).toHaveBeenCalledOnce();
		expect(readClipboardText).not.toHaveBeenCalled();
		expect(press.defaultPrevented).toBe(true);
	});

	it('copies the selection of a focused text field once and consumes the chord', () => {
		const execCommand = stubExecCommand();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
		});
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();
		input.value = 'copy this part';
		input.setSelectionRange(0, 4);

		const press = chord('c');
		const repeat = chord('c', { repeat: true });
		input.dispatchEvent(press);
		input.dispatchEvent(repeat);

		expect(execCommand.mock.calls).toEqual([['copy']]);
		expect(press.defaultPrevented).toBe(true);
		expect(repeat.defaultPrevented).toBe(true);
		expect(localKeydown).not.toHaveBeenCalled();
	});

	it('leaves the Copy chord alone when nothing is selected', () => {
		const execCommand = stubExecCommand();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
		});
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();
		input.value = 'nothing selected';
		input.setSelectionRange(5, 5);

		const press = chord('c');
		input.dispatchEvent(press);

		expect(execCommand).not.toHaveBeenCalled();
		expect(press.defaultPrevented).toBe(false);
		expect(localKeydown).toHaveBeenCalledOnce();
	});

	it('pastes the clipboard text into a focused text field once', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText }),
		});
		const input = chatInput();
		const pastes = observePaste(input);
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();

		const press = chord('v');
		input.dispatchEvent(press);
		await vi.waitFor(() => expect(execCommand).toHaveBeenCalledOnce());

		expect(readClipboardText).toHaveBeenCalledOnce();
		expect(pastes).toHaveLength(1);
		expect(pastes[0].clipboardData?.getData('text/plain')).toBe('pasted text');
		expect(execCommand.mock.calls).toEqual([['insertText', false, 'pasted text']]);
		expect(press.defaultPrevented).toBe(true);
		expect(localKeydown).not.toHaveBeenCalled();
	});

	it('lets the focused editor handle the paste event instead of inserting the text', async () => {
		const execCommand = stubExecCommand();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts(),
		});
		const input = chatInput();
		const handled: string[] = [];
		input.addEventListener('paste', (event) => {
			event.preventDefault();
			handled.push((event as ClipboardEvent).clipboardData?.getData('text/plain') ?? '');
		});
		input.focus();

		input.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(handled).toHaveLength(1));

		expect(handled).toEqual(['pasted text']);
		await Promise.resolve();
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('pastes into a dialog that makes the workspace inert', async () => {
		const execCommand = stubExecCommand();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			transientKind: 'application-dialog',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts(),
		});
		const input = screen.getByRole<HTMLInputElement>('textbox', { name: 'Transient input' });
		const pastes = observePaste(input);
		expect(screen.getByRole('dialog')).toBeTruthy();
		input.focus();

		const press = chord('v');
		input.dispatchEvent(press);
		await vi.waitFor(() => expect(execCommand).toHaveBeenCalledOnce());

		expect(pastes).toHaveLength(1);
		expect(pastes[0].clipboardData?.getData('text/plain')).toBe('pasted text');
		expect(execCommand.mock.calls).toEqual([['insertText', false, 'pasted text']]);
		expect(press.defaultPrevented).toBe(true);
	});

	it('pastes into the terminal once through its own paste handler', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText }),
		});
		const runtime = await mountTerminal();
		const paste = vi.spyOn(runtime.terminal, 'paste');

		const press = chord('v');
		runtime.terminal.textarea!.dispatchEvent(press);
		await vi.waitFor(() => expect(paste).toHaveBeenCalledOnce());

		expect(readClipboardText).toHaveBeenCalledOnce();
		expect(paste).toHaveBeenCalledWith('pasted text');
		expect(execCommand).not.toHaveBeenCalled();
		expect(press.defaultPrevented).toBe(true);
	});

	it('copies the terminal selection and leaves the chord alone without one', async () => {
		const writeText = vi.fn(async () => undefined);
		override(window.navigator, 'clipboard', { writeText });
		const execCommand = stubExecCommand();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'terminal',
			globalShortcuts: clipboardShortcuts(),
		});
		const runtime = await mountTerminal();
		await new Promise<void>((resolve) => runtime.terminal.write('alpha beta', resolve));
		runtime.terminal.select(0, 0, 5);

		const press = chord('c');
		runtime.terminal.textarea!.dispatchEvent(press);
		await vi.waitFor(() => expect(writeText).toHaveBeenCalledOnce());

		expect(writeText).toHaveBeenCalledWith('alpha');
		expect(press.defaultPrevented).toBe(true);
		runtime.terminal.clearSelection();
		const unselected = chord('c');
		runtime.terminal.textarea!.dispatchEvent(unselected);
		await Promise.resolve();

		expect(unselected.defaultPrevented).toBe(false);
		expect(writeText).toHaveBeenCalledOnce();
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('asks the iPad app to paste and leaves the clipboard alone', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		const requestNativePaste = vi.fn(() => true);
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText, requestNativePaste }),
		});
		const input = chatInput();
		const pastes = observePaste(input);
		input.focus();

		const press = chord('v');
		input.dispatchEvent(press);
		await Promise.resolve();

		expect(requestNativePaste).toHaveBeenCalledOnce();
		expect(readClipboardText).not.toHaveBeenCalled();
		expect(pastes).toHaveLength(0);
		expect(execCommand).not.toHaveBeenCalled();
		expect(press.defaultPrevented).toBe(true);
	});

	it('shows the clipboard error when the clipboard cannot be read', async () => {
		const execCommand = stubExecCommand();
		override(window.navigator, 'clipboard', undefined);
		const onClipboardError = vi.fn();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({
				readClipboardText: () => window.navigator.clipboard.readText(),
				onClipboardError,
			}),
		});
		const input = chatInput();
		input.focus();

		input.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(onClipboardError).toHaveBeenCalledOnce());

		expect(onClipboardError).toHaveBeenCalledWith(m.shell_errors_clipboard_failed());
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('does nothing when the focus moved while the clipboard was read', async () => {
		const execCommand = stubExecCommand();
		const reading = Promise.withResolvers<string>();
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText: () => reading.promise }),
		});
		const input = chatInput();
		const pastes = observePaste(input);
		const other = document.createElement('input');
		document.body.append(other);
		restorations.push(() => other.remove());
		const otherPastes = observePaste(other);
		input.focus();

		input.dispatchEvent(chord('v'));
		other.focus();
		reading.resolve('pasted text');
		await Promise.resolve();
		await Promise.resolve();

		expect(pastes).toHaveLength(0);
		expect(otherPastes).toHaveLength(0);
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('stands aside while a focused local owner claims the chord, as during recording', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		const onLocalKeydown = vi.fn();
		const localShortcutOwner = vi.fn((event: KeyboardEvent) => event.altKey);
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText }),
			localShortcutOwner,
			onLocalKeydown,
		});
		const target = screen.getByRole<HTMLInputElement>('textbox', { name: 'Local shortcut input' });
		target.focus();
		target.value = 'selected text';
		target.setSelectionRange(0, 8);

		const copy = chord('c');
		const paste = chord('v');
		target.dispatchEvent(copy);
		target.dispatchEvent(paste);
		await Promise.resolve();

		expect(copy.defaultPrevented).toBe(false);
		expect(paste.defaultPrevented).toBe(false);
		expect(onLocalKeydown).toHaveBeenCalledTimes(2);
		expect(localShortcutOwner).toHaveBeenCalledTimes(2);
		expect(execCommand).not.toHaveBeenCalled();
		expect(readClipboardText).not.toHaveBeenCalled();
	});

	it.each([{ isComposing: true }, { keyCode: 229 }, { key: 'Process' }])(
		'stands aside during IME composition (%j)',
		async (composition) => {
			const execCommand = stubExecCommand();
			const readClipboardText = vi.fn(async () => 'pasted text');
			render(KeyboardShortcutsHost, {
				appShell: createMockAppShell(),
				navigation: createMockNavigation(),
				focusOwner: 'chat',
				globalShortcuts: clipboardShortcuts(),
				clipboard: clipboardPorts({ readClipboardText }),
			});
			const input = chatInput();
			const localKeydown = vi.fn();
			input.addEventListener('keydown', localKeydown);
			input.focus();
			const composing = chord('v');
			for (const [key, value] of Object.entries(composition)) {
				Object.defineProperty(composing, key, { value });
			}

			input.dispatchEvent(composing);
			await Promise.resolve();

			expect(composing.defaultPrevented).toBe(false);
			expect(localKeydown).toHaveBeenCalledOnce();
			expect(readClipboardText).not.toHaveBeenCalled();
			expect(execCommand).not.toHaveBeenCalled();
		},
	);

	it('stands aside while the remote page of a browser tab has the focus', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			focusOwner: 'browser',
			globalShortcuts: clipboardShortcuts(),
			clipboard: clipboardPorts({ readClipboardText }),
		});
		const pageInput = screen.getByRole<HTMLTextAreaElement>('textbox', {
			name: 'Browser page input',
		});
		const localKeydown = vi.fn();
		pageInput.addEventListener('keydown', localKeydown);
		pageInput.focus();

		const copy = chord('c');
		const paste = chord('v');
		pageInput.dispatchEvent(copy);
		pageInput.dispatchEvent(paste);
		await Promise.resolve();

		expect(copy.defaultPrevented).toBe(false);
		expect(paste.defaultPrevented).toBe(false);
		expect(localKeydown).toHaveBeenCalledTimes(2);
		expect(readClipboardText).not.toHaveBeenCalled();
		expect(execCommand).not.toHaveBeenCalled();
	});
});
