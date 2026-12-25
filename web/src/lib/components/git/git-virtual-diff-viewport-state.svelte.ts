import { tick, untrack } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import type { GitVirtualFileHeaderRow } from '$lib/git/review/git-virtual-review-document.svelte.js';
import type { GitVirtualReviewRowSource } from '$lib/git/review/git-virtual-review-row-source.js';
import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
import {
	isGitReviewDemandTraceEnabled,
	traceGitReviewDemand,
} from '$lib/git/review/git-review-demand-trace.js';
import {
	markGitReviewFirstRow,
	markGitReviewViewportReady,
	pendingGitReviewViewportMilestones,
} from '$lib/git/review/git-review-performance.js';
import { indexesInRange, currentAnchor } from './git-virtual-list.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import {
	virtualItems as selectVirtualItems,
	type VirtualRange,
} from '$lib/virt/virtual-list-types.js';
import { measureVirtualRow } from './git-virtual-row-measurement.js';
import { managedWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
import { observeTypographyChanges } from '$lib/theme/typography.js';

interface GitVirtualDiffViewportOptions {
	get layoutIdentity(): string | null;
	get reviewDocumentId(): string | null;
	get active(): boolean;
	get source(): GitVirtualReviewRowSource;
	get pinFileHeaders(): boolean;
	get fontSize(): number;
	get scrollToRequest(): { filePath: string; token: number } | null;
	get overscan(): number;
	get onBodyDemand(): (demand: GitReviewBodyDemand) => void;
	get viewportRef(): HTMLDivElement | null;
}

const fallbackViewportHeight = 360;
const scrollTargetTolerance = 0.5;
const scrollKeys = new Set(['ArrowDown', 'ArrowUp', 'End', 'Home', 'PageDown', 'PageUp', ' ']);

export class GitVirtualDiffViewportState {
	readonly viewportAttachment: Attachment<HTMLElement>;
	readonly sizerAttachment: Attachment<HTMLElement>;
	readonly scrollRegionAttachment: Attachment<HTMLElement>;

	#performanceRevision = $state(0);
	#lastScrollRequestKey = '';
	#pendingScrollRequestKey = '';
	#scrollRequestSequence = 0;
	#servicedScrollRequestId = '';
	#servicedScrollRequestState: 'pending' | 'resolved' | 'terminal' | null = null;
	#servicedScrollTargetStart = Number.NaN;
	#completedScrollRequestId = '';
	#configuredLayoutIdentity: string | null | undefined;
	#configuredMeasurementKey = '';
	#configuredOverscan = Number.NaN;
	#presentedSource: GitVirtualReviewRowSource | null = null;
	#presentedMeasurementRevision = '';
	#presentedSyntaxRevision: object | undefined;
	#scrollIntentRevision = 0;
	#demandEffectRuns = 0;
	#demandPublications = 0;
	#virtual: VirtualListController;
	readonly #completeScrollRequest = (): void => {
		this.#scrollIntentRevision += 1;
		if (this.#servicedScrollRequestId)
			this.#completedScrollRequestId = this.#servicedScrollRequestId;
		this.#virtual.cancelOwnedScroll();
	};

	readonly #rowLineHeight = $derived.by(() =>
		Math.max(18, Math.round(this.options.fontSize * 1.5)),
	);
	readonly #virtualSnapshot = $derived.by(() => this.#virtual.snapshot);
	readonly #virtualItems = $derived.by(() =>
		selectVirtualItems(
			this.#virtualSnapshot,
			indexesInRange(this.#virtualSnapshot.overscanRange ?? this.#fallbackRange(true)),
		),
	);
	readonly totalHeight = $derived(this.#virtualSnapshot.sizerSize);
	readonly windowStart = $derived(this.#virtualItems[0]?.start ?? 0);
	readonly renderedVirtualItems = $derived.by(() =>
		this.#virtualItems.flatMap((virtualItem) => {
			const row = this.options.source.rowAt(virtualItem.index);
			return row ? [{ virtualItem, row }] : [];
		}),
	);
	readonly pinnedFileHeader = $derived.by<GitVirtualFileHeaderRow | null>(() => {
		if (!this.options.pinFileHeaders) return null;
		const firstVisibleIndex = (this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false))
			?.startIndex;
		if (firstVisibleIndex === undefined) return null;

		const source = this.options.source;
		const filePath = source.filePathAt(firstVisibleIndex);
		if (!filePath) return null;

		const headerIndex = source.fileStart(filePath);
		if (headerIndex === undefined || firstVisibleIndex <= headerIndex) return null;

		const row = source.rowAt(headerIndex);
		return row?.kind === 'file-header' ? row : null;
	});
	readonly #demandedFilePaths = $derived.by(() => {
		const range = this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false);
		return range ? this.options.source.filePathsInRange(range.startIndex, range.endIndex + 1) : [];
	});

	constructor(private readonly options: GitVirtualDiffViewportOptions) {
		this.#virtual = new VirtualListController({
			initialViewportSize: fallbackViewportHeight,
			get overscan() {
				return options.overscan;
			},
			get measurementAnchor() {
				return 'geometric' as const;
			},
			measureElement: measureVirtualRow,
		});
		this.viewportAttachment = this.#virtual.viewport;
		this.sizerAttachment = this.#virtual.sizer;
		this.scrollRegionAttachment = managedWorkspaceScrollRegion('primary', (element, direction) => {
			this.#completeScrollRequest();
			this.#virtual.scrollBy((direction === 'later' ? 1 : -1) * (element.clientHeight / 2));
		});
	}

	rowAttachment(key: string): Attachment<HTMLElement> {
		return this.#virtual.item(key);
	}

	watch(): void {
		this.#syncMeasurements();
		this.#remeasureOnTypographyChange();
		this.#completeRequestsOnUserScroll();
		this.#publishViewportDemand();
		this.#reportViewportMilestones();
		this.#serviceScrollRequests();
		this.#traceVisibleRange();
	}

	dispose(): void {
		this.#virtual.destroy();
	}

	#syncMeasurements(): void {
		$effect.pre(() => {
			const nextSource = this.options.source;
			const nextMeasurementRevision = nextSource.measurementRevision;
			const nextSyntaxRevision = nextSource.syntaxRevision;
			const nextLayoutIdentity = this.options.layoutIdentity;
			const rowOverscan = this.options.overscan;
			const lineHeight = this.#rowLineHeight;
			untrack(() => {
				const layoutChanged = this.#configuredLayoutIdentity !== nextLayoutIdentity;
				const measurementKey = `${nextMeasurementRevision}\0${nextSource.rowCount}\0${lineHeight}`;
				const presentationOnly =
					!layoutChanged &&
					this.#presentedSource !== null &&
					(this.#presentedSource !== nextSource ||
						this.#presentedSyntaxRevision !== nextSyntaxRevision) &&
					this.#presentedMeasurementRevision === nextMeasurementRevision &&
					measurementKey === this.#configuredMeasurementKey;
				const restoreOffset = presentationOnly
					? this.#virtual.viewportPosition?.logicalOffset
					: undefined;
				const restoreIntentRevision = this.#scrollIntentRevision;

				if (layoutChanged) {
					this.#scrollIntentRevision += 1;
					this.#lastScrollRequestKey = '';
					this.#pendingScrollRequestKey = '';
					this.#scrollRequestSequence += 1;
					this.#servicedScrollRequestId = '';
					this.#servicedScrollRequestState = null;
					this.#servicedScrollTargetStart = Number.NaN;
					this.#completedScrollRequestId = '';
				}

				if (layoutChanged || measurementKey !== this.#configuredMeasurementKey) {
					const next = nextSource.buildVirtualMeasurements(lineHeight);
					this.#virtual.apply({
						kind: layoutChanged ? 'reset-measurements' : 'update',
						...next,
						anchor: layoutChanged ? { kind: 'none' } : currentAnchor(this.#virtual),
					});
					this.#configuredMeasurementKey = measurementKey;
				}

				if (layoutChanged) this.#virtual.scrollToStart();
				else if (rowOverscan !== this.#configuredOverscan) this.#virtual.refreshLayout();
				if (restoreOffset !== undefined) {
					this.#restorePresentationOffset(
						nextSource,
						nextMeasurementRevision,
						restoreOffset,
						restoreIntentRevision,
					);
				}

				this.#configuredLayoutIdentity = nextLayoutIdentity;
				this.#configuredOverscan = rowOverscan;
				this.#presentedSource = nextSource;
				this.#presentedMeasurementRevision = nextMeasurementRevision;
				this.#presentedSyntaxRevision = nextSyntaxRevision;
			});
		});
	}

	#remeasureOnTypographyChange(): void {
		$effect(() =>
			observeTypographyChanges(document, () => {
				this.#virtual.apply({
					kind: 'reset-measurements',
					...this.options.source.buildVirtualMeasurements(this.#rowLineHeight),
					anchor: currentAnchor(this.#virtual),
				});
				this.#virtual.remeasureAll();
			}, ['code-diff', 'interface']),
		);
	}

	#completeRequestsOnUserScroll(): void {
		$effect(() => {
			const scrollElement = this.options.viewportRef;
			if (!scrollElement) return;
			const handleKeydown = (event: KeyboardEvent) => {
				if (scrollKeys.has(event.key)) this.#completeScrollRequest();
			};
			scrollElement.addEventListener('wheel', this.#completeScrollRequest, { passive: true });
			scrollElement.addEventListener('touchstart', this.#completeScrollRequest, { passive: true });
			scrollElement.addEventListener('pointerdown', this.#completeScrollRequest, { passive: true });
			scrollElement.addEventListener('keydown', handleKeydown);
			return () => {
				scrollElement.removeEventListener('wheel', this.#completeScrollRequest);
				scrollElement.removeEventListener('touchstart', this.#completeScrollRequest);
				scrollElement.removeEventListener('pointerdown', this.#completeScrollRequest);
				scrollElement.removeEventListener('keydown', handleKeydown);
			};
		});
	}

	#publishViewportDemand(): void {
		$effect(() => {
			this.#demandEffectRuns += 1;
			const isActive = this.options.active;
			const documentId = this.options.reviewDocumentId;
			const filePaths = isActive ? this.#demandedFilePaths : [];
			if (!documentId) return;
			this.#demandPublications += 1;
			untrack(() => {
				traceGitReviewDemand({
					stage: 'viewport-demand',
					documentId,
					kind: 'viewport',
					fileCount: filePaths.length,
					firstFile: filePaths[0] ?? null,
					lastFile: filePaths.at(-1) ?? null,
				});
				this.options.onBodyDemand({
					kind: 'viewport',
					documentId,
					filePaths,
				});
			});
		});
	}

	#reportViewportMilestones(): void {
		$effect(() => {
			const documentId = this.options.reviewDocumentId;
			if (!this.options.active || !documentId) return;
			const revision = this.#performanceRevision;
			const pending = pendingGitReviewViewportMilestones(documentId);
			if (!pending || this.options.source.rowCount === 0) return;
			const range = this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false);
			if (!range || range.startIndex >= this.options.source.rowCount) return;
			const firstRow =
				pending.firstRow &&
				this.renderedVirtualItems.some(
					({ virtualItem, row }) =>
						virtualItem.index >= range.startIndex &&
						virtualItem.index <= range.endIndex &&
						(row.kind === 'unified-row' || row.kind === 'split-row'),
				);
			const viewportReady =
				pending.viewportReady &&
				!this.#demandedFilePaths.some(
					(filePath) => this.options.source.fileState(filePath) === 'pending',
				);
			if (!firstRow && !viewportReady) return;
			const frame = requestAnimationFrame(() => {
				if (this.options.reviewDocumentId !== documentId || !this.options.active) return;
				if (firstRow) markGitReviewFirstRow(documentId);
				if (viewportReady) markGitReviewViewportReady(documentId);
				this.#performanceRevision = revision + 1;
			});
			return () => cancelAnimationFrame(frame);
		});
	}

	#serviceScrollRequests(): void {
		$effect(() => {
			const scrollToRequest = this.options.scrollToRequest;
			if (!scrollToRequest) {
				this.#pendingScrollRequestKey = '';
				this.#servicedScrollTargetStart = Number.NaN;
				this.#scrollRequestSequence += 1;
				return;
			}
			const isActive = this.options.active;
			if (!isActive) return;
			const requestId = `${scrollToRequest.token}\0${scrollToRequest.filePath}`;
			if (requestId === this.#completedScrollRequestId) return;
			const targetIndex = this.options.source.fileStart(scrollToRequest.filePath);
			if (targetIndex === undefined) return;
			const targetState = this.options.source.fileState(scrollToRequest.filePath);
			if (
				targetState === 'terminal' &&
				this.#servicedScrollRequestId === requestId &&
				this.#servicedScrollRequestState === 'pending'
			) {
				this.#completedScrollRequestId = requestId;
				return;
			}
			const requestKey = `${requestId}\0${targetIndex}\0${targetState}`;
			if (requestKey === this.#pendingScrollRequestKey) return;
			const targetItem = this.#virtualSnapshot.positions.itemAt(targetIndex);
			const targetGeometryUnchanged =
				targetItem !== undefined &&
				Math.abs(targetItem.start - this.#servicedScrollTargetStart) <= scrollTargetTolerance;
			if (requestKey === this.#lastScrollRequestKey && targetGeometryUnchanged) return;
			this.#scrollIntentRevision += 1;
			this.#pendingScrollRequestKey = requestKey;
			const requestSequence = ++this.#scrollRequestSequence;
			const filePath = scrollToRequest.filePath;
			const documentId = this.options.reviewDocumentId;
			untrack(() => {
				if (requestKey !== this.#lastScrollRequestKey && documentId) {
					traceGitReviewDemand({
						stage: 'viewport-demand',
						documentId,
						kind: 'navigation',
						fileCount: 1,
						firstFile: filePath,
						lastFile: filePath,
					});
					this.options.onBodyDemand({
						kind: 'navigation',
						documentId,
						filePaths: [filePath],
					});
				}
				void tick().then(() => {
					if (
						requestSequence !== this.#scrollRequestSequence ||
						this.#pendingScrollRequestKey !== requestKey
					) {
						return;
					}
					if (!this.options.active) {
						this.#pendingScrollRequestKey = '';
						return;
					}
					if (
						!this.options.scrollToRequest ||
						`${this.options.scrollToRequest.token}\0${this.options.scrollToRequest.filePath}` !==
							requestId
					) {
						this.#pendingScrollRequestKey = '';
						return;
					}
					const scrollElement = this.options.viewportRef;
					if (!scrollElement) {
						this.#pendingScrollRequestKey = '';
						return;
					}
					this.#pendingScrollRequestKey = '';
					this.#lastScrollRequestKey = requestKey;
					this.#scrollIntentRevision += 1;
					this.#servicedScrollTargetStart =
						this.#virtualSnapshot.positions.itemAt(targetIndex)?.start ?? Number.NaN;
					this.#virtual.scrollToIndex(targetIndex, { align: 'start' });
					this.#servicedScrollRequestId = requestId;
					this.#servicedScrollRequestState = targetState;
				});
			});
		});
	}

	#traceVisibleRange(): void {
		$effect(() => {
			const isActive = this.options.active;
			const scrollElement = this.options.viewportRef;
			if (!scrollElement || !isGitReviewDemandTraceEnabled()) return;
			let rangeFrame: number | null = null;
			const emitRange = () => {
				const items = this.#virtualItems;
				traceGitReviewDemand({
					stage: 'viewport-range',
					layoutIdentity: this.options.layoutIdentity,
					documentId: this.options.reviewDocumentId,
					active: isActive,
					startIndex: items[0]?.index ?? null,
					endIndex: items.at(-1)?.index ?? null,
					rowCount: this.options.source.rowCount,
					scrollTop: scrollElement.scrollTop,
					demandEffectRuns: this.#demandEffectRuns,
					publications: this.#demandPublications,
				});
			};
			const handleScroll = () => {
				if (rangeFrame !== null) return;
				rangeFrame = requestAnimationFrame(() => {
					rangeFrame = null;
					emitRange();
				});
			};
			if (isActive) untrack(emitRange);
			scrollElement.addEventListener('scroll', handleScroll, { passive: true });
			return () => {
				scrollElement.removeEventListener('scroll', handleScroll);
				if (rangeFrame !== null) cancelAnimationFrame(rangeFrame);
			};
		});
	}

	#fallbackRange(includeOverscan: boolean): VirtualRange | null {
		if (this.options.source.rowCount === 0) return null;
		const offset = Math.max(0, this.options.viewportRef?.scrollTop ?? 0);
		const viewportHeight = fallbackViewportHeight;
		const startIndex = this.#virtualSnapshot.positions.itemAtOffset(offset)?.index ?? 0;
		const endIndex =
			this.#virtualSnapshot.positions.itemAtOffset(offset + viewportHeight)?.index ??
			this.options.source.rowCount - 1;
		const extra = includeOverscan ? Math.max(0, Math.floor(this.options.overscan)) : 0;
		return {
			startIndex: Math.max(0, startIndex - extra),
			endIndex: Math.min(this.options.source.rowCount - 1, endIndex + extra),
		};
	}

	#restorePresentationOffset(
		nextSource: GitVirtualReviewRowSource,
		measurementRevision: string,
		logicalOffset: number,
		intentRevision: number,
	): void {
		void tick().then(() => {
			if (
				this.options.source !== nextSource ||
				nextSource.measurementRevision !== measurementRevision ||
				this.#scrollIntentRevision !== intentRevision
			) {
				return;
			}
			const currentOffset = this.#virtual.viewportPosition?.logicalOffset;
			if (currentOffset === undefined || Math.abs(currentOffset - logicalOffset) <= 0.5) return;
			this.#virtual.scrollBy(logicalOffset - currentOffset);
		});
	}
}
