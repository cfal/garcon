import type { ChatListLoadStatus } from './chat-sessions-contract.js';
import { ApiError, isTransientRequestFailure } from '$lib/api/client.js';

export type ChatListFetchOutcome = 'accepted' | 'failed' | 'superseded' | 'abandoned';

export const CHAT_LIST_RETRY_DELAYS_MS = [1_000, 2_000, 4_000] as const;
export const COLD_START_SOCKET_WAIT_MS = 250;

export function retryableChatListError(error: unknown): boolean {
	if (error instanceof ApiError) {
		return (
			error.errorCode === 'WORKFLOW_CONFLICT' ||
			error.status === 408 ||
			error.status === 425 ||
			error.status === 429 ||
			error.status >= 500
		);
	}
	return isTransientRequestFailure(error);
}

interface ChatListFetchCoordinatorOptions {
	onLoadingIntent(): void;
	onRetire(): void;
	onClearList(): void;
	onReplaceController(): void;
	execute(showLoading: boolean, generation: number): Promise<ChatListFetchOutcome>;
}

export class ChatListFetchCoordinator {
	#reconnectRefresh: Promise<boolean> | null = null;
	#inFlight = false;
	#generation = 0;
	#needsFollowUp = false;
	#pendingShowLoading = false;
	#connectionInitialized = false;
	#connected = true;
	#hasConnected = false;
	#lastRefreshHadSocketCoverage = false;
	#owner: string | null = null;
	#ownerInitialized = false;
	#ownerActive = true;
	#controllerId: string | null = null;
	#authorityEpoch = 0;
	#coldStartTimer: ReturnType<typeof setTimeout> | null = null;
	#coldStartFallbackElapsed = false;
	#retryTimer: ReturnType<typeof setTimeout> | null = null;
	#cancelRetry: (() => void) | null = null;
	readonly #waiters = new Map<number, PromiseWithResolvers<boolean>>();

	constructor(private readonly options: ChatListFetchCoordinatorOptions) {}

	get generation(): number {
		return this.#generation;
	}

	get active(): boolean {
		return this.#inFlight || this.#needsFollowUp;
	}

	get lastRefreshHadSocketCoverage(): boolean {
		return this.#lastRefreshHadSocketCoverage;
	}

	get authorityEpoch(): number {
		return this.#authorityEpoch;
	}

	get #ownerReady(): boolean {
		return !this.#ownerInitialized || (this.#owner !== null && this.#ownerActive);
	}

	get available(): boolean {
		const connectionReady = !this.#connectionInitialized || !this.#hasConnected || this.#connected;
		return this.#ownerReady && connectionReady;
	}

	setOwner(
		owner: string | null,
		options: { active?: boolean; verifiedLogout?: boolean } = {},
	): void {
		const active = options.active ?? owner !== null;
		if (!this.#ownerInitialized) {
			this.#ownerInitialized = true;
			this.#owner = owner;
			this.#ownerActive = active;
			if (!active) this.#retire();
			if (owner === null || options.verifiedLogout) this.options.onClearList();
			return;
		}
		if (options.verifiedLogout) {
			this.#owner = null;
			this.#ownerActive = false;
			this.#retire();
			this.options.onClearList();
			return;
		}
		if (owner === this.#owner) {
			if (active === this.#ownerActive) return;
			this.#ownerActive = active;
			this.#retire();
			if (active) void this.refresh(true);
			return;
		}
		this.#owner = owner;
		this.#ownerActive = active;
		this.#retire();
		this.options.onClearList();
		if (active) void this.refresh(true);
	}

	setConnected(connected: boolean): void {
		if (!this.#connectionInitialized) {
			this.#connectionInitialized = true;
			this.#connected = connected;
			this.#hasConnected = connected;
			if (connected) {
				this.#clearColdStartTimer();
				this.#pump();
			}
			return;
		}
		if (connected === this.#connected) return;
		if (connected && !this.#hasConnected) {
			this.#connected = true;
			this.#hasConnected = true;
			this.#clearColdStartTimer();
			this.#pump();
			return;
		}
		this.#connected = connected;
		if (connected) this.#pump();
		else this.#retire();
	}

	confirmController(serverInstanceId: string): void {
		if (this.#controllerId === serverInstanceId) return;
		const replacing = this.#controllerId !== null;
		this.#controllerId = serverInstanceId;
		if (!replacing) return;
		this.#retire();
		this.options.onReplaceController();
	}

	async refreshAfterReconnect(initialConnection: boolean, status: ChatListLoadStatus): Promise<void> {
		if (this.#reconnectRefresh) {
			const pending = this.#reconnectRefresh;
			this.#reconnectRefresh = null;
			await pending;
			return;
		}
		if (
			initialConnection &&
			this.generation > 0 &&
			this.lastRefreshHadSocketCoverage &&
			(status !== 'error' || this.active)
		) return;
		await this.refresh(status !== 'ready');
	}

	refresh(showLoading: boolean): Promise<boolean> {
		if (!this.#ownerReady || (!showLoading && !this.available)) return Promise.resolve(false);
		const generation = this.#generation + 1;
		const waiter = this.#waiters.get(generation) ?? Promise.withResolvers<boolean>();
		this.#waiters.set(generation, waiter);
		if (!this.available) this.#reconnectRefresh = waiter.promise;
		if (showLoading) {
			this.#pendingShowLoading = true;
			this.options.onLoadingIntent();
		}
		this.#needsFollowUp = true;
		this.#pump();
		return waiter.promise;
	}

	abandon(): void {
		this.#needsFollowUp = false;
		this.#pendingShowLoading = false;
		this.#reconnectRefresh = null;
		this.#clearColdStartTimer();
		this.cancelRetry();
		const waiters = [...this.#waiters.values()];
		this.#waiters.clear();
		for (const waiter of waiters) waiter.resolve(false);
	}

	cancelRetry(): void {
		this.#cancelRetry?.();
	}

	waitForRetry(delay: number): Promise<boolean> {
		return new Promise((resolve) => {
			this.#cancelRetry = () => {
				if (this.#retryTimer !== null) clearTimeout(this.#retryTimer);
				this.#retryTimer = null;
				this.#cancelRetry = null;
				resolve(false);
			};
			this.#retryTimer = setTimeout(() => {
				this.#retryTimer = null;
				this.#cancelRetry = null;
				resolve(true);
			}, delay);
		});
	}

	#retire(): void {
		this.#lastRefreshHadSocketCoverage = false;
		this.#authorityEpoch += 1;
		this.abandon();
		this.options.onRetire();
	}

	get #deferColdStart(): boolean {
		return (
			this.#generation === 0 &&
			this.#connectionInitialized &&
			!this.#hasConnected &&
			!this.#connected &&
			!this.#coldStartFallbackElapsed
		);
	}

	#clearColdStartTimer(): void {
		if (this.#coldStartTimer !== null) clearTimeout(this.#coldStartTimer);
		this.#coldStartTimer = null;
	}

	#pump(): void {
		if (this.#inFlight || !this.#needsFollowUp || !this.available) return;
		if (this.#deferColdStart) {
			this.#coldStartTimer ??= setTimeout(() => {
				this.#coldStartTimer = null;
				this.#coldStartFallbackElapsed = true;
				this.#pump();
			}, COLD_START_SOCKET_WAIT_MS);
			return;
		}
		this.#inFlight = true;
		void (async () => {
			try {
				while (this.#needsFollowUp && this.available) {
					const showLoading = this.#pendingShowLoading;
					this.#pendingShowLoading = false;
					this.#needsFollowUp = false;
					const generation = ++this.#generation;
					this.#lastRefreshHadSocketCoverage = this.#connectionInitialized && this.#connected;
					const outcome = await this.options.execute(showLoading, generation);
					if (outcome === 'superseded') {
						this.#defer(generation);
						this.#needsFollowUp = true;
					} else {
						this.#settle(generation, outcome === 'accepted');
					}
				}
			} catch (error) {
				console.error('[ChatListFetchCoordinator] Refresh lifecycle failed:', error);
				this.abandon();
			} finally {
				this.#inFlight = false;
				if (this.#needsFollowUp && this.available) this.#pump();
			}
		})();
	}

	#settle(generation: number, accepted: boolean): void {
		for (const [target, waiter] of this.#waiters) {
			if (target > generation) continue;
			this.#waiters.delete(target);
			waiter.resolve(accepted);
		}
	}

	#defer(generation: number): void {
		const deferred = this.#waiters.get(generation);
		if (!deferred) return;
		this.#waiters.delete(generation);
		const next = this.#waiters.get(generation + 1);
		if (next) deferred.resolve(next.promise);
		else this.#waiters.set(generation + 1, deferred);
	}
}
