import { describe, expect, it } from 'vitest';
import type { WorkflowRun, WorkflowSidebarRun } from '$shared/workflow-types';
import { groupAutomaticWorkflowRuns, sidebarRunGroupKey } from '../runs/workflow-run-groups.js';

const manual: WorkflowRun = {
	runId: 'manual', name: 'Shared name', status: 'awaiting-decision', origin: { kind: 'manual' },
	bundleDigest: 'sha256:bundle', journalVersion: 1, isDraftTest: false, archived: false,
	createdAt: '2027-01-01T09:00:00Z', updatedAt: '2027-01-01T09:00:00Z',
};

function scheduled(runId: string, definitionId: string, revision: number): WorkflowRun {
	return { ...manual, runId, published: { definitionId, revision }, origin: { kind: 'schedule', scheduleId: 'schedule', slotUtc: manual.createdAt } };
}

function sidebarRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Release note',
		status: 'completed',
		origin: { kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-01T09:00:00Z' },
		definitionId: 'definition-a',
		updatedAt: '2027-01-01T09:00:00Z',
		journalVersion: 4,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		...overrides,
	};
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

describe('sidebar routine success grouping', () => {
	it('returns a stable identity without the run-group prefix for completed scheduled successes', () => {
		const run = sidebarRun();
		const key = sidebarRunGroupKey(run, false, false);
		expect(key).toBeTypeOf('string');
		expect(key!.startsWith('run-group:')).toBe(false);
		expect(sidebarRunGroupKey(run, false, false)).toBe(key);
	});

	it('groups only the same definition and origin source', () => {
		const first = sidebarRun({ runId: 'first' });
		const sameSource = sidebarRun({
			runId: 'second',
			updatedAt: '2027-01-02T09:00:00Z',
			origin: { kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-02T09:00:00Z' },
		});
		const otherSchedule = sidebarRun({
			origin: { kind: 'schedule', scheduleId: 'schedule-b', slotUtc: '2027-01-01T09:00:00Z' },
		});
		const otherDefinition = sidebarRun({ definitionId: 'definition-b' });
		const pullRequest = sidebarRun({
			origin: {
				kind: 'pullRequest',
				triggerId: 'schedule-a',
				claimId: 'claim-a',
				repoId: 'repo-a',
				prNumber: 7,
				observedHead: 'abc123',
			},
		});
		const sameTrigger = sidebarRun({
			runId: 'third',
			origin: {
				kind: 'pullRequest',
				triggerId: 'schedule-a',
				claimId: 'claim-b',
				repoId: 'repo-a',
				prNumber: 8,
				observedHead: 'def456',
			},
		});
		const key = sidebarRunGroupKey(first, false, false);
		expect(sidebarRunGroupKey(sameSource, false, false)).toBe(key);
		expect(sidebarRunGroupKey(otherSchedule, false, false)).not.toBe(key);
		expect(sidebarRunGroupKey(otherDefinition, false, false)).not.toBe(key);
		const pullRequestKey = sidebarRunGroupKey(pullRequest, false, false);
		expect(pullRequestKey).not.toBe(key);
		expect(sidebarRunGroupKey(sameTrigger, false, false)).toBe(pullRequestKey);
	});

	it.each(['running', 'awaiting-decision', 'needs-attention', 'failed', 'stopped', 'abandoned'] as const)(
		'excludes %s runs',
		(status) => {
			expect(sidebarRunGroupKey(sidebarRun({ status }), false, false)).toBeNull();
		},
	);

	it.each(['running', 'awaitingDecision', 'failed', 'unknown', 'budgetLimited'] as const)(
		'excludes completed runs with %s attention',
		(field) => {
			const run = sidebarRun({
				attention: { ...sidebarRun().attention, [field]: 1 },
			});
			expect(sidebarRunGroupKey(run, false, false)).toBeNull();
		},
	);

	it('excludes runs with unresolved attempts, truncated links, child attention or stale evidence', () => {
		expect(sidebarRunGroupKey(sidebarRun({ hasUnresolvedAttempts: true }), false, false)).toBeNull();
		expect(sidebarRunGroupKey(sidebarRun({ linksTruncated: true }), false, false)).toBeNull();
		expect(sidebarRunGroupKey(sidebarRun(), true, false)).toBeNull();
		expect(sidebarRunGroupKey(sidebarRun(), false, true)).toBeNull();
	});

	it('excludes manual runs, test drafts and empty grouping identities', () => {
		expect(sidebarRunGroupKey(sidebarRun({ origin: { kind: 'manual' } }), false, false)).toBeNull();
		const draft = sidebarRun();
		delete draft.definitionId;
		expect(sidebarRunGroupKey(draft, false, false)).toBeNull();
		expect(sidebarRunGroupKey(sidebarRun({ definitionId: '' }), false, false)).toBeNull();
		expect(
			sidebarRunGroupKey(
				sidebarRun({ origin: { kind: 'schedule', scheduleId: '', slotUtc: '2027-01-01T09:00:00Z' } }),
				false,
				false,
			),
		).toBeNull();
		expect(
			sidebarRunGroupKey(
				sidebarRun({
					origin: {
						kind: 'pullRequest',
						triggerId: '',
						claimId: 'claim-a',
						repoId: 'repo-a',
						prNumber: 7,
						observedHead: 'abc123',
					},
				}),
				false,
				false,
			),
		).toBeNull();
	});
});
