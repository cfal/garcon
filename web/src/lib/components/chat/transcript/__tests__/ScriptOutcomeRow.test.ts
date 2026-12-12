import { render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import ScriptOutcomeRow from '../rows/ScriptOutcomeRow.svelte';

describe('ScriptOutcomeRow', () => {
	it.each([
		['ok', 'Script completed'],
		['error', 'Script failed'],
		['unknown', 'Script outcome unknown'],
	] as const)('renders a distinct %s status', (status, title) => {
		render(ScriptOutcomeRow, { status, content: 'Synthetic summary', effectCount: 0 });
		expect(screen.getByText(title)).toBeTruthy();
		expect(screen.getByText('Synthetic summary')).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
	});

	it('shows diagnostic evidence as inert text', () => {
		const content = 'Known recipient: 1796000000000001. <script>example</script>';
		const { container } = render(ScriptOutcomeRow, {
			status: 'unknown',
			content,
			code: 'DELIVERY_UNKNOWN',
			line: 2,
			effectCount: 2,
		});

		expect(screen.getByText(content)).toBeTruthy();
		expect(screen.getByText('DELIVERY_UNKNOWN')).toBeTruthy();
		expect(screen.getByText('Line 2')).toBeTruthy();
		expect(screen.getByText('Recorded effects: 2')).toBeTruthy();
		expect(container.querySelector('script')).toBeNull();
		expect(screen.queryByRole('link')).toBeNull();
	});
});
