import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowStartRequest,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { WorkflowLaunchState } from '../launch/workflow-launch.svelte.js';
import { WorkflowIntentReceipt } from '../launch/workflow-intent-receipt.svelte.js';

function preview(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview-a',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'synthetic-1',
		actions: [],
		forkPairs: [],
		requiresBypassConfirmation: false,
		budget: { maxLaunches: 3 },
		diagnostics: [],
		...overrides,
	};
}

function run(runId: string): WorkflowRun {
	return {
		runId,
		name: 'Synthetic choice',
		status: 'awaiting-decision',
		archived: false,
		bundleDigest: 'sha256:bundle',
		journalVersion: 1,
		isDraftTest: true,
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
	};
}

function committingServer(failures: unknown[]) {
	const runs = new Map<string, WorkflowRun>();
	const requests: WorkflowStartRequest[] = [];
	const start = vi.fn(async (request: WorkflowStartRequest) => {
		requests.push(request);
		if (!runs.has(request.requestId)) runs.set(request.requestId, run(`run-${runs.size + 1}`));
		const failure = failures.shift();
		if (failure) throw failure;
		return { run: runs.get(request.requestId)! };
	});
	return { runs, requests, start };
}

function launch(
	server: ReturnType<typeof committingServer>,
	receipt: WorkflowIntentReceipt,
	response: () => WorkflowPreviewResponse = () => preview(),
) {
	return new WorkflowLaunchState(
		{ executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
		{
			preview: async () => response(),
			start: server.start,
			source: () => ({ draft: { bundle: { entry: 'main.lua', files: { 'main.lua': 'return 1' } } } }),
			inputs: () => ({}),
			receipt,
		},
	);
}

describe('workflow launch receipts', () => {
	it('returns the committed run when a coded 503 lost the start reply and the identical intent is retried', async () => {
		const server = committingServer([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const receipt = new WorkflowIntentReceipt(null);
		const state = launch(server, receipt);
		await state.runPreview();
		expect(await state.start()).toBeNull();
		expect(state.outcomeUnknown).toBe(true);
		const started = await state.start();
		expect(started?.runId).toBe('run-1');
		expect(server.runs.size).toBe(1);
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(state.outcomeUnknown).toBe(false);
		expect(receipt.current).toBeNull();
	});

	it.each([
		['transport loss', new TypeError('Failed to fetch')],
		['uncoded gateway error', new ApiError(502, 'Bad gateway')],
		['timeout', new DOMException('The operation timed out.', 'TimeoutError')],
		['unreadable acknowledgement', new SyntaxError('Unexpected end of JSON input')],
	])('keeps the request id after %s', async (_name, failure) => {
		const server = committingServer([failure]);
		const state = launch(server, new WorkflowIntentReceipt(null));
		await state.runPreview();
		await state.start();
		expect(state.outcomeUnknown).toBe(true);
		await state.start();
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(server.runs.size).toBe(1);
	});

	it('mints a new request after a definite rejection or edited consent', async () => {
		const server = committingServer([new ApiError(409, 'Preview is stale', 'WORKFLOW_PREVIEW_STALE')]);
		let current = preview({ requiresBypassConfirmation: true });
		const state = launch(server, new WorkflowIntentReceipt(null), () => current);
		await state.runPreview();
		state.confirmBypass = true;
		await state.start();
		expect(state.outcomeUnknown).toBe(false);
		await state.start();
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
		current = preview({ previewDigest: 'sha256:preview-b', requiresBypassConfirmation: true });
		await state.runPreview();
		state.confirmBypass = true;
		await state.start();
		expect(server.requests[2].requestId).not.toBe(server.requests[1].requestId);
	});

	it('keeps the uncertain receipt when the launch dialog is closed and reopened', async () => {
		const server = committingServer([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const receipt = new WorkflowIntentReceipt(null);
		const first = launch(server, receipt);
		await first.runPreview();
		await first.start();
		const reopened = launch(server, receipt);
		expect(reopened.outcomeUnknown).toBe(true);
		await reopened.runPreview();
		expect((await reopened.start())?.runId).toBe('run-1');
		expect(server.runs.size).toBe(1);
	});
});
