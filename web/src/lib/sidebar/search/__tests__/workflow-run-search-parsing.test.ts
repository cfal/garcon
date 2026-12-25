import { beforeEach, describe, expect, it, vi } from 'vitest';

import {
	createWorkflowRunSearchMatcher,
	filterWorkflowRunSearchResults,
} from '$lib/sidebar/search/workflow-run-search.js';
import { sidebarEntries } from '$lib/sidebar/display/sidebar-workflow-rows.js';
import { parseChatSearch } from '$shared/chat-filter-query';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

vi.mock('$shared/chat-filter-query', async () => {
	const actual = await vi.importActual<typeof import('$shared/chat-filter-query')>(
		'$shared/chat-filter-query',
	);
	return { ...actual, parseChatSearch: vi.fn(actual.parseChatSearch) };
});

vi.mock('$lib/sidebar/search/workflow-run-search.js', async () => {
	const actual = await vi.importActual<typeof import('$lib/sidebar/search/workflow-run-search.js')>(
		'$lib/sidebar/search/workflow-run-search.js',
	);
	return {
		...actual,
		createWorkflowRunSearchMatcher: vi.fn(actual.createWorkflowRunSearchMatcher),
	};
});

function run(id: string): WorkflowSidebarRun {
	return {
		runId: id,
		name: `Release ${id}`,
		status: 'completed',
		origin: { kind: 'manual' },
		definitionId: 'definition-release',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
	};
}

describe('workflow run search query parsing', () => {
	beforeEach(() => {
		vi.mocked(parseChatSearch).mockClear();
		vi.mocked(createWorkflowRunSearchMatcher).mockClear();
	});

	it('parses once for the whole run collection', () => {
		const runs = Array.from({ length: 40 }, (_, index) => run(`run-${index}`));
		expect(filterWorkflowRunSearchResults(runs, 'workflow:release is:!archived')).toEqual(runs);
		expect(parseChatSearch).toHaveBeenCalledTimes(1);
	});

	it('uses the shared matcher once for the whole sidebar run collection', () => {
		const runs = Array.from({ length: 40 }, (_, index) => ({
			...run(`run-${index}`),
			isArchived: index % 2 === 1,
		}));
		const query = 'workflow:release is:!archived';
		const { matchingChatIds } = sidebarEntries(
			[],
			runs,
			runs.map((item) => item.runId),
			query,
			new Set(),
		);
		const expectedIds = runs.filter((item) => !item.isArchived).map((item) => item.runId);
		expect(createWorkflowRunSearchMatcher).toHaveBeenCalledTimes(1);
		expect(createWorkflowRunSearchMatcher).toHaveBeenCalledWith(query);
		expect(parseChatSearch).toHaveBeenCalledTimes(1);
		expect(matchingChatIds && [...matchingChatIds]).toEqual(expectedIds);
	});

	it('formats run creation dates only when the query filters by creation date', () => {
		const runs = Array.from({ length: 40 }, (_, index) => run(`${1700000000000000 + index}`));
		const toISOString = vi.spyOn(Date.prototype, 'toISOString');
		try {
			const textMatcher = createWorkflowRunSearchMatcher('workflow:release');
			toISOString.mockClear();
			expect(runs.filter(textMatcher)).toEqual(runs);
			expect(toISOString).not.toHaveBeenCalled();

			const dateMatcher = createWorkflowRunSearchMatcher(
				'workflow:release created-after:2023-01-01',
			);
			toISOString.mockClear();
			expect(runs.filter(dateMatcher)).toEqual(runs);
			expect(toISOString).toHaveBeenCalledTimes(runs.length);
		} finally {
			toISOString.mockRestore();
		}
	});
});
