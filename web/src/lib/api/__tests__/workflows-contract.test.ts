import { beforeEach, expect, it, vi } from 'vitest';
import type { WorkflowSidebarResponse } from '$shared/workflow-types';
import { apiGet } from '../client.js';
import { getWorkflowSidebar } from '../workflows.js';
import { WorkflowDecodeError } from '../workflow-decoders.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn() }));

const sidebar = {
	revision: 4,
	runs: [
		{
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 2,
			attention: { running: 1, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: false,
			links: [
				{ operationId: 'run/run-synthetic/0', attempt: 1, chatId: '1700000000000001', attemptCount: 1 },
			],
			linksTruncated: false,
		},
	],
	hasMoreTerminal: false,
} satisfies WorkflowSidebarResponse;

beforeEach(() => vi.resetAllMocks());

it('requests the sidebar snapshot with only the caller signal', async () => {
	const signal = new AbortController().signal;
	vi.mocked(apiGet).mockResolvedValueOnce(sidebar);
	await expect(getWorkflowSidebar(signal)).resolves.toEqual(sidebar);
	const call = vi.mocked(apiGet).mock.calls[0];
	expect(call).toEqual(['/api/v1/workflows/runs/sidebar', { signal }]);
	expect(Object.keys(call?.[1] ?? {})).toEqual(['signal']);
});

it('surfaces malformed and unavailable sidebar responses as errors', async () => {
	const signal = new AbortController().signal;
	vi.mocked(apiGet).mockResolvedValueOnce({ ...sidebar, revision: -1 });
	await expect(getWorkflowSidebar(signal)).rejects.toBeInstanceOf(WorkflowDecodeError);
	vi.mocked(apiGet).mockResolvedValueOnce({
		...sidebar,
		runs: [{ ...sidebar.runs[0], hasUnresolvedAttempts: undefined }],
	});
	await expect(getWorkflowSidebar(signal)).rejects.toThrow('sidebar.runs[0].hasUnresolvedAttempts');
	vi.mocked(apiGet).mockRejectedValueOnce(new Error('Workflow storage unavailable'));
	await expect(getWorkflowSidebar(signal)).rejects.toThrow('Workflow storage unavailable');
});
