import { fireEvent, render, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
import { makeLineSelectionKey } from '$lib/git/review/git-line-selection.svelte.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import type {
	GitVirtualFileHeaderRow,
	GitVirtualFileLimitRow,
	GitVirtualReviewRow,
} from '$lib/git/review/git-virtual-review-document.svelte.js';
import { arrayGitVirtualReviewRowSource } from '$lib/git/review/__tests__/array-git-virtual-review-row-source.js';
import { buildUnifiedDiffRowView } from '$lib/git/review/git-diff-rows.js';
import {
	finishGitReviewPerformanceSpan,
	pendingGitReviewViewportMilestones,
	registerGitReviewDocument,
	startGitReviewPerformanceSpan,
} from '$lib/git/review/git-review-performance.js';
import { installGitVirtualDiffTestLayout } from './git-virtual-diff-test-layout.js';
import GitVirtualDiffViewportTestHost from './GitVirtualDiffViewportTestHost.svelte';

function makeFile(filePath: string): GitVirtualFileHeaderRow['file'] {
	return {
		path: filePath,
		indexStatus: ' ',
		workTreeStatus: 'M',
		category: 'normal',
		additions: 1,
		deletions: 0,
		estimatedRows: 21,
		bodyState: 'unloaded',
		bodyFingerprint: `fingerprint:${filePath}`,
		isGenerated: false,
		isBinary: false,
		isTooLarge: false,
	};
}

function makeHeaderRow(filePath: string): GitVirtualFileHeaderRow {
	return {
		kind: 'file-header',
		id: `file:${filePath}:header`,
		filePath,
		estimatedHeight: 42,
		file: makeFile(filePath),
		isFocused: false,
	};
}

function makeUnifiedRow(
	filePath: string,
	index: number,
	selected = false,
): Extract<GitVirtualReviewRow, { kind: 'unified-row' }> {
	const selectionKey = makeLineSelectionKey(filePath, 'unstaged', 'after', index);
	return {
		kind: 'unified-row',
		id: `file:${filePath}:line:${index}`,
		filePath,
		file: makeFile(filePath),
		estimatedHeight: 22,
		actionTarget: null,
		selectableLineKeys: () => [selectionKey],
		view: buildUnifiedDiffRowView(
			{
				filePath,
				activeTab: 'unstaged',
				readOnly: false,
				selectedLineKeys: selected ? new Set([selectionKey]) : new Set(),
				composerTarget: null,
			},
			{
				key: `line-${index}`,
				kind: 'add',
				beforeLine: null,
				afterLine: index + 1,
				beforeText: '',
				afterText: `new line ${index + 1}`,
				hunkIndex: 0,
				diffLineIndex: index,
			},
		),
	};
}

function makeRows(filePath = 'src/current.ts', placeholderCount = 20): GitVirtualReviewRow[] {
	const file = makeFile(filePath);
	return [
		makeHeaderRow(filePath),
		...Array.from({ length: placeholderCount }, (_, index) => ({
			kind: 'file-placeholder' as const,
			id: `file:${filePath}:body:${index}`,
			filePath,
			estimatedHeight: 42,
			file,
			loadState: 'loading' as const,
		})),
	];
}

function makeLimitRow(filePath: string): GitVirtualFileLimitRow {
	return {
		kind: 'file-limit',
		id: `file:${filePath}:limit`,
		filePath,
		estimatedHeight: 112,
		file: { ...makeFile(filePath), isBinary: true },
		title: 'Binary file',
		message: 'No diff to show',
		reason: 'binary',
	};
}

function pendingFiles(): GitVirtualReviewRow[] {
	return [...makeRows('src/first.ts', 1), ...makeRows('src/second.ts', 1)];
}

function firstFileLoadedAbovePendingFile(): GitVirtualReviewRow[] {
	return [
		makeHeaderRow('src/first.ts'),
		makeUnifiedRow('src/first.ts', 0),
		...makeRows('src/second.ts', 1),
	];
}

type BodyDemandSpy = ReturnType<typeof vi.fn<(demand: GitReviewBodyDemand) => void>>;

function navigationDemands(onBodyDemand: BodyDemandSpy): readonly (readonly string[])[] {
	return onBodyDemand.mock.calls.flatMap(([demand]) =>
		demand.kind === 'navigation' ? [demand.filePaths] : [],
	);
}

type ViewportInput = (viewport: HTMLElement) => Promise<unknown>;

const userScrolls: readonly (readonly [string, ViewportInput])[] = [
	['a wheel event', (viewport) => fireEvent.wheel(viewport)],
	['a touch start', (viewport) => fireEvent.touchStart(viewport)],
	['a pointer press', (viewport) => fireEvent.pointerDown(viewport)],
	['ArrowDown', (viewport) => fireEvent.keyDown(viewport, { key: 'ArrowDown' })],
	['PageUp', (viewport) => fireEvent.keyDown(viewport, { key: 'PageUp' })],
];

const otherKeys: readonly (readonly [string, ViewportInput])[] = [
	['ArrowLeft', (viewport) => fireEvent.keyDown(viewport, { key: 'ArrowLeft' })],
	['Enter', (viewport) => fireEvent.keyDown(viewport, { key: 'Enter' })],
];

async function jumpToPendingSecondFileThen(interact: ViewportInput): Promise<number[]> {
	const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
	const view = render(GitVirtualDiffViewportTestHost, {
		props: {
			source: arrayGitVirtualReviewRowSource(pendingFiles()),
			pinFileHeaders: false,
			scrollToRequest: { filePath: 'src/second.ts', token: 1 },
		},
	});
	await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));
	scrollToIndex.mockClear();
	await interact(diffViewport(view.container));

	await view.rerender({
		source: arrayGitVirtualReviewRowSource(firstFileLoadedAbovePendingFile()),
	});
	await tick();
	return scrollToIndex.mock.calls.map(([index]) => index);
}

function diffViewport(container: HTMLElement): HTMLElement {
	const element = container.querySelector<HTMLElement>('[data-git-virtual-diff-root]');
	if (!element) throw new Error('Expected the diff viewport');
	return element;
}

function mountedRowIndexes(container: HTMLElement): number[] {
	return Array.from(container.querySelectorAll<HTMLElement>('[data-git-virtual-row]'), (row) =>
		Number(row.dataset.index),
	);
}

let restoreResizeObserver: (() => void) | undefined;

describe('GitVirtualDiffViewport', () => {
	beforeEach(() => {
		restoreResizeObserver = undefined;
		installGitVirtualDiffTestLayout({ viewportHeight: 84, width: 800 });
	});

	afterEach(() => {
		restoreResizeObserver?.();
		vi.restoreAllMocks();
	});

	it('uses rendered rows for telemetry and stops inspecting file state after both milestones', async () => {
		const span = startGitReviewPerformanceSpan('snapshot');
		registerGitReviewDocument('test-document', span);
		finishGitReviewPerformanceSpan(span);
		const header = makeRows()[0];
		if (header.kind !== 'file-header') throw new Error('Expected a file header');
		const row: GitVirtualReviewRow = {
			kind: 'unified-row',
			id: 'telemetry-row',
			filePath: header.filePath,
			file: header.file,
			estimatedHeight: 22,
			actionTarget: null,
			selectableLineKeys: () => [],
			view: buildUnifiedDiffRowView(
				{
					filePath: header.filePath,
					activeTab: 'staged',
					readOnly: true,
					selectedLineKeys: new Set(),
					composerTarget: null,
				},
				{
					key: 'line',
					kind: 'add',
					beforeLine: null,
					afterLine: 1,
					beforeText: '',
					afterText: 'new line',
					hunkIndex: 0,
					diffLineIndex: 0,
				},
			),
		};
		const fileState = vi.fn(() => 'resolved' as const);
		const rowsInRange = vi.fn(() => [header, row]);
		const source = { ...arrayGitVirtualReviewRowSource([header, row]), fileState, rowsInRange };
		const panel = render(GitVirtualDiffViewportTestHost, {
			props: { source, pinFileHeaders: false },
		});
		await waitFor(() => expect(pendingGitReviewViewportMilestones('test-document')).toBeNull());
		expect(fileState).toHaveBeenCalled();
		expect(rowsInRange).not.toHaveBeenCalled();
		fileState.mockClear();
		await panel.rerender({ source: { ...source } });
		expect(fileState).not.toHaveBeenCalled();
	});

	it('does not materialize a header copy when the caller disables pinning', async () => {
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(makeRows()),
				pinFileHeaders: false,
			},
		});
		const viewport = container.querySelector<HTMLElement>('[data-git-virtual-diff-root]')!;
		viewport.scrollTop = 42;
		await fireEvent.scroll(viewport);
		await waitFor(() =>
			expect(
				container.querySelector<HTMLElement>('[data-git-virtual-row]')?.dataset.index,
			).toBeDefined(),
		);

		expect(container.querySelector('[data-git-pinned-file-header]')).toBeNull();
		expect(
			container
				.querySelector<HTMLElement>('[data-git-virtual-row-id="file:src/current.ts:header"]')
				?.hasAttribute('inert'),
		).toBe(false);
	});

	it('isolates a failing pinned snippet without removing the virtual row window', async () => {
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(makeRows()),
				pinFileHeaders: true,
				throwFileHeader: true,
			},
		});
		const viewport = container.querySelector<HTMLElement>('[data-git-virtual-diff-root]')!;
		viewport.scrollTop = 42;
		await fireEvent.scroll(viewport);
		const pinned = await waitFor(() => {
			const element = container.querySelector<HTMLElement>('[data-git-pinned-file-header]');
			expect(element).toBeTruthy();
			return element!;
		});

		expect(pinned.textContent).toContain('Failed to render diff row: broken header');
		expect(container.querySelector('[data-git-virtual-row-window]')).toBeTruthy();
		expect(container.querySelectorAll('[data-git-virtual-row]').length).toBeGreaterThan(0);
	});

	it('keeps virtual rows bounded and reads one row model per mounted row on scroll', async () => {
		const source = arrayGitVirtualReviewRowSource([
			makeHeaderRow('src/large.ts'),
			...Array.from({ length: 200 }, (_, index) => makeUnifiedRow('src/large.ts', index)),
		]);
		const rowAt = vi.spyOn(source, 'rowAt');
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: { source, pinFileHeaders: false },
		});
		await tick();
		expect(rowAt.mock.calls.length).toBeLessThan(source.rowCount);

		const viewport = diffViewport(container);
		rowAt.mockClear();
		viewport.scrollTop = 4_200;
		await fireEvent.scroll(viewport);

		await waitFor(() => expect(mountedRowIndexes(container)[0]).toBeGreaterThan(50));
		const mounted = mountedRowIndexes(container);
		expect(mounted.length).toBeLessThan(80);
		expect(mounted).not.toContain(0);
		expect(rowAt.mock.calls.map(([index]) => index)).toEqual(mounted);
	});

	it('renders a file body that resolves after the initial placeholder', async () => {
		const onBodyDemand = vi.fn<(demand: GitReviewBodyDemand) => void>();
		const view = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(makeRows('src/late.ts', 1)),
				pinFileHeaders: false,
				onBodyDemand,
			},
		});
		await tick();
		expect(onBodyDemand).toHaveBeenCalledWith({
			kind: 'viewport',
			documentId: 'test-document',
			filePaths: ['src/late.ts'],
		});

		await view.rerender({
			source: arrayGitVirtualReviewRowSource([
				makeHeaderRow('src/late.ts'),
				makeUnifiedRow('src/late.ts', 0),
				makeUnifiedRow('src/late.ts', 1),
			]),
		});

		await waitFor(() =>
			expect(
				view.container.querySelector('[data-test-row="file:src/late.ts:line:0"]'),
			).toBeTruthy(),
		);
		expect(view.container.querySelector('[data-test-row="file:src/late.ts:body:0"]')).toBeNull();
	});

	it('jumps to a requested file and mounts its line rows', async () => {
		const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const onBodyDemand = vi.fn<(demand: GitReviewBodyDemand) => void>();
		const rows = [
			makeHeaderRow('src/first.ts'),
			...Array.from({ length: 20 }, (_, index) => makeUnifiedRow('src/first.ts', index)),
			makeHeaderRow('src/target.ts'),
			...Array.from({ length: 20 }, (_, index) => makeUnifiedRow('src/target.ts', index)),
		];
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(rows),
				pinFileHeaders: false,
				scrollToRequest: { filePath: 'src/target.ts', token: 1 },
				onBodyDemand,
			},
		});

		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(21, { align: 'start' }));
		await waitFor(() =>
			expect(container.querySelector('[data-test-row="file:src/target.ts:line:0"]')).toBeTruthy(),
		);
		expect(onBodyDemand).toHaveBeenCalledWith({
			kind: 'navigation',
			documentId: 'test-document',
			filePaths: ['src/target.ts'],
		});
	});

	it('keeps selected line presentation when selection spans virtual rows', async () => {
		const rows = [
			makeHeaderRow('src/selected.ts'),
			...Array.from({ length: 80 }, (_, index) =>
				makeUnifiedRow('src/selected.ts', index, index === 0 || index === 70),
			),
		];
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: { source: arrayGitVirtualReviewRowSource(rows), pinFileHeaders: false },
		});
		await tick();
		expect(
			container
				.querySelector('[data-test-row="file:src/selected.ts:line:0"]')
				?.getAttribute('data-row-background'),
		).toContain('bg-interactive-accent/20');
		const viewport = diffViewport(container);
		viewport.scrollTop = 70 * 42;
		await fireEvent.scroll(viewport);

		await waitFor(() =>
			expect(
				container
					.querySelector('[data-test-row="file:src/selected.ts:line:70"]')
					?.getAttribute('data-row-background'),
			).toContain('bg-interactive-accent/20'),
		);
		expect(container.querySelector('[data-test-row="file:src/selected.ts:line:0"]')).toBeNull();
	});

	it('uses the latest file request when the target changes during a pending load', async () => {
		const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const onBodyDemand = vi.fn<(demand: GitReviewBodyDemand) => void>();
		const view = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(pendingFiles()),
				pinFileHeaders: false,
				scrollToRequest: { filePath: 'src/first.ts', token: 1 },
				onBodyDemand,
			},
		});
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(0, { align: 'start' }));

		await view.rerender({ scrollToRequest: { filePath: 'src/second.ts', token: 2 } });
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));
		scrollToIndex.mockClear();

		await view.rerender({
			source: arrayGitVirtualReviewRowSource(firstFileLoadedAbovePendingFile()),
		});
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));

		expect(scrollToIndex.mock.calls.map(([index]) => index)).toEqual([2]);
		expect(navigationDemands(onBodyDemand)).toEqual([['src/first.ts'], ['src/second.ts']]);
	});

	it.each(userScrolls)('stops following a requested file after %s', async (_, interact) => {
		expect(await jumpToPendingSecondFileThen(interact)).toEqual([]);
	});

	it.each(otherKeys)('keeps following a requested file after the %s key', async (_, interact) => {
		expect(await jumpToPendingSecondFileThen(interact)).toEqual([2]);
	});

	it('scrolls half a page and stops following a requested file on a workspace scroll request', async () => {
		const scrollBy = vi.spyOn(VirtualListController.prototype, 'scrollBy');

		const scrolls = await jumpToPendingSecondFileThen((viewport) => {
			viewport.dispatchEvent(
				new CustomEvent('workspace-half-page-scroll', {
					cancelable: true,
					detail: { direction: 'later' },
				}),
			);
			return Promise.resolve();
		});

		expect(scrollBy.mock.calls.map(([delta]) => delta)).toEqual([42]);
		expect(scrolls).toEqual([]);
	});

	it('stops following a requested file once its body reaches a terminal state', async () => {
		const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const view = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(pendingFiles()),
				pinFileHeaders: false,
				scrollToRequest: { filePath: 'src/second.ts', token: 1 },
			},
		});
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));
		scrollToIndex.mockClear();

		await view.rerender({
			source: arrayGitVirtualReviewRowSource([
				makeHeaderRow('src/first.ts'),
				makeUnifiedRow('src/first.ts', 0),
				makeHeaderRow('src/second.ts'),
				makeLimitRow('src/second.ts'),
			]),
		});
		await tick();
		expect(scrollToIndex).not.toHaveBeenCalled();

		await view.rerender({
			source: arrayGitVirtualReviewRowSource([
				makeHeaderRow('src/first.ts'),
				makeUnifiedRow('src/first.ts', 0),
				makeUnifiedRow('src/first.ts', 1),
				makeHeaderRow('src/second.ts'),
				makeLimitRow('src/second.ts'),
			]),
		});
		await tick();
		expect(scrollToIndex).not.toHaveBeenCalled();
	});

	it('re-applies a pending jump from the top when the layout changes', async () => {
		const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const scrollToStart = vi.spyOn(VirtualListController.prototype, 'scrollToStart');
		const onBodyDemand = vi.fn<(demand: GitReviewBodyDemand) => void>();
		const view = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(pendingFiles()),
				pinFileHeaders: false,
				scrollToRequest: { filePath: 'src/second.ts', token: 1 },
				onBodyDemand,
			},
		});
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));
		scrollToIndex.mockClear();
		scrollToStart.mockClear();

		await view.rerender({ layoutIdentity: 'other-layout' });
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(2, { align: 'start' }));

		expect(scrollToStart).toHaveBeenCalledTimes(1);
		expect(navigationDemands(onBodyDemand)).toEqual([['src/second.ts'], ['src/second.ts']]);
	});

	it('publishes an empty demand and defers a jump while inactive', async () => {
		const scrollToIndex = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const onBodyDemand = vi.fn<(demand: GitReviewBodyDemand) => void>();
		const view = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(makeRows('src/late.ts', 1)),
				pinFileHeaders: false,
				active: false,
				scrollToRequest: { filePath: 'src/late.ts', token: 1 },
				onBodyDemand,
			},
		});
		await tick();

		expect(onBodyDemand).toHaveBeenCalledWith({
			kind: 'viewport',
			documentId: 'test-document',
			filePaths: [],
		});
		expect(onBodyDemand.mock.calls.some(([{ filePaths }]) => filePaths.length > 0)).toBe(false);
		expect(scrollToIndex).not.toHaveBeenCalled();

		await view.rerender({ active: true });
		await waitFor(() => expect(scrollToIndex).toHaveBeenCalledWith(0, { align: 'start' }));
		expect(onBodyDemand).toHaveBeenCalledWith({
			kind: 'viewport',
			documentId: 'test-document',
			filePaths: ['src/late.ts'],
		});
		expect(navigationDemands(onBodyDemand)).toEqual([['src/late.ts']]);
	});

	it('re-estimates rows when the font size changes and refreshes the layout when the overscan changes', async () => {
		const source = arrayGitVirtualReviewRowSource([
			makeHeaderRow('src/sized.ts'),
			...Array.from({ length: 20 }, (_, index) => makeUnifiedRow('src/sized.ts', index)),
		]);
		const buildMeasurements = vi.spyOn(source, 'buildVirtualMeasurements');
		const refreshLayout = vi.spyOn(VirtualListController.prototype, 'refreshLayout');
		const view = render(GitVirtualDiffViewportTestHost, {
			props: { source, pinFileHeaders: false },
		});
		await tick();
		buildMeasurements.mockClear();
		refreshLayout.mockClear();

		await view.rerender({ fontSize: 16 });
		await tick();
		expect(buildMeasurements.mock.calls.map(([lineHeight]) => lineHeight)).toEqual([24]);
		expect(refreshLayout).not.toHaveBeenCalled();

		await view.rerender({ overscan: 6 });
		await tick();
		expect(refreshLayout).toHaveBeenCalledTimes(1);
		expect(buildMeasurements).toHaveBeenCalledTimes(1);
	});

	it('restores a shifted scroll offset after a presentation-only change but not after a measurement change', async () => {
		const viewportOffsets = [300, 350];
		vi.spyOn(VirtualListController.prototype, 'viewportPosition', 'get').mockImplementation(() => {
			const logicalOffset =
				viewportOffsets.length > 1 ? viewportOffsets.shift()! : viewportOffsets[0]!;
			return {
				paintedOffset: logicalOffset,
				logicalOffset,
				distanceFromStart: logicalOffset,
				leadingContentReachable: true,
			};
		});
		const scrollBy = vi.spyOn(VirtualListController.prototype, 'scrollBy');
		const apply = vi.spyOn(VirtualListController.prototype, 'apply');
		const rows = [
			makeHeaderRow('src/stable.ts'),
			...Array.from({ length: 40 }, (_, index) => makeUnifiedRow('src/stable.ts', index)),
		];
		const view = render(GitVirtualDiffViewportTestHost, {
			props: { source: arrayGitVirtualReviewRowSource(rows), pinFileHeaders: false },
		});
		await tick();
		apply.mockClear();

		await view.rerender({
			source: arrayGitVirtualReviewRowSource(rows.map((row) => ({ ...row }))),
		});
		await tick();

		expect(apply).not.toHaveBeenCalled();
		expect(scrollBy).toHaveBeenCalledExactlyOnceWith(-50);

		scrollBy.mockClear();
		viewportOffsets.splice(0, viewportOffsets.length, 350, 400);
		await view.rerender({ fontSize: 16 });
		await tick();

		expect(scrollBy).not.toHaveBeenCalled();
	});

	it('remeasures every row when the diff font changes and only then', async () => {
		const apply = vi.spyOn(VirtualListController.prototype, 'apply');
		const remeasureAll = vi.spyOn(VirtualListController.prototype, 'remeasureAll');
		render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource([
					makeHeaderRow('src/font.ts'),
					makeUnifiedRow('src/font.ts', 0),
				]),
				pinFileHeaders: false,
			},
		});
		await tick();
		apply.mockClear();
		remeasureAll.mockClear();
		try {
			document.documentElement.dataset.codeDiffFont = 'departure-mono';
			await waitFor(() => expect(remeasureAll).toHaveBeenCalledTimes(1));
			expect(apply.mock.calls.map(([mutation]) => mutation.kind)).toEqual(['reset-measurements']);

			document.documentElement.dataset.terminalFont = 'arimo';
			await new Promise(requestAnimationFrame);
			expect(remeasureAll).toHaveBeenCalledTimes(1);
		} finally {
			delete document.documentElement.dataset.codeDiffFont;
			delete document.documentElement.dataset.terminalFont;
		}
	});

	it('hides the original header under its pinned copy unless that row owns focus', async () => {
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource(makeRows('src/pinned.ts', 20)),
				pinFileHeaders: true,
			},
		});
		const originalHeader = () =>
			container.querySelector<HTMLElement>('[data-git-virtual-row-id="file:src/pinned.ts:header"]');
		const focusTarget = originalHeader()?.querySelector<HTMLElement>('button');
		if (!focusTarget) throw new Error('Expected the original header row');
		expect(document.activeElement).not.toBe(focusTarget);
		focusTarget.focus();
		expect(document.activeElement).toBe(focusTarget);
		const viewport = diffViewport(container);
		viewport.scrollTop = 42;
		await fireEvent.scroll(viewport);
		const pinned = await waitFor(() => {
			const element = container.querySelector<HTMLElement>('[data-git-pinned-file-header]');
			expect(element).toBeTruthy();
			return element!;
		});

		expect(pinned.dataset.filePath).toBe('src/pinned.ts');
		expect(originalHeader()?.hasAttribute('inert')).toBe(false);
		expect(originalHeader()?.getAttribute('aria-hidden')).toBe('false');

		focusTarget.blur();
		await tick();

		expect(originalHeader()?.hasAttribute('inert')).toBe(true);
		expect(originalHeader()?.getAttribute('aria-hidden')).toBe('true');
	});

	it('remeasures a mounted row after its width-driven height changes', async () => {
		restoreResizeObserver = installResizeObserverHarness();
		const { container } = render(GitVirtualDiffViewportTestHost, {
			props: {
				source: arrayGitVirtualReviewRowSource([
					makeHeaderRow('src/resize.ts'),
					makeUnifiedRow('src/resize.ts', 0),
				]),
				pinFileHeaders: false,
			},
		});
		await tick();
		const viewport = diffViewport(container);
		ResizeObserverHarness.emit(viewport, 800, 84);
		const row = container.querySelector<HTMLElement>(
			'[data-git-virtual-row-id="file:src/resize.ts:line:0"]',
		);
		if (!row) throw new Error('Expected a mounted diff row');
		ResizeObserverHarness.emit(row, 800, 42);
		await tick();
		const initialHeight = Number.parseFloat(
			container.querySelector<HTMLElement>('[data-git-virtual-diff-sizer]')?.style.height ?? '0',
		);

		ResizeObserverHarness.emit(row, 480, 96);
		await tick();

		const resizedHeight = Number.parseFloat(
			container.querySelector<HTMLElement>('[data-git-virtual-diff-sizer]')?.style.height ?? '0',
		);
		expect(resizedHeight).toBeGreaterThan(initialHeight);
	});

	it('disconnects row observers and typography remeasurement on cleanup', async () => {
		restoreResizeObserver = installResizeObserverHarness();
		const source = arrayGitVirtualReviewRowSource([
			makeHeaderRow('src/cleanup.ts'),
			makeUnifiedRow('src/cleanup.ts', 0),
		]);
		const buildMeasurements = vi.spyOn(source, 'buildVirtualMeasurements');
		const view = render(GitVirtualDiffViewportTestHost, {
			props: { source, pinFileHeaders: false },
		});
		await tick();
		ResizeObserverHarness.emit(diffViewport(view.container), 800, 84);
		const row = view.container.querySelector<HTMLElement>('[data-git-virtual-row]');
		if (!row) throw new Error('Expected a mounted row');
		ResizeObserverHarness.emit(row, 800, 42);
		await tick();

		view.unmount();
		expect(ResizeObserverHarness.instances.every((observer) => observer.observed.size === 0)).toBe(
			true,
		);
		const measurementCalls = buildMeasurements.mock.calls.length;
		document.documentElement.dataset.codeDiffFont = 'departure-mono';
		await new Promise(requestAnimationFrame);
		expect(buildMeasurements).toHaveBeenCalledTimes(measurementCalls);
		delete document.documentElement.dataset.codeDiffFont;
	});
});
