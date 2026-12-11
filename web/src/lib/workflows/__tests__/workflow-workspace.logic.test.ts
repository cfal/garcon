import { describe, expect, it, vi } from 'vitest';
import type { WorkflowRun, WorkflowRunDetail, WorkflowRunResponse } from '$shared/workflow-types';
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
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return true;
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
		draft.source.replaceContent('return workflow { name = "Private draft" }');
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
		const listRuns = vi.fn(async () => [listedRun('run-a'), listedRun('run-b')]);
		deps.listRuns = listRuns;
		deps.runApi.getRun = async (runId): Promise<WorkflowRunDetail> => ({
			run: listedRun(runId),
			inputs: {},
			budget: { launchesUsed: 0, maxLaunches: 3 },
			trace: [],
			pending: [],
			outstanding: outstanding(),
		});
		deps.runApi.stop = async (request) => ({ run: listedRun(request.runId, { status: 'stopped', journalVersion: 4 }) });
		deps.runApi.archive = async (request) => ({
			run: listedRun(request.runId, { status: 'stopped', archived: true, journalVersion: 4 }),
		});
		workspace.setOwner('owner-a');
		await workspace.refreshRunList();
		const session = workspace.openRun('run-a');
		await session.refresh();
		expect(await session.stop()).toBe(true);
		expect(workspace.runList.map((run) => [run.runId, run.status])).toEqual([
			['run-a', 'stopped'],
			['run-b', 'running'],
		]);
		expect(await session.archive()).toBe(true);
		expect(workspace.runList.map((run) => run.runId)).toEqual(['run-b']);
		expect(listRuns).toHaveBeenCalledTimes(1);
		workspace.destroy();
	});
});

describe('workflow source import', () => {
	it('creates a new local draft with only the imported source', () => {
		const { workspace, drafts } = harness();
		workspace.setOwner('owner-a');
		const existing = workspace.createDraft();
		const bundle = {
			entry: 'flows/main.lua',
			files: {
				'flows/main.lua': 'return workflow { name = "Imported synthetic" }\n',
				'flows/lib/helper.lua': '﻿-- helper\r\nreturn {}\r\n',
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
			entry: 'main.lua',
			files: {
				'main.lua': '-- synthetic entry\r\nreturn workflow { name = "Imported CRLF" }\r\n',
				'lib/helper.lua': 'return {}\r\n',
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

		const edited = '-- synthetic entry\r\nreturn workflow { name = "Edited CRLF" }\r\n';
		restored.source.replaceContent(edited);
		expect(restored.bundle.files['main.lua']).toBe(edited);
		expect(restored.bundle.files['lib/helper.lua']).toBe(bundle.files['lib/helper.lua']);
		restored.setPublished({ definitionId: 'definition-synthetic', revision: 1 });
		expect(restored.bundle.files['main.lua']).toBe(edited);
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
		deps.runApi.stop = async (request) => {
			requestIds.push(request.requestId);
			throw new TypeError('network');
		};
		workspace.setOwner('owner-a');
		const session = workspace.openRun('run-a');
		await session.refresh();
		await session.stop();
		expect(deps.runReceiptStorage.keys()).toHaveLength(1);
		workspace.setOwner('owner-b');
		expect(deps.runReceiptStorage.keys()).toEqual([]);
		const other = workspace.openRun('run-a');
		await other.refresh();
		await other.stop();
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
