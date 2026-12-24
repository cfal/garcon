import { liveWorkflowChatId } from './workflow-live-chat-id.js';
import type { WorkflowTraceNode } from './workflow-trace-model.js';

export function workflowApprovalChats(nodes: readonly WorkflowTraceNode[]) {
	const settled = new Set<string>();
	for (const {
		operation: { turn },
	} of nodes) {
		if (turn && turn.status !== 'running') settled.add(`${turn.chatId}:${turn.turnId}`);
	}

	const chats = new Map<string, WorkflowTraceNode>();
	for (const node of nodes) {
		const { receipt, attempts, turn } = node.operation;
		const attempt = attempts.at(-1);
		if (receipt) {
			if (receipt.kind !== 'chat' || settled.has(`${receipt.chatId}:${receipt.turnId}`)) continue;
			if (node.kind === 'get_turn') {
				if (node.status !== 'pending' && node.status !== 'running') continue;
			} else if (node.status !== 'completed' && node.status !== 'running') continue;
		} else if (attempt?.status !== 'running' || (turn && turn.status !== 'running')) continue;
		const chatId = liveWorkflowChatId(receipt?.chatId ?? attempt?.chatId);
		if (chatId && !chats.has(chatId)) chats.set(chatId, node);
	}
	return chats;
}
