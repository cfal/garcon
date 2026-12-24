import { describe, expect, it } from 'vitest';

import { filterWorkflowRunSearchResults } from '$lib/sidebar/search/workflow-run-search.js';
import { matchesWorkflowRun } from '$lib/sidebar/display/sidebar-workflow-rows.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

function run(
	id: string,
	name: string,
	overrides: Partial<WorkflowSidebarRun> = {},
): WorkflowSidebarRun {
	return {
		runId: id,
		name,
		status: 'completed',
		origin: { kind: 'manual' },
		definitionId: 'definition-release',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace/release',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

const runs = [
	run('run-release', 'Release check'),
	run('run-archived', 'Release check', { isArchived: true }),
	run('run-other', 'Deploy application', {
		definitionId: 'definition-deploy',
		projectPath: '/workspace/deploy',
	}),
];

describe('workflow run search filtering', () => {
	it.each([
		'release',
		'workflow:release',
		'workflow:"Release check"',
		'workflow:id:definition-release',
		'workflow:release is:archived',
		'is:archived',
		'id:run-other',
		'project:deploy',
	])('matches the shared workflow predicate once through the mixed projection for %s', (query) => {
		const expected = runs.filter((candidate) => matchesWorkflowRun(candidate, query));
		expect(filterWorkflowRunSearchResults(runs, query)).toEqual(expected);
	});

	it('retains the original run summaries rather than constructing chat records', () => {
		const result = filterWorkflowRunSearchResults(runs, 'workflow:"Release check"');
		expect(result).toEqual([runs[0], runs[1]]);
		expect(result[0]).toBe(runs[0]);
		expect(result[1]).toBe(runs[1]);
	});
});
