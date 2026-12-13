import { render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { parseChatMessage } from '$shared/chat-types';
import type { ScriptOutcomeNoticeDetail } from '$shared/transcript-notice-details';
import TranscriptNoticeRow from '../rows/TranscriptNoticeRow.svelte';

function renderOutcome(
	content: string,
	status: ScriptOutcomeNoticeDetail['status'],
	diagnostic?: Pick<ScriptOutcomeNoticeDetail, 'code' | 'line' | 'effectCount'>,
) {
	const message = parseChatMessage({
		type: 'transcript-notice',
		timestamp: '2026-08-28T00:00:00.000Z',
		content,
		detail: {
			type: 'script-outcome',
			requestViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
			requestOrdinal: 5,
			status,
			effectCount: 0,
			...diagnostic,
		},
	});
	if (message?.type !== 'transcript-notice') throw new Error('Expected transcript notice');
	return render(TranscriptNoticeRow, { message });
}

describe('ScriptOutcomeRow', () => {
	it.each([
		['ok', 'Script completed'],
		['error', 'Script failed'],
		['unknown', 'Script outcome unknown'],
	] as const)('renders a distinct %s status', (status, title) => {
		renderOutcome('Synthetic summary', status);
		expect(screen.getByText(title)).toBeTruthy();
		expect(screen.getByText('Synthetic summary')).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
	});

	it('shows diagnostic evidence as inert text', () => {
		const content = 'Known recipient: 1796000000000001. <script>example</script>';
		const { container } = renderOutcome(content, 'unknown', {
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
