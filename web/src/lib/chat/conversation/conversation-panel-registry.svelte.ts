import { PanelRegistration, type ConversationPanelRegistration, type ConversationPanelSnapshotAdmission } from './conversation-panel-registration.js';
export type { ConversationPanelRegistration, ConversationPanelPresentationPort, ConversationPanelSnapshotAdmission } from './conversation-panel-registration.js';
import type {
	ActiveTranscriptState,
	ChatLoadMessagesOptions,
	ChatSnapshotLoadOptions,
	SharedTranscriptCommit,
	ActiveTranscriptStateOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type {
	ChatTranscriptApplyResult,
	ChatTranscriptCache,
} from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import type { ConversationPanelRestoreTarget } from '$lib/chat/transcript/conversation-panel-restore-target.js';
import {
	InactiveTranscriptWindowStore,
	type InactiveTranscriptWindow,
} from '$lib/chat/transcript/inactive-transcript-window-store.js';
import type { OptimisticUserInput, QueuedSteerReceipt } from '$lib/chat/transcript/optimistic-user-input.js';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import type { LocalNoticeSource, LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import {
	TranscriptReconnectReplayState,
	type TranscriptBufferedBatch,
	type TranscriptReplayApplyResult,
} from '$lib/chat/transcript/transcript-reconnect-replay.js';
import {
	ConversationTranscriptOverlayStore,
	type ConversationTranscriptOverlayMutation,
	type SubmittedExclusions,
} from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import type { ConversationLifecycleRegistry } from './conversation-lifecycle-registry.svelte.js';
import type { ResendCandidate, TranscriptMessage, TranscriptPage } from '$shared/chat-view';
import type { ChatViewSurfaceId, WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import type { VisibleChatPresentation } from '$lib/workspace/visible-presentations.js';
import type {
	ChatSurfaceTransfer,
	ChatSurfaceTransferPort,
} from '$lib/workspace/chat-surface-transfer.js';
import type { WorkspacePublication } from '$lib/workspace/workspace-commit.js';

export interface ConversationPanelDescriptor extends VisibleChatPresentation {
	readonly snapshotAdmission: ConversationPanelSnapshotAdmission;
}

export interface CommittedTranscriptBatch {
	readonly chatId: string;
	readonly transcriptViewId: string;
	readonly messages: TranscriptMessage[];
	readonly firstOrdinal: number;
	readonly lastOrdinal: number;
	readonly resendCandidates: ResendCandidate[];
	readonly noticeRevision: number;
}

export type ConversationPanelBatchApplyResult =
	| {
			readonly kind: 'applied';
			readonly localRecoverySurfaceIds: readonly ChatViewSurfaceId[];
	  }
	| {
			readonly kind: 'chat-recovery-required';
			readonly outcome: Exclude<ChatTranscriptApplyResult, { status: 'applied' }>;
	  };

interface StoredRestoreTarget {
	readonly chatId: string;
	readonly target: ConversationPanelRestoreTarget;
}

interface PendingSurfaceTransfer extends StoredRestoreTarget {
	readonly token: number;
	readonly sourceSurfaceId: ChatViewSurfaceId;
}

interface SnapshotLoad {
	options: ChatLoadMessagesOptions;
	readonly resolve: (result: boolean | PromiseLike<boolean>) => void;
	minimumLimit: number;
	purpose: ChatLoadMessagesOptions['purpose'];
	readonly promise: Promise<boolean>;
	controller: AbortController;
	refreshRequired: boolean;
	forceRequired: boolean;
	wakeReplayWait: (() => void) | null;
}

interface ActivePanelReconnectReplay {
	readonly token: number;
	readonly replayToken: number;
	readonly replay: TranscriptReconnectReplayState;
	readonly settled: Promise<void>;
	readonly settle: () => void;
}

function waitForSnapshot(snapshot: Promise<unknown>, signal: AbortSignal): Promise<void> {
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

export class ConversationPanelRegistry implements ChatSurfaceTransferPort {
	#combineMessages: boolean;
	#panels = new Map<ChatViewSurfaceId, PanelRegistration>();
	#inactiveWindows = new InactiveTranscriptWindowStore();
	#restoreTargets = new Map<ChatViewSurfaceId, StoredRestoreTarget>();
	#pendingSurfaceTransfers = new Map<ChatViewSurfaceId, PendingSurfaceTransfer>();
	#surfaceTransferToken = 0;
	#snapshotLoads = new Map<string, SnapshotLoad>();
	#reconnectReplayEpoch = 0;
	#reconnectReplays = new Map<string, ActivePanelReconnectReplay>();
	#mounted = $state.raw<readonly ConversationPanelDescriptor[]>([]);
	#onSnapshotResendCandidates: NonNullable<ActiveTranscriptStateOptions['onSnapshotResendCandidates']> = (chatId, candidates, frontier) => {
		this.publishSnapshotResendCandidates(chatId, candidates, frontier);
	};
	readonly observeRecoveredMessages = (chatId: string, messages: readonly TranscriptMessage[]): void => {
		const mutation = this.options.overlays.clearEchoedInputs(chatId, messages);
		if (mutation) this.#applyOverlayMutation(chatId, mutation);
	};
	#recoverTranscript = async (chatId: string, viewId: string): Promise<void> => {
		if (this.resetForViewReplacement(chatId, viewId)) {
			await this.loadChatSnapshot(chatId, { purpose: 'activation' });
			return;
		}
		for (const panel of this.panelsForChat(chatId)) {
			if (panel.transcript.transcriptViewId !== viewId) continue;
			panel.transcript.clearMessages();
			if (!this.options.cache.get(chatId) || panel.transcript.installCachedSnapshot(chatId) !== 'applied') {
				await panel.transcript.loadMessages(chatId);
			}
		}
	};

	constructor(
		private readonly options: {
			cache: ChatTranscriptCache;
			lifecycle: Pick<ConversationLifecycleRegistry, 'forChat' | 'remove'>;
			overlays: ConversationTranscriptOverlayStore;
			getComposerAnchorSurfaceId(): ChatViewSurfaceId | null;
			getSelectedChatId(): string | null;
			combineMessages?: boolean;
			loadTranscriptSnapshot?: (
				transcript: ActiveTranscriptState,
				chatId: string,
				options: ChatLoadMessagesOptions,
			) => Promise<void>;
		},
	) {
		this.#combineMessages = options.combineMessages ?? false;
	}

	setCombineMessages(enabled: boolean): void {
		if (this.#combineMessages === enabled) return;
		const regrouped = (target: ConversationPanelRestoreTarget): ConversationPanelRestoreTarget =>
			enabled && target.kind === 'row' ? { ...target, kind: 'group-summary', fromRow: true } : target;
		const targets = [...this.#panels.values()].map(panel => ({
			panel,
			target: regrouped(panel.captureRestoreTarget()),
		}));
		for (const [surfaceId, stored] of this.#restoreTargets) {
			this.#restoreTargets.set(surfaceId, { ...stored, target: regrouped(stored.target) });
		}
		for (const [surfaceId, transfer] of this.#pendingSurfaceTransfers) {
			this.#pendingSurfaceTransfers.set(surfaceId, { ...transfer, target: regrouped(transfer.target) });
		}
		const pending = this.#snapshotLoads;
		for (const read of pending.values()) {
			read.controller.abort();
			read.wakeReplayWait?.();
		}
		this.#snapshotLoads = new Map();
		this.#combineMessages = enabled;
		if (!enabled) this.#inactiveWindows.clear();
		const restores = targets.map(({ panel, target }) =>
			panel.prepareRegroup(enabled, target, pending.get(panel.chatId)?.options),
		);
		for (const restore of restores) restore();
		for (const [chatId, read] of pending) {
			const replacement = this.#snapshotLoads.get(chatId);
			if (replacement && read.refreshRequired) {
				replacement.refreshRequired = true;
				this.#clearSnapshotActivation(replacement);
			}
			read.resolve(replacement?.promise ?? false);
		}
	}

	get transcriptCache(): ChatTranscriptCache {
		return this.options.cache;
	}

	prepareForReconcile(visible: readonly ConversationPanelDescriptor[]): void {
		const desired = new Map(visible.map((item) => [item.surfaceId, item]));
		for (const [surfaceId, panel] of this.#panels) {
			const next = desired.get(surfaceId);
			if (next?.chatId === panel.chatId) continue;
			this.#restoreTargets.set(surfaceId, {
				chatId: panel.chatId,
				target: panel.prepareForHide(),
			});
		}
	}

	prepareChatSurfaceTransfer(transfer: ChatSurfaceTransfer): WorkspacePublication {
		const token = ++this.#surfaceTransferToken;
		const destinationPanel = this.#panels.get(transfer.destinationSurfaceId);
		const preserveDestination = destinationPanel?.chatId === transfer.chatId;
		const pendingSource = this.#pendingSurfaceTransfers.get(transfer.sourceSurfaceId);
		const sourceTransfer = pendingSource?.chatId === transfer.chatId ? pendingSource : null;
		const target = sourceTransfer?.target ?? this.#captureSurfaceTransferTarget(transfer);
		let previousTransfer: PendingSurfaceTransfer | undefined;

		return {
			publish: () => {
				if (preserveDestination) return;
				previousTransfer = this.#pendingSurfaceTransfers.get(transfer.destinationSurfaceId);
				this.#pendingSurfaceTransfers.set(transfer.destinationSurfaceId, {
					token,
					chatId: transfer.chatId,
					target,
					sourceSurfaceId: sourceTransfer?.sourceSurfaceId ?? transfer.sourceSurfaceId,
				});
			},
			rollback: () => {
				if (this.#pendingSurfaceTransfers.get(transfer.destinationSurfaceId)?.token !== token)
					return;
				if (previousTransfer) {
					this.#pendingSurfaceTransfers.set(transfer.destinationSurfaceId, previousTransfer);
				} else {
					this.#pendingSurfaceTransfers.delete(transfer.destinationSurfaceId);
				}
			},
		};
	}

	overlayFor(chatId: string) {
		return this.options.overlays.viewFor(chatId);
	}

	noticeRevisionFor(chatId: string): number {
		return this.options.overlays.noticeRevisionFor(chatId);
	}

	reconcile(
		visible: readonly ConversationPanelDescriptor[],
		fullscreenHidden: readonly VisibleChatPresentation[] = [],
	): void {
		const previous = new Map(this.#mounted.map(item => [item.surfaceId, item]));
		const mounted = [...visible];
		for (const item of fullscreenHidden) {
			if (item.presentation === 'mobile') continue;
			const panel = this.#panels.get(item.surfaceId);
			if (panel?.chatId !== item.chatId || !panel.canRetainPresentation) continue;
			const host = previous.get(item.surfaceId);
			if (host?.presentation !== item.presentation || host.windowId !== item.windowId) continue;
			panel.prepareForHide();
			mounted.push(host);
		}
		this.options.cache.setMountedChatIds(mounted.map((item) => item.chatId));
		const desired = new Map(mounted.map((item) => [item.surfaceId, item]));
		const retainInactive = this.#combineMessages;
		const retainedForIncoming = new Map<ChatViewSurfaceId, InactiveTranscriptWindow | null>();
		if (retainInactive) {
			for (const item of visible) {
				if (this.#panels.get(item.surfaceId)?.chatId === item.chatId) continue;
				retainedForIncoming.set(item.surfaceId, this.#reserveIncomingWindow(item, desired));
			}
		}
		this.#retireUnplacedPanels(desired, retainInactive, previous);
		const admittedChatIds = this.#restoreVisiblePanels(visible, retainedForIncoming);
		this.#mounted = mounted;
		for (const chatId of admittedChatIds) {
			void this.loadChatSnapshot(chatId).catch(() => {
				this.options.cache.markStale(chatId);
			});
		}
	}

	#retireUnplacedPanels(
		desired: ReadonlyMap<ChatViewSurfaceId, ConversationPanelDescriptor>,
		retainInactive: boolean,
		previous: ReadonlyMap<ChatViewSurfaceId, ConversationPanelDescriptor>,
	): void {
		for (const [surfaceId, panel] of this.#panels) {
			const next = desired.get(surfaceId);
			if (next?.chatId === panel.chatId) {
				if (panel.isPresentationVisible) continue;
				const sameHost = next.presentation === previous.get(surfaceId)?.presentation;
				if (sameHost && panel.canRetainPresentation) continue;
			}
			const prepared = this.#restoreTargets.get(surfaceId);
			if (prepared?.chatId !== panel.chatId) {
				this.#restoreTargets.set(surfaceId, {
					chatId: panel.chatId,
					target: panel.prepareForHide(),
				});
			}
			const transcript = retainInactive && next?.chatId !== panel.chatId ? panel.detachTranscript() : null;
			if (transcript) {
				this.#inactiveWindows.park({
					surfaceId,
					chatId: panel.chatId,
					transcript,
					target: this.#restoreTargets.get(surfaceId)?.target ?? { kind: 'end' },
				});
			} else {
				panel.destroy();
			}
			this.#panels.delete(surfaceId);
		}
	}

	#restoreVisiblePanels(
		visible: readonly ConversationPanelDescriptor[],
		retainedForIncoming: ReadonlyMap<ChatViewSurfaceId, InactiveTranscriptWindow | null>,
	): Set<string> {
		const admittedChatIds = new Set<string>();
		for (const item of visible) {
			const existing = this.#panels.get(item.surfaceId);
			if (existing) {
				existing.resumePresentation();
				this.#restoreTargets.delete(item.surfaceId);
				if (existing.updateSnapshotAdmission(item.snapshotAdmission)) {
					admittedChatIds.add(item.chatId);
				}
				this.#pendingSurfaceTransfers.delete(item.surfaceId);
				continue;
			}
			const transfer = this.#pendingSurfaceTransfers.get(item.surfaceId);
			const retained = retainedForIncoming.get(item.surfaceId) ?? null;
			const panel = new PanelRegistration(
				item.surfaceId,
				item.chatId,
				item.snapshotAdmission,
				this.options.cache,
				this.options.lifecycle,
				this.options.overlays,
				{
					onSnapshotResendCandidates: this.#onSnapshotResendCandidates,
					onRecoveredMessages: this.observeRecoveredMessages,
					combineMessages: this.#combineMessages,
					recoverTranscript: this.#recoverTranscript,
				},
				{
					load: (options) => this.loadChatSnapshot(item.chatId, options),
					wait: (signal) => this.#waitForChatSnapshot(item.chatId, signal),
				},
				retained?.transcript,
			);
			this.#panels.set(item.surfaceId, panel);
			const stored = this.#restoreTargets.get(item.surfaceId);
			let target: ConversationPanelRestoreTarget | null = null;
			if (transfer?.chatId === item.chatId) {
				target = transfer.target;
			} else if (stored?.chatId === item.chatId) {
				target = stored.target;
			} else if (retained) {
				target = retained.target;
			}
			this.#pendingSurfaceTransfers.delete(item.surfaceId);
			this.#restoreTargets.delete(item.surfaceId);
			void (retained ? panel.restoreRetained(target ?? retained.target) : panel.restore(target)).catch(() => {
				if (this.#panels.get(item.surfaceId) === panel) this.markChatStale(item.chatId);
			});
		}
		return admittedChatIds;
	}

	pruneRemovedSurfaces(existingSurfaceIds: ReadonlySet<ChatViewSurfaceId>): void {
		this.#inactiveWindows.pruneSurfaces(existingSurfaceIds);
		for (const surfaceId of this.#restoreTargets.keys()) {
			if (!existingSurfaceIds.has(surfaceId)) this.#restoreTargets.delete(surfaceId);
		}
		for (const surfaceId of this.#pendingSurfaceTransfers.keys()) {
			if (!existingSurfaceIds.has(surfaceId)) this.#pendingSurfaceTransfers.delete(surfaceId);
		}
	}

	panel(surfaceId: ChatViewSurfaceId): ConversationPanelRegistration | null {
		void this.#mounted;
		return this.#panels.get(surfaceId) ?? null;
	}

	retainedWindowId(surfaceId: ChatViewSurfaceId): WorkspaceWindowId | null {
		const panel = this.panel(surfaceId);
		if (!panel || panel.isPresentationVisible) return null;
		return this.#mounted.find(item => item.surfaceId === surfaceId)?.windowId ?? null;
	}

	get composerPanel(): ConversationPanelRegistration | null {
		const surfaceId = this.options.getComposerAnchorSurfaceId();
		const selectedChatId = this.options.getSelectedChatId();
		if (!surfaceId || !selectedChatId) return null;
		const panel = this.panel(surfaceId);
		return panel?.chatId === selectedChatId && panel.isPresentationVisible ? panel : null;
	}

	isComposerTarget(surfaceId: ChatViewSurfaceId, chatId: string): boolean {
		return (
			this.options.getComposerAnchorSurfaceId() === surfaceId &&
			this.options.getSelectedChatId() === chatId
		);
	}

	panelsForChat(chatId: string): readonly ConversationPanelRegistration[] {
		void this.#mounted;
		return [...this.#panels.values()].filter((panel) => panel.chatId === chatId);
	}

	loadChatSnapshot(chatId: string, options: ChatSnapshotLoadOptions = {}): Promise<boolean> {
		if (!this.#findAdmittedPanel(chatId)) return Promise.resolve(false);
		const minimumLimit = this.#combineMessages ? 0 : options.minimumLimit ?? 0;
		const loads = this.#snapshotLoads;
		const pending = loads.get(chatId);
		if (pending) {
			const demandIncreased = minimumLimit > pending.minimumLimit
				|| (options.purpose !== undefined && pending.purpose !== options.purpose);
			if (!options.force && demandIncreased) {
				return pending.promise.then(
					() => this.loadChatSnapshot(chatId, options),
					() => this.loadChatSnapshot(chatId, options),
				);
			}
			if (options.force) {
				this.#mergeSnapshotDemand(pending, options, minimumLimit);
				pending.refreshRequired = true;
				pending.forceRequired = true;
				if (options.purpose === undefined) this.#clearSnapshotActivation(pending);
				pending.controller.abort();
				pending.wakeReplayWait?.();
			}
			return pending.promise;
		}
		const { promise, resolve, reject } = Promise.withResolvers<boolean>();
		const operation: SnapshotLoad = {
			options: {
				...(options.minimumLimit !== undefined ? { minimumLimit: options.minimumLimit } : {}),
				...(options.purpose !== undefined ? { purpose: options.purpose } : {}),
			},
			minimumLimit,
			purpose: options.purpose,
			refreshRequired: false,
			forceRequired: Boolean(options.force),
			controller: new AbortController(),
			wakeReplayWait: null,
			promise,
			resolve,
		};
		loads.set(chatId, operation);
		const isCurrent = () => this.#snapshotLoads.get(chatId) === operation;
		void this.#performChatSnapshotLoad(chatId, operation, isCurrent).finally(() => {
			if (loads.get(chatId) === operation) loads.delete(chatId);
		}).then(resolve, reject);
		return operation.promise;
	}

	#mergeSnapshotDemand(
		pending: SnapshotLoad,
		options: ChatSnapshotLoadOptions,
		minimumLimit: number,
	): void {
		if (minimumLimit > pending.minimumLimit) {
			pending.minimumLimit = minimumLimit;
			pending.options = { ...pending.options, minimumLimit };
		}
		if (options.purpose !== undefined && pending.purpose !== options.purpose) {
			pending.purpose = options.purpose;
			pending.options = { ...pending.options, purpose: options.purpose };
		}
	}

	#clearSnapshotActivation(pending: SnapshotLoad): void {
		pending.purpose = undefined;
		pending.options = { ...pending.options, purpose: undefined };
	}

	invalidateChatSnapshot(chatId: string): void {
		this.options.cache.invalidateSnapshotReads(chatId);
		const pending = this.#snapshotLoads.get(chatId);
		if (!pending) return;
		pending.refreshRequired = true;
		this.#clearSnapshotActivation(pending);
		pending.controller.abort();
	}

	async #waitForChatSnapshot(chatId: string, signal: AbortSignal): Promise<void> {
		signal.throwIfAborted();
		let pending = this.#snapshotLoads.get(chatId);
		while (pending) {
			await waitForSnapshot(pending.promise, signal);
			signal.throwIfAborted();
			pending = this.#snapshotLoads.get(chatId);
		}
	}

	async #readSnapshotAttempt(
		loader: PanelRegistration,
		chatId: string,
		operation: SnapshotLoad,
		isCurrent: () => boolean,
		retryAfterLoaderRemoval: boolean,
	): Promise<boolean> {
		const controller = new AbortController();
		operation.controller = controller;
		const readOptions: ChatLoadMessagesOptions = {
			...operation.options,
			signal: controller.signal,
		};
		try {
			if (this.options.loadTranscriptSnapshot) {
				await this.options.loadTranscriptSnapshot(loader.transcript, chatId, readOptions);
			} else {
				await loader.transcript.loadMessages(chatId, readOptions);
			}
			if (!controller.signal.aborted) operation.forceRequired = false;
		} catch (error) {
			if (!isCurrent()) return false;
			const canRetryRemovedLoader = retryAfterLoaderRemoval
				&& this.#panels.get(loader.surfaceId) !== loader;
			if (!operation.refreshRequired && !canRetryRemovedLoader) throw error;
		}
		return isCurrent();
	}

	async #performChatSnapshotLoad(
		chatId: string,
		operation: SnapshotLoad,
		isCurrent: () => boolean,
		retryAfterLoaderRemoval = true,
		recoveringContinuity = false,
	): Promise<boolean> {
		const incomplete = (): false => {
			if (recoveringContinuity && isCurrent()) throw new Error('Transcript snapshot recovery did not establish continuity');
			return false;
		};
		const loader = this.#findAdmittedPanel(chatId);
		if (!loader) return incomplete();
		const handoffs = new Map(this.panelsForChat(chatId).map(panel => [panel, panel.transcript.snapshotHandoffGuard()]));
		let settledByReplay = false;
		for (;;) {
			operation.refreshRequired = false;
			if (!await this.#readSnapshotAttempt(
				loader,
				chatId,
				operation,
				isCurrent,
				retryAfterLoaderRemoval,
			)) return false;
			const refreshRequired = operation.refreshRequired;
			if (refreshRequired) {
				recoveringContinuity = true;
				if (!operation.controller.signal.aborted) this.markChatStale(chatId);
				if (this.#reconnectReplays.has(chatId) && !operation.forceRequired) {
					await this.#waitForReconnectReplay(chatId, operation);
					if (!isCurrent()) return false;
					if (!operation.forceRequired && this.#snapshotDemandSatisfied(chatId, operation, loader)) {
						settledByReplay = true;
						break;
					}
				}
			}
			const loaderWasRemoved = this.#panels.get(loader.surfaceId) !== loader;
			if (loaderWasRemoved) {
				return retryAfterLoaderRemoval
					? this.#performChatSnapshotLoad(chatId, operation, isCurrent, false, recoveringContinuity)
					: incomplete();
			}
			if (!refreshRequired) break;
		}
		const cursor = this.options.cache.readAppliedCursor(chatId);
		if (!cursor || cursor.stale) return incomplete();
		const currentPanels = this.panelsForChat(chatId);
		if (currentPanels.length === 0) return false;
		if (settledByReplay) {
			for (const panel of currentPanels) {
				if (panel.transcript.loadStatus === 'idle') panel.transcript.installCachedSnapshot(chatId);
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
		loader: PanelRegistration,
	): boolean {
		if (operation.forceRequired || loader.transcript.loadStatus === 'error') return false;
		const snapshot = this.options.cache.get(chatId);
		if (!snapshot || snapshot.stale) return false;
		if (loader.transcript.loadStatus !== 'idle'
			&& loader.transcript.transcriptViewId !== snapshot.transcriptViewId) return false;
		return snapshot.nextBeforeOrdinal === null || snapshot.messages.length >= operation.minimumLimit;
	}

	#waitForReconnectReplay(chatId: string, operation: SnapshotLoad): Promise<void> {
		const replay = this.#reconnectReplays.get(chatId);
		if (!replay) return Promise.resolve();
		const { promise, resolve } = Promise.withResolvers<void>();
		operation.wakeReplayWait = resolve;
		return Promise.race([replay.settled, promise]).finally(() => {
			if (operation.wakeReplayWait === resolve) operation.wakeReplayWait = null;
		});
	}

	#findAdmittedPanel(chatId: string): PanelRegistration | undefined {
		return [...this.#panels.values()].find(
			(panel) => panel.chatId === chatId && panel.isPresentationVisible && panel.snapshotAdmission === 'admitted',
		);
	}

	visibleChatIds(): readonly string[] {
		return [...new Set(this.#mounted
			.filter(item => this.#panels.get(item.surfaceId)?.isPresentationVisible)
			.map(item => item.chatId))];
	}

	visibleErroredChatIds(): readonly string[] {
		return [...new Set(this.#mounted
			.filter(item => {
				const panel = this.#panels.get(item.surfaceId);
				return panel?.isPresentationVisible
					&& panel.snapshotAdmission === 'admitted'
					&& panel.transcript.loadStatus === 'error'
					&& panel.transcript.captureReconnectReplayError() !== null;
			})
			.map(item => item.chatId))];
	}

	hasReconnectReplay(chatId: string): boolean {
		return this.#reconnectReplays.has(chatId);
	}

	beginReconnectReplay(chatId: string, transcriptViewId: string): number {
		const previous = this.#reconnectReplays.get(chatId);
		if (previous) this.abortReconnectReplay(previous.token, chatId);

		const token = ++this.#reconnectReplayEpoch;
		const replay = new TranscriptReconnectReplayState((replayChatId, batch) =>
			this.#applyReconnectReplayBatch(replayChatId, batch),
		);
		const replayToken = replay.begin(chatId, transcriptViewId);
		const { promise: settled, resolve: settle } = Promise.withResolvers<void>();
		this.#reconnectReplays.set(chatId, { token, replayToken, replay, settled, settle });
		return token;
	}

	applyReconnectReplayPage(
		token: number,
		chatId: string,
		batch: TranscriptBufferedBatch,
	): TranscriptReplayApplyResult | 'stale' {
		const active = this.#reconnectReplays.get(chatId);
		if (!active || active.token !== token) return 'stale';
		return active.replay.applyPage(active.replayToken, chatId, batch);
	}

	finishReconnectReplay(token: number, chatId: string): TranscriptReplayApplyResult | 'stale' {
		const active = this.#reconnectReplays.get(chatId);
		if (!active || active.token !== token) return 'stale';
		const result = active.replay.finish(active.replayToken, chatId);
		if (this.#reconnectReplays.get(chatId) === active) {
			this.#reconnectReplays.delete(chatId);
			active.settle();
		}
		return result;
	}

	abortReconnectReplay(token: number, chatId: string): void {
		const active = this.#reconnectReplays.get(chatId);
		if (!active || active.token !== token) return;
		const discardedLiveCommits = active.replay.abort(active.replayToken);
		this.#reconnectReplays.delete(chatId);
		active.settle();
		if (discardedLiveCommits) {
			this.invalidateChatSnapshot(chatId);
			this.markChatStale(chatId);
		}
	}

	abortReconnectReplays(): void {
		for (const [chatId, active] of this.#reconnectReplays) {
			this.abortReconnectReplay(active.token, chatId);
		}
	}

	applyCommittedBatch(batch: CommittedTranscriptBatch): ConversationPanelBatchApplyResult {
		if (this.options.cache.readAppliedCursor(batch.chatId)?.transcriptViewId === batch.transcriptViewId) {
			this.observeRecoveredMessages(batch.chatId, batch.messages);
		}
		const replay = this.#reconnectReplays.get(batch.chatId);
		if (replay?.replay.buffer(batch.chatId, batch)) {
			return { kind: 'applied', localRecoverySurfaceIds: [] };
		}
		const outcome = this.options.cache.applyMessages(batch.chatId, batch.transcriptViewId, {
			firstOrdinal: batch.firstOrdinal,
			lastOrdinal: batch.lastOrdinal,
			messages: batch.messages,
		});
		if (outcome.status !== 'applied') {
			this.#discardHiddenPanels(batch.chatId);
			this.#inactiveWindows.removeChat(batch.chatId);
			const pending = this.#snapshotLoads.get(batch.chatId);
			if (pending) {
				pending.refreshRequired = true;
				this.#clearSnapshotActivation(pending);
			}
			return { kind: 'chat-recovery-required', outcome };
		}
		const overlayMutation = this.options.overlays.applyCommittedBatch(batch);
		const commit: SharedTranscriptCommit = { ...batch, outcome };
		const localRecoverySurfaceIds: ChatViewSurfaceId[] = [];
		for (const panel of this.#panels.values()) {
			if (panel.chatId !== batch.chatId) continue;
			const result = panel.transcript.applySharedCommit(commit);
			if (overlayMutation.feedStructureChanged) {
				panel.transcript.applySharedOverlayMutation(overlayMutation);
			}
			if (result !== 'applied') {
				if (panel.isPresentationVisible) localRecoverySurfaceIds.push(panel.surfaceId);
				else this.#discardHiddenPanels(batch.chatId);
			}
		}
		this.#inactiveWindows.applySharedCommit(commit, overlayMutation);
		return { kind: 'applied', localRecoverySurfaceIds };
	}

	hasInactiveWindow(chatId: string): boolean {
		return this.#inactiveWindows.hasChat(chatId);
	}

	appendLocalNotice(chatId: string, noticeType: LocalNoticeType, content: string, source?: LocalNoticeSource): void {
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.appendLocalNotice(chatId, noticeType, content, source),
		);
	}

	appendServerNotice(chatId: string, noticeType: LocalNoticeType, content: string): void {
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.appendServerNotice(chatId, noticeType, content),
		);
	}

	upsertOptimisticInput(chatId: string, input: OptimisticUserInput): void {
		const cursor = this.options.cache.readAppliedCursor(chatId);
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.upsertOptimisticInput(chatId, input, cursor?.lastOrdinal ?? 0),
		);
	}

	markOptimisticInputDelivered(chatId: string, clientMessageId: string): void {
		if (this.#pendingOptimisticInput(chatId, clientMessageId)?.placement === 'live-tail') {
			this.clearOptimisticInput(chatId, clientMessageId);
			return;
		}
		const mutation = this.options.overlays.markOptimisticInputDelivered(chatId, clientMessageId);
		if (!mutation) return;
		this.#applyOverlayMutation(chatId, mutation);
	}

	anchorUnconfirmedSteer(chatId: string, clientMessageId: string): void {
		const input = this.#pendingOptimisticInput(chatId, clientMessageId);
		if (input?.placement !== 'live-tail') return;
		this.upsertOptimisticInput(chatId, { ...input, placement: undefined });
	}

	#pendingOptimisticInput(chatId: string, clientMessageId: string): OptimisticUserInput | undefined {
		const input = this.overlayFor(chatId)?.optimisticInputs.find(input => input.clientMessageId === clientMessageId);
		return input?.delivery === 'pending' ? input : undefined;
	}

	clearOptimisticInput(chatId: string, clientMessageId: string): void {
		const mutation = this.options.overlays.clearOptimisticInput(chatId, clientMessageId);
		if (!mutation) return;
		this.#applyOverlayMutation(chatId, mutation);
	}

	reconcileQueuedSteers(chatId: string, control: ChatExecutionControlState | null, receipt?: QueuedSteerReceipt): void {
		const mutation = this.options.overlays.reconcileQueuedSteers(chatId, control, receipt);
		if (mutation) this.#applyOverlayMutation(chatId, mutation);
	}

	excludeResendCandidate(chatId: string, ordinal: number): void {
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.excludeResendCandidate(chatId, ordinal),
		);
	}

	clearResendExclusions(chatId: string, submitted?: SubmittedExclusions): void {
		this.#applyOverlayMutation(chatId, this.options.overlays.clearResendExclusions(chatId, submitted));
	}

	clearResendExclusionsAfterRestart(): void {
		this.options.overlays.clearResendExclusionsAfterRestart();
	}

	replaceResendCandidates(chatId: string, candidates: readonly ResendCandidate[]): void {
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.replaceResendCandidates(chatId, candidates),
		);
	}

	publishSnapshotResendCandidates(
		chatId: string,
		candidates: readonly ResendCandidate[],
		frontier: { transcriptViewId: string; lastOrdinal: number },
	): void {
		this.options.overlays.publishSnapshotResendCandidates(chatId, candidates, frontier);
	}

	clearNotices(chatId: string, throughRevision?: number): void {
		this.#applyOverlayMutation(
			chatId,
			this.options.overlays.clearNoticesThrough(chatId, throughRevision),
		);
	}

	handleViewReplacement(chatId: string): void {
		this.#discardHiddenPanels(chatId);
		const pending = this.#snapshotLoads.get(chatId);
		pending?.controller.abort();
		pending?.wakeReplayWait?.();
		this.#snapshotLoads.delete(chatId);
		for (const panel of this.panelsForChat(chatId)) panel.transcript.invalidatePendingLoads();
		this.#inactiveWindows.removeChat(chatId);
		this.options.cache.markStale(chatId);
		this.#applyOverlayMutation(chatId, this.options.overlays.resetForTranscriptReplacement(chatId));
		this.#deleteStoredSurfaceStateForChat(chatId);
	}

	resetForViewReplacement(chatId: string, previousViewId: string): boolean {
		const current = this.options.cache.readAppliedCursor(chatId)?.transcriptViewId;
		if (current && current !== previousViewId) return false;
		if (!current && this.panelsForChat(chatId).some(panel =>
			panel.transcript.transcriptViewId !== ''
			&& panel.transcript.transcriptViewId !== previousViewId)) return false;
		const replay = this.#reconnectReplays.get(chatId);
		if (replay) this.abortReconnectReplay(replay.token, chatId);
		this.handleViewReplacement(chatId);
		this.options.cache.remove(chatId);
		for (const panel of this.panelsForChat(chatId)) panel.transcript.clearMessages();
		return true;
	}

	captureNativeReload(chatId: string): (page: TranscriptPage) => void {
		const previousViewId = this.options.cache.readAppliedCursor(chatId)?.transcriptViewId
			?? this.panelsForChat(chatId)[0]?.transcript.transcriptViewId ?? '';
		return page => {
			if (this.options.cache.readAppliedCursor(chatId)?.transcriptViewId === page.transcriptViewId) return;
			if (!this.resetForViewReplacement(chatId, previousViewId)) return;
			this.options.cache.replaceFromPage(chatId, page);
			for (const panel of this.panelsForChat(chatId)) panel.transcript.installCachedSnapshot(chatId);
			this.options.cache.markValidated(chatId);
		};
	}

	removeChat(chatId: string): void {
		this.#inactiveWindows.removeChat(chatId);
		for (const [surfaceId, panel] of this.#panels) {
			if (panel.chatId !== chatId) continue;
			panel.destroy();
			this.#panels.delete(surfaceId);
		}
		this.#deleteStoredSurfaceStateForChat(chatId);
		this.options.cache.remove(chatId);
		this.#mounted = this.#mounted.filter(item => this.#panels.has(item.surfaceId));
		this.options.cache.setMountedChatIds([...this.#panels.values()].map((panel) => panel.chatId));
		this.options.overlays.remove(chatId);
		this.options.lifecycle.remove(chatId);
	}

	markChatStale(chatId: string): void {
		this.#discardHiddenPanels(chatId);
		this.#inactiveWindows.removeChat(chatId);
		this.options.cache.markStale(chatId);
	}

	discardFullscreenHiddenPanels(): void {
		this.#discardHiddenPanels();
	}

	#discardHiddenPanels(chatId?: string): void {
		let removed = false;
		for (const [surfaceId, panel] of this.#panels) {
			if (panel.isPresentationVisible || (chatId !== undefined && panel.chatId !== chatId)) continue;
			this.#restoreTargets.set(surfaceId, { chatId: panel.chatId, target: panel.captureRestoreTarget() });
			panel.destroy();
			this.#panels.delete(surfaceId);
			this.options.cache.markStale(panel.chatId);
			removed = true;
		}
		if (!removed) return;
		this.#mounted = this.#mounted.filter(item => this.#panels.has(item.surfaceId));
		this.options.cache.setMountedChatIds(this.#mounted.map(item => item.chatId));
	}

	destroy(): void {
		this.#inactiveWindows.clear();
		this.abortReconnectReplays();
		for (const panel of this.#panels.values()) panel.destroy();
		this.#panels.clear();
		this.#restoreTargets.clear();
		this.#pendingSurfaceTransfers.clear();
		for (const pending of this.#snapshotLoads.values()) {
			pending.controller.abort();
			pending.wakeReplayWait?.();
		}
		this.#snapshotLoads.clear();
		this.#mounted = [];
		this.options.cache.setMountedChatIds([]);
	}

	#applyOverlayMutation(chatId: string, mutation: ConversationTranscriptOverlayMutation): void {
		if (!mutation.feedStructureChanged) return;
		for (const panel of this.#panels.values()) {
			if (panel.chatId === chatId) panel.transcript.applySharedOverlayMutation(mutation);
		}
		this.#inactiveWindows.applyOverlayMutation(chatId, mutation);
	}

	#reserveIncomingWindow(
		item: ConversationPanelDescriptor,
		desired: ReadonlyMap<ChatViewSurfaceId, ConversationPanelDescriptor>,
	): InactiveTranscriptWindow | null {
		const transfer = this.#pendingSurfaceTransfers.get(item.surfaceId);
		if (transfer?.chatId !== item.chatId) {
			return this.#inactiveWindows.take(item.surfaceId, item.chatId);
		}

		let retained = this.#inactiveWindows.take(transfer.sourceSurfaceId, item.chatId);
		const sourcePanel = this.#panels.get(transfer.sourceSurfaceId);
		const sourceMovesAway = desired.get(transfer.sourceSurfaceId)?.chatId !== item.chatId;
		if (!retained && sourcePanel?.chatId === item.chatId && sourceMovesAway) {
			const transcript = sourcePanel.detachTranscript();
			if (transcript) {
				retained = {
					surfaceId: transfer.sourceSurfaceId,
					chatId: item.chatId,
					transcript,
					target: transfer.target,
				};
			} else {
				sourcePanel.destroy();
			}
			this.#panels.delete(transfer.sourceSurfaceId);
			this.#restoreTargets.delete(transfer.sourceSurfaceId);
		}

		this.#inactiveWindows.discard(item.surfaceId, item.chatId);
		return retained;
	}

	#captureSurfaceTransferTarget(transfer: ChatSurfaceTransfer): ConversationPanelRestoreTarget {
		const sourcePanel = this.#panels.get(transfer.sourceSurfaceId);
		if (sourcePanel?.chatId === transfer.chatId) return sourcePanel.captureRestoreTarget();

		const sourceTarget = this.#restoreTargets.get(transfer.sourceSurfaceId);
		if (sourceTarget?.chatId === transfer.chatId) return sourceTarget.target;

		return { kind: 'end' };
	}

	#deleteStoredSurfaceStateForChat(chatId: string): void {
		for (const [surfaceId, stored] of this.#restoreTargets) {
			if (stored.chatId === chatId) this.#restoreTargets.delete(surfaceId);
		}
		for (const [surfaceId, transfer] of this.#pendingSurfaceTransfers) {
			if (transfer.chatId === chatId) this.#pendingSurfaceTransfers.delete(surfaceId);
		}
	}

	#applyReconnectReplayBatch(
		chatId: string,
		batch: TranscriptBufferedBatch,
	): TranscriptReplayApplyResult {
		const result = this.applyCommittedBatch({ chatId, ...batch });
		if (result.kind === 'applied') {
			return result.localRecoverySurfaceIds.length === 0 ? 'applied' : 'gap-detected';
		}
		return result.outcome.status === 'view-changed' ? 'view-changed' : 'gap-detected';
	}
}
