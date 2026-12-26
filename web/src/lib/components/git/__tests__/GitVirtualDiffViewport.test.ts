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
				selectedLineKeys: new Set(),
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

		for (const firstFileRows of [1, 2]) {
			await view.rerender({
				source: arrayGitVirtualReviewRowSource([
					makeHeaderRow('src/first.ts'),
					...Array.from({ length: firstFileRows }, (_, index) =>
						makeUnifiedRow('src/first.ts', index),
					),
					makeHeaderRow('src/second.ts'),
					makeLimitRow('src/second.ts'),
				]),
			});
			await tick();
			expect(scrollToIndex).not.toHaveBeenCalled();
		}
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
});
