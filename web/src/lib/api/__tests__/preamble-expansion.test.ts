import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { expandPreamble } from '../preamble-expansion';
import type { ExpandPreambleRequest } from '$shared/preambles';

vi.stubGlobal('localStorage', {
	getItem: (key: string) =>
		key === 'bearer-token' ? JSON.stringify({ token: 'test-token', epoch: null }) : null,
	setItem: () => {},
	removeItem: () => {},
});

const preambleId = '00000000-0000-4000-8000-000000000042';

describe('preamble expansion contract', () => {
	let fetchMock: ReturnType<typeof vi.fn>;

	beforeEach(() => {
		fetchMock = vi.fn();
		vi.stubGlobal('fetch', fetchMock);
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('sends default omission and explicit value by alias or UUID to /api/v1/preambles/expand', async () => {
		const response = {
			success: true,
			sourceId: preambleId,
			sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
			contextProjectPath: '/repo',
			contextExecutorId: 'local',
			expandedText: 'Review the login page',
		};
		fetchMock.mockImplementation(() => Promise.resolve(Response.json(response)));

		await expandPreamble({
			id: 'review',
			arguments: { type: 'default' },
			context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
		});
		await expandPreamble({
			id: preambleId,
			arguments: { type: 'value', value: 'the login page' },
			context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
		});

		expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/preambles/expand');
		expect(fetchMock.mock.calls[0][1].method).toBe('POST');
		expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({
			id: 'review',
			arguments: { type: 'default' },
			context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
		});
		expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({
			id: preambleId,
			arguments: { type: 'value', value: 'the login page' },
			context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
		});
	});

	it('sends the scheduled target context and receives deferred chat tokens', async () => {
		fetchMock.mockResolvedValueOnce(
			Response.json({
				success: true,
				sourceId: preambleId,
				sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
				contextProjectPath: '/repo',
				contextExecutorId: 'local',
				expandedText: 'Review {{chat_id}}',
			}),
		);
		const request: ExpandPreambleRequest = {
			id: preambleId,
			arguments: { type: 'default' },
			context: {
				type: 'scheduled-prompt',
				target: { type: 'new-chat', projectPath: '/repo' },
			},
		};
		const result = await expandPreamble(request);
		expect(result.expandedText).toBe('Review {{chat_id}}');
		expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual(request);
	});

	it('supports cli context on expand requests', async () => {
		fetchMock.mockResolvedValueOnce(
			Response.json({
				success: true,
				sourceId: preambleId,
				sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
				contextProjectPath: '/repo',
				contextExecutorId: 'local',
				expandedText: 'CLI expanded',
			}),
		);
		await expandPreamble({
			id: preambleId,
			arguments: { type: 'value', value: 'x' },
			context: { type: 'cli', chatId: '1787471053739199', projectPath: '/repo' },
		});
		expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toMatchObject({
			context: { type: 'cli', chatId: '1787471053739199', projectPath: '/repo' },
		});
	});

	it('rejects malformed expansion responses', async () => {
		fetchMock.mockResolvedValueOnce(
			Response.json({
				success: true,
				sourceId: preambleId,
				sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
				contextProjectPath: '/repo',
				contextExecutorId: 'local',
				expandedText: 42,
			}),
		);
		const expError = await expandPreamble({
			id: 'review',
			arguments: { type: 'value', value: 'the API' },
			context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
		}).catch((err: unknown) => err);
		expect((expError as Error).message).toBe('Invalid preamble expansion response');
	});

	it('passes an abort signal to expansion requests', async () => {
		let release!: (response: Response) => void;
		fetchMock.mockImplementation(() => new Promise<Response>((resolve) => (release = resolve)));
		const controller = new AbortController();
		const expanding = expandPreamble(
			{
				id: preambleId,
				arguments: { type: 'value', value: 'the API' },
				context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
			},
			{ signal: controller.signal },
		);
		const requestSignal = fetchMock.mock.calls[0][1].signal as AbortSignal;
		expect(requestSignal.aborted).toBe(false);
		controller.abort();
		expect(requestSignal.aborted).toBe(true);
		release(
			Response.json({
				success: true,
				sourceId: preambleId,
				sourceUpdatedAt: '2029-01-01T00:00:00.000Z',
				contextProjectPath: '/repo',
				contextExecutorId: 'local',
				expandedText: 'Review the API in /repo',
			}),
		);
		await expanding;
	});
});
