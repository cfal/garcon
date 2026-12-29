import type {
	ChatLoadMessagesOptions,
	ChatSnapshotLoadOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type {
	ChatTranscriptAppliedCursor,
	ChatTranscriptSnapshot,
} from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import type { ConversationPanelRegistration } from './conversation-panel-registration.js';

export interface ConversationSnapshotLoadHost {
	combineMessages(): boolean;
	findLoader(chatId: string): ConversationPanelRegistration | undefined;
	isPanelActive(panel: ConversationPanelRegistration): boolean;
	panelsForChat(chatId: string): readonly ConversationPanelRegistration[];
	readSnapshot(
		loader: ConversationPanelRegistration,
		chatId: string,
		options: ChatLoadMessagesOptions,
	): Promise<void>;
	readCursor(chatId: string): ChatTranscriptAppliedCursor | null;
	readSnapshotCache(chatId: string): ChatTranscriptSnapshot | null;
	replaySettlement(chatId: string): Promise<void> | null;
	markChatStale(chatId: string): void;
}

export interface SnapshotLoadHandoff {
	readonly chatId: string;
	readonly operation: SnapshotLoad;
	readonly options: ChatLoadMessagesOptions;
	readonly refreshRequired: boolean;
	readonly forceRequired: boolean;
	readonly resolve: (result: boolean | PromiseLike<boolean>) => void;
}

type Attempt =
	| { kind: 'ok' }
	| { kind: 'error'; error: unknown };

export class SnapshotLoad {
	options: ChatLoadMessagesOptions;
	controller = new AbortController();
	refreshRequired = false;
	forceRequired: boolean;
	readonly promise: Promise<boolean>;
	readonly resolve: (result: boolean | PromiseLike<boolean>) => void;
	readonly reject: (reason?: unknown) => void;
	#wakeReplayWait: (() => void) | null = null;
	#completedDemand: ChatLoadMessagesOptions | null = null;
	#handoffTarget: SnapshotLoad | null = null;

	constructor(options: ChatSnapshotLoadOptions, forceRequired: boolean) {
		this.options = {
			...(options.minimumLimit !== undefined ? { minimumLimit: options.minimumLimit } : {}),
			...(options.purpose !== undefined ? { purpose: options.purpose } : {}),
		};
		this.forceRequired = forceRequired;
		const { promise, resolve, reject } = Promise.withResolvers<boolean>();
		this.promise = promise;
		this.resolve = resolve;
		this.reject = reject;
	}

	beginAttempt(): ChatLoadMessagesOptions {
		this.refreshRequired = false;
		this.controller = new AbortController();
		return { ...this.options, signal: this.controller.signal };
	}

	force(options: ChatSnapshotLoadOptions): void {
		this.#mergeDemand(options);
		this.forceRequired = true;
		this.#completedDemand = null;
		if (options.purpose === undefined) this.downgradeActivation();
		this.cancel();
	}

	invalidate(): void {
		this.refreshRequired = true;
		this.#completedDemand = null;
		this.downgradeActivation();
		this.controller.abort();
	}

	requireRefresh(): void {
		this.refreshRequired = true;
		this.#completedDemand = null;
	}

	requireForcedRead(): void {
		this.forceRequired = true;
	}

	downgradeActivation(): void {
		this.options = { ...this.options, purpose: undefined };
	}

	cancel(): void {
		this.controller.abort();
		this.#wakeReplayWait?.();
	}

	completeAttempt(aborted: boolean): void {
		if (aborted) return;
		this.forceRequired = false;
		this.#completedDemand = { ...this.options };
	}

	handOffTo(next: SnapshotLoad | null): void {
		this.#handoffTarget = next;
	}

	coversCompletedDemand(
		options: ChatSnapshotLoadOptions,
		combineMessages: boolean,
		snapshot: ChatTranscriptSnapshot | null,
	): boolean {
		const completed = this.#terminalOperation().#completedDemand;
		if (!completed || !snapshot || snapshot.stale) return false;
		const requestedLimit = combineMessages ? 0 : options.minimumLimit ?? 0;
		const completedLimit = combineMessages ? 0 : completed.minimumLimit ?? 0;
		return completedLimit >= requestedLimit
			&& (options.purpose === undefined || completed.purpose === options.purpose)
			&& (snapshot.nextBeforeOrdinal === null || snapshot.messages.length >= requestedLimit);
	}

	#terminalOperation(): SnapshotLoad {
		if (!this.#handoffTarget) return this;
		let current = this.#handoffTarget;
		while (current.#handoffTarget) current = current.#handoffTarget;
		return current;
	}

	effectiveMinimumLimit(combineMessages: boolean): number {
		return combineMessages ? 0 : this.options.minimumLimit ?? 0;
	}

	waitForReplay(replay: Promise<void>): Promise<void> {
		const { promise, resolve } = Promise.withResolvers<void>();
		this.#wakeReplayWait = resolve;
		return Promise.race([replay, promise]).finally(() => {
			if (this.#wakeReplayWait === resolve) this.#wakeReplayWait = null;
		});
	}

	#mergeDemand(options: ChatSnapshotLoadOptions): void {
		if ((options.minimumLimit ?? 0) > (this.options.minimumLimit ?? 0)) {
			this.options = { ...this.options, minimumLimit: options.minimumLimit };
		}
		if (options.purpose !== undefined && this.options.purpose !== options.purpose) {
			this.options = { ...this.options, purpose: options.purpose };
		}
	}
}

export class ConversationSnapshotLoadCoordinator {
	#loads = new Map<string, SnapshotLoad>();

	constructor(private readonly host: ConversationSnapshotLoadHost) {}

	load(chatId: string, options: ChatSnapshotLoadOptions = {}): Promise<boolean> {
		const loader = this.host.findLoader(chatId);
		if (!loader) return Promise.resolve(false);
		const pending = this.#loads.get(chatId);
		if (pending) {
			const demandIncreased = this.#combineMinimum(options) > pending.effectiveMinimumLimit(this.host.combineMessages())
				|| (options.purpose !== undefined && pending.options.purpose !== options.purpose);
			if (!options.force && demandIncreased) {
				return pending.promise.then(
					loaded => loaded && pending.coversCompletedDemand(
						options,
						this.host.combineMessages(),
						this.host.readSnapshotCache(chatId),
					)
						? true
						: this.load(chatId, options),
					() => this.load(chatId, options),
				);
			}
			if (options.force) pending.force(options);
			return pending.promise;
		}
		const operation = new SnapshotLoad(options, Boolean(options.force));
		this.#loads.set(chatId, operation);
		void this.#run(chatId, operation, loader).then(operation.resolve, operation.reject);
		return operation.promise;
	}

	invalidate(chatId: string): void {
		this.#loads.get(chatId)?.invalidate();
	}

	requireRefresh(chatId: string): void {
		const pending = this.#loads.get(chatId);
		pending?.requireRefresh();
		pending?.downgradeActivation();
	}

	cancel(chatId: string): void {
		const pending = this.#loads.get(chatId);
		pending?.cancel();
		if (pending) this.#loads.delete(chatId);
	}

	cancelAll(): void {
		for (const pending of this.#loads.values()) pending.cancel();
		this.#loads.clear();
	}

	pendingPromise(chatId: string): Promise<boolean> | undefined {
		return this.#loads.get(chatId)?.promise;
	}

	linkHandoff(handoff: SnapshotLoadHandoff): void {
		handoff.operation.handOffTo(this.#loads.get(handoff.chatId) ?? null);
	}

	takeAll(): SnapshotLoadHandoff[] {
		const handoffs = [...this.#loads].map(([chatId, operation]) => {
			operation.cancel();
			return {
				chatId,
				operation,
				options: { ...operation.options },
				refreshRequired: operation.refreshRequired,
				forceRequired: operation.forceRequired,
				resolve: operation.resolve,
			};
		});
		this.#loads.clear();
		return handoffs;
	}

	requireRegroupedRefresh(chatId: string, refreshRequired: boolean, forceRequired: boolean): void {
		const pending = this.#loads.get(chatId);
		if (!pending) return;
		if (refreshRequired) {
			pending.requireRefresh();
			pending.downgradeActivation();
		}
		if (forceRequired) pending.requireForcedRead();
	}

	async #run(
		chatId: string,
		operation: SnapshotLoad,
		initialLoader: ConversationPanelRegistration,
	): Promise<boolean> {
		let loader = initialLoader;
		let handoffs = this.#handoffs(chatId);
		let retriedAfterRemoval = false;
		let recoveringContinuity = false;
		let settledByReplay = false;
		const incomplete = (): false => {
			if (recoveringContinuity && this.#isCurrent(chatId, operation)) {
				throw new Error('Transcript snapshot recovery did not establish continuity');
			}
			return false;
		};
		try {
			for (;;) {
				if (!this.host.isPanelActive(loader)) {
					if (retriedAfterRemoval) return incomplete();
					retriedAfterRemoval = true;
					const replacement = this.host.findLoader(chatId);
					if (!replacement) return incomplete();
					loader = replacement;
					handoffs = this.#handoffs(chatId);
				}
				const attempt = await this.#readAttempt(loader, chatId, operation);
				if (!this.#isCurrent(chatId, operation)) return false;
				const refreshRequired = operation.refreshRequired || operation.controller.signal.aborted;
				if (attempt.kind === 'error'
					&& !refreshRequired
					&& (retriedAfterRemoval || this.host.isPanelActive(loader))) {
					throw attempt.error;
				}
				const refreshRequired = operation.refreshRequired || operation.controller.signal.aborted;
				if (refreshRequired) {
					recoveringContinuity = true;
					if (!operation.controller.signal.aborted) this.host.markChatStale(chatId);
					const replay = this.host.replaySettlement(chatId);
					if (replay && !operation.forceRequired) {
						await operation.waitForReplay(replay);
						if (!this.#isCurrent(chatId, operation)) return false;
						if (!this.host.isPanelActive(loader)) continue;
						if (!operation.forceRequired && this.#snapshotDemandSatisfied(chatId, operation, loader)) {
							settledByReplay = true;
							break;
						}
					}
				}
				if (!this.host.isPanelActive(loader)) continue;
				if (!refreshRequired) break;
			}
			const cursor = this.host.readCursor(chatId);
			if (!cursor || cursor.stale) return incomplete();
			return this.#publishSnapshotHandoffs(chatId, loader, handoffs, settledByReplay);
		} finally {
			this.#retire(chatId, operation);
		}
	}

	async #readAttempt(
		loader: ConversationPanelRegistration,
		chatId: string,
		operation: SnapshotLoad,
	): Promise<Attempt> {
		const options = operation.beginAttempt();
		try {
			await this.host.readSnapshot(loader, chatId, options);
			operation.completeAttempt(options.signal?.aborted === true);
			return { kind: 'ok' };
		} catch (error) {
			return { kind: 'error', error };
		}
	}

	#publishSnapshotHandoffs(
		chatId: string,
		loader: ConversationPanelRegistration,
		handoffs: Map<ConversationPanelRegistration, () => boolean>,
		settledByReplay: boolean,
	): boolean {
		const currentPanels = this.host.panelsForChat(chatId);
		if (currentPanels.length === 0) return false;
		if (settledByReplay) {
			const cursor = this.host.readCursor(chatId);
			for (const panel of currentPanels) {
				const acceptsHandoff = handoffs.get(panel);
				if (!acceptsHandoff) {
					panel.installInitialSnapshot();
					continue;
				}
				const { transcript } = panel;
				const behindCache = cursor !== null && !transcript.isLoadingMessages && (
					transcript.transcriptViewId !== cursor.transcriptViewId
					|| (!transcript.hasLaterMessages && transcript.lastOrdinal < cursor.lastOrdinal)
				);
				if ((transcript.loadStatus === 'idle' || behindCache) && acceptsHandoff()) {
					transcript.installCachedSnapshot(chatId);
				}
			}
			return true;
		}
		for (const panel of currentPanels) {
			if (panel === loader) continue;
			const acceptsHandoff = handoffs.get(panel);
			if (!acceptsHandoff) panel.installInitialSnapshot();
			else if (!panel.transcript.isLoadingMessages && acceptsHandoff()) {
				panel.transcript.installCachedSnapshot(chatId);
			}
		}
		return true;
	}

	#snapshotDemandSatisfied(
		chatId: string,
		operation: SnapshotLoad,
		loader: ConversationPanelRegistration,
	): boolean {
		if (operation.forceRequired || loader.transcript.loadStatus === 'error') return false;
		const snapshot = this.host.readSnapshotCache(chatId);
		if (!snapshot || snapshot.stale) return false;
		if (loader.transcript.loadStatus !== 'idle'
			&& loader.transcript.transcriptViewId !== snapshot.transcriptViewId) return false;
		return snapshot.nextBeforeOrdinal === null
			|| snapshot.messages.length >= operation.effectiveMinimumLimit(this.host.combineMessages());
	}

	#handoffs(chatId: string): Map<ConversationPanelRegistration, () => boolean> {
		return new Map(this.host.panelsForChat(chatId).map(panel => [panel, panel.transcript.snapshotHandoffGuard()]));
	}

	#combineMinimum(options: ChatSnapshotLoadOptions): number {
		return this.host.combineMessages() ? 0 : options.minimumLimit ?? 0;
	}

	#isCurrent(chatId: string, operation: SnapshotLoad): boolean {
		return this.#loads.get(chatId) === operation;
	}

	#retire(chatId: string, operation: SnapshotLoad): void {
		if (this.#loads.get(chatId) === operation) this.#loads.delete(chatId);
	}
}

export function waitForSnapshot(snapshot: Promise<unknown>, signal: AbortSignal): Promise<void> {
	if (signal.aborted) return Promise.reject(signal.reason);
	return new Promise((resolve, reject) => {
		const abort = () => {
			signal.removeEventListener('abort', abort);
			reject(signal.reason);
		};
		signal.addEventListener('abort', abort, { once: true });
		void snapshot.then(
			() => {
				signal.removeEventListener('abort', abort);
				resolve();
			},
			(error: unknown) => {
				signal.removeEventListener('abort', abort);
				reject(error);
			},
		);
	});
}
