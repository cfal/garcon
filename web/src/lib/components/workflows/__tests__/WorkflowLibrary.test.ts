import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowBundleResponse,
	WorkflowPublishRequest,
	WorkflowPreviewRequest,
	WorkflowPreviewResponse,
	WorkflowRun,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { WorkflowLibraryState } from '../workflow-library-state.svelte.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor } from '$lib/executors/__tests__/fixtures.js';
import type { ExecutorSnapshot } from '$shared/executors';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import { memoryRunReceiptStorage } from '$lib/workflows/runs/workflow-run-receipts.js';
import {
	parsePersistedWorkflowDraft,
	type WorkflowDraftStorage,
} from '$lib/workflows/drafts/workflow-draft-storage.js';
import {
	WorkflowWorkspace,
	type WorkflowWorkspaceDeps,
} from '$lib/workflows/workflow-workspace.svelte.js';
import { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import { workflowEditorSurface, workflowRunSurface } from '$lib/workspace/surface-types.js';
import WorkflowLibraryTestHost from './WorkflowLibraryTestHost.svelte';
import { nativeCatalogAgent } from '../../../../test/model-catalog';

const definitionApi = vi.hoisted(() => ({
	list: vi.fn(),
	detail: vi.fn(),
	bundle: vi.fn(),
	validate: vi.fn(),
}));

const workflowApi = vi.hoisted(() => ({
	deleteWorkflowDefinition: vi.fn(),
	previewWorkflow: vi.fn(),
	startWorkflow: vi.fn(),
}));

vi.mock('$lib/workflows/definitions/workflow-definition-api.js', () => ({
	workflowDefinitionApi: definitionApi,
}));

vi.mock('$lib/api/workflows.js', async (original) => ({
	...(await original<typeof import('$lib/api/workflows.js')>()),
	deleteWorkflowDefinition: workflowApi.deleteWorkflowDefinition,
	previewWorkflow: workflowApi.previewWorkflow,
	startWorkflow: workflowApi.startWorkflow,
}));

vi.mock(
	'../WorkflowScheduleUpdateDialog.svelte',
	async () => import('./WorkflowScheduleReviewDialogStub.svelte'),
);

function definition(id: string, revision: number, name = `Synthetic ${id}`): WorkflowDefinition {
	return {
		definitionId: id,
		name,
		revision,
		bundleDigest: `sha256:${id}-${revision}`,
	};
}

function bundleFor(digest: string): WorkflowBundle {
	return {
		semanticsVersion: WORKFLOW_SEMANTICS,
		entry: 'main.py',
		files: { 'main.py': `# ${digest}` },
	};
}

function validationResponse(): WorkflowValidateResponse {
	return {
		draftRevision: 0,
		bundleDigest: 'sha256:any',
		program: { name: 'Synthetic', inputs: {}, actions: [] },
		diagnostics: [],
	};
}

function listedRun(index: number, overrides: Partial<WorkflowRun> = {}): WorkflowRun {
	return {
		runId: `run-${String(index).padStart(3, '0')}`,
		name: `Synthetic run ${index}`,
		status: 'completed',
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

function createDraftStorage() {
	const drafts = new Map<string, string>();
	const storage: WorkflowDraftStorage = {
		listIds: () => [...drafts.keys()],
		read: (draftId) => parsePersistedWorkflowDraft(draftId, drafts.get(draftId) ?? null),
		write: (draft) => {
			drafts.set(draft.draftId, JSON.stringify(draft));
			return 'saved';
		},
		remove: (draftId) => {
			drafts.delete(draftId);
		},
		removeAll: () => {
			drafts.clear();
		},
	};
	return { drafts, storage };
}

function createWorkspace(
	options: { owner?: string | null; validate?: WorkflowWorkspaceDeps['validate'] } = {},
) {
	const never = () => new Promise<never>(() => undefined);
	const draftStorage = createDraftStorage();
	const publishDefinition = vi.fn(async (request: WorkflowPublishRequest) => ({
		...definition(request.definitionId, 1, request.name),
		bundleDigest: 'sha256:any',
	}));
	const workspace = new WorkflowWorkspace({
		publishDefinition,
		validate:
			options.validate ?? (async ({ draftRevision }) => ({ ...validationResponse(), draftRevision })),
		simulate: never,
		loadEditorRuntime: never,
		draftStorage: draftStorage.storage,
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
	});
	if (options.owner !== null) workspace.setOwner(options.owner ?? 'owner-a');
	return { workspace, publishDefinition };
}

function createExecutors(snapshots: readonly ExecutorSnapshot[]): ExecutorsStore {
	const store = new ExecutorsStore(async () => snapshots);
	store.applySnapshot(snapshots);
	return store;
}

function createWorkspaceContext(
	chats: readonly { id: string; executorId: string; projectPath: string }[] = [],
	selectedChatId?: string,
) {
	const sessions = createChatSessionsStore();
	for (const chat of chats) {
		sessions.createDraft({
			id: chat.id,
			projectPath: chat.projectPath,
			startup: {
				executorId: chat.executorId,
				agentId: 'claude',
				model: 'synthetic',
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				firstMessage: '',
			},
		});
	}
	if (selectedChatId) sessions.setSelectedChatId(selectedChatId);
	const context = new WorkspaceContextStore(sessions, new ModelCatalogStore(), {
		snapshotFor: (target) =>
			target.projectPath
				? { kind: 'available', effectiveProjectKey: target.projectPath }
				: { kind: 'unchecked' },
	});
	return { context, sessions };
}

function mountLibrary(
	options: {
		modal?: boolean;
		workspace: WorkflowWorkspace;
		prompts?: ScheduledPrompt[];
		schedules?: ScheduledPromptsStore;
		executors?: ExecutorsStore;
		workspaceContext?: WorkspaceContextStore;
		modelCatalog?: ModelCatalogStore;
		visible?: boolean;
		presentation?: 'mobile' | `window-${string}`;
	} = { workspace: createWorkspace().workspace },
) {
	const notifications = new NotificationsStore();
	const appShell = createAppShellStore();
	const prompts = options.prompts ?? [];
	const schedules =
		options.schedules ??
		(() => {
			const store = new ScheduledPromptsStore({
				get: async () => ({
					snapshot: { revision: 0, prompts, runLog: [] },
					workflowPromptIds: [],
				}),
			});
			store.applySnapshot({ revision: 0, prompts, runLog: [] });
			return store;
		})();
	const executors = options.executors ?? createExecutors([localExecutor]);
	const workspaceContext = options.workspaceContext ?? createWorkspaceContext().context;
	const openWorkflowSurface = vi.fn(async () => undefined);
	const hostProps = {
		modal: options.modal,
		onviewruns: vi.fn(),
		workflows: options.workspace,
		workspace: { openWorkflowSurface },
		notifications,
		appShell,
		schedules,
		executors,
		workspaceContext,
		modelCatalog: options.modelCatalog,
		visible: options.visible ?? true,
		presentation: options.presentation ?? 'window-1',
	};
	const view = render(WorkflowLibraryTestHost, hostProps);
	return {
		view,
		hostProps,
		notifications,
		appShell,
		schedules,
		executors,
		workspaceContext,
		openWorkflowSurface,
	};
}

async function flushMicrotasks(): Promise<void> {
	for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

function launchModelCatalog(): ModelCatalogStore {
	const catalog = new ModelCatalogStore();
	catalog.agentMetadata = { shell: nativeCatalogAgent('shell') };
	vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
	return catalog;
}

function previewResponse(request: WorkflowPreviewRequest): WorkflowPreviewResponse {
	return {
		previewDigest: 'sha256:preview',
		bundleDigest: 'sha256:saved-a-2',
		inputsDigest: 'sha256:inputs',
		semanticsVersion: 'garcon-workflows/4 monty-1.7.0',
		actions: [],
		controllerActions: { scope: 'workspace', capabilities: [] },
		requiresBypassConfirmation: false,
		budget: request.budget,
		diagnostics: [],
	};
}

function schedulePrompt(definitionId: string, revision: number): ScheduledPrompt {
	return {
		id: 'schedule-synthetic',
		enabled: true,
		name: 'Synthetic schedule',
		schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
		target: {
			type: 'published-workflow',
			definitionId,
			revision,
			target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
			inputs: {},
			budget: { maxLaunches: 1 },
			remainingFirings: 1,
		},
		prompt: 'Synthetic workflow',
		createdAt: '2026-12-11T00:00:00Z',
		updatedAt: '2026-12-11T00:00:00Z',
	};
}

async function openSavedDetails(): Promise<void> {
	const row = await waitFor(() => {
		const found = document.querySelector(
			'[data-workflow-library-definition="saved-a"]',
		) as HTMLButtonElement | null;
		if (!found) throw new Error('Missing saved workflow row');
		return found;
	});
	await fireEvent.click(row);
	await waitFor(() =>
		expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
			'disabled',
			false,
		),
	);
}

async function openSavedLaunch(): Promise<void> {
	await openSavedDetails();
	await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
	await waitFor(() => expect(document.querySelector('[data-workflow-launch]')).not.toBeNull());
}

async function beginPendingStart(reply: PromiseWithResolvers<{ run: WorkflowRun }>): Promise<void> {
	workflowApi.previewWorkflow.mockImplementation(async (request: WorkflowPreviewRequest) =>
		previewResponse(request),
	);
	workflowApi.startWorkflow.mockImplementation(() => reply.promise);
	const preview = screen.getByRole('button', { name: 'Preview' }) as HTMLButtonElement;
	await waitFor(() => expect(preview.disabled).toBe(false));
	await fireEvent.click(preview);
	await waitFor(() => expect(workflowApi.previewWorkflow).toHaveBeenCalledTimes(1));
	await waitFor(() =>
		expect(document.querySelector('[data-workflow-preview-summary]')).not.toBeNull(),
	);
	const start = within(screen.getByRole('dialog')).getByRole('button', { name: 'Run' });
	await waitFor(() => expect(start).toHaveProperty('disabled', false));
	await fireEvent.click(start);
	await waitFor(() => expect(workflowApi.startWorkflow).toHaveBeenCalledTimes(1));
}

beforeEach(() => {
	definitionApi.list.mockReset();
	definitionApi.detail.mockReset();
	definitionApi.bundle.mockReset();
	definitionApi.validate.mockReset();
	workflowApi.previewWorkflow.mockReset();
	workflowApi.startWorkflow.mockReset();
	definitionApi.list.mockResolvedValue({ definitions: [] } satisfies WorkflowDefinitionsResponse);
	definitionApi.detail.mockImplementation(
		async (id: string): Promise<WorkflowDefinitionResponse> => {
			const head = definition(id, 2);
			return { definition: head, revisions: [head, definition(id, 1)] };
		},
	);
	definitionApi.bundle.mockImplementation(
		async (digest: string): Promise<WorkflowBundleResponse> => ({
			bundleDigest: digest,
			bundle: bundleFor(digest),
		}),
	);
	definitionApi.validate.mockResolvedValue(validationResponse());
});

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('WorkflowLibraryState', () => {
	function createLibrary() {
		const { workspace } = createWorkspace();
		const notifications = new NotificationsStore();
		const library = new WorkflowLibraryState({
			workflows: workspace,
			workspace: { openWorkflowSurface: vi.fn() },
			appShell: createAppShellStore(),
			schedules: new ScheduledPromptsStore(),
			notifications,
			visible: true,
			presentation: 'window-1',
		});
		return { library, workspace, notifications };
	}

	it('starts only one request when Duplicate is clicked twice', async () => {
		const { library, workspace } = createLibrary();
		const head = definition('saved-a', 2);
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		definitionApi.detail.mockReturnValueOnce(pending.promise);
		const first = library.quickAction(head, 'duplicate');
		const second = library.quickAction(head, 'duplicate');
		expect(definitionApi.detail).toHaveBeenCalledOnce();
		pending.resolve({ definition: head, revisions: [head] });
		await Promise.all([first, second]);
		expect(definitionApi.bundle).toHaveBeenCalledOnce();
		expect(library.saving?.action).toBe('duplicate');
		library.dispose();
		workspace.destroy();
	});

	it.each(['detail', 'bundle'] as const)('drops Duplicate when the owner changes during %s', async (stage) => {
		const { library, workspace } = createLibrary();
		const head = definition('saved-a', 2);
		const detail = Promise.withResolvers<WorkflowDefinitionResponse>();
		const bundle = Promise.withResolvers<WorkflowBundleResponse>();
		if (stage === 'detail') definitionApi.detail.mockReturnValueOnce(detail.promise);
		else definitionApi.bundle.mockReturnValueOnce(bundle.promise);
		const duplicate = library.quickAction(head, 'duplicate');
		await flushMicrotasks();
		expect(definitionApi[stage]).toHaveBeenCalledOnce();
		workspace.setOwner('owner-b');
		detail.resolve({ definition: head, revisions: [head] });
		bundle.resolve({ bundleDigest: head.bundleDigest, bundle: bundleFor(head.bundleDigest) });
		await duplicate;
		if (stage === 'detail') expect(definitionApi.bundle).not.toHaveBeenCalled();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(library.saving).toBeNull();
		library.dispose();
		workspace.destroy();
	});

	it.each(['success', 'failure'] as const)('ignores late deletion %s after disposal', async (outcome) => {
		const { library, workspace, notifications } = createLibrary();
		const pending = Promise.withResolvers<void>();
		workflowApi.deleteWorkflowDefinition.mockReturnValueOnce(pending.promise);
		const invalidate = vi.spyOn(workspace, 'invalidateDefinitionCatalog');
		library.requestDelete(definition('saved-a', 2));
		const deletion = library.deleteDefinition();
		expect(workflowApi.deleteWorkflowDefinition).toHaveBeenCalledOnce();
		library.dispose();
		if (outcome === 'success') pending.resolve();
		else pending.reject(new Error('Unavailable'));
		expect(await deletion).toBe(outcome === 'success');
		expect(invalidate).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});
});

describe('WorkflowLibrary navigation', () => {
	it('maximizes the library and returns from editing to the stored draft', async () => {
		const { workspace } = createWorkspace();
		workspace.showLibrary();
		mountLibrary({ workspace, modal: true });
		await fireEvent.click(await screen.findByRole('button', { name: 'Maximize dialog' }));
		expect(screen.getByRole('button', { name: 'Restore dialog' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'New' }));
		expect(workspace.editorDraftId).not.toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Open Workflows/i }));
		expect(workspace.editorDraftId).toBeNull();
		expect(workspace.storedDrafts).toHaveLength(1);
		workspace.destroy();
	});

	it('suspends editor navigation and naming while keeping local close available', async () => {
		const { workspace } = createWorkspace();
		const draft = workspace.createDraft();
		workspace.showEditor(draft.id);
		mountLibrary({ workspace, modal: true });
		const name = { name: 'Workflow name' };
		const back = { name: 'Open Workflows library' };
		await fireEvent.input(await screen.findByRole('textbox', name), {
			target: { value: 'Local edits' },
		});

		workspace.setOwner(null);
		await waitFor(() => expect(screen.queryByRole('textbox', name)).toBeNull());
		expect(screen.queryByRole('button', back)).toBeNull();
		expect(workspace.editorDraftId).toBe(draft.id);

		workspace.setOwner('owner-a');
		expect(await screen.findByRole('textbox', name)).toHaveProperty('value', 'Local edits');
		expect(screen.getByRole('button', back)).toBeTruthy();
		expect(workspace.draft(draft.id)).toBe(draft);

		workspace.setOwner(null);
		await waitFor(() => expect(screen.queryByRole('button', back)).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		expect(workspace.libraryOpen).toBe(false);
		workspace.setOwner('owner-a');
		expect(workspace.openDraft(draft.id)?.title).toBe('Local edits');
		workspace.destroy();
	});

	it('edits the mobile draft name in one labelled dialog header and persists it on close', async () => {
		const { workspace } = createWorkspace();
		workspace.showLibrary();
		mountLibrary({ workspace, modal: true, presentation: 'mobile' });
		await fireEvent.click(await screen.findByRole('button', { name: 'New' }));
		const dialog = screen.getByRole('dialog', { name: 'Workflows' });
		const name = within(dialog).getByRole('textbox', { name: 'Workflow name' });
		const header = name.closest('[data-slot="dialog-header"]');
		expect(header?.querySelector('[data-workflow-save-status]')).toBeTruthy();
		expect(dialog.querySelectorAll('[data-workflow-editor-heading]')).toHaveLength(1);
		expect(dialog.querySelector('[data-workflow-editor-surface]')).toBeTruthy();
		const title = 'A long workflow name for a narrow phone screen';
		await fireEvent.input(name, { target: { value: title } });
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
		expect(workspace.libraryOpen).toBe(false);
		expect(workspace.storedDrafts[0]?.title).toBe(title);
		workspace.destroy();
	});

	it('opens no duplicate dialog or draft after switching owners', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({ definitions: [head] });
		const pending = Promise.withResolvers<WorkflowBundleResponse>();
		definitionApi.bundle.mockReturnValueOnce(pending.promise);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(await screen.findByRole('button', { name: /More actions for Synthetic/ }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Duplicate' }));
		await waitFor(() => expect(definitionApi.bundle).toHaveBeenCalledOnce());
		workspace.setOwner('owner-b');
		await flushMicrotasks();
		pending.resolve({ bundleDigest: head.bundleDigest, bundle: bundleFor(head.bundleDigest) });
		await flushMicrotasks();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(screen.queryByRole('dialog')).toBeNull();
		workspace.destroy();
	});

	it('publishes a new identity with the original source and defaults only', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		const bundle = {
			...bundleFor(head.bundleDigest),
			runDefaults: { permissionMode: 'plan' as const },
		};
		definitionApi.list.mockResolvedValue({ definitions: [head] });
		definitionApi.bundle.mockResolvedValue({ bundleDigest: head.bundleDigest, bundle });
		const { workspace, publishDefinition } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(
			await screen.findByRole('button', { name: /More actions for Synthetic/ }),
		);
		const duplicate = await screen.findByRole('menuitem', { name: 'Duplicate' });
		expect(screen.getAllByRole('menuitem')).toHaveLength(3);
		await fireEvent.click(duplicate);
		const dialog = await screen.findByRole('dialog');
		const submit = within(dialog).getByRole('button', { name: 'Duplicate' });
		await waitFor(() => expect(submit).toHaveProperty('disabled', false));
		await fireEvent.click(submit);
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(0));
		const [request] = publishDefinition.mock.calls[0];
		expect(request.definitionId).not.toBe(head.definitionId);
		expect(request.expectedRevision).toBeUndefined();
		expect(request.bundle).toEqual(bundle);
		expect(workflowApi.startWorkflow).not.toHaveBeenCalled();
		workspace.destroy();
	});

	async function editSavedDefaults(validate?: WorkflowWorkspaceDeps['validate']) {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({ definitions: [head] });
		const { workspace, publishDefinition } = createWorkspace({ validate });
		mountLibrary({ workspace });
		await fireEvent.click(
			await screen.findByRole('button', { name: /More actions for Synthetic/ }),
		);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Run defaults' }));
		const dialog = within(await screen.findByRole('dialog', { name: 'Save workflow' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Run defaults' }));
		await fireEvent.change(await screen.findByLabelText(/Garcon Script restriction/), {
			target: { value: 'off' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
		const submit = (await dialog.findByRole('button', { name: 'Save' })) as HTMLButtonElement;
		return { head, workspace, publishDefinition, submit, dialog };
	}

	it('shows the validation diagnostic when edited defaults cannot be saved', async () => {
		const message = 'Model and project must use the same executor';
		const { workspace, publishDefinition, submit, dialog } = await editSavedDefaults(
			async ({ bundle, draftRevision }) => ({
				...validationResponse(),
				draftRevision,
				diagnostics: bundle.runDefaults?.scriptPermissions === 'off'
					? [{ severity: 'error', code: 'executor-mismatch', message }]
					: [],
			}),
		);
		expect((await dialog.findByRole('alert')).textContent).toContain(message);
		expect(submit.disabled).toBe(true);
		expect(publishDefinition).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('retries validation without losing edited defaults and re-enables Save', async () => {
		const validation = Promise.withResolvers<WorkflowValidateResponse>();
		let attempts = 0;
		const { workspace, submit, dialog } = await editSavedDefaults(async ({ bundle, draftRevision }) => {
			if (bundle.runDefaults?.scriptPermissions === 'off') {
				attempts += 1;
				if (attempts === 1) return validation.promise;
			}
			return { ...validationResponse(), draftRevision };
		});
		await waitFor(() => expect(attempts).toBe(1));
		expect(dialog.getByText('Checking…')).toBeTruthy();
		expect(submit.disabled).toBe(true);
		validation.reject(new Error('Validation temporarily unavailable'));
		expect((await dialog.findByRole('alert')).textContent).toContain(
			'Validation temporarily unavailable',
		);
		expect(submit.disabled).toBe(true);
		await fireEvent.click(dialog.getByRole('button', { name: 'Retry' }));
		await waitFor(() => expect(submit.disabled).toBe(false));
		expect(attempts).toBe(2);
		expect(dialog.queryByText('Validation temporarily unavailable')).toBeNull();
		workspace.destroy();
	});

	it('saves defaults against the selected revision without starting it', async () => {
		const { head, workspace, publishDefinition, submit } = await editSavedDefaults();
		await waitFor(() => expect(submit.disabled).toBe(false));
		await fireEvent.click(submit);
		await waitFor(() => expect(publishDefinition).toHaveBeenCalledTimes(1));
		expect(publishDefinition.mock.calls[0][0]).toMatchObject({
			definitionId: head.definitionId,
			expectedRevision: 2,
			bundle: { runDefaults: { scriptPermissions: 'off' } },
		});
		expect(workflowApi.startWorkflow).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('sets the first declared role default from the saved workflow menu and reopens it', async () => {
		let head = definition('saved-a', 2);
		let bundle = bundleFor(head.bundleDigest);
		definitionApi.list.mockImplementation(async () => ({ definitions: [head] }));
		definitionApi.detail.mockImplementation(async () => ({ definition: head, revisions: [head] }));
		definitionApi.bundle.mockImplementation(async () => ({ bundleDigest: head.bundleDigest, bundle }));
		definitionApi.validate.mockResolvedValue({
			...validationResponse(),
			program: {
				name: 'Review',
				inputs: { reviewer: 'model' },
				actions: [{
					id: 'review', kind: 'agent',
					settings: { dynamicModel: true }, choices: [], signals: {},
				}],
			},
		} satisfies WorkflowValidateResponse);
		const { workspace, publishDefinition } = createWorkspace();
		publishDefinition.mockImplementation(async (request) => {
			bundle = request.bundle;
			head = definition(head.definitionId, head.revision + 1);
			return head;
		});
		const modelCatalog = launchModelCatalog();
		modelCatalog.agentModels = { claude: [{ value: 'example', label: 'Example' }] };
		modelCatalog.agentMetadata = { claude: nativeCatalogAgent('claude', modelCatalog.agentModels.claude) };
		mountLibrary({ workspace, modelCatalog });
		async function openDefaults() {
			await fireEvent.click(await screen.findByRole('button', { name: /More actions for Synthetic/ }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Run defaults' }));
			await fireEvent.click(await screen.findByRole('button', { name: 'Run defaults' }));
			return within(await screen.findByRole('group', { name: 'reviewer' }));
		}
		const role = await openDefaults();
		await fireEvent.click(role.getByRole('button', { name: 'Choose a model' }));
		await fireEvent.click(await screen.findByRole('option', { name: /Example/ }));
		await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
		const submit = document.querySelector('[data-workflow-save-submit]') as HTMLButtonElement;
		await waitFor(() => expect(submit.disabled).toBe(false));
		await fireEvent.click(submit);
		await waitFor(() => expect(submit.isConnected).toBe(false));
		expect(publishDefinition.mock.calls[0][0]).toMatchObject({
			expectedRevision: 2,
			bundle: { runDefaults: { inputDefaults: { reviewer: { agentId: 'claude', model: 'example' } } } },
		});
		expect((await openDefaults()).getByRole('button', { name: /Example/ })).toBeTruthy();
		expect(workflowApi.startWorkflow).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('focuses the delete confirmation and cancels without deleting', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({ definitions: [head] });
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(await screen.findByRole('button', { name: /More actions for Synthetic/ }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Delete workflow' }));
		const dialog = await screen.findByRole('dialog');
		await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(workflowApi.deleteWorkflowDefinition).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('keeps a failed deletion open for retry and removes only the selected definition', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({ definitions: [head] });
		const pending = Promise.withResolvers<void>();
		workflowApi.deleteWorkflowDefinition
			.mockReturnValueOnce(pending.promise)
			.mockResolvedValueOnce(undefined);
		const { workspace } = createWorkspace();
		const { notifications } = mountLibrary({ workspace });
		await fireEvent.click(
			await screen.findByRole('button', { name: /More actions for Synthetic/ }),
		);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Delete workflow' }));
		const confirm = await screen.findByRole('button', { name: 'Delete workflow' });
		await fireEvent.click(confirm);
		expect(confirm).toHaveProperty('disabled', true);
		await fireEvent.click(confirm);
		expect(workflowApi.deleteWorkflowDefinition).toHaveBeenCalledOnce();
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		pending.reject(new Error('Unavailable'));
		await waitFor(() => expect(notifications.items.at(-1)?.message).toBe('Unavailable'));
		definitionApi.list.mockResolvedValue({ definitions: [] });
		await fireEvent.click(screen.getByRole('button', { name: 'Delete workflow' }));
		const deletion = workflowApi.deleteWorkflowDefinition.mock.calls[0][0];
		expect(deletion).toEqual({
			definitionId: head.definitionId,
			expectedHead: 2,
			requestId: expect.stringMatching(/.+/),
		});
		expect(workflowApi.deleteWorkflowDefinition.mock.calls).toEqual([[deletion], [deletion]]);
		await waitFor(() => expect(screen.queryByRole('button', { name: head.name })).toBeNull());
		workspace.destroy();
	});

	it('filters the sidebar by definition identity and edits the published revision', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic saved')],
		});
		const { workspace } = createWorkspace();
		const { hostProps } = mountLibrary({ workspace });
		await fireEvent.click(await screen.findByRole('button', { name: 'View runs' }));
		expect(hostProps.onviewruns).toHaveBeenCalledWith('saved-a');
		expect(document.querySelector('[data-workflow-library-run]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
		await waitFor(() => expect(workspace.editorDraftId).not.toBeNull());
		expect(workspace.draft(workspace.editorDraftId!)?.published?.definitionId).toBe('saved-a');
		workspace.destroy();
	});

	it('marks cached save indicators unverified on invalidation and refreshes only on explicit retry', async () => {
		const head = definition('saved-a', 2, 'Synthetic saved');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 2,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [prompt] });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		const detailCalls = definitionApi.detail.mock.calls.length;
		const definitionLists = definitionApi.list.mock.calls.length;
		const saveEpoch = workspace.saveEpoch;

		workspace.invalidate();
		await waitFor(() => expect(screen.getByText("Couldn't check the latest save")).toBeTruthy());
		expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
		expect(definitionApi.detail).toHaveBeenCalledTimes(detailCalls);
		expect(definitionApi.list).toHaveBeenCalledTimes(definitionLists);
		expect(workspace.saveEpoch).toBe(saveEpoch);

		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		expect(definitionApi.detail).toHaveBeenCalledTimes(detailCalls + 1);
		expect(workspace.saveEpoch).toBe(saveEpoch);
		workspace.destroy();
	});
});

describe('WorkflowLibrary catalog and details', () => {
	it('loads one saved workflow list and opens shared details without another list fetch', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic saved')],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		const row = await screen.findByRole('button', { name: /Revision 2/ });
		expect(definitionApi.list).toHaveBeenCalledTimes(1);
		await fireEvent.click(row);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		expect(document.querySelector('[data-workflow-definition-details]')).not.toBeNull();
		expect(definitionApi.list).toHaveBeenCalledTimes(1);
		expect(definitionApi.detail).toHaveBeenCalledWith(
			'saved-a',
			undefined,
			expect.any(AbortSignal),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-detail-close]') as HTMLButtonElement,
		);
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-definition-details]')).toBeNull(),
		);
		workspace.destroy();
	});

	it('retries failed catalog loads and loads the next catalog page', async () => {
		const head = definition('saved-a', 2, 'Synthetic first');
		const second = definition('saved-b', 1, 'Synthetic second');
		definitionApi.list
			.mockRejectedValueOnce(new Error('Synthetic catalog failure'))
			.mockResolvedValueOnce({
				definitions: [head],
				nextCursor: 'cursor-1',
			} satisfies WorkflowDefinitionsResponse)
			.mockResolvedValueOnce({
				definitions: [second],
			} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		expect(await screen.findByText('Synthetic catalog failure')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(await screen.findByRole('button', { name: 'Synthetic first' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		expect(await screen.findByRole('button', { name: 'Synthetic second' })).toBeTruthy();
		expect(definitionApi.list.mock.calls.map(([cursor]) => cursor)).toEqual([
			undefined,
			undefined,
			'cursor-1',
		]);
		workspace.destroy();
	});

	it('refreshes the catalog after a save invalidation', async () => {
		const initial = definition('saved-a', 2, 'Synthetic before');
		const updated = definition('saved-a', 3, 'Synthetic after');
		definitionApi.list
			.mockResolvedValueOnce({ definitions: [initial] } satisfies WorkflowDefinitionsResponse)
			.mockResolvedValueOnce({ definitions: [updated] } satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		expect(await screen.findByRole('button', { name: 'Synthetic before' })).toBeTruthy();
		workspace.noteDefinitionSaved(updated);
		expect(await screen.findByRole('button', { name: 'Synthetic after' })).toBeTruthy();
		expect(definitionApi.list).toHaveBeenCalledTimes(2);
		workspace.destroy();
	});

	it('watches schedule details only while visible and owner ready', async () => {
		const get = vi.fn(async () => ({
			snapshot: { revision: 1, prompts: [], runLog: [] },
			workflowPromptIds: [],
		}));
		const schedules = new ScheduledPromptsStore({ get });
		schedules.applySnapshot({ revision: 1, prompts: [], runLog: [] });
		const { workspace } = createWorkspace();
		const { view, hostProps } = mountLibrary({ workspace, schedules });
		await waitFor(() => expect(get).toHaveBeenCalled());
		await view.rerender({ ...hostProps, visible: false });
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		await view.rerender({ ...hostProps, visible: true });
		await waitFor(() => expect(schedules.snapshot).not.toBeNull());
		workspace.setOwner(null);
		await waitFor(() => expect(workspace.ownerReady).toBe(false));
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		workspace.setOwner('owner-a');
		await waitFor(() => expect(schedules.snapshot).not.toBeNull());
		view.unmount();
		await waitFor(async () => {
			await schedules.refreshIfLoaded();
			expect(schedules.snapshot).toBeNull();
		});
		workspace.destroy();
	});

	it('renders schedule review beside schedules and opens scheduled prompts on selection', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 2,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const { workspace } = createWorkspace();
		const { appShell } = mountLibrary({ workspace, prompts: [prompt] });
		await waitFor(() =>
			expect(
				document.querySelector('[data-workflow-library-schedule="schedule-synthetic"]'),
			).not.toBeNull(),
		);
		const scheduleRow = document.querySelector(
			'[data-workflow-library-schedule="schedule-synthetic"]',
		) as HTMLElement;
		const link = within(scheduleRow).getByRole('button', {
			name: /^Synthetic schedule Next start:/,
		});
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		expect(screen.getByText('Uses latest save')).toBeTruthy();
		await fireEvent.click(link);
		expect(appShell.showScheduledPrompts).toBe(true);
		expect(appShell.scheduledPromptFocusId).toBe('schedule-synthetic');
		workspace.destroy();
	});
});

describe('WorkflowLibrary actions', () => {
	it('creates drafts from the header only while the owner is ready', async () => {
		const { workspace } = createWorkspace({ owner: null });
		const { openWorkflowSurface } = mountLibrary({ workspace });
		const newButton = screen.getByRole('button', { name: 'New' }) as HTMLButtonElement;
		expect(newButton.disabled).toBe(true);
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		workspace.setOwner('owner-a');
		await waitFor(() => expect(newButton.disabled).toBe(false));
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		const firstId = Object.keys(workspace.drafts)[0];
		expect(workspace.editorDraftId).toBe(firstId);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.setOwner(null);
		await waitFor(() => expect(newButton.disabled).toBe(true));
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		await fireEvent.click(newButton);
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		workspace.setOwner('owner-a');
		await waitFor(() => expect(newButton.disabled).toBe(false));
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		workspace.destroy();
	});

	it('duplicates an open draft and removes a closed draft after confirmation', async () => {
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await fireEvent.click(screen.getByRole('button', { name: 'New' }));
		const originalId = Object.keys(workspace.drafts)[0];
		await fireEvent.click(screen.getByRole('button', { name: 'Duplicate draft' }));
		expect(Object.keys(workspace.drafts)).toHaveLength(1);
		const copy = Object.values(workspace.drafts).find((draft) => draft.id !== originalId);
		expect(copy).toBeTruthy();
		workspace.disposeSurface(workflowEditorSurface(originalId));
		workspace.refreshStoredDrafts();
		const deleteButtons = await screen.findAllByRole('button', { name: 'Delete draft' });
		await fireEvent.click(deleteButtons[0]);
		const dialog = await screen.findByRole('dialog');
		expect(dialog.textContent).toContain('Saved workflows and runs are not affected.');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Delete draft' }));
		await waitFor(() =>
			expect(document.querySelector(`[data-workflow-library-draft="${originalId}"]`)).toBeNull(),
		);
		expect(workspace.storedDrafts).toHaveLength(0);
		workspace.destroy();
	});

	it('publishes an imported bundle only after naming and confirming it', async () => {
		const { workspace, publishDefinition } = createWorkspace();
		mountLibrary({ workspace });
		const bundle = bundleFor('synthetic');
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		await fireEvent.change(input, {
			target: { files: [new File([JSON.stringify(bundle)], 'example.json')] },
		});
		const dialog = await screen.findByRole('dialog');
		expect(publishDefinition).not.toHaveBeenCalled();
		await fireEvent.input(within(dialog).getByRole('textbox'), {
			target: { value: 'Example copy' },
		});
		const submit = within(dialog).getByRole('button', { name: 'Import' });
		await waitFor(() => expect(submit).toHaveProperty('disabled', false));
		await fireEvent.click(submit);
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(0));
		expect(publishDefinition).toHaveBeenCalledWith(
			expect.objectContaining({ name: 'Example copy', bundle }),
		);
		expect(workflowApi.startWorkflow).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('imports valid source, resets the input on failures and reports read and size errors', async () => {
		const { workspace } = createWorkspace();
		const { notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const bundle: WorkflowBundle = {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'main.py',
			files: { 'main.py': 'workflow(name="Synthetic import", run=run)\n' },
		};
		await fireEvent.change(input, {
			target: {
				files: [
					new File([JSON.stringify(bundle)], 'synthetic.workflow.json', {
						type: 'application/json',
					}),
				],
			},
		});
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(1));
		expect(input.value).toBe('');
		const draftId = Object.keys(workspace.drafts)[0];
		expect(workspace.drafts[draftId].published).toBeNull();
		expect(workspace.drafts[draftId].source.content).toContain('Synthetic import');
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(await screen.findByRole('dialog')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));

		await fireEvent.change(input, {
			target: { files: [new File(['{'], 'broken.json', { type: 'application/json' })] },
		});
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toContain('it is not valid JSON'),
		);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(input.value).toBe('');

		const unreadable = new File(['ignored'], 'unreadable.json', { type: 'application/json' });
		Object.defineProperty(unreadable, 'text', {
			value: () => Promise.reject(new Error('Synthetic read failure')),
		});
		await fireEvent.change(input, { target: { files: [unreadable] } });
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toBe('This file could not be read.'),
		);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);

		const large = new File(['x'], 'large.json', { type: 'application/json' });
		Object.defineProperty(large, 'size', { value: 64 * 1024 * 1024 + 1 });
		const read = vi.spyOn(large, 'text');
		await fireEvent.change(input, { target: { files: [large] } });
		await waitFor(() =>
			expect(notifications.items.at(-1)?.message).toContain('the file is too large'),
		);
		expect(read).not.toHaveBeenCalled();
		expect(input.value).toBe('');
		workspace.destroy();
	});

	it('drops a stale import completion after the owner changes during file text reading', async () => {
		const { workspace } = createWorkspace();
		const { notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'late.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		workspace.setOwner('owner-b');
		workspace.setOwner('owner-a');
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Late synthetic", run=run)\n' },
			}),
		);
		await change;
		await Promise.resolve();
		await Promise.resolve();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops a stale import completion after the library becomes hidden', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'late.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Hidden synthetic", run=run)\n' },
			}),
		);
		await change;
		await Promise.resolve();
		await Promise.resolve();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops an import completion after hiding and reopening before file text resolves', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'reopened.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Reopened synthetic", run=run)\n' },
			}),
		);
		await change;
		await flushMicrotasks();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('drops a stale import read failure notification after hiding and reopening', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'reopened-failure.json', {
			type: 'application/json',
		});
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		reply.reject(new Error('Synthetic read failure'));
		await change;
		await flushMicrotasks();
		expect(notifications.items).toHaveLength(0);
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		workspace.destroy();
	});

	it('drops an import completion after the presentation window changes', async () => {
		const { workspace } = createWorkspace();
		const { view, hostProps, notifications, openWorkflowSurface } = mountLibrary({ workspace });
		const input = document.querySelector('[data-workflow-import-input]') as HTMLInputElement;
		const reply = Promise.withResolvers<string>();
		const file = new File(['placeholder'], 'window.json', { type: 'application/json' });
		Object.defineProperty(file, 'text', { value: () => reply.promise });
		const change = fireEvent.change(input, { target: { files: [file] } });
		await view.rerender({ ...hostProps, presentation: 'window-2' });
		reply.resolve(
			JSON.stringify({
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'workflow(name="Window synthetic", run=run)\n' },
			}),
		);
		await change;
		await flushMicrotasks();
		expect(Object.keys(workspace.drafts)).toHaveLength(0);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(notifications.items).toHaveLength(0);
		workspace.destroy();
	});

	it('runs latest and earlier saves, opens linked or copied drafts and restores into a dirty draft', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		const offlineLocal = { ...localExecutor, availability: 'offline' } satisfies ExecutorSnapshot;
		const { openWorkflowSurface } = mountLibrary({
			workspace,
			executors: createExecutors([offlineLocal]),
		});
		const openSaved = async () => {
			const row = await waitFor(() => {
				const found = document.querySelector(
					'[data-workflow-library-definition="saved-a"]',
				) as HTMLButtonElement | null;
				if (!found) throw new Error('Missing saved workflow row');
				return found;
			});
			await fireEvent.click(row);
			await waitFor(() =>
				expect(screen.getByRole('button', { name: 'Run latest save' })).toHaveProperty(
					'disabled',
					false,
				),
			);
		};
		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'Run latest save' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-launch-context]')).not.toBeNull(),
		);
		expect(
			document
				.querySelector('[data-workflow-launch-context]')
				?.getAttribute('data-workflow-launch-context'),
		).toBe('saved');
		expect(within(screen.getByRole('dialog')).getByRole('button', { name: 'Run' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await openSaved();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const runEarlier = await screen.findByRole('button', { name: 'Run this earlier save' });
		await waitFor(() => expect(runEarlier).toHaveProperty('disabled', false));
		await fireEvent.click(runEarlier);
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-launch-context]')).not.toBeNull(),
		);
		expect(
			document
				.querySelector('[data-workflow-launch-context]')
				?.getAttribute('data-workflow-launch-context'),
		).toBe('earlier');
		expect(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'Start earlier save' }),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		await openSaved();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const editCopy = await screen.findByRole('button', { name: 'Edit as copy' });
		await waitFor(() => expect(editCopy).toHaveProperty('disabled', false));
		await fireEvent.click(editCopy);
		await waitFor(() => expect(Object.keys(workspace.drafts)).toHaveLength(1));
		const copy = Object.values(workspace.drafts)[0];
		expect(copy.published).toBeNull();
		expect(copy.source.content).toContain('sha256:saved-a-1');
		expect(workspace.editorDraftId).toBe(copy.id);

		await openSaved();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit latest save' }));
		await waitFor(() => expect(workspace.editorDraftId).not.toBe(copy.id));
		const linked = Object.values(workspace.drafts).find((draft) => draft.id !== copy.id)!;
		expect(linked.published).toEqual({
			definitionId: 'saved-a',
			revision: 2,
			bundleDigest: 'sha256:saved-a-2',
		});

		await openSaved();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const restore = await screen.findByRole('button', { name: /Restore this save/ });
		await waitFor(() => expect(restore).toHaveProperty('disabled', false));
		await fireEvent.click(restore);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		await fireEvent.click(confirm);
		await waitFor(() => expect(workspace.editorDraftId).not.toBe(linked.id));
		const restored = Object.values(workspace.drafts).find(
			(draft) => draft.id !== copy.id && draft.id !== linked.id,
		)!;
		expect(restored.published).toEqual({
			definitionId: 'saved-a',
			revision: 2,
			bundleDigest: 'sha256:saved-a-2',
		});
		expect(restored.source.content).toBe('# sha256:saved-a-1');
		expect(restored.dirty).toBe(true);
		expect(workspace.editorDraftId).toBe(restored.id);
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});
});

describe('WorkflowLibrary dialog fencing', () => {
	it('clears transient dialogs when the owner changes directly', async () => {
		definitionApi.list.mockResolvedValue({
			definitions: [definition('saved-a', 2, 'Synthetic choice')],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });

		await openSavedLaunch();
		workspace.setOwner('owner-b');
		await waitFor(() => expect(document.querySelector('[data-workflow-launch]')).toBeNull());
		workspace.destroy();
	});

	it('unmounts schedule reviews on hide and ignores late review results', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const prompt: ScheduledPrompt = {
			id: 'schedule-synthetic',
			enabled: true,
			name: 'Synthetic schedule',
			schedule: { type: 'once', nextRunAt: '2099-01-01T09:00:00Z' },
			target: {
				type: 'published-workflow',
				definitionId: head.definitionId,
				revision: 1,
				target: { executorId: 'local', projectPath: '/synthetic', agentId: 'shell' },
				inputs: {},
				budget: { maxLaunches: 1 },
				remainingFirings: 1,
			},
			prompt: 'Synthetic workflow',
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		};
		const bundleReply = Promise.withResolvers<WorkflowBundleResponse>();
		definitionApi.bundle.mockReturnValue(bundleReply.promise);
		const { workspace } = createWorkspace();
		const { view, hostProps } = mountLibrary({ workspace, prompts: [prompt] });
		const review = await screen.findByRole('button', { name: 'Review & update' });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull(),
		);
		await fireEvent.click(review);
		await waitFor(() => expect(definitionApi.bundle).toHaveBeenCalled());
		await view.rerender({ ...hostProps, visible: false });
		await waitFor(() =>
			expect(document.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull(),
		);
		bundleReply.resolve({ bundleDigest: head.bundleDigest, bundle: bundleFor(head.bundleDigest) });
		await flushMicrotasks();
		expect(document.querySelector('[data-slot="schedule-dialog-stub"]')).toBeNull();
		expect(definitionApi.validate).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('ignores a stale start after hiding and opening another launch', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		const workspaceContext = createWorkspaceContext(
			[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
			'chat-local',
		).context;
		const { view, hostProps, openWorkflowSurface } = mountLibrary({
			workspace,
			workspaceContext,
			modelCatalog: launchModelCatalog(),
		});
		const firstReply = Promise.withResolvers<{ run: WorkflowRun }>();
		await openSavedLaunch();
		await beginPendingStart(firstReply);
		await view.rerender({ ...hostProps, visible: false });
		await view.rerender({ ...hostProps, visible: true });
		await openSavedLaunch();
		firstReply.resolve({ run: listedRun(900, { runId: 'run-stale-start' }) });
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-launch]')).not.toBeNull();
		expect(workspace.run('run-stale-start')).toBeNull();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		workspace.destroy();
	});

	it('does not navigate a start into a different window after presentation changes', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		const { workspace } = createWorkspace();
		const workspaceContext = createWorkspaceContext(
			[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
			'chat-local',
		).context;
		const { view, hostProps, openWorkflowSurface } = mountLibrary({
			workspace,
			workspaceContext,
			modelCatalog: launchModelCatalog(),
		});
		const reply = Promise.withResolvers<{ run: WorkflowRun }>();
		await openSavedLaunch();
		await beginPendingStart(reply);
		await view.rerender({ ...hostProps, presentation: 'window-2' });
		reply.resolve({ run: listedRun(901, { runId: 'run-window-start' }) });
		await flushMicrotasks();
		expect(openWorkflowSurface).not.toHaveBeenCalled();
		expect(workspace.run('run-window-start')).toBeNull();
		workspace.destroy();
	});

	it.each([true, false])(
		'closes the modal and opens a saved run (surface succeeds %s)',
		async (opens) => {
			const head = definition('saved-a', 2, 'Synthetic choice');
			definitionApi.list.mockResolvedValue({
				definitions: [head],
			} satisfies WorkflowDefinitionsResponse);
			const { workspace } = createWorkspace();
			const workspaceContext = createWorkspaceContext(
				[{ id: 'chat-local', executorId: 'local', projectPath: '/synthetic/project' }],
				'chat-local',
			).context;
			workspace.showLibrary();
			const { openWorkflowSurface, view, notifications } = mountLibrary({
				workspace,
				workspaceContext,
				modelCatalog: launchModelCatalog(),
			});
			const surface = Promise.withResolvers<undefined>();
			openWorkflowSurface.mockReturnValueOnce(surface.promise);
			const reply = Promise.withResolvers<{ run: WorkflowRun }>();
			await openSavedLaunch();
			await beginPendingStart(reply);
			const runId = '1730000000000000';
			reply.resolve({ run: listedRun(902, { runId }) });
			await waitFor(() =>
				expect(openWorkflowSurface).toHaveBeenCalledWith(workflowRunSurface(runId), 'window-1'),
			);
			expect(workspace.libraryOpen).toBe(false);
			view.unmount();
			if (opens) surface.resolve(undefined);
			else surface.reject(new Error('Synthetic open failure'));
			await surface.promise.catch(() => {});
			expect(notifications.items.map((item) => item.message)).toEqual(
				opens ? [] : [`Started workflow ${runId}. Failed to open view.`],
			);
			expect(workflowApi.startWorkflow).toHaveBeenCalledTimes(1);
			workspace.destroy();
		},
	);
});

describe('WorkflowLibrary refresh stability', () => {
	it('preserves the selected earlier save and restore review across a refresh', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		const runEarlier = await screen.findByRole('button', { name: 'Run this earlier save' });
		await waitFor(() => expect(runEarlier).toHaveProperty('disabled', false));
		await fireEvent.click(
			document.querySelector('[data-workflow-restore-save]') as HTMLButtonElement,
		);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		const priorDigest = () =>
			document.querySelector('[data-workflow-restore-prior] code')?.getAttribute('title');
		expect(priorDigest()).toBe('sha256:saved-a-1');
		const refresh = document.querySelector('[data-workflow-library-refresh]') as HTMLButtonElement;
		await waitFor(() => expect(refresh.disabled).toBe(false));
		await fireEvent.click(refresh);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(definitionApi.detail).toHaveBeenCalledTimes(2));
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-restore-confirm]')).not.toBeNull();
		expect(priorDigest()).toBe('sha256:saved-a-1');
		expect(screen.getByRole('button', { name: 'Restore into draft' })).toHaveProperty(
			'disabled',
			false,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull(),
		);
		expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
			'disabled',
			false,
		);
		expect(screen.queryByRole('button', { name: 'Run latest save' })).toBeNull();
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});

	it('keeps selection and restore review stable when a refresh supersedes a catalog page load', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		const late = definition('saved-b', 1, 'Synthetic late');
		const moreReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const refreshReply = Promise.withResolvers<WorkflowDefinitionsResponse>();
		const signals: AbortSignal[] = [];
		definitionApi.list.mockImplementation((cursor, signal) => {
			signals.push(signal);
			if (cursor === 'c1') return moreReply.promise;
			if (signals.length === 1) {
				return Promise.resolve({
					definitions: [head],
					nextCursor: 'c1',
				} satisfies WorkflowDefinitionsResponse);
			}
			return refreshReply.promise;
		});
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-restore-save]') as HTMLButtonElement,
		);
		const confirm = await screen.findByRole('button', { name: 'Restore into draft' });
		await waitFor(() => expect(confirm).toHaveProperty('disabled', false));
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		expect(signals[1].aborted).toBe(false);
		workspace.noteDefinitionSaved(head);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(3));
		expect(signals[1].aborted).toBe(true);
		moreReply.resolve({ definitions: [late], nextCursor: 'c2' });
		refreshReply.resolve({ definitions: [head] } satisfies WorkflowDefinitionsResponse);
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-restore-confirm]')).not.toBeNull();
		expect(
			document.querySelector('[data-workflow-restore-prior] code')?.getAttribute('title'),
		).toBe('sha256:saved-a-1');
		expect(document.querySelector('[data-workflow-library-definition="saved-b"]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull(),
		);
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});

	it('keeps a delayed catalog page unverified after a save hint', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		const page = Promise.withResolvers<WorkflowDefinitionsResponse>();
		definitionApi.list
			.mockResolvedValueOnce({ definitions: [head], nextCursor: 'c1' })
			.mockReturnValueOnce(page.promise);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [schedulePrompt(head.definitionId, 2)] });
		await screen.findByText('Uses latest save');
		await fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		workspace.saveHeads.markStale();
		page.resolve({ definitions: [head] });
		await flushMicrotasks();
		expect(workspace.saveHeads.reviewStatus(head.definitionId, 2)).toBe('stale');
		expect(screen.queryByText('Uses latest save')).toBeNull();
		workspace.destroy();
	});

	it('does not relabel a failed head as current when loading a later catalog page', async () => {
		const head = definition('saved-a', 2, 'Synthetic scheduled');
		const later = definition('saved-b', 1, 'Synthetic later');
		definitionApi.list
			.mockResolvedValueOnce({
				definitions: [head],
				nextCursor: 'c1',
			} satisfies WorkflowDefinitionsResponse)
			.mockRejectedValueOnce(new Error('Synthetic page failure'))
			.mockResolvedValueOnce({ definitions: [later] } satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockRejectedValue(new Error('Synthetic head failure'));
		const { workspace } = createWorkspace();
		mountLibrary({ workspace, prompts: [schedulePrompt(head.definitionId, 2)] });
		await waitFor(() => expect(screen.getByText('Uses latest save')).toBeTruthy());
		workspace.invalidateDefinitionCatalog();
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(screen.getByText("Couldn't check the latest save")).toBeTruthy());
		const loadMore = screen.getByRole('button', { name: 'Load more' }) as HTMLButtonElement;
		await waitFor(() => expect(loadMore.disabled).toBe(false));
		await fireEvent.click(loadMore);
		await waitFor(() => expect(definitionApi.list).toHaveBeenCalledTimes(3));
		await flushMicrotasks();
		expect(screen.getByText("Couldn't check the latest save")).toBeTruthy();
		expect(screen.queryByText('Uses latest save')).toBeNull();
		expect(document.querySelector('[data-workflow-library-definition="saved-b"]')).not.toBeNull();
		workspace.destroy();
	});

	it('refreshes latest save metadata while keeping an earlier save selected', async () => {
		const head = definition('saved-a', 2, 'Synthetic choice');
		const older = definition('saved-a', 1, 'Synthetic choice');
		const nextHead = definition('saved-a', 3, 'Synthetic choice');
		definitionApi.list.mockResolvedValue({
			definitions: [head],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: head,
			revisions: [head, older],
		} satisfies WorkflowDefinitionResponse);
		const { workspace } = createWorkspace();
		mountLibrary({ workspace });
		await openSavedDetails();
		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', { name: 'History' }),
		);
		await fireEvent.click(
			document.querySelector('[data-workflow-revision="1"]') as HTMLInputElement,
		);
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		definitionApi.list.mockResolvedValue({
			definitions: [nextHead],
		} satisfies WorkflowDefinitionsResponse);
		definitionApi.detail.mockResolvedValue({
			definition: nextHead,
			revisions: [nextHead, head, older],
		} satisfies WorkflowDefinitionResponse);
		workspace.noteDefinitionSaved(nextHead);
		await waitFor(() =>
			expect(
				document
					.querySelector('[data-workflow-latest-save]')
					?.getAttribute('data-workflow-latest-save'),
			).toBe('3'),
		);
		await flushMicrotasks();
		expect(document.querySelector('[data-workflow-selected-earlier]')).not.toBeNull();
		expect(screen.getByRole('button', { name: 'Run this earlier save' })).toHaveProperty(
			'disabled',
			false,
		);
		expect(screen.queryByRole('button', { name: 'Run latest save' })).toBeNull();
		expect(document.querySelector('[data-workflow-revision="2"]')).not.toBeNull();
		expect(definitionApi.validate).toHaveBeenCalledTimes(2);
		expect(definitionApi.validate).toHaveBeenLastCalledWith(
			expect.objectContaining({ draftRevision: 1 }),
			expect.any(AbortSignal),
		);
		workspace.destroy();
	});
});
