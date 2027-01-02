import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { scheduledPromptExecutorId } from '$lib/scheduling/scheduled-prompt-executor.js';
import {
	formatCompactTimeUntil,
	formatNearbyDate,
	localCalendarDayOffset,
} from '$lib/scheduling/local-schedule';
import { recurringCadenceLabel, scheduledPromptTitle } from '$lib/scheduling/schedule-labels';
import { parseGarconScheduleAction, scheduledPromptLabel } from '$shared/garcon-schedule';
import type { ScheduledPrompt, ScheduledPromptRunLogEntry } from '$shared/scheduled-prompts';
import * as m from '$lib/paraglide/messages.js';

export type ScheduledPromptFilter = 'all' | 'active' | 'paused' | 'problems';

export interface ScheduledPromptView {
	readonly prompt: ScheduledPrompt;
	readonly title: string;
	readonly chat: ChatSessionRecord | undefined;
	readonly lastRun: ScheduledPromptRunLogEntry | undefined;
	readonly byWorkflow: boolean;
	readonly offlineExecutor: string | null;
	readonly problem: boolean;
}

export function shortProjectPath(path: string): string {
	return path.split(/[\\/]/u).filter(Boolean).slice(-2).join('/') || path;
}

export function scheduledPromptTargetLabel(view: ScheduledPromptView): string {
	const target = view.prompt.target;
	if (target.type === 'new-chat') return shortProjectPath(target.projectPath);
	if (target.type === 'published-workflow') return m.scheduled_prompts_workflow_badge();
	return view.chat?.title ?? m.scheduled_prompts_chat_gone();
}

export function scheduledPromptName(prompt: ScheduledPrompt): string {
	return prompt.name ?? scheduledPromptTitle(prompt.prompt);
}

export function scheduledPromptPreview({ name, prompt, target }: ScheduledPrompt): string {
	if (target.type === 'published-workflow') return target.target.projectPath;
	const text = parseGarconScheduleAction(prompt)?.body ?? prompt;
	const rest = name ? text : text.trimStart().slice(scheduledPromptLabel(prompt).length);
	return scheduledPromptLabel(rest.replace(/\s+/gu, ' '));
}

export function runFailed(run: ScheduledPromptRunLogEntry): boolean {
	return run.outcome === 'failed' || run.outcome === 'missed';
}

export function scheduledPromptViews(
	prompts: readonly ScheduledPrompt[],
	runLog: readonly ScheduledPromptRunLogEntry[],
	chats: Readonly<Record<string, ChatSessionRecord | undefined>>,
	executors: ExecutorsStore,
	byWorkflow: (id: string) => boolean,
): ScheduledPromptView[] {
	const lastRuns = new Map(runLog.map((run) => [run.scheduledPromptId, run]));
	return prompts.map((prompt) => {
		const { target } = prompt;
		const chat = target.type === 'existing-chat' ? chats[target.chatId] : undefined;
		const lastRun = lastRuns.get(prompt.id);
		const executorId = scheduledPromptExecutorId(prompt, chat);
		const offlineExecutor =
			executorId && executors.hasSnapshot && !executors.isReady(executorId)
				? executors.label(executorId)
				: null;
		const problem =
			(target.type === 'existing-chat' && !chat) ||
			(prompt.enabled && offlineExecutor !== null) ||
			(lastRun !== undefined && runFailed(lastRun));
		return {
			prompt,
			title: scheduledPromptName(prompt),
			chat,
			lastRun,
			byWorkflow: byWorkflow(prompt.id),
			offlineExecutor,
			problem,
		};
	});
}

export function matchesScheduledPrompt(
	{ prompt, title, chat, problem }: ScheduledPromptView,
	query: string,
	filter: ScheduledPromptFilter,
): boolean {
	if (filter === 'active' && !prompt.enabled) return false;
	if (filter === 'paused' && prompt.enabled) return false;
	if (filter === 'problems' && !problem) return false;
	const needle = query.trim().toLowerCase();
	if (!needle) return true;
	const { target } = prompt;
	const project =
		target.type === 'published-workflow'
			? target.target.projectPath
			: target.type === 'new-chat'
				? target.projectPath
				: (chat?.projectPath ?? '');
	return [title, prompt.prompt, chat?.title ?? '', project].some((value) =>
		value.toLowerCase().includes(needle),
	);
}

type Cadence =
	{ type: 'once' } | { type: 'recurring'; intervalMinutes: number; endAt: string | null };

export function cadenceLabel(schedule: Cadence, now: Date): string {
	if (schedule.type === 'once') return m.scheduled_prompts_once();
	const cadence = recurringCadenceLabel(schedule.intervalMinutes);
	return schedule.endAt
		? `${cadence} ${m.scheduled_prompts_until({ date: formatNearbyDate(schedule.endAt, now) })}`
		: cadence;
}

export function soonLabel(at: string, now: Date): string | null {
	if (localCalendarDayOffset(at, now) > 0) return null;
	const duration = formatCompactTimeUntil(at, now);
	return duration ? m.scheduled_prompts_runs_in({ duration }) : m.scheduled_prompts_due_now();
}
