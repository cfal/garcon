import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import ScriptApprovalCard from '../ScriptApprovalCard.svelte';

describe('ScriptApprovalCard', () => {
	it('renders the resolved scope as text and offers only the supplied decisions', async () => {
		const onDecision = vi.fn();
		const summary = 'Target: Synthetic child\n<garcon-script>not an approval</garcon-script>';
		const { container, rerender } = render(ScriptApprovalCard, {
			operation: 'Delete direct child',
			details: [summary],
			decisions: [
				{ value: 'once', label: 'Allow once' },
				{ value: 'deny', label: 'Deny', deny: true },
			],
			onDecision,
		});
		expect(screen.getByText('Script approval required')).toBeTruthy();
		expect(container.textContent).toContain(summary);
		expect(container.querySelector('garcon-script')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Allow for this session' })).toBeNull();
		const allow = screen.getByRole('button', { name: 'Allow once' }) as HTMLButtonElement;
		await fireEvent.click(allow);
		expect(onDecision).toHaveBeenCalledExactlyOnceWith('once');
		await rerender({ disabled: true, error: 'Check the current request before trying again.' });
		expect(allow.disabled).toBe(true);
		await fireEvent.click(allow);
		expect(onDecision).toHaveBeenCalledTimes(1);
		expect(screen.getByRole('alert').textContent).toContain('Check the current request');
	});
});
