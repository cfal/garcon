import { isBrowserDataCurrent } from '$lib/utils/browser-data-lifetime';

export class CommitExitGuard {
	#release: (() => void) | null = null;

	constructor(private readonly retainedDrafts: () => number) {}

	activate(): void {
		if (this.#release || typeof window === 'undefined') return;
		const beforeUnload = (event: BeforeUnloadEvent) => {
			if (!isBrowserDataCurrent() || this.retainedDrafts() <= 0) return;
			event.preventDefault();
			event.returnValue = '';
		};
		window.addEventListener('beforeunload', beforeUnload);
		this.#release = () => window.removeEventListener('beforeunload', beforeUnload);
	}

	dispose(): void {
		this.#release?.();
		this.#release = null;
	}
}
