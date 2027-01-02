import * as m from '$lib/paraglide/messages.js';
import type { ScriptResultContent } from '$shared/chat-types';
import type { ScriptActivity, ScriptActivityPhase } from '$shared/script-permissions';

export type ScriptActivityState =
	| { readonly status: 'fresh'; readonly activities: readonly ScriptActivity[] }
	| { readonly status: 'pending-refresh' }
	| { readonly status: 'unavailable' };

export const SCRIPT_ACTIVITY_UNAVAILABLE: ScriptActivityState = { status: 'unavailable' };

export type ScriptCommandStatus =
	| { readonly kind: 'terminal'; readonly result: ScriptResultContent }
	| { readonly kind: 'active'; readonly phase: ScriptActivityPhase }
	| { readonly kind: 'pending-refresh' }
	| { readonly kind: 'unavailable' };

interface ScriptCommandMember {
	readonly toolId: string;
	readonly requestViewId: string | null;
	readonly requestOrdinal: number | undefined;
}

export interface ScriptPolicyViewTarget {
	readonly chatId: string;
	readonly transcriptViewId: string | null;
	readonly agentOwnershipEpoch: string;
}

export interface ScriptPolicyView {
	readonly target: ScriptPolicyViewTarget;
	readonly fresh: boolean;
	readonly refreshing: boolean;
	readonly snapshot: { readonly activities: readonly ScriptActivity[] } | null;
}

export function scriptPolicyTargetMatchesCurrent(
	policy: ScriptPolicyView | null,
	target: ScriptPolicyViewTarget | undefined,
	visible: boolean,
	currentChatId: string | null,
	currentViewId: string,
): boolean {
	if (!visible || !target || !policy) return false;
	return (
		policy.target.chatId === target.chatId &&
		policy.target.transcriptViewId === target.transcriptViewId &&
		policy.target.agentOwnershipEpoch === target.agentOwnershipEpoch &&
		currentChatId === target.chatId &&
		currentViewId === target.transcriptViewId
	);
}

export function scriptActivityStateFor(
	policy: ScriptPolicyView | null,
	target: ScriptPolicyViewTarget | undefined,
	visible: boolean,
	currentChatId: string | null,
	currentViewId: string,
): ScriptActivityState {
	if (!visible || !target) return { status: 'unavailable' };
	if (
		!policy ||
		!scriptPolicyTargetMatchesCurrent(policy, target, visible, currentChatId, currentViewId)
	) {
		return { status: 'unavailable' };
	}
	if (policy.fresh) {
		return { status: 'fresh', activities: policy.snapshot?.activities ?? [] };
	}
	return policy.refreshing ? { status: 'pending-refresh' } : { status: 'unavailable' };
}

export function scriptRequestViewIdForRow(rowId: string): string | null {
	const separator = rowId.lastIndexOf(':');
	return separator > 0 ? rowId.slice(0, separator) : null;
}

export function scriptCommandStatus(
	state: ScriptActivityState,
	member: ScriptCommandMember,
	result: ScriptResultContent | null,
): ScriptCommandStatus {
	if (result) return { kind: 'terminal', result };
	if (state.status === 'fresh') {
		const activity = state.activities.find((item) =>
			item.toolId === member.toolId &&
			item.requestViewId === member.requestViewId &&
			item.requestOrdinal === member.requestOrdinal,
		);
		if (activity) return { kind: 'active', phase: activity.phase };
	}
	if (state.status === 'pending-refresh') return { kind: 'pending-refresh' };
	return { kind: 'unavailable' };
}

function scriptActivityPhaseLabel(phase: ScriptActivityPhase): string {
	if (phase === 'queued') return m.script_tool_queued();
	if (phase === 'running') return m.script_tool_running();
	return m.script_tool_waiting();
}

export function scriptResultStatusLabel(content: ScriptResultContent): string {
	if (content.status === 'error') {
		if (content.code === 'USER_DENIED' || content.code === 'PERMISSION_DENIED' || (!content.code && content.denialCause)) {
			return m.script_tool_denied();
		}
		return m.script_tool_failed();
	}
	if (content.status === 'unknown') return m.script_tool_unknown();
	if (content.returnKind === 'historical') return m.script_tool_completed();
	if (content.returnKind === 'value') return m.script_tool_returned();
	if (content.returnKind === 'silent') return m.script_tool_silent();
	return m.script_tool_none();
}

export function scriptCommandStatusLabel(status: ScriptCommandStatus): string {
	if (status.kind === 'terminal') return scriptResultStatusLabel(status.result);
	if (status.kind === 'active') return scriptActivityPhaseLabel(status.phase);
	if (status.kind === 'pending-refresh') return m.script_tool_pending_refresh();
	return m.script_tool_status_unavailable();
}
