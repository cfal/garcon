import { stableJsonStringify } from '$shared/json';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';

export type ScheduledPromptEditorRequest =
	| { kind: 'create'; initialExistingChatId: string | null }
	| { kind: 'edit' | 'workflow-prompt'; initialPrompt: ScheduledPrompt };

export function sameSavedTask(saved: ScheduledPrompt, current: ScheduledPrompt | undefined): boolean {
	if (!current) return false;
	if (saved === current) return true;
	return (
		saved.id === current.id &&
		saved.updatedAt === current.updatedAt &&
		saved.enabled === current.enabled &&
		saved.name === current.name &&
		saved.prompt === current.prompt &&
		stableJsonStringify(saved.schedule) === stableJsonStringify(current.schedule) &&
		stableJsonStringify(saved.target) === stableJsonStringify(current.target)
	);
}
