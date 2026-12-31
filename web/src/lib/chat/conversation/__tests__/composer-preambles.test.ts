import {
	createDeps,
	createClearDeps,
	createRunningChat,
	mockRunChat,
	mockCreateQueuedInput,
	mockSteerChat,
} from './conversation-session-fixture.js';

import { clearChat } from '$lib/api/chat-clear.js';
import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { ChatDraftStore } from '../../composer/chat-draft-store.svelte.js';
import { ComposerState } from '../../composer/composer.svelte.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.js';
const chips = ['amp', 'task', 'ticket'].map((name, i) => ({
	id: `00000000-0000-4000-8000-00000000000${i}`,
	name,
}));
const returned = chips.map(chip => ({ ...chip, sent: true }));
const chatId = 'chat-1';
function setup(processing = false) {
	const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: processing }));
	const drafts = new ChatDraftStore();
	const options = { activeChatId: chatId };
	const composer = new ComposerState(drafts, options);
	composer.inputText = 'Review';
	composer.preambles = chips;
	const session = new ConversationSessionController({ ...deps, composerState: composer });
	return { composer, session, drafts, options };
}

describe('script preambles on a draft', () => {
	it('shares chips within one chat and discards them with it', () => {
		const { drafts } = setup();
		const other = new ComposerState(drafts, { activeChatId: chatId });
		expect(other.preambles).toEqual(chips);
		expect(drafts.snapshot('other').preambles).toBeUndefined();
		drafts.discardChat(chatId);
		expect(new ChatDraftStore().snapshot(chatId).preambles).toBeUndefined();
	});
	it('flushes the text and chips of the same window together', () => {
		const { drafts } = setup();
		const other = new ChatDraftStore();
		other.setPreambles(chatId, []);
		drafts.setTextAndFlush(chatId, 'Next');
		expect(new ChatDraftStore().snapshot(chatId)).toMatchObject({ text: 'Next', preambles: chips });
		other.setTextAndFlush(chatId, 'Other');
		expect(new ChatDraftStore().snapshot(chatId).preambles).toBeUndefined();
	});

	it('leaves chips for the next message after a local command', async () => {
		const { composer, session } = setup();
		composer.inputText = '/rename Synthetic title';
		await session.submitForChat(chatId);
		expect(composer.inputText).toBe('');
		expect(composer.preambles).toEqual(chips);
	});

	it('consumes /clear but keeps chips when the clear is confirmed', async () => {
		const { deps } = createClearDeps();
		const composer = new ComposerState(new ChatDraftStore(), { activeChatId: chatId });
		composer.preambles = chips;
		composer.inputText = '/clear';
		vi.mocked(clearChat).mockResolvedValueOnce({ success: true, chatId, transcriptViewId: 'next' });
		const session = new ConversationSessionController({ ...deps, composerState: composer });
		await session.submitForChat(chatId);
		await session.clearHistory.confirm();
		expect(composer.inputText).toBe('');
		expect(composer.preambles).toEqual(chips);
	});

	it('sends the ordered ids with /steer and clears the draft', async () => {
		const { composer, session } = setup(true);
		composer.inputText = '/steer Review';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			chatId,
			clientRequestId: 'req',
			status: 'accepted',
			acceptedAt: '2026-05-01T00:00:00.000Z',
			turnId: 'turn',
			commandType: 'steer',
		});
		expect(await session.submitForChat(chatId)).toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledWith(
			expect.objectContaining({ addPreambleIds: chips.map((c) => c.id) }),
		);
		expect(composer.inputText).toBe('');
		expect(composer.preambles).toEqual([]);
	});
	it.each(['run', 'queue', 'steer'])('handles rejected and unknown %s like text', async (route) => {
		const call = route.endsWith('steer')
			? mockSteerChat
			: route === 'queue'
				? mockCreateQueuedInput
				: mockRunChat;
		for (const outcome of ['rejected', 'unknown']) {
			const { composer, session } = setup(route !== 'run');
			call
				.mockReset()
				.mockRejectedValue(
					outcome === 'unknown'
						? new Error('timeout')
						: new ApiError(400, 'Refused', 'INVALID_REQUEST'),
				);
			const pending =
				route === 'steer'
					? session.submitComposerWithSteerPreference(chatId)
					: session.submitForChat(chatId);
			expect(await pending).toBe(outcome);
			expect(composer.inputText).toBe(outcome === 'unknown' ? '' : 'Review');
			expect(composer.preambles).toEqual(outcome === 'unknown' ? [] : returned);
		}
	});

	it.each([true, false])('respects a new draft after switching chats: %s', async (switched) => {
		const { session, composer, drafts, options } = setup();
		const started = Promise.withResolvers<void>();
		const request = Promise.withResolvers<never>();
		mockRunChat.mockImplementationOnce(() => {
			started.resolve();
			return request.promise;
		});
		const result = session.submitForChat(chatId);
		await started.promise;
		expect(composer.inputText).toBe('');
		if (switched) options.activeChatId = 'other';
		composer.inputText = 'Next';
		request.reject(new ApiError(400, 'Refused', 'INVALID_REQUEST'));
		expect(await result).toBe('rejected');
		expect(composer.inputText).toBe('Next');
		expect(composer.preambles).toEqual([]);
		expect(drafts.snapshot(chatId).preambles).toEqual(switched ? returned : undefined);
	});
});
