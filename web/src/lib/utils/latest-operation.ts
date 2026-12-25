export class LatestOperation {
	#controller: AbortController | null = null;
	#disposed = false;

	get disposed(): boolean {
		return this.#disposed;
	}

	begin() {
		const previous = this.#controller;
		const controller = new AbortController();
		if (this.#disposed) controller.abort();
		else this.#controller = controller;
		previous?.abort();
		const { signal } = controller;
		return { signal, isCurrent: () => !signal.aborted };
	}

	cancel(): void {
		const previous = this.#controller;
		this.#controller = null;
		previous?.abort();
	}

	dispose(): void {
		this.#disposed = true;
		this.cancel();
	}
}
