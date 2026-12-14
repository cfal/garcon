import {
	SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX,
	SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN,
	MAX_WORKFLOW_SCHEDULE_FIRINGS,
	type ScheduledPromptScheduleInput,
} from '$shared/scheduled-prompts';
import { localDateTimeToUtcIso } from '$lib/scheduling/local-schedule';

export interface WorkflowScheduleCadenceInput {
	readonly type: ScheduledPromptScheduleInput['type'];
	readonly firstDate: string;
	readonly firstTime: string;
	readonly intervalMinutes: number | undefined;
	readonly maxFirings: number | undefined;
}

export type WorkflowScheduleCadence =
	| { readonly ok: true; readonly schedule: ScheduledPromptScheduleInput; readonly maxFirings: number }
	| { readonly ok: false; readonly issue: 'time' | 'past' | 'interval' | 'firings' };

export function workflowScheduleCadence(input: WorkflowScheduleCadenceInput, now: number): WorkflowScheduleCadence {
	const first = localDateTimeToUtcIso(input.firstDate, input.firstTime);
	if (first === null) return { ok: false, issue: 'time' };
	if (Date.parse(first) <= now) return { ok: false, issue: 'past' };
	if (input.type === 'once') return { ok: true, schedule: { type: 'once', runAtUtc: first }, maxFirings: 1 };
	const { intervalMinutes, maxFirings } = input;
	if (intervalMinutes === undefined || !Number.isSafeInteger(intervalMinutes) ||
		intervalMinutes < SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN || intervalMinutes > SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX) {
		return { ok: false, issue: 'interval' };
	}
	if (maxFirings === undefined || !Number.isSafeInteger(maxFirings) || maxFirings < 1 || maxFirings > MAX_WORKFLOW_SCHEDULE_FIRINGS) {
		return { ok: false, issue: 'firings' };
	}
	return { ok: true, schedule: { type: 'recurring', firstRunAtUtc: first, intervalMinutes, endAtUtc: null }, maxFirings };
}
