import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowRunResponse,
	WorkflowStartRequest,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import {
	WorkflowLaunchState,
	parseStartIntent,
	type WorkflowStartReceipt,
} from '../launch/workflow-launch.svelte.js';
import { WorkflowIntentReceipt } from '../launch/workflow-intent-receipt.svelte.js';
import { MemoryIntentReceiptStorage } from './workflow-receipt-storage.js';

const SCOPE = '["owner-a","published","definition-synthetic",1]';
const CHANGED_PREVIEW = 'The launch settings changed since they were previewed. Review the new preview.';

function previewChanged(): ApiError {
	return new ApiError(409, CHANGED_PREVIEW, 'WORKFLOW_PREVIEW_CHANGED');
}

function startReceipt(storage = new MemoryIntentReceiptStorage()): WorkflowStartReceipt {
	return new WorkflowIntentReceipt(storage, SCOPE, parseStartIntent);
}

function preview(overrides: Partial<WorkflowPreviewResponse> = {}): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview-a',
		bundleDigest: 'sha256:bundle',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/4 monty-1.7.0',
		actions: [],
		controllerActions: { scope: 'workspace', capabilities: [] },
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
		origin: { kind: 'manual' },
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
	};
}

function committingServer(failures: unknown[], currentDigest?: () => string) {
	const runs = new Map<string, WorkflowRun>();
	const requests: WorkflowStartRequest[] = [];
	const start = vi.fn(async (request: WorkflowStartRequest) => {
		requests.push(request);
		if (currentDigest && request.previewDigest !== currentDigest()) throw previewChanged();
		if (!runs.has(request.requestId)) runs.set(request.requestId, run(`run-${runs.size + 1}`));
		const failure = failures.shift();
		if (failure) throw failure;
		return { run: runs.get(request.requestId)! };
	});
	return { runs, requests, start };
}

function launch(
	server: ReturnType<typeof committingServer>,
	receipt: WorkflowStartReceipt,
	response: () => WorkflowPreviewResponse = () => preview(),
	projectPath = '/synthetic',
) {
	return new WorkflowLaunchState(
		{ executorId: 'local', projectPath, agentId: 'shell' },
		{
			targetAvailable: () => true,
			preview: async () => response(),
			start: server.start,
			source: () => ({ published: { definitionId: 'example', revision: 1 } }),
			inputs: () => ({}),
			receipt,
		},
	);
}

describe('workflow launch receipts', () => {
	it('preserves a run-only route on retry and blocks a changed route even for an identical digest', async () => {
		const storage = new MemoryIntentReceiptStorage();
		const server = committingServer([new TypeError('offline')]);
		const first = launch(server, startReceipt(storage));
		expect(first.target).not.toHaveProperty('modelSpec');
		const modelSpec = {
			kind: 'model', executorId: 'worker', agentId: 'reviewer', model: 'example',
			apiProviderId: 'source', modelEndpointId: 'endpoint', thinkingMode: 'high',
		} as const;
		first.modelSpec = modelSpec;
		await first.runPreview();
		await first.start();
		expect(server.requests[0].target.modelSpec).toEqual(modelSpec);
		const second = launch(server, startReceipt(storage));
		expect(second.target.modelSpec).toEqual(modelSpec);
		await second.runPreview();
		expect(second.recovery).toBe('retry');
		const changed = { ...modelSpec, modelEndpointId: 'other' };
		second.modelSpec = changed;
		expect(second.previewCurrent).toBe(false);
		await second.runPreview();
		expect(second.recovery).toBe('blocked');
		expect(await second.start()).toBeNull();
		second.switchExecutor('worker', ['shell']);
		second.switchExecutor('local', ['shell']);
		expect(second.target.modelSpec).toEqual(changed);
		second.modelSpec = modelSpec;
		await second.runPreview();
		await second.start();
		expect(server.requests[1]).toEqual(server.requests[0]);
	});

	it('rejects stored targets with obsolete or incomplete model routes', () => {
		const target = { executorId: 'local', projectPath: '/project', agentId: 'reviewer' };
		const intent = { target, previewDigest: 'digest', confirmBypass: false };
		expect(parseStartIntent(intent)).toMatchObject(intent);
		for (const route of [
			{ modelSelection: { model: 'example' } },
			{ modelSelection: { model: '' } },
			{ modelSpec: { model: 'example' } },
		]) {
			expect(parseStartIntent({ ...intent, target: { ...target, ...route } })).toBeNull();
		}
	});

	it('does not dispatch a simulation-only preview, then starts the exact approved live digest with bypass consent', async () => {
		const server = committingServer([]);
		const receipt = startReceipt();
		let response = preview({ semanticsVersion: 'garcon-workflows/4 monty-1.7.0', previewDigest: '' });
		const current = launch(server, receipt, () => response);
		await current.runPreview();
		expect(current.canStart).toBe(false);
		expect(await current.start()).toBeNull();
		expect(receipt.pending).toBeNull();
		expect(server.start).not.toHaveBeenCalled();
		response = preview({ ...response, previewDigest: 'sha256:approved-live', requiresBypassConfirmation: true });
		await current.runPreview();
		expect(current.preview?.request.budget).toEqual({});
		expect(await current.start()).not.toBeNull();
		expect(server.requests[0]).toMatchObject({ previewDigest: 'sha256:approved-live', confirmBypass: true });
	});
	it('returns the committed run when a coded 503 lost the start reply and the identical intent is retried', async () => {
		const server = committingServer([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const receipt = startReceipt();
		const state = launch(server, receipt);
		await state.runPreview();
		expect(await state.start()).toBeNull();
		expect(state.outcomeUnknown).toBe(true);
		const started = await state.start();
		expect(started?.runId).toBe('run-1');
		expect(server.runs.size).toBe(1);
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(state.outcomeUnknown).toBe(false);
		expect(receipt.pending).toBeNull();
	});

	it.each([
		['transport loss', new TypeError('Failed to fetch')],
		['uncoded gateway error', new ApiError(502, 'Bad gateway')],
		['timeout', new DOMException('The operation timed out.', 'TimeoutError')],
		['unreadable acknowledgement', new SyntaxError('Unexpected end of JSON input')],
	])('keeps the request id after %s', async (_name, failure) => {
		const server = committingServer([failure]);
		const state = launch(server, startReceipt());
		await state.runPreview();
		await state.start();
		expect(state.outcomeUnknown).toBe(true);
		await state.start();
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
		expect(server.runs.size).toBe(1);
	});

	it('mints a new request after a definite rejection and after a success', async () => {
		let current = 'sha256:preview-a';
		const server = committingServer([], () => current);
		const state = launch(server, startReceipt(), () =>
			preview({ previewDigest: current, requiresBypassConfirmation: true }),
		);
		await state.runPreview();
		current = 'sha256:preview-b';
		await state.start();
		expect(state.outcomeUnknown).toBe(false);
		await state.start();
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
		await state.start();
		expect(server.requests[2].requestId).not.toBe(server.requests[1].requestId);
	});

	it('replaces a refused preview once and sends the new digest only after another click', async () => {
		let current = 'sha256:preview-a';
		const server = committingServer([], () => current);
		const previews = vi.fn(() =>
			preview({ previewDigest: current, requiresBypassConfirmation: current !== 'sha256:preview-a' }),
		);
		const receipt = startReceipt();
		const state = launch(server, receipt, previews);
		await state.runPreview();
		current = 'sha256:preview-b';
		await state.start();
		expect(server.requests.map((request) => request.previewDigest)).toEqual(['sha256:preview-a']);
		expect(server.runs.size).toBe(0);
		expect(previews).toHaveBeenCalledTimes(2);
		expect(state.preview?.response.previewDigest).toBe('sha256:preview-b');
		expect(state.error).toBe(CHANGED_PREVIEW);
		expect(state.outcomeUnknown).toBe(false);
		expect(receipt.pending).toBeNull();
		expect(state.canStart).toBe(true);
		await state.start();
		expect(server.requests[1]).toMatchObject({
			previewDigest: 'sha256:preview-b',
			confirmBypass: true,
		});
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
		expect(state.error).toBeNull();
		expect(previews).toHaveBeenCalledTimes(2);
		expect(server.runs.size).toBe(1);
	});

	it.each([
		['a lost reply', new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')],
		['an idempotency conflict', new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT')],
		[
			'another definite rejection',
			new ApiError(409, 'Explicit confirmation is needed.', 'WORKFLOW_CONSENT_REQUIRED'),
		],
	])('keeps the preview and requests no new one after %s', async (_name, failure) => {
		const server = committingServer([failure]);
		const previews = vi.fn(() => preview());
		const state = launch(server, startReceipt(), previews);
		await state.runPreview();
		await state.start();
		expect(state.preview?.response.previewDigest).toBe('sha256:preview-a');
		expect(previews).toHaveBeenCalledTimes(1);
		expect(state.canStart).toBe(true);
	});

	it('replaces a refused preview with one for the intent that is current', async () => {
		const reply = Promise.withResolvers<WorkflowRunResponse>();
		const server = committingServer([]);
		server.start.mockImplementationOnce(() => reply.promise);
		const previews = vi.fn(() => preview());
		const state = launch(server, startReceipt(), previews);
		await state.runPreview();
		const pending = state.start();
		state.projectPath = '/moved';
		reply.reject(previewChanged());
		await pending;
		expect(previews).toHaveBeenCalledTimes(2);
		expect(state.preview?.request.target.projectPath).toBe('/moved');
		expect(state.canStart).toBe(true);
		expect((await state.start())?.runId).toBe('run-1');
		expect(server.requests[0].target.projectPath).toBe('/moved');
		expect(previews).toHaveBeenCalledTimes(2);
	});

	it('keeps the uncertain receipt when the launch dialog is closed and reopened', async () => {
		const server = committingServer([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		const receipt = startReceipt();
		const first = launch(server, receipt);
		await first.runPreview();
		await first.start();
		const reopened = launch(server, receipt);
		expect(reopened.outcomeUnknown).toBe(true);
		await reopened.runPreview();
		expect((await reopened.start())?.runId).toBe('run-1');
		expect(server.runs.size).toBe(1);
	});

	it('replays the exact original request after a reload with another folder spelling', async () => {
		const storage = new MemoryIntentReceiptStorage();
		const server = committingServer([new TypeError('Failed to fetch')]);
		const first = launch(server, startReceipt(storage), () => preview(), '/synthetic/project/');
		first.maxLaunches = 3;
		await first.runPreview();
		await first.start();
		const reloaded = launch(server, startReceipt(storage), () => preview(), '/elsewhere');
		expect(reloaded.target).toEqual({ executorId: 'local', projectPath: '/synthetic/project/', agentId: 'shell' });
		expect(reloaded.maxLaunches).toBe(3);
		expect(reloaded.recovery).toBe('blocked');
		reloaded.projectPath = '/synthetic/project';
		await reloaded.runPreview();
		expect(reloaded.recovery).toBe('retry');
		expect((await reloaded.start())?.runId).toBe('run-1');
		expect(server.requests).toHaveLength(2);
		expect(server.requests[1]).toEqual(server.requests[0]);
		expect(storage.entries.size).toBe(0);
	});

	it('blocks a different preview while an earlier start is unresolved until it is discarded', async () => {
		const server = committingServer([new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE')]);
		let current = preview();
		const state = launch(server, startReceipt(), () => current);
		await state.runPreview();
		await state.start();
		current = preview({ previewDigest: 'sha256:preview-b' });
		await state.runPreview();
		expect(state.recovery).toBe('blocked');
		expect(state.canStart).toBe(false);
		expect(await state.start()).toBeNull();
		expect(server.start).toHaveBeenCalledTimes(1);
		state.discardUnknownStart();
		expect(state.recovery).toBe('none');
		expect((await state.start())?.runId).toBe('run-2');
		expect(server.requests[1].requestId).not.toBe(server.requests[0].requestId);
	});

	it('retries the same bypass preview without a separate checkbox', async () => {
		const server = committingServer([new TypeError('Failed to fetch')]);
		const state = launch(server, startReceipt(), () => preview({ requiresBypassConfirmation: true }));
		await state.runPreview();
		await state.start();
		await state.runPreview();
		expect(state.recovery).toBe('retry');
		await state.start();
		expect(server.requests[1]).toEqual(server.requests[0]);
	});

	it('keeps the original after an idempotency conflict', async () => {
		const server = committingServer([new ApiError(409, 'Request was reused', 'IDEMPOTENCY_CONFLICT')]);
		const state = launch(server, startReceipt());
		await state.runPreview();
		await state.start();
		expect(state.outcomeUnknown).toBe(true);
		expect(state.recovery).toBe('retry');
		await state.start();
		expect(server.requests[1].requestId).toBe(server.requests[0].requestId);
	});

	it('sends nothing when the start receipt cannot be recorded', async () => {
		const storage = new MemoryIntentReceiptStorage();
		storage.refuseWrites = true;
		const server = committingServer([]);
		const state = launch(server, startReceipt(storage));
		await state.runPreview();
		expect(await state.start()).toBeNull();
		expect(state.refusal).toBe('unrecorded');
		expect(server.start).not.toHaveBeenCalled();
	});

	it('restores a start that was still in flight when the page went away as unknown', async () => {
		const storage = new MemoryIntentReceiptStorage();
		const server = committingServer([]);
		const hanging = launch(
			{ ...server, start: vi.fn(() => new Promise<never>(() => undefined)) },
			startReceipt(storage),
		);
		await hanging.runPreview();
		void hanging.start();
		const reloaded = launch(server, startReceipt(storage));
		expect(reloaded.outcomeUnknown).toBe(true);
		await reloaded.runPreview();
		expect(reloaded.recovery).toBe('retry');
	});

	it('lets two views retry the same original concurrently without a second run', async () => {
		const storage = new MemoryIntentReceiptStorage();
		const server = committingServer([new TypeError('Failed to fetch')]);
		const original = launch(server, startReceipt(storage));
		await original.runPreview();
		await original.start();
		const first = launch(server, startReceipt(storage));
		const second = launch(server, startReceipt(storage));
		await first.runPreview();
		await second.runPreview();
		expect([first.recovery, second.recovery]).toEqual(['retry', 'retry']);
		const replies: PromiseWithResolvers<void>[] = [];
		const deferredStart = server.start.getMockImplementation()!;
		server.start.mockImplementation(async (request) => {
			const reply = Promise.withResolvers<void>();
			replies.push(reply);
			await reply.promise;
			return deferredStart(request);
		});
		const firstRetry = first.start();
		const secondRetry = second.start();
		replies[0].resolve();
		replies[1].resolve();
		expect((await firstRetry)?.runId).toBe('run-1');
		expect((await secondRetry)?.runId).toBe('run-1');
		expect(new Set(server.requests.map((request) => request.requestId)).size).toBe(1);
		expect(server.runs.size).toBe(1);
		expect(storage.entries.size).toBe(0);
	});

	it('does not turn a stale retry into a new start after another view resolved the original', async () => {
		const storage = new MemoryIntentReceiptStorage();
		const server = committingServer([new TypeError('Failed to fetch')]);
		const original = launch(server, startReceipt(storage));
		await original.runPreview();
		await original.start();
		const first = launch(server, startReceipt(storage));
		const second = launch(server, startReceipt(storage));
		await first.runPreview();
		await second.runPreview();
		expect((await first.start())?.runId).toBe('run-1');
		expect(second.recovery).toBe('retry');
		const sent = server.requests.length;
		expect(await second.start()).toBeNull();
		expect(second.refusal).toBe('stale');
		expect(server.requests).toHaveLength(sent);
		expect(second.recovery).toBe('none');
		expect((await second.start())?.runId).toBe('run-2');
		expect(server.runs.size).toBe(2);
	});
});
