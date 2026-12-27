export const RETRY_DEBOUNCE_MS = 2_000;

export class RetryButtonState {
	#coolingDown = $state(false);
	#lastResetKey: unknown = undefined;
	#timer: ReturnType<typeof setTimeout> | null = null;

	get coolingDown(): boolean {
		return this.#coolingDown;
	}

	sync(retrying: boolean, resetKey?: unknown): void {
		const keyChanged = resetKey !== this.#lastResetKey;
		this.#lastResetKey = resetKey;
		if (!retrying || keyChanged) this.reset();
	}

	trigger(onRetry: () => void): void {
		if (this.#coolingDown) return;
		this.#coolingDown = true;
		this.#timer = setTimeout(() => this.reset(), RETRY_DEBOUNCE_MS);
		onRetry();
	}

	reset(): void {
		if (this.#timer !== null) {
			clearTimeout(this.#timer);
			this.#timer = null;
		}
		this.#coolingDown = false;
	}

	destroy(): void {
		this.reset();
	}
}
