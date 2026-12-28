import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import ResizeHandle from '../ResizeHandle.svelte';

describe('ResizeHandle', () => {
	afterEach(() => {
		vi.restoreAllMocks();
		document.body.style.userSelect = '';
		document.body.style.removeProperty('-webkit-user-select');
		document.body.style.cursor = '';
	});
	it.each([
		['end' as const, 450, 'end-0'],
		['start' as const, 350, 'start-0'],
	])('resizes from the %s edge', async (edge, expectedWidth, positionClass) => {
		const onPreview = vi.fn();
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 400, edge, onPreview, onCommit });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.setPointerCapture = vi.fn();
		expect(separator.parentElement?.classList).toContain(positionClass);
		expect(separator.classList).toContain('any-pointer-coarse:w-4');
		expect(separator.classList).toContain('any-pointer-coarse:-' + edge + '-2');

		await fireEvent.pointerDown(separator, { pointerId: 4, clientX: 500, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 4, clientX: 550 });
		await fireEvent.pointerMove(separator, { pointerId: 9, clientX: 800 });
		await fireEvent.pointerUp(separator, { pointerId: 9 });

		expect(onPreview.mock.calls).toEqual([[expectedWidth]]);
		expect(onCommit).not.toHaveBeenCalled();
		await fireEvent.pointerUp(separator, { pointerId: 4 });
		expect(onCommit.mock.calls).toEqual([[expectedWidth]]);
		expect(onPreview).toHaveBeenLastCalledWith(null);
	});

	it.each([
		['end' as const, 350],
		['start' as const, 450],
	])('resizes from the logical %s edge in RTL', async (edge, expectedWidth) => {
		const onPreview = vi.fn();
		render(ResizeHandle, { width: 400, edge, onPreview, onCommit: vi.fn() });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.style.direction = 'rtl';
		separator.setPointerCapture = vi.fn();

		await fireEvent.pointerDown(separator, { pointerId: 5, clientX: 500, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 5, clientX: 550 });

		expect(onPreview).toHaveBeenCalledWith(expectedWidth);
	});

	it('uses a line-only active indicator while resizing', async () => {
		render(ResizeHandle, { width: 400, onPreview: vi.fn(), onCommit: vi.fn() });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.setPointerCapture = vi.fn();

		await fireEvent.pointerDown(separator, { pointerId: 6, clientX: 500, isPrimary: true });

		expect(separator.classList).not.toContain('bg-primary/10');
		expect(separator.firstElementChild?.classList).toContain('bg-primary/30');
	});

	it('ignores non-primary input and clears cancelled and unmounted drags', async () => {
		const onPreview = vi.fn();
		const onCommit = vi.fn();
		const { unmount } = render(ResizeHandle, { width: 400, onPreview, onCommit });
		const separator = screen.getByRole('separator');
		await fireEvent.pointerDown(separator, { pointerId: 1, button: 2, isPrimary: true });
		await fireEvent.pointerDown(separator, { pointerId: 1, isPrimary: false });
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 50 });
		expect(onPreview).not.toHaveBeenCalled();
		await fireEvent.pointerDown(separator, { pointerId: 2, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 2, clientX: 50 });
		await fireEvent.pointerCancel(separator, { pointerId: 2 });
		expect(onPreview.mock.calls).toEqual([[450], [null]]);
		await fireEvent.pointerDown(separator, { pointerId: 3, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 3, clientX: 60 });
		unmount();
		await fireEvent.pointerUp(separator, { pointerId: 3 });
		expect(onPreview.mock.calls).toEqual([[450], [null], [460], [null]]);
		expect(onCommit).not.toHaveBeenCalled();
	});

	it('exposes a keyboard-resizable range and clamps the committed width', async () => {
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 550, onPreview: vi.fn(), onCommit });
		const separator = screen.getByRole('separator');
		expect(separator.getAttribute('tabindex')).toBe('0');
		expect(separator.getAttribute('aria-valuemin')).toBe('240');
		expect(separator.getAttribute('aria-valuemax')).toBe('560');
		expect(separator.getAttribute('aria-valuenow')).toBe('550');
		await fireEvent.keyDown(separator, { key: 'ArrowRight' });
		expect(onCommit).toHaveBeenCalledWith(560);
	});

	it('leaves modified, composing, and already-consumed arrows alone', async () => {
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 400, onPreview: vi.fn(), onCommit });
		const separator = screen.getByRole('separator');
		for (const modifiers of [{ altKey: true }, { shiftKey: true }, { ctrlKey: true }, { metaKey: true }, { isComposing: true }]) {
			const event = new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true, ...modifiers });
			await fireEvent(separator, event);
			expect(event.defaultPrevented).toBe(false);
		}
		const consumed = new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true });
		consumed.preventDefault();
		await fireEvent(separator, consumed);
		expect(onCommit).not.toHaveBeenCalled();
	});

	it('tracks drags on document when pointer capture throws or drops and restores body styles', async () => {
		const onPreview = vi.fn();
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 400, edge: 'end', onPreview, onCommit });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.setPointerCapture = vi.fn(() => {
			throw new DOMException('NotSupportedError');
		});
		expect(separator.parentElement?.classList).toContain('z-50');
		expect(separator.classList).toContain('w-2');
		expect(separator.classList).toContain('end-0');
		expect(separator.classList).toContain('any-pointer-coarse:top-10');
		expect(separator.classList).not.toContain('-left-2');

		document.body.style.userSelect = 'text';
		document.body.style.cursor = 'default';

		await fireEvent.pointerDown(separator, { pointerId: 11, clientX: 500, isPrimary: true });
		expect(document.body.style.userSelect).toBe('none');
		expect(document.body.style.cursor).toBe('col-resize');

		await fireEvent(separator, new Event('lostpointercapture'));
		await fireEvent.pointerMove(document, { pointerId: 11, clientX: 540 });
		expect(onPreview).toHaveBeenCalledWith(440);

		await fireEvent.pointerUp(document, { pointerId: 11 });
		expect(onCommit).toHaveBeenCalledExactlyOnceWith(440);
		expect(onPreview).toHaveBeenLastCalledWith(null);
		expect(document.body.style.userSelect).toBe('text');
		expect(document.body.style.cursor).toBe('default');
	});

	it('cancels an active drag on window blur and restores body styles without committing', async () => {
		const onPreview = vi.fn();
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 400, edge: 'end', onPreview, onCommit });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.setPointerCapture = vi.fn();

		document.body.style.userSelect = 'text';
		document.body.style.setProperty('-webkit-user-select', 'text');
		document.body.style.cursor = 'default';

		await fireEvent.pointerDown(separator, { pointerId: 21, clientX: 500, isPrimary: true });
		await fireEvent.pointerMove(document, { pointerId: 21, clientX: 540 });
		expect(onPreview).toHaveBeenLastCalledWith(440);
		expect(document.body.style.userSelect).toBe('none');
		expect(document.body.style.cursor).toBe('col-resize');

		await fireEvent(window, new Event('blur'));
		expect(onCommit).not.toHaveBeenCalled();
		expect(onPreview).toHaveBeenLastCalledWith(null);
		expect(document.body.style.userSelect).toBe('text');
		expect(document.body.style.cursor).toBe('default');

		await fireEvent.pointerMove(document, { pointerId: 21, clientX: 580 });
		await fireEvent.pointerUp(document, { pointerId: 21 });
		expect(onCommit).not.toHaveBeenCalled();
		expect(onPreview).toHaveBeenLastCalledWith(null);
		expect(document.body.style.userSelect).toBe('text');
	});

	it('keeps tracking on visible visibilitychange and cancels when document becomes hidden', async () => {
		const onPreview = vi.fn();
		const onCommit = vi.fn();
		render(ResizeHandle, { width: 400, edge: 'end', onPreview, onCommit });
		const separator = screen.getByRole('separator') as HTMLElement;
		separator.setPointerCapture = vi.fn();
		const hiddenSpy = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);

		document.body.style.userSelect = 'auto';
		document.body.style.removeProperty('-webkit-user-select');
		document.body.style.cursor = 'auto';

		await fireEvent.pointerDown(separator, { pointerId: 31, clientX: 500, isPrimary: true });
		await fireEvent.pointerMove(document, { pointerId: 31, clientX: 540 });
		await fireEvent(document, new Event('visibilitychange'));
		expect(document.body.style.userSelect).toBe('none');
		expect(onPreview).toHaveBeenCalledTimes(1);

		hiddenSpy.mockReturnValue(true);
		await fireEvent(document, new Event('visibilitychange'));
		expect(document.body.style.userSelect).toBe('auto');
		expect(document.body.style.cursor).toBe('auto');
		expect(onPreview).toHaveBeenLastCalledWith(null);
		expect(onCommit).not.toHaveBeenCalled();

		await fireEvent.pointerMove(document, { pointerId: 31, clientX: 580 });
		expect(onPreview).toHaveBeenCalledTimes(2);
	});
});
