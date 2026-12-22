import {
	chatViewSurfaceId,
	isConversationSurface,
	isWorkflowRunSurface,
	workspaceConversationCount,
	type SurfaceDescriptor,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from './surface-types.js';
import { windowIdOfSurface, windowNodeById } from './window-tree.js';
import { surfaceCloseMutation } from './workspace-surface-lifecycle.js';

export function finalRunSlotWindow(
	snapshot: WorkspaceLayoutSnapshot,
	surfaceId: string,
): WorkspaceWindowId | null {
	const surface = snapshot.surfaces[surfaceId];
	if (!isWorkflowRunSurface(surface) || workspaceConversationCount(snapshot) > 1) return null;
	return windowIdOfSurface(snapshot.desktopRoot, surfaceId);
}

export interface ConversationClosePlan {
	readonly mutations: readonly WorkspaceLayoutMutation[];
	readonly emptyChatSurfaceId: string | null;
}

export function planConversationClose(
	snapshot: WorkspaceLayoutSnapshot,
	surface: SurfaceDescriptor,
): ConversationClosePlan | null {
	const slotWindowId = finalRunSlotWindow(snapshot, surface.id);
	if (slotWindowId === null) {
		return isConversationSurface(surface) && workspaceConversationCount(snapshot) <= 1
			? null
			: { mutations: [surfaceCloseMutation(surface)], emptyChatSurfaceId: null };
	}
	const workspaceWindow = windowNodeById(snapshot.desktopRoot, slotWindowId);
	return {
		emptyChatSurfaceId: chatViewSurfaceId(slotWindowId),
		mutations: [
			{ type: 'set-window-chat', windowId: slotWindowId, chatId: null },
			...(workspaceWindow && workspaceWindow.tabs.activeId !== surface.id
				? [
						{
							type: 'activate-window-tab' as const,
							windowId: slotWindowId,
							surfaceId: workspaceWindow.tabs.activeId,
						},
					]
				: []),
		],
	};
}
