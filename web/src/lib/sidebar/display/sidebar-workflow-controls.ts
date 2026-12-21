import type { WorkflowSidebarRun } from '$shared/workflow-types';

export interface SidebarWorkflowControls {
	readonly runs?: readonly WorkflowSidebarRun[];
	readonly loading: boolean;
	readonly failed: boolean;
	readonly stale: boolean;
	readonly ownershipPending: boolean;
	readonly hasSnapshot: boolean;
	toggle(key: string): void;
	openRun(runId: string): void;
	openChat(chatId: string): void;
	chatTitle(chatId: string): string;
	retry(): void;
}
