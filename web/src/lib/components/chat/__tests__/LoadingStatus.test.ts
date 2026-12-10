import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import LoadingStatus from '../LoadingStatus.svelte';

function runningAnimations(element: Element): Animation[] {
	return element.getAnimations().filter((animation) => animation.playState !== 'idle');
}

function keyframeTransforms(animation: Animation): [number | null | undefined, unknown][] {
	return (animation.effect as KeyframeEffect)
		.getKeyframes()
		.map((keyframe) => [keyframe.offset, keyframe.transform]);
}

describe('LoadingStatus', () => {
	afterEach(() => {
		cleanup();
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('steps the spinner with linear held keyframes instead of a main-thread timer', async () => {
		vi.useFakeTimers();
		vi.spyOn(Math, 'random').mockReturnValue(0);
		const { container, rerender } = render(LoadingStatus, {
			isVisible: true,
			status: null,
			onAbort: null,
			spinnerSelectionKey: 'chat-1',
		});

		expect(vi.getTimerCount()).toBe(0);
		const spinner = container.querySelector<HTMLElement>('[data-slot="loading-status-spinner"]')!;
		const frames = spinner.firstElementChild!;
		expect(spinner.getAttribute('aria-hidden')).toBe('true');
		expect(spinner.textContent).toBe('◐◓◑◒');

		const [step] = runningAnimations(frames);
		expect(step.effect!.getTiming()).toMatchObject({
			duration: 480,
			easing: 'linear',
			iterations: Infinity,
		});
		expect(keyframeTransforms(step)).toEqual([
			[0, 'translateY(0%)'],
			[0.25, 'translateY(0%)'],
			[0.25, 'translateY(-25%)'],
			[0.5, 'translateY(-25%)'],
			[0.5, 'translateY(-50%)'],
			[0.75, 'translateY(-50%)'],
			[0.75, 'translateY(-75%)'],
			[1, 'translateY(-75%)'],
		]);

		const [pulse] = runningAnimations(spinner);
		expect(pulse.effect!.getTiming()).toMatchObject({ duration: 240, easing: 'linear' });
		expect(keyframeTransforms(pulse)).toEqual([
			[0, 'scale(1.1)'],
			[0.5, 'scale(1.1)'],
			[0.5, 'scale(1)'],
			[1, 'scale(1)'],
		]);

		await rerender({ reduceMotion: true });
		expect(runningAnimations(spinner)).toEqual([]);
		expect(runningAnimations(frames)).toEqual([]);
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
			container.querySelector('[data-slot="loading-status-spinner"]')?.firstElementChild
				?.childElementCount;
		expect(frameCount()).toBe(4);

		random.mockReturnValue(0.5);
		await rerender({ ...props, status: { text: 'Reading', tokens: 0, can_interrupt: true } });
		expect(frameCount()).toBe(4);

		await rerender({ ...props, spinnerSelectionKey: 'chat-2' });
		expect(frameCount()).toBe(10);

		random.mockReturnValue(0);
		await rerender({ ...props, spinnerSelectionKey: 'chat-2', isVisible: false });
		expect(frameCount()).toBeUndefined();
		await rerender({ ...props, spinnerSelectionKey: 'chat-2' });
		expect(frameCount()).toBe(10);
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
