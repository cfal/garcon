import { describe, expect, it } from 'vitest';
import { selectedWorkflowRunFromUrl, workflowRunHref } from '../runs/workflow-run-link.js';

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
});
