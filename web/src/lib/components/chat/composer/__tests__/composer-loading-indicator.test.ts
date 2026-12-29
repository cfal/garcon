import { flushSync } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { afterEach, expect, it, vi } from 'vitest';
import { ComposerLoadingIndicator } from '../composer-loading-indicator.svelte.js';

afterEach(() => {
	vi.useRealTimers();
});

it('delays only the spinner and cancels it on recovery and destruction', () => {
	vi.useFakeTimers();
	const catalogs = new SvelteMap([['active', 'a']]);
	const indicator = new ComposerLoadingIndicator(() => catalogs.get('active'));
	flushSync();
	vi.advanceTimersByTime(349);
	expect(indicator.showSpinner).toBe(false);
	vi.advanceTimersByTime(1);
	expect(indicator.showSpinner).toBe(true);
	vi.advanceTimersByTime(4_000);
	expect(indicator.showSpinner).toBe(true);
	flushSync(() => catalogs.set('active', 'b'));
	expect(indicator.showSpinner).toBe(false);
	vi.advanceTimersByTime(349);
	expect(indicator.showSpinner).toBe(false);
	vi.advanceTimersByTime(1);
	expect(indicator.showSpinner).toBe(true);
	flushSync(() => catalogs.clear());
	expect(indicator.showSpinner).toBe(false);
	expect(vi.getTimerCount()).toBe(0);
	flushSync(() => catalogs.set('active', 'c'));
	indicator.destroy();
	expect(vi.getTimerCount()).toBe(0);
});
