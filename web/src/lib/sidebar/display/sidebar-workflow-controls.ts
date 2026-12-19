import type { SidebarWorkflowFilter } from './sidebar-virtual-chat-list';

export interface SidebarWorkflowControls {
	readonly filter: SidebarWorkflowFilter;
	readonly loading: boolean;
	readonly failed: boolean;
	readonly stale: boolean;
	readonly hasSnapshot: boolean;
	readonly hasMoreTerminal: boolean;
	setFilter(filter: SidebarWorkflowFilter): void;
	toggle(key: string): void;
	openRun(runId: string): void;
	openChat(chatId: string): void;
	chatTitle(chatId: string): string;
	openLibrary(): void;
	retry(): void;
}
