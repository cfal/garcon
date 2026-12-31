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

	it('resolves an exact schedule', () => {
		const scheduled = workflowOriginHref({ kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-01T09:00:00Z' });
		expect(workflowOriginFromUrl(new URL(scheduled, 'https://example.test').searchParams)).toEqual({ kind: 'schedule', scheduleId: 'schedule-a' });
		expect(workflowOriginFromUrl(new URLSearchParams('workflowOrigin=a'))).toEqual({kind:'schedule',scheduleId:'a'});
  expect(workflowOriginFromUrl(new URLSearchParams('workflowOrigin=a&workflowSchedule=b'))).toBeNull();
  expect(workflowOriginFromUrl(new URLSearchParams('workflowSchedule=a&workflowSchedule=b'))).toBeNull();
	});
});
