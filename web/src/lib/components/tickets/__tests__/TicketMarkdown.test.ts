import { render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';

vi.mock('$lib/utils/lazy-renderer.js', () => ({
	lazyRenderer: () => () => Promise.reject(new Error('chunk failed')),
}));

const TicketMarkdown = (await import('../TicketMarkdown.svelte')).default;

describe('TicketMarkdown', () => {
	it('keeps plain ticket text readable when the Markdown chunk fails', async () => {
		render(TicketMarkdown, { text: 'First line\nSecond line' });

		await tick();
		expect(screen.getByText('First line Second line')).toBeTruthy();
	});
});
