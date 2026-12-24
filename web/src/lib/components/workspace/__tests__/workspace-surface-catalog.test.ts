import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { subscribeWorkspaceEvents } from '$lib/events/workspace-router.js';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { WorkflowRun } from '$shared/workflow-types';
import WorkspaceSurfaceCatalogTestHost from './WorkspaceSurfaceCatalogTestHost.svelte';

const runtime = vi.hoisted(() => ({
	chatSessions: null as unknown,
	workflows: null as unknown,
	workspace: null as unknown,
}));

vi.mock('$lib/context', () => ({
	getChatSessions: () => runtime.chatSessions,
	getWorkflowWorkspace: () => runtime.workflows,
	getWorkspaceCoordinator: () => runtime.workspace,
	getFileSessions: () => ({}),
	getBrowserTabs: () => ({}),
	getModelCatalog: () => ({}),
	getTerminalRegistry: () => ({}),
}));

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

function workflowRunRecord(runId: string, name: string): WorkflowRun {
	return {
		runId,
		name,
		status: 'completed',
		origin: { kind: 'manual' },
		published: { definitionId: 'definition-1', revision: 3 },
		archived: false,
		bundleDigest: 'sha256:bundle',
		journalVersion: 2,
		isDraftTest: false,
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
	};
}

function surfaceWorkspace(runIds: readonly string[]) {
	return {
		layout: {
			snapshot: {
				surfaces: Object.fromEntries(
					runIds.map((runId) => [
						`workflow-run:${runId}`,
						{ id: `workflow-run:${runId}`, type: 'workflow-run' as const, runId },
					]),
				),
			},
		},
	};
}

function subscribeInvalidations(chatSessions: ChatSessionsStore, invalidate = vi.fn()) {
	const fixture = openPushFixture();
	const unsubscribe = subscribeWorkspaceEvents(fixture.ws, {
		apiProviders: { invalidate: vi.fn() },
		chatBoardInvalidations: { publish: vi.fn() },
		executors: new ExecutorsStore(),
		preambles: { refreshIfLoaded: vi.fn() },
		preambleSelections: { publish: vi.fn() },
		remoteSettings: { applySnapshot: vi.fn() },
		scheduledPrompts: { refreshIfLoaded: vi.fn() },
		snippets: { refreshIfLoaded: vi.fn() },
		ticketsInvalidations: { publish: vi.fn() },
		chatSessions,
		workflows: { invalidate },
	});
	return {
		send: (revision: number) => fixture.send({ type: 'workflows-invalidated', revision }),
		dispose: () => {
			unsubscribe();
			fixture.close();
		},
	};
}

describe('workflow run tab title', () => {
	it.each(['session present with old detail', 'session not created'] as const)(
		'updates open run tab labels on workflows-invalidated (%s)',
		async (mode) => {
			let summaryName = 'Original workflow run';
			const listChats = vi.fn(async () =>
				chatListResponse({
					workflowRuns: [workflowSidebarRun('run-1', { name: summaryName })],
				}),
			);
			const chatSessions = new ChatSessionsStore({ listChats });
			await chatSessions.refreshChats();

			const staleSessionRun = workflowRunRecord('run-1', 'Original workflow run');
			runtime.chatSessions = chatSessions;
			runtime.workflows = {
				run: () =>
					mode === 'session not created'
						? null
						: { run: staleSessionRun },
			};
			runtime.workspace = surfaceWorkspace(['run-1']);

			render(WorkspaceSurfaceCatalogTestHost, { surfaceId: 'workflow-run:run-1' });
			expect(screen.getByTestId('tab-label').textContent).toBe('Run: Original workflow run');

			const invalidations = subscribeInvalidations(chatSessions);
			try {
				summaryName = 'Renamed run title';
				invalidations.send(2);

				await waitFor(() =>
					expect(screen.getByTestId('tab-label').textContent).toBe('Run: Renamed run title'),
				);
				expect(listChats).toHaveBeenCalledTimes(2);
			} finally {
				invalidations.dispose();
			}
		},
	);

	it('falls back to the open run session name before summaries load', () => {
		const chatSessions = new ChatSessionsStore({ listChats: vi.fn(() => new Promise<never>(() => undefined)) });
		runtime.chatSessions = chatSessions;
		runtime.workflows = { run: () => ({ run: workflowRunRecord('run-1', 'Session run name') }) };
		runtime.workspace = surfaceWorkspace(['run-1']);

		render(WorkspaceSurfaceCatalogTestHost, { surfaceId: 'workflow-run:run-1' });
		expect(screen.getByTestId('tab-label').textContent).toBe('Run: Session run name');
	});
});
