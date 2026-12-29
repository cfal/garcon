import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { createExecutorStartupFixture, executorStartupSnapshot } from '$lib/chat/new-chat/__tests__/executor-startup-fixture';
import { remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { AppShellStore } from '$lib/stores/app-shell.svelte';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
import type { ChatListEntry } from '$shared/chat-list';
import type { ScheduledPrompt, ScheduledPromptsDetails, ScheduledPromptsMutationResponse } from '$shared/scheduled-prompts';
import ScheduledPromptEditorHost from '../ScheduledPromptEditorHost.svelte';
import { ScheduledPromptsStore, type ScheduledPromptsStoreDeps } from '$lib/scheduling/scheduled-prompts-store.svelte';
import ScheduledPromptDialog from '../ScheduledPromptDialog.svelte';
import { expandSnippet } from '$lib/api/snippets';
import { ApiMutationOutcomeUnknownError } from '$lib/api/client';

vi.mock('$lib/api/snippets', () => ({ expandSnippet: vi.fn() }));

const snippet = { id: 'synthetic-snippet', shortName: 'command', template: 'printf {{project_path}}',
	defaultArguments: '', createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z' };

let prompts: ScheduledPromptsStore;
let deps: ReturnType<typeof createExecutorStartupFixture>;
let sessions: ChatSessionsStore;
let settings: LocalSettingsStore;
let snippets: ReturnType<typeof createSnippetsStore>;
let preambles: ReturnType<typeof createPreamblesStore>;
vi.mock('$lib/context', async (original) => ({
	...await original<typeof import('$lib/context')>(),
	getScheduledPrompts: () => prompts,
	getMinuteClock: () => ({ currentTime: new Date('2099-01-01T00:00:00.000Z') }),
	getModelCatalog: () => deps.modelCatalog,
	getExecutors: () => deps.executors,
	getRemoteSettings: () => deps.remoteSettings,
	getLocalSettings: () => settings,
	getChatSessions: () => sessions,
	getAppShell: () => new AppShellStore(),
	getSnippets: () => snippets,
	getPreambles: () => preambles,
}));
vi.mock('../ScheduledNewChatComposer.svelte', async () => import('./ScheduledPromptDialogTestStub.svelte'));

afterEach(() => { cleanup(); settings?.destroy(); vi.restoreAllMocks(); });

function existingSchedule() {
	localStorage.clear();
	deps = createExecutorStartupFixture();
	const snapshot = executorStartupSnapshot();
	snapshot.recentAgentSettings.reverse();
	deps.remoteSettings.applySnapshot(snapshot);
	settings = new LocalSettingsStore();
	sessions = new ChatSessionsStore();
	snippets = createSnippetsStore({ get: async () => ({ revision: 1, snippets: [snippet] }) });
	preambles = createPreamblesStore({ get: async () => ({ revision: 0, preambles: [] }) });
	const chat = {
		id: '1791420000000010', agentId: 'claude', executorId: remoteExecutor.id,
		model: 'worker-default', title: 'Synthetic remote chat', projectPath: '/workspace',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		orderGroup: 'normal', tags: [], permissionMode: 'default', thinkingMode: 'none',
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null }, preview: { lastMessage: '' },
		isPinned: false, isArchived: false, isActive: false, isProcessing: false, processingPhase: null,
		isUnread: false, activityStatus: null, canReloadFromNativeHistory: false, parentChatId: null, lineage: null, agentOwnershipEpoch: 'epoch-1',
	} satisfies ChatListEntry;
	sessions.upsertFromServer([chat]);
	const prompt: ScheduledPrompt = {
		id: 'synthetic-schedule', enabled: true, prompt: '  echo {{chat_id}}  \n',
		schedule: { type: 'once', nextRunAt: '2099-01-02T09:00:00.000Z' },
		createdAt: '2029-01-01T00:00:00.000Z', updatedAt: '2029-01-01T00:00:00.000Z',
		target: { type: 'existing-chat', chatId: chat.id, busyBehavior: 'queue' },
	};
	return prompt;
}

function renderExistingSchedule() {
	const prompt = existingSchedule();
	const onSave = vi.fn();
	render(ScheduledPromptDialog, { open: true, scheduledPrompt: prompt,
		currentTime: new Date('2099-01-01T00:00:00.000Z'), onSave, onClose: vi.fn() });
	return { prompt, onSave };
}

it('allows cold existing remote schedules without waiting for inventory and retains literal template controls', async () => {
	const { prompt, onSave } = renderExistingSchedule();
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
	await waitFor(() => expect(deps.remoteCatalog.refreshIfStale).toHaveBeenCalled());
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save Prompt' });
	expect(save.disabled).toBe(false);
	await fireEvent.click(save);
	expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ prompt: prompt.prompt }));
	discovery.resolve();
	await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save Prompt' }).disabled).toBe(false));
	expect(screen.getByRole('button', { name: 'Insert variable' })).toBeTruthy();
	expect(screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Prompt' }).value).toBe(prompt.prompt);
});

it('cancels pending scheduled snippets when the same target changes execution policy', async () => {
	const { prompt } = renderExistingSchedule();
	const pending = Promise.withResolvers<Awaited<ReturnType<typeof expandSnippet>>>();
	vi.mocked(expandSnippet).mockReturnValueOnce(pending.promise);
	await screen.findByRole('textbox', { name: 'Prompt' });
	await fireEvent.click(screen.getByRole('button', { name: 'Insert Snippet' }));
	await fireEvent.click(await screen.findByRole('option', { name: /^command/ }));
	await waitFor(() => expect(expandSnippet).toHaveBeenCalledOnce());
	deps.remoteCatalog.agentMetadata = {
		...deps.remoteCatalog.agentMetadata,
		claude: { ...deps.remoteCatalog.agentMetadata.claude!, executionPolicy: 'literal' },
	};
	await waitFor(() => expect(vi.mocked(expandSnippet).mock.calls[0][1]?.signal?.aborted).toBe(true));
	pending.resolve({ success: true, source: 'snippet', sourceId: snippet.id, sourceUpdatedAt: snippet.updatedAt,
		shortName: snippet.shortName, contextExecutorId: remoteExecutor.id, contextProjectPath: '/workspace',
		expandedText: 'Must not replace the command draft' });
	await pending.promise;
	const input = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Prompt' });
	expect(input.value).toBe(prompt.prompt);
	expect(input.readOnly).toBe(false);
});

it('ignores composing save shortcuts while the schedule is valid', async () => {
	const { onSave } = renderExistingSchedule();
	const save = await screen.findByRole<HTMLButtonElement>('button', { name: 'Save Prompt' });
	await waitFor(() => expect(save.disabled).toBe(false));
	const input = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Prompt' });
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true, isComposing: true });
	await fireEvent.keyDown(input, { key: 'Enter', metaKey: true, keyCode: 229 });
	expect(onSave).not.toHaveBeenCalled();
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
});

it('retains fields but blocks click and keyboard retries after unknown creation', async () => {
	const { prompt, onSave } = renderExistingSchedule();
	onSave.mockRejectedValue(new ApiMutationOutcomeUnknownError('Check Scheduled prompts before creating another.'));
	const save = await screen.findByRole<HTMLButtonElement>('button', { name: 'Save Prompt' });
	await waitFor(() => expect(save.disabled).toBe(false));
	await fireEvent.click(save);
	await waitFor(() => expect(save.disabled).toBe(true));
	const input = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Prompt' });
	expect(input.value).toBe(prompt.prompt);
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
		request: { kind: 'edit', initialPrompt: prompt }, onClose: vi.fn(),
	});
	return screen.findByRole<HTMLTextAreaElement>('textbox', { name: 'Prompt' });
}

it('preserves the draft on pause and blocks stale edits after another client changes the task', async () => {
	const prompt = existingSchedule();
	const paused = { ...prompt, enabled: false };
	const setEnabled = vi.fn(async () => ({
		success: true as const, snapshot: { revision: 2, prompts: [paused], runLog: [] },
	}));
	const update = vi.fn();
	const input = await renderEditor(prompt, { setEnabled, update });
	await fireEvent.input(input, { target: { value: 'Unsaved text' } });
	const toggle = screen.getByRole('switch');
	await fireEvent.click(toggle);
	await waitFor(() => expect(toggle.getAttribute('aria-checked')).toBe('false'));
	expect(setEnabled).toHaveBeenCalledWith({ expectedRevision: 1, id: prompt.id, enabled: false });
	expect(input.value).toBe('Unsaved text');
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save Prompt' });
	prompts.applySnapshot({ revision: 3, prompts: [{ ...paused }], runLog: [] });
	await waitFor(() => expect(save.disabled).toBe(false));
	prompts.applySnapshot({ revision: 4, prompts: [{ ...paused, prompt: 'External edit' }], runLog: [] });
	await waitFor(() => expect(save.disabled).toBe(true));
	expect(input.value).toBe('Unsaved text');
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	expect(update).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Discard edits and reload' }));
	await waitFor(() => expect(input.value).toBe('External edit'));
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
	await fireEvent.input(input, { target: { value: 'Unsaved text' } });
	const toggle = screen.getByRole<HTMLButtonElement>('switch');
	await fireEvent.click(toggle);
	expect(toggle.disabled).toBe(true);
	expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Remove prompt' }).disabled).toBe(true);
	await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
	expect(update).not.toHaveBeenCalled();
	prompts.applySnapshot({ revision: 3, prompts: [{ ...paused, prompt: 'Other edit' }], runLog: [] });
	pending.resolve({ success: true, snapshot: { revision: 2, prompts: [paused], runLog: [] } });
	expect(await screen.findByRole('button', { name: 'Discard edits and reload' })).toBeTruthy();
	expect(input.value).toBe('Unsaved text');
	expect(prompts.prompts[0].prompt).toBe('Other edit');
});

it('preserves draft fields on a refused resume and guards removal confirmation against a stale target', async () => {
	const prompt = { ...existingSchedule(), enabled: false, name: 'Saved reminder' };
	const remove = vi.fn();
	const setEnabled = vi.fn().mockRejectedValue(new Error('Cannot resume this task'));
	const input = await renderEditor(prompt, { remove, setEnabled });
	await fireEvent.input(input, { target: { value: '' } });
	await fireEvent.click(screen.getByRole('switch'));
	expect(await screen.findByText('Cannot resume this task')).toBeTruthy();
	const removeButton = screen.getByRole('button', { name: 'Remove prompt' });
	await fireEvent.click(removeButton);
	const dialog = () => screen.findByRole('dialog', { name: 'Remove Scheduled Prompt' });
	await fireEvent.click(within(await dialog()).getByRole('button', { name: 'Cancel' }));
	expect(input.value).toBe('');
	await fireEvent.click(removeButton);
	const confirm = within(await dialog()).getByRole<HTMLButtonElement>('button', { name: 'Remove prompt' });
	prompts.applySnapshot({ revision: 2, prompts: [{ ...prompt, name: 'Renamed task' }], runLog: [] });
	await waitFor(() => expect(confirm.disabled).toBe(true));
	expect(remove).not.toHaveBeenCalled();
});

it('warns before permanent pause, never offers edit or resume, and permits removal', async () => {
	const prompt = existingSchedule();
	const paused = { ...prompt, enabled: false };
	const setEnabled = vi.fn().mockRejectedValueOnce(new Error('Offline')).mockResolvedValueOnce({
		success: true, snapshot: { revision: 2, prompts: [paused], runLog: [] },
	});
	const remove = vi.fn().mockResolvedValue({ success: true, snapshot: { revision: 3, prompts: [], runLog: [] } });
	prompts = new ScheduledPromptsStore({ setEnabled, remove });
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, [prompt.id]);
	const onClose = vi.fn();
	render(ScheduledPromptEditorHost, { request: { kind: 'workflow-prompt', initialPrompt: prompt }, onClose });
	expect(await screen.findByText(/cannot edit it or resume it after pausing/)).toBeTruthy();
	expect(screen.queryByRole('button', { name: 'Save Prompt' })).toBeNull();
	expect(setEnabled).not.toHaveBeenCalled();
	const pause = screen.getByRole('button', { name: 'Pause permanently' });
	await fireEvent.click(pause);
	expect(await screen.findByText('Offline')).toBeTruthy();
	await fireEvent.click(pause);
	expect(await screen.findByText('Paused')).toBeTruthy();
	expect(setEnabled).toHaveBeenLastCalledWith({ expectedRevision: 1, id: prompt.id, enabled: false });
	expect(screen.queryByRole('switch')).toBeNull();
	expect(screen.queryByRole('button', { name: 'Pause permanently' })).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: 'Remove prompt' }));
	const confirm = await screen.findByRole('dialog', { name: 'Remove Scheduled Prompt' });
	await fireEvent.click(within(confirm).getByRole('button', { name: 'Remove prompt' }));
	await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
	expect(remove).toHaveBeenCalledWith({ expectedRevision: 2, id: prompt.id });
});

it.each(['edit', 'workflow-prompt'] as const)('waits for verified details after invalidation between picker and %s editor', async kind => {
	const prompt = existingSchedule();
	const workflowPromptIds = kind === 'workflow-prompt' ? [prompt.id] : [];
	const pending = Promise.withResolvers<ScheduledPromptsDetails>();
	const get = vi.fn().mockReturnValueOnce(pending.promise).mockResolvedValueOnce({
		snapshot: { revision: 2, prompts: [prompt], runLog: [] }, workflowPromptIds,
	});
	const byChatId = { '1791420000000010': { enabled: 1, total: 1 } };
	const getSummary = vi.fn().mockResolvedValueOnce({ revision: 1, byChatId }).mockResolvedValueOnce({ revision: 2, byChatId });
	prompts = new ScheduledPromptsStore({ get, getSummary });
	await prompts.loadSummaryInBackground();
	prompts.applySnapshot({ revision: 1, prompts: [prompt], runLog: [] }, workflowPromptIds);
	const closePicker = prompts.watchDetails();
	closePicker();
	await prompts.refreshIfLoaded();
	expect(getSummary).toHaveBeenCalledTimes(2);
	expect(prompts.snapshot).toBeNull();
	render(ScheduledPromptEditorHost, { request: { kind, initialPrompt: prompt }, onClose: vi.fn() });
	const assertUnverified = () => {
		expect(screen.queryByText(/has been removed or has already run/)).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Remove prompt' }).disabled).toBe(true);
		if (kind === 'edit') {
			expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save Prompt' }).disabled).toBe(true);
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
	const name = kind === 'edit' ? 'Save Prompt' : 'Pause permanently';
	await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(false));
	expect(screen.queryByText(/has been removed or has already run/)).toBeNull();
	prompts.applySnapshot({ revision: 3, prompts: [], runLog: [] }, []);
	expect(await screen.findByText(/has been removed or has already run/)).toBeTruthy();
});
