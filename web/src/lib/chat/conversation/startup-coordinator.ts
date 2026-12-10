const DEFAULT_TIMEOUT_MS = 30_000;

export interface StartupEntry {
	chatId: string;
	source: 'local-user';
	startedAt: number;
}

export class StartupCoordinator {
	private pending: StartupEntry | null = null;

	beginLocalStartup(chatId: string): void {
		this.pending = {
			chatId,
			source: 'local-user',
			startedAt: Date.now(),
		};
	}

	matchesPendingStartup(chatId: string): boolean {
		if (!this.pending) return false;
		return this.pending.chatId === chatId && this.pending.source === 'local-user';
	}

	completeStartup(chatId: string): void {
		if (this.pending?.chatId === chatId) {
			this.pending = null;
		}
	}

	clearExpiredStartup(timeoutMs: number = DEFAULT_TIMEOUT_MS): boolean {
		if (!this.pending) return false;
		if (Date.now() - this.pending.startedAt > timeoutMs) {
			this.pending = null;
			return true;
		}
		return false;
	}

	get currentPending(): StartupEntry | null {
		return this.pending;
	}

	clear(): void {
		this.pending = null;
	}
}
