import { afterEach, expect, it, vi } from 'vitest';
import { RetryButtonState } from '../retry-button-state.svelte.js';

afterEach(() => {
	vi.useRealTimers();
});

it('debounces user presses independently of a slow request and resets on completion', () => {
	vi.useFakeTimers();
	const retry = new RetryButtonState();
	const action = vi.fn();
	retry.sync(true);
	retry.trigger(action);
	vi.advanceTimersByTime(1_999);
	retry.trigger(action);
	expect(action).toHaveBeenCalledOnce();
	vi.advanceTimersByTime(1);
	retry.trigger(action);
	expect(action).toHaveBeenCalledTimes(2);
	retry.sync(false);
	expect(retry.coolingDown).toBe(false);
	retry.trigger(action);
	retry.destroy();
	expect(retry.coolingDown).toBe(false);
	expect(vi.getTimerCount()).toBe(0);
});
