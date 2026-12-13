import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import { WORKFLOW_TEMPLATES } from '../simulation/workflow-templates.js';
import type {
	WorkflowRun,
	WorkflowRunOriginKind,
	WorkflowRunDetail,
	WorkflowRunResponse,
	WorkflowRunsResponse,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '../drafts/workflow-draft-storage.js';
import type { WorkflowRunViewSnapshot } from '../runs/workflow-run-session.svelte.js';
import type { WorkflowStartIntent } from '../launch/workflow-launch.svelte.js';
import { MemoryIntentReceiptStorage } from './workflow-receipt-storage.js';
import { WorkflowWorkspace } from '../workflow-workspace.svelte.js';
import { memoryRunReceiptStorage } from '../runs/workflow-run-receipts.js';
import { outstanding } from './workflow-fixtures.js';
import { workflowEditorSurface, workflowRunSurface } from '$lib/workspace/surface-types.js';

function harness() {
	const drafts = new Map<string, string>();
	const views = new Map<string, WorkflowRunViewSnapshot>();
	const receiptStorage = new MemoryIntentReceiptStorage();
	const receipts = receiptStorage.entries;
	const draftStorage: WorkflowDraftStorage = {
		listIds: () => [...drafts.keys()],
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (draftId) => drafts.delete(draftId),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const deps: ConstructorParameters<typeof WorkflowWorkspace>[0] = {
		validate: never,
		simulate: never,
		loadEditorRuntime: never,
		draftStorage,
		receiptStorage,
		runReceiptStorage: memoryRunReceiptStorage(),
		runViewStorage: {
			read: (runId) => views.get(runId) ?? null,
			write: (runId, snapshot) => views.set(runId, snapshot),
			remove: (runId) => views.delete(runId),
			removeAll: () => views.clear(),
		},
		runApi: {
			getRun: never,
			getBundle: never,
			decide: never,
			addItem: never,
			addOperation: never,
			stop: never,
			retry: never,
			abandon: never,
			archive: never,
			previewBudget: never,
			extendBudget: never,
		},
		listRuns: never,
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
	};
	return { workspace: new WorkflowWorkspace(deps), deps, drafts, views, receipts };
}

describe('workflow workspace ownership', () => {
	it('restores persisted drafts only after the owner is known and only for that owner', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const draft = first.workspace.createDraft();
		draft.source.replaceContent('workflow(name="Private draft", run=run)');
		first.workspace.persistAll();
		first.workspace.destroy();

		const reload = new WorkflowWorkspace(first.deps);
		reload.restoreSurfaces([workflowEditorSurface(draft.id)]);
		expect(reload.draft(draft.id)).toBeNull();
		reload.setOwner('owner-a');
		expect(reload.draft(draft.id)?.source.content).toContain('Private draft');
		reload.destroy();

		const other = new WorkflowWorkspace(first.deps);
		other.restoreSurfaces([workflowEditorSurface(draft.id)]);
		other.setOwner('owner-b');
		expect(other.draft(draft.id)).toBeNull();
		expect(first.drafts.has(draft.id)).toBe(false);
	});

	it('purges drafts, run views and sessions when the signed-in owner changes', () => {
		const { workspace, drafts, views } = harness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		workspace.restoreSurfaces([workflowRunSurface('run-synthetic')]);
		workspace.run('run-synthetic')?.traceView.select('op-1');
		expect(drafts.size).toBe(1);
		expect(views.size).toBe(1);
		workspace.setOwner(null);
		expect(workspace.draft(draft.id)).not.toBeNull();
		workspace.setOwner('owner-b');
		expect(workspace.draft(draft.id)).toBeNull();
		expect(workspace.run('run-synthetic')).toBeNull();
		expect(drafts.size).toBe(0);
		expect(views.size).toBe(0);
	});
});

function listedRun(runId: string, overrides: Partial<WorkflowRun> = {}): WorkflowRun {
	return {
		origin: { kind: 'manual' },
		runId,
		name: `Synthetic ${runId}`,
		status: 'running',
		archived: false,
		bundleDigest: 'sha256:synthetic-review',
		journalVersion: 3,
		isDraftTest: false,
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
		...overrides,
	};
}

describe('workflow workspace run list', () => {
	it('applies committed run lifecycle mutations to the listed runs without polling', async () => {
		const { workspace, deps } = harness();
		const listRuns = vi.fn(async () => ({ runs: [listedRun('run-a'), listedRun('run-b')] }));
		deps.listRuns = listRuns;
		let current = listedRun('run-a');
		deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: runId === current.runId ? current : listedRun(runId),
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 3 },
			trace: [],
			pending: [],
			outstanding: outstanding({ canArchive: runId === current.runId && current.status === 'stopped' && !current.archived }),
		});
		deps.runApi.stop = async (request) => {
			current = listedRun(request.runId, { status: 'stopped', journalVersion: 4 });
			return { run: current };
		};
		deps.runApi.archive = async (request) => {
			current = listedRun(request.runId, { status: 'stopped', archived: true, journalVersion: 4 });
			return { run: current };
		};
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		const session = workspace.openRun('run-a');
		await session.refresh();
		expect(await session.stop()).toBe(true);
		expect(workspace.runList.map((run) => [run.runId, run.status])).toEqual([
			['run-a', 'stopped'],
			['run-b', 'running'],
		]);
		await session.refresh();
		expect(await session.archive()).toBe(true);
		expect(workspace.runList.map((run) => run.runId)).toEqual(['run-b']);
		expect(listRuns).toHaveBeenCalledTimes(1);
		workspace.destroy();
	});
});

function runListServer(total: number, activeIndex: number) {
	const state = {
		runs: Array.from({ length: total }, (_, index) =>
			listedRun(`run-${String(index).padStart(3, '0')}`, {
				status: index === activeIndex ? 'running' : 'completed',
			}),
		),
	};
	const listRuns = vi.fn(async (cursor: string | undefined, _signal: AbortSignal): Promise<WorkflowRunsResponse> => {
		const after = cursor === undefined ? -1 : state.runs.findIndex((run) => run.runId === cursor);
		const older = state.runs.filter((run, index) => index > after && !run.archived);
		const page = older.slice(0, 100);
		return { runs: page, ...(older.length > 100 ? { nextCursor: page[99].runId } : {}) };
	});
	return { state, listRuns };
}

describe('workflow workspace run list pages', () => {
	it('loads a new origin from the head and ignores a late response from another origin', async () => {
		const { workspace, deps } = harness();
		const server = runListServer(150, 120);
		const held = Promise.withResolvers<WorkflowRunsResponse>();
		const listRuns = vi.fn((cursor: string | undefined, signal: AbortSignal, origin?: WorkflowRunOriginKind) =>
			origin === 'schedule' ? held.promise : origin === 'manual'
				? Promise.resolve({ runs: [listedRun('manual-run')] }) : server.listRuns(cursor, signal));
		deps.listRuns = listRuns;
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		await workspace.showOlderRuns();
		expect(workspace.hasNewerRuns).toBe(true);
		const previous = workspace.setRunOrigin('schedule');
		expect(workspace.hasNewerRuns).toBe(false);
		expect(listRuns.mock.calls.at(-1)).toEqual([undefined, expect.any(AbortSignal), 'schedule']);
		await workspace.setRunOrigin('manual');
		held.resolve({ runs: [listedRun('scheduled-run', { origin: { kind: 'schedule', scheduleId: 'schedule-a', slotUtc: '2027-01-01T10:00:00Z' } })] });
		await previous;
		expect(workspace.runList.map((run) => run.runId)).toEqual(['manual-run']);
		expect(listRuns.mock.calls.at(-1)).toEqual([undefined, expect.any(AbortSignal), 'manual']);
		workspace.destroy();
	});

	it('reaches an older active run one bounded page at a time and returns to the latest page', async () => {
		const { workspace, deps } = harness();
		const server = runListServer(150, 120);
		deps.listRuns = server.listRuns;
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		expect(workspace.runList).toHaveLength(100);
		expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(false);
		expect(workspace.hasOlderRuns).toBe(true);
		expect(workspace.hasNewerRuns).toBe(false);

		await workspace.showOlderRuns();
		expect(workspace.runList.map((run) => run.runId)).toContain('run-120');
		expect(workspace.runList).toHaveLength(50);
		expect(workspace.hasOlderRuns).toBe(false);
		expect(workspace.hasNewerRuns).toBe(true);
		const pageCursor = server.listRuns.mock.calls.at(-1)?.[0];
		expect(pageCursor).toBe('run-099');

		await workspace.refreshRunList();
		expect(server.listRuns.mock.calls.at(-1)?.[0]).toBe(pageCursor);
		expect(workspace.runList.map((run) => run.runId)).toContain('run-120');

		await workspace.showNewerRuns();
		expect(server.listRuns.mock.calls.at(-1)?.[0]).toBeUndefined();
		expect(workspace.runList[0].runId).toBe('run-000');
		expect(workspace.hasNewerRuns).toBe(false);

		await workspace.showOlderRuns();
		await workspace.showLatestRuns();
		expect(workspace.runList[0].runId).toBe('run-000');
		expect(workspace.hasNewerRuns).toBe(false);
		expect(server.listRuns.mock.calls.every(([, signal]) => signal instanceof AbortSignal)).toBe(true);
		workspace.destroy();
	});

	it('never publishes a page reply that a later navigation or refresh superseded', async () => {
		const { workspace, deps } = harness();
		const server = runListServer(150, 120);
		const held: { cursor: string | undefined; release: () => void }[] = [];
		let holding = false;
		deps.listRuns = (cursor, signal) =>
			holding
				? new Promise((resolve) => held.push({ cursor, release: () => void server.listRuns(cursor, signal).then(resolve) }))
				: server.listRuns(cursor, signal);
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		await workspace.showOlderRuns();
		holding = true;
		void workspace.refreshRunList();
		void workspace.showNewerRuns();
		expect(workspace.hasOlderRuns).toBe(false);
		expect(workspace.hasNewerRuns).toBe(false);
		expect(held.map((entry) => entry.cursor)).toEqual(['run-099', undefined]);
		held[1].release();
		await vi.waitFor(() => expect(workspace.runList[0].runId).toBe('run-000'));
		held[0].release();
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(workspace.runList[0].runId).toBe('run-000');
		expect(workspace.hasOlderRuns).toBe(true);
		workspace.destroy();
	});

	it('keeps an older page navigable after its last run is archived and shows the latest page after a start', async () => {
		const { workspace, deps } = harness();
		const server = runListServer(101, 100);
		deps.listRuns = server.listRuns;
		deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: server.state.runs.find((run) => run.runId === runId) ?? listedRun(runId),
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 3 },
			trace: [],
			pending: [],
			outstanding: outstanding({ canArchive: true }),
		});
		deps.runApi.archive = async (request) => {
			server.state.runs = server.state.runs.map((run) =>
				run.runId === request.runId ? { ...run, archived: true, journalVersion: 4 } : run,
			);
			return { run: listedRun(request.runId, { status: 'completed', archived: true, journalVersion: 4 }) };
		};
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		await workspace.showOlderRuns();
		expect(workspace.runList.map((run) => run.runId)).toEqual(['run-100']);
		const session = workspace.openRun('run-100');
		await session.refresh();
		expect(await session.archive()).toBe(true);
		expect(workspace.runList).toEqual([]);
		expect(workspace.hasNewerRuns).toBe(true);
		await workspace.refreshRunList();
		expect(workspace.runList).toEqual([]);
		expect(workspace.hasNewerRuns).toBe(true);

		server.state.runs = [listedRun('run-new', { status: 'running' }), ...server.state.runs];
		await workspace.showLatestRuns();
		expect(workspace.runList[0].runId).toBe('run-new');
		expect(workspace.hasNewerRuns).toBe(false);
		workspace.destroy();
	});
});

describe('workflow source import', () => {
	it('reopens a closed browser draft including edits and scenario, only for its owner', () => {
		const { workspace, deps } = harness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		draft.setTitle('Saved sample');
		draft.source.replaceContent('workflow(name="Test", run=run)');
		draft.scenario.setInput('topic', 'Saved scenario');
		const surface = workflowEditorSurface(draft.id);
		expect(workspace.needsCloseConfirmation(surface)).toBe(false);
		workspace.disposeSurface(surface);
		expect(workspace.draft(draft.id)).toBeNull();
		workspace.refreshStoredDrafts();
		expect(workspace.storedDrafts).toEqual([{ id: draft.id, title: 'Saved sample', edited: true }]);
		const reloaded = new WorkflowWorkspace(deps);
		reloaded.setOwner('owner-a');
		const reopened = reloaded.openDraft(draft.id);
		expect(reopened?.source.content).toBe('workflow(name="Test", run=run)');
		expect(reopened?.scenario.inputs.topic).toBe('Saved scenario');
		expect(reloaded.removeClosedDraft(draft.id)).toBe(false);
		reloaded.disposeSurface(surface);
		const other = new WorkflowWorkspace(deps);
		other.setOwner('owner-b');
		other.refreshStoredDrafts();
		expect(other.storedDrafts).toEqual([]);
		expect(other.openDraft(draft.id)).toBeNull();
		expect(other.removeClosedDraft(draft.id)).toBe(false);
		expect(reloaded.removeClosedDraft(draft.id)).toBe(true);
		expect(reloaded.openDraft(draft.id)).toBeNull();
		other.destroy();
		reloaded.destroy();
		workspace.destroy();
	});

	it('creates independent template drafts with a scenario but does not open a run', () => {
		const { workspace } = harness();
		workspace.setOwner('owner-a');
		const template = WORKFLOW_TEMPLATES.find(({ id }) => id === 'auto-review');
		expect(template).toBeDefined();
		const draft = workspace.createDraft(template);
		expect(draft.scenario.fixtures[0].actionId).toBe('review');
		expect(draft.scenario.inputs.repository).toBe('example/report-order');
		draft.scenario.setInput('repository', 'example/edited-report-order');
		draft.source.replaceContent('return {}');
		const copy = workspace.createDraft(template);
		expect(copy.id).not.toBe(draft.id);
		expect(copy.bundle).toEqual(template?.bundle);
		expect(copy.scenario.inputs.repository).toBe('example/report-order');
		expect(workspace.runs).toEqual({});
		workspace.destroy();
	});

	it('creates a new local draft with only the imported source', () => {
		const { workspace, drafts } = harness();
		workspace.setOwner('owner-a');
		const existing = workspace.createDraft();
		const bundle = {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'flows/main.py',
			files: {
				'flows/main.py': 'workflow(name="Imported synthetic", run=run)\n',
				'flows/lib/helper.py': '﻿# helper\r\nreturn {}\r\n',
			},
		};
		const imported = workspace.importDraft(bundle);
		expect(imported.id).not.toBe(existing.id);
		expect(imported.bundle).toEqual(bundle);
		expect(imported.dirty).toBe(false);
		expect(imported.manifest).toBeNull();
		expect(imported.scenario.presetId).toBeNull();
		expect(imported.scenario.fixtures).toEqual([]);
		const stored = JSON.parse(drafts.get(imported.id)!);
		expect(stored).toMatchObject({
			ownerKey: 'owner-a',
			title: '',
			published: null,
			manifest: null,
			scenario: { presetId: null, inputs: {}, fixtures: [] },
		});
		expect(existing.bundle.entry).not.toBe(bundle.entry);
		workspace.destroy();
	});

	it('keeps untouched CRLF entry bytes through reload and publication, and follows edits', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const bundle = {
			entry: 'main.py',
			semanticsVersion: 'garcon-workflows/3 monty-1.7.0' as const,
			files: {
				'main.py': '# synthetic entry\r\nworkflow(name="Imported CRLF", run=run)\r\n',
				'lib/helper.py': 'return {}\r\n',
			},
		};
		const imported = first.workspace.importDraft(bundle);
		expect(imported.bundle).toEqual(bundle);
		first.workspace.persistAll();
		first.workspace.destroy();

		const reload = new WorkflowWorkspace(first.deps);
		reload.setOwner('owner-a');
		reload.restoreSurfaces([workflowEditorSurface(imported.id)]);
		const restored = reload.draft(imported.id)!;
		expect(restored.bundle).toEqual(bundle);

		const edited = '# synthetic entry\r\nworkflow(name="Edited CRLF", run=run)\r\n';
		restored.source.replaceContent(edited);
		expect(restored.bundle.files['main.py']).toBe(edited);
		expect(restored.bundle.files['lib/helper.py']).toBe(bundle.files['lib/helper.py']);
		expect(restored.bundle.semanticsVersion).toBe(bundle.semanticsVersion);
		restored.setPublished({ definitionId: 'definition-synthetic', revision: 1 });
		expect(restored.bundle.files['main.py']).toBe(edited);
		expect(restored.dirty).toBe(false);
		reload.destroy();
	});

});

describe('workflow workspace run receipts', () => {
	it('resubmits an added operation from a reloaded tab under the receipt recorded before the lost reply', async () => {
		const first = harness();
		const receipts = new Map<string, WorkflowRunResponse>();
		const operations: string[] = [];
		let loseReply = true;
		first.deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: listedRun(runId),
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 3 },
			trace: [],
			pending: [],
			outstanding: outstanding(),
		});
		first.deps.runApi.addOperation = async (request) => {
			let response = receipts.get(request.requestId);
			if (!response) {
				operations.push(`${request.causeOperationId}->${request.actionId}`);
				response = { run: listedRun(request.runId, { journalVersion: 4 }) };
				receipts.set(request.requestId, response);
			}
			if (loseReply) {
				loseReply = false;
				throw new ApiError(503, 'Workflow storage is unavailable.', 'WORKFLOW_STORAGE_UNAVAILABLE');
			}
			return response;
		};
		first.workspace.setOwner('owner-a');
		const lost = first.workspace.openRun('run-a');
		await lost.refresh();
		expect(await lost.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(false);
		expect(lost.actionError).toMatchObject({ outcomeUnknown: true });
		first.workspace.destroy();

		const reloaded = new WorkflowWorkspace(first.deps);
		reloaded.restoreSurfaces([workflowRunSurface('run-a')]);
		reloaded.setOwner('owner-a');
		const session = reloaded.run('run-a');
		expect(session).not.toBe(lost);
		await session?.refresh();
		expect(await session?.addOperation('op-write', 'fix', { note: 'Synthetic' })).toBe(true);
		expect(operations).toEqual(['op-write->fix']);
		expect(receipts.size).toBe(1);
		expect(first.deps.runReceiptStorage.keys()).toEqual([]);
		reloaded.destroy();
	});

	it('does not carry an unconfirmed run receipt across signed-in owners', async () => {
		const { workspace, deps } = harness();
		deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: listedRun(runId),
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 3 },
			trace: [],
			pending: [],
			outstanding: outstanding(),
		});
		const requestIds: string[] = [];
		deps.runApi.addOperation = async (request) => {
			requestIds.push(request.requestId);
			throw new TypeError('network');
		};
		workspace.setOwner('owner-a');
		const session = workspace.openRun('run-a');
		await session.refresh();
		await session.addOperation('op-write', 'fix', {});
		expect(deps.runReceiptStorage.keys()).toHaveLength(1);
		workspace.setOwner('owner-b');
		expect(deps.runReceiptStorage.keys()).toEqual([]);
		const other = workspace.openRun('run-a');
		await other.refresh();
		await other.addOperation('op-write', 'fix', {});
		expect(requestIds[1]).not.toBe(requestIds[0]);
		workspace.destroy();
	});
});

describe('published revision start receipts', () => {
	const intent: WorkflowStartIntent = {
		target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
		maxLaunches: 3,
		previewDigest: 'sha256:preview',
		confirmBypass: false,
	};

	it('keeps one persisted receipt per owner, definition and revision', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const revisionOne = first.workspace.publishedStartReceipt('definition-a', 1);
		const revisionTwo = first.workspace.publishedStartReceipt('definition-a', 2);
		expect(first.workspace.publishedStartReceipt('definition-a', 1)).toBe(revisionOne);
		const claim = revisionOne.claim('["sha256:preview",false]', null, () => intent);
		if (!claim.ok) throw new Error('claim refused');
		revisionOne.settle(claim.receipt, new TypeError('Failed to fetch'));
		expect(revisionTwo.pending).toBeNull();
		const reloaded = new WorkflowWorkspace(first.deps);
		reloaded.setOwner('owner-a');
		const restored = reloaded.publishedStartReceipt('definition-a', 1);
		expect(restored.pending).toEqual(claim.receipt);
		reloaded.setOwner('owner-b');
		expect(first.receipts.size).toBe(0);
		expect(reloaded.publishedStartReceipt('definition-a', 1).pending).toBeNull();
	});
});
