import * as m from '$lib/paraglide/messages.js';
import { copyToClipboard } from '$lib/utils/clipboard.js';
import {
	globalShortcutBindingFromEvent,
	isMacKeyboard,
	type GlobalShortcutId,
} from './global-shortcuts.js';

type ClipboardShortcutId = Extract<GlobalShortcutId, 'copy' | 'paste'>;

export interface ClipboardShortcutPorts {
	readClipboardText(): Promise<string>;
	requestNativePaste(): boolean;
	onClipboardError(message: string): void;
}

export interface ClipboardShortcutDeps extends ClipboardShortcutPorts {
	matches(id: ClipboardShortcutId, event: KeyboardEvent): boolean;
	surfaceIdentity(target: EventTarget | null): string | null;
}

const REMOTE_PAGE_INPUT_SELECTOR = '[data-browser-viewer-input]';
const TERMINAL_HOST_SELECTOR = '[data-terminal-host]';
const READ_ONLY_SELECTOR = '[aria-readonly="true"]';
const TEXT_INPUT_TYPES = new Set(['text', 'search', 'url', 'tel', 'email', 'password', 'number']);

function isRemotePageInput(event: KeyboardEvent): boolean {
	return (
		event.target instanceof Element && event.target.closest(REMOTE_PAGE_INPUT_SELECTOR) !== null
	);
}

function isSystemClipboardKey(event: KeyboardEvent): boolean {
	const primary = isMacKeyboard()
		? event.metaKey && !event.ctrlKey
		: event.ctrlKey && !event.metaKey;
	const key = event.key.toLowerCase();
	return primary && !event.altKey && !event.shiftKey && (key === 'c' || key === 'v');
}

function focusedElement(): HTMLElement | null {
	const active = document.activeElement;
	return active instanceof HTMLElement && active.isConnected ? active : null;
}

function acceptsText(element: HTMLElement): boolean {
	if (!element.isConnected || element.closest(READ_ONLY_SELECTOR)) return false;
	if (element.isContentEditable) return true;
	if (element instanceof HTMLTextAreaElement) return !element.disabled && !element.readOnly;
	return (
		element instanceof HTMLInputElement &&
		TEXT_INPUT_TYPES.has(element.type) &&
		!element.disabled &&
		!element.readOnly
	);
}

function hasSelection(): boolean {
	const active = document.activeElement;
	if (
		(active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement) &&
		active.selectionStart !== active.selectionEnd
	) {
		return true;
	}
	const selection = window.getSelection();
	return selection !== null && !selection.isCollapsed;
}

function clipboardEvent(type: 'copy' | 'paste', text?: string): ClipboardEvent {
	const event = new ClipboardEvent(type, {
		clipboardData: new DataTransfer(),
		bubbles: true,
		cancelable: true,
	});
	if (text) event.clipboardData?.setData('text/plain', text);
	return event;
}

export class ClipboardShortcutHandler {
	#handledPress: string | null = null;

	constructor(private readonly deps: ClipboardShortcutDeps) {}

	handle(event: KeyboardEvent, isKeyOwnedLocally: () => boolean): boolean {
		const press = event.code || event.key;
		if (event.repeat) {
			if (press !== this.#handledPress) return false;
			this.#consume(event);
			return true;
		}
		if (!globalShortcutBindingFromEvent(event)) return false;
		this.#handledPress = null;
		if (isRemotePageInput(event)) return false;
		const isCopy = this.deps.matches('copy', event);
		if (!isCopy && !this.deps.matches('paste', event)) return false;
		if (isSystemClipboardKey(event) || isKeyOwnedLocally()) return false;
		const performed = isCopy ? this.#copy() : this.#paste();
		if (!performed) return false;
		this.#handledPress = press;
		this.#consume(event);
		return true;
	}

	#consume(event: KeyboardEvent): void {
		event.preventDefault();
		event.stopPropagation();
	}

	#copy(): boolean {
		const target = focusedElement();
		if (target?.closest(TERMINAL_HOST_SELECTOR)) return this.#copyTerminalSelection(target);
		if (!hasSelection()) return false;
		document.execCommand('copy');
		return true;
	}

	#copyTerminalSelection(target: HTMLElement): boolean {
		const event = clipboardEvent('copy');
		target.dispatchEvent(event);
		const selection = event.clipboardData?.getData('text/plain');
		if (!selection) return false;
		void copyToClipboard(selection);
		return true;
	}

	#paste(): boolean {
		const target = focusedElement();
		if (!target || !acceptsText(target)) return false;
		if (!this.deps.requestNativePaste()) void this.#readAndPaste(target);
		return true;
	}

	async #readAndPaste(target: HTMLElement): Promise<void> {
		const surface = this.deps.surfaceIdentity(target);
		const focus = new AbortController();
		let lostFocus = false;
		const isActive = (): boolean => document.activeElement === target;
		const noteBlur = (): void => {
			if (!isActive()) lostFocus = true;
		};
		target.addEventListener('blur', noteBlur, { signal: focus.signal });
		try {
			const text = await this.deps.readClipboardText();
			if (
				text &&
				!lostFocus &&
				isActive() &&
				this.deps.surfaceIdentity(target) === surface &&
				acceptsText(target)
			) {
				if (target.dispatchEvent(clipboardEvent('paste', text)) && isActive()) {
					document.execCommand('insertText', false, text);
				}
			}
		} catch {
			this.deps.onClipboardError(m.shell_errors_clipboard_failed());
		} finally {
			focus.abort();
		}
	}
}
