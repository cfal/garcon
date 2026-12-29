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

type Attempt =
	| { kind: 'ok' }
	| { kind: 'error'; error: unknown };

interface PanelHandoff {
	readonly acceptsHandoff: () => boolean;
	readonly wasAttached: boolean;
}

class SnapshotLoad {
	options: ChatLoadMessagesOptions;
	controller = new AbortController();
	refreshRequired = false;
	forceRequired: boolean;
	readonly promise: Promise<boolean>;
	readonly resolve: (result: boolean | PromiseLike<boolean>) => void;
	readonly reject: (reason?: unknown) => void;
	#wakeReplayWait: (() => void) | null = null;

	constructor({ force = false, ...options }: ChatSnapshotLoadOptions) {
		this.options = options;
		this.forceRequired = force;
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

	completeAttempt(): void {
		if (!this.controller.signal.aborted) this.forceRequired = false;
	}

	force({ minimumLimit, purpose }: ChatSnapshotLoadOptions): void {
		const mergedLimit = minimumLimit === undefined
			? this.options.minimumLimit
			: Math.max(this.options.minimumLimit ?? 0, minimumLimit);
		this.options = {
			...(mergedLimit !== undefined ? { minimumLimit: mergedLimit } : {}),
			purpose,
		};
		this.forceRequired = true;
		this.cancel();
	}

	requireRefresh(): void {
		this.refreshRequired = true;
		this.options = { ...this.options, purpose: undefined };
	}

	invalidate(): void {
		this.requireRefresh();
		this.controller.abort();
	}

	cancel(): void {
		this.controller.abort();
		this.#wakeReplayWait?.();
	}

	handOffTo(next: SnapshotLoad | undefined): void {
		if (next && this.refreshRequired) next.requireRefresh();
		if (next && this.forceRequired) next.forceRequired = true;
		this.resolve(next?.promise ?? false);
	}

	waitForReplay(replay: Promise<void>): Promise<void> {
		const { promise, resolve } = Promise.withResolvers<void>();
		this.#wakeReplayWait = resolve;
		return Promise.race([replay, promise]).finally(() => {
			if (this.#wakeReplayWait === resolve) this.#wakeReplayWait = null;
		});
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
			if (options.force) pending.force(options);
			else if (!this.#coversDemand(pending.options, options)) {
				const retry = () => this.load(chatId, options);
				return pending.promise.then(retry, retry);
			}
			return pending.promise;
		}
		const operation = new SnapshotLoad(options);
		this.#loads.set(chatId, operation);
		void this.#run(chatId, operation, loader).then(operation.resolve, operation.reject);
		return operation.promise;
	}

	invalidate(chatId: string): void {
		this.#loads.get(chatId)?.invalidate();
	}

	requireRefresh(chatId: string): void {
		this.#loads.get(chatId)?.requireRefresh();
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

	regroup(prepare: (optionsFor: (chatId: string) => ChatLoadMessagesOptions | undefined) => void): void {
		const taken = this.#loads;
		this.#loads = new Map();
		for (const operation of taken.values()) operation.cancel();
		try {
			prepare(chatId => taken.get(chatId)?.options);
		} finally {
			for (const [chatId, operation] of taken) operation.handOffTo(this.#loads.get(chatId));
		}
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
				if (refreshRequired) {
					recoveringContinuity = true;
					if (!operation.controller.signal.aborted) this.host.markChatStale(chatId);
					const replay = this.host.replaySettlement(chatId);
					if (replay && !operation.forceRequired) {
						await operation.waitForReplay(replay);
						if (!this.#isCurrent(chatId, operation)) return false;
						if (!this.host.isPanelActive(loader)) continue;
						if (!operation.forceRequired && this.#snapshotDemandSatisfied(chatId, operation, loader, handoffs)) {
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
			return this.#publishSnapshotHandoffs(chatId, loader, handoffs, settledByReplay ? cursor : null);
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
			operation.completeAttempt();
			return { kind: 'ok' };
		} catch (error) {
			return { kind: 'error', error };
		}
	}

	#publishSnapshotHandoffs(
		chatId: string,
		loader: ConversationPanelRegistration,
		handoffs: Map<ConversationPanelRegistration, PanelHandoff>,
		replayedCursor: ChatTranscriptAppliedCursor | null,
	): boolean {
		const currentPanels = this.host.panelsForChat(chatId);
		for (const panel of currentPanels) {
			const { transcript } = panel;
			const handoff = handoffs.get(panel);
			if (!handoff) {
				panel.installInitialSnapshot();
				continue;
			}
			const upToDate = replayedCursor
				? !needsReplayedSnapshot(transcript, replayedCursor, handoff.wasAttached)
				: panel === loader;
			if (!upToDate && !transcript.isLoadingMessages && handoff.acceptsHandoff()) {
				transcript.installCachedSnapshot(chatId);
			}
		}
		return currentPanels.length > 0;
	}

	#snapshotDemandSatisfied(
		chatId: string,
		operation: SnapshotLoad,
		loader: ConversationPanelRegistration,
		handoffs: ReadonlyMap<ConversationPanelRegistration, PanelHandoff>,
	): boolean {
		if (loader.transcript.loadStatus === 'error') return false;
		const snapshot = this.host.readSnapshotCache(chatId);
		if (!snapshot || snapshot.stale) return false;
		if (loader.transcript.loadStatus !== 'idle'
			&& loader.transcript.transcriptViewId !== snapshot.transcriptViewId) return false;
		for (const panel of this.host.panelsForChat(chatId)) {
			const handoff = handoffs.get(panel);
			if (
				panel.transcript.loadStatus === 'error'
				&& handoff?.wasAttached
				&& handoff.acceptsHandoff()
				&& needsReplayedSnapshot(panel.transcript, snapshot, handoff.wasAttached)
			) {
				return false;
			}
		}
		return snapshot.nextBeforeOrdinal === null
			|| this.host.combineMessages()
			|| snapshot.messages.length >= (operation.options.minimumLimit ?? 0);
	}

	#handoffs(chatId: string): Map<ConversationPanelRegistration, PanelHandoff> {
		return new Map(this.host.panelsForChat(chatId).map(panel => [
			panel,
			{
				acceptsHandoff: panel.transcript.snapshotHandoffGuard(),
				wasAttached: !panel.transcript.hasLaterMessages,
			},
		]));
	}

	#coversDemand(pending: ChatLoadMessagesOptions, requested: ChatSnapshotLoadOptions): boolean {
		return (this.host.combineMessages() || (pending.minimumLimit ?? 0) >= (requested.minimumLimit ?? 0))
			&& (requested.purpose === undefined || pending.purpose === requested.purpose);
	}

	#isCurrent(chatId: string, operation: SnapshotLoad): boolean {
		return this.#loads.get(chatId) === operation;
	}

	#retire(chatId: string, operation: SnapshotLoad): void {
		if (this.#loads.get(chatId) === operation) this.#loads.delete(chatId);
	}
}

function needsReplayedSnapshot(
	transcript: ConversationPanelRegistration['transcript'],
	cursor: Pick<ChatTranscriptAppliedCursor, 'transcriptViewId' | 'lastOrdinal'>,
	wasAttached: boolean,
): boolean {
	return transcript.loadStatus === 'idle'
		|| transcript.transcriptViewId !== cursor.transcriptViewId
		|| (wasAttached && transcript.loadedThroughOrdinal < cursor.lastOrdinal);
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
