import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import RetryButton from '../RetryButton.svelte';
import { RetryButtonState } from '../retry-button-state.svelte.js';

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

it('announces a press immediately and enables replacement at two seconds', async () => {
	const onRetry = vi.fn();
	render(RetryButton, { onRetry });
	const button = screen.getByRole('button', { name: 'Retry' });
	await fireEvent.click(button);
	expect(button.getAttribute('aria-busy')).toBe('true');
	expect(button.textContent).toContain('Retrying...');
	await vi.advanceTimersByTimeAsync(1_999);
	expect(button).toHaveProperty('disabled', true);
	await vi.advanceTimersByTimeAsync(1);
	expect(button).toHaveProperty('disabled', false);
	expect(button.hasAttribute('aria-busy')).toBe(false);
	await fireEvent.click(button);
	expect(onRetry).toHaveBeenCalledTimes(2);
});

it('resets on settlement and on key changes even without a busy transition', async () => {
	const view = render(RetryButton, { onRetry: vi.fn(), retrying: true, resetKey: 'a' });
	const button = screen.getByRole('button');
	await fireEvent.click(button);
	await view.rerender({ retrying: false });
	expect(button).toHaveProperty('disabled', false);
	await fireEvent.click(button);
	expect(button).toHaveProperty('disabled', true);
	await view.rerender({ resetKey: 'b' });
	expect(button).toHaveProperty('disabled', false);
});

it('leaves an external cooldown running across remounts', async () => {
	const props = { state: new RetryButtonState(), onRetry: vi.fn(), retrying: true };
	const view = render(RetryButton, props);
	await fireEvent.click(screen.getByRole('button'));
	view.unmount();
	render(RetryButton, props);
	expect(screen.getByRole('button')).toHaveProperty('disabled', true);
	await vi.advanceTimersByTimeAsync(2_000);
	expect(screen.getByRole('button')).toHaveProperty('disabled', false);
	props.state.destroy();
});
