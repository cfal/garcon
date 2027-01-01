import { afterEach, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { TerminalRuntime } from '../terminal-runtime.svelte.js';

const originalPlatform = Object.getOwnPropertyDescriptor(window.navigator, 'platform');
const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');
const runtimes: Array<{ runtime: TerminalRuntime; host: HTMLElement }> = [];

function restoreProperty(
	target: object,
	name: string,
	descriptor: PropertyDescriptor | undefined,
): void {
	if (descriptor) Object.defineProperty(target, name, descriptor);
	else Reflect.deleteProperty(target, name);
}

function stubPlatform(platform: string): void {
	Object.defineProperty(window.navigator, 'platform', { value: platform, configurable: true });
}

function stubClipboard(
	readText?: () => Promise<string>,
	writeText?: (text: string) => Promise<void>,
): void {
	Object.defineProperty(window.navigator, 'clipboard', {
		value: readText || writeText ? { readText, writeText } : undefined,
		configurable: true,
	});
}

afterEach(() => {
	for (const { runtime, host } of runtimes.splice(0)) {
		runtime.dispose();
		host.remove();
	}
	vi.restoreAllMocks();
	restoreProperty(window.navigator, 'platform', originalPlatform);
	restoreProperty(window.navigator, 'clipboard', originalClipboard);
});

async function createRuntime(attach = true): Promise<{
	runtime: TerminalRuntime;
	onInput: ReturnType<typeof vi.fn<(data: string) => void>>;
	host: HTMLElement;
}> {
	const onInput = vi.fn<(data: string) => void>();
	const runtime = new TerminalRuntime({
		onInput,
		onResize: vi.fn(),
		onOutputDrained: vi.fn(),
		initialTheme: {},
		fontResolver: { load: async () => 'monospace' },
	});
	const host = document.createElement('div');
	document.body.append(host);
	runtimes.push({ runtime, host });
	if (attach) await runtime.attach(host).ready;
	return { runtime, onInput, host };
}

function keydown(
	runtime: TerminalRuntime,
	init: KeyboardEventInit & { keyCode: number },
): KeyboardEvent {
	const event = new KeyboardEvent('keydown', {
		bubbles: true,
		cancelable: true,
		...init,
	});
	runtime.terminal.textarea!.dispatchEvent(event);
	return event;
}

function dispatchPaste(runtime: TerminalRuntime, text: string): void {
	const clipboardData = new DataTransfer();
	clipboardData.setData('text/plain', text);
	runtime.terminal.textarea!.dispatchEvent(
		new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }),
	);
}

async function enableBracketedPaste(runtime: TerminalRuntime): Promise<void> {
	await new Promise<void>((resolve) => runtime.terminal.write('\x1b[?2004h', resolve));
}

it('sends each native paste once through xterm without applying toolbar modifiers', async () => {
	const { runtime, onInput } = await createRuntime();
	const terminal = runtime.terminal;
	const paste = vi.spyOn(terminal, 'paste');

	dispatchPaste(runtime, 'alpha\nbeta');
	runtime.inputControls.toggleModifier('ctrl');
	dispatchPaste(runtime, 'c');
	terminal.input('c');
	await enableBracketedPaste(runtime);
	runtime.inputControls.toggleModifier('alt');
	dispatchPaste(runtime, 'one\ntwo');

	expect(runtime.inputControls.altMode).toBe('pending');
	expect(paste.mock.calls).toEqual([['alpha\nbeta'], ['c'], ['one\ntwo']]);
	expect(onInput.mock.calls).toEqual([
		['alpha\rbeta'],
		['c'],
		['\x03'],
		['\x1b[200~one\rtwo\x1b[201~'],
	]);
});

it.each(['MacIntel', 'Linux x86_64', 'Win32'])(
	'leaves Command+V to the browser on %s',
	async (platform) => {
		stubPlatform(platform);
		const readText = vi.fn(async () => 'pasted');
		stubClipboard(readText);
		const { runtime, onInput } = await createRuntime();

		const event = keydown(runtime, { key: 'v', code: 'KeyV', keyCode: 86, metaKey: true });

		expect(event.defaultPrevented).toBe(false);
		expect(readText).not.toHaveBeenCalled();
		expect(onInput).not.toHaveBeenCalled();
	},
);

it('leaves Command+V to the browser when navigator.clipboard is undefined', async () => {
	stubPlatform('MacIntel');
	let clipboardTouches = 0;
	Object.defineProperty(window.navigator, 'clipboard', {
		configurable: true,
		get() {
			clipboardTouches += 1;
			return undefined;
		},
	});
	const { runtime, onInput } = await createRuntime();

	const event = keydown(runtime, { key: 'v', code: 'KeyV', keyCode: 86, metaKey: true });

	expect(event.defaultPrevented).toBe(false);
	expect(clipboardTouches).toBe(0);
	expect(onInput).not.toHaveBeenCalled();
});

it('pastes from the toolbar through terminal.paste with bracketed mode and no modifiers', async () => {
	const readText = vi
		.fn<() => Promise<string>>()
		.mockResolvedValueOnce('one\ntwo')
		.mockResolvedValueOnce('')
		.mockRejectedValueOnce(new Error('denied'));
	stubClipboard(readText);
	const { runtime, onInput } = await createRuntime();
	const terminal = runtime.terminal;
	const paste = vi.spyOn(terminal, 'paste');
	await enableBracketedPaste(runtime);
	runtime.inputControls.toggleModifier('alt');

	await expect(runtime.pasteFromClipboard()).resolves.toBe(true);
	expect(paste).toHaveBeenCalledWith('one\ntwo');
	expect(onInput.mock.calls).toEqual([['\x1b[200~one\rtwo\x1b[201~']]);
	expect(runtime.clipboardMessage).toBe('');
	expect(runtime.inputControls.altMode).toBe('pending');

	await expect(runtime.pasteFromClipboard()).resolves.toBe(false);
	expect(runtime.clipboardMessage).toBe(m.shell_errors_clipboard_empty());

	await expect(runtime.pasteFromClipboard()).resolves.toBe(false);
	expect(runtime.clipboardMessage).toBe(m.shell_errors_clipboard_failed());
	expect(onInput).toHaveBeenCalledTimes(1);
});

it.each([false, true])('pastes before attach with bracketed paste %s', async (bracketed) => {
	const readText = vi.fn(async () => 'one\x1b[31m\r\ntwo\nthree');
	stubClipboard(readText);
	const { runtime, onInput } = await createRuntime(false);
	if (bracketed) await enableBracketedPaste(runtime);
	const paste = vi.spyOn(runtime.terminal, 'paste');
	const input = vi.spyOn(runtime.terminal, 'input');
	const normalized = 'one\x1b[31m\rtwo\rthree';
	const expected = bracketed ? `\x1b[200~${normalized}\x1b[201~` : normalized;

	expect(runtime.terminal.textarea).toBeUndefined();
	expect(runtime.terminal.modes.bracketedPasteMode).toBe(bracketed);
	await expect(runtime.pasteFromClipboard()).resolves.toBe(true);

	expect(runtime.clipboardMessage).toBe('');
	expect(paste).not.toHaveBeenCalled();
	expect(input.mock.calls).toEqual([[expected, true]]);
	expect(onInput.mock.calls).toEqual([[expected]]);
});

it('sends nothing when disposed while the clipboard is read', async () => {
	const readText = Promise.withResolvers<string>();
	stubClipboard(() => readText.promise);
	const { runtime, onInput } = await createRuntime();
	const pending = runtime.pasteFromClipboard();
	runtime.dispose();
	readText.resolve('one\ntwo');

	await pending;
	expect(onInput).not.toHaveBeenCalled();
});

it.each(['Linux x86_64', 'Win32'])('leaves Ctrl+V to the browser on %s', async (platform) => {
	stubPlatform(platform);
	const readText = vi.fn(async () => 'pasted');
	stubClipboard(readText);
	const { runtime, onInput } = await createRuntime();

	const event = keydown(runtime, { key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true });

	expect(event.defaultPrevented).toBe(false);
	expect(readText).not.toHaveBeenCalled();
	expect(onInput).not.toHaveBeenCalled();
});

it.each(['MacIntel', 'iPad', 'iPhone'])('keeps Ctrl+V clipboard paste on %s', async (platform) => {
	stubPlatform(platform);
	const read = Promise.withResolvers<string>();
	const readText = vi.fn(() => read.promise);
	stubClipboard(readText);
	const { runtime, onInput } = await createRuntime();
	await enableBracketedPaste(runtime);
	runtime.inputControls.toggleModifier('alt');

	const event = keydown(runtime, { key: 'v', code: 'KeyV', keyCode: 86, ctrlKey: true });

	expect(event.defaultPrevented).toBe(true);
	expect(readText).toHaveBeenCalledOnce();
	read.resolve('one\r\ntwo\nthree');
	await vi.waitFor(() => expect(onInput).toHaveBeenCalledOnce());
	expect(onInput.mock.calls).toEqual([['\x1b[200~one\rtwo\rthree\x1b[201~']]);
	expect(runtime.clipboardMessage).toBe('');
	expect(runtime.inputControls.altMode).toBe('pending');
});

it('copies a terminal selection on Ctrl+C without sending input', async () => {
	const writeText = vi.fn(async () => undefined);
	stubClipboard(undefined, writeText);
	const { runtime, onInput } = await createRuntime();
	vi.spyOn(runtime.terminal, 'hasSelection').mockReturnValue(true);
	vi.spyOn(runtime.terminal, 'getSelection').mockReturnValue('selected text');

	const event = keydown(runtime, { key: 'c', code: 'KeyC', keyCode: 67, ctrlKey: true });

	expect(event.defaultPrevented).toBe(true);
	await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith('selected text'));
	expect(writeText).toHaveBeenCalledOnce();
	expect(onInput).not.toHaveBeenCalled();
});

it('sends an interrupt on Ctrl+C without a terminal selection', async () => {
	const writeText = vi.fn(async () => undefined);
	stubClipboard(undefined, writeText);
	const { runtime, onInput } = await createRuntime();
	vi.spyOn(runtime.terminal, 'hasSelection').mockReturnValue(false);

	keydown(runtime, { key: 'c', code: 'KeyC', keyCode: 67, ctrlKey: true });

	expect(onInput.mock.calls).toEqual([['\x03']]);
	expect(writeText).not.toHaveBeenCalled();
});
