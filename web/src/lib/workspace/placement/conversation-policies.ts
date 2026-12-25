import {
	chatViewSurfaceId,
	workflowRunSurface,
	type ConversationSurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowEdge,
	type WorkspaceWindowId,
} from '../surface-types.js';
import {
	isTargetConversationReserved,
	type ConversationContent,
} from '../workspace-conversation-slot.js';
import { windowNodeById } from '../window-tree.js';
import type { ConversationPlacementContext, newWindowIds } from './placement-context.js';
import { planInNewWindow, planInWindow, planOnMobile } from './placement-plans.js';

export type ConversationSurfaceId = ConversationSurfaceDescriptor['id'];

export interface ConversationPolicy {
	readonly content: ConversationContent;
	surfaceId(windowId: WorkspaceWindowId): ConversationSurfaceId;
	place(snapshot: WorkspaceLayoutSnapshot, windowId: WorkspaceWindowId): WorkspaceLayoutMutation[];
	anchor(
		snapshot: WorkspaceLayoutSnapshot,
		preferred?: WorkspaceWindowId,
	): WorkspaceWindowId | undefined;
	split(
		anchor: WorkspaceWindowId,
		edge: WorkspaceWindowEdge,
		ids: ReturnType<typeof newWindowIds>,
	): WorkspaceLayoutMutation[];
	present(id: ConversationSurfaceId): void;
	transient?(snapshot: WorkspaceLayoutSnapshot): WorkspaceLayoutMutation[];
	reservedBeforeReuse?(relatedWindow?: WorkspaceWindowId): boolean;
	refusedRelatedId?: ConversationSurfaceId;
}

export function chatPolicy(
	context: ConversationPlacementContext,
	chatId: string,
): ConversationPolicy {
	return {
		content: { kind: 'chat', chatId },
		surfaceId: chatViewSurfaceId,
		place: (_, windowId) =>
			context.isSurfaceReserved(chatViewSurfaceId(windowId))
				? []
				: [{ type: 'set-window-chat', windowId, chatId }],
		anchor: (snapshot, preferred) =>
			context.resolveWindow(snapshot, preferred ?? context.lastFocusedWindowId()),
		split: (targetWindowId, edge, ids) => [
			{ type: 'open-chat-in-new-window', chatId, targetWindowId, edge, ...ids },
		],
		present: context.present,
	};
}

export function runPolicy(context: ConversationPlacementContext, runId: string) {
	const surface = workflowRunSurface(runId);
	return {
		content: { kind: 'run', runId },
		surfaceId: () => surface.id,
		place(snapshot, windowId) {
			if (isTargetConversationReserved(snapshot, surface, windowId, context.isSurfaceReserved))
				return [];
			return snapshot.surfaces[surface.id]
				? [{ type: 'move-tab', surfaceId: surface.id, destinationWindowId: windowId }]
				: planInWindow(surface, windowId);
		},
		anchor: (snapshot, preferred) =>
			preferred
				? windowNodeById(snapshot.desktopRoot, preferred)?.id
				: context.resolveWindow(snapshot, undefined),
		split: (anchor, edge, ids) => planInNewWindow(surface, anchor, edge, ids),
		present(id) {
			if (context.layout.surface(id)) context.present(id);
		},
		transient: (snapshot) =>
			planOnMobile(snapshot, surface, context.returnStackForTransient(surface)),
		reservedBeforeReuse: (relatedWindow) =>
			context.isSurfaceReserved(surface.id) ||
			(relatedWindow !== undefined && context.isWindowReserved(relatedWindow)),
		refusedRelatedId: surface.id,
	} satisfies ConversationPolicy;
}

export function conversationPolicy(
	context: ConversationPlacementContext,
	target: ConversationContent,
): ConversationPolicy {
	return target.kind === 'chat'
		? chatPolicy(context, target.chatId)
		: runPolicy(context, target.runId);
}
