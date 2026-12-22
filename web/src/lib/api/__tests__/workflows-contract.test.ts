import { beforeEach, expect, it, vi } from 'vitest';
import { apiPost } from '../client.js';
import { archiveWorkflowRun, deleteWorkflowDefinition, deleteWorkflowRun } from '../workflows.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn() }));

const RUN_ID = '1783725900000123';
const OWNED_CHAT_IDS = ['1700000000000001', '1700000000000002'];

beforeEach(() => vi.resetAllMocks());

it('keeps run deletion, branch deletion and definition deletion explicit', async () => {
	const command = { requestId: 'delete', runId: RUN_ID };
	for (const request of [
		{ ...command, deleteChildChats: false },
		{ ...command, deleteChildChats: true, expectedChildChatIds: OWNED_CHAT_IDS },
	]) {
		await deleteWorkflowRun(request);
		expect(apiPost).toHaveBeenCalledWith('/api/v1/workflows/runs/delete', request);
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

it('rejects missing, unexpected or invalid branch confirmations before sending', async () => {
	const command = { requestId: 'delete', runId: RUN_ID };
	for (const request of [
		{ ...command, deleteChildChats: true },
		{ ...command, deleteChildChats: false, expectedChildChatIds: [] },
		{ ...command, deleteChildChats: true, expectedChildChatIds: ['bad'] },
		{
			...command,
			deleteChildChats: true,
			expectedChildChatIds: ['1700000000000001', '1700000000000001'],
		},
	]) {
		await expect(deleteWorkflowRun(request)).rejects.toThrow('expectedChildChatIds');
	}
	expect(apiPost).not.toHaveBeenCalled();
});
