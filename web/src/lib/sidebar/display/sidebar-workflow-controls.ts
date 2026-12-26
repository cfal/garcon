import type { WorkflowSidebarRun } from '$shared/workflow-types';

export interface SidebarWorkflowControls {
	readonly runs: readonly WorkflowSidebarRun[];
	readonly runsAvailable: boolean;
	toggle(key: string): void;
	openRun(runId: string): void;
	openChat(chatId: string): void;
	chatTitle(chatId: string): string;
	refresh(): void;
}
