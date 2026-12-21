import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowPublishRequest,
	WorkflowRun,
	WorkflowRunDetail,
	WorkflowRunResponse,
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

	it('fences a transient authority loss without purging drafts, runs or receipts', () => {
		const { workspace, drafts, views, receipts } = harness();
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

	it('coalesces workflow invalidations into the sidebar without resetting drafts', async () => {
		let sidebarRevision = 1;
		const readSidebar = vi.fn(async (): Promise<WorkflowSidebarResponse> =>
			sidebarSnapshot(sidebarRevision, ['run-a']),
		);
		const { workspace } = harness({ readSidebar });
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

			sidebarRevision = 4;
			workspace.invalidate(2);
			workspace.invalidate(3);
			workspace.invalidate(4);
			expect(readSidebar).toHaveBeenCalledTimes(2);
			expect(workspace.draft(draft.id)).toBe(draft);
			expect(draft.source.content).toBe('workflow(name="Kept draft", run=run)');
			expect(workspace.ownerEpoch).toBe(ownerEpoch);
			expect(workspace.saveEpoch).toBe(saveEpoch);
			expect(invalidateHeads).not.toHaveBeenCalled();
			expect(markStale).toHaveBeenCalledTimes(3);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(4);
			expect(workspace.sidebar.stale).toBe(false);
			workspace.invalidate(4);
			workspace.invalidate(3);
			expect(readSidebar).toHaveBeenCalledTimes(2);
			expect(markStale).toHaveBeenCalledTimes(3);
		} finally {
			workspace.destroy();
		}
	});

	it('marks save heads stale even when the sidebar snapshot already covers the hint', async () => {
		const readSidebar = vi.fn(async () => sidebarSnapshot(5, ['run-a']));
		const { workspace } = harness({ readSidebar });
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(5);
			expect(workspace.sidebar.stale).toBe(false);

			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');

			workspace.invalidate(5);
			expect(markStale).toHaveBeenCalledTimes(1);
			expect(readSidebar).toHaveBeenCalledTimes(1);
			expect(workspace.sidebar.snapshot?.revision).toBe(5);

			workspace.invalidate(5);
			workspace.invalidate(4);
			expect(markStale).toHaveBeenCalledTimes(1);
			expect(readSidebar).toHaveBeenCalledTimes(1);
		} finally {
			workspace.destroy();
		}
	});

	it('resets invalidation deduplication on a new sidebar connection generation', async () => {
		let sidebarRevision = 5;
		const readSidebar = vi.fn(async () => sidebarSnapshot(sidebarRevision));
		const { workspace } = harness({ readSidebar });
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');
			workspace.invalidate(5);
			expect(markStale).toHaveBeenCalledTimes(1);

			sidebarRevision = 2;
			workspace.sidebar.setConnected(false);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(2);
			workspace.invalidate(2);
			expect(markStale).toHaveBeenCalledTimes(2);
			workspace.invalidate(2);
			expect(markStale).toHaveBeenCalledTimes(2);
		} finally {
			workspace.destroy();
		}
	});

	it('deduplicates pending invalidations and marks heads stale only for new invalidation revisions', async () => {
		const pending = Promise.withResolvers<WorkflowSidebarResponse>();
		const readSidebar = vi.fn(() => pending.promise);
		const { workspace } = harness({ readSidebar });
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			expect(readSidebar).toHaveBeenCalledTimes(1);
			const markStale = vi.spyOn(workspace.saveHeads, 'markStale');
			workspace.invalidate(5);
			workspace.invalidate(5);
			workspace.invalidate(4);
			expect(markStale).toHaveBeenCalledTimes(1);
			workspace.invalidate(5);
			workspace.invalidate(6);
			expect(markStale).toHaveBeenCalledTimes(2);
			pending.resolve(sidebarSnapshot(6));
			await flushMicrotasks();
			expect(workspace.sidebar.snapshot?.revision).toBe(6);
			workspace.invalidate(6);
			expect(markStale).toHaveBeenCalledTimes(2);
		} finally {
			workspace.destroy();
		}
	});

	it('disposes the sidebar on destroy', async () => {
		const readSidebar = vi.fn(async () => sidebarSnapshot(1));
		const { workspace } = harness({ readSidebar });
		try {
			workspace.setOwner('owner-a');
			workspace.sidebar.setVisible(true);
			workspace.sidebar.setConnected(true);
			await flushMicrotasks();
			expect(readSidebar).toHaveBeenCalledTimes(1);
			const dispose = vi.spyOn(workspace.sidebar, 'dispose');
			workspace.invalidate(2);
			workspace.destroy();
			expect(dispose).toHaveBeenCalledOnce();
			expect(workspace.sidebar.snapshot).toBeNull();
		} finally {
			workspace.destroy();
		}
	});
});
