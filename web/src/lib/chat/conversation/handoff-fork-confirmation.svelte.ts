export class HandoffForkConfirmationState {
	#resolve: ((confirmed: boolean) => void) | null = $state(null);
	#reason: string = $state('');

	get isOpen(): boolean {
		return this.#resolve !== null;
	}

	get reason(): string {
		return this.#reason;
	}

	ask(reason: string): Promise<boolean> {
		this.#settle(false);
		this.#reason = reason;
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
