import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import DialogFocusRestoreHost from './DialogFocusRestoreHost.svelte';

describe('Dialog content focus restoration', () => {
	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
	});

	it('ignores a missed root hit but forwards and dismisses an overlay press', async () => {
		const onInteractOutside = vi.fn();
		render(DialogFocusRestoreHost, { onInteractOutside });
		await fireEvent.click(screen.getByRole('button', { name: 'Open focus dialog' }));
		const dialog = await screen.findByRole('dialog');
		await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Dialog action' })));
		const pointer = { button: 0, pointerType: 'mouse', clientX: -1, clientY: -1 };
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		try {
			await fireEvent.pointerDown(document.documentElement, pointer);
			await vi.runOnlyPendingTimersAsync();
			expect(onInteractOutside).not.toHaveBeenCalled();
			expect(screen.getByRole('dialog')).toBe(dialog);
			await fireEvent.pointerDown(document.querySelector('[data-slot="dialog-overlay"]')!, pointer);
			await vi.runOnlyPendingTimersAsync();
		} finally {
			vi.useRealTimers();
		}
		expect(onInteractOutside).toHaveBeenCalledOnce();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('labels the close button independently of its decorative terminal glyph', async () => {
		render(DialogFocusRestoreHost, { showCloseButton: true });
		await fireEvent.click(screen.getByRole('button', { name: 'Open focus dialog' }));
		const close = await screen.findByRole('button', { name: 'Close' });
		expect(close.getAttribute('aria-label')).toBe('Close');
		await fireEvent.click(close);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('restores the trigger when registry Escape closes with body focused', async () => {
		render(DialogFocusRestoreHost);
		const trigger = screen.getByRole('button', { name: 'Open focus dialog' });
		trigger.focus();
		await fireEvent.click(trigger);
		await screen.findByRole('dialog', { name: 'Focus restore dialog' });
		const action = screen.getByRole('button', { name: 'Dialog action' });
		await waitFor(() => expect(document.activeElement).toBe(action));

		action.blur();
		expect(document.activeElement).toBe(document.body);
		await fireEvent.keyDown(window, { key: 'Escape' });

		await waitFor(() => {
			expect(screen.queryByRole('dialog', { name: 'Focus restore dialog' })).toBeNull();
			expect(document.activeElement).toBe(trigger);
		});
	});

	it('preserves focus claimed by another target while the dialog closes', async () => {
		render(DialogFocusRestoreHost, { claimFocusOnClose: true });
		const trigger = screen.getByRole('button', { name: 'Open focus dialog' });
		await fireEvent.click(trigger);
		await screen.findByRole('dialog', { name: 'Focus restore dialog' });
		const action = screen.getByRole('button', { name: 'Dialog action' });
		await waitFor(() => expect(document.activeElement).toBe(action));

		await fireEvent.keyDown(window, { key: 'Escape' });

		const outsideFocusTarget = screen.getByRole('button', { name: 'Outside focus target' });
		await waitFor(() => {
			expect(screen.queryByRole('dialog', { name: 'Focus restore dialog' })).toBeNull();
			expect(document.activeElement).toBe(outsideFocusTarget);
		});
	});

	it('confines base dialog width and horizontal center to app viewport variables', async () => {
		render(DialogFocusRestoreHost);
		await fireEvent.click(screen.getByRole('button', { name: 'Open focus dialog' }));
		const dialog = await screen.findByRole('dialog', { name: 'Focus restore dialog' });
		expect(dialog.classList.contains('w-[calc(var(--app-width,100%)-2rem)]')).toBe(true);
		expect(dialog.classList.contains('max-w-[calc(var(--app-width,100%)-2rem)]')).toBe(true);
		expect(dialog.classList.contains('left-[var(--app-viewport-center-x,50%)]')).toBe(true);
		expect(dialog.classList.contains('top-[var(--app-viewport-center-y,50%)]')).toBe(true);
		expect(dialog.classList.contains('max-h-[calc(var(--app-height,100dvh)-2rem)]')).toBe(true);
	});
});
