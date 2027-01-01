import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	createPreamble,
	expandPreamble,
	getPreambles,
	previewScriptPreamble,
	removePreamble,
	reorderPreambles,
	updatePreamble,
} from '../preambles';

vi.stubGlobal('localStorage', {
	getItem: (key: string) =>
		key === 'bearer-token' ? JSON.stringify({ token: 'test-token', epoch: null }) : null,
	setItem: () => {},
	removeItem: () => {},
});

const PREAMBLE_ID = '3502b645-222b-49d2-ac39-1c91f9fb1174';

const preamble = {
	id: PREAMBLE_ID,
	enabled: true,
	title: 'Repository conventions',
	content: 'Use the repository conventions.',
	scope: { type: 'global' as const },
	createdAt: '2029-01-01T00:00:00.000Z',
	updatedAt: '2029-01-01T00:00:00.000Z',
};
const normalizedPreamble = {
	...preamble,
	agentIds: [],
	tagFilter: { mode: 'any' as const, tags: [] },
};

describe('preambles API contract', () => {
	let fetchMock: ReturnType<typeof vi.fn>;

	beforeEach(() => {
		fetchMock = vi.fn();
		vi.stubGlobal('fetch', fetchMock);
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('posts only the authored script and rejects malformed group previews', async () => {
		const preview = {
			name: 'Example',
			groups: { default: { guidance: 'Hello', signatures: ['hello()'], exports: ['hello'] } },
		};
		fetchMock.mockResolvedValueOnce({ ok: true, json: async () => preview })
			.mockResolvedValueOnce({ ok: true, json: async () => ({ ...preview, groups: { default: {} } }) });
		await expect(previewScriptPreamble('source')).resolves.toEqual(preview);
		expect(fetchMock).toHaveBeenCalledWith('/api/v1/preambles/preview', expect.objectContaining({
			method: 'POST', body: JSON.stringify({ script: 'source' }),
		}));
		await expect(previewScriptPreamble('invalid')).rejects.toThrow('Invalid script preamble preview');
	});

	it('normalizes snapshots and sends typed catalog mutations', async () => {
		fetchMock
			.mockResolvedValueOnce({
				ok: true,
				json: async () => ({ revision: 1, preambles: [preamble] }),
			})
			.mockResolvedValue({
				ok: true,
				json: async () => ({
					success: true,
					snapshot: { revision: 2, preambles: [preamble] },
				}),
			});

		await expect(getPreambles()).resolves.toEqual({
			revision: 1,
			preambles: [normalizedPreamble],
		});
		const definition = {
			enabled: true,
			title: 'Repository conventions',
			content: 'Use the repository conventions.',
			scope: { type: 'global' as const },
			agentIds: ['codex'],
			tagFilter: { mode: 'all' as const, tags: ['backend', 'review-needed'] },
		};
		await createPreamble({ expectedRevision: 1, preamble: definition });
		await updatePreamble({ expectedRevision: 1, id: PREAMBLE_ID, preamble: definition });
		await removePreamble({ expectedRevision: 1, id: PREAMBLE_ID });
		await reorderPreambles({ expectedRevision: 1, orderedPreambleIds: [PREAMBLE_ID] });

		expect(fetchMock.mock.calls.map(([url, options]) => [url, options?.method])).toEqual([
			['/api/v1/preambles', undefined],
			['/api/v1/preambles', 'POST'],
			['/api/v1/preambles', 'PUT'],
			['/api/v1/preambles', 'DELETE'],
			['/api/v1/preambles/reorder', 'PUT'],
		]);
		expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({
			expectedRevision: 1,
			preamble: definition,
		});
	});

	it('rejects malformed catalog responses', async () => {
		fetchMock.mockResolvedValueOnce(
			Response.json({ revision: 1, preambles: [{ ...preamble, id: '' }] }),
		);
		await expect(getPreambles()).rejects.toThrow('Invalid preambles response');

		fetchMock.mockResolvedValueOnce(Response.json({ success: true, snapshot: { revision: -1 } }));
		await expect(removePreamble({ expectedRevision: 1, id: PREAMBLE_ID })).rejects.toThrow(
			'Invalid preamble mutation response',
		);
	});

	it('posts prompt expansion requests with abort propagation and rejects malformed responses', async () => {
		const valid = {
			success: true,
			sourceId: PREAMBLE_ID,
			sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
			contextProjectPath: '/repo',
			contextExecutorId: 'local',
			expandedText: 'Review the API',
		};
		let release!: (response: Response) => void;
		fetchMock
			.mockImplementationOnce(() => new Promise<Response>((resolve) => (release = resolve)))
			.mockResolvedValueOnce(Response.json({ ...valid, expandedText: 42 }));

		const controller = new AbortController();
		const request = {
			id: 'review',
			arguments: { type: 'value' as const, value: 'the API' },
			context: { type: 'new-chat' as const, chatId: '1787471053739199', projectPath: '/repo' },
		};
		const pending = expandPreamble(request, { signal: controller.signal });
		expect(fetchMock).toHaveBeenCalledWith(
			'/api/v1/preambles/expand',
			expect.objectContaining({ method: 'POST', body: JSON.stringify(request) }),
		);
		const requestSignal = fetchMock.mock.calls[0][1].signal as AbortSignal;
		expect(requestSignal.aborted).toBe(false);
		controller.abort();
		expect(requestSignal.aborted).toBe(true);
		release(Response.json(valid));
		await expect(pending).resolves.toEqual(valid);
		await expect(expandPreamble(request)).rejects.toThrow('Invalid preamble expansion response');
	});
});
