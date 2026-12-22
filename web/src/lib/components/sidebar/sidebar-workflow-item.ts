import type { WorkflowSidebarAttention } from '$shared/workflow-types';

export type SidebarWorkflowInlineBadgeKey =
	'failed' | 'unknown' | 'budgetLimited' | 'processing' | 'unread';

export interface SidebarWorkflowInlineBadge {
	readonly key: SidebarWorkflowInlineBadgeKey;
	readonly count: number;
}

export function sidebarWorkflowInlineBadges(
	attention: WorkflowSidebarAttention,
	child: { readonly processing: number; readonly unread: number },
): SidebarWorkflowInlineBadge[] {
	const badges: SidebarWorkflowInlineBadge[] = [];
	if (attention.failed > 0) badges.push({ key: 'failed', count: attention.failed });
	if (attention.unknown > 0) badges.push({ key: 'unknown', count: attention.unknown });
	if (attention.budgetLimited > 0) {
		badges.push({ key: 'budgetLimited', count: attention.budgetLimited });
	}
	if (child.processing > 0) badges.push({ key: 'processing', count: child.processing });
	if (child.unread > 0) badges.push({ key: 'unread', count: child.unread });
	return badges;
}
