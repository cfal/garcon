import type { WorkflowSidebarAttention } from '$shared/workflow-types';

export type SidebarWorkflowAttentionBadgeKey =
	| 'approvals'
	| 'awaitingDecision'
	| 'failed'
	| 'unknown'
	| 'budgetLimited'
	| 'running'
	| 'processing'
	| 'unread';

export interface SidebarWorkflowAttentionBadge {
	readonly key: SidebarWorkflowAttentionBadgeKey;
	readonly count: number;
}

export function sidebarWorkflowChildAttentionBadges(child: {
	readonly processing: number;
	readonly unread: number;
}): SidebarWorkflowAttentionBadge[] {
	const badges: SidebarWorkflowAttentionBadge[] = [];
	if (child.processing > 0) badges.push({ key: 'processing', count: child.processing });
	if (child.unread > 0) badges.push({ key: 'unread', count: child.unread });
	return badges;
}

export function sidebarWorkflowAttentionBadges(
	attention: WorkflowSidebarAttention,
	child: { readonly processing: number; readonly unread: number; readonly approvals?: number },
): SidebarWorkflowAttentionBadge[] {
	const badges: SidebarWorkflowAttentionBadge[] = [];
	if (child.approvals) badges.push({ key: 'approvals', count: child.approvals });
	if (attention.awaitingDecision > 0) {
		badges.push({ key: 'awaitingDecision', count: attention.awaitingDecision });
	}
	if (attention.failed > 0) badges.push({ key: 'failed', count: attention.failed });
	if (attention.unknown > 0) badges.push({ key: 'unknown', count: attention.unknown });
	if (attention.budgetLimited > 0) {
		badges.push({ key: 'budgetLimited', count: attention.budgetLimited });
	}
	if (attention.running > 0) badges.push({ key: 'running', count: attention.running });
	badges.push(...sidebarWorkflowChildAttentionBadges(child));
	return badges;
}
