interface ChatListAutohideOptions {
	readonly active: boolean;
}

const OPEN_POPUP_TRIGGER_SELECTOR = '[aria-haspopup][aria-expanded="true"]';

export class ChatListAutohideState {
	readonly #options: ChatListAutohideOptions;
	#active = $derived.by(() => this.#options.active);
	// Resets whenever autohide activates or deactivates, so a reveal never outlives its session.
	#revealed = $derived.by(() => {
		void this.#active;
		return false;
	});

	constructor(options: ChatListAutohideOptions) {
		this.#options = options;
	}

	get active(): boolean {
		return this.#active;
	}

	get revealed(): boolean {
		return this.active && this.#revealed;
	}

	get collapsed(): boolean {
		return this.active && !this.#revealed;
	}

	reveal(): void {
		if (this.active) this.#revealed = true;
	}

	collapse(): void {
		this.#revealed = false;
	}

	collapseUnlessEngaged(container: HTMLElement | null): void {
		if (!this.active) return;
		if (container?.contains(document.activeElement)) return;
		if (container?.querySelector(OPEN_POPUP_TRIGGER_SELECTOR)) return;
		this.collapse();
	}
}
