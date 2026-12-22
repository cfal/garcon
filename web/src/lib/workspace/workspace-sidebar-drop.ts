import type {
	WorkspaceLayoutSnapshot,
	WorkspaceWindowEdge,
	WorkspaceWindowId,
} from './surface-types.js';
import type { WorkspaceDragPayload } from './window-dnd.svelte.js';
import type { WorkspaceWindowDropZone } from './window-drop-geometry.js';
import {
	findConversationPlacement,
	findWindowConversation,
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

export type SidebarConversationDrop =
	| { readonly kind: 'split' }
	| { readonly kind: 'swap'; readonly displaced: ConversationContent }
	| { readonly kind: 'focus' }
	| { readonly kind: 'add' }
	| { readonly kind: 'replace'; readonly conversation: 'chat' | 'run' };

export function resolveSidebarConversationDrop(
	snapshot: WorkspaceLayoutSnapshot,
	target: ConversationContent,
	windowId: WorkspaceWindowId,
	zone: WorkspaceWindowDropZone,
	swapEnabled: boolean,
): SidebarConversationDrop {
	const placement = findConversationPlacement(snapshot, target);
	if (placement) {
		const swap =
			zone === 'center' && swapEnabled
				? resolveConversationSwap(snapshot, placement, windowId)
				: null;
		return swap ? { kind: 'swap', displaced: swap.displaced.content } : { kind: 'focus' };
	}
	if (zone !== 'center') return { kind: 'split' };
	const conversation = findWindowConversation(snapshot, windowId);
	if (!conversation) return { kind: 'add' };
	return {
		kind: 'replace',
		conversation: conversation.type === 'workflow-run' ? 'run' : 'chat',
	};
}

export interface SidebarConversationPlacement {
	showInWindow(targetId: string, windowId: WorkspaceWindowId): Promise<unknown>;
	swapIntoWindow(
		targetId: string,
		windowId: WorkspaceWindowId,
		expectedDisplaced: ConversationContent,
	): Promise<unknown>;
	openInNewWindow(
		targetId: string,
		targetWindowId: WorkspaceWindowId | undefined,
		edge: WorkspaceWindowEdge,
	): Promise<unknown>;
}

export interface SidebarConversationDropRequest {
	readonly snapshot: WorkspaceLayoutSnapshot;
	readonly target: ConversationContent;
	readonly windowId: WorkspaceWindowId;
	readonly zone: WorkspaceWindowDropZone;
	readonly swapEnabled: boolean;
}

export class WorkspaceSidebarDrop {
	constructor(
		private readonly chats: SidebarConversationPlacement,
		private readonly runs: SidebarConversationPlacement,
	) {}

	drop(request: SidebarConversationDropRequest): Promise<unknown> {
		const { snapshot, target, windowId, zone, swapEnabled } = request;
		const outcome = resolveSidebarConversationDrop(snapshot, target, windowId, zone, swapEnabled);
		const [placement, targetId] =
			target.kind === 'chat' ? [this.chats, target.chatId] : [this.runs, target.runId];
		if (zone !== 'center') return placement.openInNewWindow(targetId, windowId, zone);
		return outcome.kind === 'swap'
			? placement.swapIntoWindow(targetId, windowId, outcome.displaced)
			: placement.showInWindow(targetId, windowId);
	}
}
