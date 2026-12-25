import { createStores } from './router-stores';
import { describe, it, expect, vi } from 'vitest';
import {
	handleAgentComplete,
	handleAgentError,
} from '../handlers/lifecycle';
import { AgentRunFinishedMessage, AgentRunFailedMessage } from '$shared/ws-events';

function createCtx(id = 'chat-1') {
	const ctx = createStores();
	ctx.sessions = { ...ctx.sessions, selectedChat: { ...ctx.sessions.byId['chat-a'], id } };
	vi.spyOn(ctx.conversationUi, 'clearTurnPermissionRequestsForChat');
	vi.spyOn(ctx.conversationUi, 'clearPendingPermissionsForChat');
	return ctx;
}

describe('handleAgentComplete', () => {
	it('clears selected-turn metadata', () => {
		const ctx = createCtx();
		handleAgentComplete(new AgentRunFinishedMessage('chat-1', 0), ctx);
		expect(ctx.lifecycles.clearTurnStatus).toHaveBeenCalledWith('chat-1');
	});

	it('records the terminal turn even when status cleanup throws', () => {
		const ctx = createCtx();
		const error = new Error('cleanup failed');
		ctx.lifecycles.clearTurnStatus = () => { throw error; };
		expect(() => handleAgentComplete(new AgentRunFinishedMessage('chat-1', 0, 'turn'), ctx)).toThrow(error);
		expect(ctx.lifecycles.recordTurnEnded).toHaveBeenCalledWith('chat-1', 'turn');
	});

	it('preserves successor-turn metadata and permission requests', () => {
		const ctx = createCtx();
		ctx.sessions.isChatProcessing = () => true;

		handleAgentComplete(new AgentRunFinishedMessage('chat-1', 0), ctx);

		expect(ctx.lifecycles.clearTurnStatus).not.toHaveBeenCalled();
		expect(ctx.conversationUi.clearTurnPermissionRequestsForChat).not.toHaveBeenCalled();
	});

	it('preserves plan-exit permission requests', () => {
		const ctx = createCtx('chat-1');
		const { clearTurnPermissionRequestsForChat } = ctx.conversationUi;
		handleAgentComplete(new AgentRunFinishedMessage('chat-1', 0), ctx);

		expect(clearTurnPermissionRequestsForChat).toHaveBeenCalledWith('chat-1');
	});

	it('clears only the selected chat permissions when the lifecycle points elsewhere', () => {
		const ctx = createCtx('chat-completed');
		ctx.lifecycle = { currentChatId: 'chat-current' };
		const { clearTurnPermissionRequestsForChat } = ctx.conversationUi;
		handleAgentComplete(new AgentRunFinishedMessage('chat-completed', 0), ctx);

		expect(clearTurnPermissionRequestsForChat).toHaveBeenCalledWith('chat-completed');
		expect(clearTurnPermissionRequestsForChat).not.toHaveBeenCalledWith('chat-current');
	});
});

describe('handleAgentError', () => {
	it('records a failed run even if its error notice throws', () => {
		const ctx = createCtx();
		const error = new Error('notice failed');
		ctx.panels.appendServerNotice = () => { throw error; };
		expect(() => handleAgentError(new AgentRunFailedMessage('chat-1', 'failed', 'turn'), ctx)).toThrow(error);
		expect(ctx.lifecycles.recordTurnEnded).toHaveBeenCalledWith('chat-1', 'turn');
	});

	it('clears selected-turn metadata and appends the error to its own chat', () => {
		const ctx = createCtx();
		handleAgentError(new AgentRunFailedMessage('chat-1', 'Something broke'), ctx);

		expect(ctx.lifecycles.clearTurnStatus).toHaveBeenCalledWith('chat-1');
		expect(ctx.panels.appendServerNotice).toHaveBeenCalledWith('chat-1', 'error', 'Something broke');
		expect(ctx.conversationUi.clearPendingPermissionsForChat).toHaveBeenCalledWith('chat-1');
	});

	it('preserves successor-turn metadata and permission requests', () => {
		const ctx = createCtx();
		ctx.sessions.isChatProcessing = () => true;

		handleAgentError(new AgentRunFailedMessage('chat-1', 'Previous turn failed'), ctx);
		expect(ctx.panels.appendServerNotice).toHaveBeenCalledWith('chat-1', 'error', 'Previous turn failed');

		expect(ctx.lifecycles.clearTurnStatus).not.toHaveBeenCalled();
		expect(ctx.conversationUi.clearPendingPermissionsForChat).not.toHaveBeenCalled();
	});

	it('clears only the failed chat permissions when another chat is current', () => {
		const ctx = createCtx('chat-current');
		const { clearPendingPermissionsForChat } = ctx.conversationUi;
		handleAgentError(new AgentRunFailedMessage('chat-failed', 'Something broke'), ctx);

		expect(clearPendingPermissionsForChat).toHaveBeenCalledWith('chat-failed');
		expect(clearPendingPermissionsForChat).not.toHaveBeenCalledWith('chat-current');
	});
});
