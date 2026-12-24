import {
	chatViewSurfaceId,
	type ChatViewSurfaceId,
	type WorkspaceLayoutSnapshot,
} from '$lib/workspace/surface-types.js';
import { collectWindowNodes } from '$lib/workspace/window-tree.js';

export function retainedChatSurfaceIds(
	snapshot: Pick<WorkspaceLayoutSnapshot, 'desktopRoot'>,
): Set<ChatViewSurfaceId> {
	return new Set(
		collectWindowNodes(snapshot.desktopRoot).map((workspaceWindow) =>
			chatViewSurfaceId(workspaceWindow.id),
		),
	);
}
