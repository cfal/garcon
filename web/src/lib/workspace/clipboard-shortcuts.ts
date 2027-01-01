import * as m from '$lib/paraglide/messages.js';
import { copyToClipboard } from '$lib/utils/clipboard.js';
import { isMacKeyboard, type GlobalShortcutId } from './global-shortcuts.js';

type ClipboardShortcutId = Extract<GlobalShortcutId, 'copy' | 'paste'>;

export interface ClipboardShortcutPorts {
	readClipboardText(): Promise<string>;
	requestNativePaste(): boolean;
	onClipboardError(message: string): void;
}

export interface ClipboardShortcutDeps extends ClipboardShortcutPorts {
	matches(id: ClipboardShortcutId, event: KeyboardEvent): boolean;
}

const REMOTE_PAGE_INPUT_SELECTOR = '[data-browser-viewer-input]';
const TERMINAL_HOST_SELECTOR = '[data-terminal-host]';

function isRemotePageInput(event: KeyboardEvent): boolean {
	return (
		event.target instanceof Element && event.target.closest(REMOTE_PAGE_INPUT_SELECTOR) !== null
	);
}

function isSystemClipboardKey(event: KeyboardEvent, key: 'c' | 'v'): boolean {
	const primary = isMacKeyboard()
		? event.metaKey && !event.ctrlKey
		: event.ctrlKey && !event.metaKey;
	return primary && !event.altKey && !event.shiftKey && event.key.toLowerCase() === key;
}

function focusedPasteTarget(): HTMLElement | null {
	const active = document.activeElement;
	if (!(active instanceof HTMLElement) || !active.isConnected) return null;
	if (active.isContentEditable) return active;
	if (active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement) {
		return active.disabled || active.readOnly ? null : active;
	}
	return null;
}

function hasSelection(): boolean {
	const active = document.activeElement;
	if (active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement) {
		return active.selectionStart !== active.selectionEnd;
	}
	const selection = window.getSelection();
	return selection !== null && !selection.isCollapsed;
}

function clipboardEvent(
	type: 'copy' | 'paste',
	text?: string,
): {
	event: ClipboardEvent;
	clipboardData: DataTransfer;
} {
	const clipboardData = new DataTransfer();
	if (text) clipboardData.setData('text/plain', text);
	const event = new ClipboardEvent(type, { clipboardData, bubbles: true, cancelable: true });
	return { event, clipboardData };
}

export class ClipboardShortcutHandler {
	constructor(private readonly deps: ClipboardShortcutDeps) {}

	handle(event: KeyboardEvent, isKeyOwnedLocally: () => boolean): boolean {
		if (isRemotePageInput(event)) return false;
		const isCopy = this.deps.matches('copy', event);
		if (!isCopy && !this.deps.matches('paste', event)) return false;
		if (isSystemClipboardKey(event, isCopy ? 'c' : 'v')) return false;
		if (isKeyOwnedLocally()) return false;
		const performed = event.repeat || (isCopy ? this.#copy() : this.#paste());
		if (!performed) return false;
		event.preventDefault();
		event.stopPropagation();
		return true;
	}

	#copy(): boolean {
		const target = document.activeElement;
		if (target instanceof HTMLElement && target.closest(TERMINAL_HOST_SELECTOR)) {
			return this.#copyTerminalSelection(target);
		}
		if (!hasSelection()) return false;
		document.execCommand('copy');
		return true;
	}

	#copyTerminalSelection(target: HTMLElement): boolean {
		const { event, clipboardData } = clipboardEvent('copy');
		target.dispatchEvent(event);
		const selection = clipboardData.getData('text/plain');
		if (!selection) return false;
		void copyToClipboard(selection);
		return true;
	}

	#paste(): boolean {
		const target = focusedPasteTarget();
		if (!target) return false;
		if (!this.deps.requestNativePaste()) void this.#readAndPaste(target);
		return true;
	}

	async #readAndPaste(target: HTMLElement): Promise<void> {
		try {
			const text = await this.deps.readClipboardText();
			if (!text || document.activeElement !== target) return;
			if (target.dispatchEvent(clipboardEvent('paste', text).event)) {
				document.execCommand('insertText', false, text);
			}
		} catch {
			this.deps.onClipboardError(m.shell_errors_clipboard_failed());
		}
	}
}
