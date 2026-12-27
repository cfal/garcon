import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { BashToolUseMessage } from '$shared/chat-types';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import { WORKFLOW_SEMANTICS, type WorkflowBundle } from '$shared/workflow-types';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowRunDetail } from '$shared/workflow-types';
import * as workflowApi from '$lib/api/workflows.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import {
	WorkflowRunSession,
	type WorkflowRunApi,
	type WorkflowRunSessionOptions,
} from '$lib/workflows/runs/workflow-run-session.svelte.js';
import {
	memoryRunReceiptStorage,
	WORKFLOW_RUN_RECEIPT_LIMIT,
	WorkflowRunReceipts,
} from '$lib/workflows/runs/workflow-run-receipts.js';
import { outstanding, pendingDecision, reviewLoopTrace, validateResponse, workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { subscribeWorkspaceEvents } from '$lib/events/workspace-router.js';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
import { parseStartIntent } from '$lib/workflows/launch/workflow-launch.svelte.js';
import { MemoryIntentReceiptStorage } from '$lib/workflows/__tests__/workflow-receipt-storage.js';
import WorkflowRunSurfaceTestHost from './WorkflowRunSurfaceTestHost.svelte';

afterEach(cleanup);
afterEach(() => vi.restoreAllMocks());

function detail(overrides: Partial<WorkflowRunDetail> = {}): WorkflowRunDetail {
	return {
		run: {
			runId: 'run-synthetic',
			name: 'Synthetic run',
			status: 'needs-attention',
			archived: false,
			bundleDigest: 'sha256:synthetic-review',
			journalVersion: 2,
			isUnsaved: false,
			origin: { kind: 'manual' },
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		},
		inputs: {},
		launchTarget: { executorId: 'local', projectPath: '/synthetic', agentId: 'claude' },
		launchBudget: { maxLaunches: 3 },
		budget: { launchesUsed: 0, maxLaunches: 3 },
		trace: [],
		pending: [],
		outstanding: outstanding(),
		...overrides,
	};
}

const never = () => new Promise<never>(() => undefined);

function runApi(response: WorkflowRunDetail, overrides: Partial<WorkflowRunApi>): WorkflowRunApi {
	return {
		getRun: vi.fn(async () => response),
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
		...overrides,
	};
}

function mount(
	response: WorkflowRunDetail,
	overrides: Partial<WorkflowRunApi> = {},
	options: WorkflowRunSessionOptions = {},
	sessions: ChatSessionsStore = new ChatSessionsStore(),
) {
	const session = new WorkflowRunSession(
		'run-synthetic',
		runApi(response, overrides),
		{ read: () => null, write: () => undefined, remove: () => undefined, removeAll: () => undefined },
		{
			loadEditorRuntime: never,
			editorSettings: () => ({
				editorThemeId: 'standard-light',
				wordWrap: false,
				showLineNumbers: true,
				fontSize: 12,
			}),
		},
		options,
	);
	const conversation = new ConversationUiState();
	const showChatInWindow = vi.fn();
	const openWorkflowSurface = vi.fn();
	const receipt = new WorkflowIntentReceipt(new MemoryIntentReceiptStorage(), 'rerun', parseStartIntent);
	const workflows = {
		ownerReady: true,
		run: () => session,
		saveHeads: new WorkflowSaveHeads(),
		publishedStartReceipt: () => receipt,
	};
	const workspace = {
		closeSurface: vi.fn(),
		showChatInWindow,
		showChatInCurrentWindow: vi.fn(),
		openWorkflowSurface,
	};
	const rendered = render(WorkflowRunSurfaceTestHost, {
		conversation,
		sessions,
		workflows,
		workspace,
		settings: createLocalSettingsStore(),
		runId: 'run-synthetic',
	});
	return Object.assign(session, { rendered, sessions, conversation, showChatInWindow, openWorkflowSurface });
}

function decisionForm(): HTMLFormElement {
	const form = document.querySelector<HTMLFormElement>('[data-workflow-fixture-form]');
	if (!form) throw new Error('decision form is not rendered');
	return form;
}

async function requestChanges(feedback: string): Promise<void> {
	const form = decisionForm();
	await fireEvent.click(within(form).getByRole('radio', { name: 'changes_requested' }));
	const field = within(form).getByRole('textbox', { name: 'feedback (text)' });
	await fireEvent.input(field, { target: { value: feedback } });
}

function parallelDecisions(): WorkflowRunDetail {
	const trace = reviewLoopTrace().slice(0, 4);
	trace[1] = { ...trace[1], status: 'pending' };
	trace[3] = { ...trace[3], status: 'pending' };
	return detail({
		run: { ...detail().run, status: 'awaiting-decision' },
		trace,
		pending: [pendingDecision('op-review-1', 1), pendingDecision('op-review-2', 2)],
	});
}

describe('WorkflowRunSurface', () => {
	it('shows the resolved destination before approving a late bypass on an agent step', async () => {
		const decide = vi.fn<WorkflowRunApi['decide']>(() => new Promise(() => undefined));
		const pendingBypass = { executorId: 'remote', projectPath: '/review', providerRevision: 12, permissionMode: 'bypassPermissions' as const };
		const operation = { ...reviewLoopTrace()[0], status: 'pending' as const };
		const pending = { ...pendingDecision(operation.id, 1), kind: operation.kind, choices: [], pendingBypass };
		const session = mount(detail({ trace: [operation], pending: [pending] }), { decide });
		const submit = await screen.findByRole('button', { name: 'Submit with bypass' });
		expect(submit.parentElement?.textContent).toContain('/review');
		expect(submit.parentElement?.textContent).toContain('Full bypass');
		expect(screen.queryByRole('button', { name: 'Record decision' })).toBeNull();
		expect(decide).not.toHaveBeenCalled();
		await fireEvent.click(submit);
		await waitFor(() => expect(decide).toHaveBeenCalledWith(expect.objectContaining({
			operationId: operation.id, bypassSettings: pendingBypass, approveBypass: true,
		})));
		session.dispose();
	});

	it('requires an explicit live choice before submission and presents it before metadata', async () => {
		const decide = vi.fn<WorkflowRunApi['decide']>(() => new Promise(() => undefined));
		const session = mount(parallelDecisions(), { decide });
		const form = await waitFor(() => decisionForm());
		const submit = within(form).getByRole('button', { name: 'Record decision' });
		expect(form.compareDocumentPosition(document.querySelector('[data-workflow-inspector] dl')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect(within(form).queryByRole('radio', { checked: true })).toBeNull();
		expect(submit).toHaveProperty('disabled', true);
		await fireEvent.submit(form);
		expect(decide).not.toHaveBeenCalled();
		await fireEvent.click(within(form).getByRole('radio', { name: 'approved' }));
		expect(submit).toHaveProperty('disabled', false);
		session.dispose();
	});

	it('shows the first actionable decision without a click or a redundant live badge', async () => {
		const validation = validateResponse();
		validation.program!.actions[2].prompt = 'Publish synthetic notes?';
		const validate = vi.spyOn(workflowApi, 'validateWorkflow').mockResolvedValue(validation);
		const session = mount(parallelDecisions(), {
			getBundle: async () => ({
				bundleDigest: validation.bundleDigest,
				bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {}' } },
			}),
		});
		expect(await screen.findByText('Publish synthetic notes?')).toBeTruthy();
		await session.refresh();
		expect(validate).toHaveBeenCalledTimes(1);
		await waitFor(() => expect(decisionForm().dataset.workflowFixtureForm).toContain('op-review-1'));
		expect(screen.queryByText('Select an operation to inspect it.')).toBeNull();
		expect(screen.queryByText('Live run')).toBeNull();
		expect(decisionForm().contains(document.activeElement)).toBe(false);
		session.dispose();
	});

	it('extends with the labeled bypass action and no separate approval control', async () => {
		const previewBudget = vi.fn<WorkflowRunApi['previewBudget']>(async () => ({
			previewDigest: 'sha256:synthetic-budget',
			bundleDigest: 'sha256:synthetic-review',
			inputsDigest: 'sha256:synthetic-inputs',
			semanticsVersion: WORKFLOW_SEMANTICS,
			actions: [],
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: true,
			budget: { maxLaunches: 13 },
			diagnostics: [],
		}));
		const pending = Promise.withResolvers<never>();
		const extendBudget = vi.fn<WorkflowRunApi['extendBudget']>(() => pending.promise);
		const session = mount(detail({ run: { ...detail().run, status: 'running' } }), {
			previewBudget,
			extendBudget,
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Extend budget' }));
		const dialog = within(await screen.findByRole('dialog'));
		await fireEvent.click(dialog.getByRole('button', { name: 'Preview' }));
		const extend = await dialog.findByRole('button', { name: 'Extend with bypass' });
		expect(dialog.queryByRole('checkbox')).toBeNull();
		await fireEvent.click(extend);
		await waitFor(() => expect(extendBudget).toHaveBeenCalledTimes(1));
		expect(extendBudget.mock.calls[0][0]).toMatchObject({ confirmBypass: true });
		await fireEvent.click(dialog.getByRole('button', { name: 'Close' }));
		pending.reject(new Error('Budget request failed'));
		await waitFor(() => expect(session.pendingAction).toBeNull());
		const retry = within(screen.getByRole('dialog'));
		expect(retry.getByText(/Budget request failed/)).toBeTruthy();
		expect(retry.getByRole('button', { name: 'Extend with bypass' })).toHaveProperty(
			'disabled',
			false,
		);
		session.dispose();
	});

	it.each(['agent', 'resume_agent'] as const)(
		'tracks Script approval activity for a blocking %s without opening the chat',
		async (kind) => {
			const chatId = '1700000000000001';
			const trace = reviewLoopTrace();
			trace[0] = {
				...trace[0],
				kind,
				status: 'running',
				attempts: [{ number: 1, status: 'running', chatId }],
			};
			const session = mount(detail({ run: { ...detail().run, status: 'running' }, trace }));
			session.sessions.byId = {
				[chatId]: chat(chatId, { isProcessing: true, activityStatus: 'pending-user-action' }),
			};
			const open = { name: /Open chat.*write/ };
			await fireEvent.click(await screen.findByRole('button', open));
			expect(session.showChatInWindow).toHaveBeenCalledWith(chatId, 'window-main');
			expect(document.querySelector('[data-workflow-decision]')).toBeNull();
			session.sessions.patchChat(chatId, { activityStatus: 'working' });
			await waitFor(() => expect(screen.queryByRole('button', open)).toBeNull());
			session.sessions.patchChat(chatId, { activityStatus: 'pending-user-action' });
			expect(await screen.findByRole('button', open)).toBeTruthy();
			session.sessions.patchChat(chatId, { isProcessing: false, processingPhase: null });
			await session.refresh();
			expect(screen.getByRole('button', open)).toBeTruthy();
			session.sessions.patchChat(chatId, { activityStatus: 'complete' });
			await waitFor(() => expect(screen.queryByRole('button', open)).toBeNull());
		},
	);

	it.each(['start-agent', 'resume_agent', 'get_turn'] as const)(
		'shows one Script approval for %s with a pending receipt read',
		async (kind) => {
			const chatId = '1700000000000001';
			const receipt = {
				kind: 'chat',
				chatId,
				turnId: 'current',
				receiptId: 'accepted',
				delivery: 'started',
			} as const;
			const submit = {
				...reviewLoopTrace()[0],
				kind,
				receipt,
				attempts: [{ number: 1, status: 'completed' as const, chatId }],
			};
			const read = {
				...submit,
				id: 'read',
				kind: 'get_turn' as const,
				status: 'pending' as const,
				attempts: [],
			};
			const history = {
				...read,
				id: 'old',
				status: 'completed' as const,
				receipt: { ...receipt, turnId: 'old' },
				turn: {
					kind: 'chat' as const,
					chatId,
					turnId: 'old',
					delivery: 'started' as const,
					status: 'completed' as const,
					text: 'done',
					checkpoint: null,
					error: null,
				},
			};
			const trace = kind === 'get_turn' ? [history, read] : [history, submit, read];
			const session = mount(detail({ trace }));
			session.sessions.byId = { [chatId]: chat(chatId, { activityStatus: 'pending-user-action' }) };
			const open = { name: /Open chat.*write/ };
			await fireEvent.click(await screen.findByRole('button', open));
			expect(session.showChatInWindow).toHaveBeenCalledWith(chatId, 'window-main');
			session.sessions.patchChat(chatId, { activityStatus: 'working' });
			await waitFor(() => expect(screen.queryByRole('button', open)).toBeNull());
			session.dispose();
		},
	);

	it('ignores settled receipts when an unrelated turn later requests approval', async () => {
		const chatId = '1700000000000001';
		const receipt = {
			kind: 'chat',
			chatId,
			turnId: 'finished',
			receiptId: 'accepted',
			delivery: 'started',
		} as const;
		const submit = { ...reviewLoopTrace()[0], kind: 'start-agent' as const, receipt };
		const read = {
			...submit,
			id: 'read',
			kind: 'get_turn' as const,
			turn: {
				kind: 'chat' as const,
				chatId,
				turnId: 'finished',
				delivery: 'started' as const,
				status: 'completed' as const,
				text: 'done',
				error: null,
				checkpoint: null,
			},
		};
		const session = mount(detail({ trace: [submit, read] }));
		session.sessions.byId = { [chatId]: chat(chatId, { activityStatus: 'pending-user-action' }) };
		await session.refresh();
		expect(screen.queryByText(/Review agent permission requests/)).toBeNull();
		session.dispose();
	});

	it('routes a pending agent permission to the running chat separately from workflow decisions', async () => {
		const chatId = '1700000000000001';
		const trace = reviewLoopTrace();
		trace[0] = { ...trace[0], status: 'running', attempts: [{ number: 1, status: 'running', chatId }] };
		const session = mount(detail({ run: { ...detail().run, status: 'running' }, trace }));
		session.conversation.updatePendingPermissionsForChat(chatId, () => [{
			chatId,
			permissionOccurrenceId: 'synthetic-request',
			requestedTool: new BashToolUseMessage('', 'synthetic-tool', 'pwd'),
		}]);
		await fireEvent.click(await screen.findByRole('button', { name: /Open chat.*write/ }));
		expect(session.showChatInWindow).toHaveBeenCalledWith(chatId, 'window-main');
		expect(document.querySelector('[data-workflow-decision]')).toBeNull();
		session.conversation.clearPendingPermissionsForChat(chatId);
		await waitFor(() => expect(screen.queryByText(/Review agent permission requests/)).toBeNull());
	});

	it('keeps the pinned source of an unsaved chat run without offering Run again', async () => {
		const run = {
			...detail().run,
			status: 'completed' as const,
			origin: { kind: 'chat' as const, chatId: '1700000000000001' },
			isUnsaved: true,
		};
		const session = mount(detail({ run }), {
			getBundle: async () => ({
				bundleDigest: run.bundleDigest,
				bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {}' } },
			}),
		});
		await waitFor(() => expect(session.bundle?.files['main.py']).toBe('return {}'));
		expect(screen.getByText('Started by chat')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Run again' })).toBeNull();
		session.dispose();
	});

	function prepareRerun(options: { runName?: string; definitionName?: string } = {}) {
		const run = {
			...detail().run,
			status: 'completed' as const,
			published: { definitionId: 'example', revision: 4 },
			...(options.runName !== undefined ? { name: options.runName } : {}),
		};
		const bundle: WorkflowBundle = {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'main.py',
			files: {
				'main.py':
					'async def run(wf, inputs): return inputs["topic"]\nworkflow(name="Example", inputs={"topic":"text"}, run=run)',
			},
			runDefaults: { projectSpec: { kind: 'project', executorId: 'local', projectPath: '/saved' } },
		};
		const launchTarget: WorkflowRunDetail['launchTarget'] = {
			executorId: 'remote',
			projectPath: '/checkout',
			agentId: 'claude',
			projectSpec: { kind: 'project', executorId: 'remote', projectPath: '/checkout' },
			modelSpec: {
				kind: 'model',
				executorId: 'remote',
				agentId: 'claude',
				model: 'reviewer',
				apiProviderId: null,
				modelEndpointId: null,
				thinkingMode: null,
			},
		};
		const inputs = { topic: 'Synthetic review' };
		const launchBudget = { maxLaunches: 2 };
		vi.spyOn(workflowApi, 'validateWorkflow').mockResolvedValue({
			draftRevision: 4,
			bundleDigest: run.bundleDigest,
			diagnostics: [],
			program: { name: 'Example', inputs: { topic: 'text' }, actions: [] },
		});
		const session = mount(
			detail({
				run,
				inputs,
				launchTarget,
				launchBudget,
				budget: { launchesUsed: 3, maxLaunches: 5 },
			}),
			{ getBundle: async () => ({ bundleDigest: run.bundleDigest, bundle }) },
		);
		const definition = {
			...run.published,
			name: options.definitionName ?? run.name,
			bundleDigest: run.bundleDigest,
		};
		const head = vi.spyOn(workflowDefinitionApi, 'detail').mockResolvedValue({
			definition: { ...definition, revision: 5, bundleDigest: 'sha256:newer' },
			revisions: [definition],
		});
		vi.spyOn(workflowApi, 'previewWorkflow').mockImplementation(async (request) => ({
			previewDigest: 'sha256:preview',
			bundleDigest: run.bundleDigest,
			inputsDigest: 'sha256:inputs',
			semanticsVersion: WORKFLOW_SEMANTICS,
			actions: [],
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: false,
			budget: request.budget,
			diagnostics: [],
		}));
		const start = vi.spyOn(workflowApi, 'startWorkflow').mockResolvedValue({
			run: { ...run, runId: 'run-new' },
		});
		return { session, head, start, definition, run, inputs, launchTarget, launchBudget };
	}

	async function rerun(title: string, label: string) {
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		const dialog = within(await screen.findByRole('dialog', { name: title }));
		await fireEvent.click(dialog.getByRole('button', { name: 'Preview' }));
		const button = await dialog.findByRole('button', { name: label });
		await waitFor(() => expect(button).toHaveProperty('disabled', false));
		await fireEvent.click(button);
	}

	it.each([true, false])('links the chat of the exact save on Run again (earlier: %s)', async earlier => {
		const { head, definition } = prepareRerun();
		const pinned = { ...definition, savedByChatId: '1000000000000001' };
		head.mockResolvedValue({
			definition: earlier ? { ...definition, revision: 5, savedByChatId: '1000000000000002' } : pinned,
			revisions: [pinned],
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		const dialog = within(await screen.findByRole('dialog', { name: /Synthetic run/ }));
		expect(dialog.getByRole('link', { name: pinned.savedByChatId }).getAttribute('href')).toContain(pinned.savedByChatId);
	});

	it('opens Run again without an author when history no longer lists the pinned version', async () => {
		const { head, definition } = prepareRerun();
		head.mockResolvedValue({
			definition: { ...definition, revision: 5, savedByChatId: '1000000000000002' },
			revisions: [],
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		const dialog = await screen.findByRole('dialog', { name: 'Run an earlier save of Synthetic run' });
		expect(within(dialog).queryByText(/Saved by/)).toBeNull();
	});

	it('passes the original remote target and launch cap to Run again after revalidation', async () => {
		const { session, start, run, inputs, launchTarget, launchBudget } = prepareRerun();
		await rerun('Run an earlier save of Synthetic run', 'Start earlier save');
		await waitFor(() =>
			expect(session.openWorkflowSurface).toHaveBeenCalledWith(
				{ id: 'workflow-run:run-new', type: 'workflow-run', runId: 'run-new' },
				'window-main',
			),
		);
		expect(session.openWorkflowSurface).toHaveBeenCalledTimes(1);
		expect(start.mock.calls[0][0]).toMatchObject({
			source: { published: run.published },
			inputs,
			target: launchTarget,
			budget: launchBudget,
		});
		session.dispose();
	});

	it('blocks a fresh Run again when the saved definition is unavailable', async () => {
		const { head, start } = prepareRerun();
		head.mockRejectedValue(new Error('Deleted'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		expect(await screen.findByText(/The saved workflow could not be loaded/)).toBeTruthy();
		expect(document.querySelector('[data-workflow-launch]')).toBeNull();
		expect(start).not.toHaveBeenCalled();
	});

	async function reopenAfterDeletion() {
		const { session, head, start, definition } = prepareRerun();
		head
			.mockResolvedValueOnce({ definition, revisions: [] })
			.mockRejectedValue(new Error('Deleted'));
		start.mockRejectedValueOnce(new TypeError('Lost response'));
		await rerun('Run Synthetic run', 'Run');
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-start-uncertain]')).not.toBeNull(),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		return { session, head, start };
	}

	it('retries the same Run again request after a lost response and definition deletion', async () => {
		const { session, head, start } = await reopenAfterDeletion();
		await rerun('Run Synthetic run', 'Retry start');
		await waitFor(() =>
			expect(session.openWorkflowSurface).toHaveBeenCalledWith(
				{ id: 'workflow-run:run-new', type: 'workflow-run', runId: 'run-new' },
				'window-main',
			),
		);
		expect(session.openWorkflowSurface).toHaveBeenCalledTimes(1);
		expect(head).toHaveBeenCalledTimes(2);
		expect(start.mock.calls[1][0]).toEqual(start.mock.calls[0][0]);
	});

	it('blocks fresh starts after discarding the pending request for a deleted save', async () => {
		const { start } = await reopenAfterDeletion();
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Discard unknown start' }));
		expect(await screen.findByText(/The saved workflow could not be loaded/)).toBeTruthy();
		expect(document.querySelector('[data-workflow-launch]')).toBeNull();
		expect(start).toHaveBeenCalledTimes(1);
	});

	it('blocks Run again when validation reports a different bundle', async () => {
		const bundle = { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'main.py', files: { 'main.py': 'return {}' } } as const;
		const validate = vi.spyOn(workflowApi, 'validateWorkflow').mockResolvedValue({
			draftRevision: 4, bundleDigest: 'sha256:other', diagnostics: [],
			program: { name: 'Example', inputs: {}, actions: [] },
		});
		mount(detail({ run: { ...detail().run, status: 'completed', published: { definitionId: 'example', revision: 4 } } }), {
			getBundle: async () => ({ bundleDigest: 'sha256:synthetic-review', bundle }),
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Run again' }));
		expect(validate).toHaveBeenCalledWith({ draftRevision: 4, bundle }, expect.anything());
		expect(await screen.findByText(/The saved workflow could not be loaded/)).toBeTruthy();
		expect(document.querySelector('[data-workflow-launch]')).toBeNull();
	});

	it('keeps the original workflow name in Run again after the run display name changes', async () => {
		const { session, start, run, inputs, launchTarget, launchBudget } = prepareRerun({
			runName: 'Renamed run label',
			definitionName: 'Original workflow name',
		});
		expect(await screen.findByRole('heading', { name: 'Renamed run label' })).toBeTruthy();
		await rerun('Run an earlier save of Original workflow name', 'Start earlier save');
		await waitFor(() => expect(start).toHaveBeenCalledOnce());
		expect(start.mock.calls[0][0]).toMatchObject({
			source: { published: run.published },
			inputs,
			target: launchTarget,
			budget: launchBudget,
		});
		expect(screen.queryByRole('dialog', { name: /Renamed run label/ })).toBeNull();
		session.dispose();
	});

	it('keeps the original workflow name when Run again matches the current save', async () => {
		const { head, start, run, inputs, launchTarget, launchBudget } = prepareRerun({
			runName: 'Renamed run label',
			definitionName: 'Original workflow name',
		});
		head.mockResolvedValue({
			definition: {
				definitionId: 'example',
				name: 'Original workflow name',
				revision: 4,
				bundleDigest: run.bundleDigest,
			},
			revisions: [],
		});
		await rerun('Run Original workflow name', 'Run');
		await waitFor(() => expect(start).toHaveBeenCalledOnce());
		expect(start.mock.calls[0][0]).toMatchObject({
			source: { published: run.published },
			inputs,
			target: launchTarget,
			budget: launchBudget,
		});
	});

	it.each([
		{ status: 'completed' as const, archived: false, isArchived: false },
		{ status: 'completed' as const, archived: true, isArchived: true },
		{ status: 'running' as const, archived: false, isArchived: false },
	])('updates the live run heading on workflows-invalidated without a journal change (%o)', async ({ status, archived, isArchived }) => {
		let summaryName = 'Original run title';
		const listChats = vi.fn(async () =>
			chatListResponse({
				workflowRuns: [
					workflowSidebarRun('run-synthetic', {
						name: summaryName,
						isArchived,
						journalVersion: 2,
						updatedAt: '2026-12-11T00:00:00Z',
					}),
				],
			}),
		);
		const sessions = new ChatSessionsStore({ listChats });
		await sessions.refreshChats();

		const response = detail({
			run: {
				...detail().run,
				name: 'Original run title',
				status,
				archived,
				published: { definitionId: 'example', revision: 4 },
				journalVersion: 2,
				updatedAt: '2026-12-11T00:00:00Z',
			},
		});
		const getRun = vi.fn(async () => response);
		const session = mount(response, { getRun }, {}, sessions);
		await session.refresh();

		const fixture = openPushFixture();
		const unsubscribe = subscribeWorkspaceEvents(fixture.ws, {
			apiProviders: { invalidate: vi.fn() },
			chatBoardInvalidations: { publish: vi.fn() },
			executors: new ExecutorsStore(),
			preambles: { refreshIfLoaded: vi.fn() },
			preambleSelections: { publish: vi.fn() },
			remoteSettings: { applyBroadcast: vi.fn() },
			scheduledPrompts: { refreshIfLoaded: vi.fn() },
			snippets: { refreshIfLoaded: vi.fn() },
			ticketsInvalidations: { publish: vi.fn() },
			chatSessions: sessions,
			workflows: { invalidate: vi.fn() },
		});
		try {
			expect(await screen.findByRole('heading', { name: 'Original run title' })).toBeTruthy();
			const fetchesBefore = getRun.mock.calls.length;

			summaryName = 'Renamed run label';
			fixture.send({ type: 'workflows-invalidated', revision: 1 });

			await waitFor(() =>
				expect(screen.getByRole('heading', { name: 'Renamed run label' })).toBeTruthy(),
			);
			expect(sessions.workflowRuns[0]?.name).toBe('Renamed run label');
			expect(session.detail?.run.name).toBe('Original run title');
			expect(session.detail?.run.journalVersion).toBe(2);
			expect(session.detail?.run.updatedAt).toBe('2026-12-11T00:00:00Z');
			expect(session.detail?.inputs).toEqual(response.inputs);
			expect(getRun.mock.calls.length).toBe(fetchesBefore);
		} finally {
			unsubscribe();
			fixture.close();
			session.dispose();
		}
	});

	it('displays the frozen revision and result without the unlimited budget sentinel', async () => {
		mount(detail({
			run: { ...detail().run, status: 'completed', published: { definitionId: 'example', revision: 4 } },
			result: 'Synthetic result',
			budget: { launchesUsed: 2, maxLaunches: 0xffffffff },
		}));
		expect(await screen.findByText('Synthetic result')).toBeTruthy();
		expect(screen.getByText('Revision 4')).toBeTruthy();
		expect(document.body.textContent).not.toContain('4294967295');
	});

	it('keeps Stop available while a failed run still has work outstanding', async () => {
		const session = mount(detail({
			run: { ...detail().run, status: 'failed' },
			outstanding: outstanding({ claimedAttempts: 1, canArchive: false }),
		}));
		await waitFor(() => expect(document.querySelector('[data-workflow-stop]')).toBeTruthy());
		expect(screen.queryByRole('button', { name: 'Extend budget' })).toBeNull();
		session.dispose();
	});

	it('explains a failed run that has no operations', async () => {
		const session = mount(
			detail({
				run: { ...detail().run, status: 'failed' },
				diagnostic: {
					severity: 'error',
					code: 'WORKFLOW_BUNDLE_UNSUPPORTED',
					message: 'The pinned workflow uses an unsupported runtime version.',
				},
			}),
		);
		await waitFor(() =>
			expect(screen.getByRole('alert').textContent).toContain('unsupported runtime version'),
		);
		expect(screen.getByText('No operations yet.')).toBeTruthy();
		expect(screen.getByText('0 of 3 launches used')).toBeTruthy();
		session.dispose();
	});

	it('says more decisions are waiting only when the head page reports a truncated pending list', async () => {
		const pending = [pendingDecision('op-review-1', 1)];
		const trace = reviewLoopTrace().slice(0, 2);
		const awaiting = { ...detail().run, status: 'awaiting-decision' as const };
		const truncated = mount(detail({ run: awaiting, trace, pending, pendingTruncated: true }));
		await waitFor(() =>
			expect(screen.getByText(/More decisions are waiting than are listed/).getAttribute('role')).toBe('status'),
		);
		truncated.dispose();
		cleanup();
		const complete = mount(detail({ run: awaiting, trace, pending }));
		await waitFor(() => expect(screen.getByText('Awaiting decision')).toBeTruthy());
		expect(document.querySelector('[data-workflow-pending-truncated]')).toBeNull();
		complete.dispose();
	});

	it('pauses every run action except Stop while the shown trace is stale', async () => {
		const session = mount(parallelDecisions());
		session.traceView.select('op-review-1');
		await waitFor(() => decisionForm());
		await fireEvent.click(within(decisionForm()).getByRole('radio', { name: 'approved' }));
		session.traceStale = true;
		await waitFor(() => expect(document.querySelector('[data-workflow-trace-stale]')?.getAttribute('role')).toBe('status'));
		const submit = within(decisionForm()).getByRole('button', { name: 'Record decision' }) as HTMLButtonElement;
		expect(submit.disabled).toBe(true);
		expect((screen.getByRole('button', { name: 'Extend budget' }) as HTMLButtonElement).disabled).toBe(true);
		expect((document.querySelector('[data-workflow-stop]') as HTMLButtonElement).disabled).toBe(false);
		session.traceStale = false;
		await waitFor(() => expect(document.querySelector('[data-workflow-trace-stale]')).toBeNull());
		expect(submit.disabled).toBe(false);
		session.dispose();
	});

	it('falls back to a generic explanation when needs-attention has no diagnostic', async () => {
		const session = mount(detail());
		await waitFor(() => expect(screen.getByText(/This run needs attention/)).toBeTruthy());
		session.dispose();
	});

	it('shows attempt reasons for the selected operation in the live inspector', async () => {
		const trace = reviewLoopTrace().slice(0, 1);
		trace[0] = {
			...trace[0],
			status: 'unknown',
			attempts: [{
				number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true, reason: 'The executor disconnected after dispatch.',
			}],
		};
		const session = mount(
			detail({
				run: { ...detail().run, status: 'running' },
				trace,
				outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
			}),
		);
		session.traceView.select('op-write');
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-attempt-reason]')?.textContent).toBe(
				'The executor disconnected after dispatch.',
			),
		);
		expect(screen.getByRole('button', { name: 'Abandon run' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
		session.dispose();
	});

	it.each([
		['get_turn', 'failed'],
		['start-agent', 'completed'],
	] as const)('allows abandonment without retry on an eligible %s attempt', async (kind, status) => {
		const operation = { ...reviewLoopTrace()[0], kind, status, attempts: [{ number: 1, status, canAbandon: true }] };
		const retry = vi.fn<WorkflowRunApi['retry']>();
		const session = mount(detail({
			trace: [operation],
			outstanding: outstanding({ canAbandon: true }),
		}), { retry });
		try {
			session.traceView.select(operation.id);
			expect(await screen.findByRole('button', { name: 'Abandon run' })).toBeTruthy();
			expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
			expect(await session.retry(operation.id, 1)).toBe(false);
			expect(retry).not.toHaveBeenCalled();
		} finally {
			session.dispose();
		}
	});

	it('offers Retry for a failed workspace read but never for an exact workspace Stop', async () => {
		const operation = { ...reviewLoopTrace()[0], kind: 'workspace' as const, status: 'failed' as const, result: undefined };
		const trace: WorkflowRunDetail['trace'] = [
			{
				...operation,
				id: 'op-stop',
				actionId: 'workspace:stop_agent',
				attempts: [{ number: 1, status: 'failed', reason: 'The turn could not be stopped.' }],
			},
			{
				...operation,
				id: 'op-read',
				actionId: 'workspace:read_chat',
				attempts: [{ number: 1, status: 'failed' }, { number: 2, status: 'failed', canRetry: true }],
			},
		];
		const retry = vi.fn<WorkflowRunApi['retry']>(async () => ({ run: detail().run }));
		const session = mount(detail({ trace }), { retry });
		try {
			session.traceView.select('op-stop');
			await screen.findByText('The turn could not be stopped.');
			expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
			expect(await session.retry('op-stop', 1)).toBe(false);
			expect(await session.retry('op-read', 1)).toBe(false);
			expect(retry).not.toHaveBeenCalled();

			session.traceView.select('op-read');
			await fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));
			expect(retry).toHaveBeenCalledExactlyOnceWith({
				runId: 'run-synthetic',
				operationId: 'op-read',
				attempt: 2,
				requestId: expect.any(String),
			});
		} finally {
			session.dispose();
		}
	});

	it('keeps typed decision feedback per operation and submits only the selected operation', async () => {
		const decide = vi.fn<WorkflowRunApi['decide']>(() => new Promise(() => undefined));
		const session = mount(parallelDecisions(), { decide });
		session.traceView.select('op-review-1');
		await waitFor(() => decisionForm());
		await requestChanges('Feedback for A');

		await fireEvent.click(document.querySelector<HTMLButtonElement>('[data-workflow-decision="op-review-2"]')!);
		await waitFor(() =>
			expect(decisionForm().getAttribute('data-workflow-fixture-form')).toContain('op-review-2'),
		);
		expect(within(decisionForm()).queryByRole('textbox', { name: 'feedback (text)' })).toBeNull();
		await requestChanges('Feedback for B');

		session.rendered.rerender({ visible: false });
		await waitFor(() => expect(document.querySelector('[data-workflow-fixture-form]')).toBeNull());
		session.rendered.rerender({ visible: true });
		await waitFor(() => decisionForm());
		expect(
			(within(decisionForm()).getByRole('textbox', { name: 'feedback (text)' }) as HTMLInputElement).value,
		).toBe('Feedback for B');

		session.traceView.select('op-review-1');
		await waitFor(() =>
			expect(
				(within(decisionForm()).getByRole('textbox', { name: 'feedback (text)' }) as HTMLInputElement).value,
			).toBe('Feedback for A'),
		);
		session.traceView.select('op-review-2');
		await waitFor(() =>
			expect(decisionForm().getAttribute('data-workflow-fixture-form')).toContain('op-review-2'),
		);
		await fireEvent.click(within(decisionForm()).getByRole('button', { name: 'Record decision' }));
		expect(decide).toHaveBeenCalledTimes(1);
		expect(decide.mock.calls[0][0]).toMatchObject({
			operationId: 'op-review-2',
			choice: 'changes_requested',
			fields: { feedback: 'Feedback for B' },
		});

		session.traceView.select('op-review-1');
		await waitFor(() =>
			expect(decisionForm().getAttribute('data-workflow-fixture-form')).toContain('op-review-1'),
		);
		const submit = within(decisionForm()).getByRole('button', { name: 'Record decision' }) as HTMLButtonElement;
		expect(submit.disabled).toBe(true);
		await fireEvent.submit(decisionForm());
		expect(decide).toHaveBeenCalledTimes(1);
		session.dispose();
	});

	it('offers abandon on a stopped run and withholds archive while an unknown outcome is unresolved', async () => {
		const trace = reviewLoopTrace().slice(0, 2);
		trace[0] = { ...trace[0], status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }] };
		const session = mount(
			detail({
				run: { ...detail().run, status: 'stopped' },
				trace,
				outstanding: outstanding({ unknownAttempts: 2, canAbandon: true }),
			}),
		);
		session.traceView.select('op-write');
		await waitFor(() => expect(screen.getByRole('button', { name: 'Abandon run' })).toBeTruthy());
		expect(screen.queryByRole('button', { name: 'Archive' })).toBeNull();
		expect(document.querySelector('[data-workflow-unknown-outstanding]')?.textContent).toContain(
			'Attempts with unknown outcomes: 2. Archive becomes available once they are reconciled or the run is abandoned.',
		);
		session.dispose();
	});

	it('offers archive only when the head page says the whole run is archivable', async () => {
		const session = mount(
			detail({ run: { ...detail().run, status: 'stopped' }, outstanding: outstanding({ canArchive: true }) }),
		);
		await waitFor(() => expect(screen.getByRole('button', { name: 'Archive' })).toBeTruthy());
		expect(document.querySelector('[data-workflow-unknown-outstanding]')).toBeNull();
		session.dispose();
	});

	it('lets the operator reach page 11, abandon its unknown attempt and return to earlier pages', async () => {
		const operations = Array.from({ length: 12 }, (_, index) => ({
			...reviewLoopTrace()[0],
			id: `op-p${index + 1}`,
			occurrence: index + 1,
			causes: [{ kind: 'entry' as const }],
		}));
		operations[10] = {
			...operations[10], status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }],
		};
		let head = detail({
			run: { ...detail().run, status: 'stopped', journalVersion: 7 },
			outstanding: outstanding({ unknownAttempts: 1, canAbandon: true }),
		});
		const getRun = vi.fn<WorkflowRunApi['getRun']>(async (_runId, cursor) => {
			const index = cursor === undefined ? 0 : Number(cursor.replace('page-', ''));
			return {
				...head,
				trace: [operations[index]],
				...(index + 1 < operations.length ? { nextCursor: `page-${index + 1}` } : {}),
			};
		});
		const abandon = vi.fn<WorkflowRunApi['abandon']>(async () => {
			head = {
				...head,
				run: { ...head.run, status: 'abandoned', journalVersion: 8 },
				outstanding: outstanding({ unknownAttempts: 1, canArchive: true }),
			};
			return { run: head.run };
		});
		const session = mount(head, { getRun, abandon });
		await waitFor(() => expect(session.detail).not.toBeNull());
		for (let page = 2; page <= 10; page += 1) await session.loadMoreTrace();
		await fireEvent.click(await screen.findByRole('button', { name: 'Later operations' }));
		await waitFor(() => expect(screen.getByText('Showing operations from page 11.')).toBeTruthy());
		session.traceView.select('op-p11');
		await fireEvent.click(await screen.findByRole('button', { name: 'Abandon run' }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Abandon run' }));
		await waitFor(() => expect(abandon).toHaveBeenCalledTimes(1));
		expect(abandon.mock.calls[0][0]).toMatchObject({ operationId: 'op-p11', attempt: 1, journalVersion: 7 });
		await waitFor(() => expect(screen.getByRole('button', { name: 'Archive' })).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Earlier operations' }));
		await waitFor(() => expect(screen.queryByText('Showing operations from page 11.')).toBeNull());
		expect(session.model.nodes).toHaveLength(10);
		expect(screen.getByRole('button', { name: 'Later operations' })).toBeTruthy();
		session.dispose();
	});

	it('keeps Stop available while a submitted decision is still waiting for its reply', async () => {
		const decide = vi.fn<WorkflowRunApi['decide']>(() => new Promise(() => undefined));
		const stop = vi.fn<WorkflowRunApi['stop']>(() => new Promise(() => undefined));
		const session = mount(parallelDecisions(), { decide, stop });
		session.traceView.select('op-review-1');
		await waitFor(() => decisionForm());
		await fireEvent.click(within(decisionForm()).getByRole('radio', { name: 'approved' }));
		await fireEvent.click(within(decisionForm()).getByRole('button', { name: 'Record decision' }));
		expect(decide).toHaveBeenCalledTimes(1);
		const button = document.querySelector<HTMLButtonElement>('[data-workflow-stop]');
		expect(button?.disabled).toBe(false);
		await fireEvent.click(button as HTMLButtonElement);
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Stop' }));
		await waitFor(() => expect(stop).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(document.querySelector<HTMLButtonElement>('[data-workflow-stop]')?.disabled).toBe(true));
		session.dispose();
	});

	it('keeps Stop available when the browser receipt store is full', async () => {
		const storage = memoryRunReceiptStorage();
		for (let index = 0; index < WORKFLOW_RUN_RECEIPT_LIMIT; index += 1) {
			storage.write(`run-other/${index}`, JSON.stringify({ owner: 'owner-a', requestId: `r-${index}` }));
		}
		const stop = vi.fn<WorkflowRunApi['stop']>(async () => ({ run: { ...detail().run, status: 'stopped', journalVersion: 3 } }));
		const session = mount(
			detail({ run: { ...detail().run, status: 'running' } }),
			{ stop },
			{ receipts: new WorkflowRunReceipts(storage, () => 'owner-a') },
		);
		const button = (await waitFor(() => {
			const element = document.querySelector<HTMLButtonElement>('[data-workflow-stop]');
			if (!element) throw new Error('Stop is not rendered');
			return element;
		}));
		expect(button.disabled).toBe(false);
		await fireEvent.click(button);
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Stop' }));
		await waitFor(() => expect(stop).toHaveBeenCalledTimes(1));
		expect(stop.mock.calls[0][0]).toMatchObject({ runId: 'run-synthetic' });
		expect(storage.keys()).toHaveLength(WORKFLOW_RUN_RECEIPT_LIMIT);
		session.dispose();
	});

	it('enables budget extension only for a current preview without refusals', async () => {
		const previewBudget = vi.fn<WorkflowRunApi['previewBudget']>(async () => ({
			previewDigest: 'sha256:synthetic-budget',
			bundleDigest: 'sha256:synthetic-review',
			inputsDigest: 'sha256:synthetic-inputs',
			semanticsVersion: 'garcon-workflows/5 monty-1.7.0',
			actions: [],
			controllerActions: { scope: 'workspace', capabilities: [] },
			requiresBypassConfirmation: false,
			budget: { maxLaunches: 13 },
			diagnostics: [{ severity: 'error', code: 'unsupported', message: 'Unsupported' }],
		}));
		const extendBudget = vi.fn<WorkflowRunApi['extendBudget']>();
		const session = mount(detail({ run: { ...detail().run, status: 'running' } }), { previewBudget, extendBudget });
		await fireEvent.click(await screen.findByRole('button', { name: 'Extend budget' }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Preview' }));
		await waitFor(() => expect(previewBudget).toHaveBeenCalledTimes(1));
		expect(previewBudget.mock.calls[0][0]).toMatchObject({ journalVersion: 2, budget: { maxLaunches: 13 } });
		const extend = within(dialog).getByRole('button', { name: 'Extend budget' }) as HTMLButtonElement;
		await waitFor(() => expect(within(dialog).getByText(/Unsupported/)).toBeTruthy());
		expect(extend.disabled).toBe(true);
		await fireEvent.click(extend);
		expect(extendBudget).not.toHaveBeenCalled();
		session.dispose();
	});

	it('adds items to open intakes and actions after completed operations through the run session', async () => {
		const trace = reviewLoopTrace().slice(0, 2);
		trace[0] = { ...trace[0], status: 'running', attempts: [{ number: 1, status: 'running' }] };
		const addItem = vi.fn<WorkflowRunApi['addItem']>(() => new Promise(() => undefined));
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>();
		const session = mount(
			detail({
				run: { ...detail().run, status: 'running' },
				trace,
				additions: { actionIds: ['verify'], openSignals: { 'op-write': ['finding', 'question'] } },
			}),
			{ addItem, addOperation },
		);
		session.traceView.select('op-write');
		const itemForm = await waitFor(() => {
			const form = document.querySelector<HTMLFormElement>('[data-workflow-add-item="op-write"]');
			if (!form) throw new Error('add item form is not rendered');
			return form;
		});
		expect(document.querySelector('[data-workflow-add-operation]')).toBeNull();
		const add = within(itemForm).getByRole('button', { name: 'Add item' });
		await fireEvent.click(add);
		expect(within(itemForm).getByRole('alert').textContent).toBe('Enter an item key.');
		await fireEvent.input(within(itemForm).getByRole('textbox', { name: 'Item key' }), {
			target: { value: 'item-1' },
		});
		const data = within(itemForm).getByRole('textbox', { name: 'Data (JSON object)' });
		await fireEvent.input(data, { target: { value: '[1]' } });
		await fireEvent.click(add);
		expect(within(itemForm).getByRole('alert').textContent).toBe('Data must be a JSON object.');
		expect(addItem).not.toHaveBeenCalled();
		await fireEvent.change(within(itemForm).getByRole('combobox', { name: 'Signal' }), {
			target: { value: 'question' },
		});
		await fireEvent.input(data, { target: { value: '{"finding":"F-7"}' } });
		await fireEvent.click(add);
		expect(addItem).toHaveBeenCalledTimes(1);
		expect(addItem.mock.calls[0][0]).toMatchObject({
			runId: 'run-synthetic',
			producerOperationId: 'op-write',
			signalId: 'question',
			key: 'item-1',
			data: { finding: 'F-7' },
		});

		session.traceView.select('op-review-1');
		const operationForm = await waitFor(() => {
			const form = document.querySelector<HTMLFormElement>('[data-workflow-add-operation="op-review-1"]');
			if (!form) throw new Error('add operation form is not rendered');
			return form;
		});
		const submit = within(operationForm).getByRole('button', { name: 'Add action' }) as HTMLButtonElement;
		expect(submit.disabled).toBe(true);
		await fireEvent.submit(operationForm);
		expect(addOperation).not.toHaveBeenCalled();
		session.dispose();
	});

	it('adds a declared action fresh after a completed operation without fork fields', async () => {
		const trace = reviewLoopTrace().slice(0, 3);
		trace[0] = { ...trace[0], attempts: [{ number: 1, status: 'completed', chatId: 'chat-synthetic' }] };
		const addOperation = vi.fn<WorkflowRunApi['addOperation']>(() => new Promise(() => undefined));
		const session = mount(
			detail({
				run: { ...detail().run, status: 'running' },
				trace,
				additions: { actionIds: ['fix', 'check'], openSignals: {} },
			}),
			{ addOperation },
		);
		session.traceView.select('op-write');
		const form = await waitFor(() => {
			const element = document.querySelector<HTMLFormElement>('[data-workflow-add-operation="op-write"]');
			if (!element) throw new Error('add operation form is not rendered');
			return element;
		});
		expect(within(form).getByText(/never forks/)).toBeTruthy();
		await fireEvent.change(within(form).getByRole('combobox', { name: 'Action' }), { target: { value: 'fix' } });
		await fireEvent.input(within(form).getByRole('textbox', { name: 'Data (JSON object)' }), {
			target: { value: '{"note":"Synthetic"}' },
		});
		await fireEvent.click(within(form).getByRole('button', { name: 'Add action' }));
		expect(addOperation.mock.calls[0][0]).toEqual({
			requestId: expect.any(String),
			runId: 'run-synthetic',
			causeOperationId: 'op-write',
			actionId: 'fix',
			data: { note: 'Synthetic' },
		});
		session.dispose();
	});

	it('removes addition controls when a newer page closes the intake or omits additions', async () => {
		const trace = reviewLoopTrace().slice(0, 2);
		trace[0] = { ...trace[0], status: 'running', attempts: [{ number: 1, status: 'running' }] };
		const open = detail({
			run: { ...detail().run, status: 'running' },
			trace,
			additions: { actionIds: ['verify'], openSignals: { 'op-write': ['finding'] } },
		});
		const getRun = vi
			.fn<WorkflowRunApi['getRun']>()
			.mockResolvedValueOnce(open)
			.mockResolvedValueOnce({
				...open,
				run: { ...open.run, journalVersion: 3 },
				additions: { actionIds: ['verify'], openSignals: {} },
			})
			.mockResolvedValue({ ...open, run: { ...open.run, journalVersion: 4 }, additions: undefined });
		const session = mount(open, { getRun });
		session.traceView.select('op-write');
		await waitFor(() => expect(document.querySelector('[data-workflow-add-item="op-write"]')).not.toBeNull());
		await session.refresh();
		await waitFor(() => expect(document.querySelector('[data-workflow-add-item]')).toBeNull());
		session.traceView.select('op-review-1');
		await waitFor(() =>
			expect(document.querySelector('[data-workflow-add-operation="op-review-1"]')).not.toBeNull(),
		);
		await session.refresh();
		await waitFor(() => expect(document.querySelector('[data-workflow-add-operation]')).toBeNull());
		session.dispose();
	});
});

describe('WorkflowRunSurface pinned source', () => {
	it('attaches the read-only pinned source on first open after the frame is already active', async () => {
		const runtimeModule = await import('$lib/workflows/source/workflow-editor-runtime.js');
		const session = new WorkflowRunSession(
			'run-synthetic',
			runApi(detail({ run: { ...detail().run, status: 'running' } }), {
				getBundle: async () => ({
					bundleDigest: 'sha256:synthetic-review',
					bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'workflow.py', files: { 'workflow.py': 'workflow(name="Pinned", run=run)' } },
				}),
			}),
			{
				read: () => ({ trace: { view: 'list', selectedId: null, camera: null }, pane: 'source', selectedFile: null }),
				write: () => undefined,
				remove: () => undefined,
				removeAll: () => undefined,
			},
			{
				loadEditorRuntime: async () => runtimeModule,
				editorSettings: () => ({
					editorThemeId: 'standard-light',
					wordWrap: false,
					showLineNumbers: true,
					fontSize: 12,
				}),
			},
		);
		const rendered = render(WorkflowRunSurfaceTestHost, {
			workflows: { ownerReady: true, run: () => session },
			workspace: { closeSurface: vi.fn(), showChatInWindow: vi.fn(), showChatInCurrentWindow: vi.fn() },
			settings: createLocalSettingsStore(),
			runId: 'run-synthetic',
		});
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')?.textContent).toContain('Pinned'));
		expect(session.sourceView?.editor?.canRun('indent')).toBe(false);
		session.dispose();
	});
});

describe('WorkflowRunSurface occlusion', () => {
	it('keeps a pinned source that resolves while occluded detached until the surface is shown', async () => {
		const runtimeModule = await import('$lib/workflows/source/workflow-editor-runtime.js');
		const bundle = Promise.withResolvers<{ bundleDigest: string; bundle: WorkflowBundle }>();
		const session = new WorkflowRunSession(
			'run-synthetic',
			runApi(detail({ run: { ...detail().run, status: 'running' } }), {
				getBundle: () => bundle.promise,
			}),
			{
				read: () => ({ trace: { view: 'list', selectedId: null, camera: null }, pane: 'source', selectedFile: null }),
				write: () => undefined,
				remove: () => undefined,
				removeAll: () => undefined,
			},
			{
				loadEditorRuntime: async () => runtimeModule,
				editorSettings: () => ({
					editorThemeId: 'standard-light',
					wordWrap: false,
					showLineNumbers: true,
					fontSize: 12,
				}),
			},
		);
		await session.refresh();
		const props = {
			workflows: { ownerReady: true, run: () => session },
			workspace: { closeSurface: vi.fn(), showChatInWindow: vi.fn(), showChatInCurrentWindow: vi.fn() },
			settings: createLocalSettingsStore(),
			runId: 'run-synthetic',
		};
		const rendered = render(WorkflowRunSurfaceTestHost, { ...props, visible: false });
		bundle.resolve({
			bundleDigest: 'sha256:synthetic-review',
			bundle: { semanticsVersion: WORKFLOW_SEMANTICS, entry: 'workflow.py', files: { 'workflow.py': 'workflow(name="Pinned", run=run)' } },
		});
		await waitFor(() => expect(session.sourceView).not.toBeNull());
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(session.sourceView?.editor?.isAttached ?? false).toBe(false);
		await rendered.rerender({ ...props, visible: true });
		await waitFor(() => expect(rendered.container.querySelector('.cm-content')?.textContent).toContain('Pinned'));
		session.dispose();
	});
});

describe('WorkflowRunSurface confirmations', () => {
	async function expectPageNotBlocked(): Promise<void> {
		await waitFor(() => {
			expect(screen.queryByRole('dialog')).toBeNull();
			expect(document.body.style.pointerEvents).not.toBe('none');
			expect(document.body.style.overflow).not.toBe('hidden');
		});
	}

	it('closes an open archive confirmation when the surface is hidden and does not resume it on return', async () => {
		const archive = vi.fn<WorkflowRunApi['archive']>();
		const { rendered } = mount(
			detail({
				run: { ...detail().run, status: 'stopped' },
				outstanding: outstanding({ canArchive: true }),
			}),
			{ archive },
		);
		await fireEvent.click(await within(rendered.container).findByRole('button', { name: 'Archive' }));
		await screen.findByRole('dialog', { name: 'Archive this run?' });

		await rendered.rerender({ visible: false });
		await expectPageNotBlocked();

		await rendered.rerender({ visible: true });
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(within(rendered.container).getByRole('button', { name: 'Archive' })).toBeTruthy();
		expect(archive).not.toHaveBeenCalled();
	});
});
