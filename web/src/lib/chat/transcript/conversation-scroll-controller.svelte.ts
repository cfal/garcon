import { ConversationViewportCoverageController, USER_SCROLL_INTENT_WINDOW_MS, type PageApplicationPolicy } from './conversation-viewport-coverage-controller.svelte.js';
import { tick } from 'svelte';
import {
	jumpToLoadedTranscriptRow,
	navigateTranscriptRowViewport,
} from './transcript-row-viewport-navigation.js';
import type {
	TranscriptRowNavigationResult,
	TranscriptRowTarget,
	TranscriptRowWindowResult,
} from './transcript-row-navigation.js';
import type { ConversationScrollControllerDeps } from '$lib/chat/transcript/conversation-scroll-controller-contract.js';
import type {
	ScriptRequestLoadStatus,
	ScriptRequestTarget,
} from '$lib/chat/transcript/script-request-pages.js';
import type {
	TranscriptPageApplicationGate,
	TranscriptPageDirection,
	TranscriptPageLoadResult,
	TranscriptWindowTarget,
} from '$lib/chat/transcript/transcript-page-progress.js';
import { ConversationNativeScrollSettlement } from '$lib/chat/transcript/conversation-native-scroll-settlement.js';
import type { ConversationNativeTouchPhase } from '$lib/chat/transcript/conversation-scroll-gesture.js';
import type {
	ConversationViewportIntentCancellationResult,
	ConversationViewportPort,
	ConversationViewportPosition,
} from '$lib/chat/transcript/conversation-viewport-port.js';
import {
	inferConversationScrollDirection,
	isConversationViewportAtStart,
	isNearConversationPageBoundary,
} from '$lib/chat/transcript/conversation-scroll-position.js';
import type {
	UserMessageNavigatorSelectionResult,
	UserMessageNavigatorTarget,
} from '$lib/chat/transcript/user-message-navigator-controller.svelte.js';

const MIN_PAGE_PREFETCH_DISTANCE_PX = 100;
const EARLIER_PAGE_PREFETCH_VIEWPORTS = 2;
const LIVE_END_REPIN_THRESHOLD_PX = 50;
const FEED_START_THRESHOLD_PX = 1;

type PageRequestReason = 'scroll' | 'button';
type UserScrollIntentSource = 'native-touch' | 'native-wheel' | 'other';
type WindowNavigationResult = 'settled' | 'committed-unsettled' | 'invalidated';
interface UserScrollIntent {
	epoch: number;
	direction: TranscriptPageDirection | null;
	receivedAt: number;
}
type DeferredLiveEdgeIntent = { chatId: string; epoch: number };
type NativeScrollHandoff = DeferredLiveEdgeIntent & { direction: TranscriptPageDirection | null };

export class ConversationScrollController {
	isPinnedToBottom = $state(true);
	isScrollingToTop = $state(false);
	isScrollingToBottom = $state(false);
	#isViewportAtStart = $state(true);
	#isViewportVisible = true;
	#initialBottomRestoreChatId = $state<string | null>(null);
	#initialBottomPaintChatId = $state<string | null>(null);
	#userScrollIntent: UserScrollIntent = { epoch: 0, direction: null, receivedAt: 0 };
	#consumedIntentEpoch: Record<TranscriptPageDirection, number> = { earlier: 0, later: 0 };
	#laterBoundaryArmed = true;
	#earlierBoundaryRequestSignature: string | null = null;
	#followLiveRequiresIntentAfter = 0;
	#previousLogicalOffset: number | null = null;
	#viewportOperationEpoch = 0;
	#deferredLiveEdgeIntent: DeferredLiveEdgeIntent | null = null;
	#nativeScrollHandoff: NativeScrollHandoff | null = null;
	#nativeScrollSettlement: ConversationNativeScrollSettlement;
	#coverage: ConversationViewportCoverageController;
	#pageMutationOwner: { direction: TranscriptPageDirection; manual: boolean } | null = null;
	#unregisterScriptRequestCoordinator: (() => void) | null = null;
	#releaseWindowNavigation: (() => void) | null = null;
	#activeTargetNavigations = $state(0);
	#resumeAutoFillAfterTargets = false;
	#lastObservedFeedChatId: string | null;
	#lastObservedTranscriptViewId: string;
	#lastObservedFeedDataRevision: number;

	constructor(private deps: ConversationScrollControllerDeps) {
		this.#nativeScrollSettlement = new ConversationNativeScrollSettlement((activity) => {
			this.deps.getViewport()?.setNativeScrollActivity(activity);
			if (activity === 'idle') this.wakeCoverage();
		});
		this.#coverage = new ConversationViewportCoverageController(deps, {
			isVisible: () => this.#isViewportVisible,
			isPinnedToBottom: () => this.isPinnedToBottom,
			hasTargetNavigation: () => this.#activeTargetNavigations > 0,
			hasInitialRestore: () => this.#initialBottomRestoreChatId !== null,
			intentEpoch: () => this.#userScrollIntent.epoch,
			intentReceivedAt: () => this.#userScrollIntent.receivedAt,
			hasRecentIntent: () => this.#hasRecentUserScrollIntent(),
			hasManualPage: () => this.#pageMutationOwner?.manual ?? false,
			preserveHistoryBrowsing: () => this.#preserveHistoryBrowsing(),
			scrollToBottom: () => this.scrollToBottom(),
			canRequestPage: direction => this.#canRequestPage(direction),
			mutatePage: (direction, mutate, policy) => this.#mutatePage(direction, mutate, policy, 'coverage'),
			isCurrentViewportOperation: (chatId, epoch) => this.#isCurrentViewportOperation(chatId, epoch),
		}, this.#nativeScrollSettlement);
		this.#unregisterScriptRequestCoordinator = deps.chatState.registerScriptRequestCoordinator({
			loadScriptRequest: (target, load) => this.#loadScriptRequest(target, load),
		});
		this.#lastObservedFeedChatId = deps.getChatId();
		this.#lastObservedTranscriptViewId = deps.chatState.transcriptViewId;
		this.#lastObservedFeedDataRevision = deps.chatState.feedMutationClock.dataRevision;
		const position = deps.getViewport()?.viewportPosition() ?? null;
		this.#previousLogicalOffset = position?.logicalOffset ?? null;
		const isAtStart = isConversationViewportAtStart(position, FEED_START_THRESHOLD_PX);
		if (isAtStart !== null) this.#isViewportAtStart = isAtStart;
	}

	get #isPageMutationInProgress(): boolean {
		return this.#pageMutationOwner !== null
			&& (this.#pageMutationOwner.manual || this.deps.chatState.combineMessages);
	}

	destroy(): void {
		this.#unregisterScriptRequestCoordinator?.();
		this.#unregisterScriptRequestCoordinator = null;
		this.#coverage.destroy();
		this.cancelNativeScroll();
		this.#cancelViewportOperations();
	}

	isNearBottom(): boolean {
		return this.deps.getViewport()?.isAtEnd(LIVE_END_REPIN_THRESHOLD_PX) ?? false;
	}

	get isPreparingInitialScroll(): boolean {
		return (
			this.#initialBottomPaintChatId === this.deps.getChatId() &&
			this.deps.chatState.displayMessageCount > 0 &&
			!this.deps.chatState.isUserScrolledUp
		);
	}

	get canScrollToTop(): boolean {
		return this.isScrollingToTop || this.deps.chatState.canLoadEarlier || !this.#isViewportAtStart;
	}

	scrollToBottom(): void {
		const viewport = this.deps.getViewport();
		if (!viewport) return;
		viewport.scrollToEnd();
		this.#isViewportAtStart = false;
		this.#previousLogicalOffset =
			this.deps.getViewport()?.viewportPosition()?.logicalOffset ?? this.#previousLogicalOffset;
		this.deps.chatState.isUserScrolledUp = false;
		this.setPinnedToBottom(true);
	}

	async scrollToLatest(): Promise<void> {
		const chatId = this.deps.getChatId();
		if (!chatId) return;
		if (!this.deps.chatState.hasLaterMessages && !this.isScrollingToTop) {
			this.scrollToBottom();
			return;
		}
		const result = await this.#navigateToWindow(chatId, 'latest', () => this.setPinnedToBottom(true));
		if (result === 'invalidated') return;
		this.scrollToBottom();
	}

	async scrollToLatestAndFill(): Promise<void> {
		if (this.isScrollingToBottom) return;
		this.isScrollingToBottom = true;
		try {
			await this.scrollToLatest();
			if (this.deps.chatState.combineMessages) this.wakeCoverage();
			else await this.fillUnderfilledViewport();
		} finally {
			this.isScrollingToBottom = false;
		}
	}

	async restoreLatestWindow(chatId: string): Promise<boolean> {
		return (
			(await this.#navigateToWindow(chatId, 'latest', () => this.#preserveHistoryBrowsing())) !==
			'invalidated'
		);
	}

	setPinnedToBottom(isPinned: boolean): void {
		const wasPinned = this.isPinnedToBottom;
		this.isPinnedToBottom = isPinned;
		this.deps.chatState.isUserScrolledUp = !isPinned;
		if (!isPinned) {
			this.#deferredLiveEdgeIntent = null;
		}
		if (!wasPinned && isPinned) this.wakeCoverage();
	}

	reconcilePinnedProjection(): void {
		const chatId = this.deps.getChatId();
		const transcriptViewId = this.deps.chatState.transcriptViewId;
		const dataRevision = this.deps.chatState.feedMutationClock.dataRevision;
		const feedChanged =
			chatId !== this.#lastObservedFeedChatId ||
			transcriptViewId !== this.#lastObservedTranscriptViewId ||
			dataRevision !== this.#lastObservedFeedDataRevision;
		this.#lastObservedFeedChatId = chatId;
		this.#lastObservedTranscriptViewId = transcriptViewId;
		this.#lastObservedFeedDataRevision = dataRevision;
		this.deps.chatState.isUserScrolledUp = !this.isPinnedToBottom;
		const deferredIntent = this.#deferredLiveEdgeIntent;
		const viewport = this.deps.getViewport();
		if (
			feedChanged &&
			deferredIntent?.chatId === chatId &&
			deferredIntent.epoch === this.#userScrollIntent.epoch &&
			deferredIntent.epoch > this.#followLiveRequiresIntentAfter &&
			!this.deps.chatState.hasLaterMessages &&
			!viewport?.ownsScrollPosition() &&
			this.isNearBottom()
		) {
			this.#deferredLiveEdgeIntent = null;
			this.setPinnedToBottom(true);
			this.#expireUserScrollIntent();
			viewport?.scrollToEnd();
		}
	}

	noteNativeTouchLifecycle(phase: ConversationNativeTouchPhase): void { this.#nativeScrollSettlement.noteTouch(phase); }

	finishDirectionlessUserScrollIntent(): void {
		if (this.#userScrollIntent.direction !== null) return;
		this.#expireUserScrollIntent();
		this.#nativeScrollHandoff = null;
	}

	cancelNativeScroll(viewport = this.deps.getViewport()): void {
		this.#nativeScrollSettlement.cancel();
		viewport?.setNativeScrollActivity('idle');
	}

	noteUserScrollIntent(
		direction: TranscriptPageDirection | null = null,
		source: UserScrollIntentSource = 'other',
	): void {
		if (source === 'native-wheel') this.#nativeScrollSettlement.noteWheel();
		else if (source === 'other') this.cancelNativeScroll();
		this.#deferredLiveEdgeIntent = null;
		this.#nativeScrollHandoff = null;
		const cancellation = this.deps.getViewport()?.cancelForUserIntent(direction);
		if (this.#isPageMutationInProgress) {
			this.deps.chatState.invalidatePendingWindowNavigation();
		} else {
			this.#cancelViewportOperations();
		}
		this.#clearInitialBottomRestore();
		this.#previousLogicalOffset =
			this.deps.getViewport()?.viewportPosition()?.logicalOffset ?? this.#previousLogicalOffset;
		const intentEpoch = this.#userScrollIntent.epoch + 1;
		this.#userScrollIntent = { epoch: intentEpoch, direction, receivedAt: performance.now() };
		this.#coverage.armIntentWake();
		this.#recordNativeScrollHandoff(cancellation, intentEpoch, direction);
		if (direction) {
			const chatId = this.deps.getChatId();
			queueMicrotask(() => {
				if (
					this.#userScrollIntent.epoch !== intentEpoch ||
					this.#userScrollIntent.direction !== direction ||
					this.deps.getChatId() !== chatId
				) {
					return;
				}
				this.#handleBoundaryProximity(direction, this.#isNearPageBoundary(direction));
			});
		}
	}

	resetForGrouping(): () => boolean {
		this.#pageMutationOwner = null;
		this.#coverage.reset();
		this.prepareInitialBottomRestore(null);
		const epoch = this.#userScrollIntent.epoch;
		const operation = this.#viewportOperationEpoch;
		const pinned = this.isPinnedToBottom;
		return () => this.#userScrollIntent.epoch === epoch && this.#viewportOperationEpoch === operation && this.isPinnedToBottom === pinned;
	}

	prepareInitialBottomRestore(chatId: string | null): void {
		this.deps.getViewport()?.cancelPendingLayoutMutation();
		this.cancelNativeScroll();
		this.#cancelViewportOperations();
		this.#resetPagingContext();
		this.#initialBottomRestoreChatId = chatId;
		this.#initialBottomPaintChatId = chatId;
	}
	completeInitialBottomRestore(waitForReady: () => Promise<void> = () => Promise.resolve()): void {
		const chatId = this.deps.getChatId();
		if (!chatId || this.#initialBottomRestoreChatId !== chatId || !this.deps.chatState.displayMessageCount) return;
		this.#initialBottomPaintChatId = null;
		this.#initialBottomRestoreChatId = null;
		this.wakeCoverage();
		const intentEpoch = this.#userScrollIntent.epoch;
		queueMicrotask(async () => {
			await waitForReady().catch(() => undefined);
			if (
				this.deps.getChatId() === chatId && this.#isViewportVisible &&
				this.isPinnedToBottom && !this.deps.chatState.isUserScrolledUp &&
				this.#userScrollIntent.epoch === intentEpoch && this.deps.chatState.combineMessages
			) void this.fillUnderfilledViewport();
		});
	}

	reconcileInitialBottomRestore(autoScrollToBottom: boolean): void {
		if (this.#initialBottomRestoreChatId !== this.deps.getChatId()) return;
		if (this.#coverage.isFilling || this.#coverage.isMeasuring || this.#activeTargetNavigations > 0) return;
		if (
			!autoScrollToBottom ||
			this.deps.chatState.loadStatus === 'empty' ||
			this.deps.chatState.loadStatus === 'error' ||
			(!this.deps.chatState.isLoadingMessages && this.deps.chatState.displayMessageCount === 0)
		) {
			this.#clearInitialBottomRestore();
			return;
		}
		this.deps.getViewport()?.restoreInitialEnd();
	}

	#clearInitialBottomRestore(): void {
		const hadRestore = this.#initialBottomRestoreChatId !== null;
		this.#initialBottomRestoreChatId = null;
		this.#initialBottomPaintChatId = null;
		if (hadRestore) this.wakeCoverage();
	}

	async scrollToTop(): Promise<void> {
		const chatId = this.deps.getChatId();
		if (!chatId || this.isScrollingToTop) return;
		this.cancelNativeScroll();
		this.isScrollingToTop = true;
		try {
			const result = await this.#navigateToWindow(chatId, 'initial', () =>
				this.#preserveHistoryBrowsing(),
			);
			if (result === 'invalidated') return;
			this.noteUserScrollIntent('earlier');
			this.deps.getViewport()?.scrollToStart();
			this.#isViewportAtStart = true;
			if (this.deps.chatState.combineMessages) this.#expireUserScrollIntent();
			else await this.fillUnderfilledViewport();
		} finally {
			this.isScrollingToTop = false;
		}
	}

	handleScroll(): void {
		const node = this.deps.getScrollContainer();
		if (!node || !this.#isViewportVisible || node.clientHeight <= 0) return;
		this.#nativeScrollSettlement.noteScroll();
		const viewport = this.deps.getViewport();
		if (viewport && !viewport.isReady()) return;
		const position = viewport?.viewportPosition() ?? null;
		if (viewport?.ownsScrollPosition()) {
			const ownedDirection = inferConversationScrollDirection(
				this.#previousLogicalOffset,
				position,
			);
			if (position) this.#previousLogicalOffset = position.logicalOffset;
			this.#resumeNativeScrollHandoff(ownedDirection, viewport);
			const chatId = this.deps.getChatId();
			if (
				chatId &&
				!this.deps.chatState.hasLaterMessages &&
				this.#userScrollIntent.direction === 'later' &&
				this.#userScrollIntent.epoch > this.#followLiveRequiresIntentAfter &&
				this.#hasRecentUserScrollIntent() &&
				this.isNearBottom()
			) {
				this.#deferredLiveEdgeIntent = { chatId, epoch: this.#userScrollIntent.epoch };
			}
			return;
		}
		const inferredDirection = inferConversationScrollDirection(
			this.#previousLogicalOffset,
			position,
		);
		if (position) this.#previousLogicalOffset = position.logicalOffset;
		const resumedNativeScroll = this.#resumeNativeScrollHandoff(inferredDirection, viewport);
		if (this.#pageMutationOwner?.manual) {
			this.#applyInferredIntentDirection(inferredDirection, resumedNativeScroll);
			this.#preserveHistoryBrowsing();
			return;
		}
		this.#syncViewportStart(position);
		this.#deferredLiveEdgeIntent = null;
		this.#reconcileUserScroll(inferredDirection, position);
	}

	#reconcileUserScroll(
		inferredDirection: TranscriptPageDirection | null,
		position?: ConversationViewportPosition | null,
	): void {
		this.#applyInferredIntentDirection(inferredDirection);
		const nearBottom = this.isNearBottom();
		const hasRecentUserScrollIntent = this.#hasRecentUserScrollIntent();
		if (this.deps.chatState.hasLaterMessages) {
			this.#preserveHistoryBrowsing();
		} else if (
			hasRecentUserScrollIntent &&
			this.#userScrollIntent.epoch > this.#followLiveRequiresIntentAfter
		) {
			const hasFreshFollowIntent = nearBottom && this.#userScrollIntent.direction === 'later';
			if (hasFreshFollowIntent) {
				this.deps.chatState.isUserScrolledUp = false;
				this.setPinnedToBottom(true);
				this.#expireUserScrollIntent();
				this.deps.getViewport()?.scrollToEnd();
			} else if (!nearBottom || this.#userScrollIntent.direction === 'earlier') {
				this.#preserveHistoryBrowsing();
			}
		} else if (!nearBottom && (this.isPinnedToBottom || !this.deps.chatState.isUserScrolledUp)) {
			return;
		}

		this.#handleBoundaryProximity('earlier', this.#isNearPageBoundary('earlier', position));
		this.#handleBoundaryProximity('later', this.#isNearPageBoundary('later', position));
	}

	async requestPage(
		direction: TranscriptPageDirection,
		reason: PageRequestReason,
	): Promise<TranscriptPageLoadResult> {
		const chatId = this.deps.getChatId();
		if (this.deps.chatState.combineMessages && chatId && this.deps.chatState.isPageLoading(direction)) {
			if (reason === 'button' && this.#pageMutationOwner?.direction === direction) this.#pageMutationOwner.manual = true;
			return direction === 'earlier' ? this.deps.chatState.loadEarlierPage(chatId) : this.deps.chatState.loadLaterPage(chatId);
		}
		if (!chatId || !this.#canRequestPage(direction, reason === 'button')) return 'invalidated';
		const requestIntentEpoch = this.#userScrollIntent.epoch;
		const requestBoundarySignature =
			direction === 'earlier' ? this.#earlierBoundarySignature() : null;

		if (direction === 'later') this.#laterBoundaryArmed = false;
		if (requestBoundarySignature) {
			this.#earlierBoundaryRequestSignature = requestBoundarySignature;
		}
		this.#followLiveRequiresIntentAfter = Math.max(
			this.#followLiveRequiresIntentAfter,
			this.#userScrollIntent.epoch,
		);
		this.#preserveHistoryBrowsing();
		let result: TranscriptPageLoadResult;
		let continuedPageIntent: boolean;
		try {
			result = await this.#mutatePage(
				direction,
				async (applicationGate) => {
					if (direction === 'earlier' && this.deps.chatState.hasEarlierRowsToReveal) {
						if (applicationGate && (await applicationGate()) !== 'apply') return 'invalidated';
						if (this.deps.chatState.revealEarlierLoadedRows()) return 'loaded';
					}
					const options = { applicationGate, ...(reason === 'button' && this.deps.chatState.combineMessages ? { preempt: true } : {}) };
					return direction === 'earlier'
						? this.deps.chatState.loadEarlierPage(chatId, options)
						: this.deps.chatState.loadLaterPage(chatId, options);
				},
				reason === 'scroll' ? 'after-native-scroll' : 'immediate',
			);
		} finally {
			const latestIntentEpoch = this.#userScrollIntent.epoch;
			continuedPageIntent =
				reason === 'scroll' && this.#hasContinuedPageIntent(direction, requestIntentEpoch);
			this.#followLiveRequiresIntentAfter = Math.max(
				this.#followLiveRequiresIntentAfter,
				latestIntentEpoch,
			);
			this.#consumedIntentEpoch = {
				earlier: Math.max(
					this.#consumedIntentEpoch.earlier,
					direction === 'earlier' && continuedPageIntent ? requestIntentEpoch : latestIntentEpoch,
				),
				later: Math.max(
					this.#consumedIntentEpoch.later,
					direction === 'later' && continuedPageIntent ? requestIntentEpoch : latestIntentEpoch,
				),
			};
			if (this.deps.getChatId() === chatId) this.#syncViewportStart();
			this.wakeCoverage();
		}
		if (this.deps.getChatId() !== chatId) return 'invalidated';
		if (
			direction === 'earlier' &&
			result === 'invalidated' &&
			this.#earlierBoundaryRequestSignature === requestBoundarySignature
		) {
			this.#earlierBoundaryRequestSignature = null;
		}
		this.#syncBoundaryLatch(direction);
		if (reason === 'button') this.#preserveHistoryBrowsing();
		if (continuedPageIntent && this.#isNearPageBoundary(direction) && result === 'loaded') {
			if (direction === 'later') this.#laterBoundaryArmed = true;
			this.#handleBoundaryProximity(direction, true);
		}
		return result;
	}

	async loadEarlierPageForNavigator(chatId: string): Promise<TranscriptPageLoadResult> {
		const viewport = this.deps.getViewport();
		if (!viewport || this.deps.getChatId() !== chatId) return 'invalidated';
		if (this.deps.chatState.combineMessages && this.deps.chatState.isPageLoading('earlier')) {
			if (this.#pageMutationOwner?.direction === 'earlier') this.#pageMutationOwner.manual = true;
			return this.deps.chatState.loadEarlierPage(chatId);
		}
		const operationEpoch = this.#beginViewportOperation();
		const shouldRemainPinned = this.isPinnedToBottom || !this.deps.chatState.isUserScrolledUp;
		const intentEpoch = this.#userScrollIntent.epoch;
		const applicationGate = this.#coverage.applicationGate(chatId, operationEpoch, 'after-native-scroll');
		const owner = this.deps.chatState.combineMessages ? { direction: 'earlier' as const, manual: true } : null;
		if (owner) this.#pageMutationOwner = owner;
		try {
			const result = owner
				? await this.deps.chatState.loadEarlierPage(chatId, { applicationGate, preempt: true })
				: await this.deps.chatState.loadEarlierPage(chatId);
			if (result !== 'loaded' || !this.#isCurrentViewportOperation(chatId, operationEpoch)) {
				return result === 'loaded' ? 'invalidated' : result;
			}
			const layout = await viewport.waitForLayout({
				minimumDataRevision: this.deps.chatState.feedMutationClock.dataRevision,
			});
			if (layout !== 'settled' || !this.#isCurrentViewportOperation(chatId, operationEpoch)
				|| this.#userScrollIntent.epoch !== intentEpoch) return 'invalidated';
			if (shouldRemainPinned) {
				viewport.scrollToEnd();
				this.setPinnedToBottom(true);
			} else {
				this.#preserveHistoryBrowsing();
			}
			return 'loaded';
		} finally {
			if (this.#pageMutationOwner === owner) this.#pageMutationOwner = null;
			this.wakeCoverage();
		}
	}

	async jumpToMessageRow(
		target: UserMessageNavigatorTarget,
		options: { viewportOffset?: number; presentation?: 'group-summary' | 'regrouped-row' } = {},
		signal?: AbortSignal,
	): Promise<UserMessageNavigatorSelectionResult> {
		if (
			this.deps.getChatId() !== target.chatId ||
			this.deps.chatState.transcriptViewId !== target.transcriptViewId
		) {
			return 'unavailable';
		}
		let shouldResumeAutoFill = false;
		this.#activeTargetNavigations += 1;
		const operationEpoch = this.#beginViewportOperation();
		try {
			this.deps.chatState.invalidatePendingHistoryLoad();
			const result = await jumpToLoadedTranscriptRow(
				target,
				options,
				() => !signal?.aborted && this.#isCurrentViewportOperation(target.chatId, operationEpoch),
				{
					wasPinned: this.isPinnedToBottom,
					viewId: () => this.deps.chatState.transcriptViewId,
					viewport: this.deps.getViewport,
					preserveHistoryBrowsing: () => this.#preserveHistoryBrowsing(),
					setPinned: (pinned) => this.setPinnedToBottom(pinned),
				},
			);
			shouldResumeAutoFill = result === 'completed';
			return result;
		} finally {
			this.#finishTargetNavigation(shouldResumeAutoFill);
		}
	}

	async navigateToTranscriptRow(
		target: TranscriptRowTarget,
		signal: AbortSignal,
		loadWindow: (isCurrent: () => boolean) => Promise<TranscriptRowWindowResult>,
		ownsNavigation: () => boolean,
	): Promise<TranscriptRowNavigationResult> {
		const epoch = this.#beginViewportOperation();
		const current = () =>
			!signal.aborted && ownsNavigation() && this.#isCurrentViewportOperation(target.chatId, epoch);
		const cancel = () => {
			if (epoch !== this.#viewportOperationEpoch) return;
			this.#cancelViewportOperations();
			this.deps.getViewport()?.cancelPendingLayoutMutation();
		};
		signal.addEventListener('abort', cancel, { once: true });
		this.#activeTargetNavigations += 1;
		this.#initialBottomRestoreChatId = null;
		this.#initialBottomPaintChatId = null;
		this.#preserveHistoryBrowsing();
		try {
			return await navigateTranscriptRowViewport(target, current, loadWindow, {
				windowLoaded: () => this.#resetPagingContext(),
				viewId: () => this.deps.chatState.transcriptViewId,
				viewport: this.deps.getViewport,
			});
		} finally {
			signal.removeEventListener('abort', cancel);
			this.#finishTargetNavigation(false);
		}
	}

	async jumpToDomAnchor(anchorId: string): Promise<boolean> {
		const chatId = this.deps.getChatId();
		const viewport = this.deps.getViewport();
		if (!chatId || !viewport) return false;
		let shouldResumeAutoFill = false;
		this.#activeTargetNavigations += 1;
		try {
			const operationEpoch = this.#beginViewportOperation();
			const result = await viewport.scrollToTarget(
				{ kind: 'dom-anchor', id: anchorId },
				{ align: 'center' },
			);
			const completed = Boolean(
				result === 'completed' && this.#isCurrentViewportOperation(chatId, operationEpoch),
			);
			if (completed) this.setPinnedToBottom(viewport.isAtEnd());
			shouldResumeAutoFill = completed;
			return completed;
		} finally {
			this.#finishTargetNavigation(shouldResumeAutoFill);
		}
	}

	fillUnderfilledViewport(): Promise<void> {
		return this.#coverage.fillUnderfilledViewport();
	}

	wakeCoverage(): void {
		this.#coverage.wakeCoverage();
	}

	observeQueueResize(): (() => void) | undefined {
		return this.#coverage.observeQueueResize();
	}

	observeScrollContainerResize(): (() => void) | undefined {
		return this.#coverage.observeScrollContainerResize();
	}

	setViewportVisible(isVisible: boolean): void {
		if (isVisible === this.#isViewportVisible) return;
		this.#isViewportVisible = isVisible;
		if (!isVisible) this.cancelNativeScroll();
		if (!isVisible || this.#activeTargetNavigations === 0) this.#cancelViewportOperations();
		this.#previousLogicalOffset =
			this.deps.getViewport()?.viewportPosition()?.logicalOffset ?? null;
		if (!isVisible || this.#activeTargetNavigations > 0) return;
		void this.#restoreVisibleViewport();
	}

	scrollFeedHalfPage(direction: TranscriptPageDirection): void {
		const scrollContainer = this.deps.getScrollContainer();
		if (!scrollContainer) return;
		this.noteUserScrollIntent(direction);
		const half = scrollContainer.clientHeight / 2;
		const viewport = this.deps.getViewport();
		viewport?.scrollBy(direction === 'later' ? half : -half);
		if (viewport) this.#reconcileUserScroll(direction);
	}

	async #loadScriptRequest(
		target: ScriptRequestTarget,
		load: (applicationGate: TranscriptPageApplicationGate | undefined) => Promise<ScriptRequestLoadStatus>,
	): Promise<ScriptRequestLoadStatus> {
		const chatId = this.deps.getChatId();
		const viewport = this.deps.getViewport();
		if (!chatId || chatId !== target.chatId) return 'cancelled';
		if (this.deps.chatState.transcriptViewId !== target.transcriptViewId) return 'view-changed';
		if (!viewport || !this.#isViewportVisible || this.#activeTargetNavigations > 0) return 'cancelled';
		if (this.#pageMutationOwner) return 'cancelled';
		const operationEpoch = this.#beginViewportOperation();
		const windowRevision = this.deps.chatState.windowRevision;
		const transcriptViewId = this.deps.chatState.transcriptViewId;
		const isCurrent = () => this.#isCurrentViewportOperation(chatId, operationEpoch)
			&& this.deps.chatState.windowRevision === windowRevision
			&& this.deps.chatState.transcriptViewId === transcriptViewId;
		const owner = { direction: 'earlier' as const, manual: true };
		this.#pageMutationOwner = owner;
		const applicationGate = this.#coverage.applicationGate(
			chatId,
			operationEpoch,
			'after-native-scroll',
		);
		try {
			const result = await load(applicationGate);
			if (result !== 'loaded') return result;
			if (!isCurrent()) return 'cancelled';
			const layout = await viewport.waitForLayout({
				minimumDataRevision: this.deps.chatState.feedMutationClock.dataRevision,
			});
			if (!isCurrent()) return 'cancelled';
			return layout === 'settled' ? 'loaded' : 'unavailable';
		} finally {
			if (this.#pageMutationOwner === owner) this.#pageMutationOwner = null;
		}
	}

	async #mutatePage(
		direction: TranscriptPageDirection,
		mutate: (
			applicationGate: TranscriptPageApplicationGate | undefined,
		) => Promise<TranscriptPageLoadResult> | TranscriptPageLoadResult,
		applicationPolicy: PageApplicationPolicy = 'immediate',
		intent: 'manual' | 'coverage' = 'manual',
	): Promise<TranscriptPageLoadResult> {
		const chatId = this.deps.getChatId();
		const viewport = this.deps.getViewport();
		if (!chatId || !viewport) return 'invalidated';
		const operationEpoch = this.#beginViewportOperation();
		const userIntentEpoch = this.#userScrollIntent.epoch;
		const windowRevision = this.deps.chatState.windowRevision;
		const isCurrent = () => this.deps.chatState.windowRevision === windowRevision
			&& this.#isCurrentViewportOperation(chatId, operationEpoch);
		const owner = { direction, manual: intent === 'manual' };
		this.#pageMutationOwner = owner;
		const applicationGate = this.#coverage.applicationGate(chatId, operationEpoch, applicationPolicy,
			intent === 'coverage' ? direction : undefined);
		try {
			const result = await mutate(applicationGate);
			if (result === 'invalidated' || !isCurrent()) return 'invalidated';
			if (result !== 'loaded') return result;
			const layout = await viewport.waitForLayout({ minimumDataRevision: this.deps.chatState.feedMutationClock.dataRevision });
			if (!isCurrent()) return 'invalidated';
			return layout === 'settled' || this.#hasContinuedPageIntent(direction, userIntentEpoch) ? result : 'invalidated';
		} finally {
			if (this.#pageMutationOwner === owner) this.#pageMutationOwner = null;
		}
	}

	#syncViewportStart(position?: ConversationViewportPosition | null): void {
		const isViewportAtStart = isConversationViewportAtStart(
			position === undefined ? (this.deps.getViewport()?.viewportPosition() ?? null) : position,
			FEED_START_THRESHOLD_PX,
		);
		if (isViewportAtStart === null) return;
		if (this.#isViewportAtStart !== isViewportAtStart) {
			this.#isViewportAtStart = isViewportAtStart;
		}
	}

	#applyInferredIntentDirection(
		direction: TranscriptPageDirection | null,
		cancellationAlreadyApplied = false,
	): void {
		if (!direction || !this.#hasRecentUserScrollIntent()) return;
		if (this.#userScrollIntent.direction === null) {
			if (!cancellationAlreadyApplied) this.deps.getViewport()?.cancelForUserIntent(direction);
			this.#userScrollIntent = { ...this.#userScrollIntent, direction };
		}
		if (this.#userScrollIntent.direction === direction) {
			this.#userScrollIntent = { ...this.#userScrollIntent, receivedAt: performance.now() };
			this.#coverage.armIntentWake();
		}
	}

	#handleBoundaryProximity(direction: TranscriptPageDirection, isNearBoundary: boolean): void {
		if (!isNearBoundary) {
			if (direction === 'earlier') this.#earlierBoundaryRequestSignature = null;
			else this.#laterBoundaryArmed = true;
			return;
		}
		if (!this.#canRequestPage(direction)) return;
		if (direction === 'earlier') {
			if (this.#earlierBoundaryRequestSignature === this.#earlierBoundarySignature()) return;
		} else if (!this.#laterBoundaryArmed) {
			return;
		}
		const intent = this.#userScrollIntent;
		const hasEligibleIntent =
			intent.epoch > this.#consumedIntentEpoch[direction] &&
			intent.direction === direction &&
			this.#hasRecentUserScrollIntent();
		if (!hasEligibleIntent) {
			return;
		}
		if (direction === 'later') this.#laterBoundaryArmed = false;
		this.#consumedIntentEpoch[direction] = intent.epoch;
		void this.requestPage(direction, 'scroll');
	}

	#canRequestPage(direction: TranscriptPageDirection, explicitRequest = false): boolean {
		if (!this.#isViewportVisible) return false;
		if (this.#activeTargetNavigations > 0) return false;
		if (this.#isPageMutationInProgress) {
			const canPreempt = this.deps.chatState.combineMessages && explicitRequest
				&& this.#pageMutationOwner?.direction !== direction;
			if (!canPreempt) return false;
		}
		const status = this.deps.chatState.pageStates[direction].status;
		if (status === 'loading' || (!explicitRequest && status === 'error')) return false;
		return direction === 'earlier'
			? this.deps.chatState.canLoadEarlier
			: this.deps.chatState.hasLaterMessages;
	}

	#syncBoundaryLatch(direction: TranscriptPageDirection): void {
		if (this.#isNearPageBoundary(direction)) return;
		if (direction === 'earlier') this.#earlierBoundaryRequestSignature = null;
		else this.#laterBoundaryArmed = true;
	}

	#isNearPageBoundary(
		direction: TranscriptPageDirection,
		position?: ConversationViewportPosition | null,
	): boolean {
		const scroller = this.deps.getScrollContainer();
		if (!scroller || scroller.clientHeight <= 0) return false;
		const viewport = this.deps.getViewport();
		return isNearConversationPageBoundary({
			direction,
			position: position === undefined ? (viewport?.viewportPosition() ?? null) : position,
			viewportHeight: scroller.clientHeight,
			minimumDistance: MIN_PAGE_PREFETCH_DISTANCE_PX,
			earlierViewportCount: EARLIER_PAGE_PREFETCH_VIEWPORTS,
			isAtEnd: (distance) => viewport?.isAtEnd(distance) ?? false,
		});
	}

	#earlierBoundarySignature(): string {
		return [
			this.deps.getChatId() ?? '',
			this.deps.chatState.transcriptViewId,
			this.deps.chatState.windowRevision,
			this.deps.chatState.nextBeforeOrdinal,
			this.deps.chatState.feedMutationClock.lastRevisionByKind['history-earlier'],
		].join(':');
	}

	#isCurrentViewportOperation(chatId: string, operationEpoch: number): boolean {
		return this.deps.getChatId() === chatId && this.#viewportOperationEpoch === operationEpoch;
	}

	#beginViewportOperation(): number {
		this.#cancelViewportOperations();
		return this.#viewportOperationEpoch;
	}

	#cancelViewportOperations(): void {
		if (this.deps.chatState.combineMessages) this.#pageMutationOwner = null;
		this.#deferredLiveEdgeIntent = null;
		this.#nativeScrollHandoff = null;
		this.deps.chatState.invalidatePendingWindowNavigation();
		this.#viewportOperationEpoch += 1;
		this.#releaseWindowNavigation?.();
	}

	#finishTargetNavigation(shouldResumeAutoFill: boolean): void {
		this.#resumeAutoFillAfterTargets ||= shouldResumeAutoFill;
		this.#activeTargetNavigations -= 1;
		this.wakeCoverage();
		if (this.#activeTargetNavigations > 0 || !this.#resumeAutoFillAfterTargets) return;
		this.#resumeAutoFillAfterTargets = false;
		this.#coverage.resumeAfterNavigation();
	}

	async #navigateToWindow(
		chatId: string,
		target: TranscriptWindowTarget,
		onCommitted: () => void,
	): Promise<WindowNavigationResult> {
		if (this.deps.getChatId() !== chatId) return 'invalidated';
		const operationEpoch = this.#beginViewportOperation();
		const release = () => {
			if (this.#releaseWindowNavigation !== release) return;
			this.#releaseWindowNavigation = null;
			this.#finishTargetNavigation(false);
		};
		if (this.deps.chatState.combineMessages) {
			this.#activeTargetNavigations += 1;
			this.#releaseWindowNavigation = release;
		}
		try {
			const result = await this.deps.chatState.navigateToWindow(chatId, target);
			if (result !== 'loaded' || !this.#isCurrentViewportOperation(chatId, operationEpoch)) return 'invalidated';
			onCommitted();
			this.#resetPagingContext();
			const layout = await this.deps.getViewport()?.waitForLayout({ minimumDataRevision: this.deps.chatState.feedMutationClock.dataRevision });
			if (!this.#isCurrentViewportOperation(chatId, operationEpoch)) return 'invalidated';
			return layout === 'settled' ? 'settled' : 'committed-unsettled';
		} finally {
			release();
		}
	}

	#resetPagingContext(): void {
		this.#nativeScrollHandoff = null;
		const epoch = this.#userScrollIntent.epoch;
		this.#consumedIntentEpoch = { earlier: epoch, later: epoch };
		this.#laterBoundaryArmed = true;
		this.#earlierBoundaryRequestSignature = null;
		this.#followLiveRequiresIntentAfter = epoch;
		this.#previousLogicalOffset =
			this.deps.getViewport()?.viewportPosition()?.logicalOffset ?? null;
	}
	#preserveHistoryBrowsing(): void {
		this.deps.chatState.isUserScrolledUp = true;
		this.setPinnedToBottom(false);
	}
	#expireUserScrollIntent(): void {
		this.#userScrollIntent = { ...this.#userScrollIntent, receivedAt: 0 };
		this.#coverage.armIntentWake();
		this.wakeCoverage();
	}
	#hasRecentUserScrollIntent(): boolean {
		return (
			this.#userScrollIntent.receivedAt > 0 &&
			performance.now() - this.#userScrollIntent.receivedAt <= USER_SCROLL_INTENT_WINDOW_MS
		);
	}
	#hasContinuedPageIntent(direction: TranscriptPageDirection, requestIntentEpoch: number): boolean {
		return (
			this.#userScrollIntent.epoch > requestIntentEpoch &&
			this.#userScrollIntent.direction === direction &&
			this.#hasRecentUserScrollIntent()
		);
	}
	#recordNativeScrollHandoff(
		cancellation: ConversationViewportIntentCancellationResult | undefined,
		epoch: number,
		direction: TranscriptPageDirection | null,
	): void {
		const chatId = this.deps.getChatId();
		if (cancellation !== 'preserved-earlier-prepend' || !chatId) return;
		this.#nativeScrollHandoff = { chatId, epoch, direction };
	}
	#resumeNativeScrollHandoff(
		direction: TranscriptPageDirection | null,
		viewport: ConversationViewportPort | null,
	): boolean {
		const handoff = this.#nativeScrollHandoff;
		if (!handoff) return false;
		if (
			handoff.chatId !== this.deps.getChatId() ||
			handoff.epoch !== this.#userScrollIntent.epoch
		) {
			this.#nativeScrollHandoff = null;
			return false;
		}
		if (!direction) return false;
		this.#nativeScrollHandoff = null;
		if (
			(handoff.direction !== null && handoff.direction !== direction) ||
			!viewport?.ownsScrollPosition()
		) {
			return false;
		}
		viewport.cancelForUserIntent(direction);
		return true;
	}
	async #restoreVisibleViewport(): Promise<void> {
		const operationEpoch = this.#viewportOperationEpoch;
		await tick();
		if (
			!this.#isViewportVisible ||
			operationEpoch !== this.#viewportOperationEpoch ||
			this.#activeTargetNavigations > 0
		) {
			return;
		}
		const viewport = this.deps.getViewport();
		if (!viewport?.isReady()) {
			if (viewport && this.deps.chatState.combineMessages) this.#coverage.armMeasurementWake(viewport);
			return;
		}
		if (this.isPinnedToBottom) {
			viewport.scrollToEnd();
			void this.#reverifyEndAfterShow(operationEpoch);
			return;
		}
		await viewport.restoreHiddenReadingPosition();
		this.wakeCoverage();
	}

	async #reverifyEndAfterShow(operationEpoch: number): Promise<void> {
		await this.fillUnderfilledViewport();
		for (let attempt = 0; attempt < 3; attempt += 1) {
			await this.deps.getViewport()?.waitForLayout();
			if (
				!this.#isViewportVisible ||
				operationEpoch !== this.#viewportOperationEpoch ||
				this.#activeTargetNavigations > 0 ||
				!this.isPinnedToBottom
			) {
				return;
			}
			const viewport = this.deps.getViewport();
			if (!viewport?.isReady()) return;
			if (viewport.isAtEnd()) return;
			viewport.scrollToEnd();
		}
	}
}
