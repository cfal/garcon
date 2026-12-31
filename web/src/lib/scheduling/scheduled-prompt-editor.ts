import { stableJsonStringify } from '$shared/json';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';

export type ScheduledPromptEditorRequest =
	| { kind: 'create'; initialExistingChatId: string | null }
	| { kind: 'edit' | 'workflow-prompt'; initialPrompt: ScheduledPrompt };

export function sameSavedTask(
	saved: ScheduledPrompt,
	current: ScheduledPrompt | undefined,
): boolean {
	if (!current) return false;
	if (saved === current) return true;
	return (
		saved.id === current.id &&
		sameSchedule(saved, current) &&
		saved.enabled === current.enabled &&
		saved.name === current.name &&
		saved.prompt === current.prompt &&
		stableJsonStringify(saved.target) === stableJsonStringify(current.target)
	);
}

function sameSchedule(saved: ScheduledPrompt, current: ScheduledPrompt): boolean {
	const a = saved.schedule,
		b = current.schedule;
	if (a.nextRunAt === b.nextRunAt)
		return (
			saved.updatedAt === current.updatedAt && stableJsonStringify(a) === stableJsonStringify(b)
		);
	if (
		a.type !== 'recurring' ||
		b.type !== 'recurring' ||
		a.intervalMinutes !== b.intervalMinutes ||
		a.endAt !== b.endAt
	)
		return false;
	const elapsed = Date.parse(b.nextRunAt) - Date.parse(a.nextRunAt);
	return elapsed > 0 && elapsed % (a.intervalMinutes * 60000) === 0;
}
