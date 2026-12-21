import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowPublishRequest,
	WorkflowRun,
	WorkflowRunOriginKind,
	WorkflowRunDetail,
	WorkflowRunResponse,
	WorkflowRunsResponse,
	WorkflowSidebarResponse,
	WorkflowSidebarRun,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import type { WorkflowStartIntent } from '../launch/workflow-launch.svelte.js';
import { WorkflowWorkspace } from '../workflow-workspace.svelte.js';
import { outstanding, SYNTHETIC_DIGEST, validateResponse } from './workflow-fixtures.js';
import { workflowEditorSurface, workflowRunSurface } from '$lib/workspace/surface-types.js';
import { workflowWorkspaceHarness as harness } from './workflow-workspace-harness.js';

async function flushMicrotasks(): Promise<void> {
	for (let index = 0; index < 8; index += 1) await Promise.resolve();
}

function sidebarRun(runId: string): WorkflowSidebarRun {
	return {
		runId,
		executorId: 'local',
		projectPath: '/synthetic',
		isArchived: false,
		isPinned: false,
		childChatIds: [],
		ownedChatIds: [],
		name: `Synthetic ${runId}`,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-12-11T00:00:00Z',
		journalVersion: 1,
		attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
	};
}

function sidebarSnapshot(
	revision: number,
	runIds: readonly string[] = [],
): WorkflowSidebarResponse {
	return {
		revision,
		runs: runIds.map(sidebarRun),
		runIds: [...runIds],
		hasMoreTerminal: false,
		orders: { normal: [...runIds], archived: [], pinned: [] },
	};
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

function syntheticDefinition(
	definitionId = 'definition-synthetic',
	revision = 3,
): WorkflowDefinition {
	return {
		definitionId,
		name: 'Synthetic workflow',
		revision,
		bundleDigest: `sha256:${definitionId}-${revision}`,
	};
}

function syntheticBundle(content = 'workflow(name="Synthetic", run=run)\n'): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'workflow.py',
		files: { 'workflow.py': content, 'lib/helper.py': 'return {}\n' },
	};
}

const publishedIntent: WorkflowStartIntent = {
	target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
	maxLaunches: 3,
	previewDigest: 'sha256:preview',
	confirmBypass: false,
};

describe('workflow workspace authority lifecycle', () => {
	it('fences draft actions before the owner resolves without deleting stored drafts', () => {
		const first = harness();
		first.workspace.setOwner('owner-a');
		const draft = first.workspace.createDraft();
		draft.source.replaceContent('workflow(name="Stored synthetic", run=run)');
		first.workspace.persistAll();
		first.workspace.destroy();

		const reload = new WorkflowWorkspace(first.deps);
		const definition = syntheticDefinition();
		const bundle = syntheticBundle();
		expect(reload.ownerReady).toBe(false);
		expect(reload.ownerEpoch).toBe(0);
		expect(reload.saveEpoch).toBe(0);
		expect(() => reload.createDraft()).toThrow();
		expect(() =>
			reload.createManifestDraft({
				executorId: 'local',
				projectPath: '/synthetic',
				entry: 'workflow.py',
				helpers: [],
			}),
		).toThrow();
		expect(() => reload.createDraftFromDefinition(definition, bundle)).toThrow();
		expect(() => reload.createDraftFromDefinition(definition, bundle, true)).toThrow();
		expect(() => reload.createRestoreDraft(definition, bundle)).toThrow();
		expect(() => reload.importDraft(bundle)).toThrow();
		expect(reload.openDraft(draft.id)).toBeNull();
		expect(reload.duplicateDraft(draft.id)).toBeNull();
		expect(reload.removeClosedDraft(draft.id)).toBe(false);
		reload.setOwner(null);
		expect(reload.ownerReady).toBe(false);
		expect(reload.ownerEpoch).toBe(0);
		reload.restoreSurfaces([workflowEditorSurface(draft.id)]);
		expect(reload.draft(draft.id)).toBeNull();
		expect(first.drafts.has(draft.id)).toBe(true);

		reload.setOwner('owner-a');
		expect(reload.ownerReady).toBe(true);
		expect(reload.ownerEpoch).toBe(1);
		expect(reload.draft(draft.id)?.source.content).toBe('workflow(name="Stored synthetic", run=run)');
		expect(first.drafts.has(draft.id)).toBe(true);
		reload.destroy();
		expect(() => reload.createDraft()).toThrow();
		expect(reload.openDraft(draft.id)).toBeNull();
		expect(reload.duplicateDraft(draft.id)).toBeNull();
		expect(reload.removeClosedDraft(draft.id)).toBe(false);
	});

	it('fences a transient authority loss without purging drafts, runs or receipts', async () => {
		const { workspace, deps, drafts, views, receipts } = harness();
		const listRuns = vi.fn(async () => ({ runs: [listedRun('run-synthetic')] }));
		deps.listRuns = listRuns;
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		draft.source.replaceContent('workflow(name="Transient synthetic", run=run)');
		workspace.persistAll();
		workspace.restoreSurfaces([workflowRunSurface('run-synthetic')]);
		const run = workspace.run('run-synthetic');
		run?.traceView.select('op-1');
		const receipt = workspace.publishedStartReceipt('definition-synthetic', 1);
		const claim = receipt.claim('["sha256:preview",false]', null, () => publishedIntent);
		if (!claim.ok) throw new Error('Synthetic claim refused');
		const heads = workspace.saveHeads;
		const headsDispose = vi.spyOn(heads, 'dispose');
		const headsInvalidate = vi.spyOn(heads, 'invalidate');
		const epoch = workspace.ownerEpoch;
		const saveEpoch = workspace.saveEpoch;

		workspace.setOwner(null);
		expect(workspace.ownerReady).toBe(false);
		expect(workspace.ownerEpoch).toBe(epoch + 1);
		expect(workspace.saveEpoch).toBe(saveEpoch);
		expect(workspace.saveHeads).toBe(heads);
		expect(headsDispose).not.toHaveBeenCalled();
		expect(headsInvalidate).not.toHaveBeenCalled();
		expect(workspace.draft(draft.id)).toBe(draft);
		expect(workspace.run('run-synthetic')).toBe(run);
		expect(drafts.has(draft.id)).toBe(true);
		expect(views.has('run-synthetic')).toBe(true);
		expect(receipts.size).toBe(1);
		expect(() => workspace.createDraft()).toThrow();
		expect(() => workspace.createDraftFromDefinition(syntheticDefinition(), syntheticBundle())).toThrow();
		expect(() => workspace.createRestoreDraft(syntheticDefinition(), syntheticBundle())).toThrow();
		expect(workspace.openDraft(draft.id)).toBeNull();
		expect(workspace.duplicateDraft(draft.id)).toBeNull();
		expect(workspace.removeClosedDraft(draft.id)).toBe(false);
		await workspace.refreshRunList();
		expect(listRuns).not.toHaveBeenCalled();

		workspace.setOwner('owner-a');
		expect(workspace.ownerReady).toBe(true);
		expect(workspace.ownerEpoch).toBe(epoch + 2);
		expect(workspace.saveEpoch).toBe(saveEpoch + 1);
		expect(headsInvalidate).toHaveBeenCalledOnce();
		expect(workspace.saveHeads).toBe(heads);
		expect(workspace.draft(draft.id)).toBe(draft);
		expect(workspace.run('run-synthetic')).toBe(run);
		expect(drafts.has(draft.id)).toBe(true);
		expect(receipts.size).toBe(1);
		expect(workspace.openDraft(draft.id)).toBe(draft);
		expect(workspace.createDraft().id).not.toBe(draft.id);
		workspace.destroy();
	});

	it('purges all owner-scoped storage on verified logout and confirmed owner changes', () => {
		const { workspace, drafts, views, receipts } = harness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		workspace.restoreSurfaces([workflowRunSurface('run-synthetic')]);
		workspace.run('run-synthetic')?.traceView.select('op-1');
		const receipt = workspace.publishedStartReceipt('definition-synthetic', 1);
		const claim = receipt.claim('["sha256:preview",false]', null, () => publishedIntent);
		if (!claim.ok) throw new Error('Synthetic claim refused');
		const heads = workspace.saveHeads;
		const headsDispose = vi.spyOn(heads, 'dispose');
		const epoch = workspace.ownerEpoch;
		const saveEpoch = workspace.saveEpoch;

		workspace.setOwner(null, { verifiedLogout: true });
		expect(workspace.ownerReady).toBe(false);
		expect(workspace.ownerEpoch).toBe(epoch + 1);
		expect(workspace.saveEpoch).toBe(saveEpoch + 1);
		expect(workspace.draft(draft.id)).toBeNull();
		expect(workspace.run('run-synthetic')).toBeNull();
		expect(drafts.size).toBe(0);
		expect(views.size).toBe(0);
		expect(receipts.size).toBe(0);
		expect(headsDispose).toHaveBeenCalledOnce();
		expect(workspace.saveHeads).not.toBe(heads);
		expect(() => workspace.createDraft()).toThrow();

		workspace.setOwner('owner-a');
		const firstEpoch = workspace.ownerEpoch;
		const firstDraft = workspace.createDraft();
		workspace.restoreSurfaces([workflowRunSurface('run-synthetic')]);
		workspace.run('run-synthetic')?.traceView.select('op-1');
		const firstHeads = workspace.saveHeads;
		workspace.setOwner('owner-b');
		expect(workspace.ownerReady).toBe(true);
		expect(workspace.ownerEpoch).toBe(firstEpoch + 1);
		expect(workspace.draft(firstDraft.id)).toBeNull();
		expect(workspace.run('run-synthetic')).toBeNull();
		expect(drafts.size).toBe(0);
		expect(views.size).toBe(0);
		expect(workspace.saveHeads).not.toBe(firstHeads);
		const secondEpoch = workspace.ownerEpoch;
		workspace.setOwner('owner-a');
		expect(workspace.ownerEpoch).toBe(secondEpoch + 1);
		expect(workspace.draft(firstDraft.id)).toBeNull();
		expect(workspace.createDraft()).toBeDefined();
		workspace.destroy();
	});

	it('creates linked, unlinked copy and restore drafts only for the current owner', () => {
		const { workspace, deps, drafts } = harness();
		const publishDefinition = vi.fn(
			async (request: WorkflowPublishRequest): Promise<WorkflowDefinition> => ({
				definitionId: request.definitionId,
				name: request.name,
				revision: 1,
				bundleDigest: SYNTHETIC_DIGEST,
			}),
		);
		deps.publishDefinition = publishDefinition;
		workspace.setOwner('owner-a');
		const definition = syntheticDefinition();
		const bundle = syntheticBundle('workflow(name="Latest", run=run)\n');
		const linked = workspace.createDraftFromDefinition(definition, bundle);
		expect(linked.published).toEqual({
			definitionId: definition.definitionId,
			revision: definition.revision,
			bundleDigest: definition.bundleDigest,
		});
		expect(linked.title).toBe(definition.name);
		const copy = workspace.createDraftFromDefinition(definition, bundle, true);
		expect(copy.published).toBeNull();
		expect(copy.title).toBe(definition.name);
		expect(copy.id).not.toBe(linked.id);
		const earlier = syntheticBundle('workflow(name="Earlier", run=run)\n');
		const restore = workspace.createRestoreDraft(definition, earlier);
		expect(restore.published).toEqual({
			definitionId: definition.definitionId,
			revision: definition.revision,
			bundleDigest: definition.bundleDigest,
		});
		expect(restore.title).toBe(definition.name);
		expect(restore.source.content).toBe('workflow(name="Earlier", run=run)\n');
		expect(restore.helpers).toEqual({ 'lib/helper.py': 'return {}\n' });
		expect(restore.dirty).toBe(true);
		expect(restore.canSave).toBe(false);
		const stored = JSON.parse(drafts.get(restore.id)!);
		expect(stored).toMatchObject({
			ownerKey: 'owner-a',
			published: {
				definitionId: definition.definitionId,
				revision: definition.revision,
				bundleDigest: definition.bundleDigest,
			},
		});
		expect(stored.baseline).not.toBe(stored.content);
		const empty = workspace.createRestoreDraft(definition, {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'workflow.py',
			files: { 'workflow.py': '' },
		});
		expect(empty.source.content).toBe('');
		expect(empty.dirty).toBe(true);
		expect(publishDefinition).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('invalidates the definition catalog on saves, reconnection and ownership changes', () => {
		const { workspace } = harness();
		const initialHeads = workspace.saveHeads;
		const initialDispose = vi.spyOn(initialHeads, 'dispose');
		const initialRefresh = vi.spyOn(initialHeads, 'refresh').mockResolvedValue(null);
		const initialInvalidate = vi.spyOn(initialHeads, 'invalidate');
		const definition = syntheticDefinition('definition-a', 1);
		workspace.noteDefinitionSaved(definition);
		workspace.invalidateDefinitionCatalog();
		expect(workspace.saveEpoch).toBe(0);
		expect(initialRefresh).not.toHaveBeenCalled();
		expect(initialInvalidate).not.toHaveBeenCalled();

		workspace.setOwner('owner-a');
		expect(workspace.ownerEpoch).toBe(1);
		expect(workspace.saveEpoch).toBe(1);
		expect(initialDispose).toHaveBeenCalledOnce();
		const heads = workspace.saveHeads;
		expect(heads).not.toBe(initialHeads);
		const refresh = vi.spyOn(heads, 'refresh').mockImplementation(async () => {
			expect(heads.status('definition-a', 1)).toBe('current');
			return null;
		});
		const prime = vi.spyOn(heads, 'prime');
		const invalidate = vi.spyOn(heads, 'invalidate');
		workspace.noteDefinitionSaved(definition);
		expect(workspace.saveEpoch).toBe(2);
		expect(prime).toHaveBeenCalledWith([definition]);
		expect(refresh).toHaveBeenCalledWith('definition-a');
		workspace.invalidateDefinitionCatalog();
		expect(workspace.saveEpoch).toBe(3);
		expect(invalidate).toHaveBeenCalledOnce();
		workspace.resumeRequests();
		expect(workspace.saveEpoch).toBe(4);
		expect(invalidate).toHaveBeenCalledTimes(2);
		workspace.destroy();
		expect(workspace.saveEpoch).toBe(4);
	});

	it('notifies the catalog only for current saves and fences stale save completions', async () => {
		const { workspace, deps } = harness();
		deps.validationDelayMs = 0;
		deps.validate = async (request) => validateResponse({ draftRevision: request.draftRevision });
		const pending = Promise.withResolvers<WorkflowDefinition>();
		let captured: WorkflowPublishRequest | undefined;
		deps.publishDefinition = vi.fn((request: WorkflowPublishRequest) => {
			captured = request;
			return pending.promise;
		});
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		await vi.waitFor(() => expect(draft.canSave).toBe(true));
		const refresh = vi.spyOn(workspace.saveHeads, 'refresh').mockResolvedValue(null);
		const prime = vi.spyOn(workspace.saveHeads, 'prime');
		const saveEpoch = workspace.saveEpoch;
		const saving = draft.saveDefinition('Synthetic review', true);
		await vi.waitFor(() => expect(captured).toBeDefined());
		const saved: WorkflowDefinition = {
			definitionId: captured!.definitionId,
			name: captured!.name,
			revision: 1,
			bundleDigest: SYNTHETIC_DIGEST,
		};
		workspace.setOwner(null);
		pending.resolve(saved);
		expect(await saving).toEqual({ ok: true, definition: saved, current: false });
		expect(workspace.saveEpoch).toBe(saveEpoch);
		expect(prime).not.toHaveBeenCalled();
		expect(refresh).not.toHaveBeenCalled();

		workspace.setOwner('owner-a');
		expect(workspace.draft(draft.id)).toBe(draft);
		await vi.waitFor(() => expect(draft.canSave).toBe(true));
		const savedEpoch = workspace.saveEpoch;
		deps.publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => ({
			definitionId: request.definitionId,
			name: request.name,
			revision: 1,
			bundleDigest: SYNTHETIC_DIGEST,
		}));
		const result = await draft.saveDefinition('Synthetic review', true);
		expect(result).toMatchObject({ ok: true, current: true });
		if (!result.ok) throw new Error('Expected save success');
		expect(workspace.saveEpoch).toBe(savedEpoch + 1);
		expect(prime).toHaveBeenCalledWith([result.definition]);
		expect(refresh).toHaveBeenCalledWith(result.definition.definitionId);
		workspace.destroy();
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
			launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
			launchBudget: { maxLaunches: 3 },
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
	const listRuns = vi.fn(async (
		cursor: string | undefined,
		_signal: AbortSignal,
		_origin?: WorkflowRunOriginKind,
	): Promise<WorkflowRunsResponse> => {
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

	it('ignores a late run list reply from a previous owner epoch', async () => {
		const { workspace, deps } = harness();
		const held = Promise.withResolvers<WorkflowRunsResponse>();
		let first = true;
		const listRuns = vi.fn((_cursor: string | undefined, _signal: AbortSignal) => {
			if (first) {
				first = false;
				return held.promise;
			}
			return Promise.resolve({ runs: [listedRun('run-new')] });
		});
		deps.listRuns = listRuns;
		workspace.setOwner('owner-a');
		const pending = workspace.refreshRunList();
		workspace.setOwner('owner-b');
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		held.resolve({ runs: [listedRun('run-stale')] });
		await pending;
		expect(workspace.runList.map((run) => run.runId)).toEqual(['run-new']);
		expect(listRuns).toHaveBeenCalledTimes(2);
		workspace.destroy();
	});

	it('keeps an older page navigable after its last run is archived and shows the latest page after a start', async () => {
		const { workspace, deps } = harness();
		const server = runListServer(101, 100);
		deps.listRuns = server.listRuns;
		deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: server.state.runs.find((run) => run.runId === runId) ?? listedRun(runId),
			inputs: {},
			launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
			launchBudget: { maxLaunches: 3 },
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

	it('creates independent starter drafts without opening a run', () => {
		const { workspace } = harness();
		workspace.setOwner('owner-a');
		const draft = workspace.createDraft();
		const original = draft.bundle;
		draft.scenario.setInput('topic', 'edited');
		draft.source.replaceContent('return {}');
		const next = workspace.createDraft();
		expect(next.id).not.toBe(draft.id);
		expect(next.bundle).toEqual(original);
		expect(next.scenario.inputs.topic).not.toBe('edited');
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
			semanticsVersion: 'garcon-workflows/4 monty-1.7.0' as const,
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
			launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
			launchBudget: { maxLaunches: 3 },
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
			launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
			launchBudget: { maxLaunches: 3 },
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

describe('workflow workspace sidebar lifecycle', () => {
	it('delegates owner changes, transient loss and confirmed logout to the sidebar', async () => {
		const reads: {
			readonly signal: AbortSignal;
			resolve: (value: WorkflowSidebarResponse) => void;
		}[] = [];
		const readSidebar = vi.fn(
			(signal: AbortSignal) =>
				new Promise<WorkflowSidebarResponse>((resolve) => reads.push({ signal, resolve })),
		);
		const { workspace } = harness({ readSidebar });
		workspace.setOwner('owner-a');
		workspace.sidebar.setVisible(true);
		workspace.sidebar.setConnected(true);
		expect(readSidebar).toHaveBeenCalledTimes(1);
		const initial = sidebarSnapshot(5, ['run-a']);
		reads[0].resolve(initial);
		await vi.waitFor(() => expect(workspace.sidebar.snapshot).toEqual(initial));
		expect(workspace.sidebar.stale).toBe(false);
		const published = workspace.sidebar.snapshot;

		workspace.setOwner(null);
		expect(workspace.ownerReady).toBe(false);
		expect(workspace.sidebar.snapshot).toBe(published);
		expect(workspace.sidebar.stale).toBe(true);
		expect(readSidebar).toHaveBeenCalledTimes(1);

		workspace.setOwner('owner-a');
		workspace.sidebar.setConnected(true);
		expect(readSidebar).toHaveBeenCalledTimes(2);
		const refreshed = sidebarSnapshot(6, ['run-a']);
		reads[1].resolve(refreshed);
		await vi.waitFor(() => expect(workspace.sidebar.snapshot).toEqual(refreshed));
		expect(workspace.sidebar.snapshot).not.toBe(published);
		expect(workspace.sidebar.stale).toBe(false);

		const generation = workspace.sidebar.generation;
		workspace.setOwner('owner-b');
		expect(workspace.sidebar.snapshot).toBeNull();
		expect(workspace.sidebar.generation).toBe(generation + 1);
		expect(readSidebar).toHaveBeenCalledTimes(3);
		const replacement = sidebarSnapshot(2, ['run-b']);
		reads[2].resolve(replacement);
		await vi.waitFor(() => expect(workspace.sidebar.snapshot).toEqual(replacement));

		const nextGeneration = workspace.sidebar.generation;
		workspace.setOwner(null, { verifiedLogout: true });
		expect(workspace.sidebar.snapshot).toBeNull();
		expect(workspace.sidebar.generation).toBe(nextGeneration + 1);
		expect(workspace.sidebar.stale).toBe(false);
		workspace.destroy();
	});

	it('coalesces workflow invalidations into the sidebar and visible Library page without resetting drafts', async () => {
		vi.useFakeTimers();
		let sidebarRevision = 1;
		const readSidebar = vi.fn(async (): Promise<WorkflowSidebarResponse> =>
			sidebarSnapshot(sidebarRevision, ['run-a']),
		);
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			const draft = workspace.createDraft();
			draft.source.replaceContent('workflow(name="Kept draft", run=run)');
			workspace.persistAll();
			const ownerEpoch = workspace.ownerEpoch;
			const saveEpoch = workspace.saveEpoch;
			const invalidateHeads = vi.spyOn(workspace.saveHeads, 'invalidate');
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(readSidebar).toHaveBeenCalledTimes(1);
			expect(workspace.sidebar.snapshot?.revision).toBe(1);

			await workspace.refreshRunList();
			await workspace.showOlderRuns();
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			expect(workspace.hasNewerRuns).toBe(true);
			const pageCursor = server.listRuns.mock.calls.at(-1)?.[0];
			expect(pageCursor).toBe('run-099');
			server.listRuns.mockClear();

			workspace.setLibraryVisible(true);
			sidebarRevision = 4;
			workspace.invalidate(2);
			workspace.invalidate(3);
			workspace.invalidate(4);
			expect(server.listRuns).not.toHaveBeenCalled();
			expect(readSidebar).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(99);
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.draft(draft.id)).toBe(draft);
			expect(draft.source.content).toBe('workflow(name="Kept draft", run=run)');
			expect(workspace.ownerEpoch).toBe(ownerEpoch);
			expect(workspace.saveEpoch).toBe(saveEpoch);
			expect(invalidateHeads).not.toHaveBeenCalled();
			expect(markStale).toHaveBeenCalledTimes(3);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(4);
			expect(workspace.sidebar.stale).toBe(false);
			server.listRuns.mockClear();
			workspace.invalidate(4);
			workspace.invalidate(3);
			await vi.advanceTimersByTimeAsync(200);
			expect(server.listRuns).not.toHaveBeenCalled();
			expect(readSidebar).toHaveBeenCalledTimes(2);
			expect(markStale).toHaveBeenCalledTimes(3);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('defers hidden Library updates and refreshes the current cursor on reveal', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			await workspace.refreshRunList();
			await workspace.showOlderRuns();
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			server.listRuns.mockClear();

			workspace.setLibraryVisible(false);
			workspace.invalidate(2);
			await vi.advanceTimersByTimeAsync(1_000);
			expect(server.listRuns).not.toHaveBeenCalled();

			workspace.setLibraryVisible(true);
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			expect(workspace.hasNewerRuns).toBe(true);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('refreshes a visible Library page even when the sidebar snapshot already covers the hint', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(5, ['run-a']));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(5);
			expect(workspace.sidebar.stale).toBe(false);

			await workspace.refreshRunList();
			await workspace.showOlderRuns();
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			expect(workspace.hasNewerRuns).toBe(true);
			expect(server.listRuns.mock.calls.at(-1)?.[0]).toBe('run-099');
			server.listRuns.mockClear();
			workspace.setLibraryVisible(true);
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');

			workspace.invalidate(5);
			expect(markStale).toHaveBeenCalledTimes(1);
			expect(readSidebar).toHaveBeenCalledTimes(1);
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.sidebar.snapshot?.revision).toBe(5);

			workspace.invalidate(5);
			workspace.invalidate(4);
			expect(markStale).toHaveBeenCalledTimes(1);
			await vi.advanceTimersByTimeAsync(200);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(readSidebar).toHaveBeenCalledTimes(1);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('resets invalidation deduplication on a new sidebar connection generation', async () => {
		vi.useFakeTimers();
		let sidebarRevision = 5;
		const readSidebar = vi.fn(async () => sidebarSnapshot(sidebarRevision));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			workspace.setLibraryVisible(true);
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');
			workspace.invalidate(5);
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(markStale).toHaveBeenCalledTimes(1);
			server.listRuns.mockClear();

			sidebarRevision = 2;
			workspace.sidebar.setConnected(false);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(2);
			workspace.invalidate(2);
			expect(markStale).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			workspace.invalidate(2);
			expect(markStale).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('deduplicates pending invalidations and marks heads stale only for new invalidation revisions', async () => {
		vi.useFakeTimers();
		const pending = Promise.withResolvers<WorkflowSidebarResponse>();
		const readSidebar = vi.fn(() => pending.promise);
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			expect(readSidebar).toHaveBeenCalledTimes(1);
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');
			workspace.setLibraryVisible(true);
			server.listRuns.mockClear();
			workspace.invalidate(5);
			workspace.invalidate(5);
			workspace.invalidate(4);
			expect(markStale).toHaveBeenCalledTimes(1);
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			workspace.invalidate(5);
			workspace.invalidate(6);
			expect(markStale).toHaveBeenCalledTimes(2);
			pending.resolve(sidebarSnapshot(6));
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(6);
			workspace.invalidate(6);
			expect(markStale).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(2);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('refreshes the visible Library current page with its origin and cursor', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const server = runListServer(150, 120);
		const listRuns = vi.fn(
			(cursor: string | undefined, signal: AbortSignal, _origin?: WorkflowRunOriginKind) =>
				server.listRuns(cursor, signal),
		);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = listRuns;
		try {
			workspace.setOwner('owner-a');
			await workspace.setRunOrigin('schedule');
			await workspace.showOlderRuns();
			expect(workspace.runOrigin).toBe('schedule');
			expect(workspace.hasNewerRuns).toBe(true);
			expect(listRuns.mock.calls.at(-1)?.[0]).toBe('run-099');
			listRuns.mockClear();

			workspace.setLibraryVisible(true);
			workspace.invalidate(2);
			await vi.advanceTimersByTimeAsync(100);
			expect(listRuns).toHaveBeenCalledTimes(1);
			expect(listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(listRuns.mock.calls[0]?.[2]).toBe('schedule');
			expect(workspace.runOrigin).toBe('schedule');
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('refreshes the visible Library current page after reconnect with its cursor and origin', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.setLibraryVisible(true);
			await workspace.setRunOrigin('schedule');
			await workspace.showOlderRuns();
			expect(workspace.runList).toHaveLength(50);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.runOrigin).toBe('schedule');
			expect(server.listRuns.mock.calls.at(-1)?.[0]).toBe('run-099');
			server.listRuns.mockClear();

			server.state.runs = server.state.runs.map((run) =>
				run.runId === 'run-120' ? { ...run, archived: true, journalVersion: 4 } : run,
			);
			workspace.invalidateRunList();
			workspace.invalidateRunList();
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(99);
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(server.listRuns.mock.calls[0]?.[2]).toBe('schedule');
			expect(workspace.runOrigin).toBe('schedule');
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.runList).toHaveLength(49);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(false);
			expect(workspace.runList.some((run) => run.runId === 'run-100')).toBe(true);
			expect(workspace.runList.some((run) => run.runId === 'run-000')).toBe(false);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('preserves reconnect dirtiness while the Library is hidden and refreshes once on reveal', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.setLibraryVisible(true);
			await workspace.refreshRunList();
			await workspace.showOlderRuns();
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(true);
			workspace.setLibraryVisible(false);
			server.listRuns.mockClear();

			server.state.runs = server.state.runs.map((run) =>
				run.runId === 'run-120' ? { ...run, archived: true, journalVersion: 4 } : run,
			);
			workspace.invalidateRunList();
			await vi.advanceTimersByTimeAsync(1_000);
			expect(server.listRuns).not.toHaveBeenCalled();

			workspace.setLibraryVisible(true);
			expect(server.listRuns).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(workspace.hasNewerRuns).toBe(true);
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(false);
			expect(workspace.runList.some((run) => run.runId === 'run-100')).toBe(true);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('coalesces reconnect and invalidation refreshes without duplicate requests', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const server = runListServer(150, 120);
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = server.listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.setLibraryVisible(true);
			await workspace.refreshRunList();
			await workspace.showOlderRuns();
			server.listRuns.mockClear();

			server.state.runs = server.state.runs.map((run) =>
				run.runId === 'run-120' ? { ...run, archived: true, journalVersion: 4 } : run,
			);
			workspace.invalidateRunList();
			workspace.invalidate(5);
			workspace.invalidate(5);
			workspace.invalidate(4);
			workspace.invalidateRunList();
			await vi.advanceTimersByTimeAsync(100);
			expect(server.listRuns).toHaveBeenCalledTimes(1);
			expect(server.listRuns.mock.calls[0]?.[0]).toBe('run-099');
			expect(workspace.runList.some((run) => run.runId === 'run-120')).toBe(false);

			workspace.invalidate(5);
			workspace.invalidateRunList();
			await vi.advanceTimersByTimeAsync(200);
			expect(server.listRuns).toHaveBeenCalledTimes(2);
			expect(server.listRuns.mock.calls[1]?.[0]).toBe('run-099');
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('fences pending reconnect refresh results on authority loss and refreshes after restore', async () => {
		vi.useFakeTimers();
		const replies: PromiseWithResolvers<WorkflowRunsResponse>[] = [];
		const signals: AbortSignal[] = [];
		const listRuns = vi.fn((_cursor: string | undefined, signal: AbortSignal) => {
			signals.push(signal);
			const reply = Promise.withResolvers<WorkflowRunsResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const { workspace, deps } = harness({ readSidebar: async () => sidebarSnapshot(1) });
		deps.listRuns = listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.setLibraryVisible(true);
			const initial = workspace.refreshRunList();
			replies[0].resolve({ runs: [listedRun('run-a')] });
			await initial;
			workspace.invalidateRunList();
			await vi.advanceTimersByTimeAsync(100);
			expect(listRuns).toHaveBeenCalledTimes(2);

			workspace.setOwner(null);
			expect(signals[1].aborted).toBe(true);
			replies[1].resolve({ runs: [listedRun('run-stale')] });
			await flushMicrotasks();
			expect(workspace.runList.map((run) => run.runId)).toEqual(['run-a']);
			expect(workspace.runListLoading).toBe(false);

			workspace.setOwner('owner-a');
			await vi.advanceTimersByTimeAsync(100);
			expect(listRuns).toHaveBeenCalledTimes(3);
			replies[2].resolve({ runs: [listedRun('run-fresh')] });
			await flushMicrotasks();
			expect(workspace.runList.map((run) => run.runId)).toEqual(['run-fresh']);
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});

	it('disposes the sidebar and cancels coalesced Library refresh on destroy', async () => {
		vi.useFakeTimers();
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const listRuns = vi.fn(async () => ({ runs: [listedRun('run-a')] }));
		const { workspace, deps } = harness({ readSidebar });
		deps.listRuns = listRuns;
		try {
			workspace.setOwner('owner-a');
			workspace.setLibraryVisible(true);
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(readSidebar).toHaveBeenCalledTimes(1);
			const dispose = vi.spyOn(workspace.sidebar, 'dispose');
			workspace.invalidate(2);
			expect(listRuns).not.toHaveBeenCalled();
			workspace.destroy();
			expect(dispose).toHaveBeenCalledOnce();
			expect(workspace.sidebar.snapshot).toBeNull();
			await vi.advanceTimersByTimeAsync(1_000);
			expect(listRuns).not.toHaveBeenCalled();
		} finally {
			workspace.destroy();
			vi.useRealTimers();
		}
	});
});
