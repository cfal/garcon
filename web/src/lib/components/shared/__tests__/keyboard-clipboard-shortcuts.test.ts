import { render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EditorSelection, EditorState } from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import {
	assignGlobalShortcut,
	type GlobalShortcutBinding,
	type GlobalShortcutOverrides,
} from '$lib/workspace/global-shortcuts.js';
import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';
import type { TransientLayerKind } from '$lib/workspace/transient-layers.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import { TerminalRuntime } from '$lib/terminal/runtime/terminal-runtime.svelte.js';
import KeyboardShortcutsHost from './KeyboardShortcutsHost.svelte';

interface ShortcutHostOptions {
	focusOwner?: 'chat-list' | 'chat' | 'file' | 'terminal' | 'browser' | 'workflow-run';
	transientKind?: TransientLayerKind | null;
	chatId?: string;
	globalShortcuts?: GlobalShortcutOverrides;
	clipboard?: Partial<ClipboardShortcutPorts>;
	localShortcutOwner?: (event: KeyboardEvent) => boolean;
	onLocalKeydown?: (event: KeyboardEvent) => void;
}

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

	function stubClipboardEventLikeFirefox(): void {
		class FirefoxClipboardEvent extends ClipboardEvent {
			constructor(type: string, init: ClipboardEventInit = {}) {
				super(type, init);
				Object.defineProperty(this, 'clipboardData', { value: new DataTransfer() });
			}
		}
		override(window, 'ClipboardEvent', FirefoxClipboardEvent);
	}

	function renderShortcuts({ clipboard, focusOwner = 'chat', ...host }: ShortcutHostOptions = {}) {
		return render(KeyboardShortcutsHost, {
			appShell: createMockAppShell(),
			navigation: createMockNavigation(),
			...host,
			focusOwner,
			clipboard: clipboardPorts(clipboard),
		});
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
			code: key === 'c' ? 'KeyC' : 'KeyV',
			keyCode: key === 'c' ? 67 : 86,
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

	function focusControl(html: string): HTMLElement {
		const control = document.createElement('div');
		control.innerHTML = html;
		const element = control.firstElementChild as HTMLElement;
		document.body.append(element);
		restorations.push(() => element.remove());
		element.focus();
		return element;
	}

	function selectPageText(text: string): void {
		const paragraph = document.createElement('p');
		paragraph.textContent = text;
		document.body.append(paragraph);
		restorations.push(() => paragraph.remove());
		const range = document.createRange();
		range.selectNodeContents(paragraph);
		const selection = window.getSelection()!;
		selection.removeAllRanges();
		selection.addRange(range);
		restorations.push(() => selection.removeAllRanges());
	}

	async function mountTerminal(onInput = vi.fn<(data: string) => void>()) {
		const runtime = new TerminalRuntime({
			onInput,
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
		return { runtime, onInput };
	}

	function mountEditor(): EditorView {
		const host = document.createElement('div');
		document.body.append(host);
		const view = new EditorView({
			parent: host,
			state: EditorState.create({ doc: 'one two three' }),
		});
		restorations.push(() => {
			view.destroy();
			host.remove();
		});
		return view;
	}

	function observePaste(target: HTMLElement): ClipboardEvent[] {
		const events: ClipboardEvent[] = [];
		target.addEventListener('paste', (event) => events.push(event as ClipboardEvent));
		return events;
	}

	function beginSlowPaste() {
		const execCommand = stubExecCommand();
		const reading = Promise.withResolvers<string>();
		const readClipboardText = vi.fn(() => reading.promise);
		const view = renderShortcuts({
			globalShortcuts: clipboardShortcuts(),
			clipboard: { readClipboardText },
		});
		const input = chatInput();
		const pastes = observePaste(input);
		input.focus();
		input.dispatchEvent(chord('v'));
		return {
			view,
			input,
			async finish(): Promise<void> {
				reading.resolve('pasted text');
				await new Promise<void>((resolve) => setTimeout(resolve, 0));
			},
			expectAbandoned(): void {
				expect(readClipboardText).toHaveBeenCalledOnce();
				expect(pastes).toHaveLength(0);
				expect(execCommand).not.toHaveBeenCalled();
			},
			expectHandledByListener(): void {
				expect(pastes).toHaveLength(1);
				expect(execCommand).not.toHaveBeenCalled();
			},
			expectPasted(): void {
				expect(readClipboardText).toHaveBeenCalledOnce();
				expect(pastes).toHaveLength(1);
				expect(execCommand.mock.calls).toEqual([['insertText', false, 'pasted text']]);
			},
		};
	}

	afterEach(() => {
		for (const restore of restorations.splice(0)) restore();
		window.getSelection()?.removeAllRanges();
		vi.restoreAllMocks();
	});

	it.each([
		{ key: 'c', ctrlKey: true },
		{ key: 'v', ctrlKey: true },
		{ key: 'c', metaKey: true },
		{ key: 'v', metaKey: true },
	])('leaves the system $key chord alone while Copy and Paste are unassigned', async (init) => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		renderShortcuts({ focusOwner: 'chat', clipboard: { readClipboardText } });
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();

		const event = new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true });
		input.dispatchEvent(event);
		await Promise.resolve();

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
			renderShortcuts({
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', meta: true }, { key: 'v', meta: true }),
				clipboard: { readClipboardText },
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
			renderShortcuts({
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', ctrl: true }, { key: 'v', ctrl: true }),
				clipboard: { readClipboardText },
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'ctrl');
			const paste = chordWith('v', 'ctrl');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);

			await vi.waitFor(() =>
				expect(execCommand.mock.calls).toEqual([['copy'], ['insertText', false, 'pasted text']]),
			);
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
			renderShortcuts({
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', ctrl: true }, { key: 'v', ctrl: true }),
				clipboard: { readClipboardText },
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
			renderShortcuts({
				focusOwner: 'chat',
				globalShortcuts: assignedShortcuts({ key: 'c', meta: true }, { key: 'v', meta: true }),
				clipboard: { readClipboardText },
			});
			const { input, localKeydown } = selectedChatInput();

			const copy = chordWith('c', 'meta');
			const paste = chordWith('v', 'meta');
			input.dispatchEvent(copy);
			input.dispatchEvent(paste);

			await vi.waitFor(() =>
				expect(execCommand.mock.calls).toEqual([['copy'], ['insertText', false, 'pasted text']]),
			);
			expect(readClipboardText).toHaveBeenCalledOnce();
			expect(localKeydown).not.toHaveBeenCalled();
		},
	);

	it('leaves the system keys to the browser whichever action they are assigned to', async () => {
		stubPlatform('Linux x86_64');
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		renderShortcuts({
			globalShortcuts: assignedShortcuts({ key: 'v', ctrl: true }, { key: 'c', ctrl: true }),
			clipboard: { readClipboardText },
		});
		const { input, localKeydown } = selectedChatInput();

		const onCopy = chordWith('v', 'ctrl');
		const onPaste = chordWith('c', 'ctrl');
		input.dispatchEvent(onCopy);
		input.dispatchEvent(onPaste);
		await Promise.resolve();

		expect(onCopy.defaultPrevented).toBe(false);
		expect(onPaste.defaultPrevented).toBe(false);
		expect(localKeydown).toHaveBeenCalledTimes(2);
		expect(execCommand).not.toHaveBeenCalled();
		expect(readClipboardText).not.toHaveBeenCalled();
	});

	it('still interrupts the terminal when Paste is assigned to Ctrl+C on Linux', async () => {
		stubPlatform('Linux x86_64');
		const { runtime, onInput } = await mountTerminal();
		const readClipboardText = vi.fn(async () => 'pasted text');
		renderShortcuts({
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', alt: true }, { key: 'c', ctrl: true }),
			clipboard: { readClipboardText },
		});

		const press = chordWith('c', 'ctrl');
		runtime.terminal.textarea!.dispatchEvent(press);
		await Promise.resolve();

		expect(onInput.mock.calls).toEqual([['\x03']]);
		expect(readClipboardText).not.toHaveBeenCalled();
	});

	it('leaves Ctrl+V to the browser in a terminal when Paste is assigned to it', async () => {
		stubPlatform('Linux x86_64');
		const readClipboardText = vi.fn(async () => 'pasted text');
		renderShortcuts({
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', alt: true }, { key: 'v', ctrl: true }),
			clipboard: { readClipboardText },
		});
		const { runtime } = await mountTerminal();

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
		renderShortcuts({
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', alt: true }, { key: 'v', ctrl: true }),
			clipboard: { readClipboardText, requestNativePaste },
		});
		const { runtime } = await mountTerminal();

		const press = chordWith('v', 'ctrl');
		runtime.terminal.textarea!.dispatchEvent(press);
		await Promise.resolve();

		expect(requestNativePaste).toHaveBeenCalledOnce();
		expect(readClipboardText).not.toHaveBeenCalled();
		expect(press.defaultPrevented).toBe(true);
	});

	it('copies the selection of a focused text field once and consumes the held key', () => {
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts() });
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();
		input.value = 'copy this part';
		input.setSelectionRange(0, 4);

		const press = chord('c');
		const repeat = chord('c', { repeat: true });
		const repeatAfterShift = chord('c', { repeat: true });
		input.dispatchEvent(press);
		input.dispatchEvent(repeat);
		expect(localKeydown).not.toHaveBeenCalled();
		input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift', bubbles: true }));
		input.dispatchEvent(repeatAfterShift);

		expect(execCommand.mock.calls).toEqual([['copy']]);
		expect(press.defaultPrevented).toBe(true);
		expect(repeat.defaultPrevented).toBe(true);
		expect(repeatAfterShift.defaultPrevented).toBe(true);
		expect(localKeydown).toHaveBeenCalledOnce();
	});

	it('copies the page selection when the focused field has none of its own', () => {
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts() });
		const input = chatInput();
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();
		input.value = 'composer draft';
		input.setSelectionRange(5, 5);
		selectPageText('selected chat text');

		const press = chord('c');
		input.dispatchEvent(press);

		expect(execCommand.mock.calls).toEqual([['copy']]);
		expect(press.defaultPrevented).toBe(true);
		expect(localKeydown).not.toHaveBeenCalled();
	});

	it('leaves the Copy chord alone when nothing is selected', () => {
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts() });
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
		renderShortcuts({ globalShortcuts: clipboardShortcuts(), clipboard: { readClipboardText } });
		const input = chatInput();
		const pastes = observePaste(input);
		const localKeydown = vi.fn();
		input.addEventListener('keydown', localKeydown);
		input.focus();

		const press = chord('v');
		input.dispatchEvent(press);
		await vi.waitFor(() =>
			expect(execCommand.mock.calls).toEqual([['insertText', false, 'pasted text']]),
		);

		expect(readClipboardText).toHaveBeenCalledOnce();
		expect(pastes).toHaveLength(1);
		expect(pastes[0].clipboardData?.getData('text/plain')).toBe('pasted text');
		expect(press.defaultPrevented).toBe(true);
		expect(localKeydown).not.toHaveBeenCalled();
	});

	it('lets the focused editor handle the paste event instead of inserting the text', async () => {
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts() });
		const input = chatInput();
		const handled: string[] = [];
		input.addEventListener('paste', (event) => {
			event.preventDefault();
			handled.push((event as ClipboardEvent).clipboardData?.getData('text/plain') ?? '');
		});
		input.focus();

		input.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(handled).toEqual(['pasted text']));

		expect(execCommand).not.toHaveBeenCalled();
	});

	it('pastes into a dialog that makes the workspace inert', async () => {
		const execCommand = stubExecCommand();
		renderShortcuts({ transientKind: 'application-dialog', globalShortcuts: clipboardShortcuts() });
		const input = screen.getByRole<HTMLInputElement>('textbox', { name: 'Transient input' });
		const pastes = observePaste(input);
		expect(screen.getByRole('dialog')).toBeTruthy();
		input.focus();

		const press = chord('v');
		input.dispatchEvent(press);
		await vi.waitFor(() =>
			expect(execCommand.mock.calls).toEqual([['insertText', false, 'pasted text']]),
		);

		expect(pastes).toHaveLength(1);
		expect(pastes[0].clipboardData?.getData('text/plain')).toBe('pasted text');
		expect(press.defaultPrevented).toBe(true);
	});

	it('pastes into the terminal once through its own paste handler', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		renderShortcuts({
			focusOwner: 'terminal',
			globalShortcuts: clipboardShortcuts(),
			clipboard: { readClipboardText },
		});
		const { runtime } = await mountTerminal();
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
		renderShortcuts({ focusOwner: 'terminal', globalShortcuts: clipboardShortcuts() });
		const { runtime } = await mountTerminal();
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

	it('keeps interrupting while Ctrl+C is held in an iPad terminal that has no selection', async () => {
		stubPlatform('iPad');
		const { runtime, onInput } = await mountTerminal();
		renderShortcuts({
			focusOwner: 'terminal',
			globalShortcuts: assignedShortcuts({ key: 'c', ctrl: true }, { key: 'v', alt: true }),
		});
		const init = {
			key: 'c',
			code: 'KeyC',
			keyCode: 67,
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		};

		const press = new KeyboardEvent('keydown', init);
		const repeat = new KeyboardEvent('keydown', { ...init, repeat: true });
		runtime.terminal.textarea!.dispatchEvent(press);
		runtime.terminal.textarea!.dispatchEvent(repeat);

		expect(onInput.mock.calls).toEqual([['\x03'], ['\x03']]);
	});

	it('reads the terminal selection through the event when ClipboardEvent ignores given data', async () => {
		stubClipboardEventLikeFirefox();
		const writeText = vi.fn(async () => undefined);
		override(window.navigator, 'clipboard', { writeText });
		renderShortcuts({ focusOwner: 'terminal', globalShortcuts: clipboardShortcuts() });
		const { runtime } = await mountTerminal();
		await new Promise<void>((resolve) => runtime.terminal.write('alpha beta', resolve));
		runtime.terminal.select(0, 0, 5);

		runtime.terminal.textarea!.dispatchEvent(chord('c'));
		await vi.waitFor(() => expect(writeText).toHaveBeenCalledOnce());

		expect(writeText).toHaveBeenCalledWith('alpha');
	});

	it('pastes into the terminal through the event when ClipboardEvent ignores given data', async () => {
		stubClipboardEventLikeFirefox();
		renderShortcuts({ focusOwner: 'terminal', globalShortcuts: clipboardShortcuts() });
		const { runtime } = await mountTerminal();
		const paste = vi.spyOn(runtime.terminal, 'paste');

		runtime.terminal.textarea!.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(paste).toHaveBeenCalledOnce());

		expect(paste).toHaveBeenCalledWith('pasted text');
	});

	it('pastes over the selected text of an editor when ClipboardEvent ignores given data', async () => {
		stubClipboardEventLikeFirefox();
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts() });
		const view = mountEditor();
		view.dispatch({ selection: EditorSelection.range(4, 7) });
		view.contentDOM.focus();

		view.contentDOM.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(view.state.doc.toString()).toBe('one pasted text three'));

		expect(execCommand).not.toHaveBeenCalled();
	});

	it('asks the iPad app to paste and leaves the clipboard alone', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		const requestNativePaste = vi.fn(() => true);
		renderShortcuts({
			globalShortcuts: clipboardShortcuts(),
			clipboard: { readClipboardText, requestNativePaste },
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
		renderShortcuts({
			globalShortcuts: clipboardShortcuts(),
			clipboard: {
				readClipboardText: () => window.navigator.clipboard.readText(),
				onClipboardError,
			},
		});
		chatInput().focus();

		document.activeElement!.dispatchEvent(chord('v'));
		await vi.waitFor(() => expect(onClipboardError).toHaveBeenCalledOnce());

		expect(onClipboardError).toHaveBeenCalledWith(m.shell_errors_clipboard_failed());
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('pastes once the clipboard was read when the target kept the focus', async () => {
		const paste = beginSlowPaste();

		await paste.finish();

		paste.expectPasted();
	});

	it('still pastes when only the window lost the focus to a permission question', async () => {
		const paste = beginSlowPaste();

		paste.input.dispatchEvent(new FocusEvent('blur'));
		expect(document.activeElement).toBe(paste.input);
		await paste.finish();

		paste.expectPasted();
	});

	it('does nothing when the chat changed while the clipboard was read', async () => {
		const paste = beginSlowPaste();

		await paste.view.rerender({ chatId: 'chat-2' });
		await paste.finish();

		paste.expectAbandoned();
	});

	it('does nothing when the target lost and regained the focus while the clipboard was read', async () => {
		const paste = beginSlowPaste();
		const other = focusControl('<input />');

		other.focus();
		paste.input.focus();
		await paste.finish();

		paste.expectAbandoned();
	});

	it('does nothing when another field became active without a blur of the target', async () => {
		const paste = beginSlowPaste();
		const other = document.createElement('input');
		document.body.append(other);
		const skipBlur = (event: Event): void => event.stopImmediatePropagation();
		window.addEventListener('blur', skipBlur, { capture: true });

		other.focus();
		expect(document.activeElement).toBe(other);
		await paste.finish();
		window.removeEventListener('blur', skipBlur, { capture: true });
		other.remove();

		paste.expectAbandoned();
	});

	it('does not insert into another field when a paste listener moves the focus', async () => {
		const paste = beginSlowPaste();
		const other = document.createElement('input');
		document.body.append(other);
		paste.input.addEventListener('paste', () => other.focus());

		await paste.finish();
		other.remove();

		paste.expectHandledByListener();
	});

	it('does nothing when the target stopped accepting text while the clipboard was read', async () => {
		const paste = beginSlowPaste();

		paste.input.readOnly = true;
		await paste.finish();

		paste.expectAbandoned();
	});

	it.each([
		['checkbox', '<input type="checkbox">'],
		['file picker', '<input type="file">'],
		['slider', '<input type="range">'],
		['read-only field', '<textarea readonly>kept</textarea>'],
		['read-only editor', '<div contenteditable="true" aria-readonly="true">kept</div>'],
	])('leaves the Paste chord alone in a focused %s', async (_name, html) => {
		const readClipboardText = vi.fn(async () => 'pasted text');
		const execCommand = stubExecCommand();
		renderShortcuts({ globalShortcuts: clipboardShortcuts(), clipboard: { readClipboardText } });
		const control = focusControl(html);

		const press = chord('v');
		control.dispatchEvent(press);
		await Promise.resolve();

		expect(press.defaultPrevented).toBe(false);
		expect(readClipboardText).not.toHaveBeenCalled();
		expect(execCommand).not.toHaveBeenCalled();
	});

	it('stands aside while a focused local owner claims the chord, as during recording', async () => {
		const execCommand = stubExecCommand();
		const readClipboardText = vi.fn(async () => 'pasted text');
		const onLocalKeydown = vi.fn();
		const localShortcutOwner = vi.fn((event: KeyboardEvent) => event.altKey);
		renderShortcuts({
			focusOwner: 'chat',
			globalShortcuts: clipboardShortcuts(),
			clipboard: { readClipboardText },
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
			renderShortcuts({
				focusOwner: 'chat',
				globalShortcuts: clipboardShortcuts(),
				clipboard: { readClipboardText },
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
		renderShortcuts({
			focusOwner: 'browser',
			globalShortcuts: clipboardShortcuts(),
			clipboard: { readClipboardText },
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
