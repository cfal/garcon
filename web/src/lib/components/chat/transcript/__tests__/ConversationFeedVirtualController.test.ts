import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness';
import { VirtualListGeometry } from '$lib/virt/virtual-list-geometry.js';
import { VirtualListDomDriver } from '$lib/virt/virtual-list-dom-driver.js';
import type {
	VirtualListSnapshot,
	VirtualTransactionRecord,
} from '$lib/virt/virtual-list-types.js';
import { ConversationFeedVirtualController } from '../conversation-feed-virtual-controller.svelte.js';
import { isConversationTargetLayoutReady } from '../conversation-feed-viewport-geometry.js';
import {
	captureConversationVirtualAnchor,
	ConversationEarlierPrependAnchorOwnership,
	ConversationMountedVirtualItems,
	measureConversationViewportFill,
	readConversationViewportFill,
} from '../conversation-feed-virtual-runtime.js';
import ConversationFeedVirtualControllerTestHost from './ConversationFeedVirtualControllerTestHost.svelte';

interface ControllerExposure {
	controller: ConversationFeedVirtualController;
	transactions: readonly VirtualTransactionRecord[];
	viewport(): HTMLDivElement | null;
	initialEndRestoredCount(): number;
	appendItem(): Promise<void>;
	updateItems(): Promise<void>;
	prependItems(): Promise<void>;
	prependDuring(activity: 'dragging' | 'coasting'): Promise<void>;
	replaceSurface(): Promise<void>;
	setPinned(value: boolean): Promise<void>;
	setViewportHeight(value: number): void;
	resetMeasurements(): Promise<void>;
	hide(): Promise<void>;
	showAtLayout(viewportWidth: number, itemSize: number): Promise<void>;
	prependGroup(): Promise<void>;
	appendGroup(): Promise<void>;
}

function nextFrame(): Promise<void> {
	return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

async function settleController(): Promise<void> {
	await Promise.resolve();
	await nextFrame();
	await Promise.resolve();
}

function publishDocumentVisibility(value: DocumentVisibilityState): void {
	Object.defineProperty(document, 'visibilityState', { configurable: true, value });
	document.dispatchEvent(new Event('visibilitychange'));
}

async function renderController(options?: {
	invalidInitialGeometry?: boolean;
	groupFocusMode?: boolean;
	groupTailCount?: number;
	initialPinned?: boolean;
	initialItemCount?: number;
}): Promise<{
	exposure: ControllerExposure;
	unmount(): void;
}> {
	let exposure: ControllerExposure | undefined;
	const rendered = render(ConversationFeedVirtualControllerTestHost, {
		...options,
		onReady(value) {
			exposure = value;
		},
	});
	await waitFor(() => expect(exposure).toBeDefined());
	await settleController();
	if (!exposure) throw new Error('Expected the virtual controller exposure');
	return { exposure, unmount: rendered.unmount };
}

function snapshot(keys: readonly string[], sizes: readonly number[]): VirtualListSnapshot {
	const geometry = new VirtualListGeometry();
	geometry.setItems(keys, sizes);
	return {
		revision: geometry.revision,
		visibleRange: geometry.range(0, 100),
		overscanRange: geometry.range(0, 100),
		sizerSize: geometry.totalSize(),
		positions: geometry.positionView(),
	};
}

function rowWrapper(view: HTMLElement, index: number): HTMLElement {
	return view.querySelector<HTMLElement>(`[data-chat-virtual-item][data-index="${index}"]`)!;
}

function setRowHeight(view: HTMLElement, index: number, height: number): void {
	Object.defineProperty(rowWrapper(view, index), 'offsetHeight', { configurable: true, value: height });
}

function observeReadingTarget(exposure: ControllerExposure, index: number) {
	const view = exposure.viewport()!;
	const wrapper = rowWrapper(view, index);
	const node = wrapper.querySelector<HTMLElement>('[data-chat-row-id],[data-chat-anchor-id]')!;
	let inset = 0;
	const wrapperRect = () => {
		const item = exposure.controller.snapshot.positions.itemAt(index)!;
		return new DOMRect(0, item.start - view.scrollTop, view.clientWidth, item.size);
	};
	wrapper.getBoundingClientRect = wrapperRect;
	node.getBoundingClientRect = () => {
		const { top, width, height } = wrapperRect();
		return new DOMRect(0, top + inset, width, height - inset);
	};
	const writes: number[] = [];
	const firstWrite = Promise.withResolvers<void>();
	let top = view.scrollTop;
	Object.defineProperty(view, 'scrollTop', {
		configurable: true,
		get: () => top,
		set(value: number) {
			top = value;
			writes.push(value);
			firstWrite.resolve();
		},
	});
	return {
		view, node, writes, firstWrite: firstWrite.promise,
		setInset(value: number) { inset = value; },
	};
}

describe('ConversationFeed virtual policy', () => {
	it('uses existing estimates for passive detached fill without requiring offscreen mounts', () => {
		const measurements = new Map([['visible', 20]]);
		const input = { keys: ['visible', 'offscreen'], estimates: [200, 200],
			measuredSize: (key: string) => measurements.get(key), viewportHeight: 100 };
		expect(readConversationViewportFill(input)).toBe('overflow');
		measurements.set('offscreen', 20);
		expect(readConversationViewportFill(input)).toBe('underfilled');
	});

	it('does not restore or write scroll when measured overflow already classifies', async () => {
		const viewport = document.createElement('div');
		Object.defineProperty(viewport, 'clientHeight', { value: 100 });
		const scrollToIndex = vi.fn();
		const scrollToEnd = vi.fn();
		const restoreReadingAnchor = vi.fn(() => true);
		expect(await measureConversationViewportFill({
			keys: ['synthetic-row'], measuredSize: () => 200, viewport: () => viewport,
			isCurrent: () => true, restoreEnd: false,
			readingAnchor: { key: 'synthetic-row', viewportOffset: 0, fallbackKeys: [] },
			scrollToIndex, scrollToEnd, restoreReadingAnchor,
		})).toBe('overflow');
		expect(scrollToIndex).not.toHaveBeenCalled();
		expect(scrollToEnd).not.toHaveBeenCalled();
		expect(restoreReadingAnchor).not.toHaveBeenCalled();
	});
	it('captures the first eligible painted row and stable fallback keys', () => {
		const current = snapshot(['spacer', 'a', 'b', 'c'], [20, 40, 40, 40]);
		const anchor = captureConversationVirtualAnchor({
			snapshot: current,
			position: {
				paintedOffset: 65,
				logicalOffset: 65,
				distanceFromStart: 65,
				leadingContentReachable: true,
			},
			keys: ['spacer', 'a', 'b', 'c'],
			transcriptKeys: new Set(['a', 'b', 'c']),
			preferTranscript: true,
		});

		expect(anchor).toEqual({
			key: 'b',
			viewportOffset: -5,
			fallbackKeys: ['a', 'c', 'spacer'],
		});
	});

	it('retains mounted rows and treats unreachable leading content as clamped', () => {
		const ownership = new ConversationEarlierPrependAnchorOwnership();
		const anchor = { key: 'b', viewportOffset: 4, fallbackKeys: [] };
		ownership.beginMountedRowRetention(['a', 'b']);
		ownership.carry(anchor, true);

		expect(
			ownership.retainedIndexes(
				[3],
				new Map([
					['a', 5],
					['b', 6],
				]),
			),
		).toEqual([3, 5, 6]);
		expect(
			ownership.preserves('earlier', {
				distanceFromStart: 80,
				leadingContentReachable: false,
			}),
		).toBe(true);
		expect(
			ownership.preserves('later', {
				distanceFromStart: 0,
				leadingContentReachable: true,
			}),
		).toBe(false);
	});

	it('blocks an active clamped scrollbar prepend until the drag ends', () => {
		const ownership = new ConversationEarlierPrependAnchorOwnership();
		ownership.beginMountedRowRetention([], true, true);

		expect(ownership.preserves(null, null, 'scrollbar-drag')).toBe(true);
		expect(ownership.blocksViewportMutation('scrollbar-drag')).toBe(true);
		ownership.finishScrollbarDrag();
		expect(ownership.blocksViewportMutation('scrollbar-drag')).toBe(false);
	});

	it('ignores disconnected or stale mounted row identities', () => {
		const mounted = new ConversationMountedVirtualItems();
		const current = document.createElement('div');
		current.dataset.index = '1';
		current.dataset.chatVirtualItem = 'b';
		document.body.append(current);
		const stale = document.createElement('div');
		stale.dataset.index = '1';
		stale.dataset.chatVirtualItem = 'a';
		document.body.append(stale);
		mounted.add(current);
		mounted.add(stale);

		expect(mounted.transcriptKeys(['a', 'b'], new Set(['a', 'b']))).toEqual(new Set(['b']));
		current.remove();
		expect(mounted.transcriptKeys(['a', 'b'], new Set(['a', 'b']))).toEqual(new Set());
		stale.remove();
	});

	it('captures the first actually painted row instead of an overscan estimate', () => {
		const mounted = new ConversationMountedVirtualItems();
		const viewport = document.createElement('div');
		const overscan = document.createElement('div');
		const visible = document.createElement('div');
		overscan.dataset.index = '0';
		overscan.dataset.chatVirtualItem = 'overscan';
		visible.dataset.index = '1';
		visible.dataset.chatVirtualItem = 'visible';
		document.body.append(viewport, overscan, visible);
		vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 100, 100));
		vi.spyOn(overscan, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -40, 100, 20));
		vi.spyOn(visible, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -3, 100, 20));
		mounted.add(overscan);
		mounted.add(visible);

		expect(
			mounted.visibleAnchor({
				viewport,
				configuredKeys: ['overscan', 'visible'],
				eligibleKeys: new Set(['overscan', 'visible']),
			}),
		).toEqual({ key: 'visible', viewportOffset: -3, fallbackKeys: ['overscan'] });
		viewport.remove();
		overscan.remove();
		visible.remove();
	});

	it('waits for explicitly pending target content', () => {
		const target = document.createElement('div');
		target.dataset.chatLayoutPending = 'true';
		expect(isConversationTargetLayoutReady(target)).toBe(false);
		delete target.dataset.chatLayoutPending;
		expect(isConversationTargetLayoutReady(target)).toBe(true);
	});
});

describe('ConversationFeedVirtualController', () => {
	let restoreResizeObserver: () => void;
	const documentVisibilityDescriptor = Object.getOwnPropertyDescriptor(document, 'visibilityState');

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		cleanup();
		restoreResizeObserver();
		if (documentVisibilityDescriptor) {
			Object.defineProperty(document, 'visibilityState', documentVisibilityDescriptor);
		} else {
			Reflect.deleteProperty(document, 'visibilityState');
		}
	});

	it.each([390, 1280])('keeps the first member visible when a clipped summary dissolves at %i px', async width => {
		const { exposure } = await renderController({ initialPinned: false });
		await exposure.hide();
		await exposure.showAtLayout(width, 35);
		await settleController();
		const { node } = observeReadingTarget(exposure, 3);
		const target = { kind: 'presentation-row', id: 'row-3' } as const;
		expect(await exposure.controller.scrollToTarget(target, { viewportOffset: -50 })).toBe('completed');
		expect(node.getBoundingClientRect().top).toBe(0);
		expect(node.getBoundingClientRect().bottom).toBeGreaterThan(0);
	});

	it('keeps the clipped offset of a row that stays individual after regrouping', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { node } = observeReadingTarget(exposure, 3);
		const target = { kind: 'presentation-row', id: 'row-3', fromRow: true } as const;
		expect(await exposure.controller.scrollToTarget(target, { viewportOffset: -8.25 })).toBe('completed');
		expect(node.getBoundingClientRect().top).toBe(-8.25);
	});

	it.each([390, 1280])('keeps the summary of a clipped tool on screen at %i px', async width => {
		const { exposure } = await renderController({ initialPinned: false, groupFocusMode: true, groupTailCount: 25 });
		await exposure.hide();
		await exposure.showAtLayout(width, 40);
		await settleController();
		const { view, node } = observeReadingTarget(exposure, 0);
		for (const viewportOffset of [-300, -8.25]) {
			const target = { kind: 'presentation-row', id: 'b', fromRow: true } as const;
			expect(await exposure.controller.scrollToTarget(target, { viewportOffset })).toBe('completed');
			expect(node.getBoundingClientRect().top).toBe(0);
		}
		expect(node.getBoundingClientRect().bottom).toBeGreaterThan(0);
		expect(node.getBoundingClientRect().top).toBeLessThan(view.clientHeight);
	});

	it.each([
		{ kind: 'row', index: 3, ordinal: 4, target: { kind: 'row', id: 'row-3' } },
		{ kind: 'group-summary', index: 0, ordinal: 1, target: { kind: 'presentation-row', id: 'b' } },
	] as const)('seeks directly to the captured fractional $kind offset', async ({ kind, index, ordinal, target }) => {
		const { exposure } = await renderController({
			initialPinned: false, groupFocusMode: kind === 'group-summary', groupTailCount: 12,
		});
		const { view, node, writes } = observeReadingTarget(exposure, index);
		const start = exposure.controller.snapshot.positions.itemAt(index)!.start;
		view.scrollTop = start + 8.25;
		const saved = exposure.controller.captureRestoreTarget('view', false);
		expect(saved).toEqual({ kind, ordinal, transcriptViewId: 'view', viewportOffset: -8.25 });
		if (!saved || saved.kind === 'end') throw Error('Expected a detached reader');
		view.scrollTop = 0;
		writes.length = 0;
		expect(await exposure.controller.scrollToTarget(target, { viewportOffset: saved.viewportOffset })).toBe('completed');
		expect(writes).toEqual([start + 8.25]);
		expect(node.getBoundingClientRect().top).toBe(-8.25);
	});

	it('seeks to the saved offset after a width change and still corrects a late inner-row inset', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		await exposure.hide();
		await exposure.showAtLayout(240, 80);
		await settleController();
		const { node, writes, firstWrite, setInset } = observeReadingTarget(exposure, 3);
		const start = exposure.controller.snapshot.positions.itemAt(3)!.start;
		expect(start).toBe(240);
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: 6.5 });
		await firstWrite;
		setInset(13);
		await nextFrame();
		await nextFrame();
		expect(writes).toEqual([start - 6.5]);
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('completed');
		expect(writes).toEqual([start - 6.5, start - 6.5 + 13]);
		expect(node.getBoundingClientRect().top).toBe(6.5);
	});

	it.each([
		{ growingRow: 3, viewportOffset: -60.25 },
		{ growingRow: 2, viewportOffset: 10 },
	])('preserves offset $viewportOffset while row $growingRow first measures', async ({ growingRow, viewportOffset }) => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, node, firstWrite } = observeReadingTarget(exposure, 3);
		setRowHeight(view, growingRow, 120);
		expect(exposure.controller.snapshot.positions.itemAt(growingRow)?.size).toBe(40);
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset });
		await firstWrite;
		ResizeObserverHarness.emit(view, view.clientWidth, view.clientHeight);
		await nextFrame();
		const measured = exposure.controller.snapshot.positions.itemAt(growingRow)?.size;
		const offsetBeforeSettlement = node.getBoundingClientRect().top;
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('completed');
		expect(measured).toBe(120);
		expect(offsetBeforeSettlement).toBe(viewportOffset);
	});

	it('seeks to the wrapper start before measuring an inner DOM anchor offset', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { node, writes, setInset } = observeReadingTarget(exposure, 3);
		const start = exposure.controller.snapshot.positions.itemAt(3)!.start;
		setInset(13);
		expect(await exposure.controller.scrollToTarget(
			{ kind: 'dom-anchor', id: 'row-3' }, { viewportOffset: 6.5 },
		)).toBe('completed');
		expect(writes).toEqual([start, start + 13 - 6.5]);
		expect(node.getBoundingClientRect().top).toBe(6.5);
	});

	it('hands a released bottom clamp to the ready inner node without stacking two corrections', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, node, writes, firstWrite, setInset } = observeReadingTarget(exposure, 10);
		setRowHeight(view, 10, 240);
		setInset(13);
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-10' }, { viewportOffset: -60 });
		await firstWrite;
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('completed');
		expect(node.getBoundingClientRect().top).toBe(-60);
		expect(writes).toEqual([280, 473]);
	});

	it('keeps the keyed row pinned through its first ready remeasurement', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, writes } = observeReadingTarget(exposure, 3);
		setRowHeight(view, 3, 120);
		expect(await exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: -60.25 })).toBe('completed');
		expect(exposure.controller.snapshot.positions.itemAt(3)?.size).toBe(120);
		expect(writes).toEqual([180.25]);
	});

	it.each([[0, 14.5], [11, -12.25]])('clamps the first restore write at row %i', async (index, viewportOffset) => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, writes } = observeReadingTarget(exposure, index);
		const edge = index === 0 ? 0 : view.scrollHeight - view.clientHeight;
		expect(await exposure.controller.scrollToTarget({ kind: 'row', id: `row-${index}` }, { viewportOffset })).toBe('completed');
		expect(writes).toEqual([edge]);
	});

	it('does not scroll away from the top while the saved offset remains out of reach', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, node, firstWrite, writes } = observeReadingTarget(exposure, 1);
		setRowHeight(view, 0, 55);
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-1' }, { viewportOffset: 60 });
		await firstWrite;
		ResizeObserverHarness.emit(view, view.clientWidth, view.clientHeight);
		await nextFrame();
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('completed');
		expect(node.getBoundingClientRect().top).toBe(55);
		expect(writes).toEqual([0]);
	});

	it('does not write for a missing reader or a superseded seek', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { writes } = observeReadingTarget(exposure, 3);
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: -8 });
		const missing = exposure.controller.scrollToTarget({ kind: 'row', id: 'missing' }, { viewportOffset: 5 });
		expect(await seek).toBe('cancelled');
		expect(await missing).toBe('target-missing');
		expect(writes).toEqual([]);
	});

	it('hands measurement ownership to a second restore after the first has written', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const runtime = await import('../conversation-feed-virtual-runtime.js');
		const settleTarget = runtime.settleConversationTarget;
		const finishFirst = Promise.withResolvers<void>();
		using settle = vi.spyOn(runtime, 'settleConversationTarget');
		settle.mockImplementationOnce(async input => {
			const result = await settleTarget(input);
			await finishFirst.promise;
			return result;
		});
		const first = observeReadingTarget(exposure, 3);
		first.node.dataset.chatLayoutPending = 'true';
		const previous = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: -8 });
		await first.firstWrite;

		const second = observeReadingTarget(exposure, 5);
		second.node.dataset.chatLayoutPending = 'true';
		const current = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-5' }, { viewportOffset: 10 });
		await second.firstWrite;
		finishFirst.resolve();
		expect(await previous).toBe('cancelled');
		setRowHeight(second.view, 4, 80);
		ResizeObserverHarness.emit(second.view, second.view.clientWidth, second.view.clientHeight);
		await nextFrame();
		const offsetBeforeSettlement = second.node.getBoundingClientRect().top;
		delete second.node.dataset.chatLayoutPending;
		expect(await current).toBe('completed');
		expect(offsetBeforeSettlement).toBe(10);
		expect(first.writes).toEqual([128]);
		expect(second.writes).toEqual([190, 230]);
	});

	it('centers ordinary navigation but preserves an explicit zero reader offset', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const view = exposure.viewport()!;
		ResizeObserverHarness.emit(view, view.clientWidth, view.clientHeight);
		await settleController();
		const { node, writes } = observeReadingTarget(exposure, 3);
		const target = { kind: 'row', id: 'row-3' } as const;
		expect(await exposure.controller.scrollToTarget(target)).toBe('completed');
		const centered = node.getBoundingClientRect();
		expect(centered.top + centered.height / 2).toBe(view.clientHeight / 2);
		expect(writes).toHaveLength(1);
		writes.length = 0;
		expect(await exposure.controller.scrollToTarget(target, { viewportOffset: 0 })).toBe('completed');
		expect(writes).toEqual([exposure.controller.snapshot.positions.itemAt(3)!.start]);
	});

	it.each(['row', 'dom-anchor'] as const)('keeps geometric measurement during aligned %s navigation', async kind => {
		const { exposure } = await renderController({ initialPinned: false });
		const view = exposure.viewport()!;
		ResizeObserverHarness.emit(view, view.clientWidth, view.clientHeight);
		await settleController();
		const { node, firstWrite, writes } = observeReadingTarget(exposure, 11);
		const maximum = view.scrollHeight - view.clientHeight;
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget(
			{ kind, id: 'row-11' }, kind === 'dom-anchor' ? { viewportOffset: 6.5 } : {},
		);
		await firstWrite;
		ResizeObserverHarness.emit(rowWrapper(view, 9), view.clientWidth, 80);
		await nextFrame();
		const writesBeforeSettlement = [...writes];
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('completed');
		expect(exposure.controller.snapshot.positions.itemAt(9)?.size).toBe(80);
		expect(writesBeforeSettlement).toEqual([maximum]);
	});

	it('leaves the reader in control when they scroll after the first restore write', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const { view, node, writes, firstWrite } = observeReadingTarget(exposure, 3);
		const start = exposure.controller.snapshot.positions.itemAt(3)!.start;
		node.dataset.chatLayoutPending = 'true';
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: -8.25 });
		await firstWrite;
		expect(exposure.controller.cancelForUserIntent('later')).toBe('cancelled');
		view.scrollTop = 200;
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe('cancelled');
		expect(writes).toEqual([start + 8.25, 200]);
	});

	it.each(['completed', 'cancelled'] as const)('releases the measurement anchor on a %s restore', async result => {
		const { exposure } = await renderController({ initialPinned: false });
		const view = exposure.viewport()!;
		ResizeObserverHarness.emit(view, view.clientWidth, view.clientHeight);
		await settleController();
		const { firstWrite, writes, node } = observeReadingTarget(exposure, 3);
		const start = exposure.controller.snapshot.positions.itemAt(3)!.start;
		const preceding = rowWrapper(view, 2);
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: 10 });
		if (result === 'cancelled') {
			node.dataset.chatLayoutPending = 'true';
			await firstWrite;
			exposure.controller.cancelForUserIntent(null);
		} else {
			await seek;
		}
		ResizeObserverHarness.emit(preceding, view.clientWidth, 80);
		delete node.dataset.chatLayoutPending;
		expect(await seek).toBe(result);
		await settleController();
		expect(exposure.controller.snapshot.positions.itemAt(2)?.size).toBe(80);
		expect(writes).toEqual([start - 10]);
	});

	it('restores summary focus after an intervening same-surface publication', async () => {
		const { exposure } = await renderController({ groupFocusMode: true });
		await exposure.setPinned(false);
		const original = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]');
		expect(original).not.toBeNull();
		original?.focus();

		await exposure.prependGroup();
		await exposure.appendGroup();
		await settleController();

		const replacement = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]');
		expect(replacement).not.toBe(original);
		expect(document.activeElement).toBe(replacement);
	});

	it('retains an offscreen focused summary through a regrouping key change', async () => {
		const { exposure } = await renderController({
			groupFocusMode: true,
			groupTailCount: 50,
			initialPinned: false,
		});
		const original = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]');
		expect(original).not.toBeNull();
		original?.focus();
		const viewport = exposure.viewport();
		expect(viewport).not.toBeNull();
		viewport!.scrollTop = 900;
		viewport!.dispatchEvent(new Event('scroll'));
		await settleController();
		expect(document.activeElement).toBe(original);

		await exposure.prependGroup();
		expect(exposure.controller.renderedIndexes(exposure.controller.snapshot)).toContain(0);
		expect(document.querySelector('[data-chat-tool-group]')).not.toBeNull();
		await exposure.appendGroup();
		expect(exposure.controller.renderedIndexes(exposure.controller.snapshot)).toContain(0);
		expect(document.querySelector('[data-chat-tool-group]')).not.toBeNull();
		await settleController();

		const replacement = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]');
		expect(replacement).not.toBe(original);
		expect(document.activeElement).toBe(replacement);
		replacement?.blur();
		expect(exposure.controller.renderedIndexes(exposure.controller.snapshot)).not.toContain(0);
	});

	it.each([false, true])('restores pending summary focus only without hide/reveal before the frame (hidden: %s)', async hidden => {
		const { exposure, unmount } = await renderController({ groupFocusMode: true });
		await exposure.setPinned(false);
		vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame'] });
		try {
			const original = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]')!;
			original.focus();
			await exposure.prependGroup();
			const replacement = document.querySelector<HTMLButtonElement>('[data-chat-tool-group]')!;
			expect(replacement).not.toBe(original);
			const focus = vi.spyOn(replacement, 'focus');
			if (hidden) {
				await exposure.hide();
				await exposure.showAtLayout(400, 40);
			}
			await vi.advanceTimersByTimeAsync(32);
			expect(focus).toHaveBeenCalledTimes(hidden ? 0 : 1);
			expect(document.activeElement === replacement).toBe(!hidden);
		} finally {
			unmount();
			vi.useRealTimers();
		}
	});

	it('attaches one observer to the viewport and items, never the sizer', async () => {
		const { exposure } = await renderController();
		const viewport = exposure.viewport();
		const sizer = document.querySelector<HTMLElement>('[data-controller-sizer]');
		const observer = ResizeObserverHarness.instances[0];

		expect(viewport).not.toBeNull();
		expect(sizer).not.toBeNull();
		expect(observer?.observed.has(viewport!)).toBe(true);
		expect(observer?.observed.has(sizer!)).toBe(false);
		expect(exposure.controller.snapshot.positions.count).toBe(12);
		expect(exposure.controller.isReady()).toBe(true);
		expect(exposure.transactions).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ source: 'replace-surface', scrollWrites: 0 }),
				expect.objectContaining({ source: 'resume', provenance: 'navigation' }),
			]),
		);
	});

	it('captures provider-neutral end and row restoration targets', async () => {
		const { exposure } = await renderController();
		expect(exposure.controller.captureRestoreTarget('view-1', true)).toEqual({ kind: 'end' });

		await exposure.setPinned(false);
		await settleController();
		const target = exposure.controller.captureRestoreTarget('view-1', false);

		expect(target).toEqual(
			expect.objectContaining({
				kind: 'row',
				transcriptViewId: 'view-1',
				ordinal: expect.any(Number),
				viewportOffset: expect.any(Number),
			}),
		);
	});

	it('retries an initially rejected geometry publication', async () => {
		const { exposure } = await renderController({ invalidInitialGeometry: true });

		expect(exposure.transactions).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ source: 'items', rejectionReason: 'length-mismatch' }),
			]),
		);
		expect(exposure.controller.snapshot.positions.count).toBe(12);
	});

	it('publishes pinned appends as follow transactions', async () => {
		const { exposure } = await renderController();
		const before = exposure.transactions.length;

		await exposure.appendItem();
		await settleController();
		const records = exposure.transactions.slice(before);

		expect(records).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ source: 'items', provenance: 'follow', anchorKind: 'end' }),
			]),
		);
		expect(exposure.controller.snapshot.positions.count).toBe(13);
	});

	it('anchors a prepend to committed content when scrolling outruns the rendered range', async () => {
		const { exposure } = await renderController();
		await exposure.setPinned(false);
		const viewport = exposure.viewport();
		if (!viewport) throw new Error('Expected the virtual viewport to be mounted');
		const mountedIndexes = [...document.querySelectorAll<HTMLElement>('[data-chat-virtual-item]')]
			.map((element) => Number(element.dataset.index))
			.filter(Number.isInteger)
			.sort((left, right) => left - right);
		const firstMountedIndex = mountedIndexes[0];
		const preceding = exposure.controller.snapshot.positions.itemAt(firstMountedIndex - 1);
		if (!preceding) throw new Error('Expected an unmounted row before the rendered range');
		viewport.scrollTop = preceding.start + 1;
		const before = exposure.transactions.length;

		await exposure.prependItems();
		await settleController();
		const itemsTransaction = exposure.transactions
			.slice(before)
			.find((candidate) => candidate.source === 'items');

		expect(itemsTransaction).toMatchObject({
			anchorKind: 'item',
			anchorIndex: firstMountedIndex,
		});
	});

	it.each(['dragging', 'coasting'] as const)(
		'defers prepend correction without a physical write while %s',
		async (activity) => {
			const { exposure } = await renderController();
			const before = exposure.transactions.length;

			await exposure.prependDuring(activity);
			await settleController();
			const record = exposure.transactions
				.slice(before)
				.find((candidate) => candidate.source === 'items');

			expect(record).toMatchObject({
				activity,
				provenance: 'follow',
				scrollWrites: 0,
			});
			expect(record?.deviationAfter).toBeGreaterThan(0);
			expect(exposure.controller.viewportPosition()?.leadingContentReachable).toBe(false);
		},
	);

	it('keeps mount and resize corrections off the physical viewport during wheel coasting', async () => {
		const { exposure } = await renderController();
		const viewport = exposure.viewport()!;
		ResizeObserverHarness.emit(viewport, 400, 200);
		await settleController();
		const before = exposure.transactions.length;
		await exposure.showAtLayout(400, 60);
		await exposure.prependDuring('coasting');
		await exposure.appendItem();
		await settleController();
		const item = viewport.querySelector<HTMLElement>('[data-chat-virtual-item]')!;
		Object.defineProperty(item, 'offsetHeight', { configurable: true, value: 80 });
		ResizeObserverHarness.emit(item, 400, 80);
		await settleController();
		const records = exposure.transactions.slice(before);
		expect(records.map(record => record.source)).toEqual(expect.arrayContaining(['items', 'mount', 'resize']));
		expect(records.every(record => record.scrollWrites === 0)).toBe(true);
	});

	it('settles a deferred pinned correction after native activity becomes idle', async () => {
		const { exposure } = await renderController();
		await exposure.prependDuring('coasting');
		const viewport = exposure.viewport();
		if (!viewport) throw new Error('Expected the virtual viewport to be mounted');
		viewport.scrollTop = 0;
		await settleController();
		const before = exposure.transactions.length;

		exposure.controller.setNativeScrollActivity('idle');
		await settleController();
		await waitFor(() =>
			expect(
				exposure.transactions.slice(before).some((candidate) => candidate.scrollWrites > 0),
			).toBe(true),
		);
		const redemption = exposure.transactions
			.slice(before)
			.find((candidate) => candidate.scrollWrites > 0);
		expect(redemption).toMatchObject({
			source: 'programmatic',
			provenance: 'navigation',
			scrollWrites: 1,
			deviationAfter: 0,
		});
		expect(exposure.controller.viewportPosition()?.leadingContentReachable).toBe(true);
	});

	it('defers pinned end requests until native coasting becomes idle', async () => {
		const { exposure } = await renderController();
		const viewport = exposure.viewport();
		if (!viewport) throw new Error('Expected the virtual viewport to be mounted');
		viewport.scrollTop = Math.max(0, viewport.scrollTop - 40);
		exposure.controller.setNativeScrollActivity('coasting');
		const before = exposure.transactions.length;

		exposure.controller.scrollToEnd();
		await settleController();
		expect(exposure.transactions.slice(before).some((record) => record.scrollWrites > 0)).toBe(
			false,
		);

		exposure.controller.setNativeScrollActivity('idle');
		await settleController();
		expect(exposure.transactions.slice(before)).toEqual(
			expect.arrayContaining([
				expect.objectContaining({
					source: 'programmatic',
					provenance: 'navigation',
					scrollWrites: 1,
				}),
			]),
		);
	});

	it('drops a deferred end request after the user detaches from the end', async () => {
		const { exposure } = await renderController();
		exposure.controller.setNativeScrollActivity('coasting');
		const before = exposure.transactions.length;

		exposure.controller.scrollToEnd();
		await exposure.setPinned(false);
		exposure.controller.setNativeScrollActivity('idle');
		await settleController();

		expect(exposure.transactions.slice(before).some((record) => record.scrollWrites > 0)).toBe(
			false,
		);
	});

	it('replaces a surface through an empty generation and one owned target', async () => {
		const { exposure } = await renderController();
		const before = exposure.transactions.length;

		await exposure.replaceSurface();
		await settleController();
		const records = exposure.transactions.slice(before);

		expect(records).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ source: 'replace-surface', scrollWrites: 0 }),
				expect.objectContaining({ source: 'resume', provenance: 'navigation' }),
			]),
		);
		expect(exposure.controller.snapshot.positions.itemAt(0)?.key).toContain('surface-2');
		expect(exposure.controller.viewportPosition()).not.toBeNull();
	});

	it('resets measurements after wholesale estimate changes', async () => {
		const { exposure } = await renderController();
		const initialSize = exposure.controller.snapshot.sizerSize;

		await exposure.resetMeasurements();
		await settleController();
		expect(exposure.controller.snapshot.sizerSize).toBeLessThan(initialSize);
	});

	it('keeps detached passive reads nonmutating and deduplicates one-shot measurement wakeups', async () => {
		const { exposure } = await renderController({ initialPinned: false });
		const viewport = exposure.viewport();
		if (!viewport) throw new Error('Expected a mounted viewport');
		ResizeObserverHarness.emit(viewport, 400, 200);
		await settleController();
		const position = exposure.controller.viewportPosition();
		const before = exposure.transactions.length;
		expect(exposure.controller.readViewportFill()).toBe('overflow');
		expect(exposure.controller.viewportPosition()).toEqual(position);
		expect(exposure.transactions).toHaveLength(before);
		const wake = vi.fn();
		const cleanupWake = exposure.controller.onNextMeasurement(wake);
		await settleController();
		expect(wake).not.toHaveBeenCalled();
		const item = exposure.viewport()?.querySelector<HTMLElement>('[data-chat-virtual-item]');
		if (!item) throw new Error('Expected a mounted transcript item');
		Object.defineProperty(item, 'offsetHeight', { configurable: true, value: 60 });
		ResizeObserverHarness.emit(item, 400, 60);
		await settleController();
		expect(wake).toHaveBeenCalledOnce();
		await settleController();
		expect(wake).toHaveBeenCalledOnce();
		cleanupWake();
	});

	it('refreshes a height-neutral update made at a transient app-hidden height', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController();
		ResizeObserverHarness.emit(exposure.viewport()!, 400, 200);
		await settleController();
		exposure.controller.scrollToEnd();
		await settleController();
		expect(exposure.controller.snapshot.visibleRange).toEqual({ startIndex: 7, endIndex: 11 });

		publishDocumentVisibility('hidden');
		exposure.setViewportHeight(80);
		await exposure.updateItems();
		exposure.setViewportHeight(200);
		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.snapshot.visibleRange).toEqual({ startIndex: 7, endIndex: 11 });
		expect(exposure.controller.isAtEnd()).toBe(true);
	});

	it('restores a detached reader after app-switch layout clamps the page offset', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController({ initialPinned: false });
		exposure.controller.scrollToStart();
		await settleController();
		exposure.controller.scrollBy(240);
		await settleController();
		const viewport = exposure.viewport()!;
		const anchor = exposure.controller.snapshot.positions.itemAt(6)!;
		const viewportOffset = anchor.start - viewport.scrollTop;

		publishDocumentVisibility('hidden');
		exposure.setViewportHeight(400);
		viewport.scrollTop = Math.max(0, viewport.scrollHeight - viewport.clientHeight);
		expect(viewport.scrollTop).toBe(80);
		exposure.setViewportHeight(200);
		publishDocumentVisibility('visible');
		await settleController();

		const restored = exposure.controller.snapshot.positions.itemAt(6)!;
		expect(viewport.scrollTop).toBe(240);
		expect(Math.abs(restored.start - viewport.scrollTop - viewportOffset)).toBeLessThanOrEqual(0.5);
	});

	it('keeps an app-hidden feed suspended when its chat surface changes', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController();

		publishDocumentVisibility('hidden');
		await exposure.replaceSurface();
		expect(exposure.controller.isReady()).toBe(false);
		expect(exposure.controller.viewportPosition()).toBeNull();
		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.isReady()).toBe(true);
		expect(exposure.controller.snapshot.positions.itemAt(0)?.key).toContain('surface-2');
	});

	it('keeps overlapping app and panel hides suspended until both become visible', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController();
		await exposure.hide();

		publishDocumentVisibility('hidden');
		await exposure.showAtLayout(400, 40);
		expect(exposure.controller.isReady()).toBe(false);
		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.isReady()).toBe(true);
	});

	it('keeps cached row heights and skips measurement when hidden width returns unchanged', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		using measureAll = vi.spyOn(VirtualListDomDriver.prototype, 'measureAll');
		const { exposure } = await renderController({ initialItemCount: 2_000 });
		ResizeObserverHarness.emit(exposure.viewport()!, 400, 200);
		await settleController();
		exposure.controller.scrollToEnd();
		await settleController();
		const lastIndex = exposure.controller.snapshot.positions.count - 1;
		expect(exposure.controller.snapshot.positions.itemAt(lastIndex)?.size).toBe(40);
		measureAll.mockClear();

		publishDocumentVisibility('hidden');
		await exposure.showAtLayout(240, 80);
		await exposure.showAtLayout(400, 40);
		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.snapshot.positions.itemAt(lastIndex)?.size).toBe(40);
		expect(measureAll).not.toHaveBeenCalled();
		expect(exposure.controller.renderedIndexes(exposure.controller.snapshot).length).toBeLessThan(100);
	});

	it('remeasures only mounted rows when hidden width changes', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		using measureAll = vi.spyOn(VirtualListDomDriver.prototype, 'measureAll');
		const { exposure } = await renderController({ initialItemCount: 2_000 });
		ResizeObserverHarness.emit(exposure.viewport()!, 400, 200);
		await settleController();
		exposure.controller.scrollToEnd();
		await settleController();
		measureAll.mockClear();
		const mountedBeforeHide = document.querySelectorAll('[data-chat-virtual-item]').length;

		publishDocumentVisibility('hidden');
		await exposure.showAtLayout(240, 80);
		publishDocumentVisibility('visible');
		await settleController();

		expect(measureAll).toHaveBeenCalledOnce();
		const measured = measureAll.mock.results[0]?.value as readonly unknown[];
		expect(measured).toHaveLength(mountedBeforeHide);
		expect(measured.length).toBeLessThan(100);
		expect(exposure.controller.snapshot.positions.itemAt(1_999)?.size).toBe(80);
	});

	it('keeps a full measurement reset made while hidden', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController();
		ResizeObserverHarness.emit(exposure.viewport()!, 400, 200);
		await settleController();
		exposure.controller.scrollToEnd();
		await settleController();
		expect(exposure.controller.snapshot.positions.itemAt(11)?.size).toBe(40);

		publishDocumentVisibility('hidden');
		await exposure.resetMeasurements();
		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.snapshot.positions.itemAt(11)?.size).toBe(40);
	});

	it.each(['requested while the app is hidden', 'in flight when the app hides'])('completes a target scroll %s', async timing => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const { exposure } = await renderController({ initialPinned: false });
		const { node } = observeReadingTarget(exposure, 3);
		const requestedHidden = timing.startsWith('requested');

		if (requestedHidden) publishDocumentVisibility('hidden');
		const seek = exposure.controller.scrollToTarget({ kind: 'row', id: 'row-3' }, { viewportOffset: 6.5 });
		if (!requestedHidden) publishDocumentVisibility('hidden');
		publishDocumentVisibility('visible');

		expect(await seek).toBe('completed');
		expect(node.getBoundingClientRect().top).toBe(6.5);
	});

	it('starts suspended when created while the app is hidden', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		publishDocumentVisibility('hidden');
		const { exposure } = await renderController();
		expect(exposure.controller.isReady()).toBe(false);

		publishDocumentVisibility('visible');
		await settleController();

		expect(exposure.controller.isReady()).toBe(true);
		expect(exposure.controller.isAtEnd()).toBe(true);
	});

	it('does not suspend for document visibility outside iOS WebKit', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(false);
		const { exposure } = await renderController();

		publishDocumentVisibility('hidden');
		expect(exposure.controller.isReady()).toBe(true);
		await exposure.replaceSurface();
		expect(exposure.controller.isReady()).toBe(true);
		const { exposure: hiddenExposure } = await renderController();
		publishDocumentVisibility('visible');
		expect(exposure.controller.isReady()).toBe(true);
		expect(hiddenExposure.controller.isReady()).toBe(true);
	});

	it('removes its document visibility listener on unmount', async () => {
		using ios = vi.spyOn(Object.getPrototypeOf(CSS) as typeof CSS, 'supports');
		ios.mockReturnValue(true);
		const addListener = vi.spyOn(document, 'addEventListener');
		const removeListener = vi.spyOn(document, 'removeEventListener');
		try {
			const { unmount } = await renderController();
			const visibilityListener = addListener.mock.calls.find(([type]) => type === 'visibilitychange')?.[1];
			expect(visibilityListener).toBeTypeOf('function');
			unmount();
			expect(
				removeListener.mock.calls.some(
					([type, listener]) => type === 'visibilitychange' && listener === visibilityListener,
				),
			).toBe(true);
		} finally {
			cleanup();
			addListener.mockRestore();
			removeListener.mockRestore();
		}
	});

	it.each([true, false])('wakes measurement once when a hidden surface becomes ready (pinned %s)', async initialPinned => {
		const { exposure } = await renderController({ initialPinned });
		await exposure.hide();
		expect(exposure.controller.isReady()).toBe(false);
		const wake = vi.fn();
		const cleanupWake = exposure.controller.onNextMeasurement(wake);
		await settleController();
		expect(wake).not.toHaveBeenCalled();
		await exposure.showAtLayout(400, 40);
		await settleController();
		expect(exposure.controller.isReady()).toBe(true);
		expect(wake).toHaveBeenCalledOnce();
		await settleController();
		expect(wake).toHaveBeenCalledOnce();
		cleanupWake();
	});

	it('invalidates hidden row measurements when the viewport width changes', async () => {
		const { exposure } = await renderController();
		exposure.controller.scrollToEnd();
		await settleController();

		await exposure.hide();
		await exposure.showAtLayout(240, 80);
		await settleController();

		expect(exposure.controller.isReady()).toBe(true);
		expect(exposure.controller.snapshot.positions.itemAt(11)?.size).toBe(80);
		const viewport = exposure.viewport();
		expect(viewport).not.toBeNull();
		expect(
			Math.abs(
				exposure.controller.snapshot.sizerSize -
					((viewport?.scrollTop ?? 0) + (viewport?.clientHeight ?? 0)),
			),
		).toBeLessThanOrEqual(0.5);
	});

	it('retains hidden row measurements when the viewport width is unchanged', async () => {
		const { exposure } = await renderController();
		exposure.controller.scrollToEnd();
		await settleController();

		await exposure.hide();
		await exposure.showAtLayout(400, 80);
		await settleController();

		expect(exposure.controller.snapshot.positions.itemAt(11)?.size).toBe(40);
		const viewport = exposure.viewport();
		expect(viewport).not.toBeNull();
		expect(
			Math.abs(
				exposure.controller.snapshot.sizerSize -
					((viewport?.scrollTop ?? 0) + (viewport?.clientHeight ?? 0)),
			),
		).toBeLessThanOrEqual(0.5);
	});

	it('preserves a hidden reading anchor when the viewport width changes', async () => {
		const { exposure } = await renderController();
		await exposure.setPinned(false);
		exposure.controller.scrollToStart();
		await settleController();
		exposure.controller.scrollBy(240);
		await settleController();
		const viewport = exposure.viewport();
		const before = exposure.controller.snapshot.positions.itemAt(6);
		if (!viewport || !before) throw new Error('Expected the reading row to be available');
		const viewportOffset = before.start - viewport.scrollTop;

		await exposure.hide();
		await exposure.showAtLayout(240, 80);
		await settleController();

		const after = exposure.controller.snapshot.positions.itemAt(6);
		expect(after?.size).toBe(80);
		expect(Math.abs((after?.start ?? 0) - viewport.scrollTop - viewportOffset)).toBeLessThanOrEqual(
			0.5,
		);
	});

	it.each([
		'data-interface-font',
		'data-chat-feed-font',
		'data-chat-feed-font-size',
		'data-chat-code-font',
		'data-chat-output-font',
		'data-chat-output-font-size',
		'data-code-diff-font-size',
	])(
		'remeasures hidden typography and restores the reading row after %s changes',
		async (attribute) => {
			const { exposure, unmount } = await renderController({ initialPinned: false });
			try {
				exposure.controller.scrollToStart();
				await settleController();
				exposure.controller.scrollBy(240);
				await settleController();
				const viewport = exposure.viewport()!;
				const offset = exposure.controller.snapshot.positions.itemAt(6)!.start - viewport.scrollTop;
				await exposure.hide();
				document.documentElement.setAttribute(attribute, 'departure-mono');
				await settleController();
				await exposure.showAtLayout(400, 80);
				await settleController();
				const row = exposure.controller.snapshot.positions.itemAt(6)!;
				expect(row.size).toBe(80);
				expect(Math.abs(row.start - viewport.scrollTop - offset)).toBeLessThanOrEqual(0.5);
			} finally {
				unmount();
				document.documentElement.removeAttribute(attribute);
			}
		},
	);

	it.each([
		['data-ui-zoom', '100', '125'],
		['data-display-density', 'default', 'compact'],
	])('resets measurements only when %s changes scale', async (attribute, initial, next) => {
		const root = document.documentElement;
		root.setAttribute(attribute, initial);
		const { exposure, unmount } = await renderController();
		const updates = () => exposure.transactions.filter(record => record.source === 'items').length;
		try {
			expect(updates()).toBe(1);
			root.setAttribute(attribute, initial);
			await settleController();
			expect(updates()).toBe(1);
			await exposure.showAtLayout(400, 80);
			root.setAttribute(attribute, next);
			await settleController();
			expect(updates()).toBe(2);
			expect(exposure.controller.snapshot.positions.itemAt(11)?.size).toBe(80);
		} finally {
			unmount();
			root.removeAttribute(attribute);
		}
	});

	it('preserves the visible reading row when typography changes while unpinned', async () => {
		const { exposure, unmount } = await renderController({ initialPinned: false });
		try {
			exposure.controller.scrollToStart();
			await settleController();
			exposure.controller.scrollBy(240);
			await settleController();
			const viewport = exposure.viewport()!;
			const before = exposure.controller.snapshot.positions.itemAt(6)!;
			const offset = before.start - viewport.scrollTop;
			const transactionCount = exposure.transactions.length;
			await exposure.showAtLayout(400, 80);
			document.documentElement.dataset.chatFeedFont = 'departure-mono';
			await settleController();
			expect(
				exposure.transactions.slice(transactionCount).find((record) => record.source === 'items'),
			).toMatchObject({ anchorKind: 'item', anchorIndex: 6 });
			const after = exposure.controller.snapshot.positions.itemAt(6)!;
			expect(after.size).toBe(80);
			expect(after.key).toBe(before.key);
			expect(Math.abs(after.start - viewport.scrollTop - offset)).toBeLessThanOrEqual(0.5);
		} finally {
			unmount();
			delete document.documentElement.dataset.chatFeedFont;
		}
	});

	it('preserves end following and releases font observers on removal', async () => {
		const fonts = new EventTarget();
		const addListener = vi.spyOn(fonts, 'addEventListener');
		const removeListener = vi.spyOn(fonts, 'removeEventListener');
		const original = Object.getOwnPropertyDescriptor(document, 'fonts');
		Object.defineProperty(document, 'fonts', { configurable: true, value: fonts });
		try {
			const { exposure, unmount } = await renderController();
			const fontListener = addListener.mock.calls.find(([type]) => type === 'loadingdone')?.[1];
			expect(fontListener).toBeTypeOf('function');
			exposure.controller.scrollToEnd();
			await settleController();
			const before = exposure.transactions.length;
			fonts.dispatchEvent(new Event('loadingdone'));
			await settleController();
			expect(exposure.controller.isAtEnd()).toBe(true);
			expect(
				exposure.transactions
					.slice(before)
					.some((record) => record.source === 'items' && record.anchorKind === 'end'),
			).toBe(true);
			unmount();
			expect(removeListener).toHaveBeenCalledWith('loadingdone', fontListener);
			const count = exposure.transactions.length;
			fonts.dispatchEvent(new Event('loadingdone'));
			await settleController();
			expect(exposure.transactions).toHaveLength(count);
		} finally {
			cleanup();
			addListener.mockRestore();
			removeListener.mockRestore();
			if (original) Object.defineProperty(document, 'fonts', original);
			else Reflect.deleteProperty(document, 'fonts');
		}
	});

	it('owns every programmatic scroll synchronously and destroys idempotently', async () => {
		const { exposure, unmount } = await renderController();

		exposure.controller.scrollToStart();
		await Promise.resolve();
		expect(exposure.controller.ownsScrollPosition()).toBe(true);
		await settleController();
		expect(exposure.controller.ownsScrollPosition()).toBe(false);

		exposure.controller.destroy();
		exposure.controller.destroy();
		expect(exposure.controller.isReady()).toBe(false);
		unmount();
	});
});
