import { onDestroy, tick, untrack, type Snippet } from 'svelte';
import type { Attachment } from 'svelte/attachments';
import type {
	GitVirtualFileHeaderRow,
	GitVirtualReviewRow,
} from '$lib/git/review/git-virtual-review-document.svelte.js';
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
import { currentAnchor } from './git-virtual-list.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import {
	indexesInRange,
	virtualItems as selectVirtualItems,
	type VirtualRange,
} from '$lib/virt/virtual-list-types.js';
import { measureVirtualRow } from './git-virtual-row-measurement.js';
import { managedWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
import { observeTypographyChanges } from '$lib/theme/typography.js';

export interface GitVirtualDiffViewportProps {
	layoutIdentity?: string | null;
	reviewDocumentId?: string | null;
	active?: boolean;
	source: GitVirtualReviewRowSource;
	pinFileHeaders: boolean;
	fontSize: number;
	scrollToRequest: ScrollRequest | null;
	overscan?: number;
	emptyMessage?: string;
	onBodyDemand: (demand: GitReviewBodyDemand) => void;
	rowSnippet: Snippet<[GitVirtualReviewRow]>;
}

interface ScrollRequest {
	filePath: string;
	token: number;
}

interface ServicedScroll {
	readonly id: string;
	readonly key: string;
	readonly fileState: ReturnType<GitVirtualReviewRowSource['fileState']>;
	readonly start: number;
}

const scrollRequestId = ({ token, filePath }: ScrollRequest): string => `${token}\0${filePath}`;

const fallbackViewportHeight = 360;
const scrollTargetTolerance = 0.5;
const scrollKeys = new Set(['ArrowDown', 'ArrowUp', 'End', 'Home', 'PageDown', 'PageUp', ' ']);

export class GitVirtualDiffViewportState {
	readonly viewportAttachment: Attachment<HTMLElement>;
	readonly sizerAttachment: Attachment<HTMLElement>;
	readonly scrollRegionAttachment: Attachment<HTMLElement>;

	#performanceRevision = $state(0);
	#pendingScroll: { readonly key: string } | null = null;
	#servicedScroll: ServicedScroll | null = null;
	#completedScrollRequestId = '';
	#configuredLayoutIdentity: string | null | undefined;
	#configuredMeasurementKey = '';
	#configuredOverscan = Number.NaN;
	#presentedSource: GitVirtualReviewRowSource | null = null;
	#presentedSyntaxRevision: object | undefined;
	#scrollIntentRevision = 0;
	#demandEffectRuns = 0;
	#demandPublications = 0;
	#virtual: VirtualListController;
	readonly #completeScrollRequest = (): void => {
		this.#scrollIntentRevision += 1;
		if (this.#servicedScroll) this.#completedScrollRequestId = this.#servicedScroll.id;
		this.#virtual.cancelOwnedScroll();
	};

	readonly #rowLineHeight = $derived.by(() =>
		Math.max(18, Math.round(this.props.fontSize * 1.5)),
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
			const row = this.props.source.rowAt(virtualItem.index);
			return row ? [{ virtualItem, row }] : [];
		}),
	);
	readonly pinnedFileHeader = $derived.by<GitVirtualFileHeaderRow | null>(() => {
		if (!this.props.pinFileHeaders) return null;
		const firstVisibleIndex = (this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false))
			?.startIndex;
		if (firstVisibleIndex === undefined) return null;

		const source = this.props.source;
		const filePath = source.filePathAt(firstVisibleIndex);
		if (!filePath) return null;

		const headerIndex = source.fileStart(filePath);
		if (headerIndex === undefined || firstVisibleIndex <= headerIndex) return null;

		const row = source.rowAt(headerIndex);
		return row?.kind === 'file-header' ? row : null;
	});
	readonly #demandedFilePaths = $derived.by(() => {
		const range = this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false);
		return range ? this.props.source.filePathsInRange(range.startIndex, range.endIndex + 1) : [];
	});

	constructor(
		private readonly options: {
			get props(): GitVirtualDiffViewportProps;
			get viewportRef(): HTMLDivElement | null;
		},
	) {
		const overscan = () => this.#overscan;
		this.#virtual = new VirtualListController({
			initialViewportSize: fallbackViewportHeight,
			get overscan() {
				return overscan();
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
		this.#syncMeasurements();
		this.#remeasureOnTypographyChange();
		this.#completeRequestsOnUserScroll();
		this.#publishViewportDemand();
		this.#reportViewportMilestones();
		this.#serviceScrollRequests();
		this.#traceVisibleRange();
		onDestroy(() => this.#virtual.destroy());
	}

	private get props(): GitVirtualDiffViewportProps {
		return this.options.props;
	}

	get #active(): boolean {
		return this.props.active ?? true;
	}

	get #overscan(): number {
		return this.props.overscan ?? 18;
	}

	rowAttachment(key: string): Attachment<HTMLElement> {
		return this.#virtual.item(key);
	}

	#syncMeasurements(): void {
		$effect.pre(() => {
			const nextSource = this.props.source;
			const nextMeasurementRevision = nextSource.measurementRevision;
			const nextSyntaxRevision = nextSource.syntaxRevision;
			const nextLayoutIdentity = this.props.layoutIdentity ?? null;
			const rowOverscan = this.#overscan;
			const lineHeight = this.#rowLineHeight;
			untrack(() => {
				const layoutChanged = this.#configuredLayoutIdentity !== nextLayoutIdentity;
				const measurementKey = `${nextMeasurementRevision}\0${nextSource.rowCount}\0${lineHeight}`;
				const presentationOnly =
					!layoutChanged &&
					this.#presentedSource !== null &&
					(this.#presentedSource !== nextSource ||
						this.#presentedSyntaxRevision !== nextSyntaxRevision) &&
					measurementKey === this.#configuredMeasurementKey;
				const restoreOffset = presentationOnly
					? this.#virtual.viewportPosition?.logicalOffset
					: undefined;
				const restoreIntentRevision = this.#scrollIntentRevision;

				if (layoutChanged) {
					this.#scrollIntentRevision += 1;
					this.#pendingScroll = null;
					this.#servicedScroll = null;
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
				this.#presentedSyntaxRevision = nextSyntaxRevision;
			});
		});
	}

	#remeasureOnTypographyChange(): void {
		$effect(() =>
			observeTypographyChanges(document, () => {
				this.#virtual.apply({
					kind: 'reset-measurements',
					...this.props.source.buildVirtualMeasurements(this.#rowLineHeight),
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
			const isActive = this.#active;
			const documentId = this.props.reviewDocumentId;
			const filePaths = isActive ? this.#demandedFilePaths : [];
			if (!documentId) return;
			this.#demandPublications += 1;
			untrack(() => this.#publishDemand({ kind: 'viewport', documentId, filePaths }));
		});
	}

	#publishDemand(demand: GitReviewBodyDemand): void {
		traceGitReviewDemand({
			stage: 'viewport-demand',
			documentId: demand.documentId,
			kind: demand.kind,
			fileCount: demand.filePaths.length,
			firstFile: demand.filePaths[0] ?? null,
			lastFile: demand.filePaths.at(-1) ?? null,
		});
		this.props.onBodyDemand(demand);
	}

	#reportViewportMilestones(): void {
		$effect(() => {
			const documentId = this.props.reviewDocumentId;
			if (!this.#active || !documentId) return;
			const revision = this.#performanceRevision;
			const pending = pendingGitReviewViewportMilestones(documentId);
			if (!pending || this.props.source.rowCount === 0) return;
			const range = this.#virtualSnapshot.visibleRange ?? this.#fallbackRange(false);
			if (!range || range.startIndex >= this.props.source.rowCount) return;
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
					(filePath) => this.props.source.fileState(filePath) === 'pending',
				);
			if (!firstRow && !viewportReady) return;
			const frame = requestAnimationFrame(() => {
				if (this.props.reviewDocumentId !== documentId || !this.#active) return;
				if (firstRow) markGitReviewFirstRow(documentId);
				if (viewportReady) markGitReviewViewportReady(documentId);
				this.#performanceRevision = revision + 1;
			});
			return () => cancelAnimationFrame(frame);
		});
	}

	#serviceScrollRequests(): void {
		$effect(() => {
			const request = this.props.scrollToRequest;
			if (!request) {
				this.#pendingScroll = null;
				if (this.#servicedScroll) {
					this.#servicedScroll = { ...this.#servicedScroll, start: Number.NaN };
				}
				return;
			}
			if (!this.#active) return;
			const id = scrollRequestId(request);
			if (id === this.#completedScrollRequestId) return;
			const { filePath } = request;
			const targetIndex = this.props.source.fileStart(filePath);
			if (targetIndex === undefined) return;
			const fileState = this.props.source.fileState(filePath);
			const serviced = this.#servicedScroll;
			if (fileState === 'terminal' && serviced?.id === id && serviced.fileState === 'pending') {
				this.#completedScrollRequestId = id;
				return;
			}
			const key = `${id}\0${targetIndex}\0${fileState}`;
			if (key === this.#pendingScroll?.key) return;
			const targetStart = this.#virtualSnapshot.positions.itemAt(targetIndex)?.start;
			if (
				key === serviced?.key &&
				targetStart !== undefined &&
				Math.abs(targetStart - serviced.start) <= scrollTargetTolerance
			)
				return;
			this.#scrollIntentRevision += 1;
			const pending = (this.#pendingScroll = { key });
			untrack(() => {
				const documentId = this.props.reviewDocumentId;
				if (key !== serviced?.key && documentId) {
					this.#publishDemand({ kind: 'navigation', documentId, filePaths: [filePath] });
				}
				void tick().then(() => {
					if (this.#pendingScroll !== pending) return;
					this.#pendingScroll = null;
					const current = this.props.scrollToRequest;
					if (!this.#active || !this.options.viewportRef) return;
					if (!current || scrollRequestId(current) !== id) return;
					this.#scrollIntentRevision += 1;
					const start = this.#virtualSnapshot.positions.itemAt(targetIndex)?.start ?? Number.NaN;
					this.#servicedScroll = { id, key, fileState, start };
					this.#virtual.scrollToIndex(targetIndex, { align: 'start' });
				});
			});
		});
	}

	#traceVisibleRange(): void {
		$effect(() => {
			const isActive = this.#active;
			const scrollElement = this.options.viewportRef;
			if (!scrollElement || !isGitReviewDemandTraceEnabled()) return;
			let rangeFrame: number | null = null;
			const emitRange = () => {
				const items = this.#virtualItems;
				traceGitReviewDemand({
					stage: 'viewport-range',
					layoutIdentity: this.props.layoutIdentity ?? null,
					documentId: this.props.reviewDocumentId ?? null,
					active: isActive,
					startIndex: items[0]?.index ?? null,
					endIndex: items.at(-1)?.index ?? null,
					rowCount: this.props.source.rowCount,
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
		if (this.props.source.rowCount === 0) return null;
		const offset = Math.max(0, this.options.viewportRef?.scrollTop ?? 0);
		const viewportHeight = fallbackViewportHeight;
		const startIndex = this.#virtualSnapshot.positions.itemAtOffset(offset)?.index ?? 0;
		const endIndex =
			this.#virtualSnapshot.positions.itemAtOffset(offset + viewportHeight)?.index ??
			this.props.source.rowCount - 1;
		const extra = includeOverscan ? Math.max(0, Math.floor(this.#overscan)) : 0;
		return {
			startIndex: Math.max(0, startIndex - extra),
			endIndex: Math.min(this.props.source.rowCount - 1, endIndex + extra),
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
				this.props.source !== nextSource ||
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
