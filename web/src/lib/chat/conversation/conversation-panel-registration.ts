import { ActiveTranscriptState, type ActiveTranscriptStateOptions, type ChatLoadMessagesOptions } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import type { ConversationPanelRestoreTarget } from '$lib/chat/transcript/conversation-panel-restore-target.js';
import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
import { ConversationScrollController } from '$lib/chat/transcript/conversation-scroll-controller.svelte.js';
import type { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import type { TranscriptRowNavigationResult, TranscriptRowTarget } from '$lib/chat/transcript/transcript-row-navigation.js';
import type { ChatViewSurfaceId } from '$lib/workspace/surface-types.js';
import type { ConversationLifecycleRegistry } from './conversation-lifecycle-registry.svelte.js';
import type { ConversationLifecycleState } from './conversation-lifecycle-state.svelte.js';

export type ConversationPanelSnapshotAdmission = 'deferred' | 'admitted';

export interface ConversationPanelPresentationPort {
	getScrollContainer(): HTMLDivElement | null;
	getViewport(): ConversationViewportPort | null;
	getQueueContainer(): HTMLDivElement | undefined;
	captureRestoreTarget(): ConversationPanelRestoreTarget | null;
	prepareForHide(): void;
	closeTransients(): void;
}

export interface ConversationPanelRegistration {
	readonly surfaceId: ChatViewSurfaceId;
	readonly chatId: string;
	readonly transcript: ActiveTranscriptState;
	readonly lifecycle: ConversationLifecycleState;
	readonly scroll: ConversationScrollController;
	readonly isPresentationVisible: boolean;
	attachPresentation(port: ConversationPanelPresentationPort): () => void;
	captureRestoreTarget(): ConversationPanelRestoreTarget;
	completeInitialBottomRestore(): void;
	resumePendingRestore(): void;
	navigateToTranscriptRow(
		target: TranscriptRowTarget,
		signal: AbortSignal,
		isCurrent: () => boolean,
	): Promise<TranscriptRowNavigationResult>;
	prepareForInteractionLoss(): void;
	installInitialSnapshot(): void;
	prepareForHide(): ConversationPanelRestoreTarget;
	restore(target: ConversationPanelRestoreTarget | null): Promise<void>;
	destroy(): void;
}

export class PanelRegistration implements ConversationPanelRegistration {
	#presentation: ConversationPanelPresentationPort | null = null;
	#lastTarget: ConversationPanelRestoreTarget = { kind: 'end' };
	#restoreEpoch = 0;
	#restoreReady = false;
	#applyingRestore: AbortController | null = null;
	#restoreResumeRequested = false;
	#destroyed = false;
	#visible = true;
	#snapshotAdmission: ConversationPanelSnapshotAdmission;
	#rowNavigation: AbortController | null = null;
	#lifetime = new AbortController();
	#presentationReady: (() => void) | null = null;
	#initialSnapshotHandoff: (() => boolean) | null = null;

	readonly transcript: ActiveTranscriptState;
	readonly lifecycle: ConversationLifecycleState;
	readonly scroll: ConversationScrollController;

	constructor(
		readonly surfaceId: ChatViewSurfaceId,
		readonly chatId: string,
		snapshotAdmission: ConversationPanelSnapshotAdmission,
		cache: ChatTranscriptCache,
		lifecycle: Pick<ConversationLifecycleRegistry, 'forChat'>,
		overlays: ConversationTranscriptOverlayStore,
		transcriptOptions: ActiveTranscriptStateOptions,
		private readonly snapshots: {
			load(options: ChatLoadMessagesOptions): Promise<boolean>;
			wait(signal: AbortSignal): Promise<void>;
		},
		retainedTranscript?: ActiveTranscriptState,
	) {
		this.#snapshotAdmission = snapshotAdmission;
		this.transcript = retainedTranscript ?? new ActiveTranscriptState(cache, overlays.forChat(chatId), transcriptOptions);
		if (!retainedTranscript) this.transcript.activateChat(chatId);
		this.lifecycle = lifecycle.forChat(chatId);
		this.scroll = new ConversationScrollController({
			getScrollContainer: () => this.#presentation?.getScrollContainer() ?? null,
			getViewport: () => this.#presentation?.getViewport() ?? null,
			getQueueContainer: () => this.#presentation?.getQueueContainer(),
			chatState: this.transcript,
			getChatId: () => (this.#destroyed ? null : this.chatId),
		});
	}

	get snapshotAdmission(): ConversationPanelSnapshotAdmission {
		return this.#snapshotAdmission;
	}

	get isPresentationVisible(): boolean {
		return this.#visible && !this.#destroyed;
	}

	get canRetainPresentation(): boolean {
		const cursor = this.transcript.transcriptCache.readAppliedCursor(this.chatId);
		if (this.#destroyed || this.#presentation === null || this.transcript.isLoadingMessages) return false;
		if (!cursor || cursor.stale) return false;
		return cursor.transcriptViewId === this.transcript.transcriptViewId
			&& cursor.lastOrdinal >= this.transcript.lastOrdinal;
	}

	resumePresentation(): void {
		if (this.isPresentationVisible) return;
		this.#visible = true;
		this.scroll.setViewportVisible(true);
		this.resumePendingRestore();
	}

	installInitialSnapshot(): void {
		if (!this.#destroyed && this.#initialSnapshotHandoff?.() && !this.transcript.isLoadingMessages) {
			this.transcript.installCachedSnapshot(this.chatId);
		}
	}

	updateSnapshotAdmission(snapshotAdmission: ConversationPanelSnapshotAdmission): boolean {
		const becameAdmitted =
			this.#snapshotAdmission === 'deferred' && snapshotAdmission === 'admitted';
		this.#snapshotAdmission = snapshotAdmission;
		return becameAdmitted;
	}

	attachPresentation(port: ConversationPanelPresentationPort): () => void {
		if (this.#destroyed) return () => {};
		this.#applyingRestore?.abort();
		this.#presentation = port;
		this.scroll.setViewportVisible(this.isPresentationVisible);
		this.resumePendingRestore();
		return () => {
			if (this.#presentation !== port) return;
			this.#applyingRestore?.abort();
			this.#rowNavigation?.abort();
			if (this.isPresentationVisible) this.#lastTarget = port.captureRestoreTarget() ?? this.#lastTarget;
			port.closeTransients();
			this.#presentation = null;
		};
	}

	resumePendingRestore(): void {
		if (!this.isPresentationVisible) return;
		if (this.#presentation?.getViewport()) this.#presentationReady?.();
		void this.#applyPendingRestore();
	}

	prepareForInteractionLoss(): void {
		this.#rowNavigation?.abort();
		this.#presentation?.closeTransients();
	}

	captureRestoreTarget(): ConversationPanelRestoreTarget {
		if (this.isPresentationVisible && this.#presentation) {
			this.#lastTarget = this.#presentation.captureRestoreTarget() ?? this.#lastTarget;
		}
		return this.#lastTarget;
	}

	completeInitialBottomRestore(): void {
		this.scroll.completeInitialBottomRestore(() => this.snapshots.wait(this.#lifetime.signal));
	}

	prepareForHide(): ConversationPanelRestoreTarget {
		if (!this.isPresentationVisible) return this.#lastTarget;
		this.#applyingRestore?.abort();
		this.#rowNavigation?.abort();
		const target = this.captureRestoreTarget();
		this.#presentation?.prepareForHide();
		this.#visible = false;
		this.#presentation?.closeTransients();
		this.scroll.setViewportVisible(false);
		this.scroll.cancelNativeScroll();
		this.transcript.invalidatePendingHistoryLoad();
		this.transcript.invalidatePendingWindowNavigation();
		return target;
	}

	prepareRegroup(enabled: boolean, target: ConversationPanelRestoreTarget, restart?: ChatLoadMessagesOptions): () => void {
		const restoreEpoch = this.#beginRestore(
			target.kind === 'row' && enabled
				? { ...target, kind: 'group-summary', fromRow: true }
				: target,
		);
		const intentUnchanged = this.scroll.resetForGrouping();
		const wasLoading = this.transcript.isLoadingMessages;
		this.transcript.regroup(this.chatId, enabled);
		const failedOpen = this.transcript.loadStatus === 'error' && !this.transcript.transcriptViewId;
		const needsSnapshot = restart || failedOpen || wasLoading;
		if (needsSnapshot && (!this.isPresentationVisible || this.snapshotAdmission !== 'admitted')) {
			this.transcript.transcriptCache.markStale(this.chatId);
			return () => void this.#finishRestore(restoreEpoch);
		}
		return () => {
			if (needsSnapshot) {
				void this.snapshots.load(restart ?? {}).then(loaded => {
					if (loaded && intentUnchanged()) return this.#finishRestore(restoreEpoch);
				}).catch(() => {
					if (restoreEpoch === this.#restoreEpoch) this.transcript.transcriptCache.markStale(this.chatId);
				});
			} else if (target.kind === 'end' && this.isPresentationVisible) {
				this.scroll.scrollToBottom();
				void this.scroll.fillUnderfilledViewport();
			} else {
				void this.#finishRestore(restoreEpoch);
			}
		};
	}

	async restore(target: ConversationPanelRestoreTarget | null): Promise<void> {
		if (this.#destroyed) return;
		const restoreEpoch = this.#beginRestore(target);
		const restored = this.transcript.activateChat(this.chatId);
		this.#initialSnapshotHandoff ??= this.transcript.snapshotHandoffGuard();
		if (!restored || restored.stale) {
			const loadOptions = { minimumLimit: restored?.count ?? 0 };
			await this.snapshots.load(loadOptions);
		}
		await this.#finishRestore(restoreEpoch);
	}

	async restoreRetained(target: ConversationPanelRestoreTarget): Promise<void> {
		if (this.#destroyed) return;
		const restoreEpoch = this.#beginRestore(target);
		this.#initialSnapshotHandoff ??= this.transcript.snapshotHandoffGuard();
		await this.#finishRestore(restoreEpoch);
	}

	#beginRestore(target: ConversationPanelRestoreTarget | null): number {
		this.#applyingRestore?.abort();
		this.#rowNavigation?.abort();
		const restoreEpoch = ++this.#restoreEpoch;
		this.#restoreReady = false;
		this.#lastTarget = target ?? { kind: 'end' };
		return restoreEpoch;
	}

	async #finishRestore(restoreEpoch: number): Promise<void> {
		if (this.#destroyed || restoreEpoch !== this.#restoreEpoch) return;
		this.#restoreReady = true;
		await this.#applyPendingRestore();
	}

	async navigateToTranscriptRow(
		target: TranscriptRowTarget,
		signal: AbortSignal,
		ownsNavigation: () => boolean,
	): Promise<TranscriptRowNavigationResult> {
		this.#rowNavigation?.abort();
		const operation = new AbortController();
		this.#rowNavigation = operation;
		const combined = AbortSignal.any([signal, operation.signal]);
		const current = () => !this.#destroyed && this.#rowNavigation === operation && ownsNavigation();
		++this.#restoreEpoch;
		this.#restoreReady = false;
		try {
			const result = await this.scroll.navigateToTranscriptRow(
				target,
				combined,
				async (isCurrent) => {
					await this.#waitForPresentation(combined);
					if (!isCurrent()) return 'cancelled';
					await this.snapshots.wait(combined);
					if (!isCurrent()) return 'cancelled';
					return this.transcript.navigateToRow(target, combined, isCurrent);
				},
				current,
			);
			if (combined.aborted || !current()) return 'cancelled';
			await this.snapshots.wait(combined);
			if (combined.aborted || !current()) return 'cancelled';
			if (
				this.transcript.transcriptViewId &&
				this.transcript.transcriptViewId !== target.transcriptViewId
			)
				return 'view-changed';
			return result;
		} catch (error) {
			if (combined.aborted || !current()) return 'cancelled';
			throw error;
		} finally {
			if (this.#rowNavigation === operation) this.#rowNavigation = null;
		}
	}

	#waitForPresentation(signal: AbortSignal): Promise<void> {
		signal.throwIfAborted();
		if (this.isPresentationVisible && this.#presentation?.getViewport()) return Promise.resolve();
		return new Promise((resolve, reject) => {
			const finish = () => {
				if (this.#presentationReady === finish) this.#presentationReady = null;
				signal.removeEventListener('abort', finish);
				if (signal.aborted) reject(signal.reason);
				else resolve();
			};
			this.#presentationReady = finish;
			signal.addEventListener('abort', finish, { once: true });
		});
	}

	async #applyPendingRestore(): Promise<void> {
		const restoreEpoch = this.#restoreEpoch;
		if (!this.isPresentationVisible || !this.#restoreReady) return;
		if (this.#applyingRestore) {
			this.#restoreResumeRequested = true;
			return;
		}
		if (this.#lastTarget.kind === 'end') {
			this.#prepareInitialBottomRestore();
			return;
		}
		if (this.#lastTarget.transcriptViewId !== this.transcript.transcriptViewId) {
			this.#lastTarget = { kind: 'end' };
			this.#prepareInitialBottomRestore();
			return;
		}
		if (!this.#presentation) return;
		const attempt = new AbortController();
		this.#applyingRestore = attempt;
		this.scroll.setPinnedToBottom(false);
		try {
			const target = this.#lastTarget;
			const row = {
				chatId: this.chatId,
				transcriptViewId: target.transcriptViewId,
				rowId: `${target.transcriptViewId}:${target.ordinal}`,
			};
			const { viewportOffset } = target;
			const result = await this.scroll.jumpToMessageRow(
				row,
				target.kind === 'group-summary'
					? { viewportOffset, presentation: target.fromRow ? 'regrouped-row' : target.kind }
					: { viewportOffset },
				attempt.signal,
			);
			if (
				!attempt.signal.aborted &&
				result !== 'unavailable' &&
				restoreEpoch === this.#restoreEpoch
			) {
				this.#restoreReady = false;
			}
		} finally {
			this.#applyingRestore = null;
			if (this.#restoreResumeRequested) {
				this.#restoreResumeRequested = false;
				void this.#applyPendingRestore();
			}
		}
	}

	#prepareInitialBottomRestore(): void {
		this.#restoreReady = false;
		this.scroll.setPinnedToBottom(true);
		this.scroll.prepareInitialBottomRestore(this.chatId);
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.prepareForHide();
		this.#destroyed = true;
		this.scroll.destroy();
		this.#lifetime.abort();
		this.#presentation = null;
		this.transcript.clearMessages();
	}

	detachTranscript(): ActiveTranscriptState | null {
		if (this.#destroyed) return null;
		this.prepareForHide();
		if (!this.transcript.suspendForParking()) return null;
		this.#destroyed = true;
		this.scroll.destroy();
		this.#lifetime.abort();
		this.#presentation = null;
		return this.transcript;
	}
}
