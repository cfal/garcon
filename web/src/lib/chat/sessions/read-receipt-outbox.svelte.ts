import { on } from 'svelte/events';
import { markChatsReadBatch } from '$lib/api/chats';
import type { ChatSessionsStore } from './chat-sessions.svelte';

const DEBOUNCE_MS = 2000;
const MAX_WAIT_MS = 10000;
const RETRY_DELAYS = [2000, 4000, 8000];

export class ReadReceiptOutboxStore {
	pendingByChatId: Record<string, string> = {};
	inFlight = false;
	debounceTimer: ReturnType<typeof setTimeout> | null = null;
	retryTimer: ReturnType<typeof setTimeout> | null = null;
	firstPendingAt: number | null = null;
	retryIndex = 0;

	private sessions: ChatSessionsStore;
	private flushRequested = false;
	private flushPromise: Promise<void> | null = null;
	private destroyed = false;
	private suspended = false;
	private awaitingRefresh = new Set<string>();
	private cancelRefreshListener?: () => void;
	private removePageListeners?: () => void;

	constructor(sessions: ChatSessionsStore, page?: Window) {
		this.sessions = sessions;
		if (!page) return;
		const offHide = on(page, 'pagehide', (event) => {
			if (!event.persisted) return this.destroy();
			this.suspended = true;
			this.cancelRefreshListener?.();
			this.flushRequested = false;
			this.clearDebounce();
			this.clearRetry();
		});
		const offShow = on(page, 'pageshow', (event) => {
			if (!event.persisted || !this.suspended) return;
			this.suspended = false;
			this.refreshCarriedReceipts();
		});
		this.removePageListeners = () => {
			offHide();
			offShow();
		};
	}

	private refreshCarriedReceipts(): void {
		this.awaitingRefresh = new Set(Object.keys(this.pendingByChatId));
		this.firstPendingAt = null;
		if (this.awaitingRefresh.size === 0) return;
		this.cancelRefreshListener = this.sessions.onNextChatListRefresh(() => {
			let released = false;
			for (const id of this.awaitingRefresh) {
				if (!this.sessions.byId[id]) {
					delete this.pendingByChatId[id];
				} else if (this.pendingByChatId[id]) {
					released = true;
				}
			}
			this.awaitingRefresh.clear();
			if (!released) return;
			this.firstPendingAt ??= Date.now();
			if (this.debounceTimer === null && this.retryTimer === null) this.resetDebounce();
		});
		void this.sessions.quietRefreshChats();
	}

	async markChatsReadNow(chatIds: string[]): Promise<void> {
		if (this.destroyed || this.suspended) return;
		const batch = chatIds.flatMap((chatId) => {
			const chat = this.sessions.byId[chatId];
			if (!chat?.lastActivityAt || !chat.isUnread) return [];
			return [{ chatId, lastReadAt: chat.lastActivityAt }];
		});

		if (batch.length === 0) return;

		this.enqueueEntries(batch);
		for (const entry of batch) {
			this.sessions.patchLastReadAt(entry.chatId, entry.lastReadAt);
		}
		await this.flushNow();
	}

	enqueue(chatId: string, readAt: string): void {
		this.enqueueEntries([{ chatId, lastReadAt: readAt }]);
	}

	async flushNow(): Promise<void> {
		this.clearDebounce();
		this.clearRetry();
		await this.requestFlush();
	}

	destroy(): void {
		this.destroyed = true;
		this.removePageListeners?.();
		this.cancelRefreshListener?.();
		this.flushRequested = false;
		this.pendingByChatId = {};
		this.awaitingRefresh.clear();
		this.firstPendingAt = null;
		this.clearDebounce();
		this.clearRetry();
	}

	private resetDebounce(): void {
		this.clearDebounce();
		this.debounceTimer = setTimeout(() => {
			this.debounceTimer = null;
			void this.requestFlush();
		}, DEBOUNCE_MS);
	}

	private clearDebounce(): void {
		if (this.debounceTimer !== null) {
			clearTimeout(this.debounceTimer);
			this.debounceTimer = null;
		}
	}

	private scheduleRetry(delay: number): void {
		this.clearRetry();
		this.retryTimer = setTimeout(() => {
			this.retryTimer = null;
			void this.requestFlush();
		}, delay);
	}

	private clearRetry(): void {
		if (this.retryTimer !== null) {
			clearTimeout(this.retryTimer);
			this.retryTimer = null;
		}
	}

	private enqueueEntries(entries: Array<{ chatId: string; lastReadAt: string }>): void {
		if (this.destroyed) return;
		let didChange = false;
		for (const entry of entries) {
			const existing = this.pendingByChatId[entry.chatId];
			if (existing && existing >= entry.lastReadAt) continue;
			this.awaitingRefresh.delete(entry.chatId);
			this.pendingByChatId[entry.chatId] = entry.lastReadAt;
			didChange = true;
		}

		if (!didChange) return;

		if (this.firstPendingAt === null) {
			this.firstPendingAt = Date.now();
		}

		if (this.suspended) return;

		if (Date.now() - this.firstPendingAt >= MAX_WAIT_MS) {
			void this.flushNow();
			return;
		}

		this.resetDebounce();
	}

	private async requestFlush(): Promise<void> {
		if (this.destroyed || this.suspended) return;
		this.flushRequested = true;
		if (this.flushPromise) {
			await this.flushPromise;
			return;
		}

		this.flushPromise = this.drainFlushRequests();
		try {
			await this.flushPromise;
		} finally {
			this.flushPromise = null;
		}
	}

	private async drainFlushRequests(): Promise<void> {
		while (this.flushRequested) {
			this.flushRequested = false;
			const waitingForRetry = await this.flush();
			if (waitingForRetry) {
				return;
			}
		}
	}

	private async flush(): Promise<boolean> {
		const batch = Object.entries(this.pendingByChatId).flatMap(([chatId, lastReadAt]) => {
			const activity = this.sessions.byId[chatId]?.lastActivityAt;
			if (activity && activity > lastReadAt) {
				delete this.pendingByChatId[chatId];
				return [];
			}
			return this.awaitingRefresh.has(chatId) ? [] : [{ chatId, lastReadAt }];
		});
		if (batch.length === 0) {
			this.firstPendingAt = null;
			return false;
		}

		this.inFlight = true;

		try {
			const response = await markChatsReadBatch(batch);
			if (this.destroyed) return false;
			for (const result of response.results) {
				const pending = this.pendingByChatId[result.chatId];
				if (pending && pending <= result.lastReadAt) {
					delete this.pendingByChatId[result.chatId];
				}
				this.sessions.patchLastReadAt(result.chatId, result.lastReadAt);
			}
			this.retryIndex = 0;
			if (!Object.keys(this.pendingByChatId).some((id) => !this.awaitingRefresh.has(id))) {
				this.firstPendingAt = null;
				this.clearDebounce();
			}
			return false;
		} catch {
			if (this.destroyed || this.suspended) return false;
			const delay = RETRY_DELAYS[Math.min(this.retryIndex, RETRY_DELAYS.length - 1)];
			this.retryIndex++;
			this.scheduleRetry(delay);
			return true;
		} finally {
			this.inFlight = false;
		}
	}
}

export function createReadReceiptOutbox(sessions: ChatSessionsStore): ReadReceiptOutboxStore {
	return new ReadReceiptOutboxStore(sessions, window);
}
