import { describe, expect, test, vi } from 'vitest';
import type {
	WorkflowPendingFixture,
	WorkflowRunDetail,
	WorkflowRunStatus,
} from '$shared/workflow-types';
import { workflowRunSurface } from '$lib/workspace/surface-types.js';
import { workflowWorkspaceHarness as harness } from './workflow-workspace-harness.js';
import {
	outstanding,
	pendingDecision,
	reviewLoopTrace,
	workflowSidebarRun,
} from './workflow-fixtures.js';

const decision = { choice: 'changes_requested', fields: { feedback: 'Synthetic' } };
const approved = { choice: 'approved', fields: {} };
const placed = (...runIds: string[]) => new Set(runIds);

function runDetail(
	runId: string,
	options: { status?: WorkflowRunStatus; pending?: WorkflowPendingFixture[] } = {},
): WorkflowRunDetail {
	return {
		run: {
			runId,
			name: `Synthetic run ${runId}`,
			status: options.status ?? 'awaiting-decision',
			archived: false,
			bundleDigest: 'sha256:synthetic-review',
			journalVersion: 3,
			isDraftTest: false,
			origin: { kind: 'manual' },
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		},
		inputs: {},
		launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
		launchBudget: { maxLaunches: 5 },
		budget: { launchesUsed: 1, maxLaunches: 5 },
		trace: reviewLoopTrace().slice(0, 2),
		pending: options.pending ?? [pendingDecision('op-review-1', 1)],
		outstanding: outstanding(),
	};
}

function runHarness() {
	const context = harness();
	const details = new Map<string, WorkflowRunDetail>();
	context.deps.runApi.getRun = async (runId) => details.get(runId) ?? runDetail(runId);
	context.workspace.setOwner('owner-a');
	return { ...context, details };
}

async function placeWithDraft(context: ReturnType<typeof runHarness>, runId: string) {
	context.workspace.reconcileRunSessions(placed(runId));
	const session = context.workspace.run(runId)!;
	await session.refresh();
	session.saveDecisionDraft('op-review-1', decision);
	return session;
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

function deferNextLoad(context: ReturnType<typeof runHarness>, runId: string) {
	const load = deferred<WorkflowRunDetail>();
	const getRun = context.deps.runApi.getRun;
	let pending = true;
	context.deps.runApi.getRun = (id, cursor, signal) => {
		if (id === runId && pending) {
			pending = false;
			return load.promise;
		}
		return getRun(id, cursor, signal);
	};
	return load;
}

describe('displaced run sessions', () => {
	test('keeps unsent decisions through A → B → C → A and releases each displaced session', async () => {
		const context = runHarness();
		const { workspace } = context;
		const first = await placeWithDraft(context, 'run-a');
		const release = vi.spyOn(first, 'dispose');
		first.setPane('source');

		workspace.reconcileRunSessions(placed('run-b'));
		workspace.reconcileRunSessions(placed('run-c'));
		expect(release).toHaveBeenCalledOnce();
		expect(workspace.run('run-a')).toBeNull();

		workspace.reconcileRunSessions(placed('run-a'));
		const reopened = workspace.run('run-a');
		expect(reopened).not.toBe(first);
		expect(reopened?.decisionDraft('op-review-1')).toEqual(decision);
		expect(reopened?.pane).toBe('source');
		expect(context.views.get('run-a')?.pane).toBe('source');
		workspace.destroy();
	});

	test('clears a carried decision once it is no longer pending and keeps the ones that are', async () => {
		const context = runHarness();
		const { workspace, details } = context;
		const session = await placeWithDraft(context, 'run-a');
		details.set('run-a', {
			...runDetail('run-a'),
			pending: [pendingDecision('op-review-1', 1), pendingDecision('op-review-2', 2)],
		});
		await session.refresh();
		session.saveDecisionDraft('op-review-2', approved);
		workspace.reconcileRunSessions(placed('run-b'));

		details.set('run-a', { ...runDetail('run-a'), pending: [pendingDecision('op-review-2', 2)] });
		workspace.reconcileRunSessions(placed('run-a'));
		const reopened = workspace.run('run-a')!;
		expect(reopened.decisionDraft('op-review-1')).toEqual(decision);
		expect(reopened.decisionDraft('op-review-2')).toEqual(approved);
		await reopened.refresh();
		expect(reopened.decisionDraft('op-review-1')).toBeNull();
		expect(reopened.decisionDraft('op-review-2')).toEqual(approved);
		workspace.destroy();
	});

	test('retains nothing once the run can no longer be decided', async () => {
		const context = runHarness();
		const { workspace, details } = context;
		const session = await placeWithDraft(context, 'run-a');
		details.set('run-a', runDetail('run-a', { status: 'stopped' }));
		await session.refresh();

		workspace.reconcileRunSessions(placed('run-b'));
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		workspace.destroy();
	});

	test('drops retained decisions when the run is explicitly closed', async () => {
		const context = runHarness();
		const { workspace, views } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		workspace.disposeSurface(workflowRunSurface('run-a'));
		workspace.disposeSurface(workflowRunSurface('run-a'));
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		expect(views.has('run-a')).toBe(false);
		workspace.destroy();
	});

	test('keeps carried decisions when a reopened run is displaced before its detail load resolves', async () => {
		const context = runHarness();
		const { workspace } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		const load = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const reopened = workspace.run('run-a')!;
		const loading = reopened.refresh();
		expect(reopened.run).toBeNull();
		expect(reopened.decisionDraft('op-review-1')).toEqual(decision);

		workspace.reconcileRunSessions(placed('run-b'));
		load.resolve(runDetail('run-a'));
		await loading;

		workspace.reconcileRunSessions(placed('run-a'));
		const again = workspace.run('run-a')!;
		expect(again).not.toBe(reopened);
		expect(again.decisionDraft('op-review-1')).toEqual(decision);
		await again.refresh();
		expect(again.decisionDraft('op-review-1')).toEqual(decision);
		expect(again.unsentDecisions()?.get('op-review-1')).toEqual(decision);
		workspace.destroy();
	});

	test('drops carried drafts once a reopened load confirms resolved or terminal state', async () => {
		const context = runHarness();
		const { workspace, details } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		const resolvedLoad = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const resolvedSession = workspace.run('run-a')!;
		const resolvedLoading = resolvedSession.refresh();
		expect(resolvedSession.decisionDraft('op-review-1')).toEqual(decision);
		resolvedLoad.resolve(runDetail('run-a', { pending: [] }));
		await resolvedLoading;
		expect(resolvedSession.decisionDraft('op-review-1')).toBeNull();
		expect(resolvedSession.unsentDecisions()).toBeNull();

		details.set('run-a', runDetail('run-a'));
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		const terminalLoad = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const terminalSession = workspace.run('run-a')!;
		const terminalLoading = terminalSession.refresh();
		expect(terminalSession.decisionDraft('op-review-1')).toEqual(decision);
		terminalLoad.resolve(
			runDetail('run-a', {
				status: 'stopped',
				pending: [pendingDecision('op-review-1', 1)],
			}),
		);
		await terminalLoading;
		expect(terminalSession.unsentDecisions()).toBeNull();
		workspace.reconcileRunSessions(placed('run-b'));
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		workspace.destroy();
	});

	test('drops carried drafts on explicit close or logout while a reopened load is pending', async () => {
		const context = runHarness();
		const { workspace } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		const closeLoad = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const closing = workspace.run('run-a')!;
		const closingLoad = closing.refresh();
		workspace.disposeSurface(workflowRunSurface('run-a'));
		closeLoad.resolve(runDetail('run-a'));
		await closingLoad;
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		workspace.reconcileRunSessions(placed('run-b'));

		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));
		const logoutLoad = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const loggingOut = workspace.run('run-a')!;
		const loggingOutLoad = loggingOut.refresh();
		workspace.setOwner(null, { verifiedLogout: true });
		logoutLoad.resolve(runDetail('run-a'));
		await loggingOutLoad;
		workspace.setOwner('owner-a');
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		workspace.destroy();
	});

	test('drops retained decisions on logout and on an owner change', async () => {
		const context = runHarness();
		const { workspace } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		workspace.setOwner(null, { verifiedLogout: true });
		workspace.setOwner('owner-a');
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();

		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));
		workspace.setOwner('owner-b');
		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.run('run-a')?.decisionDraft('op-review-1')).toBeNull();
		workspace.destroy();
	});

	test('keeps unsent decisions for every still-live displaced run across a run list refresh', async () => {
		const context = runHarness();
		const { workspace } = context;
		const ids = Array.from({ length: 12 }, (_, index) => `run-${index}`);
		for (const runId of ids) {
			await placeWithDraft(context, runId);
			workspace.reconcileRunSessions(placed());
		}

		workspace.pruneRetainedDecisions(
			workspace.retainedDecisionRunIds(),
			ids.map((runId) => workflowSidebarRun(runId, { status: 'awaiting-decision' })),
		);
		expect(workspace.retainedDecisionRunIds()).toEqual(new Set(ids));
		for (const runId of [ids[0], ids[ids.length - 1]]) {
			workspace.reconcileRunSessions(placed(runId));
			expect(workspace.run(runId)?.decisionDraft('op-review-1')).toEqual(decision);
		}
		workspace.destroy();
	});

	test('prunes decisions of runs deleted or finished while displaced, and only those retained before the fetch', async () => {
		const context = runHarness();
		const { workspace } = context;
		for (const runId of ['run-deleted', 'run-finished', 'run-live']) {
			await placeWithDraft(context, runId);
			workspace.reconcileRunSessions(placed());
		}
		const retainedAtFetchStart = workspace.retainedDecisionRunIds();
		await placeWithDraft(context, 'run-newer');
		workspace.reconcileRunSessions(placed());

		workspace.pruneRetainedDecisions(retainedAtFetchStart, [
			workflowSidebarRun('run-finished', { status: 'completed' }),
			workflowSidebarRun('run-live'),
		]);
		expect(workspace.retainedDecisionRunIds()).toEqual(new Set(['run-live', 'run-newer']));
		for (const runId of ['run-deleted', 'run-finished']) {
			workspace.reconcileRunSessions(placed(runId));
			expect(workspace.run(runId)?.decisionDraft('op-review-1')).toBeNull();
		}
		workspace.reconcileRunSessions(placed('run-live', 'run-newer'));
		expect(workspace.run('run-live')?.decisionDraft('op-review-1')).toEqual(decision);
		expect(workspace.run('run-newer')?.decisionDraft('op-review-1')).toEqual(decision);
		workspace.destroy();
	});

	test('keeps a placed session across unrelated publications and creates one for a newly placed run', async () => {
		const context = runHarness();
		const { workspace } = context;
		const session = await placeWithDraft(context, 'run-a');
		const runs = workspace.runs;

		workspace.reconcileRunSessions(placed('run-a'));
		expect(workspace.runs).toBe(runs);
		workspace.reconcileRunSessions(placed('run-a', 'run-b'));
		expect(workspace.run('run-a')).toBe(session);
		expect(workspace.run('run-b')).not.toBeNull();
		workspace.destroy();
	});

	test('defers a placed run until the owner resolves and forgets it when unplaced meanwhile', () => {
		const closed = harness();
		closed.workspace.reconcileRunSessions(placed('run-a'));
		closed.workspace.reconcileRunSessions(placed('run-a'));
		expect(closed.workspace.run('run-a')).toBeNull();
		closed.workspace.reconcileRunSessions(placed());
		closed.workspace.setOwner('owner-a');
		expect(closed.workspace.run('run-a')).toBeNull();
		closed.workspace.destroy();

		const waiting = harness();
		waiting.workspace.reconcileRunSessions(placed('run-a'));
		waiting.workspace.reconcileRunSessions(placed('run-a'));
		waiting.workspace.setOwner('owner-a');
		expect(waiting.workspace.run('run-a')).not.toBeNull();
		waiting.workspace.destroy();
	});

	test('leaves no session for a run that was never placed', () => {
		const { workspace } = harness();
		workspace.setOwner('owner-a');
		workspace.reconcileRunSessions(placed());
		expect(workspace.run('run-a')).toBeNull();
		workspace.destroy();
	});
});

describe('run session unsent decisions', () => {
	test('offers carried drafts before detail resolves and withholds them once terminal', async () => {
		const context = runHarness();
		const { workspace } = context;
		await placeWithDraft(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-b'));

		const load = deferNextLoad(context, 'run-a');
		workspace.reconcileRunSessions(placed('run-a'));
		const reopened = workspace.run('run-a')!;
		const loading = reopened.refresh();
		expect(reopened.run).toBeNull();
		expect(reopened.unsentDecisions()?.get('op-review-1')).toEqual(decision);
		load.resolve(runDetail('run-a', { status: 'stopped' }));
		await loading;
		expect(reopened.unsentDecisions()).toBeNull();
		workspace.destroy();
	});

	test('hands over a detached copy, and nothing once disposed or undecidable', async () => {
		const context = runHarness();
		const session = await placeWithDraft(context, 'run-a');
		const unsent = session.unsentDecisions();
		expect(unsent?.get('op-review-1')).toEqual(decision);

		session.dispose();
		expect(unsent?.get('op-review-1')).toEqual(decision);
		expect(session.unsentDecisions()).toBeNull();

		const { workspace, details } = context;
		details.set('run-b', runDetail('run-b', { status: 'stopped' }));
		workspace.reconcileRunSessions(placed('run-b'));
		const stopped = workspace.run('run-b')!;
		await stopped.refresh();
		stopped.saveDecisionDraft('op-review-1', decision);
		expect(stopped.unsentDecisions()).toBeNull();
		workspace.destroy();
	});
});
