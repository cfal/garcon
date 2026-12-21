import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import { createAnimationFrameResizeObserver } from '../animation-frame-resize-observer.js';

function animationFrame(): Promise<void> {
	return new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

function widths(entries: readonly ResizeObserverEntry[]): [Element, number][] {
	return entries.map((entry) => [entry.target, entry.contentRect.width]);
}

describe('createAnimationFrameResizeObserver', () => {
	let restoreResizeObserver: () => void;
	const first = document.createElement('div');
	const second = document.createElement('div');

	beforeEach(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});

	afterEach(() => {
		restoreResizeObserver();
	});

	it('delivers the latest entry per target once, in the next animation frame', async () => {
		const onResize = vi.fn();
		const observer = createAnimationFrameResizeObserver(onResize);
		observer.observe(first);
		observer.observe(second);

		ResizeObserverHarness.emit(first, 10);
		ResizeObserverHarness.emit(second, 20);
		ResizeObserverHarness.emit(first, 30);
		expect(onResize).not.toHaveBeenCalled();

		await animationFrame();
		expect(onResize).toHaveBeenCalledOnce();
		expect(widths(onResize.mock.calls[0]![0])).toEqual([
			[first, 30],
			[second, 20],
		]);

		ResizeObserverHarness.emit(second, 40);
		await animationFrame();
		expect(onResize).toHaveBeenCalledTimes(2);
		expect(widths(onResize.mock.calls[1]![0])).toEqual([[second, 40]]);
		observer.disconnect();
	});

	it('drops a pending entry for an unobserved target', async () => {
		const onResize = vi.fn();
		const observer = createAnimationFrameResizeObserver(onResize);
		observer.observe(first);
		observer.observe(second);

		ResizeObserverHarness.emit(first, 10);
		ResizeObserverHarness.emit(second, 20);
		observer.unobserve(first);
		await animationFrame();
		expect(widths(onResize.mock.calls[0]![0])).toEqual([[second, 20]]);

		ResizeObserverHarness.emit(second, 30);
		observer.unobserve(second);
		await animationFrame();
		expect(onResize).toHaveBeenCalledOnce();
		observer.disconnect();
	});

	it('cancels a pending delivery and stops observing on disconnect', async () => {
		const onResize = vi.fn();
		const observer = createAnimationFrameResizeObserver(onResize);
		observer.observe(first);

		ResizeObserverHarness.emit(first, 10);
		observer.disconnect();
		await animationFrame();
		expect(onResize).not.toHaveBeenCalled();
		expect(() => ResizeObserverHarness.emit(first, 20)).toThrow(
			'No ResizeObserver is watching the target element.',
		);
	});
});
