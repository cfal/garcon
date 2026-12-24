import { describe, expect, it, vi } from 'vitest';
import { SidebarWorkspaceChatDragBridge } from '../sidebar-workspace-chat-drag-bridge.js';
import type { WorkspaceDragPayload } from '$lib/workspace/window-dnd.svelte.js';

function createBridge(initial: WorkspaceDragPayload | null = null) {
	let payload: WorkspaceDragPayload | null = initial;
	const beginChatDrag = vi.fn((chatId: string) => {
		payload = { kind: 'chat', chatId, source: 'chat-list' };
	});
	const beginWorkflowRunDrag = vi.fn((runId: string) => {
		payload = { kind: 'workflow-run', runId, source: 'chat-list' };
	});
	const endDrag = vi.fn(() => {
		payload = null;
	});
	const port = {
		get payload() {
			return payload;
		},
		beginChatDrag,
		beginWorkflowRunDrag,
		endDrag,
	};
	return {
		bridge: new SidebarWorkspaceChatDragBridge(port),
		beginChatDrag,
		beginWorkflowRunDrag,
		endDrag,
	};
}

describe('SidebarWorkspaceChatDragBridge', () => {
	it('starts and ends the matching sidebar chat drag', () => {
		const { bridge, beginChatDrag, endDrag } = createBridge();

		bridge.begin('chat-1');
		bridge.endIfOwned('chat-1');

		expect(beginChatDrag).toHaveBeenCalledWith('chat-1');
		expect(endDrag).toHaveBeenCalledOnce();
	});

	it('starts and ends only the matching sidebar workflow run drag', () => {
		const { bridge, beginWorkflowRunDrag, endDrag } = createBridge();

		bridge.beginRun('run-1');
		expect(beginWorkflowRunDrag).toHaveBeenCalledWith('run-1');

		bridge.endIfOwned('chat-1');
		bridge.endIfOwned('run-2');
		bridge.endIfOwned(null);
		expect(endDrag).not.toHaveBeenCalled();

		bridge.endIfOwned('run-1');
		expect(endDrag).toHaveBeenCalledOnce();
	});

	it('leaves another drag owner untouched', () => {
		const { bridge, endDrag } = createBridge();

		bridge.begin('chat-1');
		bridge.endIfOwned('chat-2');
		bridge.endIfOwned(null);

		expect(endDrag).not.toHaveBeenCalled();
	});

	it('leaves a non-sidebar workspace drag untouched', () => {
		const { bridge, endDrag } = createBridge({
			kind: 'surface-tab',
			surfaceId: 'surface-1',
			sourceWindowId: 'window-1',
			sourceIndex: 0,
		});

		bridge.endIfOwned('surface-1');

		expect(endDrag).not.toHaveBeenCalled();
	});
});
