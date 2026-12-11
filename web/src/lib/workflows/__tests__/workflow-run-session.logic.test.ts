import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowRun,
	WorkflowRunDetail,
	WorkflowRunResponse,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import {
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunViewSnapshot,
} from '../runs/workflow-run-session.svelte.js';
import { pendingDecision, reviewLoopTrace } from './workflow-fixtures.js';

function run(overrides: Partial<WorkflowRun> = {}): WorkflowRun {
	return {
		runId: 'run-synthetic',
		name: 'Synthetic run',
		status: 'awaiting-decision',
		archived: false,
		bundleDigest: 'sha256:synthetic-review',
		journalVersion: 3,
		isDraftTest: false,
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
		...overrides,
	};
}

function detail(overrides: Partial<WorkflowRunDetail> = {}): WorkflowRunDetail {
	return {
		run: run(),
		inputs: { topic: 'Synthetic' },
		budget: { launchesUsed: 1, maxLaunches: 5 },
		trace: reviewLoopTrace().slice(0, 2),
		pending: [pendingDecision('op-review-1', 1)],
		...overrides,
	};
}

function harness(api: Partial<WorkflowRunApi> = {}) {
	const views = new Map<string, WorkflowRunViewSnapshot>();
	const fullApi: WorkflowRunApi = {
		getRun: vi.fn(async () => detail()),
		getBundle: vi.fn(async () => ({
			bundleDigest: 'sha256:synthetic-review',
			bundle: { entry: 'workflow.lua', files: { 'workflow.lua': 'return workflow {}' } },
		})),
		decide: vi.fn(async (): Promise<WorkflowRunResponse> => ({ run: run({ journalVersion: 4, status: 'running' }) })),
		stop: vi.fn(async () => ({ run: run({ status: 'stopped', journalVersion: 4 }) })),
		retry: vi.fn(async () => ({ run: run() })),
		abandon: vi.fn(async () => ({ run: run({ status: 'abandoned' }) })),
		archive: vi.fn(async () => ({ run: run({ archived: true }) })),
		previewBudget: vi.fn(),
		extendBudget: vi.fn(),
		...api,
	};
	const session = new WorkflowRunSession(
		'run-synthetic',
		fullApi,
		{
			read: (runId) => views.get(runId) ?? null,
			write: (runId, snapshot) => views.set(runId, snapshot),
			remove: (runId) => views.delete(runId),
			removeAll: () => views.clear(),
		},
		{
			loadEditorRuntime: () => new Promise(() => undefined),
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 12,
			}),
		},
	);
	return { session, api: fullApi, views };
}

const sessions: WorkflowRunSession[] = [];
afterEach(() => {
	for (const session of sessions.splice(0)) session.dispose();
});

describe('workflow run session', () => {
	it('loads detail, pinned source and live capabilities', async () => {
		const { session } = harness();
		sessions.push(session);
		await session.refresh();
		expect(session.model.origin).toBe('live');
		expect(session.model.byId.get('op-review-1')?.capabilities).toMatchObject({ canDecide: true });
		await vi.waitFor(() => expect(session.bundle).not.toBeNull());
		expect(session.selectedFile).toBe('workflow.lua');
		expect(session.sourceView?.buffer.readOnly).toBe(true);
	});

	it('reuses the request id after an uncertain decision reply and drops it after a definite failure', async () => {
		const decide = vi
			.fn<WorkflowRunApi['decide']>()
			.mockRejectedValueOnce(new TypeError('network'))
			.mockRejectedValueOnce(new ApiError(409, 'Already decided', 'WORKFLOW_DECISION_CONFLICT'))
			.mockResolvedValue({ run: run({ journalVersion: 4 }) });
		const { session } = harness({ decide });
		sessions.push(session);
		await session.refresh();
		expect(await session.decide('op-review-1', 'approved', {})).toBe(false);
		expect(session.actionError).toMatchObject({ outcomeUnknown: true });
		expect(await session.decide('op-review-1', 'approved', {})).toBe(false);
		expect(session.actionError).toMatchObject({ outcomeUnknown: false });
		expect(await session.decide('op-review-1', 'approved', {})).toBe(true);
		const ids = decide.mock.calls.map(([request]) => request.requestId);
		expect(ids[0]).toBe(ids[1]);
		expect(ids[2]).not.toBe(ids[1]);
	});

	it('ignores an older journal version from a late refresh', async () => {
		const getRun = vi
			.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(detail({ run: run({ journalVersion: 5 }) }))
			.mockResolvedValueOnce(detail({ run: run({ journalVersion: 4, status: 'running' }) }));
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		await session.refresh();
		expect(session.run?.journalVersion).toBe(5);
		expect(session.run?.status).toBe('awaiting-decision');
	});

	it('binds abandon to the current journal version and attempt', async () => {
		const { session, api } = harness();
		sessions.push(session);
		await session.refresh();
		await session.abandon('op-review-1', 2);
		expect(api.abandon).toHaveBeenCalledWith(
			expect.objectContaining({ operationId: 'op-review-1', attempt: 2, journalVersion: 3, confirm: true }),
		);
	});

	it('persists selection and pane per run', async () => {
		const { session, views } = harness();
		sessions.push(session);
		session.traceView.select('op-write');
		session.setPane('source');
		expect(views.get('run-synthetic')).toMatchObject({
			pane: 'source',
			trace: { selectedId: 'op-write' },
		});
	});
});
