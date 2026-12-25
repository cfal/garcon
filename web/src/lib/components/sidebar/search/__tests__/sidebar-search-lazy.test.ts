import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import SidebarHost from '../../__tests__/SidebarHost.svelte';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { filterWorkflowRunSearchResults } from '$lib/sidebar/search/workflow-run-search.js';
import type { listChats as listChatsApi } from '$lib/api/chats.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

vi.mock('$lib/sidebar/search/workflow-run-search.js', async () => {
	const actual = await vi.importActual<typeof import('$lib/sidebar/search/workflow-run-search.js')>(
		'$lib/sidebar/search/workflow-run-search.js',
	);
	return {
		...actual,
		filterWorkflowRunSearchResults: vi.fn(actual.filterWorkflowRunSearchResults),
	};
});

function run(id: string): WorkflowSidebarRun {
	return {
		runId: id,
		name: `Run ${id}`,
		status: 'completed',
		origin: { kind: 'manual' },
		definitionId: 'definition-1',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/tmp/project',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
	};
}

describe('closed sidebar search', () => {
	afterEach(() => {
		cleanup();
		vi.clearAllMocks();
	});

	it('does not filter or merge workflow runs during closed-dialog list updates', async () => {
		let workflowRuns: WorkflowSidebarRun[] = [];
		const listChats = vi.fn<typeof listChatsApi>(async () => ({
			sessions: [],
			total: 0,
			lastSelectedChatId: null,
			workflowRuns,
			sidebarOrder: workflowRuns.map((entry) => entry.runId),
			workflowRunsAvailable: true,
		}));
		const chatSessions = new ChatSessionsStore({ listChats });
		render(SidebarHost, { chatSessions, autoLoadSavedSearches: false });
		await tick();
		expect(filterWorkflowRunSearchResults).not.toHaveBeenCalled();

		workflowRuns = Array.from({ length: 100 }, (_, index) => run(`run-${index}`));
		await chatSessions.refreshChats();
		await tick();
		expect(chatSessions.workflowRuns).toHaveLength(100);
		expect(filterWorkflowRunSearchResults).not.toHaveBeenCalled();

		await fireEvent.click(await screen.findByRole('button', { name: 'Search chats...' }));
		await waitFor(() => expect(filterWorkflowRunSearchResults).toHaveBeenCalled());
	});
});
