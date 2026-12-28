import { describe, expect, it, vi } from 'vitest';
import { observeConversationViewportScrollGestures } from '../conversation-scroll-gesture.js';

function dispatchTouch(
	node: HTMLElement,
	type: 'touchstart' | 'touchmove' | 'touchend' | 'touchcancel',
	touches: readonly { identifier: number; clientY: number }[],
): void {
	const event = new Event(type, { bubbles: true });
	Object.defineProperty(event, 'touches', { value: touches });
	node.dispatchEvent(event);
}

function dispatchPointer(
	node: HTMLElement,
	type: 'pointerdown' | 'pointerup' | 'pointercancel',
	input: {
		pointerId: number;
		button?: number;
		pointerType?: string;
	},
): void {
	const event = new Event(type, { bubbles: true });
	Object.defineProperties(event, {
		pointerId: { value: input.pointerId },
		button: { value: input.button ?? 0 },
		pointerType: { value: input.pointerType ?? 'mouse' },
	});
	node.dispatchEvent(event);
}

describe('conversation viewport scroll gestures', () => {
	it('marks only vertical feed pixel wheels on touch WebKit for coasting', () => {
		const node = document.createElement('div');
		document.body.append(node);
		const pre = node.appendChild(document.createElement('pre'));
		const code = pre.appendChild(document.createTextNode('code'));
		pre.style.overflowX = 'auto';
		pre.style.overflowY = 'auto';
		Object.defineProperties(pre, { clientHeight: { value: 40 }, scrollHeight: { configurable: true, value: 100 } });
		const supports = vi.fn().mockReturnValue(false);
		vi.stubGlobal('CSS', { supports });
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);
		const wheel = (target: Node, options: WheelEventInit = {}) => {
			const event = new WheelEvent('wheel', { bubbles: true, deltaY: -10, ...options });
			Object.defineProperty(event, 'ctrlKey', { value: options.ctrlKey ?? false });
			target.dispatchEvent(event);
		};
		try {
			pre.scrollTop = 20;
			wheel(code);
			expect(report).toHaveBeenLastCalledWith(expect.objectContaining({ nativeWheel: false }));
			supports.mockReturnValue(true);
			report.mockClear();
			wheel(node, { deltaMode: 1 });
			expect(report).toHaveBeenCalledTimes(1);
			expect(report).toHaveBeenCalledWith(
				expect.objectContaining({ direction: 'earlier', nativeWheel: false }),
			);
			report.mockClear();
			wheel(node, { ctrlKey: true });
			wheel(node, { deltaY: 0, deltaX: 10 });
			wheel(code);
			wheel(code, { deltaY: 10 });
			expect(report).not.toHaveBeenCalled();

			pre.scrollTop = 0;
			wheel(code);
			pre.scrollTop = 60;
			wheel(code, { deltaY: 10 });
			Object.defineProperty(pre, 'scrollHeight', { value: 41 });
			pre.scrollTop = 1;
			wheel(code);
			expect(supports).toHaveBeenCalledWith('-webkit-touch-callout', 'none');
			expect(report.mock.calls.map(([intent]) => [intent.direction, intent.nativeWheel])).toEqual([
				['earlier', true],
				['later', true],
				['earlier', true],
			]);
		} finally {
			cleanup();
			node.remove();
			vi.unstubAllGlobals();
		}
	});

	it('continues with the remaining finger after the tracked touch ends', () => {
		const node = document.createElement('div');
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);

		dispatchTouch(node, 'touchstart', [{ identifier: 1, clientY: 100 }]);
		dispatchTouch(node, 'touchstart', [
			{ identifier: 1, clientY: 100 },
			{ identifier: 2, clientY: 300 },
		]);
		dispatchTouch(node, 'touchmove', [
			{ identifier: 1, clientY: 120 },
			{ identifier: 2, clientY: 300 },
		]);
		dispatchTouch(node, 'touchend', [{ identifier: 2, clientY: 300 }]);
		dispatchTouch(node, 'touchmove', [{ identifier: 2, clientY: 280 }]);

		expect(report.mock.calls).toEqual([
			[{ direction: null, touch: 'start', contact: 'start' }],
			[{ direction: 'earlier', touch: 'move', contact: null }],
			[{ direction: 'later', touch: 'move', contact: null }],
		]);
		cleanup();
		node.dispatchEvent(new WheelEvent('wheel', { deltaY: -1 }));
		expect(report).toHaveBeenCalledTimes(3);
	});

	it('delivers the terminal end signal when the last finger lifts', () => {
		const node = document.createElement('div');
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);

		dispatchTouch(node, 'touchstart', [{ identifier: 1, clientY: 100 }]);
		dispatchTouch(node, 'touchmove', [{ identifier: 1, clientY: 120 }]);
		dispatchTouch(node, 'touchend', []);

		expect(report.mock.calls).toEqual([
			[{ direction: null, touch: 'start', contact: 'start' }],
			[{ direction: 'earlier', touch: 'move', contact: null }],
			[{ direction: null, touch: 'end', contact: 'end' }],
		]);
		cleanup();
	});

	it('delivers the terminal cancel signal as an end', () => {
		const node = document.createElement('div');
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);

		dispatchTouch(node, 'touchstart', [{ identifier: 1, clientY: 100 }]);
		dispatchTouch(node, 'touchmove', [{ identifier: 1, clientY: 120 }]);
		dispatchTouch(node, 'touchcancel', []);

		expect(report.mock.calls).toEqual([
			[{ direction: null, touch: 'start', contact: 'start' }],
			[{ direction: 'earlier', touch: 'move', contact: null }],
			[{ direction: null, touch: 'end', contact: 'end' }],
		]);
		cleanup();
	});

	it('reports pointer press start and end without a scroll direction', () => {
		const node = document.createElement('div');
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);

		dispatchPointer(node, 'pointerdown', { pointerId: 1 });
		dispatchPointer(node, 'pointerup', { pointerId: 1 });

		expect(report.mock.calls).toEqual([
			[{ direction: null, touch: null, contact: 'start' }],
			[{ direction: null, touch: null, contact: 'end' }],
		]);
		cleanup();
	});

	it('reports pointer cancellation as a contact end', () => {
		const node = document.createElement('div');
		const report = vi.fn();
		const cleanup = observeConversationViewportScrollGestures(node, report);

		dispatchPointer(node, 'pointerdown', { pointerId: 1 });
		dispatchPointer(node, 'pointercancel', { pointerId: 1 });

		expect(report.mock.calls).toEqual([
			[{ direction: null, touch: null, contact: 'start' }],
			[{ direction: null, touch: null, contact: 'end' }],
		]);
		cleanup();
	});
});
