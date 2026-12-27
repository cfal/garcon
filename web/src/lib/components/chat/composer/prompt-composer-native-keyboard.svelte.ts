import { nativeComposerInputContains } from '$lib/native/native-keyboard.js';

interface NativeComposerInteractionOptions {
	input: () => HTMLElement | undefined;
	document: () => unknown;
	chatId: () => string | null;
}

export class NativeComposerInteraction {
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
		if (
			this.composing &&
			this.#input === input &&
			this.#document === this.options.document() &&
			this.#chatId === this.options.chatId()
		) {
			this.focused = nativeComposerInputContains(input, document.activeElement);
			return;
		}
		this.composing = false;
		this.focused = nativeComposerInputContains(input, document.activeElement);
	}
}
