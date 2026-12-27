import { afterEach, expect, it, vi } from 'vitest';
import { ComposerLoadingIndicator } from '../composer-loading-indicator.svelte.js';

afterEach(() => {
	vi.useRealTimers();
});

it('delays loading feedback and cancels both stages on recovery and destruction', () => {
	vi.useFakeTimers();
	const indicator = new ComposerLoadingIndicator();
	indicator.sync(true);
	vi.advanceTimersByTime(349);
	expect(indicator.showSpinner).toBe(false);
	indicator.sync(true);
	vi.advanceTimersByTime(1);
	expect(indicator.showSpinner).toBe(true);
	vi.advanceTimersByTime(3_649);
	expect(indicator.showNotice).toBe(false);
	vi.advanceTimersByTime(1);
	expect(indicator.showNotice).toBe(true);
	indicator.sync(false);
	expect(indicator.showSpinner).toBe(false);
	expect(indicator.showNotice).toBe(false);
	indicator.sync(true);
	indicator.destroy();
	expect(vi.getTimerCount()).toBe(0);
});
