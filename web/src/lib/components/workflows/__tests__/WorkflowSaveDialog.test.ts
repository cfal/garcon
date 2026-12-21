import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowPublishRequest,
} from '$shared/workflow-types';
import { ApiError } from '$lib/api/client.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '$lib/workflows/drafts/workflow-draft-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { SYNTHETIC_DIGEST, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import WorkflowSaveDialogTestHost from './WorkflowSaveDialogTestHost.svelte';

const api = vi.hoisted(() => ({
	bundles: new Map<string, { bundleDigest: string; bundle: WorkflowBundle }>(),
	details: new Map<
		string,
		{
			definition: WorkflowDefinition;
			revisions: WorkflowDefinition[];
		}
	>(),
	detailCalls: [] as { id: string; cursor: string | undefined; signaled: boolean }[],
}));

vi.mock('$lib/api/workflows.js', () => ({
	getWorkflowBundle: async (digest: string) => {
		const response = api.bundles.get(digest);
		if (!response) throw new Error(`missing bundle ${digest}`);
		return response;
	},
	getWorkflowDefinition: async (id: string, cursor: string | undefined, signal: AbortSignal) => {
		api.detailCalls.push({ id, cursor, signaled: Boolean(signal) });
		const response = api.details.get(id);
		if (!response) throw new Error(`missing definition ${id}`);
		return response;
	},
	listWorkflowDefinitions: async () => ({ definitions: [] }),
	getWorkflowSidebar: async () => ({ revision: 0, runs: [], hasMoreTerminal: false }),
	validateWorkflow: async () => {
		throw new Error('unexpected workflow validation request');
	},
}));

const BASE_DEFINITION: WorkflowDefinition = {
	definitionId: 'definition-synthetic',
	name: 'Synthetic workflow',
	revision: 2,
	bundleDigest: 'sha256:base',
};
const BASE_BUNDLE: WorkflowBundle = {
	semanticsVersion: WORKFLOW_SEMANTICS,
	entry: 'workflow.py',
	files: { 'workflow.py': 'step = 1\n' },
};

beforeEach(() => {
	api.bundles.clear();
	api.details.clear();
	api.detailCalls.length = 0;
});

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

type Publish = (request: WorkflowPublishRequest) => Promise<WorkflowDefinition>;

function createWorkspace(
	publishDefinition: Publish,
	receiptStorage = new MemoryIntentReceiptStorage(),
) {
	const drafts = new Map<string, string>();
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
	const workspace = new WorkflowWorkspace({
		validate: async (request) => validateResponse({ draftRevision: request.draftRevision }),
		simulate: never,
		publishDefinition,
		loadEditorRuntime: never,
		draftStorage,
		receiptStorage,
		runReceiptStorage: memoryRunReceiptStorage(),
		runViewStorage: {
			read: () => null,
			write: () => undefined,
			remove: () => undefined,
			removeAll: () => undefined,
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
		editorSettings: () => ({ wordWrap: false, showLineNumbers: true, fontSize: 12 }),
		validationDelayMs: 0,
		persistDelayMs: 0,
	});
	workspace.setOwner('owner');
	return { workspace, receiptStorage };
}

function linkedSession(workspace: WorkflowWorkspace) {
	const session = workspace.createDraftFromDefinition(BASE_DEFINITION, BASE_BUNDLE);
	session.source.replaceContent('step = 2\n');
	return session;
}

function committingPublisher(failures: unknown[] = []) {
	const committed = new Map<string, WorkflowDefinition>();
	const requests: WorkflowPublishRequest[] = [];
	const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => {
		requests.push(request);
		if (!committed.has(request.requestId)) {
			committed.set(request.requestId, {
				definitionId: request.definitionId,
				revision: (request.expectedRevision ?? 0) + 1,
				name: request.name,
				bundleDigest: SYNTHETIC_DIGEST,
			});
		}
		const failure = failures.shift();
		if (failure) throw failure;
		return committed.get(request.requestId)!;
	});
	return { committed, requests, publishDefinition };
}

function manualPublisher() {
	const pending: {
		request: WorkflowPublishRequest;
		resolve: () => void;
		reject: (error: unknown) => void;
	}[] = [];
	const publishDefinition = vi.fn(
		(request: WorkflowPublishRequest) =>
			new Promise<WorkflowDefinition>((resolve, reject) => {
				pending.push({
					request,
					resolve: () =>
						resolve({
							definitionId: request.definitionId,
							revision: (request.expectedRevision ?? 0) + 1,
							name: request.name,
							bundleDigest: SYNTHETIC_DIGEST,
						}),
					reject,
				});
			}),
	);
	return { pending, publishDefinition };
}

function element(selector: string): HTMLElement {
	const found = document.querySelector<HTMLElement>(selector);
	if (!found) throw new Error(`missing ${selector}`);
	return found;
}

async function open(
	workspace: WorkflowWorkspace,
	session: ReturnType<typeof linkedSession>,
	options: { asCopy?: boolean } = {},
) {
	const onclose = vi.fn();
	const onsaved = vi.fn();
	render(WorkflowSaveDialogTestHost, {
		workflows: workspace,
		session,
		...options,
		onclose,
		onsaved,
	});
	await waitFor(() => expect(session.canSave).toBe(true));
	await screen.findByRole('dialog', { name: 'Save workflow' });
	return { onclose, onsaved };
}

function nameInput(): HTMLInputElement {
	return screen.getByLabelText('Name') as HTMLInputElement;
}

describe('WorkflowSaveDialog', () => {
	it('saves the named bundle against the linked definition and reports completion', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		expect(nameInput().value).toBe('Synthetic workflow');
		expect(element('[data-workflow-save-scope]').textContent).toContain('Saves a new version');
		await fireEvent.input(nameInput(), { target: { value: '  Synthetic review  ' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
		expect(server.requests).toHaveLength(1);
		expect(server.requests[0]).toMatchObject({
			definitionId: 'definition-synthetic',
			expectedRevision: 2,
			name: 'Synthetic review',
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'workflow.py',
				files: { 'workflow.py': 'step = 2\n' },
			},
		});
		expect(onsaved).toHaveBeenCalledWith(
			expect.objectContaining({ definitionId: 'definition-synthetic', revision: 3 }),
			true,
		);
		expect(onclose).toHaveBeenCalled();
	});

	it('shows the source diff against the pinned base save without saving', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		api.bundles.set('sha256:base', { bundleDigest: 'sha256:base', bundle: BASE_BUNDLE });
		await open(workspace, session);
		await fireEvent.click(screen.getByText('Source changes'));
		await waitFor(
			() => {
				expect(screen.getByLabelText('Previous').textContent).toContain('step = 1');
				expect(screen.getByLabelText('Current').textContent).toContain('step = 2');
			},
			{ timeout: 5000 },
		);
		expect(server.publishDefinition).not.toHaveBeenCalled();
	});

	it('saves an explicit copy with a fresh definition and copy scope', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		expect(element('[data-workflow-save-copy]')).toHaveProperty('checked', false);
		await fireEvent.click(element('[data-workflow-save-copy]'));
		expect(element('[data-workflow-save-copy]')).toHaveProperty('checked', true);
		expect(element('[data-workflow-save-scope]').textContent).toContain('Saves a separate copy');
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
		expect(server.requests).toHaveLength(1);
		expect(server.requests[0].expectedRevision).toBeUndefined();
		expect(server.requests[0].definitionId).not.toBe('definition-synthetic');
		expect(onsaved).toHaveBeenCalledWith(
			expect.objectContaining({ definitionId: server.requests[0].definitionId }),
			true,
		);
		expect(onclose).toHaveBeenCalled();
	});

	it('starts in copy mode when opened as a copy', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		await open(workspace, session, { asCopy: true });
		expect(element('[data-workflow-save-copy]')).toHaveProperty('checked', true);
		expect(element('[data-workflow-save-scope]').textContent).toContain('Saves a separate copy');
	});

	it('prompts for a missing name and first-save scope for an unlinked draft', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = workspace.createDraft();
		await open(workspace, session);
		expect(nameInput().value).toBe('');
		expect(element('[data-workflow-save-name-required]').textContent).toContain('Enter a name');
		expect(element('[data-workflow-save-scope]').textContent).toContain('First save creates');
		expect(element('[data-workflow-save-submit]')).toHaveProperty('disabled', true);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		expect(element('[data-workflow-save-submit]')).toHaveProperty('disabled', false);
	});
});

describe('WorkflowSaveDialog recovery', () => {
	it('retries an unknown save only with its original name and choice', async () => {
		const server = committingPublisher([
			new ApiError(503, 'Store unavailable', 'WORKFLOW_STORE_UNAVAILABLE'),
		]);
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() =>
			expect(element('[data-workflow-save-uncertain]').dataset.workflowSaveRecovery).toBe('retry'),
		);
		await fireEvent.input(nameInput(), { target: { value: 'Renamed review' } });
		expect(element('[data-workflow-save-uncertain]').dataset.workflowSaveRecovery).toBe('blocked');
		expect(element('[data-workflow-save-submit]')).toHaveProperty('disabled', true);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		expect(element('[data-workflow-save-submit]').textContent?.trim()).toBe('Retry save');
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
		expect(server.requests[1]).toEqual(server.requests[0]);
		expect(server.committed.size).toBe(1);
		expect(onclose).toHaveBeenCalled();
	});

	it('does not save when this browser cannot record the receipt', async () => {
		const server = committingPublisher();
		const receiptStorage = new MemoryIntentReceiptStorage();
		receiptStorage.refuseWrites = true;
		const { workspace } = createWorkspace(server.publishDefinition, receiptStorage);
		const session = linkedSession(workspace);
		await open(workspace, session);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-save-refused]')).not.toBeNull(),
		);
		expect(server.publishDefinition).not.toHaveBeenCalled();
		receiptStorage.refuseWrites = false;
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(server.publishDefinition).toHaveBeenCalledTimes(1));
		expect(document.querySelector('[data-workflow-save-refused]')).toBeNull();
	});
});

describe('WorkflowSaveDialog conflicts', () => {
	it('reloads a verified latest save for comparison without rebasing or retrying', async () => {
		const server = committingPublisher([
			new ApiError(
				409,
				'The workflow definition changed since it was loaded.',
				'WORKFLOW_CONFLICT',
			),
		]);
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		const originalPublished = session.published;
		const originalContent = session.source.content;
		const { onclose, onsaved } = await open(workspace, session);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-save-conflict]')).not.toBeNull(),
		);
		expect(server.publishDefinition).toHaveBeenCalledTimes(1);
		expect(api.detailCalls).toHaveLength(0);
		expect(element('[data-workflow-save-submit]')).toHaveProperty('disabled', true);
		const latestDefinition: WorkflowDefinition = {
			definitionId: 'definition-synthetic',
			name: 'Synthetic workflow',
			revision: 3,
			bundleDigest: 'sha256:latest',
		};
		api.details.set('definition-synthetic', {
			definition: latestDefinition,
			revisions: [latestDefinition],
		});
		api.bundles.set('sha256:latest', {
			bundleDigest: 'sha256:latest',
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'workflow.py',
				files: { 'workflow.py': 'step = 3\n' },
			},
		});
		await fireEvent.click(element('[data-workflow-save-reload-latest]'));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-save-latest]')).not.toBeNull(),
		);
		expect(api.detailCalls).toEqual([
			{ id: 'definition-synthetic', cursor: undefined, signaled: true },
		]);
		expect(session.source.content).toBe(originalContent);
		expect(session.published).toEqual(originalPublished);
		expect(server.publishDefinition).toHaveBeenCalledTimes(1);
		await waitFor(
			() => {
				expect(screen.getByLabelText('Previous').textContent).toContain('step = 3');
				expect(screen.getByLabelText('Current').textContent).toContain('step = 2');
			},
			{ timeout: 5000 },
		);
		await fireEvent.click(element('[data-workflow-save-as-copy]'));
		await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
		expect(server.publishDefinition).toHaveBeenCalledTimes(2);
		expect(server.requests[1]).toMatchObject({ name: 'Synthetic review' });
		expect(server.requests[1].expectedRevision).toBeUndefined();
		expect(server.requests[1].definitionId).not.toBe('definition-synthetic');
		expect(onsaved).toHaveBeenCalledWith(
			expect.objectContaining({ definitionId: server.requests[1].definitionId }),
			true,
		);
		expect(onclose).toHaveBeenCalled();
	});

	it('keeps the draft and reports an unavailable latest save when its bundle cannot be verified', async () => {
		const server = committingPublisher([
			new ApiError(
				409,
				'The workflow definition changed since it was loaded.',
				'WORKFLOW_CONFLICT',
			),
		]);
		const { workspace } = createWorkspace(server.publishDefinition);
		const session = linkedSession(workspace);
		const originalPublished = session.published;
		await open(workspace, session);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic review' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-save-conflict]')).not.toBeNull(),
		);
		const latestDefinition: WorkflowDefinition = {
			definitionId: 'definition-synthetic',
			name: 'Synthetic workflow',
			revision: 3,
			bundleDigest: 'sha256:latest',
		};
		api.details.set('definition-synthetic', {
			definition: latestDefinition,
			revisions: [latestDefinition],
		});
		api.bundles.set('sha256:latest', {
			bundleDigest: 'sha256:wrong',
			bundle: BASE_BUNDLE,
		});
		await fireEvent.click(element('[data-workflow-save-reload-latest]'));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-save-latest-unavailable]')).not.toBeNull(),
		);
		expect(document.querySelector('[data-workflow-save-latest]')).toBeNull();
		expect(session.source.content).toBe('step = 2\n');
		expect(session.published).toEqual(originalPublished);
		expect(server.publishDefinition).toHaveBeenCalledTimes(1);
	});
});

describe('WorkflowSaveDialog completion guards', () => {
	it('blocks dismissal while saving and restores the name and retry after failure', async () => {
		const manual = manualPublisher();
		const { workspace } = createWorkspace(manual.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		await fireEvent.input(nameInput(), { target: { value: 'Synthetic first name' } });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(manual.pending).toHaveLength(1));
		expect(session.publishing).toBe(true);
		expect(nameInput().disabled).toBe(true);
		expect(element('[data-workflow-save-copy]')).toHaveProperty('disabled', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		manual.pending[0].reject(new ApiError(400, 'The workflow is invalid.', 'WORKFLOW_INVALID'));
		await waitFor(() => expect(session.publishing).toBe(false));
		expect(nameInput().disabled).toBe(false);
		expect(nameInput().value).toBe('Synthetic first name');
		expect(element('[data-workflow-save-submit]')).toHaveProperty('disabled', false);
		expect(screen.getByText('The workflow is invalid.')).toBeTruthy();
		expect(onsaved).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
		expect(manual.publishDefinition).toHaveBeenCalledTimes(1);
	});

	it('closes and reports current false when the same draft changed during the save', async () => {
		const manual = manualPublisher();
		const { workspace } = createWorkspace(manual.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(manual.pending).toHaveLength(1));
		session.source.replaceContent('step = 4\n');
		manual.pending[0].resolve();
		await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
		expect(onsaved).toHaveBeenCalledWith(
			expect.objectContaining({ definitionId: 'definition-synthetic' }),
			false,
		);
		expect(onclose).toHaveBeenCalled();
		expect(session.source.content).toBe('step = 4\n');
	});

	it('ignores completion after the workspace owner changes', async () => {
		const manual = manualPublisher();
		const { workspace } = createWorkspace(manual.publishDefinition);
		const session = linkedSession(workspace);
		const { onclose, onsaved } = await open(workspace, session);
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(manual.pending).toHaveLength(1));
		workspace.setOwner('other-owner');
		manual.pending[0].resolve();
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(onsaved).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('ignores completion after the dialog is disposed', async () => {
		const manual = manualPublisher();
		const { workspace } = createWorkspace(manual.publishDefinition);
		const session = linkedSession(workspace);
		const onclose = vi.fn();
		const onsaved = vi.fn();
		const rendered = render(WorkflowSaveDialogTestHost, {
			workflows: workspace,
			session,
			onclose,
			onsaved,
		});
		await waitFor(() => expect(session.canSave).toBe(true));
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(manual.pending).toHaveLength(1));
		rendered.unmount();
		manual.pending[0].resolve();
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(onsaved).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});
});
