import * as m from '$lib/paraglide/messages.js';
import type { GarconScriptUpdateMessage, ScriptResultContent } from '$shared/chat-types';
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

export interface ScriptCommandMember {
	readonly toolId: string;
	readonly requestViewId: string | null;
	readonly requestOrdinal: number | undefined;
	readonly result: ScriptResultContent | null;
	readonly updates: readonly GarconScriptUpdateMessage[];
}

export interface ScriptGroupStatus {
	waiting: boolean;
	running: boolean;
	error: boolean;
	unknown: boolean;
	pendingRefresh: boolean;
	unavailable: boolean;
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

function matchingActivity(
	state: ScriptActivityState,
	member: Pick<ScriptCommandMember, 'toolId' | 'requestViewId' | 'requestOrdinal'>,
): ScriptActivity | null {
	if (state.status !== 'fresh' || member.requestViewId === null || member.requestOrdinal === undefined) {
		return null;
	}
	return state.activities.find((activity) =>
		activity.toolId === member.toolId &&
		activity.requestViewId === member.requestViewId &&
		activity.requestOrdinal === member.requestOrdinal,
	) ?? null;
}

export function scriptCommandStatus(
	state: ScriptActivityState,
	member: Pick<ScriptCommandMember, 'toolId' | 'requestViewId' | 'requestOrdinal'>,
	result: ScriptResultContent | null,
): ScriptCommandStatus {
	if (result) return { kind: 'terminal', result };
	const activity = matchingActivity(state, member);
	if (activity) return { kind: 'active', phase: activity.phase };
	if (state.status === 'pending-refresh') return { kind: 'pending-refresh' };
	return { kind: 'unavailable' };
}

export function scriptGroupStatus(
	state: ScriptActivityState,
	members: readonly ScriptCommandMember[],
): ScriptGroupStatus {
	const status: ScriptGroupStatus = {
		waiting: false,
		running: false,
		error: false,
		unknown: false,
		pendingRefresh: false,
		unavailable: false,
	};
	for (const member of members) {
		const command = scriptCommandStatus(state, member, member.result);
		if (command.kind === 'active') {
			if (command.phase === 'waiting') status.waiting = true;
			else status.running = true;
		} else if (command.kind === 'pending-refresh') {
			status.pendingRefresh = true;
		} else if (command.kind === 'unavailable') {
			status.unavailable = true;
		} else {
			if (command.result.status === 'error') status.error = true;
			if (command.result.status === 'unknown') status.unknown = true;
		}
		for (const update of member.updates) {
			if (update.status === 'error') status.error = true;
			if (update.status === 'unknown') status.unknown = true;
		}
	}
	return status;
}

export function scriptActivityPhaseLabel(phase: ScriptActivityPhase): string {
	if (phase === 'queued') return m.script_tool_queued();
	if (phase === 'running') return m.script_tool_running();
	return m.script_tool_waiting();
}

export function scriptResultStatusLabel(content: ScriptResultContent): string {
	if (content.status === 'error') return m.script_tool_failed();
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
