import { chat, sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type {
	SidebarVirtualChatRow,
	SidebarVirtualSectionHeaderRow,
	SidebarVirtualWorkflowRunRow,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures';

export function chatRow(
	id: string,
	overrides: Partial<SidebarVirtualChatRow> = {},
): SidebarVirtualChatRow {
	return {
		type: 'chat',
		key: `chat:${id}`,
		depth: 0,
		chat: chat(id),
		list: 'normal',
		isPinned: false,
		isArchived: false,
		reorderScopeKey: 'scope',
		reorderScopeIds: [],
		...overrides,
	};
}

export function sectionHeaderRow(key: string, depth: number): SidebarVirtualSectionHeaderRow {
	return {
		type: 'section-header',
		key,
		depth,
		section: 'active',
		count: 1,
		containsChat: () => false,
		isCollapsed: false,
	};
}

export function workflowRunRow(
	runId: string,
	overrides: Partial<SidebarVirtualChatRow> = {},
): SidebarVirtualWorkflowRunRow {
	const sortable = {
		...sortableRun(workflowSidebarRun(runId)),
		reorderScopeKey: 'scope',
		...overrides,
	};
	return {
		type: 'workflow-run',
		sortable,
		key: sortable.key,
		depth: sortable.depth,
		run: workflowSidebarRun(runId),
		isCollapsed: false,
		collapsible: false,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
	};
}

export function countingScope(values: string[]) {
	let reads = 0;
	const ids = new Proxy(values, {
		get(target, key, receiver) {
			if (typeof key === 'string' && /^\d+$/.test(key)) reads += 1;
			return Reflect.get(target, key, receiver);
		},
	});
	return {
		ids,
		get reads() {
			return reads;
		},
	};
}
