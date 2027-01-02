import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
import KeyboardShortcutsSectionTestHost from './KeyboardShortcutsSectionTestHost.svelte';

describe('KeyboardShortcutsSection', () => {
	const originalPlatform = Object.getOwnPropertyDescriptor(window.navigator, 'platform');
	const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');
	const originalExecCommand = Object.getOwnPropertyDescriptor(document, 'execCommand');

	function stubPlatform(platform: string): void {
		Object.defineProperty(window.navigator, 'platform', {
			value: platform,
			configurable: true,
		});
	}

	function stubClipboard(readText?: () => Promise<string>): void {
		Object.defineProperty(window.navigator, 'clipboard', {
			value: readText ? { readText } : undefined,
			configurable: true,
		});
	}

	function storedShortcuts(): Record<string, unknown> {
		return JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}')
			.globalShortcuts;
	}

	function button(group: HTMLElement, name: string): HTMLButtonElement {
		return within(group).getByRole('button', { name });
	}

	function row(name: string): HTMLElement {
		return screen.getByRole('group', { name });
	}

	function rowText(name: string): string {
		return row(name).textContent?.replace(/\s+/g, ' ').trim() ?? '';
	}

	afterEach(() => {
		window.getSelection()?.removeAllRanges();
		if (originalClipboard) Object.defineProperty(window.navigator, 'clipboard', originalClipboard);
		else Reflect.deleteProperty(window.navigator, 'clipboard');
		if (originalExecCommand) Object.defineProperty(document, 'execCommand', originalExecCommand);
		else Reflect.deleteProperty(document, 'execCommand');
		if (originalPlatform) {
			Object.defineProperty(window.navigator, 'platform', originalPlatform);
		} else {
			Reflect.deleteProperty(window.navigator, 'platform');
		}
	});

	beforeEach(() => {
		localStorage.clear();
	});

	it('auto-unassigns the previous command and reports the reassignment', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const newChat = screen.getByRole('group', { name: 'New chat' });
		const changeNewChat = within(newChat).getByRole('button', {
			name: 'Change shortcut for New chat',
		});

		await fireEvent.click(changeNewChat);
		await fireEvent.keyDown(changeNewChat, { key: 'd', ctrlKey: true });

		expect(screen.getByRole('status').textContent).toContain(
			'Ctrl+D was removed from Scroll down half a page',
		);
		expect(
			within(screen.getByRole('group', { name: 'Scroll down half a page' })).getByText(
				'Unassigned',
			),
		).toBeTruthy();
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}').globalShortcuts,
		).toMatchObject({
			'new-chat': { key: 'd', ctrl: true },
			'scroll-half-page-down': null,
		});
	});

	it('renders composer preferences before editable shortcuts and persists settings', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const shiftEnter = screen.getByRole('switch', { name: 'Send by Shift+Enter' });
		const mobileSendKey = screen.getByRole<HTMLSelectElement>('combobox', {
			name: 'Send key (mobile layout)',
		});
		const ctrlEnter = screen.getByRole('switch', { name: 'Steer with Ctrl+Enter or Cmd+Enter' });
		const firstEditableShortcut = screen.getByRole('group', { name: 'Open expanded composer' });

		expect(shiftEnter.getAttribute('aria-checked')).toBe('false');
		expect(mobileSendKey.value).toBe('none');
		expect(screen.getByText(/Android Chrome formatted mode keeps Enter as newline/)).toBeTruthy();
		expect(screen.getByText(/Enter also submits on-screen Return/)).toBeTruthy();
		expect(ctrlEnter.getAttribute('aria-checked')).toBe('true');
		expect(
			shiftEnter.compareDocumentPosition(mobileSendKey) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(
			mobileSendKey.compareDocumentPosition(ctrlEnter) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(
			ctrlEnter.compareDocumentPosition(firstEditableShortcut) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();

		await fireEvent.click(shiftEnter);
		await fireEvent.change(mobileSendKey, { target: { value: 'shift-enter' } });
		await fireEvent.click(ctrlEnter);

		expect(shiftEnter.getAttribute('aria-checked')).toBe('true');
		expect(mobileSendKey.value).toBe('shift-enter');
		expect(ctrlEnter.getAttribute('aria-checked')).toBe('false');
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({
			sendByShiftEnter: true,
			mobileSendKey: 'shift-enter',
			steerWithCtrlEnter: false,
		});
	});

	it('shows the desktop send shortcut on desktop layout and tracks desktop Shift+Enter', async () => {
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sendByShiftEnter: false, mobileSendKey: 'shift-enter' }),
		);
		render(KeyboardShortcutsSectionTestHost, { provideAppShell: true, isMobile: false });
		const row = () => screen.getByText('Send message').parentElement!;
		const keys = () => Array.from(row().querySelectorAll('kbd'), (kbd) => kbd.textContent);

		expect(keys()).toEqual(['Enter']);

		await fireEvent.click(screen.getByRole('switch', { name: 'Send by Shift+Enter' }));
		expect(keys()).toEqual(['Shift', 'Enter']);

		await fireEvent.change(screen.getByRole('combobox', { name: 'Send key (mobile layout)' }), {
			target: { value: 'enter' },
		});
		expect(keys()).toEqual(['Shift', 'Enter']);
	});

	it('shows the active mobile send shortcut on mobile layout independently of desktop settings', async () => {
		stubPlatform('Linux x86_64');
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({ sendByShiftEnter: false, mobileSendKey: 'shift-enter' }),
		);
		render(KeyboardShortcutsSectionTestHost, { provideAppShell: true, isMobile: true });
		const row = () => screen.getByText('Send message').parentElement!;
		const keys = () => Array.from(row().querySelectorAll('kbd'), (kbd) => kbd.textContent);
		const mobileSelect = screen.getByRole('combobox', { name: 'Send key (mobile layout)' });

		expect(keys()).toEqual(['Shift', 'Enter']);

		await fireEvent.change(mobileSelect, { target: { value: 'enter' } });
		expect(keys()).toEqual(['Enter']);

		await fireEvent.change(mobileSelect, { target: { value: 'shift-enter' } });
		expect(keys()).toEqual(['Shift', 'Enter']);

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}'),
		).toMatchObject({ sendByShiftEnter: false, mobileSendKey: 'shift-enter' });
	});

	it('shows Cmd+Enter on Apple mobile layout when mobileSendKey is none', () => {
		stubPlatform('MacIntel');
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				sendByShiftEnter: false,
				mobileSendKey: 'none',
				steerWithCtrlEnter: false,
			}),
		);
		render(KeyboardShortcutsSectionTestHost, { provideAppShell: true, isMobile: true });
		const row = screen.getByText('Send message').parentElement!;

		expect(Array.from(row.querySelectorAll('kbd'), (kbd) => kbd.textContent)).toEqual([
			'Cmd',
			'Enter',
		]);
	});

	it('shows plain Send button text instead of Ctrl+Enter on non-Apple mobile with mobileSendKey none', () => {
		stubPlatform('Linux x86_64');
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				sendByShiftEnter: true,
				mobileSendKey: 'none',
				steerWithCtrlEnter: false,
			}),
		);
		render(KeyboardShortcutsSectionTestHost, { provideAppShell: true, isMobile: true });
		const row = screen.getByText('Send message').parentElement!;
		const fallback = within(row).getByText('Send button');

		expect(fallback.className).toContain('text-muted-foreground');
		expect(row.querySelectorAll('kbd')).toHaveLength(0);
		expect(row.textContent).not.toContain('Ctrl');
		expect(row.textContent).not.toContain('Enter');
	});

	it('renders and edits the expanded composer opener in the Composer group', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const opener = screen.getByRole('group', { name: 'Open expanded composer' });
		const change = within(opener).getByRole('button', {
			name: 'Change shortcut for Open expanded composer',
		});

		expect(change.textContent).toContain('Ctrl');
		expect(change.textContent).toContain('Shift');
		expect(change.textContent).toContain('E');
		await fireEvent.click(change);
		await fireEvent.keyDown(change, { key: 'x', ctrlKey: true, shiftKey: true });

		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}').globalShortcuts,
		).toMatchObject({
			'open-composer-editor': { key: 'x', ctrl: true, shift: true },
		});
	});

	it('shows composer shortcut conflicts as shared feedback outside the Global group', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const opener = screen.getByRole('group', { name: 'Open expanded composer' });
		const change = within(opener).getByRole('button', {
			name: 'Change shortcut for Open expanded composer',
		});

		await fireEvent.click(change);
		await fireEvent.keyDown(change, { key: 'd', ctrlKey: true });

		const status = screen.getByRole('status');
		expect(status.textContent).toContain('Ctrl+D was removed from Scroll down half a page');
		expect(status.closest('section')).toBeNull();
	});

	it('cancels recording on Escape without letting the dialog underneath close', async () => {
		const transients = new TransientLayerRegistry(new WorkspaceInteractionGate());
		render(KeyboardShortcutsSectionTestHost, { transients });
		const newChat = screen.getByRole('group', { name: 'New chat' });
		const changeNewChat = within(newChat).getByRole('button', {
			name: 'Change shortcut for New chat',
		});

		await fireEvent.click(changeNewChat);
		expect(within(newChat).getByText('Press shortcut')).toBeTruthy();

		const escape = new KeyboardEvent('keydown', { key: 'Escape', cancelable: true });
		expect(transients.handleEscape(escape)).toBe(true);
		await tick();

		expect(within(newChat).queryByText('Press shortcut')).toBeNull();
		expect(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)).toBeNull();
	});

	it('abandons recording when the control loses focus', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const newChat = screen.getByRole('group', { name: 'New chat' });
		const changeNewChat = within(newChat).getByRole('button', {
			name: 'Change shortcut for New chat',
		});

		await fireEvent.click(changeNewChat);
		await fireEvent.blur(changeNewChat);

		expect(within(newChat).queryByText('Press shortcut')).toBeNull();
		await fireEvent.keyDown(changeNewChat, { key: 'x', ctrlKey: true });
		expect(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)).toBeNull();
	});

	it('edits, restores, disables, and resets the fullscreen toggle', async () => {
		const rendered = render(KeyboardShortcutsSectionTestHost);
		let group = screen.getByRole('group', { name: 'Toggle active window fullscreen' });
		const change = within(group).getByRole('button', {
			name: 'Change shortcut for Toggle active window fullscreen',
		});
		expect(change.textContent).toContain('F');
		await fireEvent.click(change);
		await fireEvent.keyDown(change, { key: 'x', ctrlKey: true, shiftKey: true });
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}').globalShortcuts,
		).toEqual({ 'toggle-window-fullscreen': { key: 'x', ctrl: true, shift: true } });
		rendered.unmount();
		render(KeyboardShortcutsSectionTestHost);
		group = screen.getByRole('group', { name: 'Toggle active window fullscreen' });
		expect(
			within(group).getByRole('button', {
				name: 'Change shortcut for Toggle active window fullscreen',
			}).textContent,
		).toContain('X');
		await fireEvent.click(within(group).getByRole('button', { name: 'Remove' }));
		expect(within(group).getByText('Unassigned')).toBeTruthy();
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}').globalShortcuts,
		).toEqual({ 'toggle-window-fullscreen': null });
		await fireEvent.click(within(group).getByRole('button', { name: 'Reset' }));
		expect(within(group).getByText('System default')).toBeTruthy();
		expect(
			JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}').globalShortcuts,
		).toEqual({});
	});

	it('removes and resets a system shortcut', async () => {
		render(KeyboardShortcutsSectionTestHost);
		const deleteChat = screen.getByRole('group', { name: 'Delete selected chat' });

		await fireEvent.click(within(deleteChat).getByRole('button', { name: 'Remove' }));
		expect(within(deleteChat).getByText('Unassigned')).toBeTruthy();

		await fireEvent.click(within(deleteChat).getByRole('button', { name: 'Reset' }));
		expect(within(deleteChat).getByText('System default')).toBeTruthy();
		expect(
			within(deleteChat).getByRole('button', {
				name: 'Change shortcut for Delete selected chat',
			}).textContent,
		).toContain('Ctrl');
	});

	it('lists Copy and Paste as unassigned until the user assigns them', () => {
		stubPlatform('Linux x86_64');
		stubClipboard(async () => 'text');
		render(KeyboardShortcutsSectionTestHost);

		expect(rowText('Copy')).toBe('Copy Unassigned Remove Reset');
		expect(rowText('Paste')).toBe('Paste Unassigned Remove Reset');
		expect(rowText('New chat')).toBe('New chat System default Ctrl+ N Remove Reset');
		expect(rowText('Open expanded composer')).toBe(
			'Open expanded composer System default Ctrl+ Shift+ E Remove Reset',
		);
		for (const name of ['Copy', 'Paste']) {
			const group = screen.getByRole('group', { name });
			expect(button(group, `Change shortcut for ${name}`).disabled).toBe(false);
			expect(button(group, 'Remove').disabled).toBe(true);
			expect(button(group, 'Reset').disabled).toBe(true);
		}
	});

	it('assigns, removes, and resets a shortcut that has no default', async () => {
		stubPlatform('Linux x86_64');
		stubClipboard(async () => 'text');
		render(KeyboardShortcutsSectionTestHost);

		await fireEvent.click(button(row('Copy'), 'Change shortcut for Copy'));
		await fireEvent.keyDown(button(row('Copy'), 'Change shortcut for Copy'), {
			key: 'c',
			altKey: true,
		});
		expect(rowText('Copy')).toBe('Copy Custom Alt+ C Remove Reset');
		expect(storedShortcuts()).toEqual({ copy: { key: 'c', alt: true } });

		await fireEvent.click(button(row('Copy'), 'Remove'));
		expect(rowText('Copy')).toBe('Copy Disabled Unassigned Remove Reset');
		expect(storedShortcuts()).toEqual({ copy: null });

		await fireEvent.click(button(row('Copy'), 'Reset'));
		expect(rowText('Copy')).toBe('Copy Unassigned Remove Reset');
		expect(storedShortcuts()).toEqual({});
	});

	it.each(['Copy', 'Paste', 'New chat'])(
		'moves the focus from another field to the %s recorder after a tap and records the next key press',
		async (name) => {
			render(KeyboardShortcutsSectionTestHost);
			const other = screen.getByRole<HTMLSelectElement>('combobox', {
				name: 'Send key (mobile layout)',
			});
			const change = button(row(name), `Change shortcut for ${name}`);
			other.focus();
			expect(document.activeElement).toBe(other);

			await fireEvent.click(change);

			expect(document.activeElement).toBe(change);
			expect(within(row(name)).getByText('Press shortcut')).toBeTruthy();
			await fireEvent.keyDown(document.activeElement!, { key: 'd', ctrlKey: true });
			expect(storedShortcuts()).toEqual({
				[name === 'New chat' ? 'new-chat' : name.toLowerCase()]: { key: 'd', ctrl: true },
				'scroll-half-page-down': null,
			});
		},
	);

	it('clears an old conflict notice when Copy or Paste is reset', async () => {
		render(KeyboardShortcutsSectionTestHost);
		await fireEvent.click(button(row('Copy'), 'Change shortcut for Copy'));
		await fireEvent.keyDown(document.activeElement!, { key: 'n', ctrlKey: true });
		expect(screen.getByRole('status').textContent).toContain('Ctrl+N was removed from New chat');

		await fireEvent.click(button(row('Copy'), 'Reset'));

		expect(screen.queryByRole('status')).toBeNull();
		expect(rowText('Copy')).toBe('Copy Unassigned Remove Reset');
		expect(storedShortcuts()).toEqual({ 'new-chat': null });
	});

	it('does not offer Paste where the page cannot read the clipboard', () => {
		stubPlatform('Linux x86_64');
		stubClipboard();
		render(KeyboardShortcutsSectionTestHost);

		expect(rowText('Paste')).toBe(
			'Paste Pasting by shortcut needs the iPad app or HTTPS to read the clipboard. Unassigned Remove Reset',
		);
		expect(button(row('Paste'), 'Change shortcut for Paste').disabled).toBe(true);
		expect(button(row('Copy'), 'Change shortcut for Copy').disabled).toBe(false);
	});

	it('records chords owned by Copy and Paste instead of acting on them', async () => {
		Object.defineProperty(document, 'execCommand', { configurable: true, value: vi.fn() });
		const readClipboardText = vi.fn(async () => 'pasted');
		localStorage.setItem(
			LOCAL_STORAGE_KEYS.localSettings,
			JSON.stringify({
				globalShortcuts: { copy: { key: 'c', alt: true }, paste: { key: 'v', alt: true } },
			}),
		);
		const selected = document.createElement('p');
		selected.textContent = 'Selected settings text';
		document.body.append(selected);
		const range = document.createRange();
		range.selectNodeContents(selected);
		const selection = window.getSelection()!;
		selection.removeAllRanges();
		selection.addRange(range);
		expect(selection.toString()).toBe('Selected settings text');
		render(KeyboardShortcutsSectionTestHost, {
			clipboard: { readClipboardText, requestNativePaste: () => false, onClipboardError: vi.fn() },
		});

		const newChat = screen.getByRole('group', { name: 'New chat' });
		await fireEvent.click(button(newChat, 'Change shortcut for New chat'));
		await fireEvent.keyDown(button(newChat, 'Change shortcut for New chat'), {
			key: 'c',
			altKey: true,
			bubbles: true,
			cancelable: true,
		});
		const rename = screen.getByRole('group', { name: 'Rename selected chat' });
		await fireEvent.click(button(rename, 'Change shortcut for Rename selected chat'));
		await fireEvent.keyDown(button(rename, 'Change shortcut for Rename selected chat'), {
			key: 'v',
			altKey: true,
			bubbles: true,
			cancelable: true,
		});

		expect(storedShortcuts()).toEqual({
			copy: null,
			paste: null,
			'new-chat': { key: 'c', alt: true },
			'rename-chat': { key: 'v', alt: true },
		});
		expect(document.execCommand).not.toHaveBeenCalled();
		expect(readClipboardText).not.toHaveBeenCalled();
	});
});
