import type { SidebarVirtualRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import {
	workflowRunSurface,
	type ChatViewSurfaceId,
	type SurfaceDescriptor,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from '$lib/workspace/surface-types.js';
import { windowIdOfSurface, windowNodeById } from '$lib/workspace/window-tree.js';
import { isDesktopWindowPresented } from '$lib/workspace/visible-presentations.js';
import { sidebarScrollTargetForChat } from '../sidebar/sidebar-chat-list-dom';

export function resolveAdjacentChatId(input: {
	selectedChatId: string | null;
	displayedChatIds: readonly string[] | null;
	displayedRows?: readonly SidebarVirtualRow[];
	fallbackOrder: readonly string[];
	offset: -1 | 1;
}): string | null {
	const { selectedChatId, displayedChatIds, fallbackOrder, offset } = input;
	if (!selectedChatId) return null;
	if (input.displayedRows) {
		const rows = input.displayedRows;
		const target = sidebarScrollTargetForChat(rows, selectedChatId);
		if (!target) return null;
		for (let index = target.index + offset; index >= 0 && index < rows.length; index += offset) {
			const row = rows[index];
			if (row.type === 'chat') return row.chat.id;
		}
		return null;
	}
	const order = displayedChatIds ?? fallbackOrder;
	const index = order.indexOf(selectedChatId);
	if (index < 0) return null;
	return order[index + offset] ?? null;
}

export type FocusedConversationTarget =
	| { readonly kind: 'chat'; readonly chatId: string }
	| { readonly kind: 'run'; readonly runId: string };

export function conversationRouteKey(kind: 'chat' | 'run', id: string): string {
	return `${kind}:${id}`;
}

function conversationTargetKey(target: FocusedConversationTarget | null): string | null {
	if (!target) return null;
	return target.kind === 'chat'
		? conversationRouteKey('chat', target.chatId)
		: conversationRouteKey('run', target.runId);
}

function activeSurface(input: {
	snapshot: WorkspaceLayoutSnapshot;
	currentWindowId: WorkspaceWindowId;
	isMobile: boolean;
}): SurfaceDescriptor | undefined {
	const activeSurfaceId = input.isMobile
		? input.snapshot.mobileActiveSurfaceId
		: windowNodeById(input.snapshot.desktopRoot, input.currentWindowId)?.tabs.activeId;
	return activeSurfaceId ? input.snapshot.surfaces[activeSurfaceId] : undefined;
}

export function focusedConversationTarget(input: {
	snapshot: WorkspaceLayoutSnapshot;
	currentWindowId: WorkspaceWindowId;
	isMobile: boolean;
	hasChat(chatId: string): boolean;
}): FocusedConversationTarget | null {
	const surface = activeSurface(input);
	if (surface?.type === 'chat') {
		return surface.chatId && input.hasChat(surface.chatId)
			? { kind: 'chat', chatId: surface.chatId }
			: null;
	}
	return surface?.type === 'workflow-run' ? { kind: 'run', runId: surface.runId } : null;
}

export function uncommittedChatAnchorWindowId(input: {
	snapshot: WorkspaceLayoutSnapshot;
	currentWindowId: WorkspaceWindowId;
	isMobile: boolean;
	composerAnchorSurfaceId: ChatViewSurfaceId | null;
}): WorkspaceWindowId | null {
	if (input.isMobile) return null;
	const surface = activeSurface(input);
	const anchorId = input.composerAnchorSurfaceId;
	if (surface?.type !== 'chat' || !anchorId || surface.id === anchorId) return null;
	if (input.snapshot.surfaces[anchorId]?.type !== 'chat') return null;
	const windowId = windowIdOfSurface(input.snapshot.desktopRoot, anchorId);
	if (!windowId || !isDesktopWindowPresented(input.snapshot, windowId)) return null;
	if (windowNodeById(input.snapshot.desktopRoot, windowId)?.tabs.activeId !== anchorId) {
		return null;
	}
	return windowId;
}

export function trackPresentedRunRoute(input: {
	presentedRunId: string | null;
	routeRunId: string | null;
	target: FocusedConversationTarget | null;
}): string | null {
	const { presentedRunId, routeRunId, target } = input;
	if (routeRunId === null) return null;
	if (routeRunId === presentedRunId) return presentedRunId;
	return target?.kind === 'run' && target.runId === routeRunId ? routeRunId : null;
}

export type RunRouteVacation = 'restore-last-chat' | 'hold-presentation';

export function removedPresentedRunRoute(input: {
	snapshot: WorkspaceLayoutSnapshot;
	currentWindowId: WorkspaceWindowId;
	isMobile: boolean;
	presentedRunId: string | null;
	routeRunId: string | null;
	pendingRunId: string | null;
}): RunRouteVacation | null {
	const runId = input.routeRunId ?? input.pendingRunId;
	if (runId === null || runId !== input.presentedRunId) return null;
	if (input.snapshot.surfaces[workflowRunSurface(runId).id]) return null;
	const focused = activeSurface(input);
	return focused?.type === 'chat' && focused.chatId === null
		? 'restore-last-chat'
		: 'hold-presentation';
}

export interface FocusedConversationRouteSyncState {
	readonly routeKey: string | null;
	readonly targetKey: string | null;
}

export const INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC: FocusedConversationRouteSyncState = {
	routeKey: null,
	targetKey: null,
};

export function reduceFocusedConversationRoute(
	current: FocusedConversationRouteSyncState,
	input: {
		routeKey: string;
		target: FocusedConversationTarget | null;
		routeChatId: string | null | undefined;
		routeRunId: string | null;
		routeIsInternal: boolean;
		internalRouteKey: string | null;
		pendingChatTarget: string | null;
		externalRoutePending: boolean;
		runRouteReady: boolean;
	},
): { state: FocusedConversationRouteSyncState; target: FocusedConversationTarget | null } {
	const targetKey = conversationTargetKey(input.target);
	const acknowledge = (nextTargetKey: string | null): FocusedConversationRouteSyncState => ({
		routeKey: input.routeKey,
		targetKey: nextTargetKey,
	});
	if (input.routeKey !== current.routeKey && !input.routeIsInternal) {
		return { state: acknowledge(targetKey), target: null };
	}
	if (
		input.pendingChatTarget !== null &&
		input.target?.kind === 'chat' &&
		input.target.chatId === input.pendingChatTarget
	) {
		return { state: acknowledge(targetKey), target: null };
	}
	if (
		input.pendingChatTarget !== null ||
		input.externalRoutePending ||
		(input.target?.kind === 'run' && !input.runRouteReady)
	) {
		return { state: acknowledge(current.targetKey), target: null };
	}
	if (input.target === null || targetKey === null) {
		return { state: acknowledge(null), target: null };
	}
	if (input.internalRouteKey === targetKey) {
		return { state: acknowledge(targetKey), target: null };
	}
	if (targetKey === current.targetKey && input.internalRouteKey === null) {
		return { state: acknowledge(targetKey), target: null };
	}
	if (routeMatchesConversationTarget(input, input.target) && input.internalRouteKey === null) {
		return { state: acknowledge(targetKey), target: null };
	}
	return { state: acknowledge(targetKey), target: input.target };
}

function routeMatchesConversationTarget(
	route: { routeChatId: string | null | undefined; routeRunId: string | null },
	target: FocusedConversationTarget,
): boolean {
	if (target.kind === 'run') return route.routeRunId === target.runId;
	return route.routeRunId === null && route.routeChatId === target.chatId;
}
