import { describe, expect, it, vi } from 'vitest';
import { SnippetExpansionController } from '../snippet-expansion-controller.svelte';
import type { ExpandPreambleRequest, ExpandPreambleResponse } from '$shared/preambles';

const request: ExpandPreambleRequest = {
	id: 'review',
	arguments: { type: 'value', value: 'the API' },
	context: { type: 'new-chat', chatId: '1787471053739199', projectPath: '/repo' },
};

const response: ExpandPreambleResponse = {
	success: true,
	sourceId: '00000000-0000-4000-8000-000000000001',
	sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
	contextExecutorId: 'local',
	contextProjectPath: '/repo',
	expandedText: 'Review the API in /repo',
};

describe('SnippetExpansionController', () => {
	it('tracks a pending expansion and returns the response', async () => {
		let resolve!: (value: ExpandPreambleResponse) => void;
		const expand = vi.fn(() => new Promise<ExpandPreambleResponse>((done) => (resolve = done)));
		const controller = new SnippetExpansionController({ expand });

		const running = controller.run(request);
		expect(controller.pending).toBe(true);
		expect(controller.pendingId).toBe('review');
		resolve(response);

		expect(await running).toEqual({ kind: 'expanded', response });
		expect(controller.pending).toBe(false);
		expect(controller.pendingId).toBeNull();
	});

	it('suppresses a duplicate expansion while one is pending', async () => {
		let resolve!: (value: ExpandPreambleResponse) => void;
		const expand = vi.fn(() => new Promise<ExpandPreambleResponse>((done) => (resolve = done)));
		const controller = new SnippetExpansionController({ expand });

		const first = controller.run(request);
		expect(await controller.run(request)).toEqual({ kind: 'cancelled' });
		expect(expand).toHaveBeenCalledTimes(1);
		resolve(response);
		await first;
	});

	it('aborts and ignores a late response after cancellation', async () => {
		let resolve!: (value: ExpandPreambleResponse) => void;
		let signal!: AbortSignal;
		const expand = vi.fn(
			(_request: ExpandPreambleRequest, options?: { signal?: AbortSignal | null }) =>
				new Promise<ExpandPreambleResponse>((done) => {
					resolve = done;
					signal = options?.signal as AbortSignal;
				}),
		);
		const controller = new SnippetExpansionController({ expand });

		const running = controller.run(request);
		controller.cancel();
		expect(signal.aborted).toBe(true);
		expect(controller.pending).toBe(false);
		resolve(response);

		expect(await running).toEqual({ kind: 'cancelled' });
	});

	it('clears pending state and propagates expansion errors', async () => {
		const controller = new SnippetExpansionController({
			expand: vi.fn().mockRejectedValue(new Error('unavailable')),
		});

		const error = await controller.run(request).catch((err: unknown) => err);
		expect((error as Error).message).toBe('unavailable');
		expect(controller.pending).toBe(false);
		expect(controller.pendingId).toBeNull();
	});
});
