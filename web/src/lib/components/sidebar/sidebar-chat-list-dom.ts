import type { Edge } from '@atlaskit/pragmatic-drag-and-drop-hitbox/types';
import type { SidebarVirtualRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';

export function pointIsInsideViewport(
	viewport: HTMLElement,
	clientX: number,
	clientY: number,
): boolean {
	const rect = viewport.getBoundingClientRect();
	return (
		clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom
	);
}

export function mountedRowAtPoint(clientX: number, clientY: number): HTMLElement | null {
	const target = document.elementFromPoint(clientX, clientY);
	if (!(target instanceof Element)) return null;
	return target.closest<HTMLElement>('[data-sidebar-virtual-row]');
}

export function mountedVirtualItemAtPoint(clientX: number, clientY: number): HTMLElement | null {
	const target = document.elementFromPoint(clientX, clientY);
	if (!(target instanceof Element)) return null;
	return target.closest<HTMLElement>('[data-sidebar-virtual-item]');
}

export function mountedWorkflowRowAtPoint(clientX: number, clientY: number): HTMLElement | null {
	const target = document.elementFromPoint(clientX, clientY);
	if (!(target instanceof Element)) return null;
	return target.closest<HTMLElement>('[data-sidebar-workflow-key]');
}

export function closestEdgeForRow(rowEl: HTMLElement, clientY: number): Edge {
	const rect = rowEl.getBoundingClientRect();
	return clientY < rect.top + rect.height / 2 ? 'top' : 'bottom';
}

export interface SidebarScrollTarget {
	index: number;
	chatId?: string;
	workflowKey?: string;
	projectCollapseKey?: string;
	executorCollapseKey?: string;
	sectionKey?: string;
}

export function sidebarScrollTargetForChat(
	rows: readonly SidebarVirtualRow[],
	chatId: string,
	branchFallback: 'collapsed' | 'nearest' = 'collapsed',
): SidebarScrollTarget | null {
	const chatIndex = rows.findIndex((row) => row.type === 'chat' && row.chat.id === chatId);
	if (chatIndex >= 0) return { index: chatIndex, chatId };
	const branchIndex = rows.findLastIndex(
		(row) =>
			row.type === 'chat' &&
			row.branch &&
			(branchFallback === 'nearest' || row.branch.isCollapsed) &&
			row.branch.containsChat(chatId),
	);
	const branchRow = rows[branchIndex];
	if (branchRow?.type === 'chat') return { index: branchIndex, chatId: branchRow.chat.id };

	const workflowIndex = rows.findLastIndex(
		(row) =>
			(row.type === 'workflow-run' || row.type === 'workflow-group') &&
			row.isCollapsed &&
			row.containsChat(chatId),
	);
	const workflowRow = rows[workflowIndex];
	if (workflowRow?.type === 'workflow-run' || workflowRow?.type === 'workflow-group') {
		return { index: workflowIndex, workflowKey: workflowRow.key };
	}

	const projectHeaderIndex = rows.findIndex(
		(row) => row.type === 'project-header' && row.isCollapsed && row.containsChat(chatId),
	);
	const projectHeader = projectHeaderIndex >= 0 ? rows[projectHeaderIndex] : null;
	if (projectHeader?.type === 'project-header') {
		return { index: projectHeaderIndex, projectCollapseKey: projectHeader.collapseKey };
	}

	const executorHeaderIndex = rows.findIndex(
		(row) => row.type === 'executor-header' && row.isCollapsed && row.containsChat(chatId),
	);
	const executorHeader = executorHeaderIndex >= 0 ? rows[executorHeaderIndex] : null;
	if (executorHeader?.type === 'executor-header') {
		return { index: executorHeaderIndex, executorCollapseKey: executorHeader.collapseKey };
	}

	const sectionHeaderIndex = rows.findIndex(
		(row) => row.type === 'section-header' && row.isCollapsed && row.containsChat(chatId),
	);
	const sectionHeader = sectionHeaderIndex >= 0 ? rows[sectionHeaderIndex] : null;
	if (sectionHeader?.type === 'section-header') {
		return {
			index: sectionHeaderIndex,
			sectionKey: sectionHeader.key,
		};
	}
	return null;
}

export function mountedElementForScrollTarget(
	viewport: HTMLElement | null,
	target: SidebarScrollTarget,
): HTMLElement | null {
	if (!viewport) return null;
	if (target.chatId) {
		return findMountedElement(
			viewport,
			'[data-sidebar-virtual-row]:not([data-sidebar-workflow-key])',
			'sidebarVirtualRow',
			target.chatId,
		);
	}
	if (target.workflowKey) {
		return findMountedElement(
			viewport,
			'[data-sidebar-workflow-key]',
			'sidebarWorkflowKey',
			target.workflowKey,
		);
	}
	if (target.projectCollapseKey) {
		return findMountedElement(
			viewport,
			'[data-sidebar-project-collapse-key]',
			'sidebarProjectCollapseKey',
			target.projectCollapseKey,
		);
	}
	if (target.executorCollapseKey) {
		return findMountedElement(
			viewport,
			'[data-sidebar-executor-collapse-key]',
			'sidebarExecutorCollapseKey',
			target.executorCollapseKey,
		);
	}
	if (target.sectionKey) {
		return findMountedElement(
			viewport,
			'[data-sidebar-section-key]',
			'sidebarSectionKey',
			target.sectionKey,
		);
	}
	return null;
}

function findMountedElement(
	viewport: HTMLElement,
	selector: string,
	datasetKey:
		| 'sidebarVirtualRow'
		| 'sidebarWorkflowKey'
		| 'sidebarProjectCollapseKey'
		| 'sidebarExecutorCollapseKey'
		| 'sidebarSectionKey',
	value: string,
): HTMLElement | null {
	return (
		Array.from(viewport.querySelectorAll<HTMLElement>(selector)).find(
			(element) => element.dataset[datasetKey] === value,
		) ?? null
	);
}
