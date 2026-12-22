import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';

type WorkspaceChatDragPort = Pick<
	WorkspaceWindowDndController,
	'payload' | 'beginChatDrag' | 'beginWorkflowRunDrag' | 'endDrag'
>;

export class SidebarWorkspaceChatDragBridge {
	constructor(private readonly dnd: WorkspaceChatDragPort) {}

	begin(chatId: string): void {
		this.dnd.beginChatDrag(chatId);
	}

	beginRun(runId: string): void {
		this.dnd.beginWorkflowRunDrag(runId);
	}

	endIfOwned(id: string | null): void {
		const payload = this.dnd.payload;
		if (!id || !payload) return;
		if (
			(payload.kind === 'chat' && payload.chatId === id) ||
			(payload.kind === 'workflow-run' && payload.runId === id)
		) {
			this.dnd.endDrag();
		}
	}
}
