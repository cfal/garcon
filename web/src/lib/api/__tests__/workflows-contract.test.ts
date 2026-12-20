import { beforeEach, expect, it, vi } from 'vitest';
import type { WorkflowSidebarResponse } from '$shared/workflow-types';
import { apiGet, apiPost } from '../client.js';
import {
	archiveWorkflowRun,
	deleteWorkflowDefinition,
	deleteWorkflowRun,
	getWorkflowSidebar,
} from '../workflows.js';
import { WorkflowDecodeError } from '../workflow-decoders.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn() }));

const sidebar = {
	revision: 4,
	runIds: ['1783725900000123', '1783725900000124'],
	runs: [
		{
			runId: '1783725900000123',
			name: 'Synthetic run',
			status: 'running',
			origin: { kind: 'manual' },
			updatedAt: '2026-12-11T00:00:00.000Z',
			journalVersion: 2,
			attention: { running: 1, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
			hasUnresolvedAttempts: false,
			links: [
				{
					operationId: 'run/run-synthetic/0',
					attempt: 1,
					chatId: '1700000000000001',
					attemptCount: 1,
				},
			],
			projectPath: '/repo',
			executorId: 'local',
			isArchived: false,
			isPinned: false,
			childChatIds: ['1700000000000001'],
			ownedChatIds: ['1700000000000001', '1700000000000002'],
			linksTruncated: false,
		},
	],
	orders: { pinned: [], normal: [], archived: [] },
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

it('requests the next history page and validates branch identities', async () => {
	const signal = new AbortController().signal;
	const { runIds, ...page } = sidebar;
	vi.mocked(apiGet).mockResolvedValueOnce(page);
	await expect(getWorkflowSidebar(signal, 256)).resolves.toEqual(page);
	vi.mocked(apiGet).mockResolvedValueOnce(page);
	await expect(getWorkflowSidebar(signal)).rejects.toThrow('sidebar.runIds');
	vi.mocked(apiGet).mockResolvedValueOnce({ ...page, runIds });
	await expect(getWorkflowSidebar(signal, 256)).rejects.toThrow('sidebar.runIds');
	expect(apiGet).toHaveBeenCalledWith('/api/v1/workflows/runs/sidebar?offset=256', { signal });
	vi.mocked(apiGet).mockResolvedValueOnce({
		...sidebar,
		runs: [{ ...sidebar.runs[0], childChatIds: ['invalid'] }],
	});
	await expect(getWorkflowSidebar(signal)).rejects.toThrow('childChatIds');
});

it('keeps run deletion, branch deletion and definition deletion explicit', async () => {
	const command = { requestId: 'delete', runId: '1783725900000123' };
	for (const request of [
		{ ...command, deleteChildChats: false },
		{ ...command, deleteChildChats: true, expectedChildChatIds: sidebar.runs[0]!.ownedChatIds },
	]) {
		await deleteWorkflowRun(request);
		expect(apiPost).toHaveBeenCalledWith('/api/v1/workflows/runs/delete', request);
	}
	const deletion = { definitionId: 'example', expectedHead: 2, requestId: 'delete' };
	await deleteWorkflowDefinition(deletion);
	expect(apiPost).toHaveBeenCalledWith('/api/v1/workflows/definitions/delete', deletion);
});

it('keeps a failed manual archive separate from deletion', async () => {
	const request = { requestId: 'archive', runId: '1783725900000123' };
	vi.mocked(apiPost).mockRejectedValueOnce(new Error('Run is active'));
	await expect(archiveWorkflowRun(request)).rejects.toThrow('Run is active');
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/workflows/runs/archive', request);
});

it('rejects invalid membership and incomplete ownership before displaying a branch', async () => {
	const signal = new AbortController().signal;
	const run = sidebar.runs[0]!;
	for (const ids of [null, ['invalid'], ['1700000000000001', '1700000000000001']]) {
		vi.mocked(apiGet).mockResolvedValueOnce({ ...sidebar, runIds: ids });
		await expect(getWorkflowSidebar(signal)).rejects.toThrow('sidebar.runIds');
		for (const field of ['ownedChatIds', 'childChatIds']) {
			vi.mocked(apiGet).mockResolvedValueOnce({ ...sidebar, runs: [{ ...run, [field]: ids }] });
			await expect(getWorkflowSidebar(signal)).rejects.toThrow(field);
		}
	}
	vi.mocked(apiGet).mockResolvedValueOnce({ ...sidebar, runs: [{ ...run, ownedChatIds: [] }] });
	await expect(getWorkflowSidebar(signal)).rejects.toThrow('ownedChatIds');
	const detached = { ...sidebar, runs: [{ ...run, childChatIds: [] }] };
	vi.mocked(apiGet).mockResolvedValueOnce(detached);
	await expect(getWorkflowSidebar(signal)).resolves.toEqual(detached);
});

it('rejects missing, unexpected or invalid branch confirmations before sending', async () => {
	const command = { requestId: 'delete', runId: '1783725900000123' };
	for (const request of [
		{ ...command, deleteChildChats: true },
		{ ...command, deleteChildChats: false, expectedChildChatIds: [] },
		{ ...command, deleteChildChats: true, expectedChildChatIds: ['bad'] },
		{ ...command, deleteChildChats: true, expectedChildChatIds: ['1700000000000001', '1700000000000001'] },
	]) {
		await expect(deleteWorkflowRun(request)).rejects.toThrow('expectedChildChatIds');
	}
	expect(apiPost).not.toHaveBeenCalled();
});
