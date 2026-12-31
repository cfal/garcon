import { Compartment } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import { copyToClipboard } from '$lib/utils/clipboard.js';
import './file-vim-mode.css';
import * as m from '$lib/paraglide/messages.js';

type VimModule = typeof import('@replit/codemirror-vim');
const VIM_CONTROL_KEYS = new Set(['b', 'd', 'e', 'r', 'u', 'y', 'o', 'i', 'w', 'v', 'c', '[', ']']);
let modulePromise: Promise<VimModule> | null = null;

function loadVim(): Promise<VimModule> {
	return (modulePromise ??= import('@replit/codemirror-vim').catch((error: unknown) => {
		modulePromise = null;
		throw error;
	}));
}

function hasPendingCommand(input: import('@replit/codemirror-vim').InputStateInterface) {
	return Boolean(
		input.operator ||
		input.keyBuffer.length ||
		input.prefixRepeat.length ||
		input.motionRepeat.length ||
		input.registerName,
	);
}

export class FileVimMode {
	static #latestClipboardRequestId = 0;
	readonly compartment = new Compartment();
	error = $state<string | null>(null);
	clipboardFailed = $state(false);
	#module: VimModule | null = null;
	#generation = 0;
	#clipboardRequestId = 0;

	constructor(
		private readonly host: {
			getView(): EditorView | null;
			undo(): boolean;
			redo(): boolean;
			save(): void;
		},
	) {}

	configure(enabled: boolean): void {
		const generation = ++this.#generation;
		const view = this.host.getView();
		if (!view) return;
		if (!enabled) {
			this.error = null;
			this.clipboardFailed = false;
			this.#clipboardRequestId = 0;
			if (this.#module?.getCM(view)) view.dispatch({ effects: this.compartment.reconfigure([]) });
			return;
		}
		if (this.error || this.#module?.getCM(view)) return;
		void loadVim()
			.then((module) => {
				if (generation !== this.#generation || view !== this.host.getView()) return;
				this.#module = module;
				view.dispatch({
					effects: this.compartment.reconfigure(
						module.vim({
							status: true,
							undo: () => this.host.undo(),
							redo: () => this.host.redo(),
							save: () => this.host.save(),
							writeClipboard: (view, text) => this.#copyYank(view, text),
						}),
					),
				});
			})
			.catch((error: unknown) => {
				if (generation === this.#generation && view === this.host.getView()) {
					this.error = m.editor_vim_load_failed_detail({
						detail: error instanceof Error ? error.message : String(error),
					});
				}
			});
	}

	#copyYank(view: EditorView, text: string): void {
		if (!text) return;
		const requestId = ++FileVimMode.#latestClipboardRequestId;
		this.#clipboardRequestId = requestId;
		this.clipboardFailed = false;
		const isCurrent = () =>
			requestId === this.#clipboardRequestId &&
			requestId === FileVimMode.#latestClipboardRequestId &&
			view === this.host.getView();
		void copyToClipboard(text, view.dom, isCurrent)
			.catch(() => false)
			.then((copied) => {
				if (isCurrent()) {
					this.clipboardFailed = !copied;
				}
			});
	}

	ownsKey(event: KeyboardEvent, closeFromNormal = false): boolean {
		const view = this.host.getView();
		if (!view) return false;
		const adapter = this.#module?.getCM(view);
		if (!adapter || !(event.target instanceof HTMLElement)) return false;
		if (!view.contentDOM.contains(event.target) && !event.target.closest('.cm-vim-panel'))
			return false;
		if (event.key === 'Escape') {
			const vim = adapter.state.vim;
			return (
				!closeFromNormal ||
				Boolean(
					event.target.closest('.cm-vim-panel') ||
					(vim &&
						(vim.insertMode ||
							vim.visualMode ||
							vim.searchState_?.getOverlay() ||
							hasPendingCommand(vim.inputState))),
				)
			);
		}
		if (!event.ctrlKey || event.shiftKey || event.altKey || event.metaKey) return false;

		const key = event.key.toLowerCase();
		if (key === 'n') return !adapter.state.vim?.insertMode;
		return VIM_CONTROL_KEYS.has(key);
	}

	dismissDialog(): void {
		const input = this.host.getView()?.dom.querySelector<HTMLInputElement>('.cm-vim-panel input');
		input?.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'Escape',
				keyCode: 27,
				bubbles: true,
				cancelable: true,
			}),
		);
	}
}
