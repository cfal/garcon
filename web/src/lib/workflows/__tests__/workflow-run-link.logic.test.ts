import { describe, expect, it } from 'vitest';
import { selectedWorkflowRunFromUrl, workflowRunHref } from '../runs/workflow-run-link.js';
import { workflowOriginFromUrl, workflowOriginHref } from '../runs/workflow-origin-link.js';

describe('workflow run deep links', () => {
	it('round-trips one run id independent of deployment base', () => {
		const url = new URL(`/garcon${workflowRunHref('run-123')}`, 'https://example.test');
		expect(selectedWorkflowRunFromUrl(url)).toBe('run-123');
	});

	it('ignores ambiguous or malformed links', () => {
		for (const query of ['', '?workflowRun=', '?workflowRun=a&workflowRun=b', '?workflowRun=%2Funsafe']) {
			expect(selectedWorkflowRunFromUrl(new URL(`https://example.test/${query}`))).toBeNull();
		}
	});

	it('resolves an exact schedule or pull request connection and number', () => {
		const scheduled = workflowOriginHref({ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-01T09:00:00Z' });
		const pull = workflowOriginHref({ kind: 'pullRequest', repoId: 'repo-a', prNumber: 3, triggerId: 'trigger-a', claimId: 'claim-a', observedHead: 'a'.repeat(40) });
		expect(workflowOriginFromUrl(new URL(scheduled, 'https://example.test').searchParams)).toEqual({ kind: 'schedule', scheduleId: 'schedule-a' });
		expect(workflowOriginFromUrl(new URL(pull, 'https://example.test').searchParams)).toEqual({ kind: 'pullRequest', connectionId: 'repo-a', number: 3 });
		expect(workflowOriginFromUrl(new URLSearchParams('workflowPrConnection=a&workflowPrNumber=1e3'))).toBeNull();
		expect(workflowOriginFromUrl(new URLSearchParams('workflowPrConnection=a&workflowPrNumber=1&workflowSchedule=b'))).toBeNull();
	});
});
