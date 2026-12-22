import { beforeEach, expect, it, vi } from 'vitest';
import type {
	WorkflowDeleteRunRequest,
	WorkflowRenameRunRequest,
	WorkflowRunResponse,
} from '$shared/workflow-types';
import { apiPost } from '../client.js';
import {
	archiveWorkflowRun,
	deleteWorkflowDefinition,
	deleteWorkflowRun,
	renameWorkflowRun,
} from '../workflows.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn() }));

const RUN_ID = '1783725900000123';
const OWNED_CHAT_IDS = ['1700000000000001', '1700000000000002'];

beforeEach(() => vi.resetAllMocks());

it('sends run deletion with exact expected child ids and definition deletion', async () => {
	const command = { requestId: 'delete', runId: RUN_ID };
	for (const expectedChildChatIds of [OWNED_CHAT_IDS, []]) {
		const request = { ...command, expectedChildChatIds };
		await deleteWorkflowRun(request);
		expect(apiPost).toHaveBeenCalledWith('/api/v1/workflows/runs/delete', {
			runId: RUN_ID,
			requestId: 'delete',
			expectedChildChatIds,
		});
	}
	const deletion = { definitionId: 'example', expectedHead: 2, requestId: 'delete' };
	await deleteWorkflowDefinition(deletion);
	expect(apiPost).toHaveBeenCalledWith('/api/v1/workflows/definitions/delete', deletion);
});

it('keeps a failed manual archive separate from deletion', async () => {
	const request = { requestId: 'archive', runId: RUN_ID };
	vi.mocked(apiPost).mockRejectedValueOnce(new Error('Run is active'));
	await expect(archiveWorkflowRun(request)).rejects.toThrow('Run is active');
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/workflows/runs/archive', request);
});

it('rejects missing or invalid expected child ids before sending', async () => {
	const command = { requestId: 'delete', runId: RUN_ID };
	const invalid: unknown[] = [
		command,
		{ ...command, expectedChildChatIds: undefined },
		{ ...command, expectedChildChatIds: ['bad'] },
		{
			...command,
			expectedChildChatIds: ['1700000000000001', '1700000000000001'],
		},
	];
	for (const request of invalid) {
		await expect(deleteWorkflowRun(request as WorkflowDeleteRunRequest)).rejects.toThrow(
			'expectedChildChatIds',
		);
	}
	expect(apiPost).not.toHaveBeenCalled();
});

it('sends run rename to the dedicated route and returns the decoded run', async () => {
	const request: WorkflowRenameRunRequest = {
		requestId: 'rename-1',
		runId: RUN_ID,
		name: 'Renamed run',
	};
	const response: WorkflowRunResponse = {
		run: {
			runId: RUN_ID,
			name: 'Renamed run',
			status: 'running',
			origin: { kind: 'manual' },
			archived: false,
			bundleDigest: 'sha256:bundle',
			journalVersion: 4,
			isDraftTest: false,
			createdAt: '2026-01-01T00:00:00.000Z',
			updatedAt: '2026-01-02T00:00:00.000Z',
		},
	};
	vi.mocked(apiPost).mockResolvedValueOnce(response);

	await expect(renameWorkflowRun(request)).resolves.toEqual(response);
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/workflows/runs/rename', {
		requestId: 'rename-1',
		runId: RUN_ID,
		name: 'Renamed run',
	});
});

it('propagates run rename refusals', async () => {
	const request: WorkflowRenameRunRequest = { requestId: 'rename-2', runId: RUN_ID, name: '' };
	vi.mocked(apiPost).mockRejectedValueOnce(new Error('name must be 1 to 512 bytes.'));
	await expect(renameWorkflowRun(request)).rejects.toThrow('name must be 1 to 512 bytes.');
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/workflows/runs/rename', request);
});
