import { expect, it, vi } from 'vitest';
import {
	guardInteractOutside,
	isOffViewportRootPointerEvent,
	shouldIgnoreInteractOutside,
} from '../interact-outside-guard.js';

function pointer(target: Element, clientX = -1, clientY = -1) {
	const event = new PointerEvent('pointerdown', { cancelable: true });
	Object.defineProperties(event, {
		target: { value: target },
		clientX: { value: clientX },
		clientY: { value: clientY },
	});
	return event;
}

it.each(['html', 'body'])('only filters invalid pointer coordinates on %s', (tag) => {
	const root = document.querySelector(tag)!;
	expect(isOffViewportRootPointerEvent(pointer(root))).toBe(true);
	expect(isOffViewportRootPointerEvent(pointer(root, 1, -1))).toBe(true);
	expect(isOffViewportRootPointerEvent(pointer(root, NaN, 1))).toBe(true);
	expect(isOffViewportRootPointerEvent(pointer(root, 0, 0))).toBe(false);
	expect(isOffViewportRootPointerEvent(pointer(root, 12, 24))).toBe(false);
	expect(isOffViewportRootPointerEvent(new Event('focus'))).toBe(false);
	expect(shouldIgnoreInteractOutside(pointer(root), null)).toBe(true);
});

it('keeps overlay and button hits even at negative coordinates', () => {
	const overlay = document.createElement('div');
	overlay.dataset.slot = 'dialog-overlay';
	expect(isOffViewportRootPointerEvent(pointer(overlay))).toBe(false);
	expect(isOffViewportRootPointerEvent(pointer(document.createElement('button')))).toBe(false);
});

it('rejects stale clicks inside content or retargeted through its composed path', () => {
	const content = document.createElement('div');
	const child = document.createElement('button');
	content.append(child);
	child.addEventListener('click', (event) => {
		expect(shouldIgnoreInteractOutside(event, content)).toBe(true);
	}, { once: true });
	child.click();
	const event = pointer(document.body, 10, 10);
	vi.spyOn(event, 'composedPath').mockReturnValue([child, content, document.body]);
	expect(shouldIgnoreInteractOutside(event, content)).toBe(true);
	expect(shouldIgnoreInteractOutside(event, null)).toBe(false);
});

it('reads current content and callbacks and prevents only ignored interactions', () => {
	const first = vi.fn();
	let handler = first;
	let content: HTMLElement | null = null;
	const guard = guardInteractOutside(() => content, () => handler);
	const miss = pointer(document.documentElement);
	guard(miss);
	expect(miss.defaultPrevented).toBe(true);
	expect(first).not.toHaveBeenCalled();
	content = document.createElement('div');
	const inside = pointer(content, 1, 1);
	guard(inside);
	expect(inside.defaultPrevented).toBe(true);
	expect(first).not.toHaveBeenCalled();
	handler = vi.fn();
	const outside = pointer(document.body, 1, 1);
	guard(outside);
	expect(handler).toHaveBeenCalledWith(outside);
	expect(outside.defaultPrevented).toBe(false);
});
