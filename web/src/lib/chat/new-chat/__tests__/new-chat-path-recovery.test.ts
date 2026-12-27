import { flushSync } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { expect, it, vi } from 'vitest';
import type { NewChatFormState } from '../new-chat-form-state.svelte.js';
import { mountPathValidationRecovery } from '../new-chat-path-recovery.svelte.js';

it('stops online, foreground and socket recovery immediately on cleanup', () => {
	const retry = vi.fn();
	const form = { executorReady: true, validationStatus: 'error', retryPathValidation: retry } as unknown as NewChatFormState;
	const times = new SvelteMap([['ws', 1]]);
	const cleanup = mountPathValidationRecovery(() => form, () => times.get('ws') ?? null);
	flushSync();
	expect(retry).not.toHaveBeenCalled();
	const recover = (time: number) => {
		window.dispatchEvent(new Event('online'));
		document.dispatchEvent(new Event('visibilitychange'));
		flushSync(() => times.set('ws', time));
	};
	recover(2);
	expect(retry).toHaveBeenCalledTimes(3);
	cleanup();
	recover(3);
	expect(retry).toHaveBeenCalledTimes(3);
});
