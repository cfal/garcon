import { effectiveExecutorId } from '$shared/executors';
import type { ScheduledPrompt } from '$shared/scheduled-prompts';

export function scheduledPromptExecutorId(
	scheduledPrompt: ScheduledPrompt,
	existingChat: { readonly executorId?: string | null } | undefined,
): string | null {
	if (scheduledPrompt.target.type === 'new-chat') {
		return effectiveExecutorId(scheduledPrompt.target.executorId);
	}
	if (scheduledPrompt.target.type === 'published-workflow') return scheduledPrompt.target.target.executorId;
	return existingChat ? effectiveExecutorId(existingChat.executorId) : null;
}
