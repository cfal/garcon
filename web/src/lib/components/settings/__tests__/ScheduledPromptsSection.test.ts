import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import type { ChatListEntry } from '$shared/chat-list';
import { renderScheduledPrompt } from '$lib/api/scheduled-prompts';
import { createExecutorStartupFixture } from '$lib/chat/new-chat/__tests__/executor-startup-fixture';
import { matchesScheduledPrompt } from '../../scheduled-prompts/scheduled-prompt-view';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import type {
	ScheduledPrompt,
	ScheduledPromptRunLogEntry,
	ScheduledPromptTarget,
} from '$shared/scheduled-prompts';

const onOpenChat = vi.hoisted(() => vi.fn());
vi.mock('$lib/chat/actions/chat-navigation.js', () => ({ gotoChat: onOpenChat }));
vi.mock('$lib/api/scheduled-prompts', () => ({ renderScheduledPrompt: vi.fn() }));

const ScheduledPromptsSectionTestHost = (await import('./ScheduledPromptsSectionTestHost.svelte'))
	.default;

function prompt(id: string, title: string, target: ScheduledPromptTarget): ScheduledPrompt {
	return {
		id,
		enabled: true,
		schedule: { type: 'once', nextRunAt: '2099-01-01T00:00:00.000Z' },
		target,
		prompt: title,
		createdAt: '2030-01-01T00:00:00.000Z',
		updatedAt: '2030-01-01T00:00:00.000Z',
	};
}

function newChat(executorId?: string): Extract<ScheduledPromptTarget, { type: 'new-chat' }> {
	return {
		type: 'new-chat',
		...(executorId ? { executorId } : {}),
		agentId: 'claude',
		projectPath: '/workspace/project',
		model: 'opus',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettingsById: {},
		tags: [],
		preambleChoice: { mode: 'defaults' },
	};
}

function existingChat(chatId: string): ScheduledPromptTarget {
	return { type: 'existing-chat', chatId, busyBehavior: 'queue' };
}

function chat(id: string, executorId: string): ChatListEntry {
	return {
		id,
		executorId,
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		agentOwnershipEpoch: 'epoch-1',
		model: 'opus',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: `Chat ${id}`,
		projectPath: '/worker/project',
		orderGroup: 'normal',
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
	};
}

function run(overrides: Partial<ScheduledPromptRunLogEntry>): ScheduledPromptRunLogEntry {
	return {
		at: new Date(2030, 0, 2, 9, 0, 0, 0).toISOString(),
		scheduledPromptId: 'prompt-1',
		promptLabel: 'Review the build',
		outcome: 'sent',
		chatId: '123',
		message: 'Prompt sent to chat 123.',
		...overrides,
	};
}

async function openRunLog(runLog: ScheduledPromptRunLogEntry[]) {
	const view = render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [chat('123', 'local')],
		prompts: [],
		runLog,
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Run Log' }));
	return view;
}

function entryTexts(): string[] {
	return [...document.querySelectorAll('[data-slot="scheduled-run-entry"]')].map(
		(element) => element.textContent?.replace(/\s+/g, ' ').trim() ?? '',
	);
}

function executorPill(title: string) {
	return (
		screen
			.getByRole('button', { name: 'Edit ' + title })
			.querySelector('[data-executor]')
			?.getAttribute('data-executor') ?? null
	);
}
describe('ScheduledPromptsSection', () => {
	it('loads a cold remote catalog before enabling an unguarded existing-chat copy', async () => {
		const { modelCatalog, remoteCatalog } = createExecutorStartupFixture();
		const metadata = remoteCatalog.agentMetadata;
		remoteCatalog.agentMetadata = {};
		const discovery = Promise.withResolvers<void>();
		vi.mocked(remoteCatalog.refreshIfStale).mockImplementation(async () => {
			await discovery.promise;
			remoteCatalog.agentMetadata = metadata;
		});
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor, remoteExecutor],
			modelCatalog,
			chats: [chat('chat-remote', remoteExecutor.id)],
			prompts: [prompt('remote-existing', 'Remote existing chat', existingChat('chat-remote'))],
		});
		await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
		expect(
			screen.getByRole('menuitem', { name: 'Open in new chat' }).getAttribute('aria-disabled'),
		).toBe('true');
		expect(remoteCatalog.refreshIfStale).toHaveBeenCalledOnce();
		expect(modelCatalog.refreshIfStale).not.toHaveBeenCalled();
		discovery.resolve();
		await vi.waitFor(() =>
			expect(
				screen.getByRole('menuitem', { name: 'Open in new chat' }).getAttribute('aria-disabled'),
			).not.toBe('true'),
		);
	});

	it('prepares an editable new-chat seed from the row without changing the schedule', async () => {
		const onOpenInNewChat = vi.fn();
		vi.mocked(renderScheduledPrompt).mockImplementation(async (request) => ({
			success: true,
			chatId: request.chatId,
			expandedText: `Review ${request.chatId}`,
		}));
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor],
			chats: [],
			prompts: [prompt('a', 'Review {{chat_id}}', newChat())],
			onOpenInNewChat,
		});
		await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Open in new chat' }));
		await vi.waitFor(() => expect(onOpenInNewChat).toHaveBeenCalledOnce());
		const seed = onOpenInNewChat.mock.calls[0][0];
		expect(seed.prefill).toBe(`Review ${seed.prospectiveChatId}`);
		expect(seed.startup).toMatchObject({
			executorId: 'local',
			projectPath: '/workspace/project',
			agentId: 'claude',
			model: 'opus',
		});
	});

	it.each(['success', 'failure'] as const)(
		'blocks a new scheduled draft until chat preparation settles with %s',
		async (outcome) => {
			const pending = Promise.withResolvers<void>();
			const onOpenInNewChat = vi.fn();
			vi.mocked(renderScheduledPrompt).mockImplementation(async (request) => {
				await pending.promise;
				return { success: true, chatId: request.chatId, expandedText: 'Review task' };
			});
			render(ScheduledPromptsSectionTestHost, {
				executors: [localExecutor],
				chats: [],
				prompts: [prompt('a', 'Review task', newChat())],
				onOpenInNewChat,
			});
			const addPrompt = screen.getByRole('button', { name: 'New' }) as HTMLButtonElement;
			expect(addPrompt.disabled).toBe(false);
			await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Open in new chat' }));
			try {
				addPrompt.click();
				await tick();
				expect(screen.queryByText('Scheduled prompt editor')).toBeNull();
				expect(addPrompt.disabled).toBe(true);
				expect(onOpenInNewChat).not.toHaveBeenCalled();
			} finally {
				if (outcome === 'success') pending.resolve();
				else pending.reject(new Error('Synthetic render failure'));
			}
			await vi.waitFor(() => expect(addPrompt.disabled).toBe(false));
			if (outcome === 'success') expect(onOpenInNewChat).toHaveBeenCalledOnce();
			else expect(screen.getByRole('alert').textContent?.trim()).toBe('Synthetic render failure');
		},
	);

	it.each(['superseded', 'unmounted'] as const)(
		'aborts rendering when the section is %s and ignores a late reply',
		async (reason) => {
			const pending = Promise.withResolvers<void>();
			const onOpenInNewChat = vi.fn();
			vi.mocked(renderScheduledPrompt).mockImplementation(async (request) => {
				await pending.promise;
				return { success: true, chatId: request.chatId, expandedText: 'Late rendered task' };
			});
			const view = render(ScheduledPromptsSectionTestHost, {
				executors: [localExecutor],
				chats: [],
				prompts: [prompt('a', 'Review task', newChat())],
				onOpenInNewChat,
			});
			await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
			await fireEvent.click(screen.getByRole('menuitem', { name: 'Open in new chat' }));
			expect(renderScheduledPrompt).toHaveBeenCalledOnce();
			const signal = vi.mocked(renderScheduledPrompt).mock.calls[0][1]?.signal;
			expect(signal?.aborted).toBe(false);
			try {
				if (reason === 'superseded') await view.rerender({ newChatRequestId: 1 });
				if (reason === 'unmounted') view.unmount();
				await tick();
				expect(signal?.aborted).toBe(true);
			} finally {
				pending.resolve();
			}
			await vi.mocked(renderScheduledPrompt).mock.results[0].value;
			await tick();
			expect(onOpenInNewChat).not.toHaveBeenCalled();
			expect(screen.queryByRole('alert')).toBeNull();
		},
	);

	it('shows where each prompt runs once a remote executor is configured', () => {
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor, remoteExecutor],
			chats: [chat('chat-remote', remoteExecutor.id)],
			prompts: [
				prompt('remote-new', 'Remote new chat', newChat(remoteExecutor.id)),
				prompt('local-new', 'Local new chat', newChat()),
				prompt('remote-existing', 'Remote existing chat', existingChat('chat-remote')),
				prompt('missing-existing', 'Missing existing chat', existingChat('chat-missing')),
			],
		});

		expect(executorPill('Remote new chat')).toBe('Worker');
		expect(executorPill('Local new chat')).toBe('Local');
		expect(executorPill('Remote existing chat')).toBe('Worker');
		expect(executorPill('Missing existing chat')).toBeNull();
	});

	it('keeps Local executor pills for new and existing chats when it is the only executor', () => {
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor],
			chats: [chat('chat-local', 'local')],
			prompts: [
				prompt('local-new', 'Local new chat', newChat()),
				prompt('local-existing', 'Local existing chat', existingChat('chat-local')),
				prompt('missing-existing', 'Missing existing chat', existingChat('chat-missing')),
			],
		});

		expect(screen.getByRole('button', { name: 'Edit Local new chat' })).toBeTruthy();
		expect(executorPill('Local new chat')).toBe('Local');
		expect(executorPill('Local existing chat')).toBe('Local');
		expect(executorPill('Missing existing chat')).toBeNull();
	});

	it('shows each prompt its latest run and opens the chat that run created', async () => {
		const own = { at: '2030-01-01T09:00:00.000Z', scheduledPromptId: 'local-new' };
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor],
			chats: [chat('chat-created', localExecutor.id)],
			prompts: [
				prompt('local-new', 'Local new chat', newChat()),
				prompt('never-run', 'Never run', newChat()),
				prompt('stale-chat', 'Stale chat', newChat()),
			],
			runLog: [
				run({ ...own, outcome: 'failed', chatId: null }),
				run({
					...own,
					at: '2030-01-01T10:00:00.000Z',
					outcome: 'created-chat',
					chatId: 'chat-created',
				}),
				run({ scheduledPromptId: 'stale-chat', outcome: 'created-chat', chatId: 'chat-deleted' }),
			],
		});

		const row = (title: string) =>
			screen.getByRole('button', { name: 'Edit ' + title }).closest('article') as HTMLElement;
		const lastRun = (title: string) =>
			row(title).querySelector('[data-slot="scheduled-prompt-last-run"]');

		expect(lastRun('Local new chat')?.textContent).toContain('Started a new chat');
		expect(lastRun('Never run')).toBeNull();
		expect(lastRun('Stale chat')?.textContent).toContain('Started a new chat');
		expect(within(row('Stale chat')).queryByRole('button', { name: 'Open chat' })).toBeNull();

		await fireEvent.click(within(row('Local new chat')).getByRole('button', { name: 'Open chat' }));
		expect(onOpenChat).toHaveBeenCalledWith('chat-created');
	});
});

it('limits workflow-created tasks to confirmed pause and removal while ordinary tasks stay editable', async () => {
	const target = { type: 'existing-chat', chatId: '123', busyBehavior: 'skip' } as const;
	const ordinary = prompt('ordinary', 'Ordinary', target);
	const restricted = prompt('workflow', 'Workflow', target);
	const paused = { ...prompt('paused', 'Already paused', target), enabled: false };
	render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [],
		prompts: [ordinary, restricted, paused],
		workflowPromptIds: [restricted.id, paused.id],
	});
	const rows = screen.getAllByRole('article').map((row) => within(row));
	expect(rows[0].getByRole('button', { name: /Edit/ })).toHaveProperty('disabled', false);

	expect(rows[1].queryByRole('button', { name: /Edit/ })).toBeNull();
	expect(rows[2].getByRole('switch')).toHaveProperty('disabled', true);
	await fireEvent.click(rows[1].getByRole('switch'));
	const dialog = await screen.findByRole('dialog', { name: 'Workflow' });
	expect(within(dialog).getByText(/cannot edit it or resume it after pausing/)).toBeTruthy();
	expect(within(dialog).getByRole('button', { name: 'Pause permanently' })).toBeTruthy();
	expect(within(dialog).getByRole('button', { name: 'Remove prompt' })).toBeTruthy();
});

it('includes due prompts in Next and keeps startup details in the tooltip', () => {
	const task = prompt('due', 'Due', {
		...newChat(),
		tags: ['urgent'],
		preambleChoice: { mode: 'explicit', orderedPreambleIds: ['a', 'b'] },
	});
	task.schedule.nextRunAt = new Date().toISOString();
	render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [],
		prompts: [task],
	});
	expect(screen.getByRole('button', { name: /Next: Due/ })).toBeTruthy();
	expect(screen.getAllByTitle(/urgent/)[0].title).toContain('2');
	expect(screen.queryByText('urgent')).toBeNull();
});

it('filters without reordering the original prompts', async () => {
	render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [],
		prompts: [
			prompt('a', 'Alpha', newChat()),
			{ ...prompt('b', 'Beta', newChat()), enabled: false },
			prompt('c', 'Gamma', existingChat('gone')),
		],
	});
	const names = () =>
		screen
			.getAllByRole('button', { name: /^Edit / })
			.map((button) => button.getAttribute('aria-label'));
	await fireEvent.click(screen.getByRole('radio', { name: /Problems/ }));
	expect(names()).toEqual(['Edit Gamma']);
	await fireEvent.click(screen.getByRole('radio', { name: 'Paused' }));
	expect(names()).toEqual(['Edit Beta']);
	await fireEvent.click(screen.getByRole('radio', { name: 'All' }));
	expect(names()).toEqual(['Edit Alpha', 'Edit Beta', 'Edit Gamma']);
});

it('keeps showing one prompt in its run log after the server removed it', async () => {
	const once = prompt('once', 'One-off', newChat());
	const { component } = render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [],
		prompts: [once, prompt('other', 'Other', newChat())],
	});
	await fireEvent.click(screen.getByRole('button', { name: 'More actions for One-off' }));
	await fireEvent.click(screen.getByRole('menuitem', { name: 'Run Log' }));
	component.scheduledPrompts.applySnapshot({
		revision: 2,
		prompts: [prompt('other', 'Other', newChat())],
		runLog: [
			run({ scheduledPromptId: 'other' }),
			run({ scheduledPromptId: 'once', promptLabel: 'One-off' }),
		],
	});
	await tick();
	expect(entryTexts()).toHaveLength(1);
	expect(entryTexts()[0]).toContain('One-off');
	await fireEvent.click(screen.getByRole('button', { name: 'Show the runs of all prompts' }));
	expect(entryTexts()).toHaveLength(2);
});

it.each([
	['first', false],
	['second', true],
] as const)('removes the %s prompt opened after direct entry', async (title, staysOpen) => {
	const appShell = createAppShellStore();
	const closed = vi.spyOn(appShell, 'closeScheduledPrompts');
	const first = prompt('first', 'first', existingChat('gone'));
	const { component } = render(ScheduledPromptsSectionTestHost, {
		appShell,
		executors: [localExecutor],
		chats: [],
		prompts: [first, prompt('second', 'second', existingChat('gone'))],
		workflowPromptIds: ['first', 'second'],
		request: { kind: 'edit', initialPrompt: first },
	});
	vi.spyOn(component.scheduledPrompts, 'remove').mockResolvedValue(undefined as never);
	if (staysOpen) {
		await fireEvent.click(screen.getByRole('button', { name: 'Back to scheduled prompts' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Open ' + title }));
	}
	await fireEvent.click(screen.getByRole('button', { name: 'Remove prompt' }));
	const confirm = await screen.findByRole('dialog', { name: 'Remove Scheduled Prompt' });
	await fireEvent.click(within(confirm).getByRole('button', { name: 'Remove prompt' }));
	await vi.waitFor(() => expect(component.scheduledPrompts.remove).toHaveBeenCalledWith(title));
	await tick();
	expect(closed).toHaveBeenCalledTimes(staysOpen ? 0 : 1);
	expect(screen.queryByRole('heading', { name: 'Scheduled Prompts' }) !== null).toBe(staysOpen);
});

it('drops the message of a failed change when the list is reloaded', async () => {
	const { component } = render(ScheduledPromptsSectionTestHost, {
		executors: [localExecutor],
		chats: [],
		prompts: [prompt('a', 'Alpha', newChat())],
	});
	vi.spyOn(component.scheduledPrompts, 'setEnabled').mockRejectedValue(new Error('Save failed'));
	vi.spyOn(component.scheduledPrompts, 'refreshInBackground').mockResolvedValue();
	await fireEvent.click(screen.getByRole('switch'));
	expect((await screen.findByRole('alert')).textContent).toContain('Save failed');
	await fireEvent.click(screen.getByRole('button', { name: 'Refresh scheduled prompts' }));
	expect(screen.queryByRole('alert')).toBeNull();
});

it('finds a scheduled workflow by its project path', () => {
	const view = {
		prompt: prompt('a', '', {
			type: 'published-workflow',
			definitionId: 'definition-1',
			revision: 1,
			target: { executorId: 'local', agentId: 'shell', projectPath: '/workspace/nightly' },
			inputs: {},
			budget: { maxLaunches: 1 },
			remainingFirings: 1,
		}),
		title: 'Release check',
		chat: undefined,
		lastRun: undefined,
		byWorkflow: false,
		offlineExecutor: null,
		problem: false,
	};
	expect(matchesScheduledPrompt(view, 'nightly', 'all')).toBe(true);
	expect(matchesScheduledPrompt(view, 'weekly', 'all')).toBe(false);
});

describe('run log', () => {
	it('links a workflow receipt to the workflow run rather than a chat', async () => {
		await openRunLog([
			run({ outcome: 'started-workflow', chatId: null, workflowRunId: 'run-synthetic' }),
		]);
		expect(screen.getByText('Started workflow')).toBeTruthy();
		expect(screen.getByRole('link', { name: 'Open workflow run' }).getAttribute('href')).toContain(
			'?workflowRun=run-synthetic',
		);
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
	});
	it('lists outcomes newest first under the label each run was recorded with', async () => {
		await openRunLog([
			run({ at: new Date(2030, 0, 1, 9, 0, 0, 0).toISOString(), outcome: 'skipped-busy' }),
			run({
				scheduledPromptId: 'prompt-removed',
				promptLabel: 'Rotate the keys',
				outcome: 'missed',
				chatId: null,
				message: 'Removed missed one-off prompt scheduled for 2030-01-02T08:00:00.000Z.',
			}),
			run({
				at: new Date(2030, 0, 2, 10, 0, 0, 0).toISOString(),
				scheduledPromptId: null,
				promptLabel: null,
				outcome: 'failed',
				chatId: null,
				message: 'Prompt reconciliation failed: disk full.',
			}),
		]);

		const texts = entryTexts();
		expect(texts).toHaveLength(3);
		expect(texts[0]).toContain('Failed');
		expect(texts[0]).toContain('Scheduler');
		expect(texts[0]).toContain('disk full');
		expect(texts[1]).toContain('Rotate the keys');
		expect(texts[1]).toContain('Missed');
		expect(texts[2]).toContain('Review the build');
		expect(texts[2]).toContain('Skipped, chat was busy');
	});

	it('opens only chats that still exist', async () => {
		await openRunLog([run({ outcome: 'created-chat', chatId: '999' }), run({ outcome: 'queued' })]);

		const openButtons = screen.getAllByRole('button', { name: 'Open chat' });
		expect(openButtons).toHaveLength(1);
		await fireEvent.click(openButtons[0]);
		expect(onOpenChat).toHaveBeenCalledWith('123');
	});

	it('names a schedule action that ran without a body', async () => {
		await openRunLog([run({ promptLabel: '' })]);

		expect(entryTexts()[0]).toContain('Scheduled action');
	});

	it('explains an empty log', async () => {
		await openRunLog([]);

		expect(screen.getByText('No runs since Garcon started.')).toBeTruthy();
	});

	it('searches only messages in the embedded history and excludes other prompts', async () => {
		const task = prompt('prompt-1', 'Review the build', existingChat('123'));
		render(ScheduledPromptsSectionTestHost, {
			executors: [localExecutor],
			chats: [],
			prompts: [task],
			workflowPromptIds: [task.id],
			runLog: [run({}), run({ scheduledPromptId: 'other' })],
			request: { kind: 'workflow-prompt', initialPrompt: task },
		});
		await fireEvent.click(screen.getByRole('tab', { name: 'Runs' }));
		const search = screen.getByRole('searchbox', { name: 'Filter by message' });
		expect(entryTexts()).toHaveLength(1);
		expect(entryTexts()[0]).not.toContain('Review the build');
		await fireEvent.input(search, { target: { value: 'Review' } });
		expect(entryTexts()).toHaveLength(0);
		await fireEvent.input(search, { target: { value: '123' } });
		expect(entryTexts()).toHaveLength(1);
	});
});

it('uses a maximized mobile frame and closes through app shell state', async () => {
	const appShell = createAppShellStore();
	appShell.openScheduledPrompts();
	render(ScheduledPromptsSectionTestHost, {
		appShell,
		executors: [localExecutor],
		prompts: [],
		chats: [],
	});

	const dialog = screen.getByRole('dialog');
	expect(screen.getByRole('heading', { name: 'Scheduled Prompts' })).toBeTruthy();

	expect(dialog.className).toContain('max-sm:[--app-viewport-center-y:var(--app-sheet-center-y)]');
	expect(dialog.className).toContain('max-sm:h-[var(--app-sheet-height,100dvh)]');
	expect(dialog.className).toContain('w-[var(--app-width,100%)]');
	expect(dialog.className).toContain('rounded-none');
	expect(dialog.className).toContain('h-[calc(var(--app-height,100dvh)*0.86)]');

	await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
	expect(appShell.showScheduledPrompts).toBe(false);
});
