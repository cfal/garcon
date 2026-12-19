import { parseChatSearch, type ChatFilterSpec } from '$shared/chat-filter-query';
import {
	getChatSessions,
	getLocalSettings,
	getSidebarSearch,
	getWorkflowWorkspace,
} from '$lib/context';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import { buildSidebarWorkflowRows } from '$lib/sidebar/display/sidebar-workflow-rows';
import {
	SIDEBAR_WORKFLOW_BAND_KEY,
	SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX,
	sidebarWorkflowRunKey,
	type SidebarRowModel,
	type SidebarVirtualRow,
	type SidebarVirtualWorkflowRow,
	type SidebarWorkflowFilter,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import { enabledSidebarGroupingFields } from '$lib/sidebar/display/sidebar-preferences';

export interface AppShellSidebarWorkflowsOptions {
	getChatProjection(): SidebarRowModel;
	getSelectedRunId(): string | null;
	openRun(runId: string): void;
	openChat(chatId: string): void;
	openLibrary(): void;
}

function isWorkflowRow(row: SidebarVirtualRow): row is SidebarVirtualWorkflowRow {
	return (
		row.type === 'workflow-run' || row.type === 'workflow-group' || row.type === 'workflow-band'
	);
}

function isTextOnlyFilter(spec: ChatFilterSpec): boolean {
	return (
		spec.titles.length === 0 &&
		spec.tags.length === 0 &&
		spec.agents.length === 0 &&
		spec.models.length === 0 &&
		spec.status === undefined &&
		spec.orderGroup === undefined &&
		spec.project.length === 0 &&
		(spec.ids?.length ?? 0) === 0 &&
		(spec.parents?.length ?? 0) === 0 &&
		(spec.sources?.length ?? 0) === 0 &&
		(spec.createdBefore?.length ?? 0) === 0 &&
		(spec.createdAfter?.length ?? 0) === 0 &&
		(spec.updatedBefore?.length ?? 0) === 0 &&
		(spec.updatedAfter?.length ?? 0) === 0
	);
}

function isChatOnlyQuery(query: string): boolean {
	const spec = parseChatSearch(query);
	return spec.textTokens.length === 0 || !isTextOnlyFilter(spec);
}

function retainKeys(
	current: ReadonlySet<string>,
	valid: ReadonlySet<string>,
): ReadonlySet<string> | null {
	for (const key of current) {
		if (!valid.has(key)) {
			const next = new Set<string>();
			for (const entry of current) {
				if (valid.has(entry)) next.add(entry);
			}
			return next;
		}
	}
	return null;
}

export class AppShellSidebarWorkflows implements SidebarWorkflowControls {
	readonly #options: AppShellSidebarWorkflowsOptions;
	readonly #sessions = getChatSessions();
	readonly #localSettings = getLocalSettings();
	readonly #sidebarSearch = getSidebarSearch();
	readonly #sidebar = getWorkflowWorkspace().sidebar;
	filter = $state<SidebarWorkflowFilter>('all');
	#expandedKeys = $state.raw<ReadonlySet<string>>(new Set<string>());
	#collapsedKeys = $state.raw<ReadonlySet<string>>(new Set<string>());
	#ownerGeneration: number | null = null;
	#sidebarGeneration: number | null = null;
	#lastSelectedChatId: string | null | undefined = undefined;
	#lastSelectedRunId: string | null | undefined = undefined;
	#handledAncestorKeys = new Set<string>();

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

	get hasSnapshot(): boolean {
		return this.#sidebar.snapshot !== null;
	}

	get hasMoreTerminal(): boolean {
		return this.#sidebar.snapshot?.hasMoreTerminal ?? false;
	}

	projection = $derived.by(() => ({
		rowModel: buildSidebarWorkflowRows({
			chats: this.#options.getChatProjection(),
			allChats: this.#sessions.orderedChats,
			snapshot: this.#sidebar.snapshot,
			stale: this.#sidebar.stale,
			filter: this.filter,
			query: this.#sidebarSearch.activeQuery.trim(),
			chatOnlyFilter: this.#chatOnlyFilter(),
			useBand: this.#useBand(),
			selectedChatId: this.#sessions.selectedChatId,
			selectedRunId: this.#options.getSelectedRunId(),
			expandedKeys: this.#expandedKeys,
			collapsedKeys: this.#collapsedKeys,
			nestDelegatedChats: this.#localSettings.sidebarNestDelegatedChats,
			separateArchivedBranches: this.#localSettings.sidebarSeparateArchivedBranches,
		}),
	}));

	reconcile(): void {
		const ownerGeneration = this.#sidebar.ownerGeneration;
		const generation = this.#sidebar.generation;
		if (this.#ownerGeneration === null || this.#sidebarGeneration === null) {
			this.#ownerGeneration = ownerGeneration;
			this.#sidebarGeneration = generation;
		} else if (ownerGeneration !== this.#ownerGeneration) {
			this.#ownerGeneration = ownerGeneration;
			this.#sidebarGeneration = generation;
			this.filter = 'all';
			this.#expandedKeys = new Set<string>();
			this.#collapsedKeys = new Set<string>();
			this.#lastSelectedChatId = undefined;
			this.#lastSelectedRunId = undefined;
			this.#handledAncestorKeys = new Set<string>();
			return;
		} else if (generation !== this.#sidebarGeneration) {
			this.#sidebarGeneration = generation;
			this.#expandedKeys = new Set<string>();
			this.#collapsedKeys = new Set<string>();
			this.#lastSelectedChatId = undefined;
			this.#lastSelectedRunId = undefined;
			this.#handledAncestorKeys = new Set<string>();
			return;
		}
		this.#prune();
		const chatId = this.#sessions.selectedChatId;
		const runId = this.#options.getSelectedRunId();
		const selectionChanged =
			chatId !== this.#lastSelectedChatId || runId !== this.#lastSelectedRunId;
		if (selectionChanged) {
			this.#lastSelectedChatId = chatId;
			this.#lastSelectedRunId = runId;
			this.#handledAncestorKeys = new Set<string>();
		}
		const ancestorKeys = this.projection.rowModel.selectedAncestorKeys;
		if (ancestorKeys === undefined) return;
		const newlyApplicable = ancestorKeys.filter((key) => !this.#handledAncestorKeys.has(key));
		if (newlyApplicable.length === 0) return;
		this.#handledAncestorKeys = new Set([...this.#handledAncestorKeys, ...newlyApplicable]);
		this.#expand(newlyApplicable);
	}

	setFilter(filter: SidebarWorkflowFilter): void {
		if (filter === this.filter) return;
		this.filter = filter;
	}

	toggle(key: string): void {
		if (!key) return;
		const row = this.projection.rowModel.rows.find(
			(candidate) => isWorkflowRow(candidate) && candidate.key === key,
		);
		const expanded = row && isWorkflowRow(row) ? !row.isCollapsed : this.#isExpandedWithoutRow(key);
		const nextExpanded = new Set(this.#expandedKeys);
		const nextCollapsed = new Set(this.#collapsedKeys);
		if (expanded) {
			nextExpanded.delete(key);
			nextCollapsed.add(key);
		} else {
			nextCollapsed.delete(key);
			nextExpanded.add(key);
		}
		this.#expandedKeys = nextExpanded;
		this.#collapsedKeys = nextCollapsed;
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

	openLibrary(): void {
		this.#options.openLibrary();
	}

	retry(): void {
		this.#sidebar.retry();
	}

	#chatOnlyFilter(): boolean {
		const query = this.#sidebarSearch.activeQuery.trim();
		if (!query) return false;
		if (this.#sidebarSearch.transcript.transcriptSearchQuery === query) return true;
		return isChatOnlyQuery(query);
	}

	#useBand(): boolean {
		if (this.#localSettings.sidebarSortMode === 'manual') return true;
		return enabledSidebarGroupingFields(this.#localSettings.sidebarGroupingFields).length > 0;
	}

	#isExpandedWithoutRow(key: string): boolean {
		if (key === SIDEBAR_WORKFLOW_BAND_KEY) return !this.#collapsedKeys.has(key);
		return this.#expandedKeys.has(key);
	}

	#prune(): void {
		const snapshot = this.#sidebar.snapshot;
		if (!snapshot || this.#sidebar.loading || this.#sidebar.stale || this.#sidebar.failed) {
			return;
		}
		const valid = new Set<string>([SIDEBAR_WORKFLOW_BAND_KEY]);
		for (const run of snapshot.runs) valid.add(sidebarWorkflowRunKey(run.runId));
		const query = this.#sidebarSearch.activeQuery.trim();
		let pruneGroupRows = this.filter !== 'chats' && !query;
		if (pruneGroupRows) {
			let hasWorkflowRows = false;
			for (const row of this.projection.rowModel.rows) {
				if (row.type === 'workflow-run' || row.type === 'workflow-group') {
					hasWorkflowRows = true;
					valid.add(row.key);
				}
			}
			pruneGroupRows = hasWorkflowRows;
		}
		if (!pruneGroupRows) {
			for (const key of this.#expandedKeys) {
				if (key.startsWith(SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX)) valid.add(key);
			}
			for (const key of this.#collapsedKeys) {
				if (key.startsWith(SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX)) valid.add(key);
			}
		}
		const expanded = retainKeys(this.#expandedKeys, valid);
		const collapsed = retainKeys(this.#collapsedKeys, valid);
		if (expanded) this.#expandedKeys = expanded;
		if (collapsed) this.#collapsedKeys = collapsed;
	}

	#expand(keys: Iterable<string>): void {
		let expanded: Set<string> | null = null;
		let collapsed: Set<string> | null = null;
		for (const key of keys) {
			if (!key) continue;
			if (!this.#expandedKeys.has(key)) {
				expanded ??= new Set(this.#expandedKeys);
				expanded.add(key);
			}
			if (this.#collapsedKeys.has(key)) {
				collapsed ??= new Set(this.#collapsedKeys);
				collapsed.delete(key);
			}
		}
		if (expanded) this.#expandedKeys = expanded;
		if (collapsed) this.#collapsedKeys = collapsed;
	}
}
