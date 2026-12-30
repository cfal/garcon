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
	const click = new PointerEvent('click', { bubbles: true, cancelable: true });
	content.addEventListener('click', () => guardInteractOutside(click, handler));
	checkbox.dispatchEvent(click);
	expect(handler).toHaveBeenCalledWith(click);
	expect(click.defaultPrevented).toBe(false);
	expect(checkbox.checked).toBe(true);
});

it('prevents only missed root hits', () => {
	const handler = vi.fn();
	const miss = pointer(document.documentElement);
	guardInteractOutside(miss, handler);
	expect(miss.defaultPrevented).toBe(true);
	expect(handler).not.toHaveBeenCalled();
	const outside = pointer(document.body, 1, 1);
	guardInteractOutside(outside, handler);
	expect(handler).toHaveBeenCalledWith(outside);
	expect(outside.defaultPrevented).toBe(false);
});

it.each(['popover', 'dropdown-menu', 'context-menu', 'select'] as const)(
	'%s ignores a missed root hit and dismisses on a real outside press',
	async (kind) => {
		const onInteractOutside = vi.fn();
		const { container, rerender } = render(InteractOutsideWrappersHost, { kind, onInteractOutside });
		const content = () => document.querySelector(`[data-slot="${kind}-content"]`);
		await waitFor(() => expect(content()).toBeTruthy());
		await new Promise((resolve) => setTimeout(resolve, 20));
		const mouse = { button: 0, pointerType: 'mouse' };
		await fireEvent.pointerDown(document.documentElement, { ...mouse, clientX: -1, clientY: -1 });
		await new Promise((resolve) => setTimeout(resolve, 20));
		expect(content()).toBeTruthy();
		expect(onInteractOutside).not.toHaveBeenCalled();
		const replacement = vi.fn();
		await rerender({ onInteractOutside: replacement });
		await fireEvent.pointerDown(container.querySelector('button')!, { ...mouse, clientX: 100, clientY: 100 });
		await waitFor(() => expect(content()).toBeNull());
		expect(onInteractOutside).not.toHaveBeenCalled();
		expect(replacement).toHaveBeenCalledOnce();
	},
);

it.each([true, false])(
	'keeps the dialog open on an inside click after an outside touch (pointercancel: %s)',
	async (cancelled) => {
		const onInteractOutside = vi.fn();
		const view = render(InteractOutsideWrappersHost, { kind: 'dialog', onInteractOutside });
		const dialog = await view.findByRole('dialog');
		const checkbox = view.getByRole('checkbox') as HTMLInputElement;
		await new Promise((resolve) => setTimeout(resolve, 20));
		const touch = { pointerId: 1, pointerType: 'touch', button: 0, clientX: 100, clientY: 100 };
		const overlay = document.querySelector('[data-slot="dialog-overlay"]')!;
		await fireEvent.pointerDown(overlay, touch);
		if (cancelled) await fireEvent.pointerCancel(overlay, touch);
		await new Promise((resolve) => setTimeout(resolve, 20));
		await fireEvent.click(checkbox);
		await new Promise((resolve) => setTimeout(resolve, 60));
		expect(checkbox.checked).toBe(true);
		expect(view.getByRole('dialog')).toBe(dialog);
		expect(onInteractOutside).not.toHaveBeenCalled();
	},
);
