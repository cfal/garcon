import { tick } from 'svelte';
import { getThemeProfile } from '$lib/theme/themes.js';
import { EditorView } from '@codemirror/view';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';
import {
	createExecutorStartupFixture,
	executorStartupSnapshot,
} from '$lib/chat/new-chat/__tests__/executor-startup-fixture';
import { remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { AppShellStore } from '$lib/stores/app-shell.svelte';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
import type { ChatListEntry } from '$shared/chat-list';
import type {
	ScheduledPrompt,
	ScheduledPromptRunLogEntry,
	ScheduledPromptsDetails,
	ScheduledPromptsMutationResponse,
} from '$shared/scheduled-prompts';
import ScheduledPromptEditorHost from '../../scheduled-prompts/ScheduledPromptsDialog.svelte';
import {
	ScheduledPromptsStore,
	type ScheduledPromptsStoreDeps,
} from '$lib/scheduling/scheduled-prompts-store.svelte';

import { expandPreamble } from '$lib/api/preambles';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import type { Preamble } from '$shared/preambles';
import { ApiMutationOutcomeUnknownError } from '$lib/api/client';

const nativeClientWidth = Object.getOwnPropertyDescriptor(
	HTMLElement.prototype,
	'clientWidth',
)!.get!;
Object.defineProperty(HTMLElement.prototype, 'clientWidth', {
	configurable: true,
	get(this: HTMLElement) {
		if (!this.hasAttribute('data-sort-key')) return nativeClientWidth.call(this);
		return 120;
	},
});

vi.mock('$lib/api/preambles', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/preambles')>();
	return { ...actual, expandPreamble: vi.fn() };
});

const commandPrompt: Preamble = {
	id: '00000000-0000-4000-8000-0000000000c9',
	enabled: true,
	title: 'Command',
	snippetShortName: 'command',
	content: 'printf {{project_path}}',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

let prompts: ScheduledPromptsStore;
let deps: ReturnType<typeof createExecutorStartupFixture>;
let sessions: ChatSessionsStore;
let settings: LocalSettingsStore;
let preambles: ReturnType<typeof createPreamblesStore>;
vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getScheduledPrompts: () => prompts,
	getMinuteClock: () => ({ currentTime: new Date('2099-01-01T00:00:00.000Z') }),
	getModelCatalog: () => deps.modelCatalog,
	getExecutors: () => deps.executors,
	getRemoteSettings: () => deps.remoteSettings,
	getLocalSettings: () => settings,
	getChatSessions: () => sessions,
	getAppShell: () => shell,
	getThemeRuntime: () => ({ profile: getThemeProfile('phosphor-light') }),
	getPreambles: () => preambles,
}));

beforeAll(async () => {
	await import('$lib/workflows/source/workflow-editor-runtime.js');
});

afterEach(() => {
	cleanup();
	settings?.destroy();
	vi.restoreAllMocks();
});

let shell: AppShellStore;
function existingSchedule() {
	shell = new AppShellStore();
	localStorage.clear();
	deps = createExecutorStartupFixture();
	const snapshot = executorStartupSnapshot();
	snapshot.recentAgentSettings.reverse();
	deps.remoteSettings.applySnapshot(snapshot);
	settings = new LocalSettingsStore();
	sessions = new ChatSessionsStore();
	preambles = createPreamblesStore({
		get: async () => ({ revision: 1, preambles: [commandPrompt] }),
	});
	const chat = {
		id: '1791420000000010',
		agentId: 'claude',
		executorId: remoteExecutor.id,
		model: 'worker-default',
		title: 'Synthetic remote chat',
		projectPath: '/workspace',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		orderGroup: 'normal',
		tags: [],
		permissionMode: 'default',
		thinkingMode: 'none',
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		parentChatId: null,
		lineage: null,
		agentOwnershipEpoch: 'epoch-1',
	} satisfies ChatListEntry;
	sessions.upsertFromServer([chat]);
	const prompt: ScheduledPrompt = {
		id: 'synthetic-schedule',
		enabled: true,
		prompt: '  echo {{chat_id}}  \n',
		schedule: { type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
		target: { type: 'existing-chat', chatId: chat.id, busyBehavior: 'queue' },
	};
	return prompt;
}

async function renderExistingSchedule(prompt = existingSchedule()) {
	const onSave = vi.fn().mockResolvedValue({
		success: true,
		snapshot: { revision: 2, prompts: [{ ...prompt, name: 'Edited' }], runLog: [] },
	});
	await renderEditor(prompt, { update: onSave });
	await fireEvent.input(screen.getByLabelText(/Task name|Name/), { target: { value: 'Edited' } });
	return { prompt, onSave };
}

it('allows cold existing remote schedules without waiting for inventory and retains literal template controls', async () => {
	const prompt = existingSchedule();
	const metadata = deps.remoteCatalog.agentMetadata;
	metadata.claude!.executionPolicy = 'literal';
	deps.remoteCatalog.agentMetadata = {};
	deps.remoteCatalog.lastValidatedAt = null;
	const discovery = Promise.withResolvers<void>();
	vi.mocked(deps.remoteCatalog.refreshIfStale).mockImplementation(async () => {
		await discovery.promise;
		deps.remoteCatalog.agentMetadata = metadata;
		deps.remoteCatalog.lastValidatedAt = Date.now();
	});
	const { onSave } = await renderExistingSchedule(prompt);
	await waitFor(() => expect(deps.remoteCatalog.refreshIfStale).toHaveBeenCalled());
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
	expect(save.disabled).toBe(false);
	await fireEvent.click(save);
	expect(onSave).toHaveBeenCalledWith(
		expect.objectContaining({
			scheduledPrompt: expect.objectContaining({ prompt: prompt.prompt }),
		}),
	);
	discovery.resolve();
	await waitFor(() =>
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true),
	);
	expect(screen.getByRole('button', { name: 'Insert variable' })).toBeTruthy();
	expect(promptText(await screen.findByRole('textbox', { name: 'Prompt' }))).toBe(prompt.prompt);
});

it('cancels pending scheduled snippets when the same target changes execution policy', async () => {
	const { prompt } = await renderExistingSchedule();
	const pending = Promise.withResolvers<Awaited<ReturnType<typeof expandPreamble>>>();
	vi.mocked(expandPreamble).mockReturnValueOnce(pending.promise);
	await screen.findByRole('textbox', { name: 'Prompt' });
	await fireEvent.click(screen.getByRole('button', { name: 'Add a snippet' }));
	await fireEvent.click(await screen.findByRole('option', { name: /command/ }));
	await waitFor(() => expect(expandPreamble).toHaveBeenCalledOnce());
	deps.remoteCatalog.agentMetadata = {
		...deps.remoteCatalog.agentMetadata,
		claude: { ...deps.remoteCatalog.agentMetadata.claude!, executionPolicy: 'literal' },
	};
	await waitFor(() =>
		expect(vi.mocked(expandPreamble).mock.calls[0][1]?.signal?.aborted).toBe(true),
	);
	pending.resolve({
		success: true,
		sourceId: commandPrompt.id,
		sourceUpdatedAt: commandPrompt.updatedAt,
		contextExecutorId: remoteExecutor.id,
		contextProjectPath: '/workspace',
		expandedText: 'Must not replace the command draft',
	});
	await pending.promise;
	const input = await screen.findByRole('textbox', { name: 'Prompt' });
	expect(promptText(input)).toBe(prompt.prompt);
	expect(EditorView.findFromDOM(input)!.state.readOnly).toBe(false);
});

it('ignores composing save shortcuts while the schedule is valid', async () => {
	const { onSave } = await renderExistingSchedule();
	const save = await screen.findByRole<HTMLButtonElement>('button', { name: 'Save' });
	await waitFor(() => expect(save.disabled).toBe(false));
	const input = await screen.findByRole('textbox', { name: 'Prompt' });
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true, isComposing: true });
	await fireEvent.keyDown(input, { key: 'Enter', metaKey: true, keyCode: 229 });
	expect(onSave).not.toHaveBeenCalled();
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
});

it('retains fields but blocks click and keyboard retries after unknown creation', async () => {
	const prompt = existingSchedule();
	const onSave = vi.fn();
	prompts = new ScheduledPromptsStore({
		create: onSave,
		get: async () => ({
			snapshot: { revision: 1, prompts: [], runLog: [] },
			workflowPromptIds: [],
		}),
	});
	prompts.applySnapshot({ revision: 1, prompts: [], runLog: [] });
	render(ScheduledPromptEditorHost, {
		request: { kind: 'create', initialExistingChatId: '1791420000000010' },
		onClose: vi.fn(),
	});
	const draft = await screen.findByRole('textbox', { name: 'Prompt' });
	await replacePrompt(draft, prompt.prompt);
	await fireEvent.click(screen.getByRole('tab', { name: 'Schedule' }));
	await fireEvent.input(screen.getByLabelText('Date'), { target: { value: '2099-01-02' } });
	await fireEvent.click(screen.getByRole('tab', { name: 'Prompt' }));
	onSave.mockRejectedValue(
		new ApiMutationOutcomeUnknownError('Check Scheduled prompts before creating another.'),
	);
	const save = await screen.findByRole<HTMLButtonElement>('button', { name: 'Save' });
	await waitFor(() => expect(save.disabled).toBe(false));
	await fireEvent.click(save);
	await screen.findByText('Check Scheduled prompts before creating another.');
	expect(save.disabled).toBe(true);
	const input = await screen.findByRole('textbox', { name: 'Prompt' });
	expect(promptText(input)).toBe(prompt.prompt);
	await fireEvent.click(save);
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	await fireEvent.keyDown(input, { key: 'Enter', metaKey: true });
	expect(onSave).toHaveBeenCalledOnce();
	expect(screen.getByText('Check Scheduled prompts before creating another.')).toBeTruthy();
});

function renderEditor(prompt: ScheduledPrompt, mutations: ScheduledPromptsStoreDeps) {
	prompts = new ScheduledPromptsStore(mutations);
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] });
	render(ScheduledPromptEditorHost, {
		request: { kind: 'edit', initialPrompt: prompt },
		onClose: vi.fn(),
	});
	return screen.findByRole('textbox', { name: 'Prompt' });
}

it('sorts scheduled prompts by clicking titles, keeps missing values last and disables Move while sorted', async () => {
	localStorage.removeItem(LOCAL_STORAGE_KEYS.scheduledPromptsSort);
	const base = existingSchedule();
	const mk = (id: string, name: string, enabled: boolean, nextRunAt: string): ScheduledPrompt => ({
		...base,
		id,
		name,
		enabled,
		schedule: { type: 'once', nextRunAt },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	});
	const list = [
		mk('s-one', 'One', true, '2099-01-03T00:00:00.000Z'),
		mk('s-two', 'Two', false, '2099-01-02T00:00:00.000Z'),
		mk('s-three', 'Three', true, '2099-01-02T00:00:00.000Z'),
		mk('s-four', 'Four', true, '2099-01-04T00:00:00.000Z'),
	];
	const runLog: ScheduledPromptRunLogEntry[] = [
		{
			at: '2098-12-29T00:00:00.000Z',
			scheduledPromptId: 's-one',
			promptLabel: 'One',
			outcome: 'created-chat',
			chatId: null,
			message: '',
		},
		{
			at: '2098-12-30T00:00:00.000Z',
			scheduledPromptId: 's-two',
			promptLabel: 'Two',
			outcome: 'created-chat',
			chatId: null,
			message: '',
		},
		{
			at: '2098-12-31T00:00:00.000Z',
			scheduledPromptId: 's-four',
			promptLabel: 'Four',
			outcome: 'created-chat',
			chatId: null,
			message: '',
		},
	];
	prompts = new ScheduledPromptsStore({
		get: async () => ({ snapshot: { revision: 1, prompts: list, runLog }, workflowPromptIds: [] }),
	});
	prompts.applySnapshot({ revision: 1, prompts: list, runLog });
	render(ScheduledPromptEditorHost, { request: null, onClose: vi.fn() });

	const rows = () => Array.from(document.querySelectorAll('[data-slot="scheduled-prompt-row"]'));
	const ids = () =>
		rows().map(
			(el) =>
				el.querySelector('button[id^="scheduled-prompt-"]')?.id.replace('scheduled-prompt-', '') ??
				'',
		);
	const triggerOf = (rowIndex: number) => {
		const buttons = Array.from(rows()[rowIndex]!.querySelectorAll('button'));
		return buttons[buttons.length - 1]!;
	};
	const checkMove = async (disabled: boolean) => {
		await fireEvent.click(triggerOf(1));
		const top = await screen.findByRole('menuitem', { name: 'Move to top' });
		const bottom = screen.getByRole('menuitem', { name: 'Move to bottom' });
		expect(top.hasAttribute('data-disabled')).toBe(disabled);
		expect(bottom.hasAttribute('data-disabled')).toBe(disabled);
		await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	};

	await waitFor(() => expect(ids()).toHaveLength(4));
	expect(ids()).toEqual(['s-one', 's-two', 's-three', 's-four']);
	await checkMove(false);

	const clickHeader = async (key: string) => {
		await fireEvent.click(document.querySelector(`[data-sort-key="${key}"] button`)!);
	};

	await clickHeader('nextRun');
	await waitFor(() => expect(ids()).toEqual(['s-three', 's-one', 's-four', 's-two']));
	await clickHeader('nextRun');
	await waitFor(() => expect(ids()).toEqual(['s-four', 's-one', 's-three', 's-two']));
	await clickHeader('nextRun');
	await waitFor(() => expect(ids()).toEqual(['s-one', 's-two', 's-three', 's-four']));

	await clickHeader('lastRun');
	await waitFor(() => expect(ids()).toEqual(['s-four', 's-two', 's-one', 's-three']));
	expect(
		JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.scheduledPromptsSort) ?? 'null'),
	).toEqual({ key: 'lastRun', direction: 'desc' });

	const time = rows()[0]!.querySelector('time');
	expect(time?.getAttribute('datetime')).toBe('2098-12-31T00:00:00.000Z');
	expect(time?.textContent?.trim()).toBe('1 day ago');
	expect(time?.getAttribute('title')?.length).toBeGreaterThan(0);
	await checkMove(true);

	await clickHeader('lastRun');
	await clickHeader('lastRun');
	await waitFor(() => expect(ids()).toEqual(['s-one', 's-two', 's-three', 's-four']));
	expect(localStorage.getItem(LOCAL_STORAGE_KEYS.scheduledPromptsSort)).toBeNull();
	await checkMove(false);
	localStorage.removeItem(LOCAL_STORAGE_KEYS.scheduledPromptsSort);
});

it('preserves the draft on pause and blocks stale edits after another client changes the task', async () => {
	const prompt = existingSchedule();
	const paused = { ...prompt, enabled: false };
	const setEnabled = vi.fn(async () => ({
		success: true as const,
		snapshot: { revision: 2, prompts: [paused], runLog: [] },
	}));
	const update = vi.fn();
	const input = await renderEditor(prompt, { setEnabled, update });
	await replacePrompt(input, 'Unsaved text');
	const toggle = screen.getByRole('switch');
	await fireEvent.click(toggle);
	await waitFor(() => expect(toggle.getAttribute('aria-checked')).toBe('false'));
	expect(setEnabled).toHaveBeenCalledWith({ expectedRevision: 1, id: prompt.id, enabled: false });
	expect(promptText(input)).toBe('Unsaved text');
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
	prompts.applySnapshot({ revision: 3, prompts: [{ ...paused }], runLog: [] });
	await waitFor(() => expect(save.disabled).toBe(false));
	prompts.applySnapshot({
		revision: 4,
		prompts: [{ ...paused, prompt: 'External edit' }],
		runLog: [],
	});
	await waitFor(() => expect(save.disabled).toBe(true));
	expect(promptText(input)).toBe('Unsaved text');
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	expect(update).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Discard edits and reload' }));
	await waitFor(() =>
		expect(screen.getByRole('textbox', { name: 'Prompt' }).textContent).toBe('External edit'),
	);
	prompts.applySnapshot({ revision: 5, prompts: [], runLog: [] });
	expect(await screen.findByText(/has been removed or has already run/)).toBeTruthy();
	expect(save.disabled).toBe(true);
});

it('does not accept an external edit that overtakes the pause response', async () => {
	const prompt = existingSchedule();
	const paused = { ...prompt, enabled: false };
	const pending = Promise.withResolvers<ScheduledPromptsMutationResponse>();
	const setEnabled = vi.fn(() => pending.promise);
	const update = vi.fn();
	const input = await renderEditor(prompt, { setEnabled, update });
	await replacePrompt(input, 'Unsaved text');
	const toggle = screen.getByRole<HTMLButtonElement>('switch');
	await fireEvent.click(toggle);
	expect(toggle.disabled).toBe(true);
	expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Remove prompt' }).disabled).toBe(
		true,
	);
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	expect(update).not.toHaveBeenCalled();
	prompts.applySnapshot({
		revision: 3,
		prompts: [{ ...paused, prompt: 'Other edit' }],
		runLog: [],
	});
	pending.resolve({ success: true, snapshot: { revision: 2, prompts: [paused], runLog: [] } });
	expect(await screen.findByRole('button', { name: 'Discard edits and reload' })).toBeTruthy();
	expect(promptText(input)).toBe('Unsaved text');
	expect(prompts.prompts[0].prompt).toBe('Other edit');
});

it('preserves draft fields on a refused resume and guards removal confirmation against a stale target', async () => {
	const prompt = { ...existingSchedule(), enabled: false, name: 'Saved reminder' };
	const remove = vi.fn();
	const setEnabled = vi.fn().mockRejectedValue(new Error('Cannot resume this task'));
	const input = await renderEditor(prompt, { remove, setEnabled });
	await replacePrompt(input, '');
	await fireEvent.click(screen.getByRole('switch'));
	expect(await screen.findByText('Cannot resume this task')).toBeTruthy();
	expect(screen.getByRole('button', { name: /Still needed: a prompt/ })).toBeTruthy();
	await replacePrompt(input, 'Restored');
	expect(screen.queryByText('Cannot resume this task')).toBeNull();
	await replacePrompt(input, '');
	const removeButton = screen.getByRole('button', { name: 'Remove prompt' });
	await fireEvent.click(removeButton);
	const dialog = () => screen.findByRole('dialog', { name: 'Remove Scheduled Prompt' });
	await fireEvent.click(within(await dialog()).getByRole('button', { name: 'Cancel' }));
	expect(promptText(input)).toBe('');
	await fireEvent.click(removeButton);
	const confirm = within(await dialog()).getByRole<HTMLButtonElement>('button', {
		name: 'Remove prompt',
	});
	prompts.applySnapshot({
		revision: 2,
		prompts: [{ ...prompt, name: 'Renamed task' }],
		runLog: [],
	});
	await waitFor(() => expect(confirm.disabled).toBe(true));
	expect(remove).not.toHaveBeenCalled();
});

it('warns before permanent pause, never offers edit or resume, and permits removal', async () => {
	const prompt = existingSchedule();
	const paused = { ...prompt, enabled: false };
	const setEnabled = vi
		.fn()
		.mockRejectedValueOnce(new Error('Offline'))
		.mockResolvedValueOnce({
			success: true,
			snapshot: { revision: 2, prompts: [paused], runLog: [] },
		});
	const remove = vi
		.fn()
		.mockResolvedValue({ success: true, snapshot: { revision: 3, prompts: [], runLog: [] } });
	prompts = new ScheduledPromptsStore({ setEnabled, remove });
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, [prompt.id]);
	const onClose = vi.fn();
	render(ScheduledPromptEditorHost, {
		request: { kind: 'workflow-prompt', initialPrompt: prompt },
		onClose,
	});
	expect(await screen.findByText(/cannot edit it or resume it after pausing/)).toBeTruthy();
	expect(screen.queryByRole('button', { name: 'Save' })).toBeNull();
	expect(setEnabled).not.toHaveBeenCalled();
	const pause = screen.getByRole('button', { name: 'Pause permanently' });
	await fireEvent.click(pause);
	expect(await screen.findByText('Offline')).toBeTruthy();
	await fireEvent.click(pause);
	expect(await screen.findAllByText('Paused')).toBeTruthy();
	expect(setEnabled).toHaveBeenLastCalledWith({
		expectedRevision: 1,
		id: prompt.id,
		enabled: false,
	});
	expect(screen.queryByRole('switch')).toBeNull();
	expect(screen.queryByRole('button', { name: 'Pause permanently' })).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: 'Remove prompt' }));
	const confirm = await screen.findByRole('dialog', { name: 'Remove Scheduled Prompt' });
	await fireEvent.click(within(confirm).getByRole('button', { name: 'Remove prompt' }));
	await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
	expect(remove).toHaveBeenCalledWith({ expectedRevision: 2, id: prompt.id });
});

it.each(['edit', 'workflow-prompt'] as const)(
	'waits for verified details after invalidation between picker and %s editor',
	async (kind) => {
		const prompt = existingSchedule();
		const workflowPromptIds = kind === 'workflow-prompt' ? [prompt.id] : [];
		const pending = Promise.withResolvers<ScheduledPromptsDetails>();
		const get = vi
			.fn()
			.mockReturnValueOnce(pending.promise)
			.mockResolvedValueOnce({
				snapshot: { revision: 2, prompts: [prompt], runLog: [] },
				workflowPromptIds,
			});
		const byChatId = { '1791420000000010': { enabled: 1, total: 1 } };
		const getSummary = vi
			.fn()
			.mockResolvedValueOnce({ revision: 1, byChatId })
			.mockResolvedValueOnce({ revision: 2, byChatId });
		prompts = new ScheduledPromptsStore({ get, getSummary });
		await prompts.loadSummaryInBackground();
		prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, workflowPromptIds);
		const closePicker = prompts.watchDetails();
		closePicker();
		await prompts.refreshIfLoaded();
		expect(getSummary).toHaveBeenCalledTimes(2);
		expect(prompts.snapshot).toBeNull();
		render(ScheduledPromptEditorHost, {
			request: { kind, initialPrompt: prompt },
			onClose: vi.fn(),
		});
		const assertUnverified = () => {
			expect(screen.queryByText(/has been removed or has already run/)).toBeNull();
			expect(
				screen.getByRole<HTMLButtonElement>('button', { name: 'Remove prompt' }).disabled,
			).toBe(true);
			if (kind === 'edit') {
				expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true);
				expect(screen.getByRole<HTMLButtonElement>('switch').disabled).toBe(true);
			} else {
				expect(screen.queryByRole('button', { name: 'Pause permanently' })).toBeNull();
			}
		};
		expect(await screen.findByText('Loading scheduled prompts...')).toBeTruthy();
		assertUnverified();
		pending.reject(new Error('Offline'));
		expect(await screen.findByText('Offline')).toBeTruthy();
		assertUnverified();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		const name = kind === 'edit' ? 'Remove prompt' : 'Pause permanently';
		await waitFor(() =>
			expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(false),
		);
		expect(screen.queryByText(/has been removed or has already run/)).toBeNull();
		prompts.applySnapshot({ revision: 3, prompts: [], runLog: [] }, []);
		expect(await screen.findByText(/has been removed or has already run/)).toBeTruthy();
	},
);

it('keeps a direct draft across all tabs and asks before returning to the list', async () => {
	const prompt = existingSchedule();
	const input = await renderEditor(prompt, {});
	await replacePrompt(input, 'Pending draft');
	for (const name of ['Schedule', 'Destination', 'Runs', 'Prompt'])
		await fireEvent.click(screen.getByRole('tab', { name }));
	expect(promptText(await screen.findByRole('textbox', { name: 'Prompt' }))).toBe('Pending draft');
	await fireEvent.click(screen.getByRole('button', { name: 'Back to scheduled prompts' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Discard' }));
	expect(await screen.findByRole('button', { name: 'New' })).toBeTruthy();
});

it('names the unavailable agent of a saved new-chat prompt and leads to Destination', async () => {
	const prompt = existingSchedule();
	await renderEditor(
		{
			...prompt,
			target: {
				type: 'new-chat',
				executorId: remoteExecutor.id,
				agentId: 'retired-agent',
				projectPath: '/workspace',
				model: 'worker-saved',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettingsById: {},
				tags: [],
				preambleChoice: { mode: 'defaults' },
			},
		},
		{},
	);
	await fireEvent.click(
		await screen.findByRole('button', { name: /selected agent is not available/ }),
	);
	expect(screen.getByRole('tab', { name: 'Destination' }).getAttribute('aria-selected')).toBe(
		'true',
	);
	expect(screen.getByText('Saved')).toBeTruthy();
});

it('takes the writer to missing fields and preserves input when close is cancelled', async () => {
	existingSchedule();
	prompts = new ScheduledPromptsStore();
	prompts.applySnapshot({ revision: 1, prompts: [], runLog: [] });
	const close = vi.fn();
	render(ScheduledPromptEditorHost, {
		request: { kind: 'create', initialExistingChatId: null },
		onClose: close,
	});
	expect(screen.queryByRole('tab', { name: 'Runs' })).toBeNull();
	await screen.findByRole('textbox', { name: 'Prompt' });
	const tab = async (name: string) => fireEvent.click(screen.getByRole('tab', { name }));
	await tab('Schedule');
	await fireEvent.input(screen.getByLabelText('Date'), { target: { value: '2099-01-02' } });
	await tab('Destination');
	await fireEvent.click(screen.getByRole('radio', { name: 'Existing chat' }));
	await fireEvent.click(screen.getByRole('button', { name: /Still needed: a prompt/ }));
	const draft = await screen.findByRole('textbox', { name: 'Prompt' });
	expect(document.activeElement).toBe(draft);
	await replacePrompt(draft, 'Keep this');
	await fireEvent.click(screen.getByRole('button', { name: /Still needed: a chat/ }));
	expect(screen.getByRole('tab', { name: 'Destination' }).getAttribute('aria-selected')).toBe(
		'true',
	);
	await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Keep editing' }));
	await tab('Prompt');
	expect(promptText(await screen.findByRole('textbox', { name: 'Prompt' }))).toBe('Keep this');
	expect(close).not.toHaveBeenCalled();
});

it('retains the submitted draft when another writer overtakes the save response', async () => {
	const prompt = existingSchedule();
	const pending = Promise.withResolvers<ScheduledPromptsMutationResponse>();
	const update = vi.fn(() => pending.promise);
	const input = await renderEditor(prompt, { update });
	await replacePrompt(input, 'My edit');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(update).toHaveBeenCalledOnce());
	prompts.applySnapshot({
		revision: 3,
		prompts: [{ ...prompt, prompt: 'Other edit' }],
		runLog: [],
	});
	pending.resolve({
		success: true,
		snapshot: { revision: 2, prompts: [{ ...prompt, prompt: 'My edit' }], runLog: [] },
	});
	expect(await screen.findByRole('button', { name: 'Discard edits and reload' })).toBeTruthy();
	expect(promptText(input)).toBe('My edit');
	expect(prompts.prompts[0].prompt).toBe('Other edit');
});

it.each(['tray', 'link'])('guards a second request from the %s', async (source) => {
	const prompt = existingSchedule();
	const input = await renderEditor(prompt, {});
	await replacePrompt(input, 'My draft');
	const next = () =>
		source === 'tray'
			? shell.openScheduledPromptEditor({ kind: 'create', initialExistingChatId: null }, vi.fn())
			: shell.openScheduledPrompts(prompt.id);
	next();
	expect(shell.scheduledPromptEditor).toBeNull();
	expect(shell.scheduledPromptFocusId).toBeNull();
	await fireEvent.click(await screen.findByRole('button', { name: 'Keep editing' }));
	expect(input.isConnected && promptText(input)).toBe('My draft');
	next();
	await fireEvent.click(await screen.findByRole('button', { name: 'Discard' }));
	if (source === 'tray')
		expect(promptText(await screen.findByRole('textbox', { name: 'Prompt' }))).toBe('');
	else expect(await screen.findByRole('button', { name: 'New' })).toBeTruthy();
});

it('keeps changes during save and follows the returned next run', async () => {
	const prompt = existingSchedule();
	const pending = Promise.withResolvers<ScheduledPromptsMutationResponse>();
	const update = vi.fn(() => pending.promise);
	const input = await renderEditor(prompt, { update });
	await replacePrompt(input, 'Sent');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(update).toHaveBeenCalledOnce());
	await replacePrompt(input, 'Later');
	pending.resolve({
		success: true,
		snapshot: {
			revision: 2,
			prompts: [
				{
					...prompt,
					prompt: 'Sent',
					schedule: { type: 'once', nextRunAt: new Date(2099, 0, 4, 10).toISOString() },
				},
			],
			runLog: [],
		},
	});
	await waitFor(() => expect(prompts.prompts[0].prompt).toBe('Sent'));
	expect(promptText(input)).toBe('Later');
	await fireEvent.click(screen.getByRole('tab', { name: 'Schedule' }));
	expect((screen.getByLabelText('Date') as HTMLInputElement).value).toBe('2099-01-04');
	await fireEvent.click(screen.getByRole('button', { name: 'Back to scheduled prompts' }));
	expect(await screen.findByRole('button', { name: 'Discard' })).toBeTruthy();
});

it('prevents permanently pausing a changed workflow prompt', async () => {
	const prompt = existingSchedule();
	const setEnabled = vi.fn();
	prompts = new ScheduledPromptsStore({ setEnabled });
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, [prompt.id]);
	render(ScheduledPromptEditorHost, {
		request: { kind: 'workflow-prompt', initialPrompt: prompt },
		onClose: vi.fn(),
	});
	const pause = await screen.findByRole('button', { name: 'Pause permanently' });
	prompts.applySnapshot({ revision: 2, prompts: [{ ...prompt, prompt: 'Changed' }], runLog: [] }, [
		prompt.id,
	]);
	await fireEvent.click(pause);
	expect(setEnabled).not.toHaveBeenCalled();
	prompts.applySnapshot({ revision: 3, prompts: [], runLog: [] }, []);
	await screen.findByText(/has been removed or has already run/);
	const back = screen.getByRole('button', { name: 'Back to scheduled prompts' });
	await waitFor(() => expect(document.activeElement).toBe(back));
});

it('blocks closing during permanent pause', async () => {
	const prompt = existingSchedule();
	const pending = Promise.withResolvers<ScheduledPromptsMutationResponse>();
	const setEnabled = vi.fn(() => pending.promise);
	prompts = new ScheduledPromptsStore({ setEnabled });
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, [prompt.id]);
	const onClose = vi.fn();
	render(ScheduledPromptEditorHost, {
		request: { kind: 'workflow-prompt', initialPrompt: prompt },
		onClose,
	});
	await fireEvent.click(await screen.findByRole('button', { name: 'Pause permanently' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
	expect(onClose).not.toHaveBeenCalled();
	pending.reject(new Error('Offline'));
	expect(await screen.findByText('Offline')).toBeTruthy();
});

function repeating(): ScheduledPrompt {
	return {
		...existingSchedule(),
		schedule: {
			type: 'recurring',
			nextRunAt: new Date(2099, 0, 2, 9).toISOString(),
			intervalMinutes: 15,
			endAt: null,
		},
	};
}

it.each([false, true])('adopts a run while editing with a changed time of %s', async (edited) => {
	const prompt = repeating();
	const advanced = {
		...prompt,
		schedule: { ...prompt.schedule, nextRunAt: new Date(2099, 0, 2, 10).toISOString() },
		updatedAt: '2099-01-02T09:45:00.000Z',
	};
	const update = vi.fn().mockResolvedValue({
		success: true,
		snapshot: { revision: 3, prompts: [{ ...advanced, prompt: 'Edited' }], runLog: [] },
	});
	const input = await renderEditor(prompt, { update });
	await replacePrompt(input, 'Edited');
	await fireEvent.click(screen.getByRole('tab', { name: 'Schedule' }));
	const time = document.querySelector<HTMLInputElement>('input[type=time]')!;
	if (edited) await fireEvent.input(time, { target: { value: '11:00' } });
	prompts.applySnapshot({ revision: 2, prompts: [advanced], runLog: [] });
	await waitFor(() => expect(time.value).toBe(edited ? '11:00' : '10:00'));
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() =>
		expect(update).toHaveBeenCalledWith(
			expect.objectContaining({
				expectedRevision: 2,
				scheduledPrompt: expect.objectContaining({
					prompt: 'Edited',
					schedule: expect.objectContaining({
						firstRunAtUtc: new Date(2099, 0, 2, edited ? 11 : 10).toISOString(),
					}),
				}),
			}),
		),
	);
});

it('keeps a shifted cadence in conflict', async () => {
	const prompt = repeating();
	await renderEditor(prompt, {});
	prompts.applySnapshot({
		revision: 2,
		prompts: [
			{
				...prompt,
				schedule: { ...prompt.schedule, nextRunAt: new Date(2099, 0, 2, 9, 16).toISOString() },
			},
		],
		runLog: [],
	});
	expect(await screen.findByRole('button', { name: 'Discard edits and reload' })).toBeTruthy();
});

it('replaces a save error with a link to the missing prompt', async () => {
	const input = await renderEditor(existingSchedule(), {
		update: vi.fn().mockRejectedValue(new Error('Offline')),
	});
	await replacePrompt(input, 'Change');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await screen.findByText('Offline');
	await replacePrompt(input, '');
	expect(screen.queryByText('Offline')).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: /Still needed: a prompt/ }));
	expect(document.activeElement).toBe(input);
});

it('marks and focuses the offending interval or end date', async () => {
	await renderEditor(repeating(), {});
	await fireEvent.click(screen.getByRole('tab', { name: 'Schedule' }));
	const interval = screen.getByRole('spinbutton');
	await fireEvent.input(interval, { target: { value: '0' } });
	await fireEvent.click(screen.getByRole('button', { name: /whole-number interval/ }));
	expect(document.activeElement).toBe(interval);
	expect(interval.getAttribute('aria-invalid')).toBe('true');
	await fireEvent.input(interval, { target: { value: '15' } });
	await fireEvent.click(screen.getByRole('radio', { name: 'On a date' }));
	const end = screen.getByLabelText('End date');
	await fireEvent.input(end, { target: { value: '2099-01-01' } });
	await fireEvent.click(screen.getByRole('button', { name: /end date must/ }));
	expect(document.activeElement).toBe(end);
	expect(end.getAttribute('aria-invalid')).toBe('true');
	expect(document.getElementById('scheduled-prompt-date')?.hasAttribute('aria-invalid')).toBe(
		false,
	);
});

it('names a vanished chat on the prompt tab and focuses the chat picker', async () => {
	const prompt = existingSchedule();
	await renderEditor(
		{ ...prompt, target: { type: 'existing-chat', chatId: 'missing', busyBehavior: 'skip' } },
		{},
	);
	expect(screen.getByRole('button', { name: /Destination Chat no longer exists/ })).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: /Destination: Chat no longer exists/ }));
	expect(document.activeElement?.id).toBe('scheduled-prompt-chat');
});

it('keeps each tab connected to its panel', async () => {
	await renderEditor(existingSchedule(), {});
	for (const tab of screen.getAllByRole('tab')) {
		const panel = document.getElementById(tab.getAttribute('aria-controls') ?? '');
		expect(panel?.getAttribute('role')).toBe('tabpanel');
		expect(panel?.getAttribute('aria-labelledby')).toBe(tab.id);
	}
});

it('keeps a refused save visible when a run advances until the next user edit', async () => {
	const prompt = repeating();
	const update = vi.fn(async () => {
		prompts.applySnapshot({
			revision: 2,
			prompts: [
				{
					...prompt,
					schedule: { ...prompt.schedule, nextRunAt: new Date(2099, 0, 2, 10).toISOString() },
				},
			],
			runLog: [],
		});
		throw new Error('Refused');
	});
	const input = await renderEditor(prompt, { update });
	await replacePrompt(input, 'Changed');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() =>
		expect(document.querySelector<HTMLInputElement>('input[type=time]')?.value).toBe('10:00'),
	);
	expect(screen.getByText('Refused')).toBeTruthy();
	await replacePrompt(input, 'Changed again');
	expect(screen.queryByText('Refused')).toBeNull();
});

it('follows the next run returned when an overdue repeating prompt resumes', async () => {
	const prompt = { ...repeating(), enabled: false };
	const resumed = {
		...prompt,
		enabled: true,
		schedule: { ...prompt.schedule, nextRunAt: new Date(2099, 0, 5, 11).toISOString() },
	};
	const setEnabled = vi.fn().mockResolvedValue({
		success: true,
		snapshot: { revision: 2, prompts: [resumed], runLog: [] },
	});
	await renderEditor(prompt, { setEnabled });
	await fireEvent.click(screen.getByRole('switch'));
	await fireEvent.click(screen.getByRole('tab', { name: 'Schedule' }));
	await waitFor(() =>
		expect(document.querySelector<HTMLInputElement>('#scheduled-prompt-date')?.value).toBe(
			'2099-01-05',
		),
	);
	expect(document.querySelector<HTMLInputElement>('#scheduled-prompt-time')?.value).toBe('11:00');
	expect(screen.getByText('Saved')).toBeTruthy();
});

async function replacePrompt(input: HTMLElement, insert: string) {
	const view = EditorView.findFromDOM(input)!;
	view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert } });
	await tick();
}

function promptText(input: HTMLElement) {
	return EditorView.findFromDOM(input)!.state.doc.toString();
}

it('updates aria-invalid after entering and clearing a slash command', async () => {
	const field = await renderEditor(existingSchedule(), {});
	expect(field.getAttribute('aria-invalid')).toBe('false');
	await replacePrompt(field, '/reject');
	expect(document.body.textContent).toContain('slash command');
	expect(field.getAttribute('aria-invalid')).toBe('true');
	await replacePrompt(field, 'hello');
	expect(field.getAttribute('aria-invalid')).toBe('false');
});
