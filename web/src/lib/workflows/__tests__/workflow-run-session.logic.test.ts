import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowRun,
	WorkflowRunDetail,
	WorkflowRunAdditions,
	WorkflowRunResponse,
	WorkflowTraceOperation,
} from '$shared/workflow-types';
import { stableJsonStringify } from '$shared/json';
import { ApiError } from '$lib/api/client.js';
import { decodeRunDetail } from '$lib/api/workflow-decoders.js';
import {
	WORKFLOW_RUN_UNRESOLVED_LIMIT,
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunViewSnapshot,
} from '../runs/workflow-run-session.svelte.js';
import {
	memoryRunReceiptStorage,
	WORKFLOW_RUN_RECEIPT_LIMIT,
	WorkflowRunReceipts,
	workflowIntentDigest,
} from '../runs/workflow-run-receipts.js';
import { outstanding, pendingDecision, reviewLoopTrace } from './workflow-fixtures.js';

function run(overrides: Partial<WorkflowRun> = {}): WorkflowRun {
	return {
		runId: 'run-synthetic',
		name: 'Synthetic run',
		status: 'awaiting-decision',
		archived: false,
		bundleDigest: 'sha256:synthetic-review',
		journalVersion: 3,
		isDraftTest: false,
		origin: { kind: 'manual' },
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
		...overrides,
	};
}

function detail(overrides: Partial<WorkflowRunDetail> = {}): WorkflowRunDetail {
	return {
		run: run(),
		inputs: { topic: 'Synthetic' },
		launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
		launchBudget: { maxLaunches: 5 },
		budget: { launchesUsed: 1, maxLaunches: 5 },
		trace: reviewLoopTrace().slice(0, 2),
		pending: [pendingDecision('op-review-1', 1)],
		outstanding: outstanding(),
		...overrides,
	};
}

function pagedServer(version: number, pages: WorkflowTraceOperation[][]) {
	const state = {
		version,
		pages,
		pending: [pendingDecision('op-review-1', 1)],
		additions: [] as (WorkflowRunAdditions | undefined)[],
		pendingTruncated: [] as boolean[],
		run: {} as Partial<WorkflowRun>,
		outstanding: outstanding(),
	};
	const getRun = vi.fn<WorkflowRunApi['getRun']>(async (_runId, cursor) => {
		const index = cursor === undefined ? 0 : Number(cursor.replace('page-', ''));
		const additions = state.additions[index];
		return detail({
			run: run({ ...state.run, journalVersion: state.version }),
			outstanding: state.outstanding,
			trace: structuredClone(state.pages[index]),
			pending: structuredClone(state.pending),
			nextCursor: index + 1 < state.pages.length ? `page-${index + 1}` : undefined,
			...(additions ? { additions: structuredClone(additions) } : {}),
			...(state.pendingTruncated[index] ? { pendingTruncated: true as const } : {}),
		});
	});
	return { state, getRun };
}

function pagedOperation(index: number, extra: Partial<WorkflowTraceOperation> = {}): WorkflowTraceOperation {
	return {
		...reviewLoopTrace()[0],
		id: `op-p${index}`,
		occurrence: index,
		causes: [{ kind: 'entry' }],
		...extra,
	};
}

function twelvePages(): WorkflowTraceOperation[][] {
	const pages = Array.from({ length: 12 }, (_, index) => [pagedOperation(index + 1)]);
	pages[10] = [pagedOperation(11, {
		status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }],
	})];
	return pages;
}

function live(operation: WorkflowTraceOperation): WorkflowTraceOperation {
	return { ...operation, status: 'running', attempts: [{ number: 1, status: 'running' }] };
}

function idempotentRunServer() {
	const recorded = new Map<string, { intent: string; response: WorkflowRunResponse }>();
	const state = { operations: [] as string[], loseReplies: 0 };
	const addOperation = vi.fn<WorkflowRunApi['addOperation']>(async (request) => {
		const intent = JSON.stringify([request.runId, request.causeOperationId, request.actionId, request.data]);
		const previous = recorded.get(request.requestId);
		if (previous && previous.intent !== intent) {
			throw new ApiError(409, 'This operation ID was already used for a different request.', 'IDEMPOTENCY_CONFLICT');
		}
		let response = previous?.response;
		if (!response) {
			state.operations.push(`${request.requestId}:${request.actionId}`);
			response = { run: run({ journalVersion: 3 + state.operations.length, status: 'running' }) };
			recorded.set(request.requestId, { intent, response });
		}
		if (state.loseReplies > 0) {
			state.loseReplies -= 1;
			throw new TypeError('network');
		}
		return response;
	});
	return { state, addOperation, requestIds: () => addOperation.mock.calls.map(([request]) => request.requestId) };
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((done, fail) => {
		resolve = done;
		reject = fail;
	});
	return { promise, resolve, reject };
}

function harness(
	api: Partial<WorkflowRunApi> = {},
	onRunCommitted?: (run: WorkflowRun) => void,
	receipts?: WorkflowRunReceipts,
) {
	const views = new Map<string, WorkflowRunViewSnapshot>();
	const fullApi: WorkflowRunApi = {
		getRun: vi.fn(async () => detail()),
		getBundle: vi.fn(async () => ({
			bundleDigest: 'sha256:synthetic-review',
			bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'workflow.py', files: { 'workflow.py': 'workflow(name="Test", run=run)' } },
		})),
		decide: vi.fn(async (): Promise<WorkflowRunResponse> => ({ run: run({ journalVersion: 4, status: 'running' }) })),
		addItem: vi.fn(async () => ({ run: run({ journalVersion: 4, status: 'running' }) })),
		addOperation: vi.fn(async () => ({ run: run({ journalVersion: 4, status: 'running' }) })),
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
		{ onRunCommitted, receipts },
	);
	return { session, api: fullApi, views };
}

const sessions: WorkflowRunSession[] = [];
afterEach(() => {
	for (const session of sessions.splice(0)) session.dispose();
});

describe('workflow run session', () => {
	it('opens the first pending decision once and respects subsequent selection and deselection', async () => {
		let version = 3;
		const { session } = harness({ getRun: async () => detail({ run: run({ journalVersion: version++ }) }) });
		sessions.push(session);
		await session.refresh();
		expect(session.traceView.selectedId).toBe('op-review-1');
		session.traceView.select('op-write');
		await session.refresh();
		expect(session.traceView.selectedId).toBe('op-write');
		session.traceView.select(null);
		await session.refresh();
		expect(session.traceView.selectedId).toBeNull();
	});

	it('does not select a decision that arrives after the initial load', async () => {
		const getRun = vi.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(detail({ pending: [], run: run({ status: 'running' }) }))
			.mockResolvedValueOnce(detail({ run: run({ journalVersion: 4 }) }));
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		await session.refresh();
		expect(session.traceView.selectedId).toBeNull();
	});

	it('loads detail, pinned source and live capabilities', async () => {
		const { session } = harness();
		sessions.push(session);
		await session.refresh();
		expect(session.model.origin).toBe('live');
		expect(session.model.byId.get('op-review-1')?.capabilities).toMatchObject({ canDecide: true });
		await vi.waitFor(() => expect(session.bundle).not.toBeNull());
		expect(session.selectedFile).toBe('workflow.py');
		expect(session.sourceView?.buffer.readOnly).toBe(true);
	});

	it('binds bypass approval to the displayed destination and rejects stale settings', async () => {
		const pendingBypass = { executorId: 'remote', projectPath: '/checkout', providerRevision: 3 };
		const pending = { ...pendingDecision('op-review-1', 1), choices: [], pendingBypass };
		const decide = vi.fn<WorkflowRunApi['decide']>().mockResolvedValue({ run: run({ journalVersion: 4 }) });
		const { session } = harness({ decide, getRun: async () => detail({ pending: [pending] }) });
		sessions.push(session);
		await session.refresh();
		expect(await session.decide(pending.operationId, '', {})).toBe(false);
		expect(await session.approveBypass(pending.operationId, { ...pendingBypass, providerRevision: 2 })).toBe(false);
		expect(decide).not.toHaveBeenCalled();
		expect(await session.approveBypass(pending.operationId, pendingBypass)).toBe(true);
		expect(decide.mock.calls[0][0]).toMatchObject({ approveBypass: true, bypassSettings: pendingBypass, fields: {}, choice: '' });
	});

	it('keeps the same exact decision identity after uncertain and definite rejections', async () => {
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
		expect(ids[2]).toBe(ids[1]);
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
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(detail({
			trace: [{
				...reviewLoopTrace()[1],
				status: 'unknown',
				attempts: [{ number: 2, status: 'unknown', outstandingUnknown: true, canAbandon: true }],
			}],
			outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
		}));
		const { session, api } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		expect(await session.abandon('op-review-1', 1)).toBe(false);
		expect(await session.abandon('op-review-1', 2)).toBe(true);
		expect(api.abandon).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ operationId: 'op-review-1', attempt: 2, journalVersion: 3, confirm: true }),
		);
	});

	it('refreshes after a stale abandonment rejection without resending or reopening the resolved attempt', async () => {
		const candidate = pagedOperation(1, {
			status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }],
		});
		const before = detail({
			run: run({ status: 'failed' }),
			trace: [candidate, { ...candidate, id: 'op-still-outstanding' }],
			pending: [],
			outstanding: outstanding({ unknownAttempts: 2, canAbandon: true }),
		});
		const read = deferred<WorkflowRunDetail>();
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValueOnce(before).mockReturnValueOnce(read.promise);
		const abandon = vi.fn<WorkflowRunApi['abandon']>().mockRejectedValue(
			new ApiError(409, 'The attempt is no longer outstanding.', 'WORKFLOW_CONFLICT'),
		);
		const { session } = harness({ getRun, abandon });
		sessions.push(session);
		await session.refresh();
		expect(await session.abandon(candidate.id, 1)).toBe(false);
		expect(getRun).toHaveBeenCalledTimes(2);
		expect(session.actionsLocked).toBe(true);
		expect(await session.abandon(candidate.id, 1)).toBe(false);
		read.resolve({
			...before,
			trace: [
				{ ...candidate, attempts: [{ number: 1, status: 'unknown', outstandingUnknown: false }] },
				before.trace[1],
			],
			outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
		});
		await vi.waitFor(() => expect(session.actionsLocked).toBe(false));
		expect(session.canAbandonAttempt(candidate.id, 1)).toBe(false);
		expect(session.canAbandonAttempt('op-still-outstanding', 1)).toBe(true);
		expect(await session.abandon(candidate.id, 1)).toBe(false);
		expect(abandon).toHaveBeenCalledTimes(1);
		expect(session.actionError).toMatchObject({ action: 'abandon', outcomeUnknown: false });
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

	it('rereads every loaded page so later status changes and a new tail page stay reachable', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(3, [trace.slice(0, 2), [{ ...trace[2], status: 'running' }]]);
		const { session } = harness({ getRun: server.getRun });
		sessions.push(session);
		await session.refresh();
		expect(session.model.nodes.map((node) => node.id)).toEqual(['op-write', 'op-review-1']);
		expect(session.hasMoreTrace).toBe(true);
		await session.loadMoreTrace();
		expect(session.model.byId.get('op-fix-1')?.status).toBe('running');
		expect(session.hasMoreTrace).toBe(false);

		server.state.version = 4;
		server.state.pages = [trace.slice(0, 2), [trace[2]]];
		await session.refresh();
		expect(session.model.byId.get('op-fix-1')?.status).toBe('completed');

		server.state.version = 5;
		server.state.pages = [trace.slice(0, 2), [trace[2]], [trace[3]]];
		await session.refresh();
		expect(session.hasMoreTrace).toBe(true);
		await session.loadMoreTrace();
		expect(session.model.nodes.map((node) => node.id)).toEqual([
			'op-write',
			'op-review-1',
			'op-fix-1',
			'op-review-2',
		]);
		expect(session.hasMoreTrace).toBe(false);
	});

	it('rereads the chain instead of stitching a page from a newer journal version', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(5, [[trace[0], { ...trace[1], status: 'pending' }], [trace[2]]]);
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (runId, cursor, signal) => {
			if (cursor !== undefined && server.state.version === 5) {
				server.state.version = 6;
				server.state.pages = [[trace[0], { ...trace[1], status: 'completed' }], [trace[2]]];
			}
			return server.getRun(runId, cursor, signal);
		});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		expect(session.model.byId.get('op-review-1')?.status).toBe('pending');
		await session.loadMoreTrace();
		expect(session.run?.journalVersion).toBe(6);
		expect(session.model.byId.get('op-review-1')?.status).toBe('completed');
		expect(session.model.byId.has('op-fix-1')).toBe(true);
	});

	it('keeps the loaded trace and marks it stale while the journal keeps moving', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(5, [trace.slice(0, 2), [trace[2]]]);
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (runId, cursor, signal) => {
			const page = await server.getRun(runId, cursor, signal);
			if (cursor !== undefined) server.state.version += 1;
			return cursor === undefined ? page : { ...page, run: run({ journalVersion: server.state.version }) };
		});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		expect(session.model.nodes.map((node) => node.id)).toEqual(['op-write', 'op-review-1']);
		expect(session.traceStale).toBe(true);
		expect(session.hasMoreTrace).toBe(false);
		const reads = getRun.mock.calls.length;
		session.poll();
		await vi.waitFor(() => expect(getRun.mock.calls.length - reads).toBe(6));
		expect(getRun.mock.calls.slice(reads).map(([, cursor]) => cursor)).toEqual([
			undefined,
			'page-1',
			undefined,
			'page-1',
			undefined,
			'page-1',
		]);
	});

	it('preserves a coherent multi-page trace and selection when every reread disagrees, then recovers', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(3, [trace.slice(0, 2), [{ ...trace[2], status: 'running' }]]);
		let drifting = false;
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (runId, cursor, signal) => {
			if (drifting && cursor !== undefined) {
				server.state.version += 1;
				server.state.pages = [
					[trace[0], { ...trace[1], status: 'failed' }],
					[{ ...trace[2], status: 'failed' }],
				];
			}
			return server.getRun(runId, cursor, signal);
		});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		session.traceView.select('op-fix-1');
		const coherent = session.detail;

		drifting = true;
		const reads = getRun.mock.calls.length;
		await session.refresh();
		expect(getRun.mock.calls.length - reads).toBe(6);
		expect(session.detail).toBe(coherent);
		expect(session.model.byId.get('op-review-1')?.status).toBe('completed');
		expect(session.model.byId.get('op-fix-1')?.status).toBe('running');
		expect(session.traceView.selectedId).toBe('op-fix-1');
		expect(session.traceStale).toBe(true);
		expect(session.actionsLocked).toBe(true);

		drifting = false;
		session.poll();
		await vi.waitFor(() => expect(session.traceStale).toBe(false));
		expect(session.run?.journalVersion).toBe(server.state.version);
		expect(session.model.byId.get('op-review-1')?.status).toBe('failed');
		expect(session.model.byId.get('op-fix-1')?.status).toBe('failed');
		expect(session.actionsLocked).toBe(false);
	});

	it('polls a stopped receipt with no claims until delayed cancellation enables Archive', async () => {
		const identity = {
			kind: 'chat',
			chatId: '1700000000000001',
			turnId: 'submitted-turn',
			delivery: 'started',
		} as const;
		const submission: WorkflowTraceOperation = {
			...reviewLoopTrace()[0],
			kind: 'start-agent',
			receipt: { ...identity, receiptId: 'submission' },
			attempts: [{ number: 1, status: 'completed', chatId: identity.chatId }],
		};
		const stopped = detail({ run: run({ status: 'stopped' }), trace: [submission], pending: [] });
		const getRun = vi
			.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(stopped)
			.mockResolvedValue({
				...stopped,
				run: run({ status: 'stopped', journalVersion: 4 }),
				trace: [
					{
						...submission,
						turn: {
							...identity,
							status: 'interrupted',
							text: null,
							checkpoint: null,
							error: 'Stopped',
						},
					},
				],
				outstanding: outstanding({ canArchive: true }),
			});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		expect(session.canArchive).toBe(false);
		session.poll();
		await vi.waitFor(() => expect(session.canArchive).toBe(true));
		expect(session.detail?.trace[0].turn?.status).toBe('interrupted');
		session.poll();
		expect(getRun).toHaveBeenCalledTimes(2);
	});

	it('keeps polling a stopped run while a claim beyond the loaded pages can settle, then stops', async () => {
		const stopped = detail({
			run: run({ status: 'stopped' }),
			pending: [],
			nextCursor: 'page-1',
			outstanding: outstanding({ claimedAttempts: 1 }),
		});
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(stopped);
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		expect(session.model.nodes.every((node) => node.operation.attempts.every((attempt) => attempt.status !== 'running'))).toBe(true);
		expect(session.canArchive).toBe(false);
		session.poll();
		await vi.waitFor(() => expect(getRun).toHaveBeenCalledTimes(2));

		getRun.mockResolvedValue({
			...stopped,
			run: run({ status: 'stopped', journalVersion: 4 }),
			outstanding: outstanding({ canArchive: true }),
		});
		await vi.waitFor(() => expect(session.loading).toBe(false));
		session.poll();
		await vi.waitFor(() => expect(session.canArchive).toBe(true));
		const reads = getRun.mock.calls.length;
		session.poll();
		expect(getRun).toHaveBeenCalledTimes(reads);
	});

	it('keeps polling a stopped run with an unresolved unknown until a later terminal reconciles it', async () => {
		const trace = reviewLoopTrace().slice(0, 2);
		const unknown = structuredClone(trace);
		unknown[1] = { ...unknown[1], status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }] };
		const stopped = detail({
			run: run({ status: 'stopped' }),
			trace: unknown,
			pending: [],
			outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
		});
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(stopped);
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		expect(session.canArchive).toBe(false);
		expect(session.unresolvedUnknownAttempts).toBe(1);
		expect(session.model.byId.get('op-review-1')?.capabilities).toMatchObject({ abandonAttempt: 1 });
		session.poll();
		await vi.waitFor(() => expect(getRun).toHaveBeenCalledTimes(2));
		await vi.waitFor(() => expect(session.loading).toBe(false));

		const reconciled = structuredClone(trace);
		reconciled[1] = { ...reconciled[1], status: 'completed', attempts: [{ number: 1, status: 'completed' }] };
		getRun.mockResolvedValue({
			...stopped,
			run: run({ status: 'stopped', journalVersion: 4 }),
			trace: reconciled,
			outstanding: outstanding({ canArchive: true }),
		});
		session.poll();
		await vi.waitFor(() => expect(session.canArchive).toBe(true));
		expect(session.unresolvedUnknownAttempts).toBe(0);
		expect(session.model.byId.get('op-review-1')?.capabilities).toMatchObject({ abandonAttempt: null });
		const reads = getRun.mock.calls.length;
		session.poll();
		expect(getRun).toHaveBeenCalledTimes(reads);
	});

	it('never polls an archived run and polls an abandoned run only for live claims', async () => {
		const archived = detail({
			run: run({ status: 'stopped', archived: true }),
			pending: [],
			outstanding: outstanding({ claimedAttempts: 1, unknownAttempts: 1 }),
		});
		const archivedRun = harness({ getRun: vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(archived) });
		sessions.push(archivedRun.session);
		await archivedRun.session.refresh();
		archivedRun.session.poll();
		archivedRun.session.traceStale = true;
		archivedRun.session.poll();
		expect(archivedRun.api.getRun).toHaveBeenCalledTimes(1);

		const retained = detail({
			run: run({ status: 'abandoned' }),
			pending: [],
			outstanding: outstanding({ unknownAttempts: 1, canArchive: true }),
		});
		const abandoned = harness({ getRun: vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(retained) });
		sessions.push(abandoned.session);
		await abandoned.session.refresh();
		expect(abandoned.session.canArchive).toBe(true);
		expect(abandoned.session.unresolvedUnknownAttempts).toBe(0);
		abandoned.session.poll();
		expect(abandoned.api.getRun).toHaveBeenCalledTimes(1);

		const claimed = { ...retained, outstanding: outstanding({ claimedAttempts: 1, unknownAttempts: 1 }) };
		const settling = harness({ getRun: vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(claimed) });
		sessions.push(settling.session);
		await settling.session.refresh();
		settling.session.poll();
		await vi.waitFor(() => expect(settling.api.getRun).toHaveBeenCalledTimes(2));
	});

	it('keeps the published detail, and so the trace model, when a poll returns unchanged content', async () => {
		const { session, api } = harness();
		sessions.push(session);
		await session.refresh();
		const published = session.detail;
		await session.refresh();
		expect(api.getRun).toHaveBeenCalledTimes(2);
		expect(session.detail).toBe(published);
	});

	it('coalesces overlapping reloads, skips polls while loading and aborts on dispose', async () => {
		const replies: { signal: AbortSignal; reply: ReturnType<typeof deferred<WorkflowRunDetail>> }[] = [];
		const getRun = vi.fn<WorkflowRunApi['getRun']>((_runId, _cursor, signal) => {
			const reply = deferred<WorkflowRunDetail>();
			replies.push({ signal, reply });
			return reply.promise;
		});
		const { session } = harness({ getRun });
		void session.refresh();
		void session.refresh();
		expect(getRun).toHaveBeenCalledTimes(1);
		expect(replies[0].signal.aborted).toBe(false);
		session.poll();
		expect(getRun).toHaveBeenCalledTimes(1);
		replies[0].reply.resolve(detail());
		await vi.waitFor(() => expect(getRun).toHaveBeenCalledTimes(2));
		expect(replies[0].signal.aborted).toBe(false);
		session.dispose();
		expect(replies[1].signal.aborted).toBe(true);
	});

	it('keeps decision drafts per operation and prunes them once the decision settles', async () => {
		const pending = [pendingDecision('op-review-1', 1), pendingDecision('op-review-2', 2)];
		const getRun = vi
			.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(detail({ trace: reviewLoopTrace(), pending }))
			.mockResolvedValue(detail({ trace: reviewLoopTrace(), pending: [pending[0]], run: run({ journalVersion: 4 }) }));
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		session.saveDecisionDraft('op-review-1', { choice: 'changes_requested', fields: { feedback: 'A' } });
		session.saveDecisionDraft('op-review-2', { choice: 'changes_requested', fields: { feedback: 'B' } });
		expect(session.decisionDraft('op-review-1')?.fields).toEqual({ feedback: 'A' });
		expect(session.decisionDraft('op-review-2')?.fields).toEqual({ feedback: 'B' });
		await session.refresh();
		expect(session.decisionDraft('op-review-1')?.fields).toEqual({ feedback: 'A' });
		expect(session.decisionDraft('op-review-2')).toBeNull();
		expect(await session.decide('op-review-1', 'changes_requested', { feedback: 'A' })).toBe(true);
		expect(session.decisionDraft('op-review-1')).toBeNull();
	});

	it('takes abandon and archive eligibility from the whole-run outstanding counts', async () => {
		const trace = reviewLoopTrace().slice(0, 2);
		trace[0] = { ...trace[0], status: 'unknown', attempts: [{ number: 2, status: 'unknown', outstandingUnknown: true, canAbandon: true }] };
		const stopped = detail({
			run: run({ status: 'stopped' }),
			trace,
			pending: [],
			outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
		});
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(stopped);
		const abandon = vi.fn<WorkflowRunApi['abandon']>(async () => ({
			run: run({ status: 'abandoned', journalVersion: 4 }),
		}));
		const archive = vi.fn<WorkflowRunApi['archive']>(async () => ({
			run: run({ status: 'abandoned', archived: true, journalVersion: 4 }),
		}));
		const { session } = harness({ getRun, abandon, archive });
		sessions.push(session);
		await session.refresh();
		expect(session.model.byId.get('op-write')?.capabilities).toMatchObject({ abandonAttempt: 2 });
		expect(session.canArchive).toBe(false);

		getRun.mockReturnValue(new Promise(() => undefined));
		expect(await session.abandon('op-write', 2)).toBe(true);
		expect(session.model.byId.get('op-write')?.capabilities).toMatchObject({ abandonAttempt: null });

		const settled = detail({
			run: run({ status: 'abandoned', journalVersion: 4 }),
			trace,
			pending: [],
			outstanding: outstanding({ unknownAttempts: 1, canArchive: true }),
		});
		const reopened = harness({ getRun: vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(settled), archive });
		sessions.push(reopened.session);
		await reopened.session.refresh();
		expect(reopened.session.canArchive).toBe(true);
		reopened.api.getRun = vi.fn(() => new Promise<never>(() => undefined));
		expect(await reopened.session.archive()).toBe(true);
		expect(reopened.session.canArchive).toBe(false);
	});

	it('reports committed run lifecycle mutations to its owner', async () => {
		const onRunCommitted = vi.fn();
		const { session } = harness({}, onRunCommitted);
		sessions.push(session);
		await session.refresh();
		await session.stop();
		expect(onRunCommitted).toHaveBeenCalledWith(expect.objectContaining({ status: 'stopped', journalVersion: 4 }));
	});

	it('reveals the source reference column from its byte range once the pinned bundle is loaded', async () => {
		const { session } = harness({
			getBundle: vi.fn(async () => ({
				bundleDigest: 'sha256:synthetic-review',
				bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'workflow.py', files: { 'workflow.py': 'value_a = 1\nvalue_é = review()\n' } },
			})),
		});
		sessions.push(session);
		const ref = {
			bundleDigest: 'sha256:synthetic-review',
			relativeFile: 'workflow.py',
			line: 2,
			range: { start: 23, end: 29 },
		};
		expect(session.showSource(ref)).toBe(false);
		await session.refresh();
		await vi.waitFor(() => expect(session.bundle).not.toBeNull());
		expect(session.showSource(ref)).toBe(true);
		expect(session.pane).toBe('source');
		expect(session.sourceView?.buffer.requestedLine).toBe(2);
		expect(session.sourceView?.buffer.requestedColumn).toBe(11);
		expect(session.canShowSource(ref)).toBe(true);
		expect(session.canShowSource({ ...ref, bundleDigest: 'sha256:other' })).toBe(false);
		expect(session.canShowSource({ ...ref, relativeFile: 'missing.py' })).toBe(false);
	});

	it.each([
		['a transport failure', () => new TypeError('network')],
		['a coded 5xx', () => new ApiError(503, 'Workflow storage is unavailable.', 'WORKFLOW_STORAGE_UNAVAILABLE')],
		['an uncoded 5xx', () => new ApiError(502, 'Bad gateway')],
		['a coded 408', () => new ApiError(408, 'The request timed out.', 'REQUEST_TIMEOUT')],
		['a coded 425', () => new ApiError(425, 'Too early.', 'REQUEST_TOO_EARLY')],
	])('retries an added operation under the same receipt after %s on the acknowledgement', async (_label, ackFailure) => {
		const receipts = new Map<string, WorkflowRunResponse>();
		const operations: string[] = [];
		let failNextAck = true;
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(async (request) => {
			let response = receipts.get(request.requestId);
			if (!response) {
				operations.push(`${request.causeOperationId}->${request.actionId}`);
				response = { run: run({ journalVersion: 4, status: 'running' }) };
				receipts.set(request.requestId, response);
			}
			if (failNextAck) {
				failNextAck = false;
				throw ackFailure();
			}
			return response;
		});
		const stop = vi.fn<WorkflowRunApi['stop']>().mockRejectedValueOnce(ackFailure()).mockResolvedValue({
			run: run({ status: 'stopped', journalVersion: 5 }),
		});
		const { session } = harness({ addOperation, stop });
		sessions.push(session);
		await session.refresh();
		expect(await session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'add-operation', outcomeUnknown: true });
		expect(await session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(true);
		expect(operations).toEqual(['op-write->fix']);
		const [first, second] = addOperation.mock.calls.map(([request]) => request.requestId);
		expect(second).toBe(first);

		expect(await session.stop()).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'stop', outcomeUnknown: true });
		expect(await session.stop()).toBe(true);
		expect(stop.mock.calls[1][0].requestId).toBe(stop.mock.calls[0][0].requestId);
	});

	it('records the receipt before sending, keeps no raw operator data and refuses rather than evicting', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const recordedBeforeSend: string[][] = [];
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(async () => {
			recordedBeforeSend.push([...storage.keys()]);
			throw new TypeError('network');
		});
		const { session } = harness({ addOperation }, undefined, receipts);
		sessions.push(session);
		await session.refresh();
		expect(await session.addOperation('op-write', 'fix', { feedback: 'Private synthetic feedback' })).toBe(false);
		const [key] = storage.keys();
		expect(recordedBeforeSend).toEqual([[key]]);
		const stored = `${key} ${storage.read(key)}`;
		expect(stored).not.toContain('Private synthetic feedback');
		expect(stored).not.toContain('fix');
		expect(JSON.parse(storage.read(key) ?? '{}')).toEqual({
			owner: 'owner-a',
			requestId: addOperation.mock.calls[0][0].requestId,
		});

		for (let index = 1; index < WORKFLOW_RUN_RECEIPT_LIMIT; index += 1) {
			storage.write(`run-other/${workflowIntentDigest(String(index))}`, JSON.stringify({ owner: 'owner-a', requestId: `r-${index}` }));
		}
		const before = storage.keys().map((entry) => [entry, storage.read(entry)]);
		expect(await session.addOperation('op-write', 'check', {})).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'add-operation', refusal: 'receipts-full', outcomeUnknown: false });
		expect(addOperation).toHaveBeenCalledTimes(1);
		expect(storage.keys().map((entry) => [entry, storage.read(entry)])).toEqual(before);

		addOperation.mockResolvedValue({ run: run({ journalVersion: 4, status: 'running' }) });
		expect(await session.addOperation('op-write', 'fix', { feedback: 'Private synthetic feedback' })).toBe(true);
		expect(addOperation.mock.calls[1][0].requestId).toBe(addOperation.mock.calls[0][0].requestId);
		expect(storage.keys()).toHaveLength(WORKFLOW_RUN_RECEIPT_LIMIT - 1);
	});

	it('keeps other actions fail-closed but sends Stop when a receipt cannot be recorded', async () => {
		const storage = { ...memoryRunReceiptStorage(), write: () => undefined };
		const stop = vi.fn<WorkflowRunApi['stop']>().mockRejectedValueOnce(new TypeError('network'));
		stop.mockResolvedValue({ run: run({ status: 'stopped', journalVersion: 4 }) });
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>();
		const { session } = harness({ stop, addOperation }, undefined, new WorkflowRunReceipts(storage, () => 'owner-a'));
		sessions.push(session);
		await session.refresh();
		expect(await session.addOperation('op-write', 'fix', {})).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'add-operation', refusal: 'receipt-unrecorded' });
		expect(addOperation).not.toHaveBeenCalled();
		expect(await session.stop()).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'stop', outcomeUnknown: true, refusal: null });
		expect(await session.stop()).toBe(true);
		expect(stop).toHaveBeenCalledTimes(2);
		expect(stop.mock.calls[1][0].requestId).toBe(stop.mock.calls[0][0].requestId);
		expect(storage.keys()).toEqual([]);
	});

	it('sends Stop under one stable per-run identity when the receipt store is full, without growing it', async () => {
		const storage = memoryRunReceiptStorage();
		for (let index = 0; index < WORKFLOW_RUN_RECEIPT_LIMIT; index += 1) {
			storage.write(`run-other/${workflowIntentDigest(String(index))}`, JSON.stringify({ owner: 'owner-a', requestId: `r-${index}` }));
		}
		const before = storage.keys().map((entry) => [entry, storage.read(entry)]);
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const first = harness({}, undefined, receipts);
		const reloaded = harness({}, undefined, receipts);
		sessions.push(first.session, reloaded.session);
		await first.session.refresh();
		await reloaded.session.refresh();
		expect(await first.session.addOperation('op-write', 'fix', {})).toBe(false);
		expect(first.session.actionError).toMatchObject({ refusal: 'receipts-full' });
		expect(await first.session.stop()).toBe(true);
		expect(await reloaded.session.stop()).toBe(true);
		const [stopA, stopB] = [first.api.stop, reloaded.api.stop].map((stop) => vi.mocked(stop).mock.calls[0][0]);
		expect(stopB.requestId).toBe(stopA.requestId);
		expect(storage.keys().map((entry) => [entry, storage.read(entry)])).toEqual(before);
	});

	it.each([
		['a late acknowledgement', (reply: ReturnType<typeof deferred<WorkflowRunResponse>>) =>
			reply.resolve({ run: run({ journalVersion: 4, status: 'running' }) })],
		['a late definite rejection', (reply: ReturnType<typeof deferred<WorkflowRunResponse>>) =>
			reply.reject(new ApiError(409, 'This replay position is already recorded.', 'WORKFLOW_CONFLICT'))],
	])('never lets %s for request A release replacement request B', async (_label, settleA) => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const replies: ReturnType<typeof deferred<WorkflowRunResponse>>[] = [];
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(() => {
			const reply = deferred<WorkflowRunResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const stale = harness({ addOperation }, undefined, receipts);
		const current = harness({ addOperation }, undefined, receipts);
		sessions.push(stale.session, current.session);
		await stale.session.refresh();
		await current.session.refresh();
		const lateA = stale.session.addOperation('op-write', 'fix', { note: 'Synthetic' });
		const resentA = current.session.addOperation('op-write', 'fix', { note: 'Synthetic' });
		replies[1].resolve({ run: run({ journalVersion: 4, status: 'running' }) });
		expect(await resentA).toBe(true);
		expect(storage.keys()).toEqual([]);
		const repeatB = current.session.addOperation('op-write', 'fix', { note: 'Synthetic' });
		const [requestA, , requestB] = addOperation.mock.calls.map(([request]) => request.requestId);
		expect(requestB).not.toBe(requestA);
		expect(storage.keys()).toHaveLength(1);
		settleA(replies[0]);
		await lateA;
		const [key] = storage.keys();
		expect(JSON.parse(storage.read(key) ?? '{}')).toMatchObject({ requestId: requestB });
		replies[2].reject(new TypeError('network'));
		expect(await repeatB).toBe(false);
		expect(current.session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBeInstanceOf(Promise);
		expect(addOperation.mock.calls[3][0].requestId).toBe(requestB);
	});

	it('retries an ambiguous add under its pinned request after another view recovered and settled it', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const server = idempotentRunServer();
		const a = harness({ addOperation: server.addOperation }, undefined, receipts);
		const b = harness({ addOperation: server.addOperation }, undefined, receipts);
		sessions.push(a.session, b.session);
		await a.session.refresh();
		await b.session.refresh();
		server.state.loseReplies = 1;
		expect(await a.session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(false);
		expect(a.session.actionError).toMatchObject({ action: 'add-operation', outcomeUnknown: true });
		const [requestR] = server.requestIds();
		expect(await b.session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(true);
		expect(server.requestIds()[1]).toBe(requestR);
		expect(storage.keys()).toEqual([]);

		a.session.dismissActionError();
		expect(await a.session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(true);
		expect(server.requestIds()[2]).toBe(requestR);
		expect(server.state.operations).toEqual([`${requestR}:fix`]);

		expect(await a.session.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(true);
		expect(server.requestIds()[3]).not.toBe(requestR);
		expect(server.state.operations).toHaveLength(2);
		expect(storage.keys()).toEqual([]);
	});

	it('reuses a persisted exact decision ID across reopen, including a temporarily truncated head', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const fields = { feedback: 'Synthetic feedback', evidence: { a: 1, b: 2 } };
		const key = stableJsonStringify(['decide', 'op-review-1', 'changes_requested', fields]);
		const stored = receipts.claim('run-synthetic', key);
		if (stored.refusal) throw new Error('test receipt refused');
		let head = detail({ pending: [], trace: [], pendingTruncated: true });
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async () => head);
		const decide = vi.fn<WorkflowRunApi['decide']>()
			.mockRejectedValueOnce(new TypeError('Lost decision reply'))
			.mockImplementationOnce(async () => {
				head = detail({ run: run({ journalVersion: 4 }), pending: [] });
				return { run: head.run };
			});
		const first = harness({ getRun, decide }, undefined, receipts).session;
		sessions.push(first);
		await first.refresh();
		expect(first.detail?.pendingTruncated).toBe(true);
		expect(await first.decide('op-review-1', 'changes_requested', fields)).toBe(false);
		expect(decide).not.toHaveBeenCalled();
		expect(storage.keys()).toHaveLength(1);

		head = detail();
		await first.refresh();
		expect(await first.decide('op-review-1', 'changes_requested', fields)).toBe(false);
		first.dispose();
		const reopened = harness({ getRun, decide }, undefined, receipts).session;
		sessions.push(reopened);
		await reopened.refresh();
		expect(await reopened.decide('op-review-1', 'changes_requested', {
			evidence: { b: 2, a: 1 }, feedback: 'Synthetic feedback',
		})).toBe(true);
		expect(decide.mock.calls.map(([request]) => request.requestId)).toEqual([stored.requestId, stored.requestId]);
		expect(storage.keys()).toEqual([]);
	});

	it('rejects ownerless and stale views and fences a late archive reply after an owner change', async () => {
		let owner: string | null = null;
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => owner);
		const onRunCommitted = vi.fn();
		const reply = deferred<WorkflowRunResponse>();
		const archive = vi.fn<WorkflowRunApi['archive']>(() => reply.promise);
		const head = detail({ run: run({ status: 'stopped' }), pending: [], outstanding: outstanding({ canArchive: true }) });
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(head);
		const ownerless = harness({ archive, getRun }, onRunCommitted, receipts).session;
		sessions.push(ownerless);
		await ownerless.refresh();
		expect(await ownerless.archive()).toBe(false);
		expect(ownerless.actionError).toMatchObject({ refusal: 'receipt-unrecorded' });
		expect(archive).not.toHaveBeenCalled();

		owner = 'owner-a';
		const stale = harness({ archive, getRun }, onRunCommitted, receipts).session;
		sessions.push(stale);
		await stale.refresh();
		const archived = stale.archive();
		expect(archive).toHaveBeenCalledOnce();
		owner = 'owner-b';
		const replacement = receipts.claim('run-synthetic', 'ambiguous-add');
		if (replacement.refusal) throw new Error('test receipt refused');
		const replacementKeys = storage.keys();

		reply.resolve({ run: { ...head.run, archived: true } });
		await archived;
		expect(await stale.archive()).toBe(false);
		expect(stale.actionError).toMatchObject({ refusal: 'receipt-stale' });
		expect(archive).toHaveBeenCalledOnce();
		expect(stale.run).toEqual(head.run);
		expect(onRunCommitted).not.toHaveBeenCalled();
		expect(storage.keys()).toEqual(replacementKeys);
	});

	it('does not resurrect archive eligibility from a same-version read that began before Archive', async () => {
		const before = detail({ run: run({ status: 'stopped' }), pending: [], outstanding: outstanding({ canArchive: true }) });
		const after = { ...before, run: { ...before.run, archived: true }, outstanding: outstanding() };
		const earlierRead = deferred<WorkflowRunDetail>();
		const laterRead = deferred<WorkflowRunDetail>();
		const getRun = vi.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(before).mockReturnValueOnce(earlierRead.promise).mockReturnValueOnce(laterRead.promise);
		const archive = vi.fn<WorkflowRunApi['archive']>().mockResolvedValue({ run: after.run });
		const { session } = harness({ getRun, archive });
		sessions.push(session);
		await session.refresh();
		const ongoing = session.refresh();
		expect(await session.archive()).toBe(true);
		earlierRead.resolve(before);
		await vi.waitFor(() => expect(getRun).toHaveBeenCalledTimes(3));
		expect(session.run?.archived).toBe(true);
		expect(await session.archive()).toBe(false);
		laterRead.resolve(after);
		await ongoing;
		expect(archive).toHaveBeenCalledOnce();
	});

	it('keeps a pinned recovery away from a replacement minted by a deliberate repeat elsewhere', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const server = idempotentRunServer();
		const a = harness({ addOperation: server.addOperation }, undefined, receipts);
		const b = harness({ addOperation: server.addOperation }, undefined, receipts);
		sessions.push(a.session, b.session);
		await a.session.refresh();
		await b.session.refresh();
		server.state.loseReplies = 1;
		await a.session.addOperation('op-write', 'fix', {});
		const [requestR] = server.requestIds();
		expect(await b.session.addOperation('op-write', 'fix', {})).toBe(true);
		server.state.loseReplies = 1;
		expect(await b.session.addOperation('op-write', 'fix', {})).toBe(false);
		const requestS = server.requestIds()[2];
		expect(requestS).not.toBe(requestR);
		const replacement = storage.keys();
		expect(replacement).toHaveLength(1);

		expect(await a.session.addOperation('op-write', 'fix', {})).toBe(true);
		expect(server.requestIds()[3]).toBe(requestR);
		expect(storage.keys()).toEqual(replacement);
		expect(await b.session.addOperation('op-write', 'fix', {})).toBe(true);
		expect(server.requestIds()[4]).toBe(requestS);
		expect(server.state.operations).toEqual([`${requestR}:fix`, `${requestS}:fix`]);
		expect(storage.keys()).toEqual([]);
	});

	it('fails closed rather than minting when a pinned request belongs to another owner', async () => {
		let owner = 'owner-a';
		const storage = memoryRunReceiptStorage();
		const server = idempotentRunServer();
		const a = harness({ addOperation: server.addOperation }, undefined, new WorkflowRunReceipts(storage, () => owner));
		sessions.push(a.session);
		await a.session.refresh();
		server.state.loseReplies = 1;
		await a.session.addOperation('op-write', 'fix', {});
		storage.removeAll();
		owner = 'owner-b';
		expect(await a.session.addOperation('op-write', 'fix', {})).toBe(false);
		expect(a.session.actionError).toMatchObject({ action: 'add-operation', refusal: 'receipt-stale' });
		expect(server.addOperation).toHaveBeenCalledTimes(1);
		expect(storage.keys()).toEqual([]);
	});

	it('bounds unresolved pins, refusing new actions while pinned ones stay retryable', async () => {
		const storage = memoryRunReceiptStorage();
		const server = idempotentRunServer();
		const a = harness({ addOperation: server.addOperation }, undefined, new WorkflowRunReceipts(storage, () => 'owner-a'));
		sessions.push(a.session);
		await a.session.refresh();
		server.state.loseReplies = WORKFLOW_RUN_UNRESOLVED_LIMIT;
		for (let index = 0; index < WORKFLOW_RUN_UNRESOLVED_LIMIT; index += 1) {
			expect(await a.session.addOperation('op-write', `action-${index}`, {})).toBe(false);
		}
		storage.removeAll();
		expect(await a.session.addOperation('op-write', 'another', {})).toBe(false);
		expect(a.session.actionError).toMatchObject({ refusal: 'receipts-full' });
		expect(server.addOperation).toHaveBeenCalledTimes(WORKFLOW_RUN_UNRESOLVED_LIMIT);
		expect(await a.session.addOperation('op-write', 'action-0', {})).toBe(true);
		expect(server.requestIds().at(-1)).toBe(server.requestIds()[0]);
		expect(server.state.operations).toHaveLength(WORKFLOW_RUN_UNRESOLVED_LIMIT);
		expect(await a.session.addOperation('op-write', 'another', {})).toBe(true);
	});

	it('keeps new actions available after many committed decisions lose their replies', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		const decisions = Array.from({ length: WORKFLOW_RUN_UNRESOLVED_LIMIT + 1 }, (_, index) =>
			pendingDecision(`decision-${index}`, index + 1),
		);
		let answered = 0;
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async () => {
			const waiting = decisions[answered];
			const trace = decisions.slice(0, answered).map((item) => ({
				...reviewLoopTrace()[1], id: item.operationId, status: 'completed' as const, result: { choice: 'approved' },
			}));
			return detail({
				run: run({ journalVersion: 3 + answered, status: waiting ? 'awaiting-decision' : 'running' }),
				pending: waiting ? [waiting] : [],
				trace: waiting
					? [...trace, { ...reviewLoopTrace()[1], id: waiting.operationId, status: 'pending' }]
					: trace,
			});
		});
		const decide = vi.fn<WorkflowRunApi['decide']>(async (request) => {
			expect(request.operationId).toBe(decisions[answered].operationId);
			answered += 1;
			throw new TypeError('Lost committed reply');
		});
		const { session, api } = harness({ getRun, decide }, undefined, receipts);
		sessions.push(session);
		await session.refresh();

		for (const decision of decisions) {
			const target = decision.operationId;
			expect(session.model.byId.get(target)?.capabilities).toMatchObject({ canDecide: true });
			expect(await session.decide(target, 'approved', {})).toBe(false);
			await session.refresh();
			expect(session.detail?.pending.some((item) => item.operationId === target)).toBe(false);
			expect(session.model.byId.get(target)).toMatchObject({ status: 'completed', capabilities: { canDecide: false } });
		}
		expect(answered).toBe(decisions.length);
		expect(new Set(decide.mock.calls.map(([request]) => request.requestId)).size).toBe(decisions.length);
		expect(storage.keys()).toEqual([]);
		expect(await session.addOperation('op-write', 'fix', { note: 'Synthetic next action' })).toBe(true);
		expect(api.addOperation).toHaveBeenCalledOnce();
	});

	it('archives at both receipt limits and retries after reopening without discarding uncertain adds', async () => {
		const storage = memoryRunReceiptStorage();
		const receipts = new WorkflowRunReceipts(storage, () => 'owner-a');
		let head = detail();
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async () => head);
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>().mockRejectedValue(new TypeError('Lost add reply'));
		const archive = vi.fn<WorkflowRunApi['archive']>()
			.mockRejectedValueOnce(new TypeError('Lost archive reply'))
			.mockImplementationOnce(async () => {
				head = detail({ run: { ...head.run, archived: true }, pending: [] });
				return { run: head.run };
			});
		const open = async () => {
			const { session } = harness({ getRun, addOperation, archive }, undefined, receipts);
			sessions.push(session);
			await session.refresh();
			return session;
		};
		let session = await open();
		for (let index = 0; index < WORKFLOW_RUN_RECEIPT_LIMIT; index += 1) {
			if (index > 0 && index % WORKFLOW_RUN_UNRESOLVED_LIMIT === 0) {
				session.dispose();
				session = await open();
			}
			expect(await session.addOperation('op-write', 'fix', { index })).toBe(false);
		}
		expect(addOperation).toHaveBeenCalledTimes(WORKFLOW_RUN_RECEIPT_LIMIT);
		const before = storage.keys().map((key) => [key, storage.read(key)]);
		expect(before).toHaveLength(WORKFLOW_RUN_RECEIPT_LIMIT);
		head = detail({ run: run({ status: 'stopped', journalVersion: 4 }), pending: [], outstanding: outstanding({ canArchive: true }) });
		await session.refresh();
		expect(session.canArchive).toBe(true);
		expect(await session.archive()).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'archive', outcomeUnknown: true });
		expect(storage.keys().map((key) => [key, storage.read(key)])).toEqual(before);

		session.dispose();
		const reopened = await open();
		expect(storage.keys().map((key) => [key, storage.read(key)])).toEqual(before);
		expect(await reopened.archive()).toBe(true);
		expect(archive).toHaveBeenCalledTimes(2);
		expect(archive.mock.calls[1][0]).toEqual(archive.mock.calls[0][0]);
		expect(reopened.run?.archived).toBe(true);
		expect(storage.keys()).toEqual([]);
	});

	it('sends Stop while a committed decision acknowledgement is pending and never lets the late reply revive the run', async () => {
		const decisionReply = deferred<WorkflowRunResponse>();
		const stopReply = deferred<WorkflowRunResponse>();
		const decide = vi.fn<WorkflowRunApi['decide']>(() => decisionReply.promise);
		const stop = vi.fn<WorkflowRunApi['stop']>(() => stopReply.promise);
		const onRunCommitted = vi.fn();
		const { session } = harness({ decide, stop }, onRunCommitted);
		sessions.push(session);
		await session.refresh();
		const deciding = session.decide('op-review-1', 'approved', {});
		expect(session.pendingAction).toBe('decide');
		const stopping = session.stop();
		expect(stop).toHaveBeenCalledTimes(1);
		expect(session.stopping).toBe(true);
		expect(session.actionsLocked).toBe(true);
		expect(await session.stop()).toBe(false);
		expect(stop).toHaveBeenCalledTimes(1);

		stopReply.resolve({ run: run({ status: 'stopped', journalVersion: 5 }) });
		expect(await stopping).toBe(true);
		expect(session.stopping).toBe(false);
		expect(session.run).toMatchObject({ status: 'stopped', journalVersion: 5 });

		decisionReply.resolve({ run: run({ status: 'running', journalVersion: 4 }) });
		expect(await deciding).toBe(true);
		await vi.waitFor(() => expect(session.loading).toBe(false));
		expect(session.run).toMatchObject({ status: 'stopped', journalVersion: 5 });
		expect(onRunCommitted.mock.calls.map(([committed]) => committed.journalVersion)).toEqual([5, 4]);
	});

	it('fences other actions while Stop is in flight', async () => {
		const stopReply = deferred<WorkflowRunResponse>();
		const stop = vi.fn<WorkflowRunApi['stop']>(() => stopReply.promise);
		const { session, api } = harness({ stop });
		sessions.push(session);
		await session.refresh();
		const stopping = session.stop();
		expect(await session.decide('op-review-1', 'approved', {})).toBe(false);
		expect(await session.addOperation('op-write', 'fix', {})).toBe(false);
		expect(api.decide).not.toHaveBeenCalled();
		expect(api.addOperation).not.toHaveBeenCalled();
		stopReply.reject(new TypeError('network'));
		expect(await stopping).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'stop', outcomeUnknown: true });
		expect(session.actionsLocked).toBe(false);
	});

	it('never lets a disposed view release a replacement owner receipt or resurrect its state', async () => {
		const storage = memoryRunReceiptStorage();
		let owner = 'owner-a';
		const receipts = new WorkflowRunReceipts(storage, () => owner);
		const reply = deferred<WorkflowRunResponse>();
		const onRunCommitted = vi.fn();
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(() => reply.promise);
		const stale = harness({ addOperation }, onRunCommitted, receipts);
		await stale.session.refresh();
		const lateA = stale.session.addOperation('op-write', 'fix', {});
		stale.session.dispose();
		storage.removeAll();
		owner = 'owner-b';
		const replacement = harness({ addOperation: vi.fn(() => new Promise<never>(() => undefined)) }, undefined, receipts);
		sessions.push(replacement.session);
		await replacement.session.refresh();
		void replacement.session.addOperation('op-write', 'fix', {});
		const replacementKeys = storage.keys().map((entry) => [entry, storage.read(entry)]);
		expect(replacementKeys).toHaveLength(1);
		const detailBefore = stale.session.detail;
		reply.resolve({ run: run({ journalVersion: 9, status: 'stopped', archived: true }) });
		expect(await lateA).toBe(true);
		expect(storage.keys().map((entry) => [entry, storage.read(entry)])).toEqual(replacementKeys);
		expect(stale.session.detail).toBe(detailBefore);
		expect(stale.session.pendingAction).toBeNull();
		expect(onRunCommitted).not.toHaveBeenCalled();
	});

	it('forgets the receipts of a run once it is archived', async () => {
		const storage = memoryRunReceiptStorage();
		const getRun = vi.fn<WorkflowRunApi['getRun']>().mockResolvedValue(detail());
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>().mockRejectedValue(new TypeError('network'));
		const { session } = harness({ getRun, addOperation }, undefined, new WorkflowRunReceipts(storage, () => 'owner-a'));
		sessions.push(session);
		await session.refresh();
		expect(await session.addOperation('op-write', 'fix', {})).toBe(false);
		await vi.waitFor(() => expect(session.loading).toBe(false));
		expect(storage.keys()).toHaveLength(1);
		getRun.mockResolvedValue(detail({ run: run({ status: 'stopped', archived: true, journalVersion: 6 }), pending: [] }));
		await session.refresh();
		expect(storage.keys()).toHaveLength(0);
	});

	it('drops the receipt only after a coded client error', async () => {
		const addOperation = vi
			.fn<WorkflowRunApi['addOperation']>()
			.mockRejectedValueOnce(new ApiError(409, 'This replay position is already recorded.', 'WORKFLOW_CONFLICT'))
			.mockResolvedValue({ run: run({ journalVersion: 4, status: 'running' }) });
		const { session } = harness({ addOperation });
		sessions.push(session);
		await session.refresh();
		expect(await session.addOperation('op-write', 'fix', {})).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'add-operation', outcomeUnknown: false });
		expect(await session.addOperation('op-write', 'fix', {})).toBe(true);
		const [first, second] = addOperation.mock.calls.map(([request]) => request.requestId);
		expect(second).not.toBe(first);
	});

	it('adds run-bound items and operations with a stable receipt and one pending action at a time', async () => {
		const addItem = vi
			.fn<WorkflowRunApi['addItem']>()
			.mockRejectedValueOnce(new TypeError('network'))
			.mockResolvedValue({ run: run({ journalVersion: 4, status: 'running' }) });
		let releaseOperation!: (response: WorkflowRunResponse) => void;
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(
			() => new Promise((resolve) => (releaseOperation = resolve)),
		);
		const { session, api } = harness({ addItem, addOperation });
		sessions.push(session);
		await session.refresh();
		expect(await session.addItem('op-write', 'drafts', 'item-1', { b: 2, a: 1 })).toBe(false);
		expect(session.actionError).toMatchObject({ action: 'add-item', outcomeUnknown: true });
		expect(await session.addItem('op-write', 'drafts', 'item-1', { a: 1, b: 2 })).toBe(true);
		const [first, second] = addItem.mock.calls.map(([request]) => request);
		expect(second.requestId).toBe(first.requestId);
		expect(second).toMatchObject({ runId: 'run-synthetic', producerOperationId: 'op-write', signalId: 'drafts', key: 'item-1' });

		const adding = session.addOperation('op-review-1', 'fix', { note: 'Synthetic' });
		expect(session.pendingAction).toBe('add-operation');
		expect(await session.decide('op-review-1', 'approved', {})).toBe(false);
		expect(await session.addItem('op-write', 'drafts', 'item-2', {})).toBe(false);
		expect(api.decide).not.toHaveBeenCalled();
		expect(addItem).toHaveBeenCalledTimes(2);
		const refreshes = vi.mocked(api.getRun).mock.calls.length;
		releaseOperation({ run: run({ journalVersion: 5, status: 'running' }) });
		expect(await adding).toBe(true);
		expect(addOperation.mock.calls[0][0]).toMatchObject({ causeOperationId: 'op-review-1', actionId: 'fix', data: { note: 'Synthetic' } });
		await vi.waitFor(() => expect(vi.mocked(api.getRun).mock.calls.length).toBeGreaterThan(refreshes));
	});

	it('merges operator additions from one page chain and replaces them on every publish', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(3, [[live(trace[0]), trace[1]], [live(trace[2])]]);
		server.state.additions = [
			{ actionIds: ['verify'], openSignals: { 'op-write': ['finding'] } },
			{ actionIds: ['verify'], openSignals: { 'op-fix-1': ['question'] } },
		];
		const { session } = harness({ getRun: server.getRun });
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		expect(session.detail?.additions).toEqual({
			actionIds: ['verify'],
			openSignals: { 'op-write': ['finding'], 'op-fix-1': ['question'] },
		});
		expect(session.model.byId.get('op-write')?.capabilities).toMatchObject({
			openSignals: ['finding'],
			addActionIds: [],
		});
		expect(session.model.byId.get('op-review-1')?.capabilities).toMatchObject({
			openSignals: [],
			addActionIds: ['verify'],
		});

		server.state.version = 4;
		server.state.additions = [
			{ actionIds: ['verify'], openSignals: {} },
			{ actionIds: ['verify'], openSignals: { 'op-fix-1': ['question'] } },
		];
		await session.refresh();
		expect(session.detail?.additions?.openSignals).toEqual({ 'op-fix-1': ['question'] });
		expect(session.model.byId.get('op-write')?.capabilities).toMatchObject({ openSignals: [] });

		server.state.version = 5;
		server.state.additions = [undefined, { actionIds: ['verify'], openSignals: { 'op-fix-1': ['question'] } }];
		await session.refresh();
		expect(session.detail?.additions).toBeUndefined();
		for (const node of session.model.nodes) {
			expect(node.capabilities).toMatchObject({ addActionIds: [], openSignals: [] });
		}
	});

	it('takes pending decisions from the head and merges page-local signals from decoded run detail pages', async () => {
		const trace = reviewLoopTrace();
		const headDecision = pendingDecision('op-review-2', 2);
		const tailDecision = pendingDecision('op-review-3', 3);
		const wire = (index: number) =>
			JSON.parse(
				JSON.stringify(
					detail({
						trace: index === 0 ? [live(trace[0]), trace[1]] : [live(trace[2]), trace[3], trace[5]],
						pending: [index === 0 ? headDecision : tailDecision],
						nextCursor: index === 0 ? 'page-1' : undefined,
						...(index === 0 ? {} : { pendingTruncated: true as const }),
						additions: {
							actionIds: index === 0 ? ['fix'] : ['ignored'],
							openSignals: index === 0 ? { 'op-write': ['finding'] } : { 'op-fix-1': ['question'] },
						},
					}),
				),
			) as unknown;
		const { session } = harness({
			getRun: vi.fn(async (_runId, cursor) => decodeRunDetail(wire(cursor === undefined ? 0 : 1))),
		});
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		expect(session.detail?.additions).toEqual({
			actionIds: ['fix'],
			openSignals: { 'op-write': ['finding'], 'op-fix-1': ['question'] },
		});
		expect(session.model.byId.get('op-fix-1')?.capabilities).toMatchObject({ openSignals: ['question'] });
		expect(session.detail?.pending).toEqual([headDecision]);
		expect(session.model.byId.get(headDecision.operationId)?.capabilities).toMatchObject({ canDecide: true });
		expect(session.model.byId.get(tailDecision.operationId)?.capabilities).toMatchObject({ canDecide: false });
		expect(session.detail?.pendingTruncated).toBeUndefined();
	});

	it('reaches page 11 through a bounded later window, abandons its attempt at the head version and returns', async () => {
		const server = pagedServer(7, twelvePages());
		server.state.run = { status: 'stopped' };
		server.state.pending = [];
		server.state.outstanding = outstanding({ unknownAttempts: 1, canAbandon: true });
		const abandon = vi.fn<WorkflowRunApi['abandon']>(async () => {
			server.state.version = 8;
			server.state.run = { status: 'abandoned' };
			server.state.outstanding = outstanding({ unknownAttempts: 1, canArchive: true });
			return { run: run({ status: 'abandoned', journalVersion: 8 }) };
		});
		const { session } = harness({ getRun: server.getRun, abandon });
		sessions.push(session);
		await session.refresh();
		for (let page = 2; page <= 10; page += 1) await session.loadMoreTrace();
		expect(session.model.nodes.map((node) => node.id)).toEqual(
			Array.from({ length: 10 }, (_, index) => `op-p${index + 1}`),
		);
		expect(session.hasMoreTrace).toBe(false);
		expect(session.hasNextTraceWindow).toBe(true);
		expect(session.hasPreviousTraceWindow).toBe(false);
		session.traceView.select('op-p3');
		let reads = server.getRun.mock.calls.length;
		await session.refresh();
		expect(server.getRun.mock.calls.length - reads).toBe(10);

		await session.showNextTraceWindow();
		expect(session.traceWindowIndex).toBe(1);
		expect(session.model.nodes.map((node) => node.id)).toEqual(['op-p11']);
		expect(session.run?.journalVersion).toBe(7);
		expect(session.hasMoreTrace).toBe(true);
		expect(session.hasPreviousTraceWindow).toBe(true);
		reads = server.getRun.mock.calls.length;
		await session.refresh();
		expect(server.getRun.mock.calls.slice(reads).map(([, cursor]) => cursor)).toEqual([undefined, 'page-10']);

		session.traceView.select('op-p11');
		expect(session.model.byId.get('op-p11')?.capabilities).toMatchObject({ abandonAttempt: 1 });
		expect(await session.abandon('op-p11', 1)).toBe(true);
		expect(abandon.mock.calls[0][0]).toMatchObject({ operationId: 'op-p11', attempt: 1, journalVersion: 7 });
		await vi.waitFor(() => expect(session.loading).toBe(false));
		expect(session.model.byId.get('op-p11')?.capabilities).toMatchObject({ abandonAttempt: null });

		await session.showPreviousTraceWindow();
		expect(session.traceWindowIndex).toBe(0);
		expect(session.model.nodes).toHaveLength(10);
		expect(session.traceView.selectedId).toBe('op-p11');
		expect(session.hasNextTraceWindow).toBe(true);
		expect(session.canArchive).toBe(true);
	});

	it('keeps the earlier window until a later window reads at one journal version', async () => {
		const server = pagedServer(3, twelvePages());
		let drifting = false;
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (runId, cursor, signal) => {
			if (drifting && cursor === 'page-10') server.state.version += 1;
			return server.getRun(runId, cursor, signal);
		});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		for (let page = 2; page <= 10; page += 1) await session.loadMoreTrace();
		const earlier = session.detail;
		drifting = true;
		await session.showNextTraceWindow();
		expect(session.detail).toBe(earlier);
		expect(session.traceWindowIndex).toBe(0);
		expect(session.traceStale).toBe(true);
		expect(session.hasNextTraceWindow).toBe(false);
		expect(session.hasPreviousTraceWindow).toBe(false);

		drifting = false;
		session.poll();
		await vi.waitFor(() => expect(session.traceWindowIndex).toBe(1));
		expect(session.traceStale).toBe(false);
		expect(session.model.nodes.map((node) => node.id)).toEqual(['op-p11']);
		expect(session.run?.journalVersion).toBe(server.state.version);
	});

	it('reports truncated pending decisions only from the head page of each publish', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(3, [trace.slice(0, 2), [trace[2]]]);
		server.state.pendingTruncated = [false, true];
		const { session } = harness({ getRun: server.getRun });
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		expect(session.detail?.pendingTruncated).toBeUndefined();
		server.state.version = 4;
		server.state.pendingTruncated = [true, false];
		await session.refresh();
		expect(session.detail?.pendingTruncated).toBe(true);
		server.state.version = 5;
		server.state.pendingTruncated = [];
		await session.refresh();
		expect(session.detail?.pendingTruncated).toBeUndefined();
	});

	it('keeps no open signals from a tail page discarded for a newer journal version', async () => {
		const trace = reviewLoopTrace();
		const server = pagedServer(5, [[live(trace[0]), trace[1]], [live(trace[2])]]);
		server.state.additions = [
			{ actionIds: ['verify'], openSignals: { 'op-write': ['finding'] } },
			{ actionIds: ['verify'], openSignals: { 'op-fix-1': ['question'] } },
		];
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (runId, cursor, signal) => {
			const page = await server.getRun(runId, cursor, signal);
			if (cursor !== undefined) server.state.version += 1;
			return cursor === undefined ? page : { ...page, run: run({ journalVersion: server.state.version }) };
		});
		const { session } = harness({ getRun });
		sessions.push(session);
		await session.refresh();
		await session.loadMoreTrace();
		expect(session.model.byId.has('op-fix-1')).toBe(false);
		expect(session.detail?.additions?.openSignals).toEqual({ 'op-write': ['finding'] });
	});
});
