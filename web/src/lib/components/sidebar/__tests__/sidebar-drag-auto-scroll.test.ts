import { afterEach, describe, expect, it, vi } from 'vitest';
import { SidebarDragAutoScroller } from '../sidebar-drag-auto-scroll';

const FRAME_60HZ = 1000 / 60;
const EDGE_FRAME_PX = 0.65 * FRAME_60HZ;
const inBand = (depth: number) => (depth / 52) * EDGE_FRAME_PX;

function viewport(height: number, content: { scrollHeight: number; clientHeight: number }) {
	const element = document.createElement('div');
	let scrollTop = 0;
	Object.defineProperties(element, {
		getBoundingClientRect: { configurable: true, value: () => new DOMRect(0, 0, 320, height) },
		scrollTop: {
			get: () => scrollTop,
			set: (value: number) => {
				scrollTop = value;
			},
		},
		scrollHeight: { value: content.scrollHeight },
		clientHeight: { value: content.clientHeight },
	});
	return element;
}

function setup(input: { height?: number; maxScrollTop?: () => number } = {}) {
	const element = viewport(input.height ?? 600, { scrollHeight: 3000, clientHeight: 600 });
	const scrollBy = vi.fn((delta: number) => {
		element.scrollTop += delta;
	});
	let now = 0;
	let nextHandle = 1;
	const frames = new Map<number, FrameRequestCallback>();
	vi.spyOn(performance, 'now').mockImplementation(() => now);
	vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
		frames.set(nextHandle, callback);
		return nextHandle++;
	});
	vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((handle: number) => {
		frames.delete(handle);
	});
	const scroller = new SidebarDragAutoScroller({
		viewport: () => element,
		scrollBy,
		maxScrollTop: input.maxScrollTop ?? (() => 2400),
	});
	const step = (ms = FRAME_60HZ) => {
		now += ms;
		const [handle, callback] = frames.entries().next().value ?? [];
		if (handle === undefined || !callback) return;
		frames.delete(handle);
		callback(now);
	};
	const run = (count: number, ms = FRAME_60HZ) => {
		for (let index = 0; index < count; index += 1) step(ms);
	};
	const enter = (y: number, x = 100) => {
		scroller.updatePointer(x, 300, true);
		scroller.updatePointer(x, y, true);
	};
	return { scroller, element, scrollBy, step, run, enter, pending: () => frames.size };
}

describe('SidebarDragAutoScroller', () => {
	afterEach(() => {
		vi.restoreAllMocks();
		vi.useRealTimers();
	});

	it('leaves a pointer that starts inside an edge band alone until it moves toward the edge', () => {
		const { scroller, scrollBy, pending } = setup();
		scroller.updatePointer(100, 580, true);
		scroller.updatePointer(220, 580, true);
		scroller.updatePointer(220, 581, true);
		expect(pending()).toBe(0);
		scroller.updatePointer(220, 582, true);
		expect(pending()).toBe(1);
		expect(scrollBy).not.toHaveBeenCalled();
	});

	it('arms only the edge the pointer moves toward', () => {
		const { scroller, scrollBy, step, pending } = setup();
		scroller.updatePointer(100, 580, true);
		scroller.updatePointer(100, 560, true);
		expect(pending()).toBe(0);
		scroller.updatePointer(100, 585, true);
		step();
		expect(scrollBy).toHaveBeenCalledTimes(1);
		expect(scrollBy).toHaveBeenLastCalledWith(Math.trunc(inBand(37)));
	});

	it('arms an edge when the pointer enters its band from outside, not while resting inside it', () => {
		const { scroller, element, scrollBy, run, pending } = setup();
		element.scrollTop = 500;
		scroller.updatePointer(100, 53, true);
		scroller.updatePointer(100, 51.5, true);
		expect(pending()).toBe(1);
		run(10);
		expect(scrollBy).toHaveBeenCalledTimes(1);
		expect(scrollBy).toHaveBeenLastCalledWith(-1);

		scroller.reset();
		scroller.updatePointer(100, 547, true);
		scroller.updatePointer(100, 548.5, true);
		run(10);
		expect(scrollBy).toHaveBeenLastCalledWith(1);

		scroller.reset();
		scroller.updatePointer(100, 51, true);
		scroller.updatePointer(100, 50.5, true);
		expect(pending()).toBe(0);
	});

	it('scales the step by depth inside the band with fractional carry', () => {
		const shallow = setup();
		shallow.enter(548.1);
		shallow.step();
		expect(shallow.scrollBy).not.toHaveBeenCalled();
		shallow.run(48);
		expect(shallow.scrollBy).toHaveBeenLastCalledWith(1);

		const deep = setup();
		deep.enter(599);
		deep.step();
		expect(deep.scrollBy).toHaveBeenCalledTimes(1);
		expect(deep.scrollBy).toHaveBeenLastCalledWith(Math.trunc(inBand(51)));
	});

	it('steps upward smoothly and refuses downward movement inside fold padding', () => {
		const { element, scroller, scrollBy, pending, step, enter } = setup({
			maxScrollTop: () => 100,
		});
		element.scrollTop = 400;
		enter(600, 20);
		step();
		expect(scrollBy).not.toHaveBeenCalled();
		expect(pending()).toBe(0);
		scroller.updatePointer(20, 0, true);
		step();
		expect(element.scrollTop).toBe(390);
	});
	it.each([
		{ name: 'shallow', hz: 60, y: 549, expected: 12, tolerance: 0 },
		{ name: 'shallow', hz: 120, y: 549, expected: 12, tolerance: 0 },
		{ name: 'deep', hz: 60, y: 600, expected: 650, tolerance: 1 },
		{ name: 'deep', hz: 120, y: 600, expected: 650, tolerance: 1 },
	])('covers $name movement at $hz Hz for one second', ({ hz, y, expected, tolerance }) => {
		const { element, enter, run } = setup();
		enter(y);
		run(hz, 1000 / hz);
		expect(Math.abs(element.scrollTop - expected)).toBeLessThanOrEqual(tolerance);
	});

	it('keeps scrolling while the pointer rests in the band and limits a stalled frame', () => {
		const { element, scrollBy, run, step, enter } = setup();
		enter(600);
		run(5);
		expect(scrollBy).toHaveBeenCalledTimes(5);
		step(1000);
		expect(scrollBy).toHaveBeenLastCalledWith(Math.trunc(0.65 * 64));
		expect(element.scrollTop).toBe(Math.trunc(5 * EDGE_FRAME_PX + 0.65 * 64));
	});

	it('stops at the physical end of the content', () => {
		const { element, scrollBy, run, pending, enter } = setup();
		enter(600);
		run(300);
		expect(element.scrollTop).toBe(2400);
		expect(scrollBy).toHaveBeenCalledTimes(Math.ceil(2400 / EDGE_FRAME_PX));
		expect(pending()).toBe(0);
	});

	it('never scrolls past the caller bound or above the start', () => {
		const bounded = setup({ maxScrollTop: () => 240 });
		bounded.enter(600);
		bounded.run(40);
		expect(bounded.element.scrollTop).toBe(240);
		expect(bounded.scrollBy.mock.calls.every(([delta]) => delta > 0)).toBe(true);
		expect(bounded.pending()).toBe(0);

		const rising = setup();
		rising.element.scrollTop = 30;
		rising.enter(0);
		rising.run(40);
		expect(rising.element.scrollTop).toBe(0);
		expect(rising.pending()).toBe(0);

		const unscrollable = setup({ maxScrollTop: () => 0 });
		unscrollable.enter(600);
		unscrollable.run(5);
		expect(unscrollable.scrollBy).not.toHaveBeenCalled();
	});

	it('stops as soon as the pointer is no longer active inside the viewport', () => {
		const { scroller, scrollBy, run, pending, enter } = setup();
		enter(600);
		run(2);
		const before = scrollBy.mock.calls.length;
		scroller.updatePointer(100, 600, false);
		expect(pending()).toBe(0);
		run(3);
		scroller.updatePointer(400, 600, true);
		scroller.updatePointer(100, 700, true);
		run(3);
		expect(scrollBy).toHaveBeenCalledTimes(before);
		scroller.updatePointer(100, 600, true);
		run(2);
		expect(scrollBy).toHaveBeenCalledTimes(before + 2);
		scroller.stop();
		expect(pending()).toBe(0);
	});

	it('forgets the armed edges on reset so a new gesture starts unarmed', () => {
		const { scroller, scrollBy, run, pending, enter } = setup();
		enter(600);
		run(2);
		scroller.reset();
		expect(pending()).toBe(0);
		scroller.updatePointer(100, 600, true);
		scroller.updatePointer(150, 600, true);
		run(3);
		expect(scrollBy).toHaveBeenCalledTimes(2);
	});

	it('ends the loop when a scroll callback stops scrolling', () => {
		const harness = setup();
		harness.scrollBy.mockImplementation(() => harness.scroller.stop());
		harness.enter(600);
		harness.run(4);
		expect(harness.scrollBy).toHaveBeenCalledTimes(1);
		expect(harness.pending()).toBe(0);
	});

	it('ends the loop when a scroll callback resets the gesture', () => {
		const harness = setup();
		harness.scrollBy.mockImplementation(() => harness.scroller.reset());
		harness.enter(600);
		harness.run(4);
		expect(harness.scrollBy).toHaveBeenCalledTimes(1);
		expect(harness.pending()).toBe(0);
	});

	it('narrows the band on short viewports and ignores empty ones', () => {
		const short = setup({ height: 100 });
		short.scroller.updatePointer(100, 50, true);
		short.scroller.updatePointer(100, 70, true);
		expect(short.pending()).toBe(0);
		short.scroller.updatePointer(100, 90, true);
		short.step();
		expect(short.scrollBy).toHaveBeenCalledTimes(1);
		expect(short.scrollBy).toHaveBeenLastCalledWith(Math.trunc((15 / 25) * EDGE_FRAME_PX));

		const empty = setup({ height: 0 });
		empty.scroller.updatePointer(100, 0, true);
		expect(empty.pending()).toBe(0);
	});

	it('reuses measured viewport bounds', () => {
		const { element, scroller, step, scrollBy } = setup();
		const bounds = element.getBoundingClientRect();
		const measure = vi.spyOn(element, 'getBoundingClientRect');
		scroller.updatePointer(10, 300, true, bounds);
		scroller.updatePointer(10, 600, true, bounds);
		step();
		expect(measure).not.toHaveBeenCalled();
		expect(scrollBy).toHaveBeenCalledOnce();
	});
	it('does nothing without a viewport', () => {
		const frame = vi.spyOn(window, 'requestAnimationFrame');
		const scrollBy = vi.fn();
		const scroller = new SidebarDragAutoScroller({
			viewport: () => null,
			scrollBy,
			maxScrollTop: () => 0,
		});
		scroller.updatePointer(100, 0, true);
		expect(frame).not.toHaveBeenCalled();
		scroller.reset();
		scroller.updatePointer(100, 0, true);
		expect(frame).not.toHaveBeenCalled();
	});

	it('advances on Vitest fake animation frames', () => {
		vi.useFakeTimers();
		const element = viewport(600, { scrollHeight: 3000, clientHeight: 600 });
		const scrollBy = vi.fn((delta: number) => {
			element.scrollTop += delta;
		});
		const scroller = new SidebarDragAutoScroller({
			viewport: () => element,
			scrollBy,
			maxScrollTop: () => 2400,
		});
		scroller.updatePointer(100, 300, true);
		scroller.updatePointer(100, 600, true);
		vi.advanceTimersToNextFrame();
		expect(scrollBy).toHaveBeenCalledTimes(1);
		vi.advanceTimersByTime(1000);
		expect(element.scrollTop).toBeGreaterThan(600);
		expect(element.scrollTop).toBeLessThan(700);
		scroller.stop();
	});
});
