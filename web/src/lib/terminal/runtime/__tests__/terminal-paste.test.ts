import { expect, it, vi } from 'vitest';
import { TerminalRuntime } from '../terminal-runtime.svelte.js';

it('sends each native paste once through xterm without applying toolbar modifiers', async () => {
	const onInput = vi.fn();
	const runtime = new TerminalRuntime({
		onInput,
		onResize: vi.fn(),
		onOutputDrained: vi.fn(),
		initialTheme: {},
		fontResolver: { load: async () => 'monospace' },
	});
	const host = document.createElement('div');
	document.body.append(host);
	try {
		await runtime.attach(host).ready;
		const terminal = runtime.terminal;
		const paste = (text: string) => {
			const clipboardData = new DataTransfer();
			clipboardData.setData('text/plain', text);
			terminal.textarea!.dispatchEvent(
				new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }),
			);
		};

		paste('alpha\nbeta');
		runtime.inputControls.toggleModifier('ctrl');
		paste('c');
		terminal.input('c');
		await new Promise<void>((resolve) => terminal.write('\x1b[?2004h', resolve));
		runtime.inputControls.toggleModifier('alt');
		paste('one\ntwo');

		expect(runtime.inputControls.altMode).toBe('pending');
		expect(onInput.mock.calls).toEqual([
			['alpha\rbeta'],
			['c'],
			['\x03'],
			['\x1b[200~one\rtwo\x1b[201~'],
		]);
	} finally {
		runtime.dispose();
		host.remove();
	}
});
