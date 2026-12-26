export class DisposalStack {
	#cleanups: (() => void)[] = [];

	defer(cleanup: () => void): void {
		this.#cleanups.push(cleanup);
	}

	dispose(): void {
		const failures: unknown[] = [];
		while (this.#cleanups.length) {
			try {
				this.#cleanups.pop()?.();
			} catch (error) {
				failures.push(error);
			}
		}
		if (failures.length) throw failures[0];
	}
}
