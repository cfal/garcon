export class HandoffForkConfirmationState {
	#resolve: ((confirmed: boolean) => void) | null = $state(null);

	get isOpen(): boolean {
		return this.#resolve !== null;
	}

	ask(): Promise<boolean> {
		this.#settle(false);
		return new Promise<boolean>((resolve) => {
			this.#resolve = resolve;
		});
	}

	confirm(): void {
		this.#settle(true);
	}

	cancel(): void {
		this.#settle(false);
	}

	#settle(confirmed: boolean): void {
		const resolve = this.#resolve;
		this.#resolve = null;
		resolve?.(confirmed);
	}
}
