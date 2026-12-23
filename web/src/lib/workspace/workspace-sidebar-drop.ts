import type {
	WorkspaceLayoutSnapshot,
	WorkspaceWindowEdge,
	WorkspaceWindowId,
} from './surface-types.js';
import type { WorkspaceDragPayload } from './window-dnd.svelte.js';
import type { WorkspaceWindowDropZone } from './window-drop-geometry.js';
import {
	findConversationPlacement,
	resolveConversationSwap,
	type ConversationContent,
} from './workspace-conversation-slot.js';

export type SidebarDragPayload = Extract<WorkspaceDragPayload, { source: 'chat-list' }>;

export function isSidebarDragPayload(
	payload: WorkspaceDragPayload | null,
): payload is SidebarDragPayload {
	return payload?.kind === 'chat' || payload?.kind === 'workflow-run';
}

export function sidebarDropTarget(payload: SidebarDragPayload): ConversationContent {
	return payload.kind === 'chat'
		? { kind: 'chat', chatId: payload.chatId }
		: { kind: 'run', runId: payload.runId };
}

export type OpenConversationDrop =
	{ readonly kind: 'swap'; readonly displaced: ConversationContent } | { readonly kind: 'focus' };

export function resolveOpenConversationDrop({
	snapshot,
	target,
	windowId,
	zone,
	swapEnabled,
}: SidebarDropRequest): OpenConversationDrop | null {
	const placement = findConversationPlacement(snapshot, target);
	if (!placement) return null;
	if (zone === 'center' && swapEnabled) {
		const swap = resolveConversationSwap(snapshot, placement, windowId);
		if (swap) return { kind: 'swap', displaced: swap.displaced.content };
	}
	return { kind: 'focus' };
}

interface SidebarConversationPlacement {
	showInWindow(targetId: string, windowId: WorkspaceWindowId): Promise<unknown>;
	swapIntoWindow(
		targetId: string,
		windowId: WorkspaceWindowId,
		expectedDisplaced: ConversationContent,
	): Promise<unknown>;
	openInNewWindow(
		targetId: string,
		targetWindowId: WorkspaceWindowId,
		edge: WorkspaceWindowEdge,
	): Promise<unknown>;
}

export interface SidebarDropRequest {
	readonly snapshot: WorkspaceLayoutSnapshot;
	readonly target: ConversationContent;
	readonly windowId: WorkspaceWindowId;
	readonly zone: WorkspaceWindowDropZone;
	readonly swapEnabled: boolean;
}

export function dispatchSidebarDrop(
	request: SidebarDropRequest,
	chats: SidebarConversationPlacement,
	runs: SidebarConversationPlacement,
): Promise<unknown> {
	const { target, windowId, zone } = request;
	const [placement, targetId] =
		target.kind === 'chat' ? [chats, target.chatId] : [runs, target.runId];
	if (zone !== 'center') return placement.openInNewWindow(targetId, windowId, zone);
	const outcome = request.swapEnabled ? resolveOpenConversationDrop(request) : null;
	return outcome?.kind === 'swap'
		? placement.swapIntoWindow(targetId, windowId, outcome.displaced)
		: placement.showInWindow(targetId, windowId);
}
