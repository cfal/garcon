import { beforeEach, expect, it, vi } from 'vitest';
import type { PullRequestBrowserList, PullRequestConnection } from '$shared/pull-request-browser';
import { apiGet, apiPost } from '../client.js';
import { getPullRequestConnections, handoverWorkflowRepository, listConnectedPullRequests } from '../pull-requests.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn() }));

const connection = {
	id: 'synthetic-connection',
	executorId: 'local',
	projectPath: '/synthetic',
	repository: { host: 'git.example.invalid', nameWithOwner: 'synthetic/repository' },
	url: 'https://git.example.invalid/synthetic/repository',
	viewerLogin: 'synthetic-reviewer',
	updatedAt: '2029-01-01T00:00:00.000Z',
	scan: { status: 'pending', scannedAt: null, message: null },
} satisfies PullRequestConnection;
const legacy = { ...connection, legacyReview: true } satisfies PullRequestConnection;
const handedOver = { ...connection, updatedAt: '2029-01-01T00:01:00.000Z' };

beforeEach(() => vi.resetAllMocks());

it('confirms handover against the captured connection and returns the new revision', async () => {
	vi.mocked(apiPost).mockResolvedValueOnce({ connection: handedOver });
	await expect(handoverWorkflowRepository(legacy)).resolves.toEqual(handedOver);
	expect(apiPost).toHaveBeenCalledExactlyOnceWith('/api/v1/pull-requests/connections/handover', {
		connectionId: legacy.id,
		expectedUpdatedAt: legacy.updatedAt,
		expectedViewerLogin: legacy.viewerLogin,
		confirm: true,
	});
});

it('blocks unconfirmed repository types and blank accounts before sending a handover', async () => {
	for (const invalid of [connection, ...[null, '', '   '].map((viewerLogin) => ({ ...legacy, viewerLogin }))]) {
		await expect(handoverWorkflowRepository(invalid)).rejects.toThrow('Handover requires');
	}
	expect(apiPost).not.toHaveBeenCalled();
});

it('rejects missing, unmigrated, or redirected handover receipts', async () => {
	for (const returned of [
		undefined,
		{ ...handedOver, legacyReview: true },
		{ ...handedOver, id: 'other-connection' },
		{ ...handedOver, executorId: '00000000-0000-4000-8000-000000000001' },
		{ ...handedOver, projectPath: '/different' },
		{ ...handedOver, viewerLogin: 'different-reviewer' },
		{ ...handedOver, repository: { ...connection.repository, host: 'other.example.invalid' } },
		{ ...handedOver, repository: { ...connection.repository, nameWithOwner: 'synthetic/other' } },
	]) {
		vi.mocked(apiPost).mockResolvedValueOnce({ connection: returned });
		await expect(handoverWorkflowRepository(legacy)).rejects.toThrow('Invalid workflow response at pullRequestConnection.handover');
	}
});

it('passes connection and pull list responses through with the requested scope', async () => {
	const options = { signal: new AbortController().signal };
	const connections = { connections: [connection] };
	const list = { connection, pulls: [] } satisfies PullRequestBrowserList;
	vi.mocked(apiGet).mockResolvedValueOnce(connections).mockResolvedValueOnce(list);
	await expect(getPullRequestConnections(options)).resolves.toEqual(connections);
	await expect(listConnectedPullRequests(connection.id, options)).resolves.toEqual(list);
	expect(apiGet).toHaveBeenNthCalledWith(1, '/api/v1/pull-requests', options);
	expect(apiGet).toHaveBeenNthCalledWith(2, '/api/v1/pull-requests/list?connectionId=synthetic-connection', options);
});
