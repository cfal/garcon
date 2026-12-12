import { describe, expect, it } from 'vitest';
import type { WorkflowRun } from '$shared/workflow-types';
import { groupAutomaticWorkflowRuns } from '../runs/workflow-run-groups.js';

const manual: WorkflowRun = {
	runId: 'manual', name: 'Shared name', status: 'awaiting-decision', origin: { kind: 'manual' },
	bundleDigest: 'sha256:bundle', journalVersion: 1, isDraftTest: false, archived: false,
	createdAt: '2027-01-01T09:00:00Z', updatedAt: '2027-01-01T09:00:00Z',
};

function scheduled(runId: string, definitionId: string, revision: number): WorkflowRun {
	return { ...manual, runId, published: { definitionId, revision }, origin: { kind: 'schedule', scheduleId: 'schedule', slotUtc: manual.createdAt } };
}

describe('workflow origin grouping', () => {
	it('groups automatic runs by definition, not title or revision, and keeps manual runs outside', () => {
		const recent = scheduled('newer', 'definition-a', 2);
		const sameName = scheduled('other', 'definition-b', 1);
		const previous = scheduled('older', 'definition-a', 1);
		const result = groupAutomaticWorkflowRuns([recent, sameName, manual, previous]);
		expect(result.individual).toEqual([manual]);
		expect(result.automatic.map(({ definitionId, runs }) => [definitionId, runs.map(({ runId }) => runId)]))
			.toEqual([['definition-a', ['newer', 'older']], ['definition-b', ['other']]]);
	});
});
