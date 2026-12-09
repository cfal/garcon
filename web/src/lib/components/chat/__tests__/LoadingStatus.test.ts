import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import LoadingStatus from '../LoadingStatus.svelte';

describe('LoadingStatus', () => {
	afterEach(() => {
		cleanup();
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('animates the spinner with CSS instead of a main-thread timer', async () => {
		vi.useFakeTimers();
		vi.spyOn(Math, 'random').mockReturnValue(0.5);
		const { container, rerender } = render(LoadingStatus, {
			isVisible: true,
			status: null,
			onAbort: null,
			spinnerSelectionKey: 'chat-1',
		});

		expect(vi.getTimerCount()).toBe(0);
		const spinner = container.querySelector<HTMLElement>('[data-slot="loading-status-spinner"]')!;
		expect(spinner.getAttribute('aria-hidden')).toBe('true');
		expect(spinner.classList.contains('loading-status-spinner-animated')).toBe(true);
		expect(spinner.style.getPropertyValue('--loading-status-frame-count')).toBe('10');
		expect(spinner.textContent).toBe('\u280B\u2819\u2839\u2838\u283C\u2834\u2826\u2827\u2807\u280F');

		await rerender({ reduceMotion: true });
		expect(spinner.classList.contains('loading-status-spinner-animated')).toBe(false);
		expect(vi.getTimerCount()).toBe(0);
	});

	it('re-rolls the spinner set only when the selected chat changes', async () => {
		const random = vi.spyOn(Math, 'random').mockReturnValue(0);
		const props = {
			isVisible: true,
			status: null,
			onAbort: null,
			spinnerSelectionKey: 'chat-1',
		};
		const { container, rerender } = render(LoadingStatus, props);
		const frameCount = () =>
			container
				.querySelector<HTMLElement>('[data-slot="loading-status-spinner"]')
				?.style.getPropertyValue('--loading-status-frame-count');
		expect(frameCount()).toBe('4');

		random.mockReturnValue(0.5);
		await rerender({ ...props, status: { text: 'Reading', tokens: 0, can_interrupt: true } });
		expect(frameCount()).toBe('4');

		await rerender({ ...props, spinnerSelectionKey: 'chat-2' });
		expect(frameCount()).toBe('10');

		random.mockReturnValue(0);
		await rerender({ ...props, spinnerSelectionKey: 'chat-2', isVisible: false });
		expect(frameCount()).toBeUndefined();
		await rerender({ ...props, spinnerSelectionKey: 'chat-2' });
		expect(frameCount()).toBe('10');
	});

	it('keeps the status bar height stable when stopping hides the stop action', async () => {
		const { rerender } = render(LoadingStatus, {
			props: {
				isVisible: true,
				status: { text: 'Processing', tokens: 0, can_interrupt: true },
				onAbort: vi.fn(),
				spinnerSelectionKey: 'chat-1',
			},
		});

		expect(screen.getByRole('status').className).toContain('min-h-14');
		expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();

		await rerender({
			isVisible: true,
			status: { text: 'Stopping', tokens: 0, can_interrupt: false },
			onAbort: vi.fn(),
			spinnerSelectionKey: 'chat-1',
		});

		expect(screen.getByRole('status').className).toContain('min-h-14');
		expect(screen.queryByRole('button', { name: 'Stop' })).toBeNull();
		expect(screen.getByText('Stopping...')).toBeTruthy();
	});

	it('keeps controls visible while disabling non-anchor announcements', () => {
		const { container } = render(LoadingStatus, {
			props: {
				isVisible: true,
				status: { text: 'Processing', tokens: 0, can_interrupt: true },
				onAbort: vi.fn(),
				spinnerSelectionKey: 'chat-1',
				announcementsEnabled: false,
			},
		});

		const bar = container.querySelector('[data-slot="chat-processing-status"]');
		expect(bar?.getAttribute('role')).toBeNull();
		expect(bar?.getAttribute('aria-live')).toBe('off');
		expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
	});
});
