import type { WorkflowSidebarRun } from '$shared/workflow-types';

export function owningWorkflowRun(
	runs: readonly WorkflowSidebarRun[] | undefined,
	chatId: string,
): WorkflowSidebarRun | undefined {
	if (!chatId) return undefined;
	return runs?.find((run) => run.ownedChatIds.includes(chatId));
}
