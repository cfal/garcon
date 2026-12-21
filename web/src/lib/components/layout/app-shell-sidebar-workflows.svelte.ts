import {
	getChatSessions,
	getWorkflowWorkspace,
	getSidebarProjectCollapse,
	getLocalSettings,
} from '$lib/context';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import { buildSidebarWorkflowRows } from '$lib/sidebar/display/sidebar-workflow-rows';
import type { SidebarRowModel } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import { sidebarCollapsesDelegatedChatsByDefault } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
export interface AppShellSidebarWorkflowsOptions {
	getChatProjection(): SidebarRowModel;
	getSelectedRunId(): string | null;
	openRun(runId: string): void;
	openChat(chatId: string): void;
}

export class AppShellSidebarWorkflows implements SidebarWorkflowControls {
	readonly #options: AppShellSidebarWorkflowsOptions;
	readonly #sessions = getChatSessions();
	readonly #localSettings = getLocalSettings();
	readonly #collapse = getSidebarProjectCollapse();
	readonly #sidebar = getWorkflowWorkspace().sidebar;
	constructor(options: AppShellSidebarWorkflowsOptions) {
		this.#options = options;
	}

	get controls(): SidebarWorkflowControls {
		return this;
	}

	get loading(): boolean {
		return this.#sidebar.loading;
	}

	get failed(): boolean {
		return this.#sidebar.failed;
	}

	get stale(): boolean {
		return this.#sidebar.stale;
	}

	get ownershipPending(): boolean {
		return this.#sidebar.ownershipPending;
	}

	get hasCompleteRoster(): boolean {
		return this.#sidebar.snapshot?.hasMoreTerminal === false;
	}

	get hasSnapshot(): boolean {
		return this.#sidebar.snapshot !== null;
	}

	projection = $derived.by(() => ({
		rowModel: buildSidebarWorkflowRows(
			this.#options.getChatProjection(),
			this.#options.getSelectedRunId(),
		),
	}));

	get runs() {
		return this.#sidebar.snapshot?.runs;
	}
	toggle(key: string): void {
		const row = this.projection.rowModel.rows.find((row) => row.key === key);
		if (row?.type !== 'workflow-run' || !row.sortable.branch?.collapsible) return;
		this.#collapse.toggle(
			row.sortable.branch.collapseKey,
			sidebarCollapsesDelegatedChatsByDefault({
				nestDelegatedChats: this.#localSettings.sidebarNestDelegatedChats,
				hideIdleDelegatedChats: this.#localSettings.sidebarHideIdleDelegatedChats,
				collapseDelegatedChatsByDefault: this.#localSettings.collapseDelegatedChatsByDefault,
			}),
		);
	}

	openRun(runId: string): void {
		this.#options.openRun(runId);
	}

	openChat(chatId: string): void {
		this.#options.openChat(chatId);
	}

	chatTitle(chatId: string): string {
		const chat = this.#sessions.byId[chatId];
		if (chat) return chat.title;
		return this.#sessions.orderedChats.find((entry) => entry.id === chatId)?.title ?? '';
	}

	retry(): void {
		this.#sidebar.retry();
	}
}
