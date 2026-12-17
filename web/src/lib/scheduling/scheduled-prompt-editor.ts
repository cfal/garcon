import { stableJsonStringify } from '$shared/json';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';

export type ScheduledPromptEditorRequest =
	| { kind: 'create'; initialExistingChatId: string | null }
	| { kind: 'edit'; initialPrompt: ScheduledPrompt };

export function sameSavedTask(saved: ScheduledPrompt, current: ScheduledPrompt | undefined): boolean {
	return saved === current || (!!current &&
		saved.id === current.id &&
		saved.updatedAt === current.updatedAt &&
		saved.enabled === current.enabled &&
		saved.name === current.name &&
		saved.prompt === current.prompt &&
		stableJsonStringify(saved.schedule) === stableJsonStringify(current.schedule) &&
		stableJsonStringify(saved.target) === stableJsonStringify(current.target));
}
