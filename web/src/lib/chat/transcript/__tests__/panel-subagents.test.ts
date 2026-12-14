import { expect, it, vi } from 'vitest';
import { AssistantMessage, CodexSubagentToolUseMessage, codexSubagentSourceFingerprint } from '$shared/chat-types';
import { ActiveTranscriptState } from '../active-transcript-state.svelte.js';
import { panelSubagents, revealPanelSubagentTool } from '../panel-subagents.js';
import { seedTranscript } from './transcript-fixture.js';

const createdAt = '2026-01-01T00:00:00Z';

it('skips optimistic inputs when the index has no native events', () => {
	const transcript = new ActiveTranscriptState();
	const inputs = vi.spyOn(transcript, 'visibleOptimisticInputs', 'get');
	expect(panelSubagents(transcript, true)).toEqual([]);
	expect(inputs).not.toHaveBeenCalled();
});

it('uses visible prompts for legacy correlation and the panel turn for native activity', () => {
	const transcript = new ActiveTranscriptState();
	const content = '<subagent_notification>{"agent_path":"/root/reviewer","status":"completed"}</subagent_notification>';
	const target = '/root/reviewer';
	seedTranscript(transcript, 'chat-1', 'view-1', [
		{
			ordinal: 1,
			message: new CodexSubagentToolUseMessage(createdAt, 'spawn', 'spawn_agent', { target }),
		},
		{
			ordinal: 2,
			message: new CodexSubagentToolUseMessage(createdAt, 'terminal', 'agent_status', {
				target,
				agentStates: { [target]: { status: 'completed' } },
				lifecycleSource: 'legacy',
				sourceFingerprint: codexSubagentSourceFingerprint(content),
			}),
		},
	], { lastOrdinal: 2, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
	expect(panelSubagents(transcript, true)).toMatchObject([{ status: 'completed' }]);
	transcript.upsertOptimisticUserInput({
		chatId: 'chat-1',
		clientMessageId: 'prompt-1',
		content,
		createdAt,
		delivery: 'pending',
	});
	expect(panelSubagents(transcript, true)).toMatchObject([{
		kind: 'subagent',
		status: 'running',
		anchorId: 'tool-input-spawn',
	}]);
	expect(panelSubagents(transcript, false)).toMatchObject([{ status: 'closed' }]);
});

it('leaves earlier loaded messages folded when the selected tool is already visible', () => {
	const transcript = new ActiveTranscriptState();
	seedTranscript(transcript, 'chat-1', 'view-1', [{
		ordinal: 1,
		message: new AssistantMessage(createdAt, 'First response'),
	}], { lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
	const messages = Array.from({ length: 99 }, (_, index) => ({
		ordinal: index + 2,
		message: new AssistantMessage(createdAt, 'Synthetic response'),
	}));
	transcript.applyMessages('chat-1', 'view-1', [...messages, {
		ordinal: 101,
		message: new CodexSubagentToolUseMessage(createdAt, 'spawn', 'spawn_agent', { taskName: 'Reviewer' }),
	}], 2, 101);
	expect(transcript.hasEarlierRowsToReveal).toBe(true);
	expect(revealPanelSubagentTool(transcript, 'tool-input-spawn')).toBe(false);
	expect(transcript.visibleRows).toHaveLength(100);
});
