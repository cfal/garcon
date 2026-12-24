import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { AppShellStore } from '$lib/stores/app-shell.svelte';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
import type { ScheduledPrompt, ScheduledPromptsDetails, ScheduledPromptsSummary } from '$shared/scheduled-prompts';
import ScheduledTasksButton from '../ScheduledTasksButton.svelte';
import ScheduledTasksButtonTestHost from './ScheduledTasksButtonTestHost.svelte';

let sessions: ChatSessionsStore;
let prompts: ScheduledPromptsStore;
let shell: AppShellStore;
vi.mock('$lib/context', () => ({
	getChatSessions: () => sessions,
	getAppShell: () => shell,
	getScheduledPrompts: () => prompts,
	getMinuteClock: () => ({ currentTime: new Date('2030-01-01T00:00:00Z') }),
	getOptionalTransientLayers: () => null,
}));

beforeEach(() => {
	sessions = new ChatSessionsStore();
	sessions.byId = { a: chat('a'), b: chat('b') };
	prompts = new ScheduledPromptsStore();
	shell = new AppShellStore();
});
afterEach(cleanup);

function task(id: string, enabled = true): ScheduledPrompt {
	return {
		id, enabled, name: 'Task ' + id, prompt: 'Synthetic body',
		schedule: { type: 'once', nextRunAt: '2030-01-02T09:00:00.000Z' },
		target: { type: 'existing-chat', chatId: 'a', busyBehavior: 'queue' },
		createdAt: '2029-01-01T00:00:00.000Z', updatedAt: '2029-01-01T00:00:00.000Z',
	};
}

async function open(tasks: ScheduledPrompt[], isMobile = false, draft = false) {
	prompts.applySnapshot({ revision: 1, prompts: tasks, runLog: [] });
	const view = render(ScheduledTasksButton, { chatId: 'a', totalCount: tasks.length, enabledCount: tasks.filter(task => task.enabled).length, draft, isMobile });
	const trigger = screen.getByRole('button', { name: 'Scheduled tasks' });
	await fireEvent.click(trigger);
	return { view, trigger };
}

it.each([true, false])('searches and edits a paused task directly (mobile %s)', async (mobile) => {
	const paused = task('beta', false);
	const { trigger } = await open([task('alpha'), paused], mobile);
	expect(trigger.title).toBe('1 enabled · 1 paused · 2 total');
	const input = await screen.findByRole('combobox');
	await waitFor(() => expect(document.activeElement).toBe(input));
	await fireEvent.input(input, { target: { value: 'missing' } });
	expect(screen.getByText('No matching tasks')).toBeTruthy();
	expect(screen.getByRole('button', { name: 'Create new task' })).toBeTruthy();
	await fireEvent.input(input, { target: { value: ' BETA ' } });
	expect(screen.getByRole('option').textContent).toContain('Paused');
	await fireEvent.keyDown(input, { key: 'Enter' });
	await waitFor(() => expect(shell.scheduledPromptEditor).toEqual({ kind: 'edit', initialPrompt: paused }));
	expect(shell.showScheduledPrompts).toBe(false);
});

it('keeps the active task when a refresh inserts a task above it', async () => {
	const original = task('original');
	const { view } = await open([original]);
	const input = await screen.findByRole('combobox');
	const tasks = [task('new'), original];
	prompts.applySnapshot({ revision: 2, prompts: tasks, runLog: [] });
	await view.rerender({ totalCount: 2, enabledCount: 2 });
	expect(screen.getByRole('option', { selected: true }).textContent).toContain('Task original');
	await fireEvent.keyDown(input, { key: 'Enter' });
	await waitFor(() => expect(shell.scheduledPromptEditor).toEqual({ kind: 'edit', initialPrompt: original }));
});

it('offers creation for an empty chat using that panel as the target', async () => {
	await open([]);
	expect(await screen.findByText('No tasks scheduled for this chat')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Create new task' }));
	expect(shell.scheduledPromptEditor).toEqual({ kind: 'create', initialExistingChatId: 'a' });
});

it('explains why a draft cannot be scheduled', async () => {
	await open([], false, true);
	expect((await screen.findByRole<HTMLButtonElement>('button', { name: 'Create new task' })).disabled).toBe(true);
	expect(screen.getByText(/Start this chat/)).toBeTruthy();
});

it('rechecks target membership when closing the picker', async () => {
	const first = task('first');
	const { trigger } = await open([first]);
	const option = await screen.findByRole('option');
	const selecting = fireEvent.click(option);
	prompts.applySnapshot({ revision: 2, prompts: [], runLog: [] });
	await selecting;
	expect(shell.scheduledPromptEditor).toBeNull();
	await waitFor(() => expect(document.activeElement).toBe(trigger));
});

it('blocks creation until the first load succeeds and supports retry', async () => {
	const get = vi.fn().mockRejectedValueOnce(new Error('Offline')).mockResolvedValueOnce({
		snapshot: { revision: 1, prompts: [], runLog: [] }, workflowPromptIds: [],
	});
	prompts = new ScheduledPromptsStore({ get });
	render(ScheduledTasksButton, { chatId: 'a', totalCount: 0, enabledCount: 0, draft: false, isMobile: false });
	await fireEvent.click(screen.getByRole('button', { name: 'Scheduled tasks' }));
	const create = await screen.findByRole<HTMLButtonElement>('button', { name: 'Create new task' });
	expect(create.disabled).toBe(true);
	expect(await screen.findByText('Offline')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
	await waitFor(() => expect(create.disabled).toBe(false));
	expect(get).toHaveBeenCalledTimes(2);
});

it('keeps paused tasks visible and closes the picker on a change of chat', async () => {
	const { view, trigger } = await open([task('only', false)]);
	expect(trigger.title).toBe('0 enabled · 1 paused · 1 total');
	expect(await screen.findByRole('option', { name: /Paused/ })).toBeTruthy();
	await view.rerender({ chatId: 'b', totalCount: 0, enabledCount: 0 });
	await waitFor(() => expect(screen.queryByRole('combobox')).toBeNull());
	expect(shell.scheduledPromptEditor).toBeNull();
});

it('loads the picker lazily and routes workflow-created prompts to restricted management', async () => {
	const original = task('ordinary');
	original.target = { type: 'existing-chat', chatId: 'a', busyBehavior: 'skip' };
	const workflow = { ...original, id: 'workflow' };
	const get = vi.fn().mockResolvedValue({
		snapshot: { revision: 1, prompts: [original, workflow], runLog: [] }, workflowPromptIds: [workflow.id],
	});
	prompts = new ScheduledPromptsStore({ get });
	render(ScheduledTasksButton, { chatId: 'a', totalCount: 2, enabledCount: 2, draft: false, isMobile: false });
	expect(get).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Scheduled tasks' }));
	const options = await screen.findAllByRole('option');
	expect(options[0].textContent).not.toContain('cannot edit');
	expect(options[1].textContent).toContain('cannot edit');
	await fireEvent.click(options[1]);
	await waitFor(() => expect(shell.scheduledPromptEditor).toEqual({ kind: 'workflow-prompt', initialPrompt: workflow }));
	expect(get).toHaveBeenCalledOnce();
});

it.each([true, false])('keeps a newly counted chat open until its tasks load (retry %s)', async retry => {
	const summary = Promise.withResolvers<ScheduledPromptsSummary>();
	const pending = Promise.withResolvers<ScheduledPromptsDetails>();
	const updated = { snapshot: { revision: 2, prompts: [task('first')], runLog: [] }, workflowPromptIds: [] };
	const get = vi.fn()
		.mockResolvedValueOnce({ snapshot: { revision: 1, prompts: [], runLog: [] }, workflowPromptIds: [] })
		.mockReturnValueOnce(pending.promise)
		.mockResolvedValueOnce(updated);
	prompts = new ScheduledPromptsStore({ get, getSummary: () => summary.promise });
	const initial = prompts.loadSummaryInBackground();
	const close = prompts.watchDetails();
	await prompts.ensureLoaded();
	summary.resolve({ revision: 2, byChatId: { a: { enabled: 1, total: 1 } } });
	await initial;
	expect(get).toHaveBeenCalledTimes(2);
	close();
	render(ScheduledTasksButtonTestHost);
	const trigger = screen.getByRole('button', { name: 'Scheduled tasks' });
	await fireEvent.click(trigger);
	expect(trigger.isConnected).toBe(true);
	expect(trigger.getAttribute('aria-expanded')).toBe('true');
	expect(await screen.findByText('Loading scheduled prompts...')).toBeTruthy();
	expect(screen.queryByText('No tasks scheduled for this chat')).toBeNull();
	if (retry) {
		pending.reject(new Error('Offline'));
		const button = await screen.findByRole('button', { name: 'Retry' });
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(button);
	} else {
		pending.resolve(updated);
	}
	expect(await screen.findByRole('option', { name: /Task first/ })).toBeTruthy();
	expect(screen.getByRole('button', { name: 'Scheduled tasks' })).toBe(trigger);
	expect(trigger.getAttribute('aria-expanded')).toBe('true');
});
