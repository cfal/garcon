import { Terminal, type ITheme } from '@xterm/xterm';
import terminalStylesheetUrl from '@xterm/xterm/css/xterm.css?url';
import { FitAddon } from '@xterm/addon-fit';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { copyToClipboard } from '$lib/utils/clipboard';
import {
	TerminalInputControls,
	type TerminalToolbarKey,
} from '$lib/terminal/runtime/terminal-input-controls.svelte.js';
import {
	TERMINAL_FALLBACK_FONT_FAMILY,
	terminalFontLoader,
	type TerminalFontResolver,
} from '$lib/terminal/runtime/terminal-font.js';
import * as m from '$lib/paraglide/messages.js';
import type { FontPreference } from '$lib/theme/fonts.js';
import { isMacKeyboard } from '$lib/workspace/global-shortcuts.js';

let stylesheetPromise: Promise<void> | null = null;
const MAX_QUEUED_OUTPUT_BYTES = 16 * 1024 * 1024;

function loadTerminalStylesheet(): Promise<void> {
	if (stylesheetPromise) return stylesheetPromise;
	const link = document.createElement('link');
	link.rel = 'stylesheet';
	link.href = terminalStylesheetUrl;
	link.dataset.terminalRuntimeStylesheet = '';
	stylesheetPromise = new Promise<void>((resolve, reject) => {
		link.addEventListener('load', () => resolve(), { once: true });
		link.addEventListener('error', () => reject(new Error(m.terminal_unavailable())), {
			once: true,
		});
		document.head.append(link);
	}).catch((error) => {
		stylesheetPromise = null;
		link.remove();
		throw error;
	});
	return stylesheetPromise;
}

export interface TerminalRuntimeOptions {
	onInput(data: string): void;
	onResize(size: { cols: number; rows: number }): void;
	onOutputDrained(): void;
	initialTheme: ITheme;
	fontResolver?: TerminalFontResolver;
}

export interface TerminalRendererAttachment {
	lease: number;
	ready: Promise<void>;
}

export async function createTerminalRuntime(
	options: TerminalRuntimeOptions,
): Promise<TerminalRuntime> {
	await loadTerminalStylesheet();
	return new TerminalRuntime(options);
}

export class TerminalRuntime {
	readonly terminal: Terminal;
	readonly fitAddon = new FitAddon();
	readonly webLinksAddon = new WebLinksAddon();
	readonly inputControls = new TerminalInputControls();
	readonly #parking = document.createDocumentFragment();
	readonly #options: TerminalRuntimeOptions;
	readonly #fontResolver: TerminalFontResolver;
	#host: HTMLElement | null = null;
	#presentationActive = false;
	#rendererGeneration = 0;
	#fontGeneration = 0;
	#fontWaiters = new Set<(family: string | null) => void>();
	#fontPreference: FontPreference = 'default';
	#fitFrame = 0;
	#blurFrame = 0;
	#lastSentSize: { cols: number; rows: number } | null = null;
	#pasting = false;
	#domCleanup: (() => void) | null = null;
	#disposed = false;
	#queuedOutputBytes = 0;

	isFocused = $state(false);
	clipboardMessage = $state('');

	constructor(options: TerminalRuntimeOptions) {
		this.#options = options;
		this.#fontResolver = options.fontResolver ?? terminalFontLoader;
		this.terminal = new Terminal({
			scrollback: 4096,
			convertEol: true,
			fontSize: 13,
			fontFamily: TERMINAL_FALLBACK_FONT_FAMILY,
			fontWeight: 400,
			fontWeightBold: 700,
			minimumContrastRatio: 4.5,
			allowProposedApi: true,
			allowTransparency: false,
			tabStopWidth: 2,
			theme: options.initialTheme,
		});
		this.terminal.loadAddon(this.fitAddon);
		this.terminal.loadAddon(this.webLinksAddon);
		this.terminal.onData((data) =>
			options.onInput(this.#pasting ? data : this.inputControls.transformInput(data)),
		);
		this.terminal.attachCustomKeyEventHandler((event) => this.#handleKey(event));
	}

	prepareRendererTransfer(): void {
		this.#rendererGeneration += 1;
		cancelAnimationFrame(this.#fitFrame);
		this.#presentationActive = false;
		if (this.terminal.element) this.#parking.append(this.terminal.element);
		this.#host = null;
	}

	attach(host: HTMLElement): TerminalRendererAttachment {
		if (this.#disposed) throw new Error('Terminal runtime is disposed');
		if (this.#host) throw new Error('Terminal renderer is already attached');
		const lease = ++this.#rendererGeneration;
		this.#host = host;
		this.#presentationActive = true;
		return { lease, ready: this.#attachWhenFontReady(host, lease) };
	}

	async #attachWhenFontReady(host: HTMLElement, lease: number): Promise<void> {
		let fontFamily: string | null;
		let fontGeneration: number;
		do {
			fontGeneration = this.#fontGeneration;
			fontFamily = await this.#waitForFont(this.#fontPreference);
			if (!this.#isCurrentRendererAttachment(lease, host)) return;
		} while (fontFamily === null || fontGeneration !== this.#fontGeneration);
		if (!this.terminal.element) {
			this.terminal.options.fontFamily = fontFamily;
			this.terminal.open(host);
			this.#installDomHandlers();
		} else {
			host.append(this.terminal.element);
			this.terminal.options.fontFamily = fontFamily;
		}
		this.terminal.refresh(0, Math.max(0, this.terminal.rows - 1));
		this.scheduleFit();
	}

	#isCurrentRendererAttachment(lease: number, host: HTMLElement | null): boolean {
		return (
			!this.#disposed &&
			this.#presentationActive &&
			lease === this.#rendererGeneration &&
			host === this.#host
		);
	}

	park(lease: number): void {
		if (lease !== this.#rendererGeneration) return;
		cancelAnimationFrame(this.#fitFrame);
		this.#presentationActive = false;
		if (this.terminal.element) this.#parking.append(this.terminal.element);
		this.#host = null;
	}

	scheduleFit(): void {
		cancelAnimationFrame(this.#fitFrame);
		this.#fitFrame = requestAnimationFrame(() => this.fitIfMeasurable());
	}

	fitIfMeasurable(): void {
		if (
			!this.#presentationActive ||
			!this.#host ||
			this.terminal.element?.parentElement !== this.#host
		)
			return;
		if (this.#host.clientWidth <= 0 || this.#host.clientHeight <= 0) return;
		this.fitAddon.fit();
		if (this.terminal.cols <= 1 || this.terminal.rows <= 1) return;
		const next = { cols: this.terminal.cols, rows: this.terminal.rows };
		if (this.#lastSentSize?.cols === next.cols && this.#lastSentSize.rows === next.rows) return;
		this.#lastSentSize = next;
		this.#options.onResize(next);
	}

	resendSize(): void {
		this.#lastSentSize = null;
		this.scheduleFit();
	}

	write(data: string): boolean {
		const bytes = data.length * 2;
		if (this.#disposed) throw new Error('Terminal runtime is disposed');
		if (bytes > MAX_QUEUED_OUTPUT_BYTES) throw new Error('Terminal renderer capacity exceeded');
		if (this.#queuedOutputBytes + bytes > MAX_QUEUED_OUTPUT_BYTES) return false;
		this.#queuedOutputBytes += bytes;
		this.terminal.write(data, () => {
			this.#queuedOutputBytes -= bytes;
			if (!this.#disposed && this.#queuedOutputBytes === 0) this.#options.onOutputDrained();
		});
		return true;
	}

	applyTheme(theme: ITheme): void {
		this.terminal.options.theme = theme;
		if (this.#presentationActive && this.terminal.element?.parentElement === this.#host)
			this.terminal.refresh(0, Math.max(0, this.terminal.rows - 1));
	}

	applyFontSize(fontSize: number): void {
		if (this.terminal.options.fontSize === fontSize) return;
		this.terminal.options.fontSize = fontSize;
		this.scheduleFit();
	}

	applyFontPreference(preference: FontPreference): void {
		if (this.#disposed || preference === this.#fontPreference) return;
		this.#fontPreference = preference;
		const generation = ++this.#fontGeneration;
		this.#interruptFontWaits();
		if (!this.terminal.element || !this.#presentationActive) return;
		const rendererGeneration = this.#rendererGeneration;
		const host = this.#host;
		void this.#resolveFont(preference).then((family) => {
			if (
				generation !== this.#fontGeneration ||
				!this.#isCurrentRendererAttachment(rendererGeneration, host) ||
				!this.terminal.element?.isConnected ||
				this.terminal.element.parentElement !== host
			)
				return;
			this.terminal.options.fontFamily = family;
			this.scheduleFit();
		});
	}

	#waitForFont(preference: FontPreference): Promise<string | null> {
		return new Promise<string | null>((resolve) => {
			this.#fontWaiters.add(resolve);
			void this.#resolveFont(preference).then((family) => {
				this.#fontWaiters.delete(resolve);
				resolve(family);
			});
		});
	}

	#interruptFontWaits(): void {
		for (const resolve of this.#fontWaiters) resolve(null);
		this.#fontWaiters.clear();
	}

	async #resolveFont(preference: FontPreference): Promise<string> {
		try {
			return await this.#fontResolver.load(preference);
		} catch {
			return TERMINAL_FALLBACK_FONT_FAMILY;
		}
	}

	focus(): void {
		this.terminal.focus();
		this.terminal.textarea?.focus();
	}

	sendToolbarKey(key: TerminalToolbarKey): void {
		this.#options.onInput(this.inputControls.buildToolbarSequence(key));
		this.focus();
	}

	async pasteFromClipboard(): Promise<boolean> {
		try {
			const text = await navigator.clipboard.readText();
			if (this.#disposed) return false;
			if (!text) {
				this.clipboardMessage = m.shell_errors_clipboard_empty();
				return false;
			}
			this.#pasteText(text);
			this.clipboardMessage = '';
			return true;
		} catch {
			this.clipboardMessage = m.shell_errors_clipboard_failed();
			return false;
		}
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#interruptFontWaits();
		this.#rendererGeneration += 1;
		this.#presentationActive = false;
		cancelAnimationFrame(this.#fitFrame);
		cancelAnimationFrame(this.#blurFrame);
		this.#domCleanup?.();
		this.inputControls.reset();
		this.terminal.dispose();
		this.#host = null;
	}

	#pasteText(text: string): void {
		this.#pasting = true;
		try {
			if (this.terminal.textarea) {
				this.terminal.paste(text);
				return;
			}
			const normalized = text.replace(/\r?\n/g, '\r');
			const data = this.terminal.modes.bracketedPasteMode
				? `\x1b[200~${normalized}\x1b[201~`
				: normalized;
			this.terminal.input(data, true);
		} finally {
			this.#pasting = false;
		}
	}

	#handleKey(event: KeyboardEvent): boolean {
		if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') {
			if (event.type !== 'keydown') return false;
			if (event.metaKey || !isMacKeyboard()) return false;
			event.preventDefault();
			event.stopPropagation();
			void this.pasteFromClipboard();
			return false;
		}
		if (this.inputControls.hasActiveModifiers || event.type !== 'keydown') return true;
		if (
			(event.ctrlKey || event.metaKey) &&
			event.key.toLowerCase() === 'c' &&
			this.terminal.hasSelection()
		) {
			event.preventDefault();
			event.stopPropagation();
			void copyToClipboard(this.terminal.getSelection());
			return false;
		}
		return true;
	}

	#installDomHandlers(): void {
		const textarea = this.terminal.textarea;
		const element = this.terminal.element;
		const onPaste = (event: ClipboardEvent) => {
			event.preventDefault();
			event.stopImmediatePropagation();
			const text = event.clipboardData?.getData('text/plain');
			if (!text) return;
			this.#pasteText(text);
		};
		const syncFocus = () => {
			this.isFocused = document.activeElement === textarea;
		};
		const onBlur = () => {
			cancelAnimationFrame(this.#blurFrame);
			this.#blurFrame = requestAnimationFrame(syncFocus);
		};
		element?.addEventListener('paste', onPaste, true);
		textarea?.addEventListener('focus', syncFocus);
		textarea?.addEventListener('blur', onBlur);
		this.#domCleanup = () => {
			element?.removeEventListener('paste', onPaste, true);
			textarea?.removeEventListener('focus', syncFocus);
			textarea?.removeEventListener('blur', onBlur);
		};
	}
}
