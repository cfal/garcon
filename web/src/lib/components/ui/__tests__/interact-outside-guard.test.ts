import { fireEvent, render, waitFor } from '@testing-library/svelte';
import InteractOutsideWrappersHost from './InteractOutsideWrappersHost.svelte';
import { expect, it, vi } from 'vitest';
import {
	guardInteractOutside,
	isOffViewportRootPointerEvent,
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
});

it('keeps overlay and button hits even at negative coordinates', () => {
	const overlay = document.createElement('div');
	overlay.dataset.slot = 'dialog-overlay';
	expect(isOffViewportRootPointerEvent(pointer(overlay))).toBe(false);
	expect(isOffViewportRootPointerEvent(pointer(document.createElement('button')))).toBe(false);
});

it('forwards live content clicks without cancelling native checkbox activation', () => {
	const content = document.createElement('div');
	const checkbox = document.createElement('input');
	checkbox.type = 'checkbox';
	content.append(checkbox);
	const handler = vi.fn();
	const guard = guardInteractOutside(() => handler);
	const click = new PointerEvent('click', { bubbles: true, cancelable: true });
	content.addEventListener('click', () => guard(click));
	checkbox.dispatchEvent(click);
	expect(handler).toHaveBeenCalledWith(click);
	expect(click.defaultPrevented).toBe(false);
	expect(checkbox.checked).toBe(true);
});

it('reads the current callback and prevents only missed root hits', () => {
	const first = vi.fn();
	let handler = first;
	const guard = guardInteractOutside(() => handler);
	const miss = pointer(document.documentElement);
	guard(miss);
	expect(miss.defaultPrevented).toBe(true);
	expect(first).not.toHaveBeenCalled();
	handler = vi.fn();
	const outside = pointer(document.body, 1, 1);
	guard(outside);
	expect(handler).toHaveBeenCalledWith(outside);
	expect(outside.defaultPrevented).toBe(false);
});

it.each(['popover', 'dropdown-menu', 'context-menu', 'select'] as const)(
	'%s ignores a missed root hit and dismisses on a real outside press',
	async (kind) => {
		const onInteractOutside = vi.fn();
		const { container } = render(InteractOutsideWrappersHost, { kind, onInteractOutside });
		const content = () => document.querySelector(`[data-slot="${kind}-content"]`);
		await waitFor(() => expect(content()).toBeTruthy());
		await new Promise((resolve) => setTimeout(resolve, 20));
		const mouse = { button: 0, pointerType: 'mouse' };
		await fireEvent.pointerDown(document.documentElement, { ...mouse, clientX: -1, clientY: -1 });
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(content()).toBeTruthy();
		expect(onInteractOutside).not.toHaveBeenCalled();
		await fireEvent.pointerDown(container.querySelector('button')!, { ...mouse, clientX: 100, clientY: 100 });
		await waitFor(() => expect(content()).toBeNull());
		expect(onInteractOutside).toHaveBeenCalledOnce();
	},
);
