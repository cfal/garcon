import { createStores } from './router-stores';
import { describe, expect, it, vi } from 'vitest';
import { handlePlanModeMessages } from '../handlers/plan-mode';
import {
	BashToolUseMessage,
	AntigravityEnterPlanModeToolUseMessage,
	AntigravityExitPlanModeToolUseMessage,
	EnterPlanModeToolUseMessage,
	ExitPlanModeToolUseMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { PendingPermissionRequest } from '$lib/types/chat';

function makeContext(mode: 'plan' | 'default' = 'plan') {
	let pending: PendingPermissionRequest[] = [];
	const ctx = createStores();
	ctx.sessions.byId['chat-1'] = { ...ctx.sessions.byId['chat-a'], id: 'chat-1', permissionMode: mode };
	ctx.conversationUi.beginPlanModeForChat = vi.fn();
	ctx.conversationUi.updatePendingPermissionsForChat = (_chatId, updater) => {
		pending = typeof updater === 'function' ? updater(pending) : updater;
	};
	return { ctx, read: () => pending };
}

function batch(messages: ChatMessage[], chatId = 'chat-1') {
	return { chatId, messages };
}

describe('plan mode handler', () => {
	it('sets plan mode on the active composer', () => {
		const ctx = createStores();
		handlePlanModeMessages(batch([new EnterPlanModeToolUseMessage('', 'tool')], 'chat-a'), ctx);
		expect(ctx.agentState.permissionMode).toBe('plan');
	});

	it('ignores a plan update for a missing chat', () => {
		const ctx = createStores();
		handlePlanModeMessages(batch([new EnterPlanModeToolUseMessage('', 'tool')], 'missing'), ctx);
		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
	});

	it('does not change permissions or request a decision for reported Antigravity plans', () => {
		const { ctx, read } = makeContext('default');
		handlePlanModeMessages(batch([
			new AntigravityEnterPlanModeToolUseMessage('', 'enter', 'Inspect layout'),
			new AntigravityExitPlanModeToolUseMessage('', 'exit', '# Layout'),
		]), ctx);
		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
		expect(read()).toEqual([]);
	});
	it('maps ExitPlanMode tool-use into pending permission request', () => {
		const { ctx, read } = makeContext();
		const message = batch([
			new ExitPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-123', 'Do X', []),
		]);

		handlePlanModeMessages(message, ctx);
		const pending = read();
		expect(pending).toHaveLength(1);
		expect(pending[0].requestedTool).toBeInstanceOf(ExitPlanModeToolUseMessage);
		expect((pending[0].requestedTool as ExitPlanModeToolUseMessage).plan).toBe('Do X');
	});

	it('sets plan permission mode on EnterPlanMode tool-use', () => {
		const { ctx } = makeContext('default');
		const message = batch([
			new EnterPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-456'),
		]);

		handlePlanModeMessages(message, ctx);
		expect(ctx.conversationUi.beginPlanModeForChat).toHaveBeenCalledWith('chat-1', 'default');
		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', { permissionMode: 'plan' });
	});

	it('handles enter_plan_mode (snake_case variant)', () => {
		const { ctx } = makeContext('default');
		const message = batch([new EnterPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-sc')]);

		handlePlanModeMessages(message, ctx);
		expect(ctx.conversationUi.beginPlanModeForChat).toHaveBeenCalledWith('chat-1', 'default');
		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', { permissionMode: 'plan' });
	});

	it('handles exit_plan_mode (snake_case variant)', () => {
		const { ctx, read } = makeContext();
		const message = batch([
			new ExitPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-sc-exit', 'Do Y'),
		]);

		handlePlanModeMessages(message, ctx);
		const pending = read();
		expect(pending).toHaveLength(1);
		expect(pending[0].permissionOccurrenceId).toBe('plan-exit-tool-sc-exit');
		expect(pending[0].requestedTool.type).toBe('exit-plan-mode-tool-use');
	});

	it('does not call setPreviousPermissionMode when already in plan mode', () => {
		const { ctx } = makeContext('plan');
		const message = batch([
			new EnterPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-dup'),
		]);

		handlePlanModeMessages(message, ctx);
		expect(ctx.conversationUi.beginPlanModeForChat).not.toHaveBeenCalled();
		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', { permissionMode: 'plan' });
	});

	it('deduplicates ExitPlanMode with the same toolId', () => {
		const { ctx, read } = makeContext();
		const message = batch([
			new ExitPlanModeToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-dedup', 'Do Z'),
		]);

		handlePlanModeMessages(message, ctx);
		handlePlanModeMessages(message, ctx);
		expect(read()).toHaveLength(1);
	});

	it('is a no-op when messages array is missing', () => {
		const { ctx, read } = makeContext();
		const message = {
			chatId: 'chat-1',
		} as { chatId: string; messages: ChatMessage[] };

		handlePlanModeMessages(message, ctx);
		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
		expect(read()).toHaveLength(0);
	});

	it('ignores non-plan-mode tool-use messages', () => {
		const { ctx, read } = makeContext();
		const message = batch([new BashToolUseMessage('2026-02-24T00:00:00.000Z', 'tool-789', 'ls')]);

		handlePlanModeMessages(message, ctx);
		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
		expect(read()).toHaveLength(0);
	});
});
