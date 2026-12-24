import { beforeEach, describe, expect, it, vi } from 'vitest';

import { filterWorkflowRunSearchResults } from '$lib/sidebar/search/workflow-run-search.js';
import { parseChatSearch } from '$shared/chat-filter-query';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

vi.mock('$shared/chat-filter-query', async () => {
	const actual = await vi.importActual<typeof import('$shared/chat-filter-query')>(
		'$shared/chat-filter-query',
	);
	return { ...actual, parseChatSearch: vi.fn(actual.parseChatSearch) };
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
	});

	it('parses once for the whole run collection', () => {
		const runs = Array.from({ length: 40 }, (_, index) => run(`run-${index}`));
		expect(filterWorkflowRunSearchResults(runs, 'workflow:release is:!archived')).toEqual(runs);
		expect(parseChatSearch).toHaveBeenCalledTimes(1);
	});
});
