import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import WorkflowPaneResizer from '../WorkflowPaneResizer.svelte';

afterEach(cleanup);

describe('WorkflowPaneResizer', () => {
	it('is a focusable separator resized with arrow keys', async () => {
		const onchange = vi.fn();
		render(WorkflowPaneResizer, { ratio: 0.5, container: null, onchange });
		const separator = screen.getByRole('separator', { name: 'Resize source and simulation' });
		expect(separator.tabIndex).toBe(0);
		expect(separator.getAttribute('aria-valuenow')).toBe('50');
		await fireEvent.keyDown(separator, { key: 'ArrowLeft' });
		await fireEvent.keyDown(separator, { key: 'ArrowRight' });
		expect(onchange.mock.calls.map(([ratio]) => Math.round(ratio * 100))).toEqual([45, 55]);
	});
});
