import { describe, expect, it } from 'vitest';

import {
	createWorkflowRunSearchMatcher,
	filterWorkflowRunSearchResults,
	hasWorkflowFilter,
} from '$lib/sidebar/search/workflow-run-search.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { isUnreadRunStatus } from '$lib/workflows/runs/workflow-run-status.js';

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
		['release', ['run-release', 'run-archived']],
		['workflow:release', ['run-release', 'run-archived']],
		['workflow:"Release check"', ['run-release', 'run-archived']],
		['workflow:id:definition-release', ['run-release', 'run-archived']],
		['workflow:release is:archived', ['run-archived']],
		['is:archived', ['run-archived']],
		['id:run-other', ['run-release', 'run-archived', 'run-other']],
		['project:deploy', ['run-other']],
	])('filters %s to the expected runs', (query, expectedIds) => {
		expect(filterWorkflowRunSearchResults(runs, query).map((item) => item.runId)).toEqual(expectedIds);
	});

	it('retains the original run summaries rather than constructing chat records', () => {
		const result = filterWorkflowRunSearchResults(runs, 'workflow:"Release check"');
		expect(result).toEqual([runs[0], runs[1]]);
		expect(result[0]).toBe(runs[0]);
		expect(result[1]).toBe(runs[1]);
	});

	it.each([
		['manual', ['run-release', 'run-archived', 'run-other']],
		['deploy', ['run-other']],
		['title:release', ['run-release', 'run-archived']],
		['workflow:Release', ['run-release', 'run-archived']],
		['workflow:"Release"', []],
		['workflow:"release CHECK"', ['run-release', 'run-archived']],
		['workflow:missing', []],
		['workflow:', ['run-release', 'run-archived', 'run-other']],
		['WORKFLOW:release', ['run-release', 'run-archived']],
		['workflow:ID:definition-release', []],
		['workflow:id:DEFINITION-RELEASE', []],
		['"workflow:release"', []],
		['is:!archived', ['run-release', 'run-other']],
		['tag:ops', []],
		['agent:claude', []],
		['model:sonnet', []],
		['parent:1700000000000001', []],
		['source:1700000000000001', []],
	] as const)('matches the shared run predicate for %s', (query, expectedIds) => {
		const predicate = createWorkflowRunSearchMatcher(query);
		expect(runs.filter(predicate).map((item) => item.runId)).toEqual(expectedIds);
		expect(filterWorkflowRunSearchResults(runs, query).map((item) => item.runId)).toEqual(
			expectedIds,
		);
	});

	it('derives creation time from timestamp run IDs and filters activity and run IDs', () => {
		const timestamped = [
			run('1700000000000001', 'Old run'),
			run('run-not-ts', 'New run'),
		];
		const ids = (query: string) =>
			filterWorkflowRunSearchResults(timestamped, query).map((item) => item.runId);
		expect(ids('created-before:2023-11-15')).toEqual(['1700000000000001']);
		expect(ids('created-after:2023-11-15')).toEqual(['run-not-ts']);
		expect(ids('updated-after:2024-12-31')).toEqual(['1700000000000001', 'run-not-ts']);
		expect(ids('id:1700000000000001')).toEqual(['1700000000000001']);
		expect(ids('1700000000000001')).toEqual(['1700000000000001']);
	});

	it('matches processing, unread and order-group facets on run status and flags', () => {
		const facetRuns = [
			run('pinned', 'Pinned', { isPinned: true, status: 'running' }),
			run('unread', 'Unread', { status: 'awaiting-decision' }),
		];
		const ids = (query: string) =>
			filterWorkflowRunSearchResults(facetRuns, query).map((item) => item.runId);
		expect(ids('status:active')).toEqual(['pinned']);
		expect(ids('status:unread')).toEqual(['unread']);
		expect(ids('is:pinned')).toEqual(['pinned']);
		expect(ids('is:normal')).toEqual(['unread']);
		expect(ids('is:pinned is:!archived')).toEqual(['pinned', 'unread']);
	});

	it('matches status:unread for failed, needs-attention and awaiting-decision only', () => {
		const statuses = [
			'failed',
			'needs-attention',
			'awaiting-decision',
			'running',
			'completed',
			'stopped',
			'abandoned',
		] as const;
		const statusRuns = statuses.map((status) => run(`run-${status}`, `Run ${status}`, { status }));
		const matchedIds = filterWorkflowRunSearchResults(statusRuns, 'status:unread').map(
			(item) => item.runId,
		);
		expect(matchedIds).toEqual(['run-failed', 'run-needs-attention', 'run-awaiting-decision']);
		for (const item of statusRuns) {
			expect(matchedIds.includes(item.runId)).toBe(isUnreadRunStatus(item.status));
		}
	});
});

describe('hasWorkflowFilter', () => {
	it.each([
		['', false],
		['   ', false],
		['release', false],
		['is:archived', false],
		['workflow:release', true],
		['WORKFLOW:release', true],
		['workflow:', true],
		['workflow:"Release check" is:archived', true],
		['"workflow:release"', false],
		['xworkflow:release', false],
	])('classifies %s as %s', (query, expected) => {
		expect(hasWorkflowFilter(query)).toBe(expected);
	});
});
