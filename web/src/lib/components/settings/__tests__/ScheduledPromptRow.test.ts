import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ScheduledPrompt, ScheduledPromptSchedule } from '$shared/scheduled-prompts';
import type { WorkflowDefinition } from '$shared/workflow-types';
import { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
import { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
import ScheduledPromptRow from '../../scheduled-prompts/ScheduledPromptRow.svelte';
import { QUIET_BADGE_PILL_CLASS } from '$lib/components/shared/pill-class';
import { SCHEDULED_PROMPT_LABEL_MAX_LENGTH } from '$shared/scheduled-prompts';
import {
	scheduledPromptName,
	scheduledPromptPreview,
} from '../../scheduled-prompts/scheduled-prompt-view';
import { createExecutorStartupFixture } from '$lib/chat/new-chat/__tests__/executor-startup-fixture';

let fixture: ReturnType<typeof createExecutorStartupFixture>;
let prompts: ScheduledPromptsStore;
let workspace: { ownerReady: boolean; saveHeads: WorkflowSaveHeads };
vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getScheduledPrompts: () => prompts,
	getChatSessions: () => ({ byId: {} }),
	getExecutors: () => fixture.executors,
	getModelCatalog: () => fixture.modelCatalog,
	getWorkflowWorkspace: () => workspace,
}));

beforeEach(() => {
	fixture = createExecutorStartupFixture();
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

it('limits the preview of a long scheduled prompt without splitting a character', () => {
	const task = makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1).toISOString() });
	const prefix = 'a'.repeat(SCHEDULED_PROMPT_LABEL_MAX_LENGTH - 1);
	const prompt = prefix + '📅' + 'more'.repeat(60000);
	expect(scheduledPromptPreview({ ...task, name: 'Daily', prompt })).toBe(prefix);
	expect(scheduledPromptPreview({ ...task, prompt: 'Daily\n' + prompt })).toBe(prefix);
});

function renderRow(
	prompt: ScheduledPrompt,
	currentTime: Date,
	options: {
		onToggle?: () => void;
		toggling?: boolean;
		onOpenInNewChat?: () => void;
		index?: number;
		onMove?: () => void;
		byWorkflow?: boolean;
		focal?: boolean;
	} = {},
) {
	const index = options.index ?? 0;
	return render(ScheduledPromptRow, {
		view: {
			prompt,
			title: scheduledPromptName(prompt),
			chat: undefined,
			lastRun: undefined,
			byWorkflow: options.byWorkflow ?? false,
			offlineExecutor: null,
			problem: false,
		},
		currentTime,
		focal: options.focal ?? false,
		toggling: !!options.toggling,
		disabled: !!options.toggling,
		canMoveUp: index > 0,
		canMoveDown: index < 2,
		onOpen: vi.fn(),
		onToggle: options.onToggle ?? vi.fn(),
		onRuns: vi.fn(),
		onRemove: vi.fn(),
		onMove: options.onMove ?? vi.fn(),
		onOpenChat: vi.fn(),
		onOpenInNewChat: options.onOpenInNewChat,
	});
}
describe('ScheduledPromptRow', () => {
	it('shares the library pill style for Workflow and keeps focal distinct from hover', () => {
		renderRow(makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }), new Date(2030, 0, 1), { byWorkflow: true, focal: false });
		const badge = screen.getByText('Workflow');
		expect(badge.className).toBe(QUIET_BADGE_PILL_CLASS);
		expect(badge.getAttribute('title')?.length).toBeGreaterThan(0);
		const article = badge.closest('article')!;
		expect(article.className).toContain('hover:bg-sidebar-chat-item-hover-bg');
		expect(article.className).toContain('transition-colors');
		expect(article.className).toContain('group/row');
		expect(article.innerHTML).not.toContain('sm:hidden');
		expect(article.innerHTML).not.toContain('max-sm:hidden');
		cleanup();
		renderRow(makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }), new Date(2030, 0, 1), { byWorkflow: false, focal: true });
		const focalArticle = document.querySelector('[data-slot="scheduled-prompt-row"]')!;
		expect(focalArticle.className).toContain('bg-accent/60');
		expect(focalArticle.className).toContain('hover:bg-accent/60');
		expect(focalArticle.className).not.toContain('hover:bg-sidebar-chat-item-hover-bg');
	});

	it('keeps an exhausted workflow schedule visible but cannot re-enable it', () => {
		const onToggle = vi.fn();
		renderRow(
			{
				...makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
				enabled: false,
				target: {
					type: 'published-workflow',
					definitionId: 'definition-1',
					revision: 2,
					target: { executorId: 'remote-test', agentId: 'shell', projectPath: '/synthetic' },
					inputs: {},
					budget: { maxLaunches: 1 },
					remainingFirings: 0,
				},
			},
			new Date(2030, 0, 1),
			{ onToggle },
		);
		expect(screen.getAllByText(/No runs left/)[0]).toBeTruthy();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', true);
		expect(onToggle).not.toHaveBeenCalled();
	});
	it.each([false, true])(
		'exposes Open in new chat only when its target can be copied (available: %s)',
		async (available) => {
			const onOpenInNewChat = vi.fn();
			renderRow(
				makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
				new Date(2030, 0, 1),
				{
					onOpenInNewChat: available ? onOpenInNewChat : undefined,
				},
			);
			await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
			const item = screen.getByRole('menuitem', { name: 'Open in new chat' });
			expect(item.hasAttribute('data-disabled')).toBe(!available);
			await fireEvent.click(item);
			expect(onOpenInNewChat).toHaveBeenCalledTimes(available ? 1 : 0);
		},
	);

	it.each([0, 1, 2])('disables endpoint moves at their boundaries (index %s)', async (index) => {
		const onMove = vi.fn();
		renderRow(
			makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
			new Date(2030, 0, 1),
			{
				index,
				onMove,
			},
		);
		await fireEvent.click(screen.getByRole('button', { name: /More actions for/ }));
		const top = screen.getByRole('menuitem', { name: 'Move to top' });
		const bottom = screen.getByRole('menuitem', { name: 'Move to bottom' });
		expect(top.hasAttribute('data-disabled')).toBe(index === 0);
		expect(bottom.hasAttribute('data-disabled')).toBe(index === 2);
		await fireEvent.click(index === 0 ? bottom : top);
		expect(onMove).toHaveBeenCalledWith(index === 0 ? 'bottom' : 'top');
	});

	it('uses a static task name as the heading and retains a muted prompt preview', () => {
		const prompt = {
			...makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
			name: 'Daily {{current_date}} review',
		};
		renderRow(prompt, new Date(2030, 0, 1));
		expect(screen.getByRole('button', { name: 'Edit ' + prompt.name })).toBeTruthy();
		expect(screen.getByText(prompt.prompt).className).toContain('text-muted-foreground');
	});
	it.each([
		['<garcon-schedule-action />', 'Scheduled action', ''],
		[
			'<garcon-schedule-action>\nReview A &amp; B\nSecond line\n</garcon-schedule-action>',
			'Review A & B',
			'Second line',
		],
		[
			'<garcon-schedule-action>\nMalformed &unknown;\n</garcon-schedule-action>',
			'<garcon-schedule-action>',
			'Malformed &unknown; </garcon-schedule-action>',
		],
		['\nReview the build', 'Untitled prompt', 'Review the build'],
	])('renders title and preview for %s', (prompt, title, preview) => {
		const { container } = renderRow(
			{ ...makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }), prompt },
			new Date(2030, 0, 1),
		);
		expect(screen.getByRole('button', { name: 'Edit ' + title })).toBeTruthy();
		const texts = [...container.querySelectorAll('span')].map((span) => span.textContent?.trim());
		expect(texts).toContain(preview);
		if (!title.startsWith('<')) expect(container.textContent).not.toContain('schedule-action');
	});
	it('shows the next run and recalculates the countdown', async () => {
		const prompt = makePrompt({
			type: 'recurring',
			intervalMinutes: 60,
			endAt: null,
			nextRunAt: new Date(2030, 0, 1, 4).toISOString(),
		});
		const { container, rerender } = renderRow(prompt, new Date(2030, 0, 1, 2));
		expect(container.textContent).toContain('2h');
		await rerender({ currentTime: new Date(2030, 0, 1, 3, 45) });
		expect(container.textContent).toContain('15m');
	});
});
it('exposes a named switch and replaces the countdown with Paused when off', async () => {
	const onToggle = vi.fn();
	const prompt = {
		...makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
		enabled: false,
	};
	const { container } = renderRow(prompt, new Date(2030, 0, 1), { onToggle });
	const toggle = screen.getByRole('switch', { name: 'Scheduled prompt enabled: Review the build' });
	expect(toggle.getAttribute('aria-checked')).toBe('false');
	expect(container.textContent).toContain('Paused');
	const main = screen.getByRole('button', { name: 'Edit Review the build' });
	const description = main
		.getAttribute('aria-describedby')!
		.split(' ')
		.map((id) => document.getElementById(id)?.textContent)
		.join(' ');
	expect(description).toContain('Paused');
	expect(description).toContain('Chat no longer exists');
	expect(description).not.toContain('2030');
	await fireEvent.click(toggle);
	expect(onToggle).toHaveBeenCalledOnce();
	expect(toggle.getAttribute('aria-checked')).toBe('false');
});

it('keeps the saved switch value and blocks duplicate requests while saving', () => {
	renderRow(
		makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
		new Date(2030, 0, 1),
		{
			toggling: true,
		},
	);
	const toggle = screen.getByRole('switch') as HTMLButtonElement;
	expect(toggle.disabled).toBe(true);
	expect(toggle.getAttribute('aria-busy')).toBe('true');

	expect(toggle.getAttribute('aria-checked')).toBe('true');
});

function workflowPrompt(remainingFirings = 2): ScheduledPrompt {
	return {
		...makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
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
		const { container } = renderRow(prompt, new Date(2030, 0, 1));
		expect(screen.getByText('Uses earlier save')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Review & update' })).toBeTruthy();
		expect(container.querySelector('[data-slot="workflow-schedule-review"]')).not.toBeNull();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', false);
	});

	it('shows the latest save without a review action for current workflow rows', () => {
		const prompt = workflowPrompt();
		seedWorkflowRow(prompt, headRevision(1));
		renderRow(prompt, new Date(2030, 0, 1));
		expect(screen.getByText('Uses latest save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
	});

	it('keeps a workflow schedule pausable while its save status is unavailable', async () => {
		const prompt = workflowPrompt();
		prompts.applySnapshot({ revision: 2, prompts: [prompt], runLog: [] });
		renderRow(prompt, new Date(2030, 0, 1));
		expect(await screen.findByText("Couldn't check the latest save")).toBeTruthy();
		expect(screen.queryByText('Uses latest save')).toBeNull();
		expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', false);
	});

	it('omits review for an exhausted workflow schedule', () => {
		const prompt = workflowPrompt(0);
		seedWorkflowRow(prompt, headRevision(2));
		renderRow({ ...prompt, enabled: false }, new Date(2030, 0, 1));
		expect(screen.getByText('Uses earlier save')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Review & update' })).toBeNull();
		expect(screen.getByRole('switch')).toHaveProperty('disabled', true);
	});

	it('does not render a workflow save status for chat prompt rows', () => {
		const { container } = renderRow(
			makePrompt({ type: 'once', nextRunAt: new Date(2030, 0, 1, 4).toISOString() }),
			new Date(2030, 0, 1),
		);
		expect(container.querySelector('[data-slot="workflow-schedule-review"]')).toBeNull();
	});
});
