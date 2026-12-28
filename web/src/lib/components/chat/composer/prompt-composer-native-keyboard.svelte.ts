import {
	getNativeKeyboardEnvironment,
	hasNativeKeyboardHost,
	subscribeNativeKeyboardEnvironment,
	nativeComposerInputContains,
	nativeSteerOrSubmitAllowed,
	setNativeSteerShortcutActive,
	subscribeNativeKeyboard,
} from '$lib/native/native-keyboard.js';

interface NativeComposerInteractionOptions {
	input: () => HTMLElement | undefined;
	document: () => unknown;
	chatId: () => string | null;
	presented: () => boolean;
	readOnly: () => boolean;
	completionMenuOpen: () => boolean;
	steerWithCtrlEnter: () => boolean;
	onSteerOrSubmit: () => void;
}

export class NativeComposerInteraction {
	hardwareKeyboardConnected = $state(getNativeKeyboardEnvironment()?.hardwareConnected ?? false);
	#pending: { source: 'native' | 'dom'; at: number; chatId: string | null }[] = [];
	focused = $state(false);
	composing = $state(false);
	#input: HTMLElement | undefined;
	#document: unknown;
	#chatId: string | null = null;

	constructor(private readonly options: NativeComposerInteractionOptions) {}

	readonly focus = (event: FocusEvent): void => {
		if (!nativeComposerInputContains(this.options.input(), event.target)) return;
		this.focused = event.type === 'focusin';
		if (!this.focused) this.composing = false;
	};

	readonly compose = (event: CompositionEvent): void => {
		if (!nativeComposerInputContains(this.options.input(), event.target)) return;
		this.composing = event.type === 'compositionstart';
		if (this.composing) {
			this.#input = this.options.input();
			this.#document = this.options.document();
			this.#chatId = this.options.chatId();
		}
	};

	sync(): void {
		const input = this.options.input();
		const doc = this.options.document();
		const chatId = this.options.chatId();
		if (
			!this.composing ||
			this.#input !== input ||
			this.#document !== doc ||
			this.#chatId !== chatId
		) {
			this.composing = false;
		}
		this.focused = nativeComposerInputContains(input, document.activeElement);
	}

	steerAllowed(): boolean {
		return nativeSteerOrSubmitAllowed({
			presented: this.options.presented(),
			focused:
				this.focused && nativeComposerInputContains(this.options.input(), document.activeElement),
			composing: this.composing,
			readOnly: this.options.readOnly(),
			completionMenuOpen: this.options.completionMenuOpen(),
			steerWithCtrlEnter: this.options.steerWithCtrlEnter(),
		});
	}

	syncShortcut(): void {
		setNativeSteerShortcutActive(this.steerAllowed());
	}

	consumePair(source: 'native' | 'dom'): boolean {
		if (!hasNativeKeyboardHost()) return false;
		const at = performance.now();
		const chatId = this.options.chatId();
		this.#pending = this.#pending.filter(entry => at - entry.at < 50);
		const index = this.#pending.findIndex(entry => entry.source !== source && entry.chatId === chatId);
		if (index >= 0) {
			this.#pending.splice(index, 1);
			return true;
		}
		this.#pending.push({ source, at, chatId });
		return false;
	}

	subscribe(target: Window): () => void {
		const environment = subscribeNativeKeyboardEnvironment(target, env => {
			this.hardwareKeyboardConnected = env.hardwareConnected;
		});
		const shortcut = subscribeNativeKeyboard(target, () => {
			if (this.steerAllowed()) this.options.onSteerOrSubmit();
		});
		return () => {
			environment();
			shortcut();
		};
	}

	destroy(): void {
		setNativeSteerShortcutActive(false);
	}
}
