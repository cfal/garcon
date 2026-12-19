import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type {
	ScheduledPrompt,
	ScheduledPromptRunLogEntry,
	ScheduledPromptSchedule,
} from '$shared/scheduled-prompts';
import type { WorkflowDefinition } from '$shared/workflow-types';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import ScheduledPromptRow from '../ScheduledPromptRow.svelte';

let prompts: ScheduledPromptsStore;
let workspace: { ownerReady: boolean; saveHeads: WorkflowSaveHeads };
vi.mock('$lib/context', async (original) => ({
	...await original<typeof import('$lib/context')>(),
	getScheduledPrompts: () => prompts,
	getWorkflowWorkspace: () => workspace,
}));

beforeEach(() => {
	prompts = new ScheduledPromptsStore();
	prompts.applySnapshot({ revision: 1, prompts: [], runLog: [] });
	workspace = {
		ownerReady: true,
		saveHeads: new WorkflowSaveHeads({
			list: async () => ({ definitions: [] }),
			detail: async () => {
				throw new Error('Offline');
			},
			bundle: async () => {
				throw new Error('unused');
			},
			validate: async () => {
				throw new Error('unused');
			},
		}),
	};
});

function makePrompt(schedule: ScheduledPromptSchedule): ScheduledPrompt {
	return {
		id: 'prompt-1',
		enabled: true,
		schedule,
		target: { type: 'existing-chat', chatId: '123', busyBehavior: 'skip' },
		prompt: 'Review the build',
		createdAt: '2030-01-01T00:00:00.000Z',
		updatedAt: '2030-01-01T00:00:00.000Z',
	};
}

interface RowOptions {
	executorLabel?: string;
	existingChat?: Pick<ChatSessionRecord, 'id' | 'title'>;
	lastRun?: ScheduledPromptRunLogEntry;
	lastRunChatId?: string | null;
	onToggle?: () => void;
	toggling?: boolean;
	disabled?: boolean;
	onOpenChat?: (chatId: string) => void;
	onOpenInNewChat?: () => void;
}

function renderRow(scheduledPrompt: ScheduledPrompt, currentTime: Date, options: RowOptions = {}) {
	return render(ScheduledPromptRow, {
		scheduledPrompt,
		currentTime,
		onToggle: vi.fn(),
		...options,
		index: 0,
		total: 1,
		onEdit: vi.fn(),
		onRemove: vi.fn(),
		onMove: vi.fn(),
	});
}

function slotText(container: HTMLElement, slot: string): string {
	return (
		container
			.querySelector(`[data-slot="${slot}"]`)
			?.textContent?.replace(/\s+/g, ' ')
			.trim() ?? ''
	);
}

describe('ScheduledPromptRow', () => {
	it('keeps an exhausted workflow schedule visible but cannot re-enable or edit it as a chat prompt', () => {
		const onToggle = vi.fn();
		renderRow({
			...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), enabled: false,
			target: { type: 'published-workflow', definitionId: 'definition-1', revision: 2,
				target: { executorId: 'remote-test', agentId: 'shell', projectPath: '/synthetic' },
				inputs: {}, budget: { maxLaunches: 1 }, remainingFirings: 0 },
		}, new Date(), { onToggle });
		expect(screen.getByText('Firing allowance exhausted')).toBeTruthy();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', true);
		expect(screen.queryByRole('button', { name: 'Edit' })).toBeNull();
		expect(onToggle).not.toHaveBeenCalled();
	});
	it.each([false, true])('exposes Open in new chat only when its target can be copied (available: %s)', async available => {
		const onOpenInNewChat = vi.fn();
		renderRow(makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), new Date(), {
			onOpenInNewChat: available ? onOpenInNewChat : undefined,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Prompt actions' }));
		const item = screen.getByRole('menuitem', { name: 'Open in new chat' });
		expect(item.hasAttribute('data-disabled')).toBe(!available);
		await fireEvent.click(item);
		expect(onOpenInNewChat).toHaveBeenCalledTimes(available ? 1 : 0);
	});

	it.each([0, 1, 2])('disables endpoint moves at their boundaries (index %s)', async index => {
		const onMove = vi.fn();
		render(ScheduledPromptRow, {
			scheduledPrompt: makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
			currentTime: new Date(), index, total: 3,
			onToggle: vi.fn(), onEdit: vi.fn(), onRemove: vi.fn(), onMove,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Prompt actions' }));
		const top = screen.getByRole('menuitem', { name: 'Move to top' });
		const bottom = screen.getByRole('menuitem', { name: 'Move to bottom' });
		expect(top.hasAttribute('data-disabled')).toBe(index === 0);
		expect(bottom.hasAttribute('data-disabled')).toBe(index === 2);
		await fireEvent.click(index === 0 ? bottom : top);
		expect(onMove).toHaveBeenCalledWith(index === 0 ? 'bottom' : 'top');
	});

	it('uses a static task name as the heading and retains a muted prompt preview', () => {
		const prompt = { ...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), name: 'Daily {{current_date}} review' };
		renderRow(prompt, new Date('2030-01-01T00:00:00.000Z'));
		expect(screen.getByRole('heading', { name: prompt.name })).toBeTruthy();
		expect(screen.getByText(prompt.prompt).className).toContain('text-muted-foreground');
	});
	it.each([
		['<garcon-schedule-action />', 'Scheduled action'],
		[
			'<garcon-schedule-action>\nReview A &amp; B\nSecond line\n</garcon-schedule-action>',
			'Review A & B',
		],
		[
			'<garcon-schedule-action>\nMalformed &unknown;\n</garcon-schedule-action>',
			'<garcon-schedule-action>',
		],
	])('renders the action title for %s', (prompt, title) => {
		renderRow(
			{ ...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), prompt },
			new Date('2030-01-01T00:00:00.000Z'),
		);
		expect(screen.getByRole('heading', { name: title })).toBeTruthy();
	});
	it('shows new-chat agent and tags below the target row', () => {
		const scheduledPrompt: ScheduledPrompt = {
			...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:03:59.000Z' }),
			target: {
				type: 'new-chat',
				agentId: 'codex',
				projectPath: '/workspace/project',
				model: 'gpt-5',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				permissionMode: 'acceptEdits',
				thinkingMode: 'high',
				agentSettingsById: {
					codex: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
				tags: ['qa', 'review-needed', 'frontend'],
				preambleChoice: { mode: 'defaults' },
			},
		};

		renderRow(scheduledPrompt, new Date('2030-01-01T00:00:00.000Z'));

		const target = screen.getByText('New chat in project');
		const agent = screen.getByText('Codex');
		expect(target.closest('[data-slot="scheduled-prompt-target"]')?.getAttribute('title')).toBe(
			'/workspace/project',
		);
		expect(screen.getByText('qa')).toBeTruthy();
		expect(screen.getByText('review-needed')).toBeTruthy();
		expect(screen.getByText('+1')).toBeTruthy();
		expect(screen.getByText('gpt-5')).toBeTruthy();
		expect(screen.queryByText(/preambles/)).toBeNull();
		expect(target.compareDocumentPosition(agent) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
	});

	it('shows an explicit preamble selection but not the automatic default', () => {
		const scheduledPrompt = makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' });
		renderRow(
			{
				...scheduledPrompt,
				target: {
					type: 'new-chat',
					agentId: 'codex',
					projectPath: '/workspace/project/',
					model: 'gpt-5',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
					permissionMode: 'default',
					thinkingMode: 'none',
					agentSettingsById: {},
					tags: [],
					preambleChoice: { mode: 'explicit', orderedPreambleIds: ['a', 'b'] },
				},
			},
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(screen.getByText('2 preambles selected')).toBeTruthy();
		expect(screen.getByText('New chat in project')).toBeTruthy();
	});

	it('opens the target chat of an existing-chat prompt', async () => {
		const onOpenChat = vi.fn();
		renderRow(
			makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
			new Date('2030-01-01T00:00:00.000Z'),
			{ existingChat: { id: '123', title: 'Daily review' }, onOpenChat },
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Daily review' }));

		expect(onOpenChat).toHaveBeenCalledWith('123');
	});

	it('flags an existing-chat prompt whose chat is gone', () => {
		renderRow(
			makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(screen.getByText('Missing chat: 123')).toBeTruthy();
	});

	it('summarizes the last run and links the chat it created', async () => {
		const onOpenChat = vi.fn();
		const lastRun: ScheduledPromptRunLogEntry = {
			at: new Date(2030, 0, 1, 8, 0, 0, 0).toISOString(),
			scheduledPromptId: 'prompt-1',
			promptLabel: 'Review the build',
			outcome: 'created-chat',
			chatId: '456',
			message: 'Prompt executed successfully; created chat 456.',
		};
		const { container } = renderRow(
			makePrompt({ type: 'once', nextRunAt: '2030-01-03T04:00:00.000Z' }),
			new Date(2030, 0, 1, 9, 0, 0, 0),
			{ lastRun, lastRunChatId: '456', onOpenChat },
		);

		expect(slotText(container, 'scheduled-prompt-last-run')).toMatch(
			/^Last run Today at .+: Started a new chat Open chat$/,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Open chat' }));
		expect(onOpenChat).toHaveBeenCalledWith('456');
	});

	it('explains a failed last run and omits the row until a run is recorded', () => {
		const prompt = makePrompt({ type: 'once', nextRunAt: '2030-01-03T04:00:00.000Z' });
		const now = new Date(2030, 0, 1, 9, 0, 0, 0);
		const first = renderRow(prompt, now);
		expect(first.container.querySelector('[data-slot="scheduled-prompt-last-run"]')).toBeNull();
		first.unmount();

		const { container } = renderRow(prompt, now, {
			lastRun: {
				at: new Date(2029, 11, 31, 8, 0, 0, 0).toISOString(),
				scheduledPromptId: 'prompt-1',
				promptLabel: 'Review the build',
				outcome: 'failed',
				chatId: null,
				message: 'Prompt failed: Chat is unavailable.',
			},
		});
		const lastRunRow = container.querySelector('[data-slot="scheduled-prompt-last-run"]');
		expect(lastRunRow?.textContent).toMatch(/Last run Yesterday at .+: Failed/);
		expect(lastRunRow?.getAttribute('title')).toBe('Prompt failed: Chat is unavailable.');
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
	});

	it('shows the executor as a pill above the title', () => {
		const scheduledPrompt = makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' });
		const rendered = renderRow(scheduledPrompt, new Date('2030-01-01T00:00:00.000Z'), {
			executorLabel: 'Build worker',
		});

		const pill = rendered.container.querySelector('[data-slot="scheduled-prompt-executor"]');
		expect(pill?.getAttribute('title')).toBe('Executor: Build worker');
		expect(screen.getByText('Executor: Build worker')).toBeTruthy();
		expect(pill?.textContent).toContain('Build worker');
		const heading = screen.getByRole('heading', { name: 'Review the build' });
		expect(pill!.compareDocumentPosition(heading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

		rendered.unmount();
		const withoutExecutor = renderRow(scheduledPrompt, new Date('2030-01-01T00:00:00.000Z'));
		expect(
			withoutExecutor.container.querySelector('[data-slot="scheduled-prompt-executor"]'),
		).toBeNull();
	});

	it('shows the remaining time for a one-off scheduled prompt', () => {
		const { container } = renderRow(
			makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4, 3, 59, 0).toISOString() }),
			new Date(2030, 0, 1, 0, 0, 0, 0),
		);

		expect(slotText(container, 'scheduled-prompt-cadence')).toBe('One off');
		expect(slotText(container, 'scheduled-prompt-next-run')).toMatch(/^Today at .+ · in 4h3m$/);
	});

	it('shows and updates the next-run countdown for a recurring scheduled prompt', async () => {
		const scheduledPrompt = makePrompt({
			type: 'recurring',
			intervalMinutes: 120,
			nextRunAt: '2030-01-01T02:03:00.000Z',
			endAt: null,
		});
		const { container, rerender } = renderRow(
			scheduledPrompt,
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(slotText(container, 'scheduled-prompt-next-run')).toMatch(/ · in 2h3m$/);

		await rerender({
			scheduledPrompt,
			currentTime: new Date('2030-01-01T02:03:00.000Z'),
			index: 0,
			total: 1,
			onToggle: vi.fn(),
			onEdit: vi.fn(),
			onRemove: vi.fn(),
			onMove: vi.fn(),
		});

		expect(slotText(container, 'scheduled-prompt-next-run')).toMatch(/ · due now$/);
	});

	it.each([
		{ intervalMinutes: 1, label: 'Every minute' },
		{ intervalMinutes: 5, label: 'Every 5 minutes' },
		{ intervalMinutes: 59, label: 'Every 59 minutes' },
		{ intervalMinutes: 90, label: 'Every 90 minutes' },
		{ intervalMinutes: 60, label: 'Hourly' },
		{ intervalMinutes: 300, label: 'Every 5 hours' },
		{ intervalMinutes: 1440, label: 'Daily' },
		{ intervalMinutes: 2880, label: 'Every 2 days' },
		{ intervalMinutes: 10080, label: 'Weekly' },
	])('labels a $intervalMinutes-minute cadence as "$label"', ({ intervalMinutes, label }) => {
		const { container } = renderRow(
			makePrompt({
				type: 'recurring',
				intervalMinutes,
				nextRunAt: '2030-01-01T02:03:00.000Z',
				endAt: null,
			}),
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(slotText(container, 'scheduled-prompt-cadence')).toBe(label);
	});

	it('shows when a recurring prompt ends', () => {
		const { container } = renderRow(
			makePrompt({
				type: 'recurring',
				intervalMinutes: 1440,
				nextRunAt: '2030-01-01T02:03:00.000Z',
				endAt: new Date(2030, 1, 14, 9, 0, 0, 0).toISOString(),
			}),
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(slotText(container, 'scheduled-prompt-cadence')).toMatch(/^Daily until .*2030$/);
	});

	it('keeps reorder and remove behind the prompt actions menu', () => {
		renderRow(
			makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
			new Date('2030-01-01T00:00:00.000Z'),
		);

		expect(screen.getByRole('button', { name: 'Edit prompt' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Prompt actions' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Remove prompt' })).toBeNull();
	});
});


it('exposes a named switch and replaces the countdown with Paused when off', async () => {
  const onToggle = vi.fn();
  const prompt = { ...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), enabled: false };
  const { container } = renderRow(prompt, new Date('2030-01-01T00:00:00.000Z'), { onToggle });
  const toggle = screen.getByRole('switch', { name: 'Scheduled prompt enabled: Review the build' });
  expect(toggle.getAttribute('aria-checked')).toBe('false');
  expect(slotText(container, 'scheduled-prompt-next-run')).toBe('Paused');
  await fireEvent.click(toggle);
  expect(onToggle).toHaveBeenCalledOnce();
  expect(toggle.getAttribute('aria-checked')).toBe('false');
});

it('keeps the saved switch value and blocks duplicate requests while saving', () => {
  renderRow(makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }), new Date(), { toggling: true });
  const toggle = screen.getByRole('switch') as HTMLButtonElement;
  expect(toggle.disabled).toBe(true);
  expect(toggle.getAttribute('aria-busy')).toBe('true');
  expect(toggle.getAttribute('aria-checked')).toBe('true');
});

function workflowPrompt(remainingFirings = 2): ScheduledPrompt {
	return {
		...makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
		id: 'schedule-1',
		target: {
			type: 'published-workflow',
			definitionId: 'definition-1',
			revision: 1,
			target: { executorId: 'remote-test', agentId: 'shell', projectPath: '/synthetic' },
			inputs: {},
			budget: { maxLaunches: 1 },
			remainingFirings,
		},
	};
}

function headRevision(revision: number): WorkflowDefinition {
	return {
		definitionId: 'definition-1',
		name: 'Nightly review',
		revision,
		bundleDigest: `sha256:save-${revision}`,
	};
}

function seedWorkflowRow(prompt: ScheduledPrompt, head?: WorkflowDefinition): void {
	prompts.applySnapshot({ revision: 2, prompts: [prompt], runLog: [] });
	if (head) workspace.saveHeads.prime([head]);
}

describe('ScheduledPromptRow workflow save status', () => {
	it('shows an earlier save with review beside the workflow target', () => {
		const prompt = workflowPrompt();
		seedWorkflowRow(prompt, headRevision(2));
		const { container } = renderRow(prompt, new Date('2030-01-01T00:00:00.000Z'));
		expect(screen.getByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toBeTruthy();
		expect(container.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', false);
	});

	it('shows the latest save without a review action for current workflow rows', () => {
		const prompt = workflowPrompt();
		seedWorkflowRow(prompt, headRevision(1));
		renderRow(prompt, new Date('2030-01-01T00:00:00.000Z'));
		expect(screen.getByText('Uses latest save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
	});

	it('keeps a workflow schedule pausable while its save status is unavailable', async () => {
		const prompt = workflowPrompt();
		prompts.applySnapshot({ revision: 2, prompts: [prompt], runLog: [] });
		renderRow(prompt, new Date('2030-01-01T00:00:00.000Z'));
		expect(await screen.findByText("Couldn't check the latest save")).toBeTruthy();
		expect(screen.queryByText('Uses latest save')).toBeNull();
		expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', false);
	});

	it('omits review for an exhausted workflow schedule', () => {
		const prompt = workflowPrompt(0);
		seedWorkflowRow(prompt, headRevision(2));
		renderRow({ ...prompt, enabled: false }, new Date('2030-01-01T00:00:00.000Z'));
		expect(screen.getByText('Uses earlier save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', true);
	});

	it('does not render a workflow save status for chat prompt rows', () => {
		const { container } = renderRow(
			makePrompt({ type: 'once', nextRunAt: '2030-01-01T04:00:00.000Z' }),
			new Date('2030-01-01T00:00:00.000Z'),
		);
		expect(container.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull();
	});
});
