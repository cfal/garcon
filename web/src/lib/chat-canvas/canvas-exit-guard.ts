import type { CanvasSession } from './canvas-session.svelte.js';
import type { CanvasRecoveryPort } from './canvas-recovery.js';
import { attachExitGuard } from '$lib/utils/exit-guard';

export class CanvasExitGuard {
	#release: (() => void) | null = null;

	constructor(
		private readonly recovery: CanvasRecoveryPort,
		private readonly session: () => CanvasSession | null,
	) {}

	activate(): void {
		this.#release ??= attachExitGuard(
			() => this.#hasUnsavedWork(),
			() => this.session()?.preserveForExit(),
		);
	}

	dispose(): void {
		this.#release?.();
		this.#release = null;
	}

	#hasUnsavedWork(): boolean {
		const current = this.session();
		if (current?.dirty || current?.conflict) return true;
		try {
			return this.recovery.list().length > 0;
		} catch {
			return true;
		}
	}
}
