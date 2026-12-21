import {
	WORKFLOW_SEMANTICS,
	type WorkflowBundle,
	type WorkflowDefinition,
	type WorkflowPreviewRequest,
	type WorkflowPreviewResponse,
	type WorkflowPublishRequest,
	type WorkflowRun,
	type WorkflowStartRequest,
	type WorkflowValidateRequest,
	type WorkflowValidateResponse,
} from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
	type WorkflowDraftWriteResult,
} from '$lib/workflows/drafts/workflow-draft-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { SYNTHETIC_DIGEST, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import WorkflowEditorToolbarTestHost from './WorkflowEditorToolbarTestHost.svelte';

const api = vi.hoisted(() => ({
	details: new Map<string, { definition: WorkflowDefinition; revisions: WorkflowDefinition[] }>(),
	pages: new Map<
		string,
		{
			definition: WorkflowDefinition;
			pages: { revisions: WorkflowDefinition[]; nextCursor?: string }[];
		}
	>(),
	bundles: new Map<string, { bundleDigest: string; bundle: WorkflowBundle }>(),
	detailCalls: [] as { id: string; cursor: string | undefined }[],
	bundleCalls: [] as string[],
	validateCalls: [] as WorkflowValidateRequest[],
	previews: [] as WorkflowPreviewRequest[],
	starts: [] as WorkflowStartRequest[],
	listWorkflowRuns: vi.fn(),
	detailGate: null as Promise<void> | null,
	startGate: null as Promise<void> | null,
	validationError: false,
}));

vi.mock('$lib/api/workflows.js', () => ({
	listWorkflowRuns: api.listWorkflowRuns,
	listWorkflowDefinitions: async () => ({ definitions: [] }),
	getWorkflowSidebar: async () => ({ revision: 0, runs: [], hasMoreTerminal: false }),
	getWorkflowDefinition: async (id: string, cursor: string | undefined, signal: AbortSignal) => {
		api.detailCalls.push({ id, cursor });
		if (api.detailGate) await api.detailGate;
		if (signal.aborted) throw new DOMException('aborted', 'AbortError');
		const paged = api.pages.get(id);
		if (paged) {
			const index = cursor === undefined ? 0 : Number(cursor);
			const page = paged.pages[index];
			if (!page) throw new Error(`missing definition page ${cursor}`);
			return {
				definition: paged.definition,
				revisions: page.revisions,
				...(page.nextCursor === undefined ? {} : { nextCursor: page.nextCursor }),
			};
		}
		const response = api.details.get(id);
		if (!response) throw new Error(`missing definition ${id}`);
		return response;
	},
	getWorkflowBundle: async (digest: string, signal: AbortSignal) => {
		api.bundleCalls.push(digest);
		if (signal.aborted) throw new DOMException('aborted', 'AbortError');
		const response = api.bundles.get(digest);
		if (!response) throw new Error(`missing bundle ${digest}`);
		return response;
	},
	validateWorkflow: async (request: WorkflowValidateRequest, signal: AbortSignal) => {
		api.validateCalls.push(request);
		if (signal.aborted) throw new DOMException('aborted', 'AbortError');
		if (api.validationError) {
			return validateResponse({
				draftRevision: request.draftRevision,
				program: undefined,
				diagnostics: [{ severity: 'error', code: 'synthetic', message: 'Synthetic invalid' }],
			});
		}
		return validateResponse({ draftRevision: request.draftRevision });
	},
	previewWorkflow: async (request: WorkflowPreviewRequest): Promise<WorkflowPreviewResponse> => {
		api.previews.push(request);
		return {
			previewDigest: 'sha256:preview',
			bundleDigest: 'sha256:bundle',
			inputsDigest: 'sha256:inputs',
			semanticsVersion: WORKFLOW_SEMANTICS,
			controllerActions: { scope: 'workspace', capabilities: [] },
			actions: [],
			requiresBypassConfirmation: false,
			budget: request.budget,
			diagnostics: [],
		};
	},
	startWorkflow: async (request: WorkflowStartRequest): Promise<{ run: WorkflowRun }> => {
		api.starts.push(request);
		if (api.startGate) await api.startGate;
		return {
			run: {
				runId: 'run-synthetic',
				name: 'Synthetic choice',
				status: 'running',
				archived: false,
				bundleDigest: 'sha256:bundle',
				journalVersion: 1,
				isDraftTest: true,
				origin: { kind: 'manual' },
				createdAt: '2026-12-11T00:00:00Z',
				updatedAt: '2026-12-11T00:00:00Z',
			},
		};
	},
}));

vi.mock('../WorkflowRunDefaults.svelte', async () => ({
	default: (await import('./WorkflowEditorRunDefaultsStub.svelte')).default,
}));

const SAVED_DEFINITION: WorkflowDefinition = {
	definitionId: 'definition-synthetic',
	name: 'Synthetic choice',
	revision: 2,
	bundleDigest: SYNTHETIC_DIGEST,
};
const SAVED_BUNDLE: WorkflowBundle = {
	semanticsVersion: WORKFLOW_SEMANTICS,
	entry: 'workflow.py',
	files: { 'workflow.py': 'step = 1\n' },
};
const LATEST_DEFINITION: WorkflowDefinition = {
	definitionId: 'definition-synthetic',
	name: 'Synthetic choice',
	revision: 3,
	bundleDigest: 'sha256:saved-3',
};
const LATEST_BUNDLE: WorkflowBundle = {
	semanticsVersion: WORKFLOW_SEMANTICS,
	entry: 'workflow.py',
	files: { 'workflow.py': 'step = 3\n' },
};

function seedDefinition(
	definition: WorkflowDefinition,
	bundle: WorkflowBundle,
	older: { definition: WorkflowDefinition; bundle: WorkflowBundle }[] = [],
) {
	api.details.set(definition.definitionId, {
		definition,
		revisions: [definition, ...older.map((entry) => entry.definition)],
	});
	api.bundles.set(definition.bundleDigest, { bundleDigest: definition.bundleDigest, bundle });
	for (const entry of older) {
		api.bundles.set(entry.definition.bundleDigest, {
			bundleDigest: entry.definition.bundleDigest,
			bundle: entry.bundle,
		});
	}
}

type WorkspaceDeps = ConstructorParameters<typeof WorkflowWorkspace>[0];

function createWorkspace(
	options: {
		publishDefinition?: (request: WorkflowPublishRequest) => Promise<WorkflowDefinition>;
		validate?: WorkspaceDeps['validate'];
		manifest?: WorkspaceDeps['manifest'];
		write?: () => WorkflowDraftWriteResult;
		persistDelayMs?: number;
	} = {},
) {
	const drafts = new Map<string, string>();
	const draftStorage: WorkflowDraftStorage = {
		listIds: () => [...drafts.keys()],
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			const result = options.write?.() ?? 'saved';
			if (result === 'saved') drafts.set(draft.draftId, JSON.stringify(draft));
			return result;
		},
		remove: (draftId) => drafts.delete(draftId),
		removeAll: () => drafts.clear(),
	};
	const never = () => new Promise<never>(() => undefined);
	const workspace = new WorkflowWorkspace({
		validate:
			options.validate ??
			(async (request) => validateResponse({ draftRevision: request.draftRevision })),
		simulate: never,
		publishDefinition:
			options.publishDefinition ??
			vi.fn(async () => {
				throw new Error('Synthetic unexpected workspace save');
			}),
		manifest: options.manifest,
		loadEditorRuntime: never,
		draftStorage,
		receiptStorage: new MemoryIntentReceiptStorage(),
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
		persistDelayMs: options.persistDelayMs ?? 0,
	});
	workspace.setOwner('owner');
	return { workspace, drafts, draftStorage };
}

function committingPublisher(failures: unknown[] = []) {
	const committed = new Map<string, WorkflowDefinition>();
	const requests: WorkflowPublishRequest[] = [];
	const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => {
		requests.push(request);
		if (!committed.has(request.requestId)) {
			const definition: WorkflowDefinition = {
				definitionId: request.definitionId,
				revision: (request.expectedRevision ?? 0) + 1,
				name: request.name,
				bundleDigest: SYNTHETIC_DIGEST,
			};
			committed.set(request.requestId, definition);
			seedDefinition(definition, request.bundle);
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
					resolve: () => {
						const definition: WorkflowDefinition = {
							definitionId: request.definitionId,
							revision: (request.expectedRevision ?? 0) + 1,
							name: request.name,
							bundleDigest: SYNTHETIC_DIGEST,
						};
						seedDefinition(definition, request.bundle);
						resolve(definition);
					},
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

function linkedDraft(workspace: WorkflowWorkspace): WorkflowDraftSession {
	return workspace.createDraftFromDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
}

function dirtyDraft(workspace: WorkflowWorkspace): WorkflowDraftSession {
	const session = linkedDraft(workspace);
	session.source.replaceContent('step = 2\n');
	return session;
}

function renderToolbar(
	workspace: WorkflowWorkspace,
	session: WorkflowDraftSession,
	options: {
		visible?: boolean;
		coordinator?: WorkspaceCoordinator;
		notifications?: NotificationsStore;
		presentation?: WorkspaceWindowId | 'mobile';
	} = {},
) {
	return render(WorkflowEditorToolbarTestHost, {
		workflows: workspace,
		session,
		visible: options.visible ?? true,
		coordinator: options.coordinator,
		notifications: options.notifications,
		presentation: options.presentation,
	});
}

function openSurfaceCoordinator() {
	const openWorkflowSurface = vi.fn(
		async (_surface: Parameters<WorkspaceCoordinator['openWorkflowSurface']>[0]) => true,
	);
	const coordinator = {
		closeSurface: async () => true,
		openWorkflowSurface,
	} as unknown as WorkspaceCoordinator;
	return { coordinator, openWorkflowSurface };
}

function spyRunNavigation(workspace: WorkflowWorkspace) {
	const openRun = vi.spyOn(workspace, 'openRun');
	return { openRun };
}

async function openSavedLaunchDialog(): Promise<void> {
	seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
	await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
	expect(await screen.findByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
}

async function startSavedLaunch(): Promise<void> {
	await openSavedLaunchDialog();
	await fireEvent.click(element('[data-workflow-preview]'));
	await waitFor(() => expect(element('[data-workflow-start]')).toHaveProperty('disabled', false));
	await fireEvent.click(element('[data-workflow-start]'));
	await waitFor(() => expect(api.starts).toHaveLength(1));
}

async function saveAndRunThroughDialog(): Promise<void> {
	await fireEvent.click(element('[data-workflow-run]'));
	await screen.findByRole('dialog', { name: 'Save workflow' });
	await fireEvent.click(element('[data-workflow-save-submit]'));
}

function revisionList(from: number, to: number): WorkflowDefinition[] {
	const revisions: WorkflowDefinition[] = [];
	for (let revision = from; revision >= to; revision -= 1) {
		revisions.push({
			definitionId: 'definition-synthetic',
			name: 'Synthetic choice',
			revision,
			bundleDigest: `sha256:rev-${revision}`,
		});
	}
	return revisions;
}

beforeEach(() => {
	api.details.clear();
	api.pages.clear();
	api.bundles.clear();
	api.detailCalls.length = 0;
	api.bundleCalls.length = 0;
	api.validateCalls.length = 0;
	api.previews.length = 0;
	api.starts.length = 0;
	api.listWorkflowRuns.mockClear();
	api.detailGate = null;
	api.startGate = null;
	api.validationError = false;
});

afterEach(() => {
	cleanup();
});

describe('WorkflowEditorToolbar', () => {
	it('closes an open dialog when the surface is hidden and does not reopen it on return', async () => {
		const { workspace } = createWorkspace();
		const draft = workspace.createDraft();
		const rendered = renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		await rendered.rerender({
			workflows: workspace,
			session: draft,
			visible: false,
		});
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rendered.rerender({
			workflows: workspace,
			session: draft,
			visible: true,
		});
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('disables Save for a workflow without unsaved edits and enables it after an edit', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		expect(element('[data-workflow-save]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-run]')).toHaveProperty('disabled', false);
		draft.source.replaceContent('step = 2\n');
		await waitFor(() => expect(element('[data-workflow-save]')).toHaveProperty('disabled', false));
		expect(element('[data-workflow-run]').textContent).toContain('Save and run');
		expect(server.publishDefinition).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('offers Run without a save step for a workflow that matches its save', async () => {
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		const run = element('[data-workflow-run]');
		expect(run.textContent).toContain('Run');
		expect(run.textContent).not.toContain('Save and run');
		expect(run.dataset.workflowRunMode).toBe('run');
		await fireEvent.click(run);
		expect(await screen.findByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(screen.queryByRole('dialog', { name: 'Save workflow' })).toBeNull();
		workspace.destroy();
	});

	it('mounts Run defaults in the editor tools for the draft executor and stores the chosen defaults', async () => {
		const { workspace } = createWorkspace();
		const draft = workspace.createDraft();
		renderToolbar(workspace, draft);
		const defaults = element('[data-workflow-editor-tools] [data-workflow-run-defaults-stub]');
		expect(defaults.dataset.executor).toBe('local');
		expect(JSON.parse(defaults.dataset.defaults ?? 'null')).toBeNull();
		await fireEvent.click(defaults);
		expect(draft.runDefaults).toEqual({ permissionMode: 'acceptEdits' });
		workspace.destroy();
	});

	it('offers no path that starts an unsaved draft as a live run', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = workspace.createDraft();
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		expect(screen.queryByRole('button', { name: 'Test draft' })).toBeNull();
		expect(document.querySelector('[data-workflow-test-draft]')).toBeNull();
		expect(document.body.textContent).not.toContain('real effects');
		await saveAndRunThroughDialog();
		expect(screen.queryByRole('dialog', { name: 'Save changes before running?' })).toBeNull();
		expect(screen.getByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		expect(api.starts).toHaveLength(0);
		workspace.destroy();
	});
});

describe('WorkflowEditorToolbar save actions', () => {
	it('keeps Save and Save and run unavailable until a failed capture is retried', async () => {
		const capture = Promise.withResolvers<never>();
		const { workspace } = createWorkspace({
			manifest: {
				capture: () => capture.promise,
				resolveRoot: async () => '/synthetic',
				documents: () => [],
			},
		});
		const draft = workspace.createManifestDraft({
			executorId: 'local',
			projectPath: '/synthetic',
			entry: 'workflow.py',
			helpers: [],
		});
		renderToolbar(workspace, draft);
		capture.reject(new Error('Synthetic executor offline'));
		await waitFor(() => expect(draft.manifest?.failure).not.toBeNull());
		expect(element('[data-workflow-save]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-run]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-run]').textContent).toContain('Save and run');
		workspace.destroy();
	});

	it('prompts for a name and first-save scope when saving an unlinked draft', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = workspace.createDraft();
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		expect(element('[data-workflow-save-scope]').textContent).toContain('First save creates');
		const name = screen.getByLabelText('Name') as HTMLInputElement;
		await fireEvent.input(name, { target: { value: '' } });
		expect(element('[data-workflow-save-name-required]').textContent).toContain('Enter a name');
		expect(server.publishDefinition).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('saves a separate copy from the Save dialog of an edited linked draft', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = dirtyDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		expect(screen.queryByRole('button', { name: 'Save as copy' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		expect(element('[data-workflow-save-copy]')).toHaveProperty('checked', false);
		expect(element('[data-workflow-save-scope]').textContent).not.toContain(
			'Saves a separate copy',
		);
		await fireEvent.click(element('[data-workflow-save-copy]'));
		expect(element('[data-workflow-save-scope]').textContent).toContain('Saves a separate copy');
		workspace.destroy();
	});

	it('disables saving while validation is pending or a save is in flight', async () => {
		const validation = Promise.withResolvers<WorkflowValidateResponse>();
		const { workspace } = createWorkspace({
			validate: () => validation.promise,
			publishDefinition: manualPublisher().publishDefinition,
		});
		const draft = workspace.createDraft();
		const firstRender = renderToolbar(workspace, draft);
		expect(screen.getByRole('button', { name: 'Save' })).toHaveProperty('disabled', true);
		validation.resolve(validateResponse({ draftRevision: 0 }));
		await waitFor(() => expect(draft.canSave).toBe(true));
		firstRender.unmount();
		workspace.destroy();

		const server = manualPublisher();
		const second = createWorkspace({ publishDefinition: server.publishDefinition });
		const dirty = dirtyDraft(second.workspace);
		renderToolbar(second.workspace, dirty);
		await waitFor(() => expect(dirty.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await screen.findByRole('dialog', { name: 'Save workflow' });
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(dirty.publishing).toBe(true));
		expect(element('[data-workflow-save]')).toHaveProperty('disabled', true);
		expect(element('[data-workflow-run]')).toHaveProperty('disabled', true);
		server.pending[0].resolve();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		second.workspace.destroy();
	});
});

describe('WorkflowEditorToolbar run actions', () => {
	it('opens the Save dialog directly for unsaved changes without offering a draft launch', async () => {
		const { workspace } = createWorkspace();
		const draft = dirtyDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		const run = element('[data-workflow-run]');
		expect(run.textContent).toContain('Save and run');
		expect(run.dataset.workflowRunMode).toBe('save-and-run');
		await fireEvent.click(run);
		expect(await screen.findByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		expect(screen.queryByRole('dialog', { name: 'Save changes before running?' })).toBeNull();
		expect(screen.queryByRole('dialog', { name: 'Test draft as a live run' })).toBeNull();
		expect(api.previews).toHaveLength(0);
		workspace.destroy();
	});

	it('saves then launches the saved workflow after Save and run', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = workspace.createDraft();
		draft.setTitle('Synthetic choice');
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save and run' }));
		await screen.findByRole('dialog', { name: 'Save workflow' });
		expect((screen.getByLabelText('Name') as HTMLInputElement).value).toBe('Synthetic choice');
		await fireEvent.click(element('[data-workflow-save-submit]'));
		expect(await screen.findByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(server.requests).toHaveLength(1);
		expect(server.requests[0].expectedRevision).toBeUndefined();
		expect(api.detailCalls.length).toBeGreaterThan(0);
		expect(api.detailCalls.every((call) => call.id === server.requests[0].definitionId)).toBe(true);
		expect(api.bundleCalls).toEqual([SYNTHETIC_DIGEST]);
		expect(api.validateCalls).toHaveLength(1);
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('saved');
		workspace.destroy();
	});

	it('does not launch a save whose result is no longer current', async () => {
		let target: WorkflowDraftSession | null = null;
		const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => {
			target?.source.replaceContent('step = changed during save\n');
			return {
				definitionId: request.definitionId,
				revision: 1,
				name: request.name,
				bundleDigest: SYNTHETIC_DIGEST,
			};
		});
		const { workspace } = createWorkspace({ publishDefinition });
		const draft = workspace.createDraft();
		target = draft;
		draft.setTitle('Synthetic choice');
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await saveAndRunThroughDialog();
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-run-not-current]')).not.toBeNull(),
		);
		expect(api.bundleCalls).toHaveLength(0);
		expect(api.validateCalls).toHaveLength(0);
		expect(screen.queryByRole('dialog', { name: 'Run Synthetic choice' })).toBeNull();
		workspace.destroy();
	});

	it('prepares the exact saved bundle before showing the saved launch', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		expect(screen.queryByRole('dialog', { name: 'Run Synthetic choice' })).toBeNull();
		gate.resolve();
		expect(await screen.findByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(api.detailCalls).toEqual([{ id: 'definition-synthetic', cursor: undefined }]);
		expect(api.bundleCalls).toEqual([SYNTHETIC_DIGEST]);
		expect(api.validateCalls).toHaveLength(1);
		expect(api.validateCalls[0]).toMatchObject({
			draftRevision: 2,
			bundle: SAVED_BUNDLE,
		});
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('saved');
		workspace.destroy();
	});

	it('does not show a saved launch when the account changes during preparation', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		workspace.setOwner('owner-b');
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('rejects a saved bundle whose digest does not match the prepared save', async () => {
		api.details.set('definition-synthetic', {
			definition: SAVED_DEFINITION,
			revisions: [SAVED_DEFINITION],
		});
		api.bundles.set(SYNTHETIC_DIGEST, {
			bundleDigest: 'sha256:other',
			bundle: SAVED_BUNDLE,
		});
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain(
				'could not be prepared',
			),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('blocks a saved launch whose saved bundle fails validation', async () => {
		api.validationError = true;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain(
				'did not pass validation',
			),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('requires review of a newer save and permits an explicit earlier save launch', async () => {
		seedDefinition(LATEST_DEFINITION, LATEST_BUNDLE, [
			{ definition: SAVED_DEFINITION, bundle: SAVED_BUNDLE },
		]);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-stale-head]')).not.toBeNull(),
		);
		expect(api.bundleCalls).toEqual([LATEST_DEFINITION.bundleDigest]);
		expect(screen.queryByRole('dialog', { name: /Run / })).toBeNull();
		await fireEvent.click(element('[data-workflow-run-this-save]'));
		expect(
			await screen.findByRole('dialog', { name: 'Run an earlier save of Synthetic choice' }),
		).toBeTruthy();
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('earlier');
		expect(api.bundleCalls).toEqual([LATEST_DEFINITION.bundleDigest, SYNTHETIC_DIGEST]);
		expect(api.validateCalls.some((call) => call.draftRevision === 2)).toBe(true);
		workspace.destroy();
	});

	it('reloads the latest save into a linked draft from stale review and offers copy', async () => {
		seedDefinition(LATEST_DEFINITION, LATEST_BUNDLE, [
			{ definition: SAVED_DEFINITION, bundle: SAVED_BUNDLE },
		]);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const openWorkflowSurface = vi.fn(
			async (_surface: Parameters<WorkspaceCoordinator['openWorkflowSurface']>[0]) => true,
		);
		const coordinator = {
			closeSurface: async () => true,
			openWorkflowSurface,
		} as unknown as WorkspaceCoordinator;
		renderToolbar(workspace, draft, { coordinator });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-stale-head]')).not.toBeNull(),
		);
		await fireEvent.click(element('[data-workflow-stale-save-copy]'));
		expect(await screen.findByRole('dialog', { name: 'Save workflow' })).toBeTruthy();
		expect(element('[data-workflow-save-copy]')).toHaveProperty('checked', true);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-stale-head]')).not.toBeNull(),
		);
		const known = Object.keys(workspace.drafts);
		await fireEvent.click(element('[data-workflow-reload-latest]'));
		await waitFor(() => expect(workspace.editorDraftId).not.toBeNull());
		const nextId = workspace.editorDraftId!;
		expect(known).not.toContain(nextId);
		expect(workspace.draft(nextId)?.published).toMatchObject({
			definitionId: LATEST_DEFINITION.definitionId,
			revision: LATEST_DEFINITION.revision,
		});
		expect(workspace.draft(nextId)?.source.content).toBe(LATEST_BUNDLE.files[LATEST_BUNDLE.entry]);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('dismisses the stale-head review without changing the draft', async () => {
		seedDefinition(LATEST_DEFINITION, LATEST_BUNDLE, [
			{ definition: SAVED_DEFINITION, bundle: SAVED_BUNDLE },
		]);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-stale-head]')).not.toBeNull(),
		);
		await fireEvent.click(element('[data-workflow-dismiss-stale]'));
		expect(document.querySelector('[data-workflow-stale-head]')).toBeNull();
		expect(workspace.editorDraftId).toBeNull();
		expect(Object.keys(workspace.drafts)).toEqual([draft.id]);
		workspace.destroy();
	});
});

describe('WorkflowEditorToolbar start completion fencing', () => {
	it('opens the run surface when the start completes for the current editor', async () => {
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		const closeLibrary = vi.spyOn(workspace, 'closeLibrary');
		renderToolbar(workspace, draft, { coordinator });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await startSavedLaunch();
		await waitFor(() => expect(openRun).toHaveBeenCalledWith('run-synthetic'));
		expect(closeLibrary).toHaveBeenCalledTimes(1);
		expect(closeLibrary.mock.invocationCallOrder[0]).toBeLessThan(
			openRun.mock.invocationCallOrder[0],
		);
		expect(openWorkflowSurface).toHaveBeenCalledTimes(1);
		expect(api.listWorkflowRuns).not.toHaveBeenCalled();
		expect(openWorkflowSurface.mock.calls[0][0]).toMatchObject({
			type: 'workflow-run',
			runId: 'run-synthetic',
		});
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		workspace.destroy();
	});

	it('ignores a start completion after the editor is hidden', async () => {
		const gate = Promise.withResolvers<void>();
		api.startGate = gate.promise;
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		const rendered = renderToolbar(workspace, draft, { coordinator });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await startSavedLaunch();
		await rendered.rerender({ workflows: workspace, session: draft, visible: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(openRun).not.toHaveBeenCalled();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('keeps a new launch dialog open when an earlier start finishes', async () => {
		const gate = Promise.withResolvers<void>();
		api.startGate = gate.promise;
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		const rendered = renderToolbar(workspace, draft, { coordinator });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await startSavedLaunch();
		await rendered.rerender({ workflows: workspace, session: draft, visible: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rendered.rerender({ workflows: workspace, session: draft, visible: true });
		await openSavedLaunchDialog();
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.getByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(openRun).not.toHaveBeenCalled();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('ignores a start completion after switching drafts and opening another launch', async () => {
		const gate = Promise.withResolvers<void>();
		api.startGate = gate.promise;
		const { workspace } = createWorkspace();
		const first = linkedDraft(workspace);
		const second = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		const rendered = renderToolbar(workspace, first, { coordinator });
		await waitFor(() => expect(first.canSave).toBe(true));
		await startSavedLaunch();
		await rendered.rerender({ workflows: workspace, session: second, visible: true });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await waitFor(() => expect(second.canSave).toBe(true));
		await openSavedLaunchDialog();
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.getByRole('dialog', { name: 'Run Synthetic choice' })).toBeTruthy();
		expect(openRun).not.toHaveBeenCalled();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('ignores a start completion after the owner changes', async () => {
		const gate = Promise.withResolvers<void>();
		api.startGate = gate.promise;
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		renderToolbar(workspace, draft, { coordinator });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await startSavedLaunch();
		workspace.setOwner('owner-b');
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(openRun).not.toHaveBeenCalled();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('ignores a start completion after the editor moves to another window', async () => {
		const gate = Promise.withResolvers<void>();
		api.startGate = gate.promise;
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const { coordinator, openWorkflowSurface } = openSurfaceCoordinator();
		const { openRun } = spyRunNavigation(workspace);
		const rendered = renderToolbar(workspace, draft, {
			coordinator,
			presentation: 'window-main',
		});
		await waitFor(() => expect(draft.canSave).toBe(true));
		await startSavedLaunch();
		await rendered.rerender({
			workflows: workspace,
			session: draft,
			visible: true,
			presentation: 'window-other',
		});
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(openRun).not.toHaveBeenCalled();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it.each([true, false])(
		'reports a late surface failure only to the launching owner (same owner %s)',
		async (sameOwner) => {
			const { workspace } = createWorkspace();
			const draft = linkedDraft(workspace);
			const surface = Promise.withResolvers<boolean>();
			const openWorkflowSurface = vi.fn(() => surface.promise);
			const coordinator = {
				closeSurface: async () => true,
				openWorkflowSurface,
			} as unknown as WorkspaceCoordinator;
			const error = vi.fn();
			const notifications = { error } as unknown as NotificationsStore;
			const { openRun } = spyRunNavigation(workspace);
			const rendered = renderToolbar(workspace, draft, { coordinator, notifications });
			await waitFor(() => expect(draft.canSave).toBe(true));
			await startSavedLaunch();
			await waitFor(() => expect(openRun).toHaveBeenCalledWith('run-synthetic'));
			rendered.unmount();
			if (!sameOwner) workspace.setOwner('replacement-owner');
			surface.reject(new Error('Synthetic open failure'));
			await surface.promise.catch(() => {});
			if (sameOwner) {
				expect(error).toHaveBeenCalledTimes(1);
				expect(error).toHaveBeenCalledWith('Started workflow run-synthetic. Failed to open view.');
			} else {
				expect(error).not.toHaveBeenCalled();
			}
			workspace.destroy();
		},
	);
});

describe('WorkflowEditorToolbar saved launch preparation', () => {
	it('fails closed when the draft is edited while preparing a saved launch', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		draft.source.replaceContent('step = changed while preparing\n');
		gate.resolve();
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('changed'),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('fails closed when the title changes while preparing a saved launch', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		draft.setTitle('Renamed draft');
		gate.resolve();
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('changed'),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('does not open a saved launch after the editor moves to another window while preparing', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		const rendered = renderToolbar(workspace, draft, { presentation: 'window-main' });
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		await rendered.rerender({
			workflows: workspace,
			session: draft,
			visible: true,
			presentation: 'window-other',
		});
		gate.resolve();
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(document.querySelector('[data-workflow-preparing]')).toBeNull();
		expect(api.bundleCalls).toEqual([]);
		workspace.destroy();
	});

	it('fails closed when validation is pending after preparing a saved launch', async () => {
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace();
		const draft = linkedDraft(workspace);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		draft.validation.schedule();
		expect(draft.canLaunch).toBe(false);
		gate.resolve();
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('changed'),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('fails closed when the draft is edited while preparing save and run', async () => {
		const server = committingPublisher();
		const { workspace } = createWorkspace({ publishDefinition: server.publishDefinition });
		const draft = workspace.createDraft();
		draft.setTitle('Synthetic choice');
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canLaunch).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save and run' }));
		await screen.findByRole('dialog', { name: 'Save workflow' });
		const gate = Promise.withResolvers<void>();
		api.detailGate = gate.promise;
		await fireEvent.click(element('[data-workflow-save-submit]'));
		await waitFor(() => expect(server.requests).toHaveLength(1));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		draft.source.replaceContent('step = changed during preparation\n');
		gate.resolve();
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('changed'),
		);
		expect(screen.queryByRole('dialog', { name: 'Run Synthetic choice' })).toBeNull();
		workspace.destroy();
	});

	it('fails closed when manifest files are recaptured while preparing a saved launch', async () => {
		const gate = Promise.withResolvers<void>();
		seedDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		const { workspace } = createWorkspace({
			manifest: {
				capture: async () => ({
					executorId: 'local',
					rootPath: '/synthetic',
					bundleDigest: SYNTHETIC_DIGEST,
					bundle: SAVED_BUNDLE,
					files: [],
				}),
				resolveRoot: async () => '/synthetic',
				documents: () => [],
			},
		});
		const draft = workspace.createManifestDraft({
			executorId: 'local',
			projectPath: '/synthetic',
			entry: 'workflow.py',
			helpers: [],
		});
		await waitFor(() => expect(draft.manifest?.captured).not.toBeNull());
		draft.setPublished({
			definitionId: SAVED_DEFINITION.definitionId,
			revision: SAVED_DEFINITION.revision,
			bundleDigest: SYNTHETIC_DIGEST,
		});
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		api.detailGate = gate.promise;
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() => expect(element('[data-workflow-preparing]')).toBeTruthy());
		expect(await draft.manifest?.capture()).toBe(true);
		gate.resolve();
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('changed'),
		);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('follows history cursors to a linked revision beyond the first page', async () => {
		const latest: WorkflowDefinition = {
			definitionId: 'definition-synthetic',
			name: 'Synthetic choice',
			revision: 150,
			bundleDigest: 'sha256:rev-150',
		};
		api.pages.set('definition-synthetic', {
			definition: latest,
			pages: [
				{ revisions: revisionList(149, 50), nextCursor: '1' },
				{ revisions: revisionList(49, 3), nextCursor: '2' },
				{ revisions: [SAVED_DEFINITION] },
			],
		});
		api.bundles.set(latest.bundleDigest, {
			bundleDigest: latest.bundleDigest,
			bundle: LATEST_BUNDLE,
		});
		api.bundles.set(SAVED_DEFINITION.bundleDigest, {
			bundleDigest: SAVED_DEFINITION.bundleDigest,
			bundle: SAVED_BUNDLE,
		});
		const { workspace } = createWorkspace();
		const draft = workspace.createDraftFromDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-stale-head]')).not.toBeNull(),
		);
		expect(api.detailCalls.map((call) => call.cursor)).toEqual([undefined, '1', '2']);
		expect(api.bundleCalls).toEqual([latest.bundleDigest]);
		expect(screen.queryByRole('dialog', { name: /Run / })).toBeNull();
		await fireEvent.click(element('[data-workflow-run-this-save]'));
		expect(
			await screen.findByRole('dialog', {
				name: 'Run an earlier save of Synthetic choice',
			}),
		).toBeTruthy();
		expect(element('[data-workflow-launch-context]').dataset.workflowLaunchContext).toBe('earlier');
		expect(api.bundleCalls).toEqual([latest.bundleDigest, SAVED_DEFINITION.bundleDigest]);
		expect(api.detailCalls.map((call) => call.cursor)).toEqual([
			undefined,
			'1',
			'2',
			undefined,
			'1',
			'2',
		]);
		workspace.destroy();
	});

	it('terminates on a cyclic history cursor', async () => {
		const latest: WorkflowDefinition = {
			definitionId: 'definition-synthetic',
			name: 'Synthetic choice',
			revision: 150,
			bundleDigest: 'sha256:rev-150',
		};
		api.pages.set('definition-synthetic', {
			definition: latest,
			pages: [
				{ revisions: revisionList(149, 50), nextCursor: '1' },
				{ revisions: revisionList(49, 3), nextCursor: '1' },
			],
		});
		api.bundles.set(latest.bundleDigest, {
			bundleDigest: latest.bundleDigest,
			bundle: LATEST_BUNDLE,
		});
		const { workspace } = createWorkspace();
		const draft = workspace.createDraftFromDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('could not be loaded'),
		);
		expect(api.detailCalls.map((call) => call.cursor)).toEqual([undefined, '1']);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('terminates on a malformed history cursor', async () => {
		const latest: WorkflowDefinition = {
			definitionId: 'definition-synthetic',
			name: 'Synthetic choice',
			revision: 150,
			bundleDigest: 'sha256:rev-150',
		};
		api.pages.set('definition-synthetic', {
			definition: latest,
			pages: [{ revisions: revisionList(149, 50), nextCursor: '   ' }],
		});
		api.bundles.set(latest.bundleDigest, {
			bundleDigest: latest.bundleDigest,
			bundle: LATEST_BUNDLE,
		});
		const { workspace } = createWorkspace();
		const draft = workspace.createDraftFromDefinition(SAVED_DEFINITION, SAVED_BUNDLE);
		renderToolbar(workspace, draft);
		await waitFor(() => expect(draft.canSave).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Run' }));
		await waitFor(() =>
			expect(element('[data-workflow-prepare-error]').textContent).toContain('could not be loaded'),
		);
		expect(api.detailCalls.map((call) => call.cursor)).toEqual([undefined]);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});
});
